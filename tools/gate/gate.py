#!/usr/bin/env python3
"""The local test gate (audit T1, T3, T4). Run it through tools/gate.sh.

One command runs the full test set the same way every time and writes ONE
result file (default gate-result.txt in the repository root, untracked) with
exact counts per crate and every test that did not run, by name. Handovers
and releases quote that file.

Modes
  (default)  Windows: every test except the ones that open network ports.
             Linux:   every test.
  --net      only the tests that open network ports. From Windows they run in
             WSL (a fresh copy of the commit), because every port opened on
             Windows can put a firewall question on the user's screen.
  --all      Windows: both of the above, one result file.

Options
  -p CRATE   test only this crate (repeatable). The result says PARTIAL: it is
             not a release gate.
  --out F    the result file.
  --jobs N   cargo build jobs (default 2, GATE_JOBS).
  --debug    debug build (default: release, like CI and the packages).
  --no-integrity   skip the working-tree hash check and git fsck.
  --no-rerun       don't rerun failures to tell flaky ones apart.

What a result counts
  passed/failed/ignored as cargo reports them, except that a test which
  reported NOT RUN (homebrew program missing, no C compiler, no GPU: see
  crates/swrc-runtime/src/not_run.rs) is moved from passed to not_run.
  skipped = tests the gate left out on purpose (port-opening tests on Windows).
  A failure that passes when run again alone is listed as flaky, not failed.

RESULT is PASS (nothing failed, nothing left out), PASS-WITH-GAPS (nothing
failed, but some tests did not run or were skipped: the file lists them),
FAIL, or INCOMPLETE (the gate could not finish, e.g. not enough memory).
"""
import argparse
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, HERE)
import net_tests  # noqa: E402

WINDOWS = os.name == "nt"
MIN_FREE_GB = float(os.environ.get("GATE_MIN_FREE_GB", "8"))
WAIT_FREE_MIN = float(os.environ.get("GATE_WAIT_FREE_MIN", "15"))


def git(*a, inp=None, check=True):
    r = subprocess.run(["git", "-C", ROOT, *a], input=inp, capture_output=True)
    if check and r.returncode:
        raise RuntimeError(f"git {' '.join(a)}: {r.stderr.decode(errors='replace')}")
    return r.stdout.decode(errors="replace")


def git_blob(sha):
    return subprocess.run(["git", "-C", ROOT, "cat-file", "blob", sha], capture_output=True).stdout


def free_gb():
    try:
        if WINDOWS:
            out = subprocess.run(["powershell", "-NoProfile", "-Command",
                                  "(Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory"],
                                 capture_output=True, text=True).stdout
            return int(out.strip()) / 1024 / 1024
        for line in open("/proc/meminfo"):
            if line.startswith("MemAvailable:"):
                return int(line.split()[1]) / 1024 / 1024
    except Exception:
        pass
    return None


def wait_for_memory(log):
    """True once MIN_FREE_GB is free; gives up after WAIT_FREE_MIN minutes."""
    end = time.time() + WAIT_FREE_MIN * 60
    while True:
        f = free_gb()
        if f is None or f >= MIN_FREE_GB:
            return True, f
        if time.time() > end:
            return False, f
        log(f"waiting for memory: {f:.1f} GB free, need {MIN_FREE_GB} GB")
        time.sleep(30)


# ---------------------------------------------------------------- integrity

