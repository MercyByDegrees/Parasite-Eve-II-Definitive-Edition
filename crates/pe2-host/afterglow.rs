//! Bake the approved 4:3 Afterglow layout once, independently of launcher themes and installed packs.
use std::path::{Path, PathBuf};

const W: u32 = 960;
const H: u32 = 720;

pub fn build(art: &Path) {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("afterglow.png");
    let banner = art.join("afterglow.png");
    let title = art.join("edition.png");
    println!("cargo:rerun-if-changed={}", art.display());
    if !banner.is_file() || !title.is_file() {
        // Source-only builds without the private artwork skip this screen.
        std::fs::write(out, []).unwrap();
        return;
    }
    let (bg, bw, bh) = super::load_rgba(&banner).expect("afterglow.png");
    let (logo, lw, lh) = super::load_rgba(&title).expect("edition.png");
    let (w, h) = (W as f32, H as f32);
    let art_h = h * 0.78;
    let scale = (w / bw as f32).max(art_h / bh as f32);
    let logo_scale = w * 0.62 / lw as f32;
    let (dx, dy) = 46.0_f32.to_radians().sin_cos();
    let span = w * dx + h * dy;
    let mut out_px = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        let cy = y as f32 + 0.5;
        let t = cy / art_h;
        let fade = if t < 0.81 { 1.0 - 0.2 * ((t - 0.64) / 0.17).max(0.0) } else { 0.8 * ((1.0 - t) / 0.19).max(0.0) };
        for x in 0..W {
            let cx = x as f32 + 0.5;
            // Anchor the wide portrait at its right edge. Fade to black beneath the title.
            let sx = bw as f32 + (cx - w) / scale - 0.5;
            let mut c = sample(&bg, bw, bh, sx, cy / scale - 0.5);
            let diagonal = (cx * dx + (h - cy) * dy) / span;
            let light = fade * ((diagonal - 0.09) / 0.48).clamp(0.0, 1.0);
            for channel in &mut c[..3] {
                *channel *= light;
            }
            // Screen-blend only the title. The lower part of the sheet contains menu options.
            let u = (cx - w * 0.026) / logo_scale;
            let v = (cy - h * 0.53) / logo_scale;
            if (0.0..lw as f32).contains(&u) && (0.0..lh as f32 * 0.71).contains(&v) {
                let l = sample(&logo, lw, lh, u - 0.5, v - 0.5);
                for k in 0..3 {
                    c[k] += (255.0 - c[k]) * (l[k] / 255.0);
                }
            }
            out_px.extend(c[..3].iter().map(|n| n.round() as u8));
            out_px.push(255);
        }
    }
    std::fs::write(out, super::encode_png(&out_px, W, H)).unwrap();
}

/// Bilinear sample of RGBA `src` (`w` x `h`) at (x, y) in its pixels.
fn sample(src: &[u8], w: u32, h: u32, x: f32, y: f32) -> [f32; 4] {
    let (x, y) = (x.clamp(0.0, (w - 1) as f32), y.clamp(0.0, (h - 1) as f32));
    let (x0, y0) = (x.floor() as u32, y.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let px = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        [src[i], src[i + 1], src[i + 2], src[i + 3]].map(f32::from)
    };
    let (a, b, c, d) = (px(x0, y0), px(x1, y0), px(x0, y1), px(x1, y1));
    std::array::from_fn(|k| (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy)
}
