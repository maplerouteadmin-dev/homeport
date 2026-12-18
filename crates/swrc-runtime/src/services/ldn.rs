//! Local wireless play (`ldn:u`).
//!
//! With local play off (the default), as on a console with it unavailable:
//! the service exists, its state is "none" and initializing it fails, which
//! titles take as local play being off.
//!
//! Pokémon Sword/Shield's Y-Comm polls this about every two seconds: it
//! brings up sockets and ssl, tries `InitializeWithVersion`, tears both down
//! on failure and starts over. It does not consult nifm and reacts the same
//! way to every failure code (22, 23, 32, 96, 97, 113 were tried), so the
//! poll is the title's own behaviour with local wireless off. Letting the
//! initialization succeed instead runs Pia's session code into guest code
//! that is not recompiled yet.
//!
//! With local play on (`SWRC_LDN=1`, see `crate::net`), the ldn network is
//! carried over the LAN with ldn_mitm's protocol (`net::lan`). Commands and
//! layouts: switchbrew "LDN services"; yuzu's `user_local_communication_service.cpp`
//! for the argument shapes.

use super::{Ctx, Reply, Service, unknown, write_out};
use crate::ipc::Request;
use crate::kernel::{Event, Object};
use crate::net::lan::{Lan, LanConfig, rc};
use crate::net::ldn_types::*;
use crate::net::{GameVersion, Net, local_ipv4, log};
use std::sync::Arc;

/// ResultDeviceDisabled (module 203).
const LDN_DEVICE_DISABLED: u32 = rc::DEVICE_DISABLED;

pub struct Ldn {
    pub net: Arc<Net>,
}

impl Service for Ldn {
    fn name(&self) -> &str {
        "ldn:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CreateUserLocalCommunicationService
            0 => Reply::ok().move_service(Box::new(LdnUser {
                net: self.net.clone(),
                event: Arc::new(Event::default()),
                initialized: false,
                logged: Vec::new(),
            })),
            // CreateClientProcessMonitor (18.0.0+): ACNH 3.0.3 asks for it
            // before initializing.
            // (Off: unknown, as before.)
            1 if self.net.settings.enabled => Reply::ok().move_service(Box::new(ClientProcessMonitor)),
            c => unknown(ctx, "ldn:u", c),
        }
    }
}

/// `IClientProcessMonitor`: registers the client process (cmd 0); nothing
/// to track here.
struct ClientProcessMonitor;

impl Service for ClientProcessMonitor {
    fn name(&self) -> &str {
        "IClientProcessMonitor"
    }
    fn call(&mut self, _ctx: &mut Ctx, _req: &Request) -> Reply {
        Reply::ok()
    }
}

struct LdnUser {
    net: Arc<Net>,
    event: Arc<Event>,
    /// This session started the running ldn session (Initialize).
    initialized: bool,
    /// Commands whose raw arguments were logged (first contact).
    logged: Vec<u32>,
}

impl Drop for LdnUser {
    fn drop(&mut self) {
        if self.initialized {
            finalize(&self.net);
        }
    }
}

/// Ends the ldn session and closes the game's sockets.
fn finalize(net: &Net) {
    // Out of the shared slot first: sockets look the session up.
    let lan = net.lan.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(l) = lan {
        l.close();
    }
    net.socks.reset();
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join("")
}

impl LdnUser {
    /// The off path: exactly the console with local wireless unavailable.
    fn call_disabled(&mut self, req: &Request) -> Reply {
        match req.cmd {
            // GetState -> None
            0 => Reply::ok().u32(0),
            // AttachStateChangeEvent
            100 => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(self.event.clone()));
                r
            }
            // CloseAccessPoint / DestroyNetwork / CloseStation / Disconnect / Finalize
            201 | 204 | 301 | 304 | 401 => Reply::ok(),
            // Initialize / InitializeWithVersion and everything that needs it.
            _ => Reply::err(LDN_DEVICE_DISABLED),
        }
    }

    /// Logs a command's raw arguments the first time it is seen (the
    /// offsets inside them were inferred, not read from a table).
    fn first_contact(&mut self, req: &Request) {
        if !self.logged.contains(&req.cmd) {
            self.logged.push(req.cmd);
            log(format!(
                "ldn: cmd {} raw arguments ({} bytes): {}",
                req.cmd,
                req.args.len(),
                hex(&req.args[..req.args.len().min(0xC0)])
            ));
        }
    }

    fn initialize(&mut self, ctx: &mut Ctx) -> Reply {
        if let Some(l) = self.net.lan() {
            l.set_event(self.event.clone());
            self.initialized = true;
            return Reply::ok();
        }
        let s = &self.net.settings;
        let address = local_ipv4(s);
        let cfg = LanConfig {
            address,
            bind: crate::net::vsock::alias_real(s.ip.unwrap_or(std::net::Ipv4Addr::UNSPECIFIED)),
            port: s.port,
            peers: s.peers.clone(),
            loopback: s.loopback(),
            game: GameVersion {
                title: ctx.program_id,
                version: self.net.version,
                dlc: self.net.dlc.clone(),
            },
        };
        match Lan::open(cfg, self.event.clone()) {
            Ok(l) => {
                *self.net.lan.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
                self.initialized = true;
                self.event.signal();
                Reply::ok()
            }
            Err(e) => {
                log(format!(
                    "ldn: cannot use UDP port {} on {}: {e} (another copy running on this address?)",
                    s.port,
                    s.ip.map(|i| i.to_string()).unwrap_or_else(|| "every address".into())
                ));
                Reply::err(rc::AIRPLANE_MODE)
            }
        }
    }
}