def integrity(full_fsck=False):
    """Working-tree files vs git's hashes (catches zero-filled files), and fsck."""
    res = {"damaged": [], "changed": [], "fsck": "not run"}
    staged = {}
    for line in git("ls-files", "-s", "-z").split("\0"):
        if not line:
            continue
        meta, path = line.split("\t", 1)
        mode, sha, _stage = meta.split()
        if mode.startswith("120") or mode == "160000":
            continue  # links and submodules
        staged[path] = sha
    paths = [p for p in staged if os.path.isfile(os.path.join(ROOT, p))]
    out = git("hash-object", "--stdin-paths", inp="\n".join(paths).encode()).split()
    suspects = [p for p, h in zip(paths, out) if h != staged[p]]
    # Files committed with CRLF (or other bytes the filters would change)
    # match git's blob unfiltered: they are unchanged.
    if suspects:
        raw = git("hash-object", "--no-filters", "--stdin-paths", inp="\n".join(suspects).encode()).split()
        suspects = [p for p, h in zip(suspects, raw) if h != staged[p]]
    for p in suspects:
        data = open(os.path.join(ROOT, p), "rb").read()
        if data and data.count(0) == len(data):
            res["damaged"].append(f"{p} (all zero bytes)")
        elif b"\0" * 4096 in data and b"\0" * 4096 not in git_blob(staged[p]):
            res["damaged"].append(f"{p} (a run of zero bytes git doesn't have)")
        else:
            res["changed"].append(p)
    missing = [p for p in staged if not os.path.lexists(os.path.join(ROOT, p))]
    res["changed"] += [f"{p} (missing)" for p in missing]
    args = ["fsck", "--no-dangling"] + ([] if full_fsck else ["--connectivity-only"])
    r = subprocess.run(["git", "-C", ROOT, *args], capture_output=True, text=True)
    bad = [l for l in (r.stdout + r.stderr).splitlines() if l.strip() and not l.startswith("Checking")]
    res["fsck"] = "clean" if r.returncode == 0 and not bad else "PROBLEMS: " + "; ".join(bad[:5])
    return res


# ---------------------------------------------------------------- cargo

def cargo_env(not_run_log, require_homebrew):
    env = dict(os.environ)
    env["SWRC_NOT_RUN_LOG"] = not_run_log
    if require_homebrew:
        env["SWRC_REQUIRE_HOMEBREW"] = "1"
    else:
        env.pop("SWRC_REQUIRE_HOMEBREW", None)
    env.setdefault("CARGO_TERM_COLOR", "never")
    env["CARGO_TERM_COLOR"] = "never"
    env.setdefault("CARGO_TARGET_DIR", os.path.join(ROOT, "target-gate"))
    return env


def test_binaries(cargo_args, env, log):
    """Builds every test binary; returns ({exe stem: package}, build_ok, messages)."""
    cmd = ["cargo", "test", *cargo_args, "--no-run", "--message-format=json-render-diagnostics"]
    log("build: " + " ".join(cmd))
    p = subprocess.run(cmd, cwd=ROOT, env=env, capture_output=True, text=True, errors="replace")
    stems = {}
    for line in p.stdout.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get("reason") == "compiler-artifact" and m.get("executable") and m.get("profile", {}).get("test"):
            name = package_name(m["package_id"])
            stem = os.path.splitext(os.path.basename(m["executable"]))[0]
            stems[stem] = (name, m["executable"])
    return stems, p.returncode == 0, p.stderr[-6000:]


def package_name(pkg):
    """Cargo package ids: 'path+file:///x/crates/swrc-gui#0.4.8',
    'path+file:///x/y#swrc-gui@0.4.8', or the old 'swrc-gui 0.4.8 (path+...)'."""
    m = re.search(r"#([^@#/]+)@[^#]*$", pkg)
    if m:
        return m.group(1)
    m = re.match(r"^(\S+) \S+ \(", pkg)
    if m:
        return m.group(1)
    return pkg.split("#", 1)[0].rstrip("/").rsplit("/", 1)[-1]


RUNNING = re.compile(r"^\s*Running (?:unittests )?(\S+) \((.+)\)\s*$")
DOCTEST = re.compile(r"^\s*Doc-tests (\S+)\s*$")
RESULT = re.compile(r"^test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out")
TESTLINE = re.compile(r"^test (\S+)(?: - .*)? \.\.\. (ok|FAILED|ignored(?:, (.*))?)\s*$")


