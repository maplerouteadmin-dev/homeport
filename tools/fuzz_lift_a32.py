"""Differential test of the A32 (32-bit ARM) lifter against Unicorn.

Takes the distinct words of a decoder dump (examples/a32_coverage.rs
--dump), lifts each to C (examples/a32_liftfuzz.rs builds them into a DLL),
runs every one on random register states and compares registers, the next
PC, NZCV/GE/Q and (with --mem) memory with Unicorn. Mismatches are grouped
by encoding pattern.

usage: python tools/fuzz_lift_a32.py <words.tsv> <work dir> [--classes alu,branch,mem]
           [--max N] [--states K] [--seed S] [--mem]

Needs `pip install unicorn`.
"""
import argparse
import ctypes
import traceback
import os
import random
import struct
import subprocess
from collections import defaultdict

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_PROT_ALL
from unicorn import arm_const as A

ALU = {"Dp", "Movw", "Movt", "Mul", "HalfMul", "Div", "Clz", "Extend", "Rev", "Bfx", "Bfi", "Sat", "SatArith", "Pkh", "Sel",
       "Parallel", "Usad8", "Mrs", "MsrReg", "MsrImm", "Hint", "Barrier", "Clrex"}
BRANCH = {"B", "Bx", "BlxReg"}
MEMORY = {"Mem", "Block", "Swp", "LoadEx", "StoreEx"}
VFP = {"Vfp", "VmovImm", "Vcmp", "Vcvt", "Vrint", "Vsel", "VmovCoreS", "VmovCore2", "VmovScalar", "VdupCore", "Vmrs", "Vmsr"}
VFP_MEM = {"VMem", "VBlock"}
NEON = {"Neon"}
NEON_MEM = {"NeonMem"}


def family(name):
    f = name.split(".")[0]
    if f in ALU:
        return "alu"
    if f in BRANCH:
        return "branch"
    if f in MEMORY:
        return "mem"
    if f in VFP:
        return "vfp"
    if f in VFP_MEM:
        return "vfpmem"
    if f in NEON:
        return "neon"
    if f in NEON_MEM:
        return "neonmem"
    return None


# Guest memory [0, MEM); the code sits at CODE inside it so literal loads
# read the same words on both sides.
MEM = 0x400000
CODE = 0x300000
CPU_SIZE = 2048


def rand_r(r):
    k = r.random()
    if k < 0.25:
        return r.choice([0, 1, 2, 0xFFFFFFFF, 0x80000000, 0x7FFFFFFF, 0x8000, 0x7FFF, 0xFFFF, 0x10000, 31, 32, 33, 0xFF, 0x100, 64])
    if k < 0.5:
        return r.randint(0, 4096)
    return r.getrandbits(32)


SPECIAL32 = [0, 0x80000000, 0x3F800000, 0xBF800000, 0x7F800000, 0xFF800000, 0x7FC00000, 0x7F800001, 0x00000001,
             0x00800000, 0x7F7FFFFF, 0x3F000000, 0x40490FDB, 0x4B000000, 0x4F000000, 0xCF000000, 0x47000000, 0x46FFFE00]
SPECIAL64 = [0, 0x8000000000000000, 0x3FF0000000000000, 0xBFF0000000000000, 0x7FF0000000000000, 0x7FF8000000000000,
             0x0000000000000001, 0x3FE0000000000000, 0x41E0000000000000, 0xC1E0000000000000, 0x41DFFFFFFFC00000]


def rand_lane32(r):
    k = r.random()
    if k < 0.25:
        return r.choice(SPECIAL32)
    if k < 0.75:
        return struct.unpack("<I", struct.pack("<f", r.uniform(-1000, 1000) * (10 ** r.randint(-6, 3))))[0]
    return r.getrandbits(32)


