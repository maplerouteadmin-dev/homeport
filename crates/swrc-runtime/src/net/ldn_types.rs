//! The `nn::ldn` structures that cross the IPC boundary and the LAN, kept as
//! their exact bytes with accessors for the fields Homeport reads or
//! writes: what is not understood passes through unchanged. Layouts from
//! switchbrew "LDN services", cross-checked with yuzu's `ldn_types.h`.

/// ldn states (`nn::ldn::State`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    None = 0,
    Initialized = 1,
    AccessPoint = 2,
    AccessPointCreated = 3,
    Station = 4,
    StationConnected = 5,
    Error = 6,
}

/// `nn::ldn::DisconnectReason`.
pub mod reason {
    pub const NONE: u32 = 0;
    pub const DISCONNECTED_BY_USER: u32 = 1;
    pub const DESTROYED_BY_USER: u32 = 3;
    pub const SIGNAL_LOST: u32 = 6;
}

/// Node change flags of `NodeLatestUpdate`.
pub mod change {
    pub const CONNECT: u8 = 1;
    pub const DISCONNECT: u8 = 2;
}

pub const NODE_COUNT_MAX: usize = 8;
pub const ADVERTISE_MAX: usize = 0x180;
pub const NETWORK_INFO_SIZE: usize = 0x480;
pub const NODE_INFO_SIZE: usize = 0x40;
pub const SCAN_FILTER_SIZE: usize = 0x60;
pub const CREATE_NETWORK_CONFIG_SIZE: usize = 0x98;
pub const CONNECT_NETWORK_DATA_SIZE: usize = 0x7C;
pub const NETWORK_CONFIG_SIZE: usize = 0x20;
pub const SECURITY_PARAMETER_SIZE: usize = 0x20;

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// `NodeInfo` (0x40): one member of a network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeInfo(pub [u8; NODE_INFO_SIZE]);

impl Default for NodeInfo {
    fn default() -> Self {
        NodeInfo([0; NODE_INFO_SIZE])
    }
}

impl NodeInfo {
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        Some(NodeInfo(b.get(..NODE_INFO_SIZE)?.try_into().ok()?))
    }
    /// IPv4 address, host order (192.168.1.5 = 0xC0A80105).
    pub fn ipv4(&self) -> u32 {
        u32_at(&self.0, 0)
    }
    pub fn set_ipv4(&mut self, ip: u32) {
        self.0[0..4].copy_from_slice(&ip.to_le_bytes());
    }
    pub fn mac(&self) -> [u8; 6] {
        self.0[4..10].try_into().unwrap()
    }
    pub fn set_mac(&mut self, mac: [u8; 6]) {
        self.0[4..10].copy_from_slice(&mac);
    }
    pub fn node_id(&self) -> i8 {
        self.0[0x0A] as i8
    }
    pub fn set_node_id(&mut self, id: i8) {
        self.0[0x0A] = id as u8;
    }
    pub fn is_connected(&self) -> bool {
        self.0[0x0B] != 0
    }
    pub fn set_connected(&mut self, on: bool) {
        self.0[0x0B] = on as u8;
    }
    /// The user name (0x21 bytes, NUL padded): the one name on the wire.
    pub fn user_name(&self) -> String {
        let n = &self.0[0x0C..0x2D];
        let end = n.iter().position(|&c| c == 0).unwrap_or(n.len());
        String::from_utf8_lossy(&n[..end]).into_owned()
    }
    pub fn set_user_name_raw(&mut self, name: &[u8]) {
        let n = name.len().min(0x20);
        self.0[0x0C..0x2D].fill(0);
        self.0[0x0C..0x0C + n].copy_from_slice(&name[..n]);
    }
    pub fn local_communication_version(&self) -> i16 {
        u16_at(&self.0, 0x2E) as i16
    }
    pub fn set_local_communication_version(&mut self, v: i16) {
        self.0[0x2E..0x30].copy_from_slice(&v.to_le_bytes());
    }
}

/// `NetworkInfo` (0x480): a network as scans report it and members see it.
#[derive(Clone, PartialEq, Eq)]
pub struct NetworkInfo(pub Box<[u8; NETWORK_INFO_SIZE]>);

