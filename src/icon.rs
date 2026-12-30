// Ikonet: en lyserød cirkel med en hvid pil ned mod en streg. Bruges til vinduet (main.rs) og,
// gennem build.rs, til selve exe-filen. Ren Rust, så build.rs kan bruge include! på den.

/// Ikonet som RGBA-pixels, `n` x `n`, tegnet med 4x4 supersampling.
#[allow(dead_code)]
pub fn icon_rgba(n: usize) -> Vec<u8> {
    const PINK: (u8, u8, u8) = (240, 72, 150);
    let arrow: [(f32, f32); 7] = [(112.0, 58.0), (144.0, 58.0), (144.0, 112.0), (180.0, 112.0), (128.0, 166.0), (76.0, 112.0), (112.0, 112.0)];
    let bar = |x: f32, y: f32| (76.0..=180.0).contains(&x) && (180.0..=198.0).contains(&y);
    let inside = |x: f32, y: f32| {
        let mut c = false;
        let mut j = arrow.len() - 1;
        for i in 0..arrow.len() {
            let (xi, yi) = arrow[i];
            let (xj, yj) = arrow[j];
            if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
                c = !c;
            }
            j = i;
        }
        c
    };
    let mut rgba = vec![0u8; n * n * 4];
    for py in 0..n {
        for px in 0..n {
            // I det 256 x 256-felt, pilen er tegnet i.
            let (mut circle, mut white) = (0u32, 0u32);
            for sy in 0..4 {
                for sx in 0..4 {
                    let x = (px as f32 + (sx as f32 + 0.5) / 4.0) * 256.0 / n as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / 4.0) * 256.0 / n as f32;
                    if (x - 128.0).powi(2) + (y - 128.0).powi(2) <= 120.0f32.powi(2) {
                        circle += 1;
                        if inside(x, y) || bar(x, y) {
                            white += 1;
                        }
                    }
                }
            }
            let i = (py * n + px) * 4;
            let t = white as f32 / circle.max(1) as f32;
            let mix = |a: u8| (a as f32 * (1.0 - t) + 255.0 * t) as u8;
            rgba[i] = mix(PINK.0);
            rgba[i + 1] = mix(PINK.1);
            rgba[i + 2] = mix(PINK.2);
            rgba[i + 3] = (circle * 255 / 16) as u8;
        }
    }
    rgba
}
