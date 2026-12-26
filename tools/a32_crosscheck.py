"""Cross-checks the A32 decoder (crates/swrc-recomp/src/a32/decode.rs) with
Capstone: for every distinct word in a dump written by
`cargo run --release -p swrc-recomp --example a32_coverage -- --dump <tsv> ...`,
compares the instruction family and the set of registers named.

usage: python tools/a32_crosscheck.py <words.tsv> [--show N]

Needs `pip install capstone`.
"""
import re
import sys
from collections import Counter, defaultdict

import capstone

CONDS = ("eq", "ne", "hs", "cs", "lo", "cc", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le", "al")

# Our op name -> mnemonic bases Capstone may print (after the condition,
# the flag-setting `s` and any .datatype suffix are removed).
FAMILY = {
    "Dp.Mov": {"mov", "lsl", "lsr", "asr", "ror", "rrx", "nop"},
    "Mem.LdWord": {"ldr", "ldrt", "pop"},
    "Mem.StWord": {"str", "strt", "push"},
    "Mem.LdByte": {"ldrb", "ldrbt"},
    "Mem.StByte": {"strb", "strbt"},
    "Mem.LdHalf": {"ldrh", "ldrht"},
    "Mem.StHalf": {"strh", "strht"},
    "Mem.LdHalfS": {"ldrsh", "ldrsht"},
    "Mem.LdByteS": {"ldrsb", "ldrsbt"},
    "Mem.LdDouble": {"ldrd"},
    "Mem.StDouble": {"strd"},
    "B": {"b", "bl"},
    "BlxImm": {"blx"},
    "Bx": {"bx", "bxj"},
    "BlxReg": {"blx"},
    "Block": {"ldm", "ldmda", "ldmdb", "ldmib", "ldmia", "stm", "stmda", "stmdb", "stmib", "stmia", "push", "pop"},
    "Movw": {"movw"},
    "Movt": {"movt"},
    "Mul.Mul": {"mul"},
    "Mul.Mla": {"mla"},
    "Mul.Mls": {"mls"},
    "Mul.Umull": {"umull"},
    "Mul.Smull": {"smull"},
    "Mul.Umlal": {"umlal"},
    "Mul.Smlal": {"smlal"},
    "Mul.Umaal": {"umaal"},
    "HalfMul.Smla": {"smlabb", "smlabt", "smlatb", "smlatt"},
    "HalfMul.Smlaw": {"smlawb", "smlawt"},
    "HalfMul.Smulw": {"smulwb", "smulwt"},
    "HalfMul.Smlal": {"smlalbb", "smlalbt", "smlaltb", "smlaltt"},
    "HalfMul.Smul": {"smulbb", "smulbt", "smultb", "smultt"},
    "HalfMul.Smlad": {"smlad", "smladx", "smuad", "smuadx"},
    "HalfMul.Smlsd": {"smlsd", "smlsdx", "smusd", "smusdx"},
    "HalfMul.Smlald": {"smlald", "smlaldx"},
    "HalfMul.Smlsld": {"smlsld", "smlsldx"},
    "HalfMul.Smmla": {"smmla", "smmlar", "smmul", "smmulr"},
    "HalfMul.Smmls": {"smmls", "smmlsr"},
    "Div": {"sdiv", "udiv"},
    "Clz": {"clz"},
    "Extend": {"sxtb", "sxth", "uxtb", "uxth", "sxtab", "sxtah", "uxtab", "uxtah", "sxtb16", "uxtb16", "sxtab16", "uxtab16"},
    "Rev": {"rev", "rev16", "revsh", "rbit"},
    "Bfx": {"sbfx", "ubfx"},
    "Bfi": {"bfi", "bfc"},
    "Sat": {"ssat", "usat", "ssat16", "usat16"},
    "SatArith": {"qadd", "qsub", "qdadd", "qdsub"},
    "Pkh": {"pkhbt", "pkhtb"},
    "Sel": {"sel"},
    "Usad8": {"usad8", "usada8"},
    "Svc": {"svc"},
    "Bkpt": {"bkpt"},
    "Udf": {"udf", "trap"},
    "LoadEx": {"ldrex", "ldrexb", "ldrexh", "ldrexd", "lda", "ldab", "ldah", "ldaex", "ldaexb", "ldaexh", "ldaexd"},
    "StoreEx": {"strex", "strexb", "strexh", "strexd", "stl", "stlb", "stlh", "stlex", "stlexb", "stlexh", "stlexd"},
    "Swp": {"swp", "swpb"},
    "Clrex": {"clrex"},
    "Barrier": {"dmb", "dsb", "isb"},
    "Hint.Nop": {"nop", "hint"},
    "Hint.Yield": {"yield"},
    "Hint.Wfe": {"wfe"},
    "Hint.Wfi": {"wfi"},
    "Hint.Sev": {"sev"},
    "Hint.Prefetch": {"pld", "pldw", "pli"},
    "Hint.Dbg": {"dbg"},
    "Mrs": {"mrs"},
    "MsrReg": {"msr"},
    "MsrImm": {"msr"},
    "Coproc": {"mrc", "mcr"},
    "Coproc64": {"mrrc", "mcrr"},
    "VMem": {"vldr", "vstr"},
    "VBlock": {"vldmia", "vldmdb", "vstmia", "vstmdb", "vpush", "vpop", "fldmiax", "fldmdbx", "fstmiax", "fstmdbx", "vldm", "vstm"},
    "VmovImm": {"vmov"},
    "Vcmp": {"vcmp", "vcmpe"},
    "Vcvt": {"vcvt", "vcvtr", "vcvtb", "vcvtt", "vcvta", "vcvtn", "vcvtp", "vcvtm"},
    "Vrint": {"vrintr", "vrintz", "vrintx", "vrinta", "vrintn", "vrintp", "vrintm"},
    "Vsel": {"vseleq", "vselvs", "vselge", "vselgt"},
    "VmovCoreS": {"vmov"},
    "VmovCore2": {"vmov"},
    "VmovScalar": {"vmov"},
    "VdupCore": {"vdup"},
    "Vmrs": {"vmrs"},
    "Vmsr": {"vmsr"},
    "System": {"cps", "cpsie", "cpsid", "setend", "srsda", "srsdb", "srsia", "srsib", "rfeda", "rfedb", "rfeia", "rfeib",
               "eret", "hvc", "smc", "mrs", "msr", "mcr2", "mrc2", "ldc2", "stc2", "cdp2", "ldc2l", "stc2l", "mcrr2", "mrrc2"},
    "CoprocOther": {"ldc", "stc", "ldcl", "stcl", "cdp"},
}

NEON_EXTRA = {
    "Vorr": {"vorr", "vmov"},
    "VmovImm": {"vmov"},
    "VmvnImm": {"vmvn"},
    "VorrImm": {"vorr"},
    "VbicImm": {"vbic"},
    "VshlImm": {"vshl"},
    "VqshlImm": {"vqshl"},
    "Vshll": {"vshll", "vmovl"},
    "VshllMax": {"vshll"},
    "VcvtFixed": {"vcvt"},
    "VcvtInt": {"vcvt"},
    "VcvtHalf": {"vcvt"},
    "VcvtRound": {"vcvta", "vcvtn", "vcvtp", "vcvtm"},
    "VcmpZero": {"vcgt", "vcge", "vceq", "vcle", "vclt"},
    "VdupScalar": {"vdup"},
    "Vrint": {"vrintn", "vrintx", "vrinta", "vrintz", "vrintm", "vrintp"},
    "Crypto": {"aese", "aesd", "aesmc", "aesimc", "sha1c", "sha1p", "sha1m", "sha1su0", "sha256h", "sha256h2", "sha256su1",
               "sha1h", "sha1su1", "sha256su0"},
    "Vmul": {"vmul"},
    "Vmull": {"vmull"},
}

REG_ALIAS = {"sb": "r9", "sl": "r10", "fp": "r11", "ip": "r12", "sp": "r13", "lr": "r14", "pc": "r15"}


def base(mn):
    mn = mn.split(".")[0]
    for c in CONDS:
        if mn.endswith(c) and len(mn) > len(c):
            return [mn, mn[: -len(c)]]
    return [mn]


def cs_regs(op_str, mn):
    regs = set()
    # Register ranges like {d8-d11}
    for a, b, k in re.findall(r"\b([sdq])(\d+)-[sdq](\d+)\b", op_str) and [] or []:
        pass
    for m in re.finditer(r"\{([^}]*)\}", op_str):
        for part in m.group(1).split(","):
            part = part.strip()
            rm = re.match(r"([sdq])(\d+)-[sdq](\d+)$", part)
            if rm:
                for i in range(int(rm.group(2)), int(rm.group(3)) + 1):
                    regs.add(f"{rm.group(1)}{i}")
    for tok in re.findall(r"\b(r\d+|[sdq]\d+|sb|sl|fp|ip|sp|lr|pc)\b", op_str):
        regs.add(REG_ALIAS.get(tok, tok))
    out = set()
    for x in regs:
        if x[0] == "q":
            out.add(f"d{2 * int(x[1:])}")
        else:
            out.add(x)
    if mn.startswith(("push", "pop", "vpush", "vpop")):
        out.add("r13")
    return out


def main():
    path = sys.argv[1]
    show = int(sys.argv[sys.argv.index("--show") + 1]) if "--show" in sys.argv else 6
    md = capstone.Cs(capstone.CS_ARCH_ARM, capstone.CS_MODE_ARM | capstone.CS_MODE_V8)
    total = ok = 0
    fam_bad = defaultdict(list)
    reg_bad = defaultdict(list)
    cs_none = defaultdict(list)
    imm_bad = defaultdict(list)
    ours_none = []
    for line in open(path):
        parts = line.rstrip("\n").split("\t")
        w = int(parts[0], 16)
        name = parts[1]
        ours = set(filter(None, parts[2].split(","))) if len(parts) > 2 else set()
        total += 1
        insns = list(md.disasm(w.to_bytes(4, "little"), 0x10000))
        if not insns:
            if name != "NONE":
                cs_none[name].append(w)
            continue
        i = insns[0]
        if name == "NONE":
            ours_none.append((w, i.mnemonic, i.op_str))
            continue
        bases = base(i.mnemonic)
        fam = name.split(".")[0]
        if fam == "Neon":
            nop = name.split(".", 1)[1]
            allowed = NEON_EXTRA.get(nop, {nop.lower()})
        elif fam == "Dp":
            o = name.split(".")[1].lower()
            allowed = {o, o + "s"} | (FAMILY["Dp.Mov"] | {x + "s" for x in FAMILY["Dp.Mov"]} if o == "mov" else set())
        elif fam == "NeonMem":
            allowed = {name.split(".")[1]}
        elif fam == "Parallel":
            allowed = {b for b in bases if re.match(r"^[suq][hq]?(add|sub|asx|sax)(8|16)$|^q(add|sub|asx|sax)(8|16)$", b)}
        elif fam == "Vfp":
            allowed = {name.split(".")[1].lower()}
        elif fam == "Mul":
            o = name.split(".")[1].lower()
            allowed = {o, o + "s"}
        else:
            allowed = FAMILY.get(name, {name.lower()})
        if not any(b in allowed or b.rstrip("s") in allowed for b in bases):
            fam_bad[(name, bases[-1])].append((w, i.mnemonic, i.op_str))
            continue
        theirs = cs_regs(i.op_str, i.mnemonic)
        if name in ("Hint.Prefetch", "Neon.Crypto"):
            ok += 1
            continue
        if name in ("Coproc", "Coproc64", "System", "CoprocOther"):
            theirs = {x for x in theirs if x.startswith("r")}
        if ours != theirs:
            reg_bad[name].append((w, i.mnemonic, i.op_str, sorted(ours), sorted(theirs)))
            continue
        if len(parts) > 3 and parts[3] != "-":
            mine = sorted(int(x) for x in parts[3].split(",") if x)
            nums = sorted({int(x, 0) for x in re.findall(r"#(-?(?:0x[0-9a-f]+|\d+))\b", i.op_str)})
            # Presentation differences: VEXT prints an element index,
            # non-canonical immediates print as "#imm8, #rot", push/pop hide
            # the offset.
            if name == "Neon.Vext" and len(nums) == 1:
                nums = [nums[0] * int(i.mnemonic.split(".")[1]) // 8]
            m2 = re.search(r"#(\d+), #(\d+)$", i.op_str)
            if fam == "Dp" and m2:
                a, r = int(m2.group(1)), int(m2.group(2))
                nums = [((a >> r) | (a << (32 - r))) & 0xFFFFFFFF if r else a]
            if i.mnemonic.startswith(("push", "pop")):
                nums = mine
            if mine != nums:
                imm_bad[name].append((w, i.mnemonic, i.op_str, mine, nums))
                continue
        ok += 1
    print(f"immediate mismatches: {sum(len(v) for v in imm_bad.values())}")
    for k, v in sorted(imm_bad.items(), key=lambda kv: -len(kv[1]))[:40]:
        print(f"  {k:22} x{len(v)}: " + "; ".join(f"{w:08x} {m} {o} ours={a} cs={b}" for w, m, o, a, b in v[:show]))
    print(f"{total} distinct words: {ok} agree with Capstone (family, registers and checked immediates)")
    print(f"family mismatches: {sum(len(v) for v in fam_bad.values())} in {len(fam_bad)} groups")
    for (k, b), v in sorted(fam_bad.items(), key=lambda kv: -len(kv[1]))[:40]:
        print(f"  ours {k:22} capstone {b:10} x{len(v)}: " + "; ".join(f"{w:08x} {m} {o}" for w, m, o in v[:show]))
    print(f"register mismatches: {sum(len(v) for v in reg_bad.values())}")
    for k, v in sorted(reg_bad.items(), key=lambda kv: -len(kv[1]))[:40]:
        print(f"  {k:22} x{len(v)}: " + "; ".join(f"{w:08x} {m} {o} ours={a} cs={b}" for w, m, o, a, b in v[:show]))
    print(f"we decode, Capstone doesn't: {sum(len(v) for v in cs_none.values())}")
    for k, v in sorted(cs_none.items(), key=lambda kv: -len(kv[1]))[:20]:
        print(f"  {k:22} x{len(v)}: " + " ".join(f"{w:08x}" for w in v[:show]))
    print(f"Capstone decodes, we don't: {len(ours_none)}")
    for w, m, o in ours_none[:30]:
        print(f"  {w:08x} {m} {o}")


if __name__ == "__main__":
    main()
