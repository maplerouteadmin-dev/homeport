"""Finds the functions that reference strings matching a pattern (ADRP+ADD
pairs computing the string's address) in a module ELF.

usage: python tools/xref.py exefs/main.elf <regex> [load base hex, default 8004000] [functions header]
Prints: string address, string, referencing instruction, containing function.
"""
import bisect
import re
import struct
import sys


def segments(d):
    phoff = struct.unpack_from("<Q", d, 0x20)[0]
    n = struct.unpack_from("<H", d, 0x38)[0]
    es = struct.unpack_from("<H", d, 0x36)[0]
    out = []
    for i in range(n):
        t, fl, off, va, _pa, fsz, _msz, _al = struct.unpack_from("<IIQQQQQQ", d, phoff + i * es)
        if t == 1:
            out.append((off, va, fsz, fl))
    return out


def main():
    path, pat = sys.argv[1], re.compile(sys.argv[2].encode())
    base = int(sys.argv[3], 16) if len(sys.argv) > 3 else 0x8004000
    funcs = []
    if len(sys.argv) > 4:
        funcs = sorted(int(m, 16) for m in re.findall(r"swrc_f_([0-9a-f]+)\(", open(sys.argv[4], errors="replace").read()))
    d = open(path, "rb").read()
    segs = segments(d)
    # Strings matching the pattern (NUL-terminated runs).
    targets = {}
    for off, va, fsz, fl in segs:
        if fl & 1:
            continue
        blob = d[off:off + fsz]
        for m in re.finditer(rb"[\x20-\x7e]{4,}", blob):
            if pat.search(m.group()):
                targets[base + va + m.start()] = m.group().decode(errors="replace")
    if not targets:
        print("no matching strings")
        return
    # ADRP xN, page ; ADD xN, xN, #lo within a few instructions.
    for off, va, fsz, fl in segs:
        if not fl & 1:
            continue
        code = d[off:off + fsz]
        words = struct.unpack_from("<%dI" % (len(code) // 4), code)
        for i, w in enumerate(words):
            if w & 0x9F000000 != 0x90000000:
                continue
            rd = w & 31
            imm = ((w >> 5) & 0x7FFFF) << 2 | (w >> 29) & 3
            if imm & (1 << 20):
                imm -= 1 << 21
            pc = base + va + 4 * i
            page = (pc & ~0xFFF) + (imm << 12)
            for j in range(i + 1, min(i + 8, len(words))):
                a = words[j]
                if a & 0xFF800000 == 0x91000000 and (a >> 5) & 31 == rd:
                    t = page + ((a >> 10) & 0xFFF)
                    if t in targets:
                        ref = base + va + 4 * j
                        k = bisect.bisect_right(funcs, ref) - 1
                        fn = f"{funcs[k]:x}" if k >= 0 else "?"
                        print(f"{t:x} {targets[t][:70]!r} ref {ref:x} in {fn}")
                    break


if __name__ == "__main__":
    main()