impl Default for NetworkInfo {
    fn default() -> Self {
        NetworkInfo(Box::new([0; NETWORK_INFO_SIZE]))
    }
}

impl std::fmt::Debug for NetworkInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "NetworkInfo {{ id {:016x} scene {}, {} of {} nodes, host {} }}",
            self.local_communication_id(),
            self.scene_id(),
            self.node_count(),
            self.node_count_max(),
            ip_text(self.node(0).ipv4())
        )
    }
}

const NODES: usize = 0x68;
const ADVERTISE_SIZE: usize = 0x26A;
const ADVERTISE: usize = 0x26C;

impl NetworkInfo {
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let a: [u8; NETWORK_INFO_SIZE] = b.get(..NETWORK_INFO_SIZE)?.try_into().ok()?;
        Some(NetworkInfo(Box::new(a)))
    }
    pub fn bytes(&self) -> &[u8] {
        &self.0[..]
    }
    /// IntentId.LocalCommunicationId: which game.
    pub fn local_communication_id(&self) -> u64 {
        u64_at(&self.0[..], 0)
    }
    pub fn scene_id(&self) -> u16 {
        u16_at(&self.0[..], 0x0A)
    }
    /// The 0x10-byte IntentId (local communication id, scene id).
    pub fn set_intent_id(&mut self, intent: &[u8]) {
        self.0[0..0x10].copy_from_slice(&intent[..0x10]);
    }
    pub fn session_id(&self) -> [u8; 16] {
        self.0[0x10..0x20].try_into().unwrap()
    }
    pub fn set_session_id(&mut self, id: [u8; 16]) {
        self.0[0x10..0x20].copy_from_slice(&id);
    }
    pub fn bssid(&self) -> [u8; 6] {
        self.0[0x20..0x26].try_into().unwrap()
    }
    pub fn set_bssid(&mut self, mac: [u8; 6]) {
        self.0[0x20..0x26].copy_from_slice(&mac);
    }
    /// SSID: length byte at 0x26, 33 bytes of text from 0x27.
    pub fn ssid(&self) -> &[u8] {
        let n = (self.0[0x26] as usize).min(32);
        &self.0[0x27..0x27 + n]
    }
    pub fn set_ssid(&mut self, s: &[u8]) {
        let n = s.len().min(32);
        self.0[0x26] = n as u8;
        self.0[0x27..0x48].fill(0);
        self.0[0x27..0x27 + n].copy_from_slice(&s[..n]);
    }
    pub fn channel(&self) -> i16 {
        u16_at(&self.0[..], 0x48) as i16
    }
    pub fn set_channel(&mut self, c: i16) {
        self.0[0x48..0x4A].copy_from_slice(&c.to_le_bytes());
    }
    pub fn set_link_level(&mut self, l: i8) {
        self.0[0x4A] = l as u8;
    }
    pub fn network_type(&self) -> u8 {
        self.0[0x4B]
    }
    pub fn set_network_type(&mut self, t: u8) {
        self.0[0x4B] = t;
    }
    /// LdnNetworkInfo.ServerRandom: half of the SecurityParameter.
    pub fn server_random(&self) -> [u8; 16] {
        self.0[0x50..0x60].try_into().unwrap()
    }
    pub fn set_server_random(&mut self, r: [u8; 16]) {
        self.0[0x50..0x60].copy_from_slice(&r);
    }
    pub fn set_security_mode(&mut self, m: u16) {
        self.0[0x60..0x62].copy_from_slice(&m.to_le_bytes());
    }
    pub fn station_accept_policy(&self) -> u8 {
        self.0[0x62]
    }
    pub fn set_station_accept_policy(&mut self, p: u8) {
        self.0[0x62] = p;
    }
    pub fn node_count_max(&self) -> u8 {
        self.0[0x66]
    }
    pub fn set_node_count_max(&mut self, n: u8) {
        self.0[0x66] = n;
    }
    pub fn node_count(&self) -> u8 {
        self.0[0x67]
    }
    pub fn set_node_count(&mut self, n: u8) {
        self.0[0x67] = n;
    }
    pub fn node(&self, i: usize) -> NodeInfo {
        let o = NODES + i * NODE_INFO_SIZE;
        NodeInfo(self.0[o..o + NODE_INFO_SIZE].try_into().unwrap())
    }
    pub fn set_node(&mut self, i: usize, n: &NodeInfo) {
        let o = NODES + i * NODE_INFO_SIZE;
        self.0[o..o + NODE_INFO_SIZE].copy_from_slice(&n.0);
    }
    pub fn advertise_data(&self) -> &[u8] {
        let n = (u16_at(&self.0[..], ADVERTISE_SIZE) as usize).min(ADVERTISE_MAX);
        &self.0[ADVERTISE..ADVERTISE + n]
    }
    pub fn set_advertise_data(&mut self, d: &[u8]) {
        let n = d.len().min(ADVERTISE_MAX);
        self.0[ADVERTISE_SIZE..ADVERTISE_SIZE + 2].copy_from_slice(&(n as u16).to_le_bytes());
        self.0[ADVERTISE..ADVERTISE + ADVERTISE_MAX].fill(0);
        self.0[ADVERTISE..ADVERTISE + n].copy_from_slice(&d[..n]);
    }
    pub fn set_authentication_id(&mut self, id: u64) {
        self.0[0x478..0x480].copy_from_slice(&id.to_le_bytes());
    }
    /// Recounts `node_count` from the connected flags.
    pub fn recount(&mut self) {
        let n = (0..NODE_COUNT_MAX).filter(|&i| self.node(i).is_connected()).count();
        self.set_node_count(n as u8);
    }
    /// The addresses of the connected nodes.
    pub fn node_addresses(&self) -> Vec<u32> {
        (0..NODE_COUNT_MAX)
            .map(|i| self.node(i))
            .filter(|n| n.is_connected() && n.ipv4() != 0)
            .map(|n| n.ipv4())
            .collect()
    }

    /// Checks a NetworkInfo received from the LAN and tidies it: counts and
    /// sizes in range, names terminated, unconnected slots zeroed, node ids
    /// equal to the slot. False: drop it.
    pub fn sanitize(&mut self) -> bool {
        let (max, count) = (self.node_count_max(), self.node_count());
        if self.0[0x26] > 32
            || !(1..=NODE_COUNT_MAX as u8).contains(&max)
            || count < 1
            || count > max
            || u16_at(&self.0[..], ADVERTISE_SIZE) as usize > ADVERTISE_MAX
        {
            return false;
        }
        for i in 0..NODE_COUNT_MAX {
            let mut n = self.node(i);
            if n.is_connected() {
                n.0[0x2C] = 0;
                n.set_node_id(i as i8);
                n.set_connected(true);
            } else {
                n = NodeInfo::default();
            }
            self.set_node(i, &n);
        }
        true
    }
}

