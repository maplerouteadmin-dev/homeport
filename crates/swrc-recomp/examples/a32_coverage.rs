//! A32 decoder coverage on real 32-bit Switch modules.
//!
//! usage: cargo run --release -p swrc-recomp --example a32_coverage -- [--dump <file>] <module.elf|.nso>...
//!
//! Takes the ELF wrappers `swrc extract` writes (or NSOs), and reports:
//! - linear: every text word except literal-pool words (found from the
//!   PC-relative loads) and zero padding;
//! - reachable: the words reached by following control flow from the text
//!   start, BL targets and 4-byte code pointers in rodata/data. These are
//!   instructions for certain, so an undecoded one is a real gap.
//!
//! `--dump` writes each distinct reachable word with its decoded op
//! (`tools/a32_crosscheck.py` compares them with Capstone).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use swrc_recomp::a32::decode::{Flow, NeonMemKind, NeonOp, Op, Size, VReg, decode};

struct Module {
    name: String,
    text: (u32, Vec<u8>),
    other: Vec<(u32, Vec<u8>)>,
}

fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn rd64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn load(path: &str) -> Module {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let name = std::path::Path::new(path).file_stem().unwrap().to_string_lossy().into_owned();
    if b.starts_with(b"NSO0") {
        let n = swrc_formats::nso::parse(&b).expect("NSO");
        return Module {
            name,
            text: (n.text.memory_offset, n.text.bytes),
            other: vec![(n.rodata.memory_offset, n.rodata.bytes), (n.data.memory_offset, n.data.bytes)],
        };
    }
    assert!(b.starts_with(b"\x7fELF") && b[4] == 2, "{path}: expected NSO or the ELF64 wrapper of swrc extract");
    let (phoff, phnum) = (rd64(&b, 32) as usize, rd16(&b, 56) as usize);
    let mut text = None;
    let mut other = Vec::new();
    for i in 0..phnum {
        let p = phoff + i * 56;
        if rd32(&b, p) != 1 {
            continue;
        }
        let flags = rd32(&b, p + 4);
        let (off, va, fsz) = (rd64(&b, p + 8) as usize, rd64(&b, p + 16) as u32, rd64(&b, p + 32) as usize);
        let seg = (va, b[off..off + fsz].to_vec());
        if flags == 5 { text = Some(seg) } else { other.push(seg) }
    }
    Module { name, text: text.expect("no R-X segment"), other }
}

fn op_name(op: &Op) -> String {
    let s = format!("{op:?}");
    let mut name: String = s.chars().take_while(|c| c.is_alphanumeric()).collect();
    // A little more detail for the generic variants.
    match op {
        Op::Dp { op, .. } => write!(name, ".{op:?}").unwrap(),
        Op::Neon(x) => write!(name, ".{:?}", x.op).unwrap(),
        Op::Vfp { op, .. } => write!(name, ".{op:?}").unwrap(),
        Op::Mul { op, .. } => write!(name, ".{op:?}").unwrap(),
        Op::HalfMul { op, .. } => write!(name, ".{op:?}").unwrap(),
        Op::Mem { load, size, signed, .. } => write!(name, ".{}{size:?}{}", if *load { "Ld" } else { "St" }, if *signed { "S" } else { "" }).unwrap(),
        Op::Hint(h) => write!(name, ".{h:?}").unwrap(),
        Op::NeonMem(x) => write!(name, ".{}{}", if x.load { "vld" } else { "vst" }, x.elems).unwrap(),
        _ => {}
    }
    name
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut dump = None;
    if let Some(i) = args.iter().position(|a| a == "--dump") {
        dump = Some(args.remove(i + 1));
        args.remove(i);
    }
    let mut total = Totals::default();
    let mut distinct: BTreeMap<u32, String> = BTreeMap::new();
    for path in &args {
        let m = load(path);
        let t = survey(&m, &mut distinct);
        t.print(&m.name);
        total.add(&t);
    }
    if args.len() > 1 {
        total.print("all modules");
    }
    if let Some(p) = dump {
        let mut s = String::new();
        for (w, n) in &distinct {
            writeln!(s, "{w:08x}\t{n}").unwrap();
        }
        std::fs::write(&p, s).unwrap();
        eprintln!("{} distinct reachable words written to {p}", distinct.len());
    }
}