def rand_d(r):
    k = r.random()
    if k < 0.5:
        return rand_lane32(r) | rand_lane32(r) << 32
    if k < 0.85:
        if r.random() < 0.25:
            return r.choice(SPECIAL64)
        return struct.unpack("<Q", struct.pack("<d", r.uniform(-1e6, 1e6) * (10 ** r.randint(-8, 2))))[0]
    return r.getrandbits(64)


def rand_state(r, mem):
    if mem:
        pick = lambda: r.choice([r.randint(0x1000, 0x30000) & ~3, r.randint(0, 64) * 4, r.randint(0x1000, 0x30000)])
        regs = [pick() for _ in range(15)]
        regs[13] = r.randint(0x10000, 0x30000) & ~7
    else:
        regs = [rand_r(r) for _ in range(15)]
    return {"r": regs, "nzcv": r.getrandbits(4), "ge": r.getrandbits(4), "q": r.getrandbits(1),
            "d": [rand_d(r) for _ in range(32)], "fnzcv": r.getrandbits(4)}


# FPSCR control bits (RMode, FZ) of every run (--fpscr-ctl).
CTL = 0


def to_cpu(st, buf):
    ctypes.memset(buf, 0, CPU_SIZE)
    for i, v in enumerate(st["r"]):
        struct.pack_into("<Q", buf, 8 * i, v)
    struct.pack_into("<Q", buf, 8 * 16, st["ge"])
    struct.pack_into("<Q", buf, 8 * 17, st["q"])
    n = st["nzcv"]
    struct.pack_into("<BBBB", buf, 256, (n >> 3) & 1, (n >> 2) & 1, (n >> 1) & 1, n & 1)
    struct.pack_into("<II", buf, 260, CTL, st["fnzcv"] << 28)
    for i, v in enumerate(st["d"]):
        struct.pack_into("<Q", buf, 272 + 8 * i, v)


def from_cpu(buf):
    x = struct.unpack_from("<18Q", buf, 0)
    n, z, c, v = struct.unpack_from("<BBBB", buf, 256)
    return {
        "r": list(x[:15]),
        "hi": [k for k in range(15) if x[k] >> 32],  # upper halves must stay zero
        "pc": x[15] & 0xFFFFFFFF,
        "ge": x[16] & 15,
        "q": x[17] & 1,
        "nzcv": (n & 1) << 3 | (z & 1) << 2 | (c & 1) << 1 | (v & 1),
        "d": list(struct.unpack_from("<32Q", buf, 272)),
        "fnzcv": struct.unpack_from("<I", buf, 264)[0] >> 27,
    }


REGS = [getattr(A, f"UC_ARM_REG_R{i}") for i in range(13)] + [A.UC_ARM_REG_SP, A.UC_ARM_REG_LR]
DREGS = [getattr(A, f"UC_ARM_REG_D{i}") for i in range(32)]


