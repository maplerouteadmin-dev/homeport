//! `swrc-server [--https ADDR:PORT] [--data DIR] [--nat2 ADDR] [--name NAME] [--public ADDR]`: Homeport's
//! online play server. By default HTTPS on port 443 of every address, data
//! in `homeport-server` next to the working folder. `--nat2` is the NAT
//! check's second address (by default the next one after a loopback HTTPS
//! address, e.g. 127.0.0.2). `--name`: answer launchers looking for a
//! server on the home network, as NAME. `--public`: the address (or name)
//! friends in other homes reach this one at, with the ports forwarded.

fn main() -> anyhow::Result<()> {
    let mut https = "0.0.0.0:443".to_string();
    let mut data = std::path::PathBuf::from("homeport-server");
    let mut nat2: Option<std::net::IpAddr> = None;
    let mut name: Option<String> = None;
    let mut public: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--https" => https = args.next().unwrap_or(https),
            "--data" => data = args.next().map(Into::into).unwrap_or(data),
            "--nat2" => nat2 = args.next().and_then(|v| v.parse().ok()),
            "--name" => name = args.next(),
            "--public" => public = args.next().filter(|p| !p.trim().is_empty()).map(|p| p.trim().to_string()),
            _ => anyhow::bail!("unknown argument {a} (see --https, --data, --nat2, --name, --public)"),
        }
    }
    let https: std::net::SocketAddr = https.parse()?;
    if nat2.is_none() && public.is_none() {
        if let std::net::IpAddr::V4(v4) = https.ip() {
            if v4.is_loopback() {
                let o = v4.octets();
                nat2 = Some(std::net::Ipv4Addr::new(o[0], o[1], o[2], o[3].wrapping_add(1)).into());
            }
        }
    }
    swrc_server::run(swrc_server::Config { https, data, nat2, name, public })
}
