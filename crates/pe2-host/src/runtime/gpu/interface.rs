//! Artwork for the status menu. Match the console's own sprites and quads
//! rather than screen positions, so sliding panels and item selection work.
use super::{DrawState, Hw, Shading, Vram};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Art {
    Portrait,
    Icons(u32),
    Labels,
}

fn menu(st: &DrawState, sh: &Shading) -> bool {
    sh.textured
        && !sh.gouraud
        && !sh.semi_transparent
        && !st.tex_disable
        && (st.tex_x, st.tex_y, st.win_mask_x, st.win_mask_y) == (896, 256, 0, 0)
}

pub(super) fn panel(st: &DrawState, sh: &Shading, size: (i32, i32)) -> Option<Art> {
    if !menu(st, sh) {
        return None;
    }
    match (st.tex_depth, sh.clut_x, sh.clut_y, sh.uv_limits?, size) {
        (1, 0, 241, (0, 128, 48, 189), (49, 62)) if sh.raw_texture => Some(Art::Portrait),
        (0, x @ (0 | 48 | 144 | 160 | 176 | 192 | 208 | 224 | 240), 242, (u, 240, r, 253), (14, 14) | (18, 18))
            if r == u + 13 && matches!(u, 112 | 128 | 144 | 176 | 192 | 208 | 224 | 240) =>
        {
            Some(Art::Icons(x as u32))
        }
        _ => None,
    }
}

pub(super) fn label(st: &DrawState, sh: &Shading, rect: (i32, i32, i32, i32)) -> bool {
    menu(st, sh)
        && st.tex_depth == 0
        && !st.rect_flip_x
        && !st.rect_flip_y
        && !sh.raw_texture
        && matches!(
            (sh.clut_x, sh.clut_y, rect),
            (32, 240, (56, 96, 64, 8))
                | (80, 242, (16, 88, 24, 8) | (120, 80, 32, 8))
                | (96, 242, (40 | 72, 88, 32, 8))
        )
}

impl Hw {
    pub(super) fn interface_page(&mut self, vram: &mut Vram, art: Art) -> Option<u32> {
        if !crate::mods::enabled() {
            return None;
        }
        if art == Art::Labels {
            static ORIGINAL_NAMES: OnceLock<bool> = OnceLock::new();
            if !*ORIGINAL_NAMES.get_or_init(|| {
                crate::mods::fontsheets::ELEMENTS
                    .iter()
                    .all(|(_, word)| crate::mods::strings::translated(word) == *word)
            }) {
                return None;
            }
        }
        // The normal page lookup subtracts 'top' from the absolute VRAM Y.
        // Icons in the same slot change with the CLUT. Each of our rows
        // contains a distinct palette variant, preserving the original UVs.
        let (id, file, w, h, top) = match art {
            Art::Portrait => (0, "portrait.png", 49, 62, 256 + 128),
            Art::Icons(row) => (1, "inventory.png", 256, 256, 256 + 240 - row),
            Art::Labels => (2, "captions.png", 256, 32, 256 + 80),
        };
        let key = (0x5549_3134_0000_0000 | id as u64, 0);
        let index = if let Some(i) = self.atlas.index(key) {
            i
        } else {
            static MISSING: [OnceLock<()>; 3] = [const { OnceLock::new() }; 3];
            let failed = &MISSING[id];
            if failed.get().is_some() {
                return None;
            }
            let path = crate::paths::user_dir().join("ui").join(file);
            let Some(pic) = crate::mods::read_png(&path, true).ok().filter(|p| {
                if art == Art::Portrait {
                    p.width >= 49 && p.height >= 62 && p.width <= 2048 && p.height <= 2048
                } else {
                    (p.width, p.height) == (w as u32 * 8, h as u32 * 8)
                }
            }) else {
                failed.get_or_init(|| eprintln!("[ui] unavailable {file}, using default"));
                return None;
            };
            // Average down to the exact rendered footprint once on upload.
            // Nearest sampling the fine strands directly causes speckling.
            let pic = if art == Art::Portrait {
                let width = (w * self.scale) as u32;
                let height = (h * self.scale) as u32;
                crate::mods::Picture { width, height, rgba: crate::mods::resize(&pic, width, height) }
            } else {
                pic
            };
            let i = self.atlas.add(key, &pic, w, h).or_else(|| {
                self.flush(vram);
                self.atlas.clear();
                self.atlas.add(key, &pic, w, h)
            })?;
            eprintln!("[ui] loaded {file} {}x{}", pic.width, pic.height);
            i
        };
        self.atlas.page([index, 0, 0, 0, top, 0, 0, 0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_bindings() {
        let mut st = DrawState { tex_x: 896, tex_y: 256, tex_depth: 1, ..Default::default() };
        let mut sh = Shading {
            textured: true,
            raw_texture: true,
            gouraud: false,
            semi_transparent: false,
            clut_x: 0,
            clut_y: 241,
            uv_limits: Some((0, 128, 48, 189)),
        };
        assert_eq!(panel(&st, &sh, (49, 62)), Some(Art::Portrait));
        st.tex_depth = 0;
        assert_eq!(panel(&st, &sh, (49, 62)), None);
        sh.clut_y = 242;
        sh.clut_x = 208;
        sh.uv_limits = Some((240, 240, 253, 253));
        assert_eq!(panel(&st, &sh, (14, 14)), Some(Art::Icons(208)));
        assert_eq!(panel(&st, &sh, (18, 18)), Some(Art::Icons(208)));
        sh.uv_limits = Some((160, 240, 173, 253));
        assert_eq!(panel(&st, &sh, (14, 14)), None);
        sh.raw_texture = false;
        sh.clut_x = 80;
        assert!(label(&st, &sh, (16, 88, 24, 8)));
        assert!(!label(&st, &sh, (16, 88, 32, 8)));
        st.tex_x = 960;
        assert!(!label(&st, &sh, (16, 88, 24, 8)));
    }
}
