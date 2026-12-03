//! Controller-style face-button glyphs in Nintendo TrueType extension fonts.
//!
//! Some titles render prompts as private-use font characters instead of
//! textures. `LoadFont` is an `hle_try` hook: this module edits those glyphs
//! in guest memory, then declines the call so the SDK loads the edited font.

use crate::hle::{GuestCall, Hle};
use crate::prompts::{Glyph, Icon};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

const LOAD_FONT: &str = "_ZN2nn6fontll18ScalableFontEngine8LoadFontEPcPKvjj";
const SFNT: [u8; 4] = [0, 1, 0, 0];
const BFTTF_MAGIC: u32 = 0x1802_9a7f;
const REVISION: u32 = 0x5357_5243; // "SWRC"
const MAX_FONT: usize = 64 * 1024 * 1024;
const CODEPOINTS: [u32; 8] = [0xe0a0, 0xe0a1, 0xe0a2, 0xe0a3, 0xe0e0, 0xe0e1, 0xe0e2, 0xe0e3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Cross,
    Circle,
    Square,
    Triangle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    Xbox([usize; 4]),
    PlayStation([Shape; 4]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PatchResult {
    Unchanged,
    AlreadyPatched,
    Patched,
    TooLarge,
}

#[derive(Clone, Copy)]
struct Table {
    offset: usize,
    length: usize,
}

struct Font {
    head: Table,
    cmap: Table,
    loca: Table,
    glyf: Table,
    glyphs: usize,
    short_loca: bool,
}

#[derive(Clone, Copy)]
struct Point {
    x: i16,
    y: i16,
    on: bool,
}

pub fn install(h: &mut Hle) {
    h.register_guest(LOAD_FONT, load_font);
}

fn selected_request() -> Option<Request> {
    crate::prompts::generation();
    let glyphs = [Icon::A, Icon::B, Icon::X, Icon::Y].map(crate::prompts::glyph_for);
    if glyphs.iter().all(Option::is_none) {
        return None;
    }
    let xbox = glyphs.map(|glyph| match glyph {
        Some(Glyph::XboxA) => Some(0),
        Some(Glyph::XboxB) => Some(1),
        Some(Glyph::XboxX) => Some(2),
        Some(Glyph::XboxY) => Some(3),
        _ => None,
    });
    if let [Some(a), Some(b), Some(x), Some(y)] = xbox {
        return Some(Request::Xbox([a, b, x, y]));
    }
    let ps = glyphs.map(|glyph| match glyph {
        Some(Glyph::Cross) => Some(Shape::Cross),
        Some(Glyph::Circle) => Some(Shape::Circle),
        Some(Glyph::Square) => Some(Shape::Square),
        Some(Glyph::Triangle) => Some(Shape::Triangle),
        _ => None,
    });
    if let [Some(a), Some(b), Some(x), Some(y)] = ps {
        Some(Request::PlayStation([a, b, x, y]))
    } else {
        None
    }
}

fn load_font(c: &mut GuestCall<'_>) {
    let Some(request) = selected_request() else {
        return c.decline();
    };
    let address = c.arg(2);
    let first = c.read(address, 12);
    let result = if first.get(..4) == Some(&SFNT) {
        read_plain(c, address, &first).and_then(|mut bytes| {
            let result = patch_ttf(&mut bytes, request)?;
            if result == PatchResult::Patched {
                c.write(address, &bytes);
            }
            Some(result)
        })
    } else {
        read_bfttf(c, address).and_then(|mut bytes| {
            let result = patch_bfttf(&mut bytes, request)?;
            if result == PatchResult::Patched {
                c.write(address, &bytes);
            }
            Some(result)
        })
    };
    match result {
        Some(PatchResult::Patched) => eprintln!(
            "[prompts] font 0x{address:x}: {} button glyphs",
            match request {
                Request::Xbox(_) => "Xbox",
                Request::PlayStation(_) => "PlayStation",
            }
        ),
        Some(PatchResult::TooLarge) if matches!(request, Request::PlayStation(_)) => {
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                eprintln!("[prompts] font 0x{address:x}: PlayStation button glyphs do not fit");
            }
        }
        _ => {}
    }
    c.decline();
}

fn read_plain(c: &GuestCall<'_>, address: u64, first: &[u8]) -> Option<Vec<u8>> {
    let tables = be16(first, 4)? as usize;
    let directory_len = 12usize.checked_add(tables.checked_mul(16)?)?;
    if tables == 0 || tables > 256 || directory_len > MAX_FONT {
        return None;
    }
    let directory = c.read(address, directory_len);
    let size = sfnt_extent(&directory)?;
    (size <= MAX_FONT).then(|| c.read(address, size))
}

fn read_bfttf(c: &GuestCall<'_>, address: u64) -> Option<Vec<u8>> {
    let encoded = c.read(address, 20);
    let key = le32(&encoded, 0)? ^ BFTTF_MAGIC;
    let mut header = encoded;
    xor_words(&mut header, key)?;
    if header.get(8..12) != Some(&SFNT) {
        return None;
    }
    let size = le32(&header, 4)? as usize;
    let total = size.checked_add(8)?;
    if size < 12 || total > MAX_FONT || !total.is_multiple_of(4) {
        return None;
    }
    Some(c.read(address, total))
}

fn patch_bfttf(bytes: &mut [u8], request: Request) -> Option<PatchResult> {
    let key = le32(bytes, 0)? ^ BFTTF_MAGIC;
    xor_words(bytes, key)?;
    let size = le32(bytes, 4)? as usize;
    if size.checked_add(8)? != bytes.len() || bytes.get(8..12) != Some(&SFNT) {
        xor_words(bytes, key)?;
        return None;
    }
    let result = patch_ttf(&mut bytes[8..], request);
    xor_words(bytes, key)?;
    result
}

fn xor_words(bytes: &mut [u8], key: u32) -> Option<()> {
    let (words, remainder) = bytes.as_chunks_mut::<4>();
    if !remainder.is_empty() {
        return None;
    }
    for word in words {
        let value = u32::from_le_bytes(*word) ^ key;
        *word = value.to_le_bytes();
    }
    Some(())
}

fn sfnt_extent(bytes: &[u8]) -> Option<usize> {
    if bytes.get(..4) != Some(&SFNT) {
        return None;
    }
    let count = be16(bytes, 4)? as usize;
    let mut end = 12usize.checked_add(count.checked_mul(16)?)?;
    for i in 0..count {
        let record = 12 + i * 16;
        let offset = be32(bytes, record + 8)? as usize;
        let length = be32(bytes, record + 12)? as usize;
        end = end.max(offset.checked_add(length)?);
    }
    Some(end)
}

impl Font {
    fn parse(bytes: &[u8]) -> Option<Self> {
        if sfnt_extent(bytes)? > bytes.len() {
            return None;
        }
        let head = table(bytes, b"head")?;
        let maxp = table(bytes, b"maxp")?;
        let cmap = table(bytes, b"cmap")?;
        let loca = table(bytes, b"loca")?;
        let glyf = table(bytes, b"glyf")?;
        let glyphs = be16(bytes, maxp.offset + 4)? as usize;
        let short_loca = match be16(bytes, head.offset + 50)? as i16 {
            0 => true,
            1 => false,
            _ => return None,
        };
        let loca_need = (glyphs + 1).checked_mul(if short_loca { 2 } else { 4 })?;
        if head.length < 54 || maxp.length < 6 || loca.length < loca_need {
            return None;
        }
        Some(Self {
            head,
            cmap,
            loca,
            glyf,
            glyphs,
            short_loca,
        })
    }

    fn locations(&self, bytes: &[u8]) -> Option<Vec<usize>> {
        (0..=self.glyphs)
            .map(|i| {
                if self.short_loca {
                    be16(bytes, self.loca.offset + i * 2).map(|n| n as usize * 2)
                } else {
                    be32(bytes, self.loca.offset + i * 4).map(|n| n as usize)
                }
            })
            .collect::<Option<Vec<_>>>()
            .filter(|v| v.windows(2).all(|w| w[0] <= w[1]) && v.last().copied().unwrap_or(0) <= self.glyf.length)
    }

    fn set_location(&self, bytes: &mut [u8], glyph: usize, offset: usize) -> Option<()> {
        if self.short_loca {
            if !offset.is_multiple_of(2) || offset / 2 > u16::MAX as usize {
                return None;
            }
            put_be16(bytes, self.loca.offset + glyph * 2, (offset / 2) as u16)
        } else {
            put_be32(bytes, self.loca.offset + glyph * 4, u32::try_from(offset).ok()?)
        }
    }

    fn glyph(&self, bytes: &[u8], locations: &[usize], glyph: usize) -> Option<Vec<u8>> {
        if glyph >= self.glyphs {
            return None;
        }
        let start = self.glyf.offset.checked_add(locations[glyph])?;
        let end = self.glyf.offset.checked_add(locations[glyph + 1])?;
        Some(bytes.get(start..end)?.to_vec())
    }
}

fn table(bytes: &[u8], tag: &[u8; 4]) -> Option<Table> {
    let count = be16(bytes, 4)? as usize;
    (0..count).find_map(|i| {
        let record = 12 + i * 16;
        (bytes.get(record..record + 4)? == tag).then(|| {
            let offset = be32(bytes, record + 8)? as usize;
            let length = be32(bytes, record + 12)? as usize;
            offset.checked_add(length).filter(|end| *end <= bytes.len())?;
            Some(Table { offset, length })
        })?
    })
}

fn cmap_glyph(bytes: &[u8], cmap: Table, codepoint: u32) -> Option<u16> {
    let count = be16(bytes, cmap.offset + 2)? as usize;
    let mut format4 = None;
    for i in 0..count {
        let record = cmap.offset + 4 + i * 8;
        let offset = be32(bytes, record + 4)? as usize;
        let sub = cmap.offset.checked_add(offset)?;
        match be16(bytes, sub)? {
            12 => {
                if let Some(glyph) = cmap12(bytes, sub, codepoint) {
                    return Some(glyph);
                }
            }
            4 => format4 = format4.or(Some(sub)),
            _ => {}
        }
    }
    format4.and_then(|sub| cmap4(bytes, sub, codepoint))
}

fn cmap12(bytes: &[u8], sub: usize, codepoint: u32) -> Option<u16> {
    let length = be32(bytes, sub + 4)? as usize;
    let end = sub.checked_add(length)?;
    let groups = be32(bytes, sub + 12)? as usize;
    if end > bytes.len() || sub.checked_add(16 + groups.checked_mul(12)?)? > end {
        return None;
    }
    for i in 0..groups {
        let group = sub + 16 + i * 12;
        let first = be32(bytes, group)?;
        let last = be32(bytes, group + 4)?;
        if (first..=last).contains(&codepoint) {
            let glyph = be32(bytes, group + 8)?.checked_add(codepoint - first)?;
            return (glyph != 0).then(|| u16::try_from(glyph).ok()).flatten();
        }
    }
    None
}

fn cmap4(bytes: &[u8], sub: usize, codepoint: u32) -> Option<u16> {
    let codepoint = u16::try_from(codepoint).ok()?;
    let length = be16(bytes, sub + 2)? as usize;
    let end = sub.checked_add(length)?;
    let segments = be16(bytes, sub + 6)? as usize / 2;
    let end_codes = sub + 14;
    let start_codes = end_codes.checked_add(segments * 2 + 2)?;
    let deltas = start_codes.checked_add(segments * 2)?;
    let ranges = deltas.checked_add(segments * 2)?;
    if end > bytes.len() || ranges.checked_add(segments * 2)? > end {
        return None;
    }
    for i in 0..segments {
        let last = be16(bytes, end_codes + i * 2)?;
        let first = be16(bytes, start_codes + i * 2)?;
        if (first..=last).contains(&codepoint) {
            let delta = be16(bytes, deltas + i * 2)?;
            let range = be16(bytes, ranges + i * 2)? as usize;
            let glyph = if range == 0 {
                codepoint.wrapping_add(delta)
            } else {
                let word = ranges + i * 2;
                let at = word.checked_add(range)?.checked_add((codepoint - first) as usize * 2)?;
                if at + 2 > end {
                    return None;
                }
                let glyph = be16(bytes, at)?;
                if glyph == 0 { 0 } else { glyph.wrapping_add(delta) }
            };
            return (glyph != 0).then_some(glyph);
        }
    }
    None
}

fn patch_ttf(bytes: &mut [u8], request: Request) -> Option<PatchResult> {
    let font = Font::parse(bytes)?;
    if be32(bytes, font.head.offset + 4)? == REVISION {
        return Some(PatchResult::AlreadyPatched);
    }
    let glyphs = CODEPOINTS.map(|cp| cmap_glyph(bytes, font.cmap, cp));
    let glyphs = glyphs.into_iter().collect::<Option<Vec<_>>>()?;
    if glyphs.iter().copied().collect::<BTreeSet<_>>().len() != glyphs.len() {
        return Some(PatchResult::Unchanged);
    }
    let locations = font.locations(bytes)?;
    let mut replacements = BTreeMap::new();
    match request {
        Request::Xbox(mapping) => {
            for set in 0..2 {
                for (target, source) in mapping.iter().copied().enumerate() {
                    let source_glyph = glyphs[set * 4 + source] as usize;
                    replacements.insert(glyphs[set * 4 + target], font.glyph(bytes, &locations, source_glyph)?);
                }
            }
        }
        Request::PlayStation(shapes) => {
            let mut old_size = 0usize;
            let mut new_size = 0usize;
            let align = if font.short_loca { 2 } else { 4 };
            for set in 0..2 {
                for (target, shape) in shapes.iter().copied().enumerate() {
                    let glyph = glyphs[set * 4 + target] as usize;
                    let old = font.glyph(bytes, &locations, glyph)?;
                    let bbox = glyph_bbox(&old)?;
                    let new = make_ps_glyph(bbox, shape, set == 0)?;
                    old_size = old_size.checked_add(old.len())?;
                    new_size = new_size.checked_add(align_up(new.len(), align)?)?;
                    replacements.insert(glyph as u16, new);
                }
            }
            if new_size > old_size {
                return Some(PatchResult::TooLarge);
            }
        }
    }
    if !rewrite_glyphs(bytes, &font, &locations, &replacements)? {
        return Some(PatchResult::TooLarge);
    }
    put_be32(bytes, font.head.offset + 4, REVISION)?;
    Some(PatchResult::Patched)
}

fn rewrite_glyphs(bytes: &mut [u8], font: &Font, locations: &[usize], replacements: &BTreeMap<u16, Vec<u8>>) -> Option<bool> {
    let first = *replacements.keys().next()? as usize;
    let last = *replacements.keys().next_back()? as usize;
    let start = locations[first];
    let end = locations[last + 1];
    let align = if font.short_loca { 2 } else { 4 };
    if !start.is_multiple_of(align) || !end.is_multiple_of(align) {
        return None;
    }
    let mut region = Vec::with_capacity(end - start);
    let mut new_locations = Vec::with_capacity(last - first + 2);
    for glyph in first..=last {
        new_locations.push(start + region.len());
        let block = if let Some(block) = replacements.get(&(glyph as u16)) {
            block.clone()
        } else {
            font.glyph(bytes, locations, glyph)?
        };
        region.extend_from_slice(&block);
        region.resize(align_up(region.len(), align)?, 0);
    }
    if region.len() > end - start {
        return Some(false);
    }
    region.resize(end - start, 0);
    new_locations.push(end);
    let at = font.glyf.offset.checked_add(start)?;
    bytes.get_mut(at..at + region.len())?.copy_from_slice(&region);
    for (i, offset) in new_locations.into_iter().enumerate() {
        font.set_location(bytes, first + i, offset)?;
    }
    Some(true)
}

fn glyph_bbox(glyph: &[u8]) -> Option<(i16, i16, i16, i16)> {
    if glyph.len() < 10 {
        return None;
    }
    let bbox = (be16(glyph, 2)? as i16, be16(glyph, 4)? as i16, be16(glyph, 6)? as i16, be16(glyph, 8)? as i16);
    (bbox.0 < bbox.2 && bbox.1 < bbox.3).then_some(bbox)
}

fn make_ps_glyph(bbox: (i16, i16, i16, i16), shape: Shape, outlined: bool) -> Option<Vec<u8>> {
    let (x_min, y_min, x_max, y_max) = bbox;
    let cx = (i32::from(x_min) + i32::from(x_max)) / 2;
    let cy = (i32::from(y_min) + i32::from(y_max)) / 2;
    let scale = (i32::from(x_max) - i32::from(x_min)).min(i32::from(y_max) - i32::from(y_min));
    if scale < 16 {
        return None;
    }
    let disc = scale * 40 / 100;
    let disc_inner = scale * 31 / 100;
    let symbol = scale * 22 / 100;
    let stroke = (scale * 6 / 100).max(2);
    let mut contours = Vec::new();
    if outlined {
        contours.push(circle(cx, cy, disc, true)?);
        contours.push(circle(cx, cy, disc_inner, false)?);
        shape_contours(&mut contours, cx, cy, symbol, stroke, shape, true)?;
    } else {
        contours.push(circle(cx, cy, disc, true)?);
        shape_contours(&mut contours, cx, cy, symbol, stroke, shape, false)?;
    }
    encode_glyph(bbox, &contours)
}

fn shape_contours(contours: &mut Vec<Vec<Point>>, cx: i32, cy: i32, size: i32, stroke: i32, shape: Shape, positive: bool) -> Option<()> {
    let mut ring = |outer: Vec<Point>, inner: Vec<Point>| {
        contours.push(orient(outer, positive));
        contours.push(orient(inner, !positive));
    };
    match shape {
        Shape::Circle => ring(circle(cx, cy, size, positive)?, circle(cx, cy, size - stroke, !positive)?),
        Shape::Square => ring(
            polygon(cx, cy, &[(-size, -size), (size, -size), (size, size), (-size, size)])?,
            polygon(
                cx,
                cy,
                &[
                    (-size + stroke, -size + stroke),
                    (size - stroke, -size + stroke),
                    (size - stroke, size - stroke),
                    (-size + stroke, size - stroke),
                ],
            )?,
        ),
        Shape::Triangle => {
            let inner = size - stroke * 2;
            ring(
                polygon(cx, cy, &[(0, size), (-size, -size), (size, -size)])?,
                polygon(cx, cy, &[(0, inner), (-inner, -inner), (inner, -inner)])?,
            );
        }
        Shape::Cross => {
            let t = stroke;
            let points = [
                (-size, -size + t),
                (-size + t, -size),
                (0, -t),
                (size - t, -size),
                (size, -size + t),
                (t, 0),
                (size, size - t),
                (size - t, size),
                (0, t),
                (-size + t, size),
                (-size, size - t),
                (-t, 0),
            ];
            contours.push(orient(polygon(cx, cy, &points)?, positive));
        }
    }
    Some(())
}

fn circle(cx: i32, cy: i32, radius: i32, ccw: bool) -> Option<Vec<Point>> {
    let mut points = Vec::with_capacity(16);
    let control = radius as f64 / (std::f64::consts::PI / 8.0).cos();
    for i in 0..8 {
        let on_angle = i as f64 * std::f64::consts::PI / 4.0;
        let off_angle = on_angle + std::f64::consts::PI / 8.0;
        points.push(point(cx, cy, radius as f64, on_angle, true)?);
        points.push(point(cx, cy, control, off_angle, false)?);
    }
    Some(orient(points, ccw))
}

fn point(cx: i32, cy: i32, radius: f64, angle: f64, on: bool) -> Option<Point> {
    Some(Point {
        x: i16::try_from(cx + (radius * angle.cos()).round() as i32).ok()?,
        y: i16::try_from(cy + (radius * angle.sin()).round() as i32).ok()?,
        on,
    })
}

fn polygon(cx: i32, cy: i32, points: &[(i32, i32)]) -> Option<Vec<Point>> {
    points
        .iter()
        .map(|(x, y)| {
            Some(Point {
                x: i16::try_from(cx + x).ok()?,
                y: i16::try_from(cy + y).ok()?,
                on: true,
            })
        })
        .collect()
}

fn orient(mut points: Vec<Point>, ccw: bool) -> Vec<Point> {
    let area: i64 = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len())
        .map(|(a, b)| i64::from(a.x) * i64::from(b.y) - i64::from(b.x) * i64::from(a.y))
        .sum();
    if (area > 0) != ccw {
        points.reverse();
    }
    points
}

