"""Compares two guest call traces (SWRC_CALLTRACE) of a button press.

usage: python tools/calltrace_diff.py <works/calltrace.txt> <broken/calltrace.txt> <main thread id hex> [symbols.txt]

Each trace covers a few frames around an A press (frame markers are records
with thread ffff). For each trace, the functions entered on the main thread
in the press frames but not in the first (pre-press) frame are the
press-induced ones; the two press-induced sequences are then aligned to find
where the broken path leaves the working one.
"""
import sys
from collections import Counter


def load(path, main):
    frames = []  # list of (frame number, [entries on the main thread])
    cur = None
    for line in open(path):
        t, a, x0, x1 = line.split()
        if t == "ffff":
            cur = (int(a, 16), [])
            frames.append(cur)
            continue
        if cur is not None and t == main:
            cur[1].append((int(a, 16), int(x0, 16), int(x1, 16)))
    return frames


def main():
    good, bad, mt = sys.argv[1], sys.argv[2], sys.argv[3]
    syms = {}
    if len(sys.argv) > 4:
        for l in open(sys.argv[4], errors="replace"):
            p = l.split(None, 1)
            if len(p) == 2:
                try:
                    syms[int(p[0], 16)] = p[1].strip()
                except ValueError:
                    pass

    def name(a):
        return syms.get(a, "")[:50]

    for label, path in (("works", good), ("broken", bad)):
        frames = load(path, mt)
        print(f"== {label}: {len(frames)} frames, main-thread entries per frame: {[len(f[1]) for f in frames]}")
        base = Counter(a for a, _, _ in frames[0][1]) if frames else Counter()
        induced = []
        for n, entries in frames[1:]:
            new = [(a, x0, x1) for a, x0, x1 in entries if base.get(a, 0) == 0]
            if new:
                print(f"   frame {n}: {len(new)} entries into functions not seen in frame {frames[0][0]}")
            induced.append((n, new))
        seqs = [a for _, new in induced for a, _, _ in new]
        print(f"   press-induced sequence: {len(seqs)} entries, {len(set(seqs))} distinct functions")
        if label == "works":
            good_seq = seqs
            good_frames = induced
        else:
            bad_seq = seqs
            bad_frames = induced
    # Align: longest common prefix of the distinct-function order.
    def order(seq):
        seen, out = set(), []
        for a in seq:
            if a not in seen:
                seen.add(a)
                out.append(a)
        return out
    g, b = order(good_seq), order(bad_seq)
    i = 0
    while i < min(len(g), len(b)) and g[i] == b[i]:
        i += 1
    print(f"\ncommon prefix of first-seen functions: {i} (works has {len(g)}, broken has {len(b)})")
    for k in range(max(0, i - 6), i):
        print(f"   both   {g[k]:x} {name(g[k])}")
    print("   -- diverge --")
    for k in range(i, min(i + 8, len(g))):
        print(f"   works  {g[k]:x} {name(g[k])}")
    for k in range(i, min(i + 8, len(b))):
        print(f"   broken {b[k]:x} {name(b[k])}")
    gset, bset = set(g), set(b)
    print(f"\nfunctions only on the working path: {len(gset - bset)}; only on the broken path: {len(bset - gset)}")
    print("works-only, in order:", " ".join(f"{a:x}" for a in g if a not in bset)[:1500])
    print("broken-only, in order:", " ".join(f"{a:x}" for a in b if a not in gset)[:1500])


if __name__ == "__main__":
    main()
