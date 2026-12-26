//! Parasite Energy icons and the small level mark in the ability list.
//! itemMenuDrawItemIcon uses the same cells for the packed ability ID
//! and item attachments. Preserve modulation when the entry is dimmed.
use super::{DrawState, Hw, Shading, Vram};
use std::sync::OnceLock;

fn menu(st: &DrawState, sh: &Shading) -> bool {
    sh.textured
        && !st.tex_disable
        && !sh.gouraud
        && !sh.semi_transparent
        && (st.tex_x, st.tex_y, st.tex_depth, st.win_mask_x, st.win_mask_y) == (896, 256, 0, 0, 0)
        && sh.clut_y == 240
}

fn ability(st: &DrawState, sh: &Shading, size: (i32, i32)) -> bool {
    let Some((u, v, last_u, last_v)) = sh.uv_limits else { return false };
    menu(st, sh)
        && matches!(size, (14, 14) | (18, 18))
        && matches!(u, 177 | 193 | 209)
        && matches!(v, 129 | 145 | 161 | 177)
        && (last_u, last_v) == (u + 13, v + 13)
        && sh.clut_x == v - 65
}

fn level(st: &DrawState, sh: &Shading, rect: (i32, i32, i32, i32)) -> bool {
    rect == (168, 136, 8, 8) && menu(st, sh) && !sh.raw_texture && sh.clut_x == 32 && !st.rect_flip_x && !st.rect_flip_y
}

impl Hw {
    pub(super) fn energy_panel(
        &mut self,
        vram: &mut Vram,
        st: &DrawState,
        sh: &Shading,
        size: (i32, i32),
    ) -> Option<u32> {
        if !ability(st, sh, size) {
            return None;
        }
        self.energy_page(vram)
    }

    pub(super) fn energy_label(
        &mut self,
        vram: &mut Vram,
        st: &DrawState,
        sh: &Shading,
        rect: (i32, i32, i32, i32),
    ) -> Option<u32> {
        if !level(st, sh, rect) {
            return None;
        }
        self.energy_page(vram)
    }

    fn energy_page(&mut self, vram: &mut Vram) -> Option<u32> {
        if !crate::mods::enabled() {
            return None;
        }
        const KEY: (u64, u64) = (0x5045_454E_4552_4759, 0);
        let index = if let Some(i) = self.atlas.index(KEY) {
            i
        } else {
            static MISSING: OnceLock<()> = OnceLock::new();
            if MISSING.get().is_some() {
                return None;
            }
            let path = crate::paths::user_dir().join("ui").join("energy.png");
            let Some(pic) = crate::mods::read_png(&path, true).ok().filter(|p| (p.width, p.height) == (1792, 512))
            else {
                MISSING.get_or_init(|| eprintln!("[ui] unavailable energy.png, using default"));
                return None;
            };
            let i = self.atlas.add(KEY, &pic, 224, 64).or_else(|| {
                self.flush(vram);
                self.atlas.clear();
                self.atlas.add(KEY, &pic, 224, 64)
            })?;
            eprintln!("[ui] loaded energy.png {}x{}", pic.width, pic.height);
            i
        };
        // Artwork covers native U 0..224 and V 128..192 of page 0x1e.
        self.atlas.page([index, 0, 0, 0, 256 + 128, 0, 0, 0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn energy_cells_and_level() {
        let mut st = DrawState { tex_x: 896, tex_y: 256, ..Default::default() };
        let mut sh = Shading {
            textured: true,
            raw_texture: false,
            semi_transparent: false,
            gouraud: false,
            clut_x: 32,
            clut_y: 240,
            uv_limits: None,
        };
        assert!(level(&st, &sh, (168, 136, 8, 8)));
        assert!(!level(&st, &sh, (168, 135, 8, 8)));
        for row in 0..4 {
            let v = 129 + 16 * row;
            for u in [177, 193, 209] {
                sh.uv_limits = Some((u, v, u + 13, v + 13));
                sh.clut_x = 64 + 16 * row;
                for raw in [true, false] {
                    sh.raw_texture = raw;
                    assert!(ability(&st, &sh, (14, 14)));
                    assert!(ability(&st, &sh, (18, 18)));
                    assert!(!ability(&st, &sh, (16, 16)));
                }
                sh.clut_x += 16;
                assert!(!ability(&st, &sh, (14, 14)));
            }
        }
        sh.clut_x = 112;
        st.tex_depth = 1;
        assert!(!ability(&st, &sh, (14, 14)));
    }
}