fn encode_glyph(bbox: (i16, i16, i16, i16), contours: &[Vec<Point>]) -> Option<Vec<u8>> {
    let count = i16::try_from(contours.len()).ok()?;
    let points: Vec<Point> = contours.iter().flatten().copied().collect();
    if points.is_empty() || points.len() > u16::MAX as usize {
        return None;
    }
    let mut out = Vec::new();
    out.extend_from_slice(&count.to_be_bytes());
    for value in [bbox.0, bbox.1, bbox.2, bbox.3] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    let mut end = 0usize;
    for contour in contours {
        end = end.checked_add(contour.len())?;
        out.extend_from_slice(&u16::try_from(end - 1).ok()?.to_be_bytes());
    }
    out.extend_from_slice(&0u16.to_be_bytes()); // instruction length
    let mut flags = Vec::with_capacity(points.len());
    let (mut x_bytes, mut y_bytes) = (Vec::new(), Vec::new());
    let (mut old_x, mut old_y) = (0i32, 0i32);
    for p in points {
        let mut flag = u8::from(p.on);
        encode_delta(i32::from(p.x) - old_x, 0x02, 0x10, &mut flag, &mut x_bytes)?;
        encode_delta(i32::from(p.y) - old_y, 0x04, 0x20, &mut flag, &mut y_bytes)?;
        flags.push(flag);
        old_x = i32::from(p.x);
        old_y = i32::from(p.y);
    }
    let mut i = 0;
    while i < flags.len() {
        let run = flags[i..].iter().take_while(|flag| **flag == flags[i]).count().min(256);
        if run > 1 {
            out.push(flags[i] | 0x08);
            out.push((run - 1) as u8);
        } else {
            out.push(flags[i]);
        }
        i += run;
    }
    out.extend_from_slice(&x_bytes);
    out.extend_from_slice(&y_bytes);
    Some(out)
}