impl Service for LdnUser {
    fn name(&self) -> &str {
        "IUserLocalCommunicationService"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        if !self.net.settings.enabled {
            return self.call_disabled(req);
        }
        let r = self.call_on(ctx, req);
        // Every command but the polled ones, for bringing games up.
        if !matches!(req.cmd, 0..=5 | 101) {
            let what = if r.blocking.is_some() {
                "waits".to_string()
            } else {
                format!("0x{:x}", r.result)
            };
            log(format!("ldn: cmd {} -> {what}", req.cmd));
        }
        r
    }
}

impl LdnUser {
    fn call_on(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let lan = self.net.lan();
        let need = |lan: &Option<Lan>| lan.clone().ok_or(rc::BAD_STATE);
        let res = |r: Result<Reply, u32>| r.unwrap_or_else(Reply::err);
        match req.cmd {
            // GetState
            0 => Reply::ok().u32(lan.map(|l| l.state() as u32).unwrap_or(0)),
            // GetNetworkInfo -> NetworkInfo (buffer)
            1 => res(need(&lan).and_then(|l| {
                let n = l.network_info().ok_or(rc::BAD_STATE)?;
                let _ = write_out(ctx, req, 0, n.bytes());
                Ok(Reply::ok())
            })),
            // GetIpv4Address -> address, mask (host order)
            2 => res(need(&lan).map(|l| {
                let (ip, mask) = l.ipv4();
                Reply::ok().u32(ip).u32(mask)
            })),
            // GetDisconnectReason
            3 => Reply::ok().u32(lan.map(|l| l.disconnect_reason()).unwrap_or(0)),
            // GetSecurityParameter
            4 => res(need(&lan).and_then(|l| {
                let n = l.network_info().ok_or(rc::BAD_STATE)?;
                Ok(Reply::ok().with_data(&security_parameter_of(&n)))
            })),
            // GetNetworkConfig
            5 => res(need(&lan).and_then(|l| {
                let n = l.network_info().ok_or(rc::BAD_STATE)?;
                Ok(Reply::ok().with_data(&network_config_of(&n)))
            })),
            // AttachStateChangeEvent
            100 => {
                if let Some(l) = &lan {
                    l.set_event(self.event.clone());
                }
                let mut r = Reply::ok();
                r.copy.push(Object::Event(self.event.clone()));
                r
            }
            // GetNetworkInfoLatestUpdate -> NetworkInfo, NodeLatestUpdate[]
            101 => res(need(&lan).and_then(|l| {
                let n = l.network_info().ok_or(rc::BAD_STATE)?;
                let count = req.out_buffer(1).map(|b| b.size as usize / 8).unwrap_or(0);
                if count > NODE_COUNT_MAX {
                    return Err(rc::INVALID_BUFFER_COUNT);
                }
                let _ = write_out(ctx, req, 0, n.bytes());
                let changes = l.take_changes();
                let mut out = vec![0u8; count * 8];
                for (i, c) in changes.iter().take(count).enumerate() {
                    out[i * 8] = *c;
                }
                let _ = write_out(ctx, req, 1, &out);
                Ok(Reply::ok())
            })),
            // Scan / ScanPrivate(channel, ScanFilter) -> count; NetworkInfo[]
            102 | 103 => {
                self.first_contact(req);
                let Ok(l) = need(&lan) else { return Reply::err(rc::BAD_STATE) };
                // s16 channel, padding to the filter's 8-byte alignment.
                let off = if req.args.len() >= 8 + SCAN_FILTER_SIZE { 8 } else { 4 };
                let Some(filter) = req.args.get(off..).and_then(ScanFilter::from_bytes) else {
                    return Reply::err(rc::BAD_STATE);
                };
                let max = req.out_buffer(0).map(|b| b.size as usize / NETWORK_INFO_SIZE).unwrap_or(0);
                if req.cmd == 103 {
                    let _ = write_out(ctx, req, 0, &[]);
                    return Reply::ok().u32(0);
                }
                Reply::block(
                    move |exit| l.scan(&filter, max, exit),
                    |ctx, found: Vec<NetworkInfo>, req| {
                        let mut out = Vec::with_capacity(found.len() * NETWORK_INFO_SIZE);
                        for n in &found {
                            out.extend_from_slice(n.bytes());
                        }
                        let _ = write_out(ctx, req, 0, &out);
                        Reply::ok().u32(found.len() as u32)
                    },
                )
            }
            // SetWirelessControllerRestriction / SetWirelessAudioPolicy / SetProtocol
            104..=106 => Reply::ok(),
            // OpenAccessPoint
            200 => res(need(&lan).and_then(|l| {
                if l.state() != State::Initialized {
                    return Err(rc::BAD_STATE);
                }
                l.set_state(State::AccessPoint);
                Ok(Reply::ok())
            })),
            // CloseAccessPoint
            201 => {
                if let Some(l) = lan
                    && matches!(l.state(), State::AccessPoint | State::AccessPointCreated)
                {
                    l.destroy_network();
                    l.set_state(State::Initialized);
                }
                Reply::ok()
            }
            // CreateNetwork(CreateNetworkConfig)
            202 => {
                self.first_contact(req);
                res(need(&lan).and_then(|l| {
                    let cfg = req.args.get(..CREATE_NETWORK_CONFIG_SIZE).ok_or(rc::BAD_STATE)?;
                    l.create_network(cfg, None).map(|_| Reply::ok())
                }))
            }
            // CreateNetworkPrivate(SecurityConfig, SecurityParameter, UserConfig, NetworkConfig; AddressEntry[])
            203 => {
                self.first_contact(req);
                res(need(&lan).and_then(|l| {
                    let a = req.args.get(..0xB8).ok_or(rc::BAD_STATE)?;
                    let mut cfg = vec![0u8; CREATE_NETWORK_CONFIG_SIZE];
                    cfg[..0x44].copy_from_slice(&a[..0x44]);
                    cfg[0x44..0x74].copy_from_slice(&a[0x64..0x94]);
                    cfg[0x78..0x98].copy_from_slice(&a[0x98..0xB8]);
                    l.create_network(&cfg, Some(&a[0x44..0x64])).map(|_| Reply::ok())
                }))
            }
            // DestroyNetwork
            204 => {
                if let Some(l) = lan {
                    l.destroy_network();
                }
                Reply::ok()
            }
            // Reject(address)
            205 => {
                if let Some(l) = lan {
                    l.reject(req.arg_u32(0));
                }
                Reply::ok()
            }
            // SetAdvertiseData(buffer)
            206 => res(need(&lan).and_then(|l| {
                let data = match req.in_buffer(0) {
                    Some(b) if b.size > 0 => ctx.mem.read_vec(b.addr, b.size as usize).map_err(|_| rc::BAD_STATE)?,
                    _ => Vec::new(),
                };
                l.set_advertise_data(&data).map(|_| Reply::ok())
            })),
            // SetStationAcceptPolicy(u8)
            207 => {
                if let Some(l) = lan {
                    l.set_accept_policy(req.args.first().copied().unwrap_or(0));
                }
                Reply::ok()
            }
            // AddAcceptFilterEntry / ClearAcceptFilter
            208 | 209 => Reply::ok(),
            // OpenStation
            300 => res(need(&lan).and_then(|l| {
                if l.state() != State::Initialized {
                    return Err(rc::BAD_STATE);
                }
                l.set_state(State::Station);
                Ok(Reply::ok())
            })),
            // CloseStation
            301 => {
                if let Some(l) = lan
                    && matches!(l.state(), State::Station | State::StationConnected)
                {
                    l.disconnect();
                    l.set_state(State::Initialized);
                }
                Reply::ok()
            }
            // Connect(ConnectNetworkData; NetworkInfo buffer)
            302 => {
                self.first_contact(req);
                let Ok(l) = need(&lan) else { return Reply::err(rc::BAD_STATE) };
                if l.state() != State::Station {
                    return Reply::err(rc::BAD_STATE);
                }
                let Some(data) = req.args.get(..CONNECT_NETWORK_DATA_SIZE) else {
                    return Reply::err(rc::BAD_STATE);
                };
                let data = ConnectNetworkData(data);
                let (user, version) = (data.user_name().to_vec(), data.local_communication_version());
                let target = req
                    .in_buffer(0)
                    .and_then(|b| ctx.mem.read_vec(b.addr, (b.size as usize).min(NETWORK_INFO_SIZE)).ok())
                    .and_then(|v| NetworkInfo::from_bytes(&v));
                let Some(target) = target else { return Reply::err(rc::BAD_STATE) };
                Reply::block(
                    move |_exit| l.connect(&target, &user, version),
                    |_ctx, r: Result<(), u32>, _req| match r {
                        Ok(()) => Reply::ok(),
                        Err(e) => Reply::err(e),
                    },
                )
            }
            // ConnectPrivate: not carried.
            303 => {
                log("ldn: ConnectPrivate is not supported".into());
                Reply::err(rc::BAD_STATE)
            }
            // Disconnect
            304 => {
                if let Some(l) = lan {
                    l.disconnect();
                }
                Reply::ok()
            }
            // Initialize(pid) / InitializeWithVersion(version, pid)
            400 | 402 => self.initialize(ctx),
            // Finalize
            401 => {
                finalize(&self.net);
                self.initialized = false;
                Reply::ok()
            }
            // SetOperationMode
            403 => Reply::ok(),
            c => unknown(ctx, "IUserLocalCommunicationService", c),
        }
    }
}