/// `ScanFilter` (0x60) and its flags.
pub struct ScanFilter(pub [u8; SCAN_FILTER_SIZE]);

pub mod filter {
    pub const LOCAL_COMMUNICATION_ID: u32 = 1;
    pub const SESSION_ID: u32 = 2;
    pub const NETWORK_TYPE: u32 = 4;
    pub const BSSID: u32 = 8;
    pub const SSID: u32 = 0x10;
    pub const SCENE_ID: u32 = 0x20;
}

impl ScanFilter {
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        Some(ScanFilter(b.get(..SCAN_FILTER_SIZE)?.try_into().ok()?))
    }
    pub fn flags(&self) -> u32 {
        u32_at(&self.0, 0x5C)
    }
    /// Whether a network passes the filter.
    pub fn accepts(&self, n: &NetworkInfo) -> bool {
        let f = self.flags();
        let b = &self.0;
        if f & filter::LOCAL_COMMUNICATION_ID != 0 && u64_at(b, 0) != n.local_communication_id() {
            return false;
        }
        if f & filter::SCENE_ID != 0 && u16_at(b, 0x0A) != n.scene_id() {
            return false;
        }
        if f & filter::SESSION_ID != 0 && b[0x10..0x20] != n.session_id() {
            return false;
        }
        if f & filter::NETWORK_TYPE != 0 && u32_at(b, 0x20) & 0xFF != n.network_type() as u32 {
            return false;
        }
        if f & filter::BSSID != 0 && b[0x24..0x2A] != n.bssid() {
            return false;
        }
        if f & filter::SSID != 0 {
            let len = (b[0x2A] as usize).min(32);
            if b[0x2B..0x2B + len] != *n.ssid() {
                return false;
            }
        }
        true
    }
}

