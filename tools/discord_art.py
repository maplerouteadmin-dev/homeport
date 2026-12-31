#!/usr/bin/env python3
"""Makes crates/swrc-cli/src/presence_art.rs: the box art Discord shows for
each supported game while it plays (presence.rs).

    python -I tools/discord_art.py switchtdb.txt

switchtdb.txt is GameTDB's title list (https://www.gametdb.com/switchtdb.txt?LANG=EN,
"CODE = Name" lines). Each game in SUPPORTED (crates/swrc-profiles/src/support.rs)
is matched by name; PICK below settles names GameTDB has several codes or a
different spelling for. Every picture is checked to be there (coverM, then
cover; US, then EN, then JA). A game with no GameTDB cover can get any https
picture in URL (Nintendo's square icon from titledb, say). Games left without
a picture are printed: Discord then shows the name only.
"""
import re, subprocess, sys, unicodedata
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SUPPORT = ROOT / "crates/swrc-profiles/src/support.rs"
OUT = ROOT / "crates/swrc-cli/src/presence_art.rs"

# Title id -> GameTDB code, where the name alone doesn't settle it.
PICK = {
    "0100000000010000": "AAACA",  # Super Mario Odyssey
    "0100bde00862a000": "ALERA",  # Mario Tennis Aces
    "0100152000022000": "AABPA",  # Mario Kart 8 Deluxe
    "010069401adb8000": "BACCC",  # Unicorn Overlord (the one with a US cover)
    "01007330027ee000": "BABBE",  # Ultra Street Fighter II (US cover)
    "010015e00a1f8000": "AECZA",  # Golf Story
    "010081b01777c000": "A7QPA",  # Theatrhythm Final Bar Line
    # FireRed / LeafGreen: GameTDB has English, French, Spanish and
    # Japanese; German and Italian show the English cover.
    "0100554023408000": "BPUJB", "01004b3023412000": "BPUJC", "0100eb702342c000": "BPUJF",
    "01007f8023416000": "BPUJB", "010092302342a000": "BPUJB", "01006fa0233f8000": "BPUJA",
    "010034d02340e000": "BPUKB", "010087c02342e000": "BPUKC", "01002b5023434000": "BPUKF",
    "0100fd6023430000": "BPUKB", "01005c7023432000": "BPUKB", "0100f1e0233fa000": "BPUKA",
}
# Title id -> a whole https picture address (no GameTDB cover).
URL = {}


def norm(s):
    s = unicodedata.normalize("NFKD", s).encode("ascii", "ignore").decode().lower().replace("&", "and")
    return re.sub(r"[^a-z0-9]", "", s)


def there(url):
    r = subprocess.run(["curl", "-s", "-o", "NUL" if sys.platform == "win32" else "/dev/null", "-I", "-A", "Mozilla/5.0", "-w", "%{http_code}", url], capture_output=True, text=True)
    return r.stdout == "200"


def main():
    src = SUPPORT.read_text(encoding="utf-8")
    supported = re.findall(r'\("([0-9a-f]{16})", "([^"]+)"\)', src.split("pub const SUPPORTED")[1].split("];")[0])
    by_name = {}
    for line in open(sys.argv[1], encoding="utf-8"):
        if " = " in line and not line.startswith("TITLES"):
            code, name = line.rstrip("\n").split(" = ", 1)
            by_name.setdefault(norm(name), []).append(code)
    rows, missing = [], []
    for tid, name in supported:
        url = URL.get(tid)
        codes = [PICK[tid]] if tid in PICK else by_name.get(norm(name), [])
        for code in codes:
            if url:
                break
            for kind in ("coverM", "cover"):
                for region in ("US", "EN", "JA"):
                    u = f"https://art.gametdb.com/switch/{kind}/{region}/{code}.jpg"
                    if there(u):
                        url = u
                        break
                if url:
                    break
        if url:
            rows.append((tid, name, url))
        else:
            missing.append(name)
    lines = [
        "// Made by tools/discord_art.py from GameTDB's title list: don't edit by",
        "// hand, run it again (a new supported game, a better picture).",
        "",
        "/// Title id -> the picture Discord shows while it plays (box art).",
        "pub const ART: &[(u64, &str)] = &[",
    ]
    for tid, name, url in rows:
        lines.append(f'    (0x{tid}, "{url}"), // {name}')
    lines.append("];")
    OUT.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"{len(rows)} pictures written to {OUT}")
    for m in missing:
        print("no picture:", m)


if __name__ == "__main__":
    main()
