//! Local release builds carry their cover art through first-run setup.
use eframe::egui::{self, Color32, Rect, pos2, vec2};

pub(super) struct Art {
    background: egui::TextureHandle,
}

impl Art {
    pub fn load(ctx: &egui::Context) -> Option<Self> {
        #[cfg(pe2_cover)]
        let image =
            crate::mods::decode_png(include_bytes!("../../../../local/launcher/shelter.png").as_slice(), false).ok()?;
        #[cfg(not(pe2_cover))]
        let image = {
            let mut dir = crate::paths::user_dir().join("launcher");
            if !dir.is_dir() {
                dir = std::env::current_exe().ok()?.parent()?.join("launcher");
            }
            crate::mods::read_png(&dir.join("shelter.png"), false).ok()?
        };
        let size = [image.width as usize, image.height as usize];
        let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba);
        let options =
            egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
        Some(Self { background: ctx.load_texture("Shelter", pixels, options) })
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

pub(super) fn backdrop(ui: &egui::Ui, art: Option<&Art>, wide_panel: bool) {
    let full = ui.max_rect();
    let p = ui.painter();
    let base = Color32::from_rgb(4, 10, 16);
    p.rect_filled(full, 0.0, base);
    if let Some(art) = art {
        // The title is part of the Shelter artwork. Frame the tank instead of
        // putting half a title behind wide panels.
        let size = art.background.size_vec2();
        let width = if wide_panel { size.x * 0.57 } else { size.x };
        let scale = (full.width() / width).max(full.height() / size.y);
        let left = if wide_panel { full.right() - size.x * scale } else { full.left() };
        let top = full.top() - (scale * size.y - full.height()) * if wide_panel { 0.5 } else { 0.15 };
        p.image(
            art.background.id(),
            Rect::from_min_size(pos2(left, top), size * scale),
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::WHITE,
        );
    }
    if !wide_panel && art.is_some() {
        // Shade the microscope behind the menu, fading out before the door.
        let mut mesh = egui::Mesh::default();
        for (row, (y, alpha)) in [(0.41, 0), (0.465, 192), (1.0, 192)].into_iter().enumerate() {
            for (col, x) in [0., 0.21, 0.47].into_iter().enumerate() {
                let at = full.min + vec2(full.width() * x, full.height() * y);
                mesh.colored_vertex(at, Color32::from_black_alpha(if col == 2 { 0 } else { alpha }));
                if row > 0 && col > 0 {
                    let k = (row * 3 + col) as u32;
                    mesh.add_triangle(k - 4, k - 3, k);
                    mesh.add_triangle(k - 4, k, k - 1);
                }
            }
        }
        p.add(egui::Shape::mesh(mesh));
    }
    let fade = Rect::from_min_size(
        full.left_bottom() - vec2(0., full.height() * 0.15),
        vec2(full.width(), full.height() * 0.15),
    );
    gradient(p, fade, Color32::TRANSPARENT, base, true);
}

#[cfg(all(test, pe2_cover))]
#[test]
fn embedded_shelter_is_widescreen() {
    let art = Art::load(&egui::Context::default()).expect("embedded Shelter artwork");
    let [w, h] = art.background.size();
    assert!(w > h && h > 0);
}
