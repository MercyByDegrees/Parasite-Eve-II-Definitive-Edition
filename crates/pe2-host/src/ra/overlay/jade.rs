//! The unlock panel uses the game's caption font, two raster pixels per
//! 1080p unit and a fixed badge size. Only the text area grows with wrapping.
use super::{Card, SCALE, fit_line, paint};
use crate::mods::Picture;
use ab_glyph::{Font, FontRef, ScaleFont, point};

const W: u32 = 480;
const X: u32 = 119;
const COPY: u32 = W - X - 20;
const S: f32 = SCALE as f32;
const TITLE: [u8; 3] = [255, 254, 243];
const GOLD: [u8; 3] = [255, 233, 167];
const MINT: [u8; 3] = [194, 245, 207];
const DETAIL: [u8; 3] = [229, 244, 235];

fn grain(x: u32, y: u32) -> f32 {
    let mut n = x.wrapping_mul(0x9e3779b9) ^ y.wrapping_mul(0x85ebca6b);
    n = (n ^ (n >> 16)).wrapping_mul(0x7feb352d);
    ((n ^ (n >> 15)) & 255) as f32 / 255.0 - 0.5
}

fn surface(card: &mut Card) {
    let h = card.height as f32 / S;
    for (i, px) in card.pixels.chunks_exact_mut(4).enumerate() {
        let x = (i as u32 % card.width) as f32 / S;
        let y = (i as u32 / card.width) as f32 / S;
        let dx = x.min(W as f32 - 0.5 - x);
        let dy = y.min(h - 0.5 - y);
        let edge = dx.min(dy).min((dx + dy - 7.0) * 0.7071);
        if edge < 0.0 {
            continue;
        }
        let u = x / W as f32;
        let v = y / h;
        let rgba = if edge < 2.5 {
            [1, 8, 7, 255]
        } else if edge < 5.0 {
            let l = (1.0 - u * 0.61 - v * 0.66).clamp(0.0, 1.0);
            [(27.0 + 181.0 * l) as u8, (54.0 + 169.0 * l) as u8, (46.0 + 145.0 * l) as u8, 255]
        } else if edge < 6.5 {
            [3, 21, 16, 255]
        } else if (X as f32..W as f32 - 20.0).contains(&x) && (39.0..41.5).contains(&y) {
            if y < 40.5 { [107, 158, 125, 255] } else { [0, 30, 19, 255] }
        } else {
            let a = x as u32;
            let b = y as u32;
            let glow = (1.0 - 2.55 * (u - 0.54).powi(2) - 1.08 * (v - 1.06).powi(2)).max(0.0);
            let texture = grain(a, b) * 8.0 + grain(a / 4, b / 4) * 9.0 + grain(a / 10, b / 10) * 6.0;
            let lines = if b % 3 == 0 { -4.0 } else { 0.0 };
            let g = (53.0 - 26.0 * u + 68.0 * glow + texture + lines) * ((edge - 2.0) / 13.0).clamp(0.38, 1.0);
            [(g * 0.052) as u8, g as u8, (8.0 + g * 0.56) as u8, 249]
        };
        px.copy_from_slice(&rgba);
    }
}

fn inset(card: &mut Card, badge: Option<&Picture>) {
    const SIZE: u32 = 90 * SCALE;
    const PAD: u32 = 6 * SCALE;
    let side = SIZE - 2 * PAD;
    let rgba = badge.map(|pic| {
        let mut pic = Picture { width: pic.width, height: pic.height, rgba: pic.rgba.clone() };
        for p in pic.rgba.chunks_exact_mut(4) {
            let alpha = p[3] as u16;
            for c in &mut p[..3] {
                *c = (*c as u16 * alpha / 255) as u8;
            }
        }
        crate::mods::resize(&pic, side, side)
    });
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x.min(SIZE - 1 - x);
            let dy = y.min(SIZE - 1 - y);
            if dx + dy < 3 * SCALE {
                continue;
            }
            let off = (((card.height - SIZE) / 2 + y) * card.width + 15 * SCALE + x) as usize * 4;
            let px = &mut card.pixels[off..off + 4];
            let edge = dx.min(dy);
            if edge < 3 * SCALE {
                let c = ((x + y) as f32 / SIZE as f32 - 1.05).abs();
                px.copy_from_slice(&[
                    (29.0 + 104.0 * c) as u8,
                    (48.0 + 116.0 * c) as u8,
                    (37.0 + 107.0 * c) as u8,
                    255,
                ]);
            } else if edge < PAD {
                px.copy_from_slice(&[3, 14, 9, 255]);
            } else if let Some(src) = &rgba {
                let i = ((y - PAD) * side + x - PAD) as usize * 4;
                px.copy_from_slice(&src[i..i + 4]);
            }
        }
    }
}

