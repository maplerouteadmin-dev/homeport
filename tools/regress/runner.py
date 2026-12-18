"""Runs one game headless on a throwaway copy of a save and keeps small pictures.

Everything a run writes (saves, shader cache, settings, profiles, log) goes
into its own folder under the work folder. The game's folder is only read.
"""
import ctypes
import datetime
import os
import re
import shutil
import struct
import subprocess
import sys
import time

from PIL import Image

PIC = (640, 360)
WIN = sys.platform == "win32"


# ---- the machine: memory, other programs, load -------------------------------

def free_gb():
    if WIN:
        class M(ctypes.Structure):
            _fields_ = [("len", ctypes.c_ulong), ("load", ctypes.c_ulong)] + [
                (n, ctypes.c_ulonglong) for n in ("tp", "ap", "tpf", "apf", "tv", "av", "ae")]
        m = M()
        m.len = ctypes.sizeof(M)
        ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(m))
        return m.ap / 2**30
    for line in open("/proc/meminfo"):
        if line.startswith("MemAvailable"):
            return int(line.split()[1]) / 2**20
    return 0.0


class DiskFull(Exception):
    """Too little room left on the drive the checks write to."""


def check_disk(cfg):
    """A full disk cuts files short, which looks like a game's fault: stop first."""
    need, free = cfg.get("min_free_disk_gb", 5), shutil.disk_usage(cfg["work"]).free / 2**30
    if free < need:
        raise DiskFull(f"STOPPED: the drive of the work folder ({cfg['work']}) has {free:.1f} GB free; "
                       f"the checks need {need} GB. Nothing was judged after this point.")


def _ft(f):
    return (f.dwHighDateTime << 32 | f.dwLowDateTime) / 1e7


def cpu_times():
    """(busy, total) CPU seconds of the whole machine since it started."""
    if WIN:
        from ctypes import wintypes as w
        i, k, u = w.FILETIME(), w.FILETIME(), w.FILETIME()
        ctypes.windll.kernel32.GetSystemTimes(ctypes.byref(i), ctypes.byref(k), ctypes.byref(u))
        total = _ft(k) + _ft(u)  # the kernel's time includes idle time
        return total - _ft(i), total
    v = [int(x) / 100 for x in open("/proc/stat").readline().split()[1:9]]
    return sum(v) - v[3] - v[4], sum(v)


def process_cpu(p):
    """CPU seconds a running child has used."""
    try:
        if WIN:
            from ctypes import wintypes as w
            t = [w.FILETIME() for _ in range(4)]
            ok = ctypes.windll.kernel32.GetProcessTimes(w.HANDLE(int(p._handle)), *map(ctypes.byref, t))
            return _ft(t[2]) + _ft(t[3]) if ok else None
        v = open(f"/proc/{p.pid}/stat").read().rsplit(")", 1)[1].split()
        return (int(v[11]) + int(v[12])) / 100
    except OSError:
        return None


def _out(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, errors="replace", timeout=60).stdout
    except (OSError, subprocess.TimeoutExpired):
        return ""


def blocked_by(wait):
    """Why a run must not start now, or None."""
    quiet = wait.get("quiet_file")
    if quiet and os.path.exists(quiet):
        return "the quiet file exists"
    need = wait.get("min_free_gb", 8.5)
    if free_gb() < need:
        return f"only {free_gb():.1f} GB of memory free ({need} needed)"
    names = _out(["tasklist", "/fo", "csv", "/nh"] if WIN else ["ps", "-eo", "comm="]).lower()
    for n in wait.get("not_while", []):
        if n.lower() in names:
            return f"{n} is running"
    if wait.get("not_while_playing", True) and "swrc" in names:
        # Someone playing: an `swrc run` with a window.
        q = ("Get-CimInstance Win32_Process -Filter \"name like '%swrc%'\" | "
             "ForEach-Object { $_.CommandLine }")
        lines = _out(["powershell", "-NoProfile", "-Command", q] if WIN else ["ps", "-eo", "args="])
        for c in lines.splitlines():
            if re.search(r"swrc\S*\"?\s+run\s", c) and "--headless" not in c:
                return "a game is being played"
    return None