class Parser:
    """Reads cargo test's output line by line: per-crate counts, failures, ignored."""

    def __init__(self, stems):
        self.stems, self.crates, self.failed, self.ignored, self.cur = stems, {}, [], [], None

    def feed(self, line):
        m = RUNNING.match(line)
        if m:
            stem = os.path.splitext(os.path.basename(m.group(2).strip()))[0]
            crate, exe = self.stems.get(stem, (stem.rsplit("-", 1)[0], None))
            self.cur = {"crate": crate, "exe": exe, "stem": stem}
            return
        m = DOCTEST.match(line)
        if m:
            self.cur = {"crate": m.group(1).replace("_", "-"), "exe": None, "stem": "doctest", "doc": True}
            return
        m = TESTLINE.match(line)
        if m and self.cur:
            name, status = m.group(1), m.group(2)
            if status == "FAILED":
                self.failed.append({"crate": self.cur["crate"], "test": name, "exe": self.cur["exe"],
                                    "doc": self.cur.get("doc", False)})
            elif status.startswith("ignored"):
                self.ignored.append(f"{self.cur['crate']}: {name}" + (f" ({m.group(3)})" if m.group(3) else ""))
            return
        m = RESULT.match(line)
        if m and self.cur:
            c = self.crates.setdefault(self.cur["crate"], new_counts())
            c["passed"] += int(m.group(2)); c["failed"] += int(m.group(3)); c["ignored"] += int(m.group(4))
            c["binaries"] += 1


def new_counts():
    return {"passed": 0, "failed": 0, "ignored": 0, "not_run": 0, "skipped": 0, "binaries": 0}


def run_tests(cargo_args, test_args, env, stems, logfile, log):
    cmd = ["cargo", "test", *cargo_args, "--no-fail-fast", "--", *test_args]
    log("test: cargo test " + " ".join(cargo_args) + f" --no-fail-fast -- ({len(test_args)} test arguments)")
    parser = Parser(stems)
    with open(logfile, "a", encoding="utf-8", errors="replace") as lf:
        lf.write("$ " + " ".join(cmd) + "\n")
        p = subprocess.Popen(cmd, cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             text=True, errors="replace")
        for line in p.stdout:
            lf.write(line)
            parser.feed(line)
        code = p.wait()
    return parser.crates, parser.failed, parser.ignored, code


def rerun(failed, env, log):
    """Runs each failure once more alone: passes -> flaky."""
    really, flaky = [], []
    for f in failed:
        if not f["exe"]:
            really.append(f); continue
        log(f"rerun: {f['crate']} {f['test']}")
        r = subprocess.run([f["exe"], f["test"], "--exact"], cwd=ROOT, env=env, capture_output=True, text=True, errors="replace")
        (flaky if r.returncode == 0 and "1 passed" in r.stdout else really).append(f)
    return really, flaky


def read_not_run(path, stems):
    out = []
    if not os.path.exists(path):
        return out
    seen = set()
    for line in open(path, encoding="utf-8", errors="replace"):
        parts = line.rstrip("\n").split("\t")
        if len(parts) < 5 or parts[0] != "NOT RUN":
            continue
        _, stem, test, kind, why = parts[:5]
        crate = stems.get(stem, (stem.rsplit("-", 1)[0], None))[0]
        if (crate, test) in seen:
            continue
        seen.add((crate, test))
        out.append({"crate": crate, "test": test, "kind": kind, "why": why})
    return out


# ---------------------------------------------------------------- one run

