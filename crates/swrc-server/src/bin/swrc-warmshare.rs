//! `swrc-warmshare [--listen ADDR:PORT] [--data DIR] [--min-uploaders N] [--behind-proxy] [--trusted-proxy IP]... [--max-storage-mb N] [--stats [--stats-webhook-file FILE]]`:
//! the shared warm-up list service (see `swrc_server::warmshare`). By
//! default plain HTTP on 127.0.0.1:8787 (this computer only), data in
//! `warmshare-data` in the working folder, keys served once 2 players sent
//! them. To offer it to others, put a web server with HTTPS in front of it
//! and pass `--behind-proxy` (plus `--trusted-proxy IP` when that web server
//! runs in another container, so its address isn't this computer's).
//! `--max-storage-mb` caps the keys kept in all (default 256: the data
//! folder stays about that size, memory about 1.5 times it). `--stats` takes
//! game stats too (`swrc_server::gamestats`), and `--stats-webhook-file`
//! names the file with the Discord webhook's address to post them to.

fn main() -> anyhow::Result<()> {
    use swrc_server::warmshare::{Config, Limits};
    let mut config = Config {
        listen: "127.0.0.1:8787".parse()?,
        data: "warmshare-data".into(),
        min_uploaders: 2,
        behind_proxy: false,
        trusted_proxies: Vec::new(),
        limits: Limits::default(),
        stats: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or_else(|| anyhow::anyhow!("{a} needs a value"));
        match a.as_str() {
            "--listen" => config.listen = value()?.parse()?,
            "--data" => config.data = value()?.into(),
            "--min-uploaders" => config.min_uploaders = value()?.parse()?,
            "--behind-proxy" => config.behind_proxy = true,
            "--trusted-proxy" => config.trusted_proxies.push(value()?.parse()?),
            "--max-storage-mb" => config.limits.max_total_bytes = value()?.parse::<usize>()?.saturating_mul(1 << 20),
            "--stats" => {
                config.stats.get_or_insert(None);
            }
            "--stats-webhook-file" => config.stats = Some(Some(value()?.into())),
            _ => anyhow::bail!("unknown argument {a} (see --listen, --data, --min-uploaders, --behind-proxy, --trusted-proxy, --max-storage-mb, --stats, --stats-webhook-file)"),
        }
    }
    anyhow::ensure!(config.min_uploaders >= 1, "--min-uploaders must be at least 1");
    swrc_server::warmshare::run(config)
}