// ab_glyph takes the font's total scaled height. Match the em size of the
// approved preview in the same bundled DejaVu Sans Bold face.
fn scale(size: f32) -> f32 {
    size * S * 1.164
}

fn lettering(
    card: &mut Card,
    font: &FontRef<'_>,
    text: &str,
    position: (f32, f32),
    size: f32,
    color: [u8; 3],
    italic: bool,
) {
    let size = scale(size);
    let scaled = font.as_scaled(size);
    let baseline = position.1 * S;
    let spacing = if italic { 0.78 * S } else { -0.015 * size };
    for shadow in [true, false] {
        let mut x = position.0 * S;
        for ch in text.chars() {
            let id = font.glyph_id(ch);
            if let Some(glyph) = font.outline_glyph(id.with_scale_and_position(size, point(x, baseline))) {
                let min = glyph.px_bounds().min;
                glyph.draw(|u, v, coverage| {
                    let skew = if italic { (baseline - min.y - v as f32) * 0.18 } else { 0.0 };
                    let shift = if shadow { SCALE as i32 } else { 0 };
                    let left = min.x as i32 + u as i32 + skew.round() as i32 + shift;
                    let top = min.y as i32 + v as i32 + shift;
                    if (0..card.width as i32).contains(&left) && (0..card.height as i32).contains(&top) {
                        let offset = (top as usize * card.width as usize + left as usize) * 4;
                        paint(&mut card.pixels[offset..offset + 4], if shadow { [0, 12, 6] } else { color }, coverage);
                    }
                });
            }
            x += scaled.h_advance(id) + spacing;
        }
    }
}

fn wrap<'a>(font: &FontRef<'_>, text: &'a str, size: f32, limit: usize) -> Vec<String> {
    let mut text = text.trim();
    let mut rows = Vec::new();
    while !text.is_empty() && rows.len() < limit {
        let last = rows.len() + 1 == limit;
        let (row, rest, _) = fit_line(font, text, scale(size), COPY);
        if last && !rest.is_empty() {
            let (short, _, _) = fit_line(font, row, scale(size), COPY - size.ceil() as u32 - 1);
            rows.push(format!("{}…", short.trim_end()));
        } else {
            rows.push(row.to_owned());
        }
        text = rest;
    }
    rows
}

pub(super) fn render(title: &str, detail: &str, points: u32, badge: Option<&Picture>) -> Option<Card> {
    render_card(title, detail, Plate::Award { points, badge })
}

pub(super) fn status(title: &str, detail: &str, connected: bool) -> Option<Card> {
    render_card(title, detail, Plate::Status { connected })
}

enum Plate<'a> {
    Award { points: u32, badge: Option<&'a Picture> },
    Status { connected: bool },
}

fn seal(card: &mut Card, font: &FontRef<'_>, connected: bool) {
    let mid = card.height as f32 / (2.0 * S);
    let accent = if connected { MINT } else { GOLD };
    for y in 0..78 * SCALE {
        for x in 0..78 * SCALE {
            let (dx, dy) = ((x as f32 + 0.5) / S - 39., (y as f32 + 0.5) / S - 39.);
            let radius = dx.hypot(dy);
            let glow = (1.0 - radius / 50.).max(0.);
            let i = (((card.height - 78 * SCALE) / 2 + y) * card.width + 21 * SCALE + x) as usize * 4;
            let px = &mut card.pixels[i..i + 4];
            let v = (25.0 + 80.0 * glow + 7.0 * grain(x / SCALE, y / SCALE)).max(0.) as u8;
            px.copy_from_slice(&[v / 10, v, v * 2 / 3, 255]);
            let ring = ((1.7 - (radius - 28.0).abs()) * S + 0.5).clamp(0., 1.);
            paint(px, accent, ring);
        }
    }
    let symbol = if connected { "✓" } else { "!" };
    let width = font.as_scaled(scale(38.)).h_advance(font.glyph_id(symbol.chars().next().unwrap())) / S;
    lettering(card, font, symbol, (60. - width / 2., mid + 13.0), 38., accent, false);
}