/// `CreateNetworkConfig` (0x98): SecurityConfig, UserConfig, NetworkConfig.
pub struct CreateNetworkConfig<'a>(pub &'a [u8]);

impl CreateNetworkConfig<'_> {
    pub fn security_mode(&self) -> u16 {
        u16_at(self.0, 0)
    }
    /// UserConfig.UserName (0x21 bytes).
    pub fn user_name(&self) -> &[u8] {
        &self.0[0x44..0x64]
    }
    /// NetworkConfig (0x20) at 0x78.
    pub fn network_config(&self) -> &[u8] {
        &self.0[0x78..0x98]
    }
    pub fn intent_id(&self) -> &[u8] {
        &self.0[0x78..0x88]
    }
    pub fn channel(&self) -> i16 {
        u16_at(self.0, 0x88) as i16
    }
    pub fn node_count_max(&self) -> u8 {
        self.0[0x8A]
    }
    pub fn local_communication_version(&self) -> i16 {
        u16_at(self.0, 0x8C) as i16
    }
}

/// `ConnectNetworkData` (0x7C): SecurityConfig, UserConfig, version, option.
pub struct ConnectNetworkData<'a>(pub &'a [u8]);

impl ConnectNetworkData<'_> {
    pub fn user_name(&self) -> &[u8] {
        &self.0[0x44..0x64]
    }
    pub fn local_communication_version(&self) -> i32 {
        u32_at(self.0, 0x74) as i32
    }
    pub fn option(&self) -> u32 {
        u32_at(self.0, 0x78)
    }
}

/// `NetworkConfig` (0x20) of a network: intent id, channel, node count
/// max, the host's local communication version.
pub fn network_config_of(n: &NetworkInfo) -> [u8; NETWORK_CONFIG_SIZE] {
    let mut c = [0u8; NETWORK_CONFIG_SIZE];
    c[0..0x10].copy_from_slice(&n.0[0..0x10]);
    c[0x10..0x12].copy_from_slice(&n.channel().to_le_bytes());
    c[0x12] = n.node_count_max();
    c[0x14..0x16].copy_from_slice(&n.node(0).local_communication_version().to_le_bytes());
    c
}

/// `SecurityParameter` (0x20): server random, session id.
pub fn security_parameter_of(n: &NetworkInfo) -> [u8; SECURITY_PARAMETER_SIZE] {
    let mut p = [0u8; SECURITY_PARAMETER_SIZE];
    p[..16].copy_from_slice(&n.server_random());
    p[16..].copy_from_slice(&n.session_id());
    p
}

