# gen_vk32.py <ash dir> <hle toml> <out.rs>
# Generates the 32-bit (AArch32) Vulkan argument translation for vkhle: a 32-bit program's structures are copied
# into the 64-bit layout vkhle's handlers read (pointers widened, nested structures converted), dispatchable
# handles (pointers in a 32-bit program) mapped to the host's, and results written back in the 32-bit layout.
import re, json, sys

A, HLE, OUT = sys.argv[1], sys.argv[2], sys.argv[3]
src = open(A + '/src/vk/definitions.rs', encoding='utf8').read()
allsrc = src + open(A + '/src/vk/features.rs', encoding='utf8').read() + open(A + '/src/vk/extensions.rs', encoding='utf8').read()
consts = {m.group(1): int(m.group(2)) for m in re.finditer(r'pub const (\w+): (?:usize|u32) = (\d+);', open(A + '/src/vk/constants.rs', encoding='utf8').read())}
structs = {}
for m in re.finditer(r"pub struct (\w+)(?:<'a>)? \{\n(.*?)\n\}", src, re.S):
    fields = []
    for line in m.group(2).split('\n'):
        fm = re.match(r'\s*pub (\w+): (.+),$', line)
        if fm and fm.group(1) != '_marker':
            fields.append((fm.group(1), re.sub(r"<'(?:a|_)>", '', fm.group(2)).strip()))
    structs[m.group(1)] = fields
unions = {}
for m in re.finditer(r'pub union (\w+) \{\n(.*?)\n\}', src, re.S):
    unions[m.group(1)] = [(fm.group(1), fm.group(2)) for fm in re.finditer(r'pub (\w+): (.+),', m.group(2))]
lens = {}
for m in re.finditer(r"impl<'a> (\w+)<'a> \{(.*?)\n\}\n", src, re.S):
    for f in re.finditer(r"pub fn \w+\(mut self, \w+: &'a (?:mut )?\[[^\]]+\]\) -> Self \{\n(.*?)\n\s*self\n", m.group(2), re.S):
        cnt = re.findall(r'self\.(\w+) = \w+\.len\(\) as _;', f.group(1))
        ptr = re.findall(r'self\.(\w+) = \w+\.as_(?:mut_)?ptr\(\)', f.group(1))
        if ptr and cnt:
            lens.setdefault(m.group(1), {})[ptr[0]] = cnt[0]
pfn = {}
for m in re.finditer(r'pub type PFN_(vk\w+) =\s*unsafe extern "system" fn\((.*?)\)(?: -> (\w+))?;', allsrc, re.S):
    args = [(a.split(':')[0].strip(), re.sub(r"<'(?:a|_)>|crate::vk::", '', a.split(':', 1)[1]).strip()) for a in re.split(r',\s*', m.group(2).strip()) if a.strip()]
    pfn[m.group(1)] = args
DH = set(re.findall(r'define_handle!\(\s*(\w+),', allsrc))
NDH = set(re.findall(r'handle_nondispatchable!\(\s*(\w+),', allsrc))
F64 = set(re.findall(r'vk_bitflags_wrapped!\((\w+), Flags64\)', open(A + '/src/vk/bitflags.rs', encoding='utf8').read()))
STYPE = {}
for m in re.finditer(r"unsafe impl(?:<'a>)? TaggedStructure for (\w+)(?:<'a>)? \{\n\s*const STRUCTURE_TYPE: StructureType = StructureType::(\w+);", src):
    STYPE[m.group(1)] = m.group(2)