fn encode_delta(delta: i32, short: u8, same: u8, flag: &mut u8, out: &mut Vec<u8>) -> Option<()> {
    match delta {
        0 => *flag |= same,
        1..=255 => {
            *flag |= short | same;
            out.push(delta as u8);
        }
        -255..=-1 => {
            *flag |= short;
            out.push((-delta) as u8);
        }
        _ => out.extend_from_slice(&i16::try_from(delta).ok()?.to_be_bytes()),
    }
    Some(())
}

fn align_up(value: usize, align: usize) -> Option<usize> {
    value.checked_add(align - 1).map(|n| n / align * align)
}

fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn put_be16(bytes: &mut [u8], at: usize, value: u16) -> Option<()> {
    bytes.get_mut(at..at + 2)?.copy_from_slice(&value.to_be_bytes());
    Some(())
}

fn put_be32(bytes: &mut [u8], at: usize, value: u32) -> Option<()> {
    bytes.get_mut(at..at + 4)?.copy_from_slice(&value.to_be_bytes());
    Some(())
}

#[cfg(test)]
mod tests {

    /// SWRC_TEST_FONT=<a plain .ttf> (e.g. a decoded extension font; not in
    /// the repository): writes <font>.xbox.ttf and <font>.ps.ttf to look at.
    #[test]
    #[ignore]
    fn patch_a_real_font() {
        let Some(path) = std::env::var_os("SWRC_TEST_FONT") else { return };
        let path = std::path::PathBuf::from(path);
        let original = std::fs::read(&path).unwrap();
        // Standard mapping: Switch A/B/X/Y on Xbox B/A/Y/X, PS circle/cross/triangle/square.
        let cases = [
            ("xbox", Request::Xbox([1, 0, 3, 2])),
            ("ps", Request::PlayStation([Shape::Circle, Shape::Cross, Shape::Triangle, Shape::Square])),
        ];
        for (name, request) in cases {
            let mut bytes = original.clone();
            let result = patch_ttf(&mut bytes, request);
            assert_eq!(result, Some(PatchResult::Patched), "{name}");
            assert_eq!(bytes.len(), original.len());
            assert_eq!(patch_ttf(&mut bytes, request), Some(PatchResult::AlreadyPatched));
            std::fs::write(path.with_extension(format!("{name}.ttf")), &bytes).unwrap();
        }
    }
    use super::*;

