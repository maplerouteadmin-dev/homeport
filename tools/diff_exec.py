"""Differential execution of guest functions against Unicorn (debugging).

usage: python tools/diff_exec.py <dir> <pid> <guest memory host base hex> <symbols.txt>

Run the title with SWRC_DIFF=<dir> (and a live press script); this tool
watches <dir>/req.bin, runs the requested function in Unicorn on the live
process's memory (read through ReadProcessMemory, so the title must be
frozen meanwhile, which the runtime does), and answers in <dir>/resp.bin
with the final registers and the memory the function wrote. A function that
reaches a system call, a host function, a timer read or runs too long is
answered as "skip". The runtime then runs the function natively and reports
differences in <dir>/diff.txt.
"""
import ctypes
import ctypes.wintypes as wt
import os
import struct
import sys
import time

from unicorn import Uc, UC_ARCH_ARM64, UC_MODE_ARM, UC_PROT_ALL, UC_HOOK_MEM_READ_UNMAPPED, UC_HOOK_MEM_WRITE_UNMAPPED, \
    UC_HOOK_MEM_FETCH_UNMAPPED, UC_HOOK_MEM_WRITE, UC_HOOK_INTR, UC_HOOK_CODE
from unicorn import arm64_const as A

PAGE = 0x10000  # mapping granularity
HOST_FN_BASE = 0xE_0000_0000
MAGIC = 0xD1FF_0000_0000

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.OpenProcess.restype = wt.HANDLE
k32.ReadProcessMemory.argtypes = [wt.HANDLE, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
PROCESS_VM_READ = 0x10
PROCESS_QUERY_INFORMATION = 0x400


class Proc:
    def __init__(self, pid, base):
        self.h = k32.OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, False, pid)
        if not self.h:
            raise SystemExit(f"cannot open process {pid}: error {ctypes.get_last_error()}")
        self.base = base

    def read(self, guest, n):
        buf = ctypes.create_string_buffer(n)
        got = ctypes.c_size_t(0)
        ok = k32.ReadProcessMemory(self.h, ctypes.c_void_p(self.base + guest), buf, n, ctypes.byref(got))
        if not ok or got.value != n:
            return None
        return buf.raw


XREG = [getattr(A, f"UC_ARM64_REG_X{i}") for i in range(29)] + [A.UC_ARM64_REG_X29, A.UC_ARM64_REG_X30]
QREG = [getattr(A, f"UC_ARM64_REG_Q{i}") for i in range(32)]


