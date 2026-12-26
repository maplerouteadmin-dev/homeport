"""Writes Homeport's update feed for a release.

    python tools/release_feed.py VERSION BASE_URL DIST_DIR [DIST_DIR...] [--notes TEXT] (--min-version V | --require) [--out FILE]

min_version: a Homeport older than it must update before it prepares or
plays. Since 0.4.8 only flagged releases are required: --require sets it to
VERSION (only for a security fix, a server or protocol change, or a bug
that breaks games or data); otherwise give the current feed's min_version
with --min-version (or "" for none), so the update is optional. One of the
two must be given.

DIST_DIR may be PLATFORM=DIR (windows=dist/win linux=dist/homeport-linux):
its files are then marked for that platform only and served from
BASE_URL/PLATFORM/, so one feed serves both.
Lists every file in each DIST_DIR (the release's swrc-gui.exe, swrc.exe and
anything else they need) with its download address (BASE_URL/name) and
SHA-256. Upload the files and the feed (homeport-feed.json) to BASE_URL;
builds made with HOMEPORT_UPDATE_FEED=<the feed's https address> check it
at start, and players can also paste the address in Troubleshooting tools.
"""
import argparse
import hashlib
import json
import os


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("version")
    ap.add_argument("base_url")
    ap.add_argument("dist", nargs="+")
    ap.add_argument("--notes", default="")
    ap.add_argument("--min-version", default=None)
    ap.add_argument("--require", action="store_true")
    ap.add_argument("--out", default="homeport-feed.json")
    a = ap.parse_args()
    if not a.base_url.startswith("https://"):
        raise SystemExit("BASE_URL must be https://")
    files = []
    for dist in a.dist:
        platform, folder = "", dist
        if "=" in dist and not os.path.isdir(dist):
            platform, folder = dist.split("=", 1)
        for name in sorted(os.listdir(folder)):
            path = os.path.join(folder, name)
            if not os.path.isfile(path) or name.startswith("."):
                continue
            h = hashlib.sha256()
            with open(path, "rb") as f:
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    h.update(chunk)
            url = a.base_url.rstrip("/") + "/" + (platform + "/" if platform else "") + name
            entry = {"name": name, "url": url, "sha256": h.hexdigest()}
            if platform:
                entry["platform"] = platform
            files.append(entry)
    if not files:
        raise SystemExit("no files in " + " ".join(a.dist))
    with open(a.out, "w", encoding="utf-8") as f:
        feed = {"version": a.version, "notes": a.notes, "files": files}
        if a.require == (a.min_version is not None):
            raise SystemExit("give --require (a required update) or --min-version <the current feed's> (optional), not both")
        mv = a.version if a.require else a.min_version
        if mv:
            feed["min_version"] = mv
        json.dump(feed, f, indent=2)
    print(f"wrote {a.out}: {len(files)} files, version {a.version}, min_version {mv or 'none'}")


if __name__ == "__main__":
    main()