    const BBOX: (i16, i16, i16, i16) = (-500, -500, 500, 500);

    fn original_glyph(id: i16) -> Vec<u8> {
        let contour = vec![
            Point {
                x: -200 + id,
                y: -180,
                on: true,
            },
            Point {
                x: 180,
                y: -180 + id,
                on: true,
            },
            Point { x: 0, y: 210, on: true },
        ];
        let mut glyph = encode_glyph(BBOX, &[contour]).unwrap();
        glyph.resize(320, id as u8);
        glyph
    }

    fn cmap(buttons: bool) -> Vec<u8> {
        let starts = if buttons { [0xe0a0u16, 0xe0e0, 0xffff] } else { [0xe100u16, 0xe140, 0xffff] };
        let ends = [starts[0] + 3, starts[1] + 3, 0xffff];
        let deltas = [(1i32 - i32::from(starts[0])) as i16 as u16, (5i32 - i32::from(starts[1])) as i16 as u16, 1];
        let mut format = Vec::new();
        format.extend_from_slice(&4u16.to_be_bytes());
        format.extend_from_slice(&40u16.to_be_bytes());
        format.extend_from_slice(&0u16.to_be_bytes());
        format.extend_from_slice(&6u16.to_be_bytes());
        format.extend_from_slice(&4u16.to_be_bytes());
        format.extend_from_slice(&1u16.to_be_bytes());
        format.extend_from_slice(&2u16.to_be_bytes());
        for value in ends {
            format.extend_from_slice(&value.to_be_bytes());
        }
        format.extend_from_slice(&0u16.to_be_bytes());
        for value in starts {
            format.extend_from_slice(&value.to_be_bytes());
        }
        for value in deltas {
            format.extend_from_slice(&value.to_be_bytes());
        }
        for _ in 0..3 {
            format.extend_from_slice(&0u16.to_be_bytes());
        }
        let mut cmap = Vec::new();
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&3u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&12u32.to_be_bytes());
        cmap.extend_from_slice(&format);
        cmap
    }

    fn make_font(buttons: bool) -> Vec<u8> {
        let mut head = vec![0; 54];
        put_be32(&mut head, 0, 0x0001_0000).unwrap();
        put_be32(&mut head, 4, 0x0001_0000).unwrap();
        put_be16(&mut head, 18, 1000).unwrap();
        put_be16(&mut head, 36, BBOX.0 as u16).unwrap();
        put_be16(&mut head, 38, BBOX.1 as u16).unwrap();
        put_be16(&mut head, 40, BBOX.2 as u16).unwrap();
        put_be16(&mut head, 42, BBOX.3 as u16).unwrap();
        put_be16(&mut head, 50, 1).unwrap();

        let mut maxp = vec![0; 6];
        put_be32(&mut maxp, 0, 0x0001_0000).unwrap();
        put_be16(&mut maxp, 4, 9).unwrap();

        let mut glyf = Vec::new();
        let mut locations = vec![0u32];
        locations.push(0); // glyph zero is empty
        for id in 1..=8 {
            glyf.extend_from_slice(&original_glyph(id));
            locations.push(glyf.len() as u32);
        }
        let mut loca = Vec::new();
        for offset in locations {
            loca.extend_from_slice(&offset.to_be_bytes());
        }

        let mut hhea = vec![0; 36];
        put_be32(&mut hhea, 0, 0x0001_0000).unwrap();
        put_be16(&mut hhea, 34, 9).unwrap();
        let mut hmtx = Vec::new();
        for _ in 0..9 {
            hmtx.extend_from_slice(&1000u16.to_be_bytes());
            hmtx.extend_from_slice(&0i16.to_be_bytes());
        }

        let tables = [
            (*b"head", head),
            (*b"maxp", maxp),
            (*b"cmap", cmap(buttons)),
            (*b"loca", loca),
            (*b"glyf", glyf),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
        ];
        let directory_len = 12 + tables.len() * 16;
        let mut font = vec![0; directory_len];
        font[..4].copy_from_slice(&SFNT);
        put_be16(&mut font, 4, tables.len() as u16).unwrap();
        for (i, (tag, data)) in tables.into_iter().enumerate() {
            font.resize(align_up(font.len(), 4).unwrap(), 0);
            let offset = font.len();
            font.extend_from_slice(&data);
            let record = 12 + i * 16;
            font[record..record + 4].copy_from_slice(&tag);
            put_be32(&mut font, record + 8, offset as u32).unwrap();
            put_be32(&mut font, record + 12, data.len() as u32).unwrap();
        }
        font.resize(align_up(font.len(), 4).unwrap(), 0);
        font
    }

    fn glyph_for_codepoint(font_bytes: &[u8], codepoint: u32) -> Vec<u8> {
        let font = Font::parse(font_bytes).unwrap();
        let locations = font.locations(font_bytes).unwrap();
        let glyph = cmap_glyph(font_bytes, font.cmap, codepoint).unwrap();
        font.glyph(font_bytes, &locations, glyph as usize).unwrap()
    }

    fn parse_simple(glyph: &[u8]) -> (usize, Vec<(i16, i16)>) {
        let contours = be16(glyph, 0).unwrap() as i16;
        assert!(contours > 0);
        let contours = contours as usize;
        let last_point = be16(glyph, 10 + (contours - 1) * 2).unwrap() as usize;
        let point_count = last_point + 1;
        let instructions_at = 10 + contours * 2;
        let instruction_len = be16(glyph, instructions_at).unwrap() as usize;
        let mut at = instructions_at + 2 + instruction_len;
        let mut flags = Vec::with_capacity(point_count);
        while flags.len() < point_count {
            let flag = glyph[at];
            at += 1;
            let repeat = if flag & 0x08 != 0 {
                let count = glyph[at] as usize + 1;
                at += 1;
                count
            } else {
                1
            };
            flags.extend(std::iter::repeat_n(flag & !0x08, repeat));
        }
        assert_eq!(flags.len(), point_count);
        let mut xs = Vec::with_capacity(point_count);
        let mut x = 0i32;
        for flag in &flags {
            let delta = if flag & 0x02 != 0 {
                let value = i32::from(glyph[at]);
                at += 1;
                if flag & 0x10 != 0 { value } else { -value }
            } else if flag & 0x10 != 0 {
                0
            } else {
                let value = i16::from_be_bytes(glyph[at..at + 2].try_into().unwrap());
                at += 2;
                i32::from(value)
            };
            x += delta;
            xs.push(x as i16);
        }
        let mut points = Vec::with_capacity(point_count);
        let mut y = 0i32;
        for (i, flag) in flags.iter().enumerate() {
            let delta = if flag & 0x04 != 0 {
                let value = i32::from(glyph[at]);
                at += 1;
                if flag & 0x20 != 0 { value } else { -value }
            } else if flag & 0x20 != 0 {
                0
            } else {
                let value = i16::from_be_bytes(glyph[at..at + 2].try_into().unwrap());
                at += 2;
                i32::from(value)
            };
            y += delta;
            points.push((xs[i], y as i16));
        }
        (contours, points)
    }

    #[test]
    fn xbox_swaps_glyph_data_and_is_idempotent() {
        let mut font = make_font(true);
        let original = font.clone();
        let original_glyphs = CODEPOINTS.map(|cp| glyph_for_codepoint(&original, cp));
        let size = font.len();
        let request = Request::Xbox([1, 0, 3, 2]);
        assert_eq!(patch_ttf(&mut font, request), Some(PatchResult::Patched));
        assert_eq!(font.len(), size);
        for set in 0..2 {
            for (target, source) in [1, 0, 3, 2].into_iter().enumerate() {
                assert_eq!(glyph_for_codepoint(&font, CODEPOINTS[set * 4 + target]), original_glyphs[set * 4 + source]);
            }
        }
        let once = font.clone();
        assert_eq!(patch_ttf(&mut font, request), Some(PatchResult::AlreadyPatched));
        assert_eq!(font, once);
    }

    #[test]
    fn playstation_glyphs_parse_fit_and_stay_in_the_original_box() {
        let mut font = make_font(true);
        let size = font.len();
        let request = Request::PlayStation([Shape::Circle, Shape::Cross, Shape::Triangle, Shape::Square]);
        assert_eq!(patch_ttf(&mut font, request), Some(PatchResult::Patched));
        assert_eq!(font.len(), size);
        for codepoint in CODEPOINTS {
            let glyph = glyph_for_codepoint(&font, codepoint);
            let (contours, points) = parse_simple(&glyph);
            assert!(contours >= 2);
            assert!(points.iter().all(|(x, y)| (BBOX.0..=BBOX.2).contains(x) && (BBOX.1..=BBOX.3).contains(y)));
        }
    }

    #[test]
    fn font_without_button_codepoints_is_untouched() {
        let mut font = make_font(false);
        let original = font.clone();
        let _ = patch_ttf(&mut font, Request::Xbox([1, 0, 3, 2]));
        assert_eq!(font, original);
    }

    #[test]
    fn bfttf_is_decoded_patched_and_encoded_in_place() {
        let font = make_font(true);
        let key = 0x1234_5678;
        let mut wrapped = Vec::new();
        wrapped.extend_from_slice(&BFTTF_MAGIC.to_le_bytes());
        wrapped.extend_from_slice(&(font.len() as u32).to_le_bytes());
        wrapped.extend_from_slice(&font);
        xor_words(&mut wrapped, key).unwrap();
        let encoded = wrapped.clone();
        assert_eq!(patch_bfttf(&mut wrapped, Request::Xbox([1, 0, 3, 2])), Some(PatchResult::Patched));
        assert_eq!(wrapped.len(), encoded.len());
        assert_ne!(wrapped, encoded);
        let decoded_key = le32(&wrapped, 0).unwrap() ^ BFTTF_MAGIC;
        assert_eq!(decoded_key, key);
        xor_words(&mut wrapped, decoded_key).unwrap();
        assert_eq!(le32(&wrapped, 0), Some(BFTTF_MAGIC));
        assert_eq!(le32(&wrapped, 4), Some(font.len() as u32));
        let patched = &wrapped[8..];
        let parsed = Font::parse(patched).unwrap();
        assert_eq!(be32(patched, parsed.head.offset + 4), Some(REVISION));
    }
}
