//! Local release builds carry their cover art through first-run setup.
use eframe::egui::{self, Color32, Rect, pos2, vec2};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Theme {
    #[default]
    Nocturne,
    Afterimage,
}

impl Theme {
    pub fn name(self) -> &'static str {
        match self {
            Self::Nocturne => "Nocturne",
            Self::Afterimage => "Afterimage",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Nocturne => Self::Afterimage,
            Self::Afterimage => Self::Nocturne,
        }
    }

    pub fn light(self) -> bool {
        self == Self::Afterimage
    }

    fn preference() -> PathBuf {
        crate::paths::user_dir().join("launcher-theme.txt")
    }

    fn read(path: &Path) -> Self {
        let value = std::fs::read_to_string(path).unwrap_or_default();
        if value.trim().eq_ignore_ascii_case(Self::Afterimage.name()) { Self::Afterimage } else { Self::default() }
    }

    pub fn load() -> Self {
        Self::read(&Self::preference())
    }

    pub fn save(self) -> std::io::Result<()> {
        std::fs::create_dir_all(crate::paths::user_dir())?;
        std::fs::write(Self::preference(), self.name())
    }
}

pub(super) struct Art {
    pub background: egui::TextureHandle,
    pub logo: egui::TextureHandle,
}

impl Art {
    pub fn load(ctx: &egui::Context, theme: Theme) -> Option<Self> {
        let file = if theme.light() { "afterimage.png" } else { "nocturne.png" };
        #[cfg(pe2_cover)]
        let read = |name: &str| {
            let bytes: &[u8] = match name {
                "afterimage.png" => include_bytes!("../../../../local/launcher/afterimage.png"),
                "nocturne.png" => include_bytes!("../../../../local/launcher/nocturne.png"),
                _ => include_bytes!("../../../../local/launcher/edition.png"),
            };
            crate::mods::decode_png(bytes, false).ok()
        };
        #[cfg(not(pe2_cover))]
        let read = |name: &str| {
            let mut dir = crate::paths::user_dir().join("launcher");
            if !dir.is_dir() {
                dir = std::env::current_exe().ok()?.parent()?.join("launcher");
            }
            crate::mods::read_png(&dir.join(name), false).ok()
        };
        let bg = read(file)?;
        let mut logo = read("edition.png")?;
        // Only the title portion of the game's own title sheet. Exclude the game menu.
        logo.height = logo.height * 7 / 10;
        if logo.height == 0 {
            return None;
        }
        logo.rgba.truncate(logo.width as usize * logo.height as usize * 4);
        for p in logo.rgba.chunks_exact_mut(4) {
            // Remove the black matte while preserving the soft edges of the teal glow.
            let a = p[0].max(p[1]).max(p[2]);
            if a > 0 {
                let low = p[0].min(p[1]).min(p[2]);
                for c in &mut p[..3] {
                    let level = if theme.light() { *c - low } else { *c };
                    *c = (level as u16 * 255 / a as u16) as u8;
                }
            }
            p[3] = a;
        }
        let upload = |name: &str, image: crate::mods::Picture| {
            let size = [image.width as usize, image.height as usize];
            let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba);
            let options = egui::TextureOptions {
                mipmap_mode: Some(egui::TextureFilter::Linear),
                ..egui::TextureOptions::LINEAR
            };
            ctx.load_texture(name, pixels, options)
        };
        Some(Self { background: upload(file, bg), logo: upload("Definitive Edition", logo) })
    }
}

pub(super) fn gradient(painter: &egui::Painter, rect: Rect, from: Color32, to: Color32, vertical: bool) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), from);
    mesh.colored_vertex(rect.right_top(), if vertical { from } else { to });
    mesh.colored_vertex(rect.left_bottom(), if vertical { to } else { from });
    mesh.colored_vertex(rect.right_bottom(), to);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

pub(super) fn backdrop(ui: &egui::Ui, art: Option<&Art>, theme: Theme) {
    let full = ui.max_rect();
    let p = ui.painter();
    let base = if theme.light() { Color32::from_rgb(249, 249, 246) } else { Color32::from_rgb(4, 10, 16) };
    p.rect_filled(full, 0.0, base);
    if let Some(art) = art {
        // Fill wide displays without stretching Aya. Keep the face in frame.
        let size = art.background.size_vec2();
        let scale = (full.width() / size.x).max(full.height() / size.y);
        let top = full.top() - (scale * size.y - full.height()) * 0.15;
        p.image(
            art.background.id(),
            Rect::from_min_size(pos2(full.left(), top), size * scale),
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::WHITE,
        );
    }
    let fade = Rect::from_min_size(
        full.left_bottom() - vec2(0., full.height() * 0.15),
        vec2(full.width(), full.height() * 0.15),
    );
    gradient(p, fade, Color32::TRANSPARENT, base, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn theme_preference() {
        let path = std::env::temp_dir().join(format!("pe2-theme-test-{}.txt", std::process::id()));
        assert_eq!(Theme::default(), Theme::Nocturne);
        for (text, expected) in
            [("unknown", Theme::Nocturne), ("afterimage\r\n", Theme::Afterimage), ("Nocturne", Theme::Nocturne)]
        {
            std::fs::write(&path, text).unwrap();
            assert_eq!(Theme::read(&path), expected);
            assert_eq!(expected.next().next(), expected);
        }
        std::fs::remove_file(&path).unwrap();
        assert_eq!(Theme::read(&path), Theme::Nocturne);
    }
}
