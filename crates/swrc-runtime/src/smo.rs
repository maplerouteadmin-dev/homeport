//! Super Mario Odyssey: its hook handlers (the sites are in swrc-recomp
//! hooks.rs, per build of main).
//!
//! sead heaps with their lock always on. `sead::Heap::Heap(name, parent,
//! start, size, direction, enableLock)` gives a heap a critical section only
//! when asked to, and the game makes some without one (the stationed
//! resource heap among them): its loader threads share the main thread's
//! core at a lower priority, so on a console they never run while it does.
//! Here every guest thread has a host thread of its own, and now and then an
//! allocation fails in a heap with plenty free (sead halts at start-up).
//! Found by Super Odyssey PC Recomp
//! (github.com/Simon3Sarkis/super-odyssey-pc-recomp, tools/odyssey_patches.py;
//! MIT License, Copyright (c) 2026 Peiikai, Power Moon Recomp contributors
//! and Super Odyssey PC Recomp contributors), whose fix this is: after the
//! constructor has picked the heap's flags (w8: flags | 1 with the lock,
//! flags & !1 without), the lock bit is set.
//!
//! SWRC_SMO_HEAP_LOCK=0 turns it off.
//!
//! The Cap Kingdom's fog. The game draws the fog's height into half-float
//! textures and reads texels of them on the CPU
//! (`al::getF32FromLinearTextureF16`: it maps the texture's memory pool and
//! loads a halfword). What we render stays on the GPU, so it reads zeros
//! (there, Mario's and Cappy's ripples in the fog were refused). The hook
//! sits after the pool's mapping (x0: the pool's memory, x23: the texture's
//! offset in it) and writes that texture back to guest memory first, when
//! it was drawn to since the last read. The finding and both sites are
//! Super Odyssey PC Recomp's (docs/FOG-READBACK.md; MIT, as above); the
//! code is ours. Without it the fog doesn't clear round Mario: where the
//! camera dips into a valley he is lost in it (runs m_off*/m_on* of 5
//! December). The textures read are the top-down depth picture (512x512,
//! R16F, drawn once when the scene starts: al::OrthoDepthTexture) and the
//! fog's wave field (128x128, RGBA16F, every frame). As in Super Odyssey PC
//! Recomp the CPU gets a copy a frame or two old: the copy is made with the
//! GPU's next submission and written to guest memory once it is done
//! (Backend::download_late), at most once a frame per texture, and never
//! waiting for the GPU thread. SWRC_SMO_FOG_READ=0 turns it off;
//! SWRC_SMO_FOG_READ=wait reads the picture as it is now, waiting for the
//! GPU (the first version: a queue drain per frame).
//! (The fog covering the ground after a fall was something else: sampler
//! settings read late, quirks.rs.)

use crate::hle::{GuestCall, Hle};
use std::sync::OnceLock;

fn off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    *OFF.get_or_init(|| crate::envs::var("SWRC_SMO_HEAP_LOCK").is_some_and(|v| v == "0"))
}

/// Registers the hooks' handlers (by the names hooks.rs gives the sites).
pub fn install(h: &mut Hle) {
    h.register_guest("smo:heap_lock", |c: &mut GuestCall| {
        if !off() {
            c.cpu.x[8] |= 1;
        }
        c.decline(); // the constructor carries on
    });
    h.register_guest("smo:fog_read", |c: &mut GuestCall| {
        static MODE: OnceLock<u8> = OnceLock::new();
        let mode = *MODE.get_or_init(|| match crate::envs::var("SWRC_SMO_FOG_READ").as_deref() {
            Some("0") => 0,
            Some("wait") => 2,
            _ => 1,
        });
        let addr = c.cpu.x[0].wrapping_add(c.cpu.x[23]);
        let t0 = std::time::Instant::now();
        if mode == 2 {
            c.env.with_kernel(&mut |k| crate::nvn::download_image(k, addr));
        } else if mode == 1 {
            c.env.with_kernel(&mut |k| crate::nvn::download_image_late(k, addr));
        }
        // SWRC_SMO_FOG_STATS=1: the reads' cost to the game thread, every
        // 600 presented frames.
        if crate::env_flag!("SWRC_SMO_FOG_STATS") {
            static ST: std::sync::Mutex<(u64, u64, f64, f64)> = std::sync::Mutex::new((0, 0, 0.0, 0.0));
            let ms = t0.elapsed().as_secs_f64() * 1e3;
            let frame = crate::input::presented();
            let mut st = ST.lock().unwrap();
            if st.0 == 0 {
                st.0 = frame;
            }
            st.1 += 1;
            st.2 += ms;
            st.3 = st.3.max(ms);
            if frame >= st.0 + 600 {
                use std::sync::atomic::Ordering::Relaxed;
                let landed = crate::vk::backend::LATE_LANDED.swap(0, Relaxed);
                let age = crate::vk::backend::LATE_AGE.swap(0, Relaxed);
                eprintln!(
                    "[fogread] frames {}-{frame}: {} reads, {:.3} ms a frame in the read-back, longest {:.2} ms; {landed} copies taken, {:.2} frames old on average",
                    st.0,
                    st.1,
                    st.2 / (frame - st.0) as f64,
                    st.3,
                    age as f64 / landed.max(1) as f64
                );
                *st = (frame, 0, 0.0, 0.0);
            }
        }
        // SWRC_SMO_FOG_LOG=1: each read (x19 components per texel, x20 the
        // component, x21 y, x22 x, x24 texels per row) and the half float
        // the game will load.
        if crate::env_flag!("SWRC_SMO_FOG_LOG") {
            let addr = c.cpu.x[0].wrapping_add(c.cpu.x[23]);
            let (n, comp, y, x, row) = (c.cpu.x[19] as u32, c.cpu.x[20] as u32, c.cpu.x[21] as u32, c.cpu.x[22] as u32, c.cpu.x[24] as u32);
            let index = y.wrapping_mul(row).wrapping_add(x).wrapping_mul(n) as i32 as i64 as u64;
            let at = addr.wrapping_add(index.wrapping_mul(2)).wrapping_add(comp as u64 * 2);
            let mut v = 0u16;
            c.env.with_kernel(&mut |k| v = k.mem.read_vec(at, 2).map(|b| u16::from_le_bytes([b[0], b[1]])).unwrap_or(0));
            eprintln!("[fogread] frame {} texture 0x{addr:x} x {x} y {y} component {comp} of {n}, {row} a row: 0x{v:04x}", crate::input::presented());
        }
        c.decline(); // the reader carries on
    });
}