def run_section(name, opts, test_filter, skip, log):
    """Builds and runs the tests; returns the section's data."""
    t0 = time.time()
    sec = {"name": name, "system": f"{platform.system()} {platform.release()} ({platform.machine()})",
           "crates": {}, "failed": [], "flaky": [], "ignored": [], "not_run": [], "skipped": [],
           "status": "INCOMPLETE", "notes": []}
    ok, f = wait_for_memory(log)
    if not ok:
        sec["notes"].append(f"not started: {f:.1f} GB memory free after {WAIT_FREE_MIN:.0f} minutes, need {MIN_FREE_GB} GB")
        return sec
    if f is not None:
        sec["notes"].append(f"{f:.1f} GB memory free at start")
    hb = subprocess.run(["bash", os.path.join(ROOT, "tools", "build_homebrew.sh"), "--check"],
                        capture_output=True, text=True).stdout.split("\n")
    missing_hb = [l.split()[-1] for l in hb if l.startswith("NOT BUILT")]
    require = not missing_hb
    sec["homebrew"] = "all built: SWRC_REQUIRE_HOMEBREW=1 (a missing one fails)" if require else \
        f"NOT BUILT: {', '.join(missing_hb)} (their tests report NOT RUN; build with tools/build_homebrew.sh)"
    nr_log = os.path.join(tempfile.gettempdir(), f"gate-notrun-{os.getpid()}-{name}.txt")
    if os.path.exists(nr_log):
        os.remove(nr_log)
    env = cargo_env(nr_log, require)
    sec["target"] = env["CARGO_TARGET_DIR"]
    cargo_args = (["--workspace"] if not opts.package else sum((["-p", p] for p in opts.package), [])) + \
        ([] if opts.debug else ["--release"]) + ["-j", str(opts.jobs)]
    stems, built, msgs = test_binaries(cargo_args, env, log)
    if not built:
        sec["status"] = "FAIL"
        sec["notes"].append("BUILD FAILED:\n" + msgs)
        return sec
    test_args = []
    if test_filter is not None:
        if not test_filter:
            sec["status"] = "PASS"; sec["notes"].append("no tests selected"); return sec
        test_args += list(test_filter) + ["--exact"]
    if skip:
        for s in skip:
            test_args += ["--skip", s]
        if "--exact" not in test_args:
            test_args.append("--exact")
    crates, failed, ignored, code = run_tests(cargo_args, test_args, env, stems, opts.log, log)
    if not crates:
        sec["notes"].append(f"cargo test printed no results (exit {code}); see the log")
        return sec
    if failed and not opts.no_rerun:
        failed, flaky = rerun(failed, env, log)
    else:
        flaky = []
    for f in flaky:
        c = crates[f["crate"]]; c["failed"] -= 1; c["passed"] += 1
    sec["failed"] = [f"{f['crate']}: {f['test']}" for f in failed]
    sec["flaky"] = [f"{f['crate']}: {f['test']}" for f in flaky]
    sec["ignored"] = ignored
    for n in read_not_run(nr_log, stems):
        c = crates.setdefault(n["crate"], new_counts())
        c["passed"] -= 1; c["not_run"] += 1
        sec["not_run"].append(f"{n['crate']}: {n['test']} [{n['kind']}] {n['why']}")
    if os.path.exists(nr_log):
        os.remove(nr_log)
    labels = getattr(opts, "skip_labels", {})
    sec["skipped"] = [f"{'/'.join(labels.get(s, ['?']))}: {s} (opens a network port: tools/gate.sh --net runs it in WSL)"
                      for s in (skip or [])]
    sec["skipped_count"] = len(skip or [])
    sec["crates"] = crates
    if failed or (code and not flaky and not failed):
        sec["status"] = "FAIL"
        if code and not failed:
            sec["notes"].append(f"cargo test exited {code} without a failed test line; see the log")
    elif sec["not_run"] or skip:
        sec["status"] = "PASS-WITH-GAPS"
    else:
        sec["status"] = "PASS"
    sec["seconds"] = round(time.time() - t0)
    return sec


def run_net_in_wsl(opts, names, log):
    """Windows: runs the port-opening tests in WSL on a fresh copy of the commit."""
    sec = {"name": "net (WSL)", "status": "INCOMPLETE", "notes": [], "crates": {}, "failed": [], "flaky": [],
           "ignored": [], "not_run": [], "skipped": []}
    if not shutil.which("wsl.exe") and not shutil.which("wsl"):
        sec["notes"].append("WSL not found: the port-opening tests did not run")
        return sec
    work = os.path.join(os.environ.get("CARGO_TARGET_DIR", os.path.join(ROOT, "target-gate")), "gate-wsl")
    os.makedirs(work, exist_ok=True)
    tree = git("stash", "create").strip() or "HEAD"
    tar = os.path.join(work, "src.tar")
    subprocess.run(["git", "-C", ROOT, "archive", "--format=tar", "-o", tar, tree], check=True)
    # Homebrew programs are untracked build outputs: the port tests don't need them.
    out = os.path.join(work, "net.json")
    if os.path.exists(out):
        os.remove(out)
    def wsl_path(p):
        p = os.path.abspath(p).replace("\\", "/")
        return f"/mnt/{p[0].lower()}{p[2:]}" if re.match(r"^[A-Za-z]:", p) else p
    distro = os.environ.get("GATE_WSL_DISTRO", "Ubuntu-24.04")
    cmd = ["wsl.exe", "-d", distro, "-u", "root", "--", "bash", wsl_path(os.path.join(HERE, "wsl_net.sh")),
           wsl_path(tar), wsl_path(out), str(opts.jobs), "debug" if opts.debug else "release"] + list(opts.package)
    log("wsl: " + " ".join(cmd))
    env = dict(os.environ, MSYS_NO_PATHCONV="1")
    with open(opts.log, "a", encoding="utf-8", errors="replace") as lf:
        lf.write("$ " + " ".join(cmd) + "\n"); lf.flush()
        code = subprocess.run(cmd, stdout=lf, stderr=subprocess.STDOUT, env=env).returncode
    if not os.path.exists(out):
        sec["notes"].append(f"WSL run gave no result (exit {code}); see the log")
        return sec
    data = json.load(open(out, encoding="utf-8"))
    data["name"] = "net (WSL)"
    data["source"] = f"git archive of {tree[:12]}" + (" (with uncommitted changes)" if tree != "HEAD" else "")
    return data


