//! The three shared battle sheets are also used as scratch VRAM. Match only the
//! strips sampled by this polygon and its exact live palette. No GPU readback.
use super::{DrawState, PIECE_ROWS, PIECES, Shading, Tracker, Vram, rows};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

type Signatures = [u64; 3 * 8 + 5 * 20];

fn signatures() -> Option<&'static Signatures> {
    static IDS: OnceLock<Option<Signatures>> = OnceLock::new();
    IDS.get_or_init(|| {
        let path = crate::paths::user_dir().join("effects/field.bin");
        if crate::pack_store::open(&path).ok()?.len() != 992 {
            return None;
        }
        let bytes = crate::pack_store::read(path).ok()?;
        if format!("{:x}", Sha256::digest(&bytes)) != "1324ac355416a6ca1dcdb06159d77ced4c80d00901a8cb00c885e3a9ab609816"
        {
            return None;
        }
        Some(std::array::from_fn(|i| u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap())))
    })
    .as_ref()
}

impl Tracker {
    pub(crate) fn battle_effect(&mut self, vram: &Vram, st: &DrawState, sh: &Shading) -> bool {
        if !sh.textured || !sh.semi_transparent || st.tex_disable || st.tex_depth != 0
            || st.tex_y != 0 || !matches!(st.tex_x, 512 | 576 | 640)
            || !matches!(st.semi_mode, 1..=3) || st.win_mask_x != 0 || st.win_mask_y != 0
            || !(265..=269).contains(&sh.clut_y) || !(0..320).contains(&sh.clut_x) || sh.clut_x % 16 != 0
            // Ground shadows and sparks with a mix of opaque and translucent pixels.
            || matches!((sh.clut_x,sh.clut_y), (48 | 160, 266))
        {
            return false;
        }
        let Some((x, y, x1, y1)) = sh.uv_limits else { return false };
        if x < 0 || y < 0 || x1 > 255 || y1 > 255 || x1 < x || y1 < y {
            return false;
        }
        let Some(ids) = signatures() else { return false };
        let c = st.tex_x / 64;
        let height = PIECE_ROWS as i32;
        for p in y / height..=y1 / height {
            let Some(piece) = self.pieces[(c * PIECES + p) as usize] else { return false };
            if piece.hash != ids[((c - 8) * 8 + p) as usize] {
                return false;
            }
        }
        let palette = 24 + (sh.clut_y - 265) * 20 + sh.clut_x / 16;
        rows(y, y1 - y + 1).all(|r| self.loaded[r] & (1 << c) != 0)
            && self.palette(vram, sh.clut_x, sh.clut_y, 16) == ids[palette as usize]
    }
}