class Ref:
    def __init__(self, words):
        self.uc = Uc(UC_ARCH_ARM, UC_MODE_ARM)
        try:
            self.uc.ctl_set_cpu_model(A.UC_CPU_ARM_MAX)
        except Exception:
            pass
        self.uc.mem_map(0, MEM, UC_PROT_ALL)
        init = bytearray(bytes(random.Random(5).getrandbits(8) for _ in range(4096)) * (MEM // 4096))
        init[CODE:CODE + 4 * len(words)] = struct.pack("<%dI" % len(words), *words)
        self.init = bytes(init)

    def run(self, j, st):
        uc = self.uc
        uc.mem_write(0, self.init)
        uc.reg_write(A.UC_ARM_REG_CPSR, 0x10 | st["nzcv"] << 28 | st["q"] << 27 | st["ge"] << 16)
        for reg, v in zip(REGS, st["r"]):
            uc.reg_write(reg, v)
        uc.reg_write(A.UC_ARM_REG_C1_C0_2, 0xF00000)
        uc.reg_write(A.UC_ARM_REG_FPEXC, 0x40000000)
        uc.reg_write(A.UC_ARM_REG_FPSCR, st["fnzcv"] << 28 | CTL)
        for reg, v in zip(DREGS, st["d"]):
            uc.reg_write(reg, v)
        a = CODE + 4 * j
        try:
            uc.emu_start(a, a + 4, count=1)
        except Exception as e:
            if "FETCH_UNMAPPED" not in str(e):
                raise
        cpsr = uc.reg_read(A.UC_ARM_REG_CPSR)
        return {
            "r": [uc.reg_read(reg) for reg in REGS],
            "pc": uc.reg_read(A.UC_ARM_REG_PC),
            "nzcv": cpsr >> 28,
            "q": (cpsr >> 27) & 1,
            "ge": (cpsr >> 16) & 15,
            "mem": bytes(uc.mem_read(0, MEM)),
            "cpsr": cpsr,
            "d": [uc.reg_read(reg) for reg in DREGS],
            "fnzcv": uc.reg_read(A.UC_ARM_REG_FPSCR) >> 27,
        }


def diff(got, want):
    out = []
    for i in range(15):
        if got["r"][i] != want["r"][i]:
            out.append((f"r{i}", got["r"][i], want["r"][i]))
    for k in got["hi"]:
        out.append((f"x{k} upper half", got["r"][k], 0))
    # BX/BLX to an odd address enters Thumb: Unicorn's PC drops bit 0 and
    # sets CPSR.T; the lifted code keeps the address as written.
    if (got["pc"] & ~1, got["pc"] & 1) != (want["pc"], (want["cpsr"] >> 5) & 1):
        out.append(("pc", got["pc"], want["pc"] | ((want["cpsr"] >> 5) & 1)))
    for k in ("nzcv", "ge", "q"):
        if got[k] != want[k]:
            out.append((k, got[k], want[k]))
    if got["fnzcv"] != want["fnzcv"]:
        out.append(("fpscr.nzcvq", got["fnzcv"], want["fnzcv"]))
    for i in range(32):
        g, w = got["d"][i], want["d"][i]
        if g != w:
            nan = all(((g >> s_) & 0xFFFFFFFF) == ((w >> s_) & 0xFFFFFFFF) or (is_nan32(g >> s_ & 0xFFFFFFFF) and is_nan32(w >> s_ & 0xFFFFFFFF)) for s_ in (0, 32)) \
                or (is_nan64(g) and is_nan64(w))
            out.append((f"d{i}" + (" (NaN payload)" if nan else ""), g, w))
    if "mem" in got and got["mem"] != want["mem"]:
        at = next(i for i in range(MEM) if got["mem"][i] != want["mem"][i])
        out.append((f"mem[{at:#x}]", got["mem"][at], want["mem"][at]))
    return out


def is_nan32(v):
    return (v >> 23) & 0xFF == 0xFF and v & 0x7FFFFF


def is_nan64(v):
    return (v >> 52) & 0x7FF == 0x7FF and v & 0xFFFFFFFFFFFFF


def pattern(w):
    return w & 0xFFF00FF0


FAM = {}


def family_of(w):
    return FAM.get(w)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("tsv")
    ap.add_argument("work")
    ap.add_argument("--classes", default="alu,branch")
    ap.add_argument("--max", type=int, default=40000)
    ap.add_argument("--states", type=int, default=8)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--mem", action="store_true")
    ap.add_argument("--fpscr-ctl", type=lambda v: int(v, 0), default=0,
                    help="FPSCR control bits for every run (e.g. 0xC00000 = round to zero, 0x1000000 = FZ)")
    ap.add_argument("--strict-nan", action="store_true", help="NaN sign/payload differences fail too")
    a = ap.parse_args()
    global CTL
    CTL = a.fpscr_ctl
    r = random.Random(a.seed)
    want = set(a.classes.split(","))
    words = []
    for line in open(a.tsv):
        p = line.split("\t")
        if family(p[1]) in want:
            words.append(int(p[0], 16))
            FAM[int(p[0], 16)] = family(p[1])
    by_pat = {}
    for w in words:
        by_pat.setdefault(pattern(w), w)
    pick = list(by_pat.values())
    rest = [w for w in words if by_pat.get(pattern(w)) != w]
    r.shuffle(rest)
    pick += rest[: max(0, a.max - len(pick))]
    pick = pick[: a.max]
    os.makedirs(a.work, exist_ok=True)
    wf = os.path.join(a.work, "words.txt")
    open(wf, "w").write("".join(f"{w:08x}\n" for w in pick))
    print(f"{len(words)} distinct {a.classes} words, {len(by_pat)} patterns; testing {len(pick)}", flush=True)
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    env = dict(os.environ)
    if a.mem or "vfpmem" in want or "neonmem" in want:
        env["SWRC_FUZZ_MEM"] = "1"
        a.mem = True
    subprocess.run(["cargo", "run", "--release", "-q", "-p", "swrc-recomp", "--example", "a32_liftfuzz", "--", wf, a.work, f"{CODE:x}"],
                   cwd=root, check=True, env=env)
    index = [(int(j), int(w, 16)) for j, w in (l.split() for l in open(os.path.join(a.work, "index.txt")))]
    dll = ctypes.CDLL(os.path.join(a.work, "a32fuzz.dll"))
    FN = ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_void_p)
    table = (ctypes.c_void_p * len(index)).in_dll(dll, "swrc_fuzz_tests")
    run = dll.swrc_fuzz_run
    run.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32]
    ref = Ref(pick)
    buf = ctypes.create_string_buffer(CPU_SIZE)
    mem = ctypes.create_string_buffer(MEM)
    fails = defaultdict(list)
    nan_only = defaultdict(int)
    runs = passed = 0
    for i, (j, w) in enumerate(index):
        fn = FN(table[i])
        ok_all = True
        for _ in range(a.states):
            st = rand_state(r, a.mem)
            try:
                want_st = ref.run(j, st)
            except Exception as e:
                if "UNMAPPED" in str(e):
                    continue
                fails[pattern(w)].append((w, [("reference error", f"{type(e).__name__}: {e!r} {traceback.format_exc(limit=-2)!r}", "")], st))
                ok_all = False
                break
            to_cpu(st, buf)
            ctypes.memmove(mem, ref.init, MEM)
            run(table[i], ctypes.addressof(buf), ctypes.addressof(mem), CTL)
            got = from_cpu(buf)
            if a.mem:
                got["mem"] = mem.raw
            d = diff(got, want_st)
            runs += 1
            if d and all("NaN payload" in x[0] for x in d) and not a.strict_nan:
                nan_only[pattern(w)] += 1
                continue
            if d:
                fails[pattern(w)].append((w, d, st))
                ok_all = False
                break
        passed += ok_all
        if i % 5000 == 0:
            print(f"  {i}/{len(index)} tested, {len(fails)} failing patterns", flush=True)
    print(f"\n{passed} of {len(index)} words pass ({runs} runs); {len(fails)} failing patterns of {len(set(pattern(w) for _, w in index))}; {len(nan_only)} patterns with NaN-payload-only differences\n")
    for p, items in sorted(fails.items(), key=lambda kv: -len(kv[1])):
        w, d, st = items[0]
        print(f"pattern {p:08x}: {len(items)} words fail; e.g. {w:08x}")
        for what, g, wv in d[:4]:
            print(f"    {what}: got {g:#x} want {wv:#x}" if isinstance(g, int) else f"    {what}: {g}")
        print(f"    inputs: r={['%#x' % v for v in st['r']]} nzcv={st['nzcv']:x} ge={st['ge']:x} q={st['q']}")
        regs = sorted({int(x[0][1:].split()[0]) for x in d if x[0].startswith("d") and x[0][1:2].isdigit()})
        if regs or family_of(w) in ("vfp", "vfpmem", "neon", "neonmem"):
            print(f"    d inputs: " + " ".join(f"d{k}={st['d'][k]:#018x}" for k in range(32) if st["d"][k] != 0)[:600])


if __name__ == "__main__":
    main()