class Runner:
    def __init__(self, proc, funcs):
        self.proc = proc
        self.funcs = funcs  # sorted function starts, for code scans
        self.unreadable = 0
        self.watch = set(int(v, 16) for v in os.environ.get("DIFF_WATCH", "").split(",") if v)
        self.watching = False
        self.uc = None

    def fresh(self):
        uc = Uc(UC_ARCH_ARM64, UC_MODE_ARM)
        try:
            uc.reg_write(A.UC_ARM64_REG_CPACR_EL1, 3 << 20)
        except Exception:
            pass
        self.mapped = set()
        self.writes = {}
        self.log = [] if self.watching else None
        self.skip = None
        self.insns = 0
        uc.hook_add(UC_HOOK_MEM_READ_UNMAPPED | UC_HOOK_MEM_WRITE_UNMAPPED | UC_HOOK_MEM_FETCH_UNMAPPED, self.on_unmapped)
        uc.hook_add(UC_HOOK_MEM_WRITE, self.on_write)
        uc.hook_add(UC_HOOK_INTR, self.on_intr)
        # A magic return page so the function can return.
        uc.mem_map(MAGIC & ~0xFFFF, 0x10000, UC_PROT_ALL)
        self.mapped.add(MAGIC & ~0xFFFF)
        self.uc = uc
        return uc

    def on_unmapped(self, uc, access, addr, size, value, data):
        page = addr & ~(PAGE - 1)
        if addr >= HOST_FN_BASE or page in self.mapped:
            self.skip = self.skip or f"host function 0x{addr:x}"
            return False
        d = self.proc.read(page, PAGE)
        if d is None:
            # Part of the block may be uncommitted: read it 4 KiB at a time.
            parts, need = [], (addr - page) // 0x1000
            for o in range(0, PAGE, 0x1000):
                p4 = self.proc.read(page + o, 0x1000)
                if p4 is None and o // 0x1000 == need:
                    self.skip = self.skip or f"unreadable 0x{addr:x}"
                    self.unreadable += 1
                    if self.unreadable <= 8:
                        print(f"unreadable guest address 0x{addr:x}", flush=True)
                    return False
                parts.append(p4 or bytes(0x1000))
            d = b"".join(parts)
        uc.mem_map(page, PAGE, UC_PROT_ALL)
        uc.mem_write(page, d)
        self.mapped.add(page)
        return True

    def on_write(self, uc, access, addr, size, value, data):
        self.writes[addr] = size
        if self.log is not None:
            self.log.append((uc.reg_read(A.UC_ARM64_REG_PC), addr, size, value & ((1 << (8 * size)) - 1) if size <= 8 else value))

    def on_intr(self, uc, intno, data):
        self.skip = self.skip or f"interrupt {intno}"
        uc.emu_stop()

    def has_timer_read(self, pc):
        # Scan the function's code for mrs xN, cntvct_el0 / cntpct_el0.
        i = bisect_right(self.funcs, pc)
        end = self.funcs[i] if i < len(self.funcs) else pc + 0x4000
        n = min(end - pc, 0x8000)
        code = self.proc.read(pc, n)
        if code is None:
            # Try page by page (a later page may be unmapped).
            parts = []
            for o in range(0, n, 0x1000):
                d = self.proc.read(pc + o, min(0x1000, n - o))
                if d is None:
                    break
                parts.append(d)
            code = b"".join(parts)
            if not code:
                self.unreadable += 1
                if self.unreadable <= 5:
                    print(f"cannot read code at 0x{pc:x} ({n} bytes): error {ctypes.get_last_error()}", flush=True)
                return True
        for o in range(0, len(code) - 3, 4):
            w = struct.unpack_from("<I", code, o)[0]
            if w & 0xFFFFFFE0 in (0xD53BE040, 0xD53BE020):
                return True
        return False

    def run(self, req):
        pc, ra = struct.unpack_from("<QQ", req, 0)
        x = struct.unpack_from("<32Q", req, 16)
        nzcv, fpcr, tpidr, tpidrro = struct.unpack_from("<4Q", req, 16 + 256)
        q = [struct.unpack_from("<QQ", req, 16 + 256 + 32 + 16 * i) for i in range(32)]
        if self.has_timer_read(pc):
            return None, "timer read"
        self.watching = pc in self.watch
        uc = self.fresh()
        for r, v in zip(XREG, x[:31]):
            uc.reg_write(r, v)
        uc.reg_write(A.UC_ARM64_REG_SP, x[31])
        uc.reg_write(A.UC_ARM64_REG_NZCV, nzcv << 28)
        uc.reg_write(A.UC_ARM64_REG_FPCR, fpcr)
        uc.reg_write(A.UC_ARM64_REG_FPSR, 0)
        uc.reg_write(A.UC_ARM64_REG_TPIDR_EL0, tpidr)
        uc.reg_write(A.UC_ARM64_REG_TPIDRRO_EL0, tpidrro)
        for r, (lo, hi) in zip(QREG, q):
            uc.reg_write(r, lo | hi << 64)
        try:
            uc.emu_start(pc, MAGIC, timeout=5_000_000, count=20_000_000)
        except Exception as e:
            if self.skip is None:
                self.skip = f"{e}"
        if self.skip:
            return None, self.skip
        if uc.reg_read(A.UC_ARM64_REG_PC) != MAGIC:
            return None, "did not return (limit)"
        out = {
            "x": [uc.reg_read(r) for r in XREG] + [uc.reg_read(A.UC_ARM64_REG_SP)],
            "nzcv": uc.reg_read(A.UC_ARM64_REG_NZCV) >> 28 & 0xF,
            "q": [uc.reg_read(r) for r in QREG],
        }
        # Written bytes, merged into ranges.
        ranges = []
        for a in sorted(self.writes):
            n = self.writes[a]
            if ranges and a <= ranges[-1][1]:
                ranges[-1][1] = max(ranges[-1][1], a + n)
            else:
                ranges.append([a, a + n])
        if self.log is not None:
            with open(os.path.join(os.environ.get("DIFF_DIR", "."), f"writes_{pc:x}.txt"), "a") as f:
                f.write(f"== test sp 0x{x[31]:x}\n")
                for wpc, a, n, v in self.log:
                    f.write(f"{wpc:x} {a:x} {n} {v:x}\n")
        out["writes"] = [(a, bytes(uc.mem_read(a, b - a))) for a, b in ranges if b - a <= 0x100000]
        return out, None


from bisect import bisect_right


def main():
    d, pid, base, symbols = sys.argv[1], int(sys.argv[2]), int(sys.argv[3], 16), sys.argv[4]
    funcs = []
    for l in open(symbols, errors="replace"):
        p = l.split(None, 1)
        try:
            funcs.append(int(p[0], 16))
        except (ValueError, IndexError):
            pass
    # Function starts from the module's function table are more complete.
    ft = os.path.join(os.path.dirname(symbols), "swrc_funcs.h")
    if os.path.exists(ft):
        import re
        funcs += [int(m, 16) for m in re.findall(r"swrc_f_([0-9a-f]+)\(", open(ft, errors="replace").read())]
    funcs = sorted(set(funcs))
    proc = Proc(pid, base)
    runner = Runner(proc, funcs)
    req_path, resp_path = os.path.join(d, "req.bin"), os.path.join(d, "resp.bin")
    tmp = os.path.join(d, "resp.tmp")
    n = skipped = 0
    reasons = {}
    print("waiting for requests", flush=True)
    while True:
        try:
            req = open(req_path, "rb").read()
            os.remove(req_path)
        except OSError:
            time.sleep(0.0005)
            continue
        if len(req) < 16 + 256 + 32 + 512:
            continue
        pc = struct.unpack_from("<Q", req, 0)[0]
        t0 = time.time()
        out, why = runner.run(req)
        n += 1
        if out is None:
            skipped += 1
            reasons[why.split(" 0x")[0]] = reasons.get(why.split(" 0x")[0], 0) + 1
            resp = struct.pack("<Q", 0)
        else:
            resp = struct.pack("<Q", 1) + struct.pack("<32Q", *out["x"]) + struct.pack("<Q", out["nzcv"])
            for v in out["q"]:
                resp += struct.pack("<QQ", v & (1 << 64) - 1, v >> 64)
            resp += struct.pack("<Q", len(out["writes"]))
            for a, b in out["writes"]:
                resp += struct.pack("<QQ", a, len(b)) + b
        open(tmp, "wb").write(resp)
        os.replace(tmp, resp_path)
        if n % 200 == 0:
            print(f"{n} requests, {skipped} skipped {reasons}, last 0x{pc:x} in {time.time() - t0:.3f}s", flush=True)


if __name__ == "__main__":
    main()