/// a.b.c.d for a host-order address.
pub fn ip_text(ip: u32) -> String {
    std::net::Ipv4Addr::from(ip).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts() {
        let mut n = NetworkInfo::default();
        n.set_intent_id(&[1, 0, 0, 0, 0, 0, 0x80, 0x01, 0, 0, 7, 0, 0, 0, 0, 0]);
        assert_eq!(n.local_communication_id(), 0x0180_0000_0000_0001);
        assert_eq!(n.scene_id(), 7);
        n.set_bssid([2, 0, 5, 1, 0xA8, 0xC0]);
        assert_eq!(&n.0[0x20..0x26], &[2, 0, 5, 1, 0xA8, 0xC0]);
        n.set_ssid(b"12345678123456781234567812345678");
        assert_eq!(n.0[0x26], 32);
        assert_eq!(n.ssid().len(), 32);
        n.set_channel(6);
        assert_eq!(n.0[0x48], 6);
        n.set_node_count_max(8);
        n.set_node_count(1);
        assert_eq!((n.0[0x66], n.0[0x67]), (8, 1));
        let mut node = NodeInfo::default();
        node.set_ipv4(0xC0A8_0105);
        node.set_connected(true);
        node.set_user_name_raw(b"Tom");
        node.set_local_communication_version(3);
        n.set_node(1, &node);
        assert_eq!(&n.0[0xA8..0xAC], &[5, 1, 0xA8, 0xC0]);
        assert_eq!(n.0[0xA8 + 0x0B], 1);
        assert_eq!(&n.0[0xA8 + 0x0C..0xA8 + 0x0F], b"Tom");
        assert_eq!(n.0[0xA8 + 0x2E], 3);
        assert_eq!(n.node(1), node);
        assert_eq!(n.node(1).user_name(), "Tom");
        n.set_advertise_data(&[9; 0x10]);
        assert_eq!(&n.0[0x26A..0x26C], &[0x10, 0]);
        assert_eq!(n.0[0x26C], 9);
        assert_eq!(n.advertise_data().len(), 0x10);
        n.set_authentication_id(0x1122);
        assert_eq!(n.0[0x478], 0x22);
        let back = NetworkInfo::from_bytes(n.bytes()).unwrap();
        assert_eq!(back, n);
        assert!(NetworkInfo::from_bytes(&[0; 0x47F]).is_none());
    }

    #[test]
    fn sanitizes_received_networks() {
        let mut n = NetworkInfo::default();
        assert!(!n.sanitize(), "no nodes");
        n.set_node_count_max(4);
        n.set_node_count(1);
        let mut node = NodeInfo::default();
        node.set_connected(true);
        node.set_node_id(5);
        node.0[0x0C..0x2D].fill(b'a');
        n.set_node(0, &node);
        let mut junk = NodeInfo::default();
        junk.set_ipv4(1);
        n.set_node(3, &junk);
        assert!(n.sanitize());
        assert_eq!(n.node(0).node_id(), 0);
        assert_eq!(n.node(0).user_name().len(), 32);
        assert_eq!(n.node(3), NodeInfo::default());
        n.set_node_count(5);
        assert!(!n.sanitize(), "more nodes than the maximum");
        n.set_node_count(1);
        n.0[0x26A] = 0x81;
        n.0[0x26B] = 0x01;
        assert!(!n.sanitize(), "advertise data too large");
    }

    #[test]
    fn scan_filter() {
        let mut n = NetworkInfo::default();
        n.set_intent_id(&[0x11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0]);
        n.set_network_type(2);
        let mut f = [0u8; SCAN_FILTER_SIZE];
        f[0] = 0x11;
        f[0x5C] = (filter::LOCAL_COMMUNICATION_ID | filter::NETWORK_TYPE) as u8;
        f[0x20] = 2;
        assert!(ScanFilter(f).accepts(&n));
        f[0] = 0x12;
        assert!(!ScanFilter(f).accepts(&n));
        f[0] = 0x11;
        f[0x5C] |= filter::SCENE_ID as u8;
        f[0x0A] = 3;
        assert!(!ScanFilter(f).accepts(&n));
        f[0x0A] = 2;
        assert!(ScanFilter(f).accepts(&n));
        // No flags: everything.
        assert!(ScanFilter([0; SCAN_FILTER_SIZE]).accepts(&n));
    }

    #[test]
    fn config_structs() {
        let mut c = [0u8; CREATE_NETWORK_CONFIG_SIZE];
        c[0x44..0x47].copy_from_slice(b"Ann");
        c[0x78] = 0x42;
        c[0x88] = 6;
        c[0x8A] = 8;
        c[0x8C] = 2;
        let cfg = CreateNetworkConfig(&c);
        assert_eq!(&cfg.user_name()[..3], b"Ann");
        assert_eq!(cfg.intent_id()[0], 0x42);
        assert_eq!((cfg.channel(), cfg.node_count_max(), cfg.local_communication_version()), (6, 8, 2));
        let mut d = [0u8; CONNECT_NETWORK_DATA_SIZE];
        d[0x74] = 5;
        d[0x78] = 1;
        let data = ConnectNetworkData(&d);
        assert_eq!((data.local_communication_version(), data.option()), (5, 1));
        let mut n = NetworkInfo::default();
        n.set_intent_id(cfg.intent_id());
        n.set_channel(6);
        n.set_node_count_max(8);
        let mut host = NodeInfo::default();
        host.set_local_communication_version(2);
        n.set_node(0, &host);
        let nc = network_config_of(&n);
        assert_eq!(nc, <[u8; 0x20]>::try_from(cfg.network_config()).unwrap());
    }
}