#[derive(Default)]
struct Totals {
    linear: u64,
    linear_ok: u64,
    reached: u64,
    reached_ok: u64,
    conditional: u64,
    ops: HashMap<String, u64>,
    gaps: HashMap<u32, (u64, u32)>,
    linear_gaps: HashMap<u32, u64>,
    thumb_calls: u64,
}

impl Totals {
    fn add(&mut self, o: &Totals) {
        self.linear += o.linear;
        self.linear_ok += o.linear_ok;
        self.reached += o.reached;
        self.reached_ok += o.reached_ok;
        self.conditional += o.conditional;
        self.thumb_calls += o.thumb_calls;
        for (k, v) in &o.ops {
            *self.ops.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &o.gaps {
            let e = self.gaps.entry(*k).or_insert((0, v.1));
            e.0 += v.0;
        }
        for (k, v) in &o.linear_gaps {
            *self.linear_gaps.entry(*k).or_default() += v;
        }
    }
    fn print(&self, name: &str) {
        let pct = |a: u64, b: u64| if b == 0 { 100.0 } else { 100.0 * a as f64 / b as f64 };
        println!("== {name}");
        println!("   linear sweep: {} of {} words decode ({:.3}%)", self.linear_ok, self.linear, pct(self.linear_ok, self.linear));
        println!(
            "   reachable:    {} of {} words decode ({:.4}%), {:.1}% conditional, {} BLX-to-Thumb",
            self.reached_ok,
            self.reached,
            pct(self.reached_ok, self.reached),
            pct(self.conditional, self.reached),
            self.thumb_calls
        );
        let mut gaps: Vec<_> = self.gaps.iter().collect();
        gaps.sort_by(|a, b| b.1.0.cmp(&a.1.0));
        for (w, (n, at)) in gaps.iter().take(20) {
            println!("     undecoded reachable {w:08x} x{n} (e.g. at 0x{at:x})");
        }
        let mut lg: Vec<_> = self.linear_gaps.iter().collect();
        lg.sort_by(|a, b| b.1.cmp(a.1));
        let top: Vec<String> = lg.iter().take(8).map(|(k, v)| format!("{k:02x}:{v}")).collect();
        if !top.is_empty() {
            println!("   linear undecoded by top byte: {}", top.join(" "));
        }
        let mut ops: Vec<_> = self.ops.iter().collect();
        ops.sort_by(|a, b| b.1.cmp(a.1));
        let line: Vec<String> = ops.iter().take(40).map(|(k, v)| format!("{k} {v}")).collect();
        println!("   reachable ops: {}", line.join(", "));
    }
}

fn survey(m: &Module, distinct: &mut BTreeMap<u32, String>) -> Totals {
    let (tva, tb) = (&m.text.0, &m.text.1);
    let tva = *tva;
    let n = tb.len() / 4;
    let word = |a: u32| -> Option<u32> {
        let o = a.checked_sub(tva)? as usize;
        (o + 4 <= tb.len() && o % 4 == 0).then(|| rd32(tb, o))
    };
    let in_text = |a: u32| a >= tva && ((a - tva) as usize) < tb.len();
    // Literal pools and BL targets from a linear pass.
    let mut literal = BTreeSet::new();
    let mut seeds: BTreeSet<u32> = BTreeSet::new();
    seeds.insert(tva);
    for i in 0..n {
        let pc = tva + 4 * i as u32;
        let w = rd32(tb, 4 * i);
        if let Some(ins) = decode(w, pc) {
            if let Some((a, len)) = ins.literal(pc) {
                for k in (0..len.max(4)).step_by(4) {
                    literal.insert((a & !3) + k);
                }
            }
            if let Flow::Call(t) = ins.flow()
                && in_text(t)
            {
                seeds.insert(t);
            }
        }
    }
    let strong = seeds.clone();
    // Code pointers in rodata/data (vtables, function tables, init arrays).
    for (va, bytes) in &m.other {
        for o in (0..bytes.len().saturating_sub(3)).step_by(4) {
            let v = rd32(bytes, o);
            let _ = va;
            if v & 3 == 0 && in_text(v) && !literal.contains(&v) {
                seeds.insert(v);
            }
        }
    }
    let mut t = Totals::default();
    for i in 0..n {
        let pc = tva + 4 * i as u32;
        let w = rd32(tb, 4 * i);
        if w == 0 || literal.contains(&pc) {
            continue;
        }
        t.linear += 1;
        if decode(w, pc).is_some() {
            t.linear_ok += 1;
        } else {
            *t.linear_gaps.entry(w >> 24).or_default() += 1;
        }
    }
    // Reachability. Pointer seeds that run into undecodable words early are
    // most likely data: a seed only counts once its walk succeeds.
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    for &s in &seeds {
        if seen.contains(&s) {
            continue;
        }
        let mut todo = vec![s];
        let mut local: Vec<u32> = Vec::new();
        let mut bad = false;
        let mut local_seen: BTreeSet<u32> = BTreeSet::new();
        while let Some(a) = todo.pop() {
            if seen.contains(&a) || !local_seen.insert(a) || literal.contains(&a) {
                continue;
            }
            let Some(w) = word(a) else { continue };
            local.push(a);
            let Some(ins) = decode(w, a) else {
                bad = true;
                continue;
            };
            let cond = ins.conditional();
            match ins.flow() {
                Flow::Next | Flow::Call(_) | Flow::IndirectCall | Flow::CallThumb(_) => todo.push(a + 4),
                Flow::Branch(tg) => {
                    if in_text(tg) {
                        todo.push(tg);
                    }
                    if cond {
                        todo.push(a + 4);
                    }
                }
                Flow::Return | Flow::IndirectJump => {
                    if cond {
                        todo.push(a + 4);
                    }
                    // `addls pc, pc, rX, lsl #2`: a table of branches follows.
                    if let Op::Dp { rn: 15, .. } = ins.op
                        && cond
                    {
                        let mut k = a + 8;
                        while let Some(x) = word(k) {
                            if !matches!(decode(x, k).map(|i| i.op), Some(Op::B { link: false, .. })) || k > a + 8 + 4 * 4096 {
                                break;
                            }
                            todo.push(k);
                            k += 4;
                        }
                    }
                }
                Flow::Stop => {}
            }
        }
        // A pointer seed whose walk meets an undecodable word was most
        // likely data, not code: only BL targets and the entry count then.
        if bad && !strong.contains(&s) {
            continue;
        }
        for a in local {
            if !seen.insert(a) {
                continue;
            }
            let w = word(a).unwrap();
            t.reached += 1;
            match decode(w, a) {
                Some(ins) => {
                    t.reached_ok += 1;
                    if ins.conditional() {
                        t.conditional += 1;
                    }
                    if matches!(ins.op, Op::BlxImm { .. }) {
                        t.thumb_calls += 1;
                    }
                    let name = op_name(&ins.op);
                    *t.ops.entry(name.clone()).or_default() += 1;
                    distinct.entry(w).or_insert_with(|| format!("{name}\t{}\t{}", regs(&ins.op), imms(&ins.op)));
                }
                None => {
                    let e = t.gaps.entry(w).or_insert((0, a));
                    e.0 += 1;
                    distinct.entry(w).or_insert_with(|| "NONE\t\t-".into());
                }
            }
        }
    }
    t
}

/// The registers an instruction names, as a sorted list (r0-r15, sN, dN;
/// Q registers as their first D register), for comparison with a
/// disassembler's operand text.
fn regs(op: &Op) -> String {
    use swrc_recomp::a32::decode::Operand;
    let mut v: BTreeSet<String> = BTreeSet::new();
    let mut r = |n: u8| {
        v.insert(format!("r{n}"));
    };
    let mut f: Vec<String> = Vec::new();
    let vr = |x: VReg| if x.double { format!("d{}", x.n) } else { format!("s{}", x.n) };
    match *op {
        Op::Dp { op, rd, rn, operand, .. } => {
            if !op.is_test() {
                r(rd);
            }
            if !op.is_move() {
                r(rn);
            }
            match operand {
                Operand::Imm { .. } => {}
                Operand::Reg { rm, .. } => r(rm),
                Operand::RegShiftReg { rm, rs, .. } => {
                    r(rm);
                    r(rs)
                }
            }
        }
        Op::Movw { rd, .. } | Op::Movt { rd, .. } => r(rd),
        Op::Mul { op, rd, rn, rm, ra, .. } => {
            r(rd);
            r(rn);
            r(rm);
            if !matches!(op, swrc_recomp::a32::decode::MulOp::Mul) {
                r(ra)
            }
        }
        Op::HalfMul { op, rd, rn, rm, ra, .. } => {
            use swrc_recomp::a32::decode::HalfMulOp as H;
            r(rd);
            r(rn);
            r(rm);
            if ra != 15 && !matches!(op, H::Smul | H::Smulw) || matches!(op, H::Smlal | H::Smlald | H::Smlsld) {
                r(ra)
            }
        }
        Op::Div { rd, rn, rm, .. } | Op::SatArith { rd, rn, rm, .. } | Op::Pkh { rd, rn, rm, .. } | Op::Sel { rd, rn, rm } | Op::Parallel { rd, rn, rm, .. } => {
            r(rd);
            r(rn);
            r(rm)
        }
        Op::Usad8 { rd, rn, rm, ra } => {
            r(rd);
            r(rn);
            r(rm);
            if ra != 15 {
                r(ra)
            }
        }
        Op::Clz { rd, rm } | Op::Rev { rd, rm, .. } => {
            r(rd);
            r(rm)
        }
        Op::Crc32 { rd, rn, rm, .. } => {
            r(rd);
            r(rn);
            r(rm)
        }
        Op::Extend { rd, rn, rm, .. } => {
            r(rd);
            r(rm);
            if rn != 15 {
                r(rn)
            }
        }
        Op::Bfx { rd, rn, .. } | Op::Sat { rd, rn, .. } => {
            r(rd);
            r(rn)
        }
        Op::Bfi { rd, rn, .. } => {
            r(rd);
            if rn != 15 {
                r(rn)
            }
        }
        Op::Mem { size, rt, addr, .. } => {
            r(rt);
            if size == Size::Double {
                r(rt + 1)
            }
            r(addr.rn);
            if let swrc_recomp::a32::decode::Offset::Reg { rm, .. } = addr.offset {
                r(rm)
            }
        }
        Op::Block { rn, regs, .. } => {
            r(rn);
            for i in 0..16 {
                if regs >> i & 1 == 1 {
                    r(i)
                }
            }
        }
        Op::Bx { rm } | Op::BlxReg { rm } => r(rm),
        Op::LoadEx { size, rt, rn, .. } => {
            r(rt);
            if size == Size::Double {
                r(rt + 1)
            }
            r(rn)
        }
        Op::StoreEx { size, rd, rt, rn, .. } => {
            if rd != 15 {
                r(rd)
            }
            r(rt);
            if size == Size::Double {
                r(rt + 1)
            }
            r(rn)
        }
        Op::Swp { rt, rt2, rn, .. } => {
            r(rt);
            r(rt2);
            r(rn)
        }
        Op::Mrs { rd, .. } => r(rd),
        Op::MsrReg { rn, .. } => r(rn),
        Op::Coproc { rt, .. } => r(rt),
        Op::Coproc64 { rt, rt2, .. } => {
            r(rt);
            r(rt2)
        }
        Op::VMem { vd, rn, .. } => {
            r(rn);
            f.push(vr(vd))
        }
        Op::VBlock { vd, count, rn, .. } => {
            r(rn);
            for i in 0..count {
                f.push(vr(VReg { double: vd.double, n: vd.n + i }))
            }
        }
        Op::Vfp { op, vd, vn, vm } => {
            use swrc_recomp::a32::decode::VfpOp as V;
            f.push(vr(vd));
            if !matches!(op, V::Vmov | V::Vabs | V::Vneg | V::Vsqrt) {
                f.push(vr(vn))
            }
            f.push(vr(vm))
        }
        Op::VmovImm { vd, .. } => f.push(vr(vd)),
        Op::Vcmp { vd, vm, with_zero, .. } => {
            f.push(vr(vd));
            if !with_zero {
                f.push(vr(vm))
            }
        }
        Op::Vcvt { vd, vm, .. } | Op::Vrint { vd, vm, .. } => {
            f.push(vr(vd));
            f.push(vr(vm))
        }
        Op::Vsel { vd, vn, vm, .. } => {
            f.push(vr(vd));
            f.push(vr(vn));
            f.push(vr(vm))
        }
        Op::VmovCoreS { rt, sn, .. } => {
            r(rt);
            f.push(format!("s{sn}"))
        }
        Op::VmovCore2 { rt, rt2, vm, pair_s, .. } => {
            r(rt);
            r(rt2);
            if pair_s {
                f.push(format!("s{vm}"));
                f.push(format!("s{}", vm + 1))
            } else {
                f.push(format!("d{vm}"))
            }
        }
        Op::VmovScalar { rt, dn, .. } => {
            r(rt);
            f.push(format!("d{dn}"))
        }
        Op::VdupCore { d, rt, .. } => {
            r(rt);
            f.push(format!("d{d}"))
        }
        Op::Vmrs { rt, .. } | Op::Vmsr { rt, .. } => {
            if rt != 15 {
                r(rt)
            }
        }
        Op::Neon(x) => {
            use NeonOp::*;
            f.push(format!("d{}", x.d));
            let three = matches!(
                x.op,
                Vhadd | Vqadd | Vrhadd | Vand | Vbic | Vorr | Vorn | Veor | Vbsl | Vbit | Vbif | Vhsub | Vqsub | Vcgt | Vcge | Vshl | Vqshl | Vrshl | Vqrshl | Vmax | Vmin
                    | Vabd | Vaba | Vadd | Vsub | Vtst | Vceq | Vmla | Vmls | Vmul | Vpmax | Vpmin | Vqdmulh | Vqrdmulh | Vpadd | Vfma | Vfms | Vacge | Vacgt
                    | Vrecps | Vrsqrts | Vmaxnm | Vminnm | Vaddl | Vaddw | Vsubl | Vsubw | Vaddhn | Vraddhn | Vabal | Vsubhn | Vrsubhn | Vabdl | Vmlal | Vqdmlal
                    | Vmlsl | Vqdmlsl | Vmull | Vqdmull | Vext
            );
            let imm_form = matches!(x.op, VmovImm | VmvnImm | VorrImm | VbicImm);
            if three {
                f.push(format!("d{}", x.n))
            }
            if matches!(x.op, Vtbl | Vtbx) {
                for i in 0..x.imm as u8 {
                    f.push(format!("d{}", x.n + i))
                }
            }
            if !imm_form {
                f.push(format!("d{}", x.m))
            }
        }
        Op::NeonMem(x) => {
            r(x.rn);
            if x.rm != 13 && x.rm != 15 {
                r(x.rm)
            }
            let regs = match x.kind {
                NeonMemKind::Multiple { regs } | NeonMemKind::AllLanes { regs } => regs,
                NeonMemKind::Lane { .. } => 1,
            };
            for i in 0..x.elems {
                for k in 0..regs {
                    f.push(format!("d{}", x.d + i * x.inc + k))
                }
            }
        }
        _ => {}
    }
    v.extend(f);
    v.into_iter().collect::<Vec<_>>().join(",")
}

/// The immediates a disassembler prints for some instruction classes
/// (`-` = not compared).
fn imms(op: &Op) -> String {
    use swrc_recomp::a32::decode::{NeonOp as N, Offset, Operand, Shift};
    let mut v: Vec<i64> = Vec::new();
    let sh = |shift: Shift, amount: u8, v: &mut Vec<i64>| {
        if shift != Shift::Rrx && amount != 0 {
            v.push(amount as i64)
        }
    };
    match *op {
        Op::Dp { operand, .. } => match operand {
            Operand::Imm { value, .. } => v.push(value as i64),
            Operand::Reg { shift, amount, .. } => sh(shift, amount, &mut v),
            Operand::RegShiftReg { .. } => {}
        },
        Op::Mem { addr, .. } => match addr.offset {
            Offset::Imm(i) => {
                if i != 0 {
                    v.push(i as i64)
                }
            }
            Offset::Reg { shift, amount, .. } => sh(shift, amount, &mut v),
        },
        Op::Movw { imm, .. } | Op::Movt { imm, .. } => v.push(imm as i64),
        Op::Svc { imm } => v.push(imm as i64),
        Op::Bfx { lsb, width, .. } => {
            v.push(lsb as i64);
            v.push(width as i64)
        }
        Op::Bfi { lsb, msb, .. } => {
            v.push(lsb as i64);
            v.push((msb - lsb + 1) as i64)
        }
        Op::VMem { imm, .. } => {
            if imm != 0 {
                v.push(imm as i64)
            }
        }
        Op::Neon(x) if matches!(x.op, N::Vshr | N::Vsra | N::Vrshr | N::Vrsra | N::Vsri | N::Vsli | N::VshlImm | N::VqshlImm | N::Vqshlu | N::Vshrn | N::Vrshrn | N::Vqshrn | N::Vqrshrn | N::Vqshrun | N::Vqrshrun | N::Vext | N::VcvtFixed) => {
            v.push(x.imm as i64)
        }
        Op::Neon(x) if x.op == N::Vshll && x.imm != 0 => v.push(x.imm as i64),
        Op::Neon(x) if x.op == N::Vshll => {}
        _ => return "-".into(),
    }
    v.sort();
    v.dedup();
    v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")
}
