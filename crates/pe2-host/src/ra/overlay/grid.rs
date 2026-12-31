//! Full-card view using the HD menu typeface. Cache one texture and only
//! rasterize again when the selection changes.
use super::{Card, Gfx, Overlay, SCALE, paint};
use crate::save_grid::{self, Grid, Tile};
use ab_glyph::{Font, FontRef, ScaleFont};

pub(crate) struct Layer {
    panel: Overlay,
    last: Option<Grid>,
    mode: Option<usize>,
}

impl Layer {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self { panel: Overlay::new(device, format), last: None, mode: None }
    }
    pub(crate) fn sync(&mut self, gfx: &Gfx, sampler: &wgpu::Sampler) {
        let grid = save_grid::snapshot();
        let mode = save_grid::selected_mode();
        if grid == self.last && mode == self.mode {
            return;
        }
        self.last = grid;
        self.mode = mode;
        self.panel.visible = mode.map(render_mode).or_else(|| grid.map(|g| render(&g))).map(|card| {
            gfx.queue.write_buffer(&self.panel.fade, 0, &1f32.to_le_bytes());
            self.panel.upload(gfx, sampler, card)
        });
    }
    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, x: u32, y: u32, w: u32, h: u32) {
        let Some(v) = &self.panel.visible else { return };
        let (w, h) = (w as f32, h as f32);
        let scale = (w / 960.).min(h / 720.);
        pass.set_viewport(
            x as f32 + (w - scale * 960.) * 0.5,
            y as f32 + (h - scale * 720.) * 0.5,
            960. * scale,
            720. * scale,
            0.,
            1.,
        );
        pass.set_pipeline(&self.panel.pipeline);
        pass.set_bind_group(0, &v.bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

type Color = [u8; 3];
const TEXT: Color = [196, 196, 196];
const TITLE: Color = [183, 222, 217];
const ACTIVE: Color = [49, 207, 240];
const DIM: Color = [130, 144, 136];
const NAMES: [&str; 17] = [
    "",
    "Square",
    "Fire Escape",
    "MIST Parking",
    "Gas Station",
    "Trailer Coach",
    "Motel Lobby",
    "Refuge",
    "Sterilization Room",
    "Underground Parking",
    "Laboratory",
    "Incinerator Control Room",
    "Pod Deck",
    "Nursery",
    "Tent",
    "Opening",
    "Motel Room 6",
];

struct Canvas {
    card: Card,
    font: FontRef<'static>,
}
impl Canvas {
    fn fill(&mut self, x: u32, y: u32, w: u32, h: u32, c: Color) {
        let stride = self.card.width as usize * 4;
        let start = ((y * self.card.width + x) * SCALE * 4) as usize;
        let len = (w * SCALE * 4) as usize;
        let strip = [c[0], c[1], c[2], 255].repeat((w * SCALE) as usize);
        for row in self.card.pixels[start..].chunks_mut(stride).take((h * SCALE) as usize) {
            row[..len].copy_from_slice(&strip)
        }
    }

    // The beveled panels have dark top edges and a low resolution mottled fill.
    fn panel(&mut self, x: u32, y: u32, w: u32, h: u32, title: &str, tab: u32, active: bool) {
        self.fill(x, y, w, h, [4, 12, 20]);
        self.fill(x, y, w - 3, 3, [82, 92, 82]);
        self.fill(x, y, 3, h - 3, [77, 91, 79]);
        let stride = self.card.width as usize * 4;
        for j in 3..h - 3 {
            let shade = (j * 27 / h) as i32;
            let offset = (((y + j) * self.card.width + x + 3) * SCALE * 4) as usize;
            let after = &mut self.card.pixels[offset..];
            let (row, rest) = after.split_at_mut(stride);
            let len = ((w - 6) * 4 * SCALE) as usize;
            for (i, chunk) in row[..len].chunks_mut(3 * 4 * SCALE as usize).enumerate() {
                let seed = (i as u32 + 317 * (j / 3)).wrapping_mul(0x9e3779b9);
                let noise = ((seed ^ (seed >> 13)).wrapping_mul(0x85ebca6b) >> 28) as i32;
                let v = shade + noise / 2;
                let px = [(19 + v) as u8, (28 + v + noise / 2) as u8, (25 + v + noise / 3) as u8, 255];
                for p in chunk.chunks_exact_mut(4) {
                    p.copy_from_slice(&px)
                }
            }
            for k in 0..SCALE as usize - 1 {
                rest[k * stride..k * stride + len].copy_from_slice(&row[..len]);
            }
        }
        for j in 0..25 {
            self.fill(x, y + j, tab - j / 2, 1, [1, 14, 12]);
        }
        self.letters(title, x + 5, y + 21, 29., tab - 20, if active { ACTIVE } else { TITLE }, 1.34, false);
    }

    fn text(&mut self, s: &str, x: u32, y: u32, size: f32, max: u32, color: Color) {
        self.letters(s, x, y, size, max, color, 1., true);
    }

    fn letters(&mut self, s: &str, x: u32, y: u32, size: f32, max: u32, color: Color, stretch: f32, outline: bool) {
        use ab_glyph::{PxScale, point};
        let scale = SCALE as f32;
        let height = size * scale * 1.44;
        let f = self.font.as_scaled(height);
        let width: f32 = s.chars().map(|ch| f.h_advance(self.font.glyph_id(ch))).sum();
        let f = self.font.as_scaled(PxScale { x: height * stretch.min(max as f32 * scale / width.max(1.)), y: height });
        let mut left = x as f32 * scale;
        let baseline = y as f32 * scale;
        let stride = self.card.width as usize;
        let radius = (size * 0.052 * scale).round() as i32;
        let mut ink = Vec::new();
        for ch in s.chars() {
            let id = self.font.glyph_id(ch);
            if let Some(glyph) = self.font.outline_glyph(id.with_scale_and_position(f.scale(), point(left, baseline))) {
                let min = glyph.px_bounds().min;
                glyph.draw(|u, v, coverage| {
                    let (x, y) = (min.x as i32 + u as i32, min.y as i32 + v as i32);
                    if x >= radius
                        && y >= radius
                        && x + radius < self.card.width as i32
                        && y + radius < self.card.height as i32
                        && coverage > 0.
                    {
                        ink.push((y as usize * stride + x as usize, coverage));
                    }
                });
            }
            left += f.h_advance(id);
        }
        if outline {
            // A single joined black stroke underneath the entire word.
            for &(index, a) in &ink {
                if a < 0.4 {
                    continue;
                }
                for (dx, dy) in
                    [(-radius, 0), (radius, 0), (0, -radius), (0, radius), (-2, -2), (-2, 2), (2, -2), (2, 2)]
                {
                    let i = (index as i32 + dx + dy * stride as i32) as usize * 4;
                    self.card.pixels[i..i + 3].fill(0);
                }
            }
        }
        for (index, a) in ink {
            paint(&mut self.card.pixels[4 * index..4 * index + 4], color, a);
        }
    }
    fn cursor(&mut self, x: u32, y: u32) {
        for j in 0..24 {
            let w = 24 - (j as i32 - 12).unsigned_abs() * 2;
            let v = (116 + j * 5) as u8;
            if w != 0 {
                self.fill(x, y + j, w, 1, [v, v, v.saturating_add(10)])
            }
        }
    }
}

fn menu_canvas() -> Canvas {
    let (width, height) = (960 * SCALE, 720 * SCALE);
    Canvas {
        card: Card { width, height, pixels: vec![0; (width * height * 4) as usize], bubble: false },
        font: FontRef::try_from_slice(crate::mods::fontsheets::HIND).expect("embedded HD menu font"),
    }
}

fn render_mode(row: usize) -> Card {
    let mut c = menu_canvas();
    // Cover the title choices underneath, including the bottom Option row.
    c.fill(0, 0, 960, 720, [0, 0, 0]);
    let modes = [
        ("Normal", "Standard", "100", "30", "200", "Play with the original rules and starting supplies."),
        ("Replay", "Easy", "100", "30", "0", "Learn Parasite Energy abilities at a lower EXP cost."),
        ("Bounty", "Strong enemies", "100", "30", "0", "Hunt hidden GOLEM soldiers and aim for a high BP score."),
        ("Scavenger", "Scarce supplies", "100", "10", "0", "Shops have limited stock. Make every shot count."),
        ("Nightmare", "Very hard", "50", "30", "0", "Start with low health and face the strongest enemies."),
    ];
    let (_, difficulty, hp, mp, bp, help) = modes[row];
    c.panel(68, 138, 480, 340, "NEW GAME", 202, true);
    for (i, mode) in modes.iter().enumerate() {
        let y = 182 + i as u32 * 56;
        if i == row {
            c.fill(90, y, 437, 52, [34, 114, 1]);
            c.cursor(76, y + 14);
        }
        c.text(mode.0, 111, y + 40, 39., 393, TEXT);
    }
    c.panel(552, 138, 340, 340, "BASE STATS", 221, false);
    for (i, (name, value)) in [("HP", hp), ("MP", mp), ("EXP", "0"), ("BP", bp)].iter().enumerate() {
        let y = 221 + i as u32 * 55;
        c.text(name, 584, y, 35., 125, TEXT);
        c.text(value, 749, y, 35., 110, TEXT);
    }
    c.fill(580, 411, 282, 2, [76, 91, 79]);
    c.text(difficulty, 584, 454, 31., 275, TITLE);
    c.panel(68, 482, 824, 132, "INFO", 106, false);
    c.text(help, 94, 548, 31., 771, TEXT);
    c.text("Load a cleared save to carry over earned rewards.", 94, 590, 26., 771, TITLE);
    c.card
}

fn render(g: &Grid) -> Card {
    let mut c = menu_canvas();
    let used = g.tiles.iter().filter(|t| !matches!(t, Tile::Empty | Tile::New(_))).count();
    c.panel(36, 32, 888, 86, "MEMORY CARD", 255, false);
    c.text(if g.saving { "Save game data." } else { "Load game data." }, 54, 98, 46., 554, TEXT);
    c.letters(&format!("CARD 1    {used:02} / 15"), 656, 93, 29., 246, TEXT, 1.12, true);
    c.panel(36, 121, 888, 432, "SELECT", 135, true);
    for col in 1..3 {
        let x = 48 + col * 288;
        c.fill(x, 158, 2, 378, [15, 26, 23]);
        c.fill(x + 2, 158, 2, 378, [76, 91, 79]);
    }
    for row in 1..5 {
        let y = 151 + row * 78;
        c.fill(50, y, 860, 2, [14, 25, 21]);
        c.fill(50, y + 2, 860, 1, [74, 87, 80]);
    }
    for (i, &tile) in g.tiles.iter().enumerate() {
        let (x, y) = (48 + (i as u32 % 3) * 288, 151 + (i as u32 / 3) * 78);
        let focus = g.selected == Some(i);
        let live = matches!(tile, Tile::Save(..) | Tile::New(_));
        if focus {
            c.fill(x + 10, y + 6, 270, 68, [34, 114, 1]);
            c.cursor(x - 4, y + 29);
        }
        let label = if live { TEXT } else { DIM };
        c.letters(&format!("SLOT {:02}", i + 1), x + 25, y + 31, 24., 116, label, 1.13, true);
        let name = match tile {
            Tile::Other => "In use",
            Tile::Empty => "Empty",
            Tile::New(_) => "New Block",
            Tile::Damaged => "Corrupted data",
            Tile::Save(_, r) => {
                c.letters(
                    &format!("{}:{:02}", r.minutes / 60, r.minutes % 60),
                    x + 180,
                    y + 31,
                    26.,
                    91,
                    TEXT,
                    1.1,
                    true,
                );
                NAMES[r.point as usize]
            }
        };
        let ink = if tile == Tile::Damaged {
            [231, 141, 122]
        } else if focus {
            [231, 234, 222]
        } else {
            label
        };
        c.text(name, x + 25, y + 65, 31., 246, ink);
    }
    c.panel(36, 556, 888, 131, "DATA", 103, false);
    if let Some(i) = g.selected {
        if let Tile::Save(_, r) = g.tiles[i] {
            c.text(&format!("{} ({})", NAMES[r.point as usize], r.number), 54, 624, 41., 589, TEXT);
            let opening = r.point == 15;
            let mode = if opening {
                "--"
            } else if r.mode == 4 {
                "Replay"
            } else if r.mode == 0 && r.clears == 0 {
                "Normal"
            } else {
                ["Replay", "Bounty", "Scavenger", "Nightmare"].get(r.mode as usize).copied().unwrap_or("--")
            };
            c.text(mode, 693, 622, 34., 209, TEXT);
            let stat = |v: i32| if opening { "--".to_string() } else { v.to_string() };
            for (x, k, v) in [
                (55, "TIME", format!("{}:{:02}", r.minutes / 60, r.minutes % 60)),
                (282, "EXP", stat(r.exp)),
                (521, "BP", stat(r.bp)),
                (749, "CLEAR", r.clears.to_string()),
            ] {
                c.letters(k, x, 667, 24., 92, TEXT, 1.28, true);
                let dx = match k {
                    "CLEAR" => 105,
                    "BP" => 54,
                    "EXP" => 71,
                    _ => 85,
                };
                c.letters(&v, x + dx, 669, 30., if k == "CLEAR" { 50 } else { 138 }, TEXT, 1.1, false);
            }
        } else {
            c.text("New Block", 54, 624, 40., 600, TEXT);
            c.text("Save game data in this block.", 54, 667, 32., 825, TEXT);
        }
    } else {
        c.text("No usable saves on this card.", 54, 641, 39., 833, TEXT);
    }
    c.card
}