fn render_card(title: &str, detail: &str, plate: Plate<'_>) -> Option<Card> {
    let font = FontRef::try_from_slice(crate::mods::capfont::BUILT_IN).ok()?;
    let name = wrap(&font, title, 25.0, 2);
    let desc = wrap(&font, detail, 15.5, 4);
    let extra = name.len().saturating_sub(1) as u32 * 28 + desc.len().saturating_sub(1) as u32 * 20;
    let (width, height) = (W * SCALE, (120 + extra) * SCALE);
    let mut card = Card {
        bubble: matches!(plate, Plate::Award { .. }),
        width,
        height,
        pixels: vec![0; (width * height * 4) as usize],
    };
    surface(&mut card);
    let (heading, value) = match plate {
        Plate::Award { points, badge } => {
            inset(&mut card, badge);
            if badge.is_none() {
                seal(&mut card, &font, true);
            }
            ("ACHIEVEMENT UNLOCKED", format!("{} {}", points, if points == 1 { "PT" } else { "PTS" }))
        }
        Plate::Status { connected } => {
            inset(&mut card, None);
            seal(&mut card, &font, connected);
            ("RETROACHIEVEMENTS", if connected { "CONNECTED" } else { "NOTICE" }.to_owned())
        }
    };
    let left = X as f32;
    lettering(&mut card, &font, heading, (left, 32.0), 13.3, MINT, true);
    let scaled = font.as_scaled(scale(15.0));
    let len: f32 = value.chars().map(|c| scaled.h_advance(font.glyph_id(c))).sum();
    lettering(&mut card, &font, &value, ((W - 19) as f32 - len / S, 32.0), 15.0, GOLD, false);
    let mut y = 69.0;
    for row in name {
        lettering(&mut card, &font, &row, (left, y), 25.0, TITLE, false);
        y += 28.0;
    }
    for row in desc {
        lettering(&mut card, &font, &row, (left, y - 3.0), 15.5, DETAIL, false);
        y += 20.0;
    }
    Some(card)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jade_frame_grows_for_long_copy_without_cutting_into_badge() {
        let art = Picture { width: 2, height: 2, rgba: [185, 33, 129, 255].repeat(4) };
        let short = render("Man’s Best Friend", "Meet Flint for the first time.", 5, Some(&art)).unwrap();
        assert!(short.bubble);
        let long = render(
            "My Name Is Madigan. Kyle Madigan.",
            &"Long description of an achievement. ".repeat(12),
            25,
            Some(&art),
        )
        .unwrap();
        assert_eq!((short.width, short.height), (960, 240));
        assert!(long.height > short.height && long.height <= 416);
        for card in [&short, &long] {
            assert_eq!(card.pixels[3], 0);
            let i = 4 * (card.width * card.height / 2 + 60 * SCALE) as usize;
            assert_eq!(&card.pixels[i..i + 4], &[185, 33, 129, 255]);
            assert!(card.pixels.chunks_exact(4).any(|px| px[..3] == GOLD));
        }
        let fallback = render("Progress", "Badge unavailable", 1, None).unwrap();
        assert!(fallback.bubble);
        assert!(fallback.pixels.chunks_exact(4).any(|px| px[..3] == MINT));
    }

    #[test]
    #[ignore = "offline artwork proof, no RA login or game session"]
    fn export_jade_samples() {
        let root = std::path::PathBuf::from(std::env::var_os("PE2_JADE_PROOF").unwrap());
        for (id, title, detail) in [
            ("108349", "Man’s Best Friend", "Meet Flint for the first time."),
            ("108344", "Welcome to Dryfield!", "Encounter your first Chaser in Dryfield"),
            ("108343", "Desert Hospitality", "Meet Douglas and receive the Motel Key No. 6."),
            ("offline", "Man’s Best Friend", "Meet Flint for the first time."),
            ("connected", "Parasite Eve II", "Casual  •  Disc 1  •  58 / 77 earned"),
            ("notice", "Tracking unavailable", "Sign in under Settings → General to enable tracking."),
        ] {
            let badge = if matches!(id, "offline" | "connected" | "notice") {
                None
            } else {
                let data = std::fs::read(root.join(format!("{id}.png"))).unwrap();
                Some(crate::mods::decode_png(&data[..], true).unwrap())
            };
            let card = match id {
                "connected" | "notice" => status(title, detail, id == "connected").unwrap(),
                _ => render(title, detail, 5, badge.as_ref()).unwrap(),
            };
            let f = std::fs::File::create(root.join(format!("{id}-native.png"))).unwrap();
            let mut enc = png::Encoder::new(f, card.width, card.height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&card.pixels).unwrap();
        }
    }
}
