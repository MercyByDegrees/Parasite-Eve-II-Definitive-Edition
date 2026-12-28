//! Bake the approved 4:3 Afterglow layout once, independently of launcher themes and installed packs.
use std::path::{Path, PathBuf};

const W: u32 = 960;
const H: u32 = 720;

pub fn build(art: &Path) {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("afterglow.png");
    let banner = art.join("afterglow.png");
    let menu = out.with_file_name("title-menu.png");
    let demo = out.with_file_name("demo-hud.png");
    let title = art.join("divergent.png");
    println!("cargo:rerun-if-changed={}", art.display());
    if !title.is_file() {
        std::fs::write(demo, []).unwrap();
        std::fs::write(menu, []).unwrap();
        std::fs::write(out, []).unwrap();
        return;
    }
    let (logo, lw, lh) = super::load_rgba(&title).expect("divergent.png");
    std::fs::write(demo, demo_hud(&logo, lw, lh)).unwrap();
    std::fs::write(menu, menu_plate(&logo, lw, lh)).unwrap();
    if !banner.is_file() {
        // Source-only builds without the private artwork skip this screen.
        std::fs::write(out, []).unwrap();
        return;
    }
    let (bg, bw, bh) = super::load_rgba(&banner).expect("afterglow.png");
    let (w, h) = (W as f32, H as f32);
    let art_h = h * 0.78;
    let scale = (w / bw as f32).max(art_h / bh as f32);
    let logo_scale = w * 0.69 / lw as f32;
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
            // Composite the transparent cell logo over the existing portrait.
            let u = (cx - w * 0.026) / logo_scale;
            let v = (cy - h * 0.65) / logo_scale;
            if (0.0..lw as f32).contains(&u) && (0.0..lh as f32).contains(&v) {
                let l = sample(&logo, lw, lh, u - 0.5, v - 0.5);
                for k in 0..3 {
                    c[k] += (l[k] - c[k]) * (l[3] / 255.0);
                }
            }
            out_px.extend(c[..3].iter().map(|n| n.round() as u8));
            out_px.push(255);
        }
    }
    std::fs::write(out, super::encode_png(&out_px, W, H)).unwrap();
}

/// Keep the logo in the upper two thirds of the 4:3 plate. The game adds
/// the prompt, copyright and menu options separately in the remaining space.
fn menu_plate(logo: &[u8], lw: u32, lh: u32) -> Vec<u8> {
    const WIDTH: u32 = 2400;
    const HEIGHT: u32 = 1800;
    let mut plate = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    for a in plate.iter_mut().skip(3).step_by(4) {
        *a = 255;
    }
    let scale = (2172.0 / lw as f32).min(1080.0 / lh as f32);
    let w = (lw as f32 * scale).round() as u32;
    let h = (lh as f32 * scale).round() as u32;
    let left = (WIDTH - w) / 2;
    let top = (1200 - h) / 2;
    for y in 0..h {
        for x in 0..w {
            let px = sample(logo, lw, lh, (x as f32 + 0.5) / scale - 0.5, (y as f32 + 0.5) / scale - 0.5);
            let i = (((top + y) * WIDTH + left + x) * 4) as usize;
            for k in 0..3 {
                plate[i + k] = (px[k] * px[3] / 255.0).round() as u8;
            }
        }
    }
    super::encode_png(&plate, WIDTH, HEIGHT)
}

/// _hudDrawDemoPanels uses two 128x63 rectangles 64 texels apart.
/// Put the logo on the first and leave the old subtractive pass transparent.
/// A thin dark edge keeps the lettering readable over lit backgrounds.
fn demo_hud(logo: &[u8], lw: u32, lh: u32) -> Vec<u8> {
    const SIZE: usize = 1024;
    let mut sheet = vec![0u8; SIZE * SIZE * 4];
    let scale = (SIZE as f32 / lw as f32).min(464.0 / lh as f32);
    let w = (lw as f32 * scale).round() as usize;
    let h = (lh as f32 * scale).round() as usize;
    let left = (SIZE - w) / 2;
    let top = (504 - h) / 2;
    for y in 0..h {
        for x in 0..w {
            let px = sample(logo, lw, lh, (x as f32 + 0.5) / scale - 0.5, (y as f32 + 0.5) / scale - 0.5);
            let i = ((top + y) * SIZE + left + x) * 4;
            sheet[i..i + 4].copy_from_slice(&px.map(|c| c.round() as u8));
        }
    }
    // The renderer uses a binary coverage threshold. Expand only the
    // outline, preserving the artwork's original colour inside it.
    let mut outlined = sheet.clone();
    for y in top..top + h {
        for x in 4..SIZE - 4 {
            let i = (y * SIZE + x) * 4;
            if sheet[i + 3] < 128 {
                continue;
            }
            for row in y - 4..=y + 4 {
                for col in x - 4..=x + 4 {
                    let j = (row * SIZE + col) * 4;
                    if sheet[j + 3] < 128 {
                        outlined[j..j + 4].copy_from_slice(&[4, 12, 10, 255]);
                    }
                }
            }
        }
    }
    super::encode_png(&outlined, SIZE as u32, SIZE as u32)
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
