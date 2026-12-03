// Homeport's anchor icon, drawn at any size. Used by the app (window icon,
// launcher icons) and by build.rs (the .exe's icon), so it has no imports.

/// RGBA pixels (n x n) of a teal disc with a navy anchor, antialiased.
pub fn anchor_rgba(n: usize) -> Vec<u8> {
    // Shapes are defined on a 64-unit square centred on 0.
    fn disc(x: f32, y: f32) -> bool {
        x * x + y * y <= 31.0 * 31.0
    }
    fn anchor(x: f32, y: f32) -> bool {
        let shank = x.abs() < 3.0 && (-17.0..20.0).contains(&y);
        let bar = (y + 10.5).abs() < 2.5 && x.abs() < 11.0;
        let ring = ((x * x + (y + 21.0) * (y + 21.0)).sqrt() - 5.0).abs() < 2.2;
        let arm = ((x * x + (y - 4.0) * (y - 4.0)).sqrt() - 16.0).abs() < 2.6 && y > 4.0;
        // Arrow tips at the arms' ends.
        let tip = |cx: f32| (x - cx).abs() + (y - 6.0).abs() * 0.8 < 4.5 && y < 9.0;
        shank || bar || ring || arm || tip(-16.0) || tip(16.0)
    }
    let teal = [0x2e_u8, 0xc4, 0xb6];
    let navy = [0x0f_u8, 0x1b, 0x2d];
    let ss = 4; // samples per axis
    let mut out = vec![0u8; n * n * 4];
    for py in 0..n {
        for px in 0..n {
            let (mut cover, mut dark) = (0u32, 0u32);
            for sy in 0..ss {
                for sx in 0..ss {
                    let x = ((px * ss + sx) as f32 + 0.5) / (n * ss) as f32 * 64.0 - 32.0;
                    let y = ((py * ss + sy) as f32 + 0.5) / (n * ss) as f32 * 64.0 - 32.0;
                    if disc(x, y) {
                        cover += 1;
                        if anchor(x, y) {
                            dark += 1;
                        }
                    }
                }
            }
            let i = (py * n + px) * 4;
            if cover == 0 {
                continue;
            }
            for c in 0..3 {
                let t = dark as f32 / cover as f32;
                out[i + c] = (teal[c] as f32 * (1.0 - t) + navy[c] as f32 * t).round() as u8;
            }
            out[i + 3] = (cover * 255 / (ss * ss) as u32) as u8;
        }
    }
    out
}