def wait_until_free(wait, say=print):
    """True once a run may start; False after wait.max_minutes."""
    end = time.time() + 60 * wait.get("max_minutes", 60)
    last = None
    while True:
        why = blocked_by(wait)
        if why is None:
            return True
        if why.split(" ")[0] != last:
            say(f"  waiting: {why}")
            last = why.split(" ")[0]
        if time.time() > end:
            return False
        time.sleep(10)


# ---- one run -----------------------------------------------------------------

def clock_env(text):
    """SWRC_DAYS and SWRC_TIMEZONE that make the game's clock read `text`
    ("2026-12-16 12:00") when it starts: daylight, seasons and daily events
    stay the same whenever the check runs."""
    want = datetime.datetime.strptime(text, "%Y-%m-%d %H:%M")
    now = datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None)
    secs = (want.hour * 60 + want.minute) - (now.hour * 60 + now.minute)
    if secs > 720:
        secs -= 1440
    if secs <= -720:
        secs += 1440
    local = now + datetime.timedelta(minutes=secs)
    sign = "-" if secs > 0 else ""  # POSIX: hours west of UTC
    return {"SWRC_DAYS": str((want.date() - local.date()).days),
            "SWRC_TIMEZONE": f"CHK{sign}{abs(secs) // 60}:{abs(secs) % 60:02}"}


def _complete(path):
    with open(path, "rb") as f:
        head = f.read(6)
    return len(head) == 6 and struct.unpack("<I", head[2:6])[0] == os.path.getsize(path)


def _shrink(shots, pics, keep):
    """Turns finished screenshots into small JPEGs (8 to 15 MB each otherwise)."""
    if not os.path.isdir(shots):
        return
    for name in sorted(os.listdir(shots)):
        m = re.fullmatch(r"frame_(\d+)\.bmp", name)
        src = os.path.join(shots, name)
        if not m:
            continue
        try:
            if not _complete(src):
                continue
            n = int(m.group(1))
            if keep(n):
                with Image.open(src) as im:
                    im.convert("RGB").resize(PIC, Image.Resampling.BOX).save(
                        os.path.join(pics, f"{n:05}.jpg"), quality=90, subsampling=0)
            os.remove(src)
        except OSError:
            pass  # still being written: next time


def spread(game, checkpoint):
    """How far from a checkpoint known good pictures are taken."""
    return game.get("spread", {}).get(str(checkpoint), game.get("span", 60))