# ---------------------------------------------------------------- result file

def totals(sections):
    t = {"passed": 0, "failed": 0, "ignored": 0, "not_run": 0, "skipped": 0, "flaky": 0}
    for s in sections:
        for c in s.get("crates", {}).values():
            for k in ("passed", "failed", "ignored", "not_run"):
                t[k] += c[k]
        t["flaky"] += len(s.get("flaky", []))
    # Skipped on Windows but run in the WSL section = covered, not a gap.
    ran_in_net = any(s["name"].startswith("net") and s["status"] in ("PASS", "PASS-WITH-GAPS") for s in sections)
    for s in sections:
        if not (ran_in_net and s.get("skipped")):
            t["skipped"] += s.get("skipped_count", 0)
    return t, ran_in_net


def overall(sections, integ, partial):
    st = [s["status"] for s in sections]
    if integ and integ["damaged"]:
        return "FAIL"
    if "FAIL" in st:
        return "FAIL"
    if "INCOMPLETE" in st:
        return "INCOMPLETE"
    t, ran_in_net = totals(sections)
    gaps = t["not_run"] > 0 or t["skipped"] > 0 or partial
    return "PASS-WITH-GAPS" if gaps else "PASS"


def write_result(path, head, integ, sections, partial):
    t, ran_in_net = totals(sections)
    L = []
    L.append("# Homeport test gate (tools/gate.sh)")
    for k, v in head.items():
        L.append(f"{k}: {v}")
    if partial:
        L.append("scope: PARTIAL (-p " + " -p ".join(partial) + "): not a release gate")
    else:
        L.append("scope: whole workspace")
    if integ:
        L.append("")
        L.append("## Working tree")
        L.append(f"damaged files: {len(integ['damaged'])}")
        L += [f"  DAMAGED {d}" for d in integ["damaged"]]
        L.append(f"uncommitted changes: {len(integ['changed'])}")
        L += [f"  {c}" for c in integ["changed"][:50]]
        if len(integ["changed"]) > 50:
            L.append(f"  ... and {len(integ['changed']) - 50} more")
        L.append(f"git fsck: {integ['fsck']}")
    for s in sections:
        L.append("")
        L.append(f"## {s['name']}: {s['status']}")
        for k in ("system", "source", "target", "homebrew", "seconds"):
            if s.get(k) is not None:
                L.append(f"{k}: {s[k]}")
        L += [f"note: {n}" for n in s.get("notes", [])]
        if s.get("crates"):
            L.append(f"{'crate':<22} {'passed':>7} {'failed':>7} {'ignored':>8} {'not_run':>8}")
            for name in sorted(s["crates"]):
                c = s["crates"][name]
                L.append(f"{name:<22} {c['passed']:>7} {c['failed']:>7} {c['ignored']:>8} {c['not_run']:>8}")
        for title, key in (("FAILED", "failed"), ("flaky (failed, then passed alone)", "flaky"),
                           ("NOT RUN (counted out of passed)", "not_run"), ("skipped by the gate", "skipped"),
                           ("ignored (#[ignore])", "ignored")):
            items = s.get(key) or []
            if items:
                L.append(f"{title}: {len(items)}")
                L += [f"  {i}" for i in items]
    L.append("")
    L.append("## Total")
    L.append(f"passed {t['passed']}  failed {t['failed']}  ignored {t['ignored']}  not_run {t['not_run']}  "
             f"skipped {t['skipped']}  flaky {t['flaky']}"
             + ("  (port-opening tests skipped on Windows ran in WSL)" if ran_in_net else ""))
    res = overall(sections, integ, partial)
    L.append(f"RESULT: {res}")
    open(path, "w", encoding="utf-8", newline="\n").write("\n".join(L) + "\n")
    return res, t


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--net", action="store_true")
    ap.add_argument("--all", action="store_true")
    ap.add_argument("-p", "--package", action="append", default=[])
    ap.add_argument("--out", default=os.path.join(ROOT, "gate-result.txt"))
    ap.add_argument("--jobs", type=int, default=int(os.environ.get("GATE_JOBS", "2")))
    ap.add_argument("--debug", action="store_true")
    ap.add_argument("--no-integrity", action="store_true")
    ap.add_argument("--full-fsck", action="store_true")
    ap.add_argument("--no-rerun", action="store_true")
    ap.add_argument("--json-section", help=argparse.SUPPRESS)  # used inside WSL
    opts = ap.parse_args()
    opts.out = os.path.abspath(opts.out)
    os.makedirs(os.path.dirname(opts.out), exist_ok=True)
    opts.log = os.path.splitext(opts.out)[0] + ".log"

    def log(msg):
        line = f"[gate {time.strftime('%H:%M:%S')}] {msg}"
        print(line, flush=True)
        with open(opts.log, "a", encoding="utf-8") as lf:
            lf.write(line + "\n")

    found = net_tests.scan_with_crates()
    if opts.package:
        found = {k: v for k, v in found.items() if k[0] in opts.package}
    net = sorted({name for (_crate, name) in found})
    opts.skip_labels = {}
    for (crate, name) in found:
        opts.skip_labels.setdefault(name, []).append(crate)

    if opts.json_section:  # inside WSL: only the port tests, write the section as JSON
        open(opts.log, "w").close()
        sec = run_section("net", opts, net, None, log)
        json.dump(sec, open(opts.json_section, "w", encoding="utf-8"), indent=1)
        return 0

    open(opts.log, "w").close()
    t0 = time.time()
    head = {
        "commit": git("rev-parse", "HEAD").strip(),
        "branch": git("rev-parse", "--abbrev-ref", "HEAD").strip(),
        "subject": git("log", "-1", "--format=%s").strip(),
        "started": time.strftime("%Y-%m-%d %H:%M:%S"),
        "system": f"{platform.system()} {platform.release()}",
        "rust": subprocess.run(["rustc", "--version"], cwd=ROOT, capture_output=True, text=True).stdout.strip(),
        "profile": "debug" if opts.debug else "release",
        "mode": "--all" if opts.all else "--net" if opts.net else "default",
        "log": opts.log,
    }
    integ = None
    if not opts.no_integrity:
        log("integrity: working tree vs git, git fsck")
        integ = integrity(opts.full_fsck)
        head["dirty"] = "yes" if integ["changed"] else "no"
    sections = []
    if not opts.net:
        skip = net if WINDOWS else None
        sections.append(run_section("tests" + (" (Windows, port-opening tests skipped)" if WINDOWS else ""),
                                    opts, None, skip, log))
    if opts.net or (opts.all and WINDOWS):
        if WINDOWS:
            sections.append(run_net_in_wsl(opts, net, log))
        else:
            sections.append(run_section("net", opts, net, None, log))
    head["seconds"] = round(time.time() - t0)
    res, t = write_result(opts.out, head, integ, sections, opts.package)
    print(f"gate: {res}: passed {t['passed']} failed {t['failed']} ignored {t['ignored']} "
          f"not_run {t['not_run']} skipped {t['skipped']} flaky {t['flaky']} ({head['seconds']} s) -> {opts.out}")
    return {"PASS": 0, "PASS-WITH-GAPS": 0, "FAIL": 1}.get(res, 2)


if __name__ == "__main__":
    sys.exit(main())