def layout(t, b32):
    """(size, align) of type t in the 32-bit (b32) or 64-bit ABI."""
    P = 4 if b32 else 8
    t = t.strip()
    if t.startswith('*') or t.startswith('Option<PFN') or t in ('usize', 'isize'):
        return (P, P)
    m = re.match(r'\[(.+); (\w+)\]$', t)
    if m:
        n = int(m.group(2)) if m.group(2).isdigit() else consts[m.group(2)]
        s, a = layout(m.group(1), b32)
        return (s * n, a)
    if t in ('u8', 'i8', 'c_char'): return (1, 1)
    if t in ('u16', 'i16'): return (2, 2)
    if t in ('u64', 'i64', 'f64', 'DeviceSize', 'DeviceAddress', 'Flags64') or t in F64 or t in NDH: return (8, 8)
    if t in DH: return (P, P)
    if t in structs:
        off, al = 0, 1
        for _, ft in structs[t]:
            s, a = layout(ft, b32)
            off = (off + a - 1) // a * a + s
            al = max(al, a)
        return ((off + al - 1) // al * al, al)
    if t in unions:
        s = max(layout(ft, b32)[0] for _, ft in unions[t]); al = max(layout(ft, b32)[1] for _, ft in unions[t])
        return ((s + al - 1) // al * al, al)
    return (4, 4)  # u32, i32, f32, Bool32, enums, 32-bit flags

def offsets(t, b32):
    off, out = 0, []
    for fn, ft in structs[t]:
        s, a = layout(ft, b32)
        off = (off + a - 1) // a * a
        out.append(off); off += s
    return out

def same(t):
    """Whether t has the same layout in both ABIs (no pointers, size_t or dispatchable handles inside)."""
    t = t.strip()
    if t.startswith('*') or t.startswith('Option<PFN') or t in ('usize', 'isize') or t in DH: return False
    m = re.match(r'\[(.+); (\w+)\]$', t)
    if m: return same(m.group(1))
    if t in structs: return all(same(ft) for _, ft in structs[t])
    if t in unions: return all(same(ft) for _, ft in unions[t])
    return True

def pointee(t):
    m = re.match(r'\*(?:const|mut) (.+)$', t.strip())
    return m.group(1).strip() if m else None

need = set()      # structs that need a 32 -> 64 converter
need_out = set()  # structs that need a 64 -> 32 converter (results)

def mark(t, out=False):
    if t in structs and not same(t):
        s = need_out if out else need
        if t in s: return
        s.add(t)
        for _, ft in structs[t]:
            p = pointee(ft)
            if p and p in structs: mark(p, out)
            elif ft in structs: mark(ft, out)
            m = re.match(r'\[(\w+); \w+\]$', ft)
            if m and m.group(1) in structs: mark(m.group(1), out)

def conv_fn(t):
    """Rust: fn c_<t>(x: &mut X, s: u64 (32-bit layout), d: u64 (64-bit layout)) converting one structure."""
    o32, o64 = offsets(t, True), offsets(t, False)
    L = [f'fn c_{t}(x: &mut X, s: u64, d: u64) {{']
    fl = dict(structs[t])
    for i, (fn, ft) in enumerate(structs[t]):
        a, b = o32[i], o64[i]
        p = pointee(ft)
        if fn == 'p_next':
            L.append(f'    x.next(s + {a}, d + {b});')
        elif ft in DH:
            L.append(f'    x.dh(s + {a}, d + {b});')
        elif ft in ('usize', 'isize') or ft.startswith('Option<PFN'):
            L.append(f'    x.wide(s + {a}, d + {b});')
        elif p is not None:
            cnt = lens.get(t, {}).get(fn)
            cnt_expr = None
            if cnt is not None:
                ci = [n for n, _ in structs[t]].index(cnt)
                cs = layout(fl[cnt], True)[0]
                cnt_expr = f'x.r{cs * 8}(s + {o32[ci]}) as u64'
            if p in DH:
                L.append(f'    x.dh_array(s + {a}, d + {b}, {cnt_expr or 1});')
            elif p in structs and not same(p):
                s32, s64 = layout(p, True)[0], layout(p, False)[0]
                L.append(f'    x.array(s + {a}, d + {b}, {cnt_expr or 1}, {s32}, {s64}, c_{p});')
            elif re.match(r'\*(?:const|mut) ', p or ''):
                # pointer to pointers: char** names (widened element by element)
                L.append(f'    x.ptr_array(s + {a}, d + {b}, {cnt_expr or 1});')
            else:
                L.append(f'    x.wide(s + {a}, d + {b});')
        elif ft in structs and not same(ft):
            L.append(f'    c_{ft}(x, s + {a}, d + {b});')
        elif re.match(r'\[(\w+); \w+\]$', ft) and not same(ft):
            m = re.match(r'\[(\w+); (\w+)\]$', ft); n = int(m.group(2)) if m.group(2).isdigit() else consts[m.group(2)]
            e = m.group(1); s32, s64 = layout(e, True)[0], layout(e, False)[0]
            f_ = 'x.dh(' if e in DH else f'c_{e}(x, '
            L.append(f'    for i in 0..{n} {{ {f_}s + {a} + i * {s32}, d + {b} + i * {s64}); }}')
        else:
            L.append(f'    x.copy(s + {a}, d + {b}, {layout(ft, True)[0]});')
    L.append('}')
    return '\n'.join(L)

def back_fn(t):
    """Rust: fn b_<t>(x: &mut X, d: u64 (64-bit layout), s: u64 (32-bit layout)): a result back to the program."""
    o32, o64 = offsets(t, True), offsets(t, False)
    L = [f'fn b_{t}(x: &mut X, d: u64, s: u64) {{']
    for i, (fn, ft) in enumerate(structs[t]):
        a, b = o32[i], o64[i]
        if fn == 'p_next' or fn == 's_type':
            continue  # the program's own
        if ft in DH:
            L.append(f'    x.dh_back(d + {b}, s + {a});')
        elif ft in ('usize', 'isize') or pointee(ft) is not None or ft.startswith('Option<PFN'):
            L.append(f'    x.narrow(d + {b}, s + {a});')
        elif ft in structs and not same(ft):
            L.append(f'    b_{ft}(x, d + {b}, s + {a});')
        elif re.match(r'\[(\w+); \w+\]$', ft) and not same(ft):
            m = re.match(r'\[(\w+); (\w+)\]$', ft); n = int(m.group(2)) if m.group(2).isdigit() else consts[m.group(2)]
            e = m.group(1); s32, s64 = layout(e, True)[0], layout(e, False)[0]
            f_ = 'x.dh_back(' if e in DH else f'b_{e}(x, '
            L.append(f'    for i in 0..{n} {{ {f_}d + {b} + i * {s64}, s + {a} + i * {s32}); }}')
        else:
            L.append(f'    x.copy_back(d + {b}, s + {a}, {layout(ft, True)[0]});')
    L.append('}')
    return '\n'.join(L)

names = re.findall(r'"(vk\w+)"', open(HLE, encoding='utf8').read())
fns, sigs, skipped = [], [], []
# Out-arrays of dispatchable handles whose count is in an input structure.
DH_OUT_COUNT = {'vkAllocateCommandBuffers': ('p_allocate_info', 'CommandBufferAllocateInfo', 'command_buffer_count')}
for n in names:
    if n not in pfn:
        skipped.append(n); continue
    args = pfn[n]
    sig = ''.join('l' if layout(t, False)[0] == 8 and not (t.startswith('*') or t in DH or t in ('usize', 'isize')) else ('f' if t == 'f32' else 'w') for _, t in args)
    sigs.append((n, sig))
    pre, post = [], []
    an = [a for a, _ in args]
    for i, (a, t) in enumerate(args):
        p = pointee(t)
        cnt = None
        # the count argument before an array: <name>_count, or a pointer to it
        base = a[2:] if a.startswith('p_') else a
        for j, (b, bt) in enumerate(args):
            if b in (base[:-1] + '_count', base + '_count', base.rstrip('s') + '_count') or (b.endswith('_count') and j == i - 1):
                cnt = (j, bt)
        if t in DH:
            pre.append(f'    x.arg_dh(cpu, {i});')
        elif p is None:
            continue
        elif t.startswith('*const'):
            if p in DH:
                pre.append(f'    x.arg_dh_array(cpu, {i}, {f"cpu.x[{cnt[0]}]" if cnt else "1"});')
            elif p == 'AllocationCallbacks':
                pass  # vkhle never passes the program's allocator on
            elif p in structs and not same(p):
                mark(p)
                s32, s64 = layout(p, True)[0], layout(p, False)[0]
                c = f'cpu.x[{cnt[0]}]' if cnt and not cnt[1].startswith('*') else '1'
                pre.append(f'    x.arg_array(cpu, {i}, {c}, {s32}, {s64}, c_{p});')
            elif p.startswith('*'):
                pre.append(f'    x.arg_ptr_array(cpu, {i}, {f"cpu.x[{cnt[0]}]" if cnt else "1"});')
            # plain data: the 32-bit address is the guest address as it is
        else:  # *mut: results
            if p in DH:
                if n in DH_OUT_COUNT:
                    ia, st, cf = DH_OUT_COUNT[n]
                    ci = an.index(ia); o = offsets(st, True)[[f for f, _ in structs[st]].index(cf)]
                    c = f'x.r32(cpu.x[{ci}] + {o}) as u64'
                elif cnt and cnt[1].startswith('*mut'):
                    c = f'x.r32(cpu.x[{cnt[0]}]) as u64'
                else:
                    c = '1'
                pre.append(f'    let out{i} = x.out(cpu, {i}, 8 * ({c}).max(1));')
                post.append(f'    x.out_dh_back(out{i}, orig[{i}], {c});'.replace('cpu.x[', 'orig['))
            elif p == '*mut c_void':
                pre.append(f'    let out{i} = x.out(cpu, {i}, 8);')
                post.append(f'    x.out_ptr_back(out{i}, orig[{i}]);')
            elif p in structs and not same(p):
                mark(p, True); mark(p)
                s32, s64 = layout(p, True)[0], layout(p, False)[0]
                c = f'x.r32(cpu.x[{cnt[0]}]) as u64' if cnt and cnt[1].startswith('*mut') else '1'
                pre.append(f'    let out{i} = x.out_struct(cpu, {i}, {c}, {s32}, {s64}, c_{p});')
                post.append(f'    x.out_struct_back(out{i}, orig[{i}], {c}, {s32}, {s64}, b_{p});'.replace('cpu.x[', 'orig['))
    pre = [re.sub(r'cpu\.x\[(\d+)\]', r'x.arg(cpu, \1)', l) for l in pre]
    # counts read before the call that takes cpu mutably
    hoisted, lets = [], []
    for k, l in enumerate(pre):
        m2 = re.search(r'(\(?x\.r32\(x\.arg\(cpu, \d+\)(?: \+ \d+)?\) as u64\)?(?:\.max\(1\))?|x\.arg\(cpu, \d+\))', l.split('(', 1)[1] if '(' in l else '')
        if m2:
            e = m2.group(1)
            lets.append(f'    let n{k} = {e};')
            l = l.replace(e, f'n{k}', 1)
        hoisted.append(l)
    pre = lets + hoisted
    fns.append((n, pre, post))

# Converters for every structure reachable, and pNext structures by type.
for s in list(STYPE):
    if s in structs and not same(s) and any(s == p for p in list(need)):
        pass
out = ['// Generated by gen_vk32.py from ash ' + A.split('ash-')[-1] + ' and the Galaxy/3D All-Stars hle list. Do not edit.',
       '#![allow(non_snake_case, unused_variables, clippy::all)]', 'use super::X;', 'use crate::cpu::Cpu;', '']
done = set()
def emit_all(setn, f, prefix):
    for t in sorted(setn):
        out.append(f(t)); out.append('')
emit_all(need, conv_fn, 'c_')
emit_all(need_out, back_fn, 'b_')
# pNext: structures by sType, converted when the program chains them.
pn = sorted(t for t in STYPE if t in structs and not same(t))
for t in pn:
    if t not in need:
        mark(t)
missing = sorted(need - set(re.findall(r'fn c_(\w+)\(', '\n'.join(out))))
for t in missing:
    out.append(conv_fn(t)); out.append('')
out.append('/// Converts a pNext structure (32-bit layout at s) into d; its 64-bit size, or None when unknown.')
out.append('pub fn next_size(st: i32) -> Option<(u64, u64, fn(&mut X, u64, u64))> {')
out.append('    Some(match st {')
for t in pn:
    rv = re.search(r'pub const ' + STYPE[t] + r': Self = Self\((-?\d+)\);', open(A + '/src/vk/enums.rs', encoding='utf8').read() + open(A + '/src/vk/extensions.rs', encoding='utf8').read() + open(A + '/src/vk/feature_extensions.rs', encoding='utf8').read())
    if rv:
        out.append(f'        {rv.group(1)} => ({layout(t, True)[0]}, {layout(t, False)[0]}, c_{t} as fn(&mut X, u64, u64)),')
out.append('        _ => return None,')
out.append('    })')
out.append('}')
out.append('')
out.append('/// The AAPCS signature of each replaced function (abi32::set_signature).')
out.append('pub const SIGNATURES: &[(&str, &str)] = &[')
for n, s in sigs:
    if 'l' in s or 'f' in s:
        out.append(f'    ("{n}", "{s}"),')
out.append('];')
out.append('')
out.append('/// Before a replaced function runs: its arguments in the 64-bit layout. Results to write back after.')
out.append('pub fn pre(name: &str, x: &mut X, cpu: &mut Cpu) -> Vec<u64> {')
out.append('    match name {')
for n, pre, post in fns:
    if not pre:
        continue
    outs = [l.split('let ')[1].split(' =')[0] for l in pre if l.strip().startswith('let ')]
    out.append(f'        "{n}" => {{')
    out.extend('    ' + l for l in pre)
    out.append(f'            vec![{", ".join(outs)}]')
    out.append('        }')
out.append('        _ => Vec::new(),')
out.append('    }')
out.append('}')
out.append('')
out.append('/// After it ran: results in the program\'s layout (`outs` from `pre`, the arguments as the program passed them in `orig`).')
out.append('pub fn post(name: &str, x: &mut X, orig: &[u64], outs: &[u64]) {')
out.append('    match name {')
for n, pre, post in fns:
    if not post:
        continue
    outs = [l.split('let ')[1].split(' =')[0] for l in pre if l.strip().startswith('let ')]
    out.append(f'        "{n}" => {{')
    for k, o in enumerate(outs):
        out.append(f'            let {o} = outs[{k}];')
    out.extend('    ' + l.replace(', ' , ', ', 1) for l in post)
    out.append('        }')
out.append('        _ => {}')
out.append('    }')
out.append('}')
txt = '\n'.join(out) + '\n'
open(OUT, 'w', encoding='utf8').write(txt)
print('functions', len(fns), 'skipped', skipped, 'converters', len(need), 'back', len(need_out), 'pnext', len(pn), 'lines', txt.count('\n'))
