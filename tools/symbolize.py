"""Symbolizes profile_host.txt (SWRC_PROFILE=1) with the executable's PDB.

usage: python tools/symbolize.py <swrc.exe> [profile_host.txt] [top] [filter]

For each guest thread (busiest first), prints the functions on its host
stack by inclusive samples, with self samples. With a filter, only threads
whose stacks include a function whose name contains it. Uses dbghelp.dll.
"""
import ctypes
import ctypes.wintypes as wt
import os
import re
import sys
from collections import defaultdict


class SYMBOL_INFOW(ctypes.Structure):
    _fields_ = [
        ("SizeOfStruct", wt.ULONG), ("TypeIndex", wt.ULONG), ("Reserved", ctypes.c_uint64 * 2),
        ("Index", wt.ULONG), ("Size", wt.ULONG), ("ModBase", ctypes.c_uint64), ("Flags", wt.ULONG),
        ("Value", ctypes.c_uint64), ("Address", ctypes.c_uint64), ("Register", wt.ULONG),
        ("Scope", wt.ULONG), ("Tag", wt.ULONG), ("NameLen", wt.ULONG), ("MaxNameLen", wt.ULONG),
        ("Name", wt.WCHAR * 1024),
    ]


def demangle(n):
    """Shortens a Rust v0 symbol to its identifiers (crate::module::fn)."""
    if not n.startswith("_R"):
        return n
    words = []
    for length, rest in re.findall(r"(?<![0-9])([0-9]+)([A-Za-z_][A-Za-z0-9_]*)", n):
        word = rest[: int(length)]
        if len(word) == int(length) and not word.startswith("Cs"):
            words.append(word)
    return "::".join(words[-4:]) or n


def main():
    exe = sys.argv[1]
    prof = sys.argv[2] if len(sys.argv) > 2 else "profile_host.txt"
    top = int(sys.argv[3]) if len(sys.argv) > 3 else 40
    want = sys.argv[4] if len(sys.argv) > 4 else None
    dbg = ctypes.WinDLL("dbghelp.dll")
    proc = wt.HANDLE(ctypes.WinDLL("kernel32").GetCurrentProcess())
    dbg.SymSetOptions(0x2 | 0x10)  # undecorate, load line numbers
    if not dbg.SymInitializeW(proc, os.path.dirname(os.path.abspath(exe)), False):
        sys.exit("SymInitialize failed")
    base = 0x140000000
    dbg.SymLoadModuleExW.restype = ctypes.c_uint64
    dbg.SymLoadModuleExW.argtypes = [wt.HANDLE, wt.HANDLE, wt.LPCWSTR, wt.LPCWSTR, ctypes.c_uint64, wt.DWORD, ctypes.c_void_p, wt.DWORD]
    if not dbg.SymLoadModuleExW(proc, None, os.path.abspath(exe), None, base, 0, None, 0):
        sys.exit("SymLoadModuleEx failed")
    dbg.SymFromAddrW.argtypes = [wt.HANDLE, ctypes.c_uint64, ctypes.POINTER(ctypes.c_uint64), ctypes.c_void_p]
    names = {}

    def name_of(rva):
        if rva not in names:
            info = SYMBOL_INFOW()
            info.SizeOfStruct = 88  # sizeof(SYMBOL_INFOW) with a one-character name
            info.MaxNameLen = 1024
            disp = ctypes.c_uint64(0)
            names[rva] = f"?+{rva:x}"
            if dbg.SymFromAddrW(proc, ctypes.c_uint64(base + rva), ctypes.byref(disp), ctypes.byref(info)):
                names[rva] = demangle(info.Name)
        return names[rva]

    threads, rows = {}, []
    for line in open(prof).read().split("\n"):
        f = line.split()
        if not f:
            continue
        if f[0] == "thread":
            threads[int(f[1])] = int(f[2])
        else:
            rows.append((int(f[0]), int(f[1], 16), int(f[2]), int(f[3])))
    for t, n in sorted(threads.items(), key=lambda kv: -kv[1]):
        self_by, inc_by = defaultdict(int), defaultdict(int)
        for tt, rva, s, i in rows:
            if tt != t:
                continue
            nm = name_of(rva)
            self_by[nm] += s
            # Return addresses in one function: the most frequent stands for it.
            inc_by[nm] = max(inc_by[nm], i)
        if want and not any(want in k for k in inc_by):
            continue
        print(f"\n=== thread {t}: {n} samples")
        for nm, c in sorted(inc_by.items(), key=lambda kv: -kv[1])[:top]:
            print(f"{100 * c / n:6.1f}% incl {100 * self_by[nm] / n:5.1f}% self  {nm[:110]}")


if __name__ == "__main__":
    main()