def wanted_frames(game):
    """Which frames are kept: those around the checkpoints."""
    every, span = game.get("every", 20), game.get("span", 60)
    cps = {c: max(span, spread(game, c)) for c in game.get("checkpoints", [])}
    return lambda n: not cps or any(abs(n - c) <= s + every // 2 for c, s in cps.items())


def run_game(game, cfg, folder, settings_text="", env=None, keep=None, say=print):
    """Runs `game` (a games.toml entry) in `folder`; returns what happened."""
    shutil.rmtree(folder, ignore_errors=True)
    pics, shots = os.path.join(folder, "pics"), os.path.join(folder, "shots")
    for d in ("pics", "save", "appdata", "tmp"):
        os.makedirs(os.path.join(folder, d))
    if game.get("save"):
        src = os.path.join(cfg["saves_root"], game["save"])
        if not os.path.isdir(src):
            return {"not_run": f"no save copy {game['save']!r} in saves_root"}
        shutil.copytree(src, os.path.join(folder, "save"), dirs_exist_ok=True)
    g = os.path.join(cfg["games_root"], game["folder"])
    module = os.path.join(g, "recomp", "game.dll" if WIN else "game.so")
    if not os.path.exists(module):
        return {"not_run": f"no prepared game in {game['folder']!r}"}
    with open(os.path.join(folder, "settings.toml"), "w", encoding="utf-8") as f:
        f.write(settings_text)
    j = lambda *p: os.path.abspath(os.path.join(folder, *p))
    e = {k: v for k, v in os.environ.items() if not k.upper().startswith("SWRC_")}
    e.update(SWRC_SHOT_EVERY=str(game.get("every", 20)), SWRC_SHOT_MAX="100000",
             SWRC_STALL_SECS=str(game.get("stall_secs", 120)), SWRC_PRESS=game.get("press", ""),
             SWRC_USERS="1", SWRC_USER="1", SWRC_PICK="0", SWRC_LDN="0", SWRC_SEED="1",
             SWRC_PROFILES=j("profiles.json"), SWRC_SETTINGS=j("settings.toml"),
             SWRC_SHADER_CACHE=j("shaders"), SWRC_XLATE=cfg["xlate"],
             APPDATA=j("appdata"), XDG_CONFIG_HOME=j("appdata"), TMP=j("tmp"), TEMP=j("tmp"))
    if cfg.get("pin_seed", True) is False or game.get("seed") is False:
        del e["SWRC_SEED"]
    e.update(clock_env(game.get("clock", "2026-12-16 12:00")))
    e.update({k: str(v) for k, v in game.get("env", {}).items()})
    e.update({k: str(v) for k, v in (env or {}).items()})
    cmd = [cfg["swrc"], "run", "--lenient", "--module", module, "--romfs", os.path.join(g, "romfs.bin"),
           "--saves", "save", "--headless", "--mute", "--exit-after-frames", str(game["frames"]), "--log", "run.log"]
    if os.path.isdir(os.path.join(g, "fonts")):
        cmd += ["--shared-fonts", os.path.join(g, "fonts")]
    keep = keep or wanted_frames(game)
    t0, own = time.time(), 0.0
    busy0, total0 = cpu_times()
    timed_out = False
    with open(j("out.log"), "wb") as out:
        p = subprocess.Popen(cmd, cwd=folder, env=e, stdout=out, stderr=out, stdin=subprocess.DEVNULL)
        try:
            while p.poll() is None:
                time.sleep(0.5)
                own = process_cpu(p) or own
                _shrink(shots, pics, keep)
                check_disk(cfg)
                if time.time() - t0 > game.get("timeout", 600):
                    timed_out = True
                    p.kill()
                    p.wait()
        finally:
            if p.poll() is None:  # interrupted: never leave the game behind
                p.kill()
                p.wait()
                for d in ("shots", "shaders", "save"):
                    shutil.rmtree(j(d), ignore_errors=True)
    busy1, total1 = cpu_times()
    _shrink(shots, pics, keep)
    for d in ("shots", "shaders", "save", "appdata", "tmp"):
        shutil.rmtree(j(d), ignore_errors=True)
    log = ""
    for name in ("run.log", "out.log"):
        if os.path.exists(j(name)):
            log += open(j(name), encoding="utf-8", errors="replace").read()
    r = read_log(log)
    r.update(exit="timeout" if timed_out else p.returncode, secs=round(time.time() - t0),
             other_load=round(100 * max(0.0, busy1 - busy0 - own) / max(1.0, total1 - total0)))
    return r


# ---- what the log says -------------------------------------------------------

FATAL = re.compile(r"fatal|host crash|\[stall\]|panicked|aborted|memory allocation of|device lost", re.I)
NOTABLE = re.compile(r"fail|error|skipped|unsupported|not supported|unimplemented|missing|invalid|unknown|stubbed|garbage|no vertex program", re.I)


def kind(line):
    """A log line without what changes from run to run (and without paths)."""
    line = re.sub(r"[A-Za-z]:[\\/][^\s,;)]*(?: [^\s,;)]*[\\/][^\s,;)]*)*|/(?:[\w.-]+/)+[\w.-]*", "<path>", line.strip())
    line = re.sub(r"(?<![a-z0-9])(?:0x)?[0-9a-f]{5,}(?![a-z0-9])", "#", line, flags=re.I)
    line = re.sub(r"0x[0-9a-f]+", "#", line, flags=re.I)
    line = re.sub(r"bound \[.*\]", "bound [..]", line)  # which shader was late varies
    return re.sub(r"\d+(?:\.\d+)?", "#", line)[:160]


def read_log(log):
    fps = [(int(a), float(f)) for a, f in re.findall(r"frames (\d+)-\d+: ([\d.]+) fps", log)]
    frames = re.findall(r"swrc: (\d+) frames", log)
    fatal, notable = [], {}
    for line in log.splitlines():
        if line.startswith("Playing as"):
            continue
        if FATAL.search(line):
            fatal.append(kind(line))
        elif NOTABLE.search(line) and not line.startswith("[quirks]"):
            k = kind(line)
            notable[k] = notable.get(k, 0) + 1
    build = re.match(r"swrc [^\n]*? \(([^)]*)\)", log)
    return {"fps": fps, "frames": int(frames[-1]) if frames else 0, "fatal": sorted(set(fatal))[:10],
            "notable": notable, "build": build.group(1) if build else "?"}
