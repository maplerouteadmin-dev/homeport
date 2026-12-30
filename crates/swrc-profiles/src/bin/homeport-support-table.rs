//! `homeport-support-table VERSION`: writes the supported-games table of
//! this source (`swrc_profiles::support`) as the release asset
//! `homeport-support.json` (`swrc_profiles::live_support`) to standard
//! output. The shared warm-up and game stats server fetches the latest
//! release's copy, so a game added in a release is known there without
//! rebuilding the server. Run by tools/release/build_windows.sh.

fn main() {
    use swrc_profiles::live_support as live;
    let Some(version) = std::env::args().nth(1).filter(|v| live::version(v).is_some()) else {
        eprintln!("usage: homeport-support-table VERSION (e.g. 0.4.20)");
        std::process::exit(2);
    };
    let json = live::to_json(live::compiled(), &version);
    // What is written must read back as a whole table.
    if let Err(e) = live::parse(json.as_bytes(), live::compiled().games.len()) {
        eprintln!("the table doesn't read back: {e}");
        std::process::exit(1);
    }
    print!("{json}");
}
