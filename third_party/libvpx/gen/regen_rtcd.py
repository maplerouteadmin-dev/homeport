#!/usr/bin/env python3
"""Regenerates the *_rtcd.h headers here for x86-64 with runtime CPU detection.

Usage: python regen_rtcd.py <upstream libvpx checkout (v1.15.2)>

Runs upstream's build/make/rtcd.pl on its rtcd definitions, after dropping
every x86 specialization whose function is not defined in a C file this
vendored subset compiles (gen/csrc_x86_64.txt): those exist upstream only as
assembly, which Homeport does not build, so they stay on their C versions.
The config rtcd.pl reads is derived from vpx_config.h's x86-64 branch.
"""
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
X86_TAGS = ("mmx", "sse", "sse2", "sse3", "ssse3", "sse4_1", "avx", "avx2", "avx512")

# HAVE_* for x86-64 (vpx_config.h's x86-64 branch) and the CONFIG_* values.
X86_HAVE = {"mmx": "no", "sse": "yes", "sse2": "yes", "sse3": "yes", "ssse3": "yes",
            "sse4_1": "yes", "avx": "yes", "avx2": "yes", "avx512": "no"}


def defined_simd_functions():
    """Names of the x86-specialized functions the compiled C files define."""
    names = set()
    with open(os.path.join(HERE, "csrc_x86_64.txt")) as f:
        files = [l.strip() for l in f if l.strip()]
    pat = re.compile(r"^\s*(?:static\s+)?(?:INLINE\s+)?\w[\w\s\*]*?\b((?:vpx|vp8|vp9)_\w+_(?:%s))\s*\(" % "|".join(X86_TAGS), re.M)
    for rel in files:
        with open(os.path.join(ROOT, rel)) as f:
            text = f.read()
        for m in pat.finditer(text):
            names.add(m.group(1))
        # Kernels defined through a macro (vpx_filter_block1d... are internal;
        # the convolutions come from FUN_CONV_1D / FUN_CONV_2D).
        for m in re.finditer(r"^FUN_CONV_1D\((\w+),[\s\S]*?,\s*(\w+),\s*\d\)", text, re.M):
            names.add("vpx_convolve8_%s_%s" % (m.group(1), m.group(2)))
        for m in re.finditer(r"^FUN_CONV_2D\((\w*),\s*(\w+),\s*\d\)", text, re.M):
            names.add("vpx_convolve8_%s%s" % (m.group(1), m.group(2)))
    return names


def filter_defs(text, defined, dropped):
    """The defs with x86 tags of functions we do not have removed."""
    out = []
    for line in text.splitlines():
        m = re.match(r"^(\s*)specialize qw/(\w+)((?:\s+\w+)*)/(.*)$", line)
        if m:
            fn, tags = m.group(2), m.group(3).split()
            keep = []
            for t in tags:
                if t in X86_TAGS and ("%s_%s" % (fn, t)) not in defined:
                    dropped.append("%s_%s" % (fn, t))
                    continue
                keep.append(t)
            if keep:
                line = "%sspecialize qw/%s %s/%s" % (m.group(1), fn, " ".join(keep), m.group(4))
            else:
                line = ""
            # "$ssse3_x86_64"-style extras name encoder functions; harmless.
        m = re.match(r"^\s*\$(\w+)_(%s)\s*=\s*(\w+);" % "|".join(X86_TAGS), line)
        if m and m.group(3) not in defined:
            dropped.append("%s_%s (alias)" % (m.group(1), m.group(2)))
            line = ""
        out.append(line)
    return "\n".join(out) + "\n"


def config_lines():
    """CONFIG_*/HAVE_* lines rtcd.pl reads, from vpx_config.h (x86-64 branch)."""
    lines = []
    with open(os.path.join(HERE, "vpx_config.h")) as f:
        for l in f:
            m = re.match(r"^#define (CONFIG_\w+) (\d)", l)
            if m:
                lines.append("%s=%s" % (m.group(1), "yes" if m.group(2) == "1" else "no"))
    lines = [l for l in lines if not l.startswith("CONFIG_RUNTIME_CPU_DETECT=")]
    lines.append("CONFIG_RUNTIME_CPU_DETECT=yes")
    for tag, v in X86_HAVE.items():
        lines.append("HAVE_%s=%s" % (tag.upper(), v))
    return "\n".join(lines) + "\n"


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    up = sys.argv[1]
    defined = defined_simd_functions()
    tmp = os.path.join(HERE, "_rtcd_tmp")
    os.makedirs(tmp, exist_ok=True)
    cfg = os.path.join(tmp, "config.mk")
    with open(cfg, "w", newline="\n") as f:  # LF: perl reads "yes\r" as not yes
        f.write(config_lines())
    jobs = [("vpx_dsp_rtcd", "vpx_dsp/vpx_dsp_rtcd_defs.pl"),
            ("vp9_rtcd", "vp9/common/vp9_rtcd_defs.pl"),
            ("vp8_rtcd", "vp8/common/rtcd_defs.pl"),
            ("vpx_scale_rtcd", "vpx_scale/vpx_scale_rtcd.pl")]
    dropped = []
    for sym, defs in jobs:
        with open(os.path.join(up, defs)) as f:
            text = f.read()
        filtered = os.path.join(tmp, os.path.basename(defs))
        with open(filtered, "w", newline="\n") as f:
            f.write(filter_defs(text, defined, dropped))
        # Forward slashes: Git for Windows' perl does not take backslash paths.
        slash = lambda p: p.replace("\\", "/")
        r = subprocess.run(["perl", slash(os.path.join(up, "build/make/rtcd.pl")), "--arch=x86_64",
                            "--sym=" + sym, "--config=" + slash(cfg), slash(filtered)],
                           check=True, capture_output=True, text=True)
        if r.stderr.strip():
            sys.exit("rtcd.pl: " + r.stderr)
        out = r.stdout
        with open(os.path.join(HERE, sym + ".h"), "w", newline="\n") as f:
            f.write(out)
        print("wrote %s.h" % sym)
    declared = ""
    for sym, _ in jobs:
        with open(os.path.join(HERE, sym + ".h")) as f:
            declared += f.read()
    print("x86 specializations left on C (assembly-only upstream):")
    tag = re.compile(r"_(%s)( \(alias\))?$" % "|".join(X86_TAGS))
    for d in sorted(set(dropped)):
        if re.search(r"\b%s_c\b" % tag.sub("", d), declared):  # the headers declare it
            print("  " + d)
    for n in os.listdir(tmp):
        os.remove(os.path.join(tmp, n))
    os.rmdir(tmp)


if __name__ == "__main__":
    main()
