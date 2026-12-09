"""Differential test of the recompiler's instruction translation.

Takes the distinct data-processing and SIMD/FP instruction words of an
AArch64 ELF, translates each to C (examples/liftfuzz.rs builds them into a
DLL), runs every one on random register states, and compares the results
with the Unicorn emulator. Mismatches are grouped by encoding.

usage: python tools/fuzz_lift.py <main.elf> <work dir> [--max N] [--states K]
           [--classes simd,reg,imm] [--seed S]

Needs `pip install unicorn`.
"""
import argparse
import ctypes
import os
import random
import struct
import subprocess
import sys
from collections import defaultdict

from unicorn import Uc, UC_ARCH_ARM64, UC_MODE_ARM, UC_PROT_ALL
from unicorn import arm64_const as A


def elf_code_words(path):
    if os.path.isdir(path):
        words = set()
        for f in sorted(x for x in os.listdir(path) if x.endswith((".nro", ".elf"))):
            words |= elf_code_words(os.path.join(path, f))
        return words
    d = open(path, "rb").read()
    if d[0x10:0x14] == b"NRO0":
        # NRO: text segment {offset, size} at 0x20.
        off, size = struct.unpack_from("<II", d, 0x20)
        return set(struct.unpack_from("<%dI" % (size // 4), d, off))
    assert d[:4] == b"\x7fELF" and d[4] == 2, "64-bit ELF expected"
    phoff, = struct.unpack_from("<Q", d, 0x20)
    phentsize, phnum = struct.unpack_from("<HH", d, 0x36)
    words = set()
    for i in range(phnum):
        p_type, p_flags, p_offset, p_vaddr, _, p_filesz, _, _ = struct.unpack_from("<IIQQQQQQ", d, phoff + i * phentsize)
        if p_type == 1 and p_flags & 1:
            seg = d[p_offset:p_offset + p_filesz]
            words.update(struct.unpack_from("<%dI" % (len(seg) // 4), seg))
    return words


def cls(w):
    op0 = (w >> 25) & 0xF
    if op0 & 0b0101 == 0b0100:
        return "ldst"
    if op0 & 0b1110 == 0b1000:
        return "imm"
    if op0 & 0b1110 == 0b1010:
        return "branch"
    if op0 & 0b0111 == 0b0101:
        return "reg"
    if op0 & 0b0111 == 0b0111:
        return "simd"
    return None


SPECIAL32 = [0, 0x80000000, 0x3F800000, 0xBF800000, 0x7F800000, 0xFF800000, 0x7FC00000, 0x7F800001, 0x00000001,
             0x00800000, 0x7F7FFFFF, 0x3F000000, 0x40490FDB, 0x4B000000, 0x4AFFFFFF, 0xCF000000, 0x4F000000, 0x5F000000,
             0x3EFFFFFF, 0x40000000]
SPECIAL64 = [0, 0x8000000000000000, 0x3FF0000000000000, 0xBFF0000000000000, 0x7FF0000000000000, 0x7FF8000000000000,
             0x0000000000000001, 0x3FE0000000000000, 0x4330000000000000, 0x43E0000000000000, 0xC3E0000000000000]


def rand_lane32(r):
    k = r.random()
    if k < 0.25:
        return r.choice(SPECIAL32)
    if k < 0.75:
        v = r.uniform(-1000, 1000) * (10 ** r.randint(-6, 3))
        return struct.unpack("<I", struct.pack("<f", v))[0]
    return r.getrandbits(32)


def rand_q(r):
    k = r.random()
    if k < 0.45:
        lanes = [rand_lane32(r) for _ in range(4)]
        return lanes[0] | lanes[1] << 32 | lanes[2] << 64 | lanes[3] << 96
    if k < 0.8:
        out = 0
        for i in range(2):
            if r.random() < 0.25:
                v = r.choice(SPECIAL64)
            else:
                v = struct.unpack("<Q", struct.pack("<d", r.uniform(-1e6, 1e6) * (10 ** r.randint(-8, 2))))[0]
            out |= v << (64 * i)
        return out
    return r.getrandbits(128)


def rand_x(r):
    k = r.random()
    if k < 0.2:
        return r.choice([0, 1, 0xFFFFFFFFFFFFFFFF, 0x80000000, 0x7FFFFFFF, 0xFFFFFFFF, 0x8000000000000000, 0x7FFFFFFFFFFFFFFF, 63, 64, 32, 31])
    if k < 0.5:
        return r.randint(0, 4096)
    return r.getrandbits(64)


def rand_state(r, mem=False):
    if mem:
        # Addresses (base + index << 4 at most) stay inside MEM.
        pick = lambda: r.choice([r.randint(0x1000, 0x30000) & ~0xF, r.randint(0, 64) * 8, r.randint(0x1000, 0x30000)])
        return {"x": [pick() for _ in range(31)], "sp": r.randint(0x10000, 0x30000) & ~0xF, "nzcv": r.getrandbits(4), "q": [rand_q(r) for _ in range(32)]}
    return {
        "x": [rand_x(r) for _ in range(31)],
        "sp": r.getrandbits(40) & ~0xF,
        "nzcv": r.getrandbits(4),
        "q": [rand_q(r) for _ in range(32)],
    }


# SwrcCpu: x[32] (x[31] = SP), n, z, c, v (u8), fpcr, fpsr, then q[32] at 272.
CPU_SIZE = 2048
Q_OFF = 272


def to_cpu(st, buf):
    ctypes.memset(buf, 0, CPU_SIZE)
    for i, v in enumerate(st["x"]):
        struct.pack_into("<Q", buf, 8 * i, v)
    struct.pack_into("<Q", buf, 8 * 31, st["sp"])
    n = st["nzcv"]
    struct.pack_into("<BBBB", buf, 256, (n >> 3) & 1, (n >> 2) & 1, (n >> 1) & 1, n & 1)
    for i, v in enumerate(st["q"]):
        struct.pack_into("<QQ", buf, Q_OFF + 16 * i, v & (2 ** 64 - 1), v >> 64)


def from_cpu(buf):
    x = list(struct.unpack_from("<31Q", buf, 0))
    sp, = struct.unpack_from("<Q", buf, 8 * 31)
    n, z, c, v = struct.unpack_from("<BBBB", buf, 256)
    q = []
    for i in range(32):
        lo, hi = struct.unpack_from("<QQ", buf, Q_OFF + 16 * i)
        q.append(lo | hi << 64)
    return {"x": x, "sp": sp, "nzcv": (n & 1) << 3 | (z & 1) << 2 | (c & 1) << 1 | (v & 1), "q": q}


XREG = [getattr(A, f"UC_ARM64_REG_X{i}") for i in range(29)] + [A.UC_ARM64_REG_X29, A.UC_ARM64_REG_X30]
QREG = [getattr(A, f"UC_ARM64_REG_Q{i}") for i in range(32)]
CODE = 0x10000000
# Memory for load/store tests: guest [0, MEM) (registers point into it).
MEM = 0x400000
MEM_INIT = bytes(random.Random(5).getrandbits(8) for _ in range(4096)) * (MEM // 4096)


class Ref:
    def __init__(self, words):
        self.uc = Uc(UC_ARCH_ARM64, UC_MODE_ARM)
        size = (len(words) * 4 + 0xFFFF) & ~0xFFFF
        self.uc.mem_map(CODE, max(size, 0x10000), UC_PROT_ALL)
        self.uc.mem_write(CODE, struct.pack("<%dI" % len(words), *words))
        # FP/SIMD access at EL0 and EL1.
        self.uc.mem_map(0, MEM, UC_PROT_ALL)
        try:
            self.uc.reg_write(A.UC_ARM64_REG_CPACR_EL1, 3 << 20)
        except Exception:
            pass

    def run(self, i, st):
        uc = self.uc
        for r, v in zip(XREG, st["x"]):
            uc.reg_write(r, v)
        uc.reg_write(A.UC_ARM64_REG_SP, st["sp"])
        uc.reg_write(A.UC_ARM64_REG_NZCV, st["nzcv"] << 28)
        uc.reg_write(A.UC_ARM64_REG_FPCR, 0)
        uc.reg_write(A.UC_ARM64_REG_FPSR, 0)
        for r, v in zip(QREG, st["q"]):
            uc.reg_write(r, v)
        uc.mem_write(0, MEM_INIT)
        a = CODE + 4 * i
        try:
            uc.emu_start(a, a + 4, count=1)
        except Exception as e:
            # A taken branch to unmapped code: it left this instruction.
            if "FETCH_UNMAPPED" not in str(e):
                raise
        return {
            "pc": uc.reg_read(A.UC_ARM64_REG_PC),
            "mem": bytes(uc.mem_read(0, MEM)),
            "x": [uc.reg_read(r) for r in XREG],
            "sp": uc.reg_read(A.UC_ARM64_REG_SP),
            "nzcv": uc.reg_read(A.UC_ARM64_REG_NZCV) >> 28 & 0xF,
            "q": [uc.reg_read(r) for r in QREG],
        }


def is_nan32(v):
    return (v >> 23) & 0xFF == 0xFF and v & 0x7FFFFF
def is_nan64(v):
    return (v >> 52) & 0x7FF == 0x7FF and v & 0xFFFFFFFFFFFFF


def diff(got, want):
    """List of differences; each (what, got, want, nan_only)."""
    out = []
    for i in range(31):
        if got["x"][i] != want["x"][i]:
            out.append((f"x{i}", got["x"][i], want["x"][i], False))
    if got["sp"] != want["sp"]:
        out.append(("sp", got["sp"], want["sp"], False))
    if "mem" in want and got.get("mem") is not None and got["mem"] != want["mem"]:
        at = next(i for i in range(MEM) if got["mem"][i] != want["mem"][i])
        out.append((f"mem[{at:#x}]", got["mem"][at], want["mem"][at], False))
    if got["nzcv"] != want["nzcv"]:
        out.append(("nzcv", got["nzcv"], want["nzcv"], False))
    for i in range(32):
        g, w = got["q"][i], want["q"][i]
        if g == w:
            continue
        nan = all(
            (g >> s & 0xFFFFFFFF) == (w >> s & 0xFFFFFFFF) or (is_nan32(g >> s & 0xFFFFFFFF) and is_nan32(w >> s & 0xFFFFFFFF))
            for s in range(0, 128, 32)
        ) or all(
            (g >> s & (2 ** 64 - 1)) == (w >> s & (2 ** 64 - 1)) or (is_nan64(g >> s & (2 ** 64 - 1)) and is_nan64(w >> s & (2 ** 64 - 1)))
            for s in (0, 64)
        )
        out.append((f"q{i}", g, w, nan))
    return out


def pattern(w):
    # Instruction with register fields cleared (Rd, Rn, Rm/Ra), by class.
    if cls(w) == "simd":
        return w & 0xFFE0FC00 if (w >> 21) & 1 else w & 0xFFFFFC00
    return w & 0xFFE0FC00


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("elf")
    ap.add_argument("work")
    ap.add_argument("--max", type=int, default=40000)
    ap.add_argument("--states", type=int, default=6)
    ap.add_argument("--classes", default="simd")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--mem", action="store_true", help="test loads and stores (with --classes ldst)")
    ap.add_argument("--strict-nan", action="store_true", help="NaN sign and payload differences fail too")
    ap.add_argument("--atomics", action="store_true", help="only exclusive and atomic memory instructions")
    a = ap.parse_args()
    r = random.Random(a.seed)
    want_cls = set(a.classes.split(","))
    # ADR/ADRP depend on where the instruction is; skipped.
    words = sorted(w for w in elf_code_words(a.elf) if cls(w) in want_cls and w & 0x1F000000 != 0x10000000)
    if a.atomics:
        # Load/store exclusive (op0 x0x0, bits 29:24 = 001000) and LSE atomics
        # (bits 29:24 = 111000, bit 21 set, bits 11:10 = 00).
        words = [w for w in words if (w >> 24) & 0x3F == 0x08 or ((w >> 24) & 0x3F == 0x38 and (w >> 21) & 1 and (w >> 10) & 3 == 0)]
    # One word per pattern first (most coverage per test), then the rest.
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
    if a.mem:
        env["SWRC_FUZZ_MEM"] = "1"
    subprocess.run(["cargo", "run", "--release", "-q", "-p", "swrc-recomp", "--example", "liftfuzz", "--", wf, a.work], cwd=root, check=True, env=env)
    index = [int(l, 16) for l in open(os.path.join(a.work, "index.txt")).read().split()]
    dll = ctypes.CDLL(os.path.join(a.work, "liftfuzz.dll"))
    count = ctypes.c_size_t.in_dll(dll, "swrc_fuzz_count").value
    FN = ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_void_p)
    table = (ctypes.c_void_p * count).in_dll(dll, "swrc_fuzz_tests")
    ref = Ref(index)
    buf = ctypes.create_string_buffer(CPU_SIZE)
    mem = ctypes.create_string_buffer(MEM if a.mem else 64)
    fails = defaultdict(list)
    nan_only = defaultdict(int)
    for i, w in enumerate(index):
        fn = FN(table[i])
        for _ in range(a.states):
            st = rand_state(r, a.mem)
            try:
                want = ref.run(i, st)
            except Exception as e:
                # Outside the test memory (loads/stores): try another state.
                if a.mem and "UNMAPPED" in str(e):
                    continue
                fails[pattern(w)].append((w, f"reference error {e}", st))
                break
            to_cpu(st, buf)
            if a.mem:
                ctypes.memmove(mem, MEM_INIT, MEM)
            fn(ctypes.addressof(buf), ctypes.addressof(mem))
            got = from_cpu(buf)
            if cls(w) == "branch":
                # Conditional branches: taken or not (the harness stores 1/2 in halt).
                halt, = struct.unpack_from("<I", buf, 840)
                taken_ref = want["pc"] != CODE + 4 * i + 4
                if (halt == 1) != taken_ref:
                    fails[pattern(w)].append((w, [("taken", halt, int(taken_ref), False)], st))
                continue
            if a.mem:
                got["mem"] = mem.raw
            else:
                want.pop("mem", None)
            d = diff(got, want)
            if not d:
                continue
            if all(x[3] for x in d) and not a.strict_nan:
                nan_only[pattern(w)] += 1
                continue
            fails[pattern(w)].append((w, d, st))
        if i % 2000 == 0:
            print(f"  {i}/{len(index)} tested, {len(fails)} failing patterns", flush=True)
    print(f"\n{len(fails)} failing patterns (of {len(set(map(pattern, index)))}); {len(nan_only)} with NaN-payload-only differences\n")
    for p, items in sorted(fails.items(), key=lambda kv: -len(kv[1])):
        w, d, st = items[0]
        print(f"pattern {p:08x}: {len(items)} failures; e.g. word {w:08x}")
        if isinstance(d, str):
            print("   ", d)
            continue
        for what, g, wv, _ in d[:4]:
            src = ""
            print(f"    {what}: got {g:#x} want {wv:#x}{src}")
        rn = (w >> 5) & 31
        rm = (w >> 16) & 31
        print(f"    inputs: q{rn}={st['q'][rn]:#034x} q{rm}={st['q'][rm]:#034x} x{rn}={st['x'][rn] if rn < 31 else st['sp']:#x} x{rm}={st['x'][rm] if rm < 31 else 0:#x} nzcv={st['nzcv']:x}")


if __name__ == "__main__":
    main()
