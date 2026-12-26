//! Key-item list and pickup previews. All selected items share one upload
//! address. Identify the displayed artwork, not a menu index or a filename.
//! Failed or unfinished uploads stay on the ordinary texture path.
use super::{DrawState, Hw, Shading, Vram};
use std::sync::OnceLock;

// Distinct pictures in US stage0/file20201..20245. Includes unused 12a/12b.
// 10d/10e share 10f; 126, 12c and 12d share 115, 120 and 102 respectively.
const ITEMS: &[(u64, u16)] = &[
    (0x3a2048e407332905, 0x101), // parthenon_key
    (0xd1a0086d3d234b70, 0x102), // micro_device
    (0x6bea2d5e869f2c7d, 0x103), // red_key
    (0x4d833bd915c40165, 0x104), // blue_key
    (0x1b5ea821f4cbe490, 0x105), // armory_cardkey
    (0xf515486c04cfbc7d, 0x106), // mist_badge
    (0x340307682aebccef, 0x107), // mendel_sept_issue
    (0x21e5a885b95ec7d4, 0x108), // clipboard
    (0x771335c8c4663ccc, 0x109), // mist_search_warrant
    (0xa6004686f9824f57, 0x10a), // nmc_photo
    (0x910fa91a99628cf5, 0x10b), // manual
    (0xe0477d73041d4448, 0x10c), // dryfield_map
    (0xf1d4a7cbdc264ec4, 0x10f), // motel_key_no6
    (0x58c7663f566e55cf, 0x110), // saloon_key
    (0xf0f6aadf6d405741, 0x111), // monkey_wrench
    (0x70131cef2786ad2d, 0x112), // lobby_key
    (0x8a20e72337b301f5, 0x113), // bronco_masterkey
    (0x95d5f4724f42d215, 0x114), // wire_rope
    (0x6e9189478a8bda11, 0x115), // factory_key
    (0xe1c43505308b5bac, 0x116), // truck_key
    (0x2faf8fe662f460ee, 0x117), // jerry_can
    (0xb96ad5b59143cf4e, 0x118), // gasoline
    (0xeaf23c105a144e17, 0x119), // ice_bag
    (0x4406b59c1d7bbe3c, 0x11a), // bag_of_water
    (0xf4e14de7e973844c, 0x11b), // bottlecap_magnet
    (0x462b6bfac57e94a9, 0x11e), // suv_key
    (0xd8553a7b23314cc4, 0x11f), // oak_board
    (0x9a8259c8d1e7911a, 0x120), // jumper_plug
    (0xebf671a18e2ebc5e, 0x121), // bowmans_card
    (0x4eff3d12cc9c2303, 0x122), // yoshidas_card
    (0x5d2e1a9fadf6ba77, 0x123), // electric_car_key
    (0x604ef47f70df7bcd, 0x124), // teddy_bear
    (0x0d463efd58d6e3cf, 0x125), // pierces_memo
    (0x58e31445eb9494f0, 0x127), // aeris_sept_issue
    (0xb496c5e5a6c4848b, 0x128), // mr_douglas_letter
    (0x99ddee8629c6cc22, 0x129), // unused_129
    (0x8796e516cf4c6a1d, 0x12a), // gps
    (0x54afc24a2c44fe61, 0x12b), // unused_12b
];

// itemMenuDrawPreview uses three relocation profiles. UV maxima are exclusive
// in the packet, but Shading records the final included texel.
fn identify(vram: &Vram, st: &DrawState, sh: &Shading) -> Option<(usize, u32)> {
    if !sh.textured
        || !sh.raw_texture
        || sh.gouraud
        || sh.semi_transparent
        || st.tex_disable
        || (st.tex_depth, st.tex_y, st.win_mask_x, st.win_mask_y, sh.clut_x) != (1, 0, 0, 0, 0)
    {
        return None;
    }
    let top = match (st.tex_x, sh.clut_y, sh.uv_limits?) {
        (448, 253, (0, 128, 127, 223)) | (960, 254, (0, 128, 127, 223)) => 128,
        (960, 253, (0, 0, 127, 95)) => 0,
        _ => return None,
    };
    // 128 x 96 indexed pixels followed by the live 256-colour palette.
    // The unused 32 rows can contain unrelated menu resources.
    let base = top as usize * 1024 + st.tex_x as usize;
    let palette = sh.clut_y as usize * 1024;
    let words = (0..96)
        .flat_map(|y| {
            let start = base + y * 1024;
            &vram.pixels[start..start + 64]
        })
        .chain(&vram.pixels[palette..palette + 256]);
    let hash = words.fold(0xcbf29ce484222325u64, |hash, &word| (hash ^ u64::from(word)).wrapping_mul(0x100000001b3));
    ITEMS.iter().position(|&(id, _)| id == hash).map(|slot| (slot, top))
}

impl Hw {
    pub(super) fn keyitem_page(&mut self, vram: &mut Vram, st: &DrawState, sh: &Shading) -> Option<u32> {
        let (slot, top) = identify(vram, st, sh)?;
        if !crate::mods::enabled() {
            return None;
        }
        let (_, item) = ITEMS[slot];
        let key = (0x4b45_5949_544d_0000 | u64::from(item), 0);
        let index = if let Some(i) = self.atlas.index(key) {
            i
        } else {
            static MISSING: [OnceLock<()>; ITEMS.len()] = [const { OnceLock::new() }; ITEMS.len()];
            let failed = &MISSING[slot];
            if failed.get().is_some() {
                return None;
            }
            let path = crate::paths::user_dir().join("ui/keyitems").join(format!("{item:03x}.png"));
            let Some(pic) = crate::mods::read_png(&path, false).ok().filter(|p| (p.width, p.height) == (1024, 768))
            else {
                failed.get_or_init(|| eprintln!("[keyitems] {item:03x} missing or wrong size; using native preview"));
                return None;
            };
            let i = self.atlas.add(key, &pic, 128, 96).or_else(|| {
                self.flush(vram);
                self.atlas.clear();
                self.atlas.add(key, &pic, 128, 96)
            })?;
            eprintln!("[keyitems] loaded {item:03x} 1024x768");
            i
        };
        self.atlas.page([index, 0, 0, 0, top, 0, 0, 0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> (DrawState, Shading) {
        (
            DrawState { tex_depth: 1, tex_x: 448, ..Default::default() },
            Shading {
                textured: true,
                raw_texture: true,
                gouraud: false,
                semi_transparent: false,
                clut_x: 0,
                clut_y: 253,
                uv_limits: Some((0, 128, 127, 223)),
            },
        )
    }
    #[test]
    fn no_guess_from_panel_or_empty_upload() {
        let (st, sh) = state();
        let vram = Vram::default();
        assert_eq!(identify(&vram, &st, &sh), None);
        for (n, (hash, id)) in ITEMS.iter().enumerate() {
            assert!(!ITEMS[..n].iter().any(|(h, i)| h == hash || i == id));
        }
    }

    fn load(v: &mut Vram, path: &std::path::Path, slot: usize) {
        let id = ITEMS[slot].1;
        let raw = std::fs::read(path.join(format!("{id:03x}.bin"))).unwrap();
        assert_eq!(raw.len(), 128 * 96 + 512);
        let mut words = raw.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        for y in 128..224 {
            let start = y * 1024 + 448;
            for word in &mut v.pixels[start..start + 64] {
                *word = words.next().unwrap();
            }
        }
        for word in &mut v.pixels[253 * 1024..253 * 1024 + 256] {
            *word = words.next().unwrap();
        }
        let (st, sh) = state();
        assert_eq!(identify(v, &st, &sh), Some((slot, 128)));
        v.pixels[253 * 1024] ^= 1;
        assert_eq!(identify(v, &st, &sh), None);
        v.pixels[253 * 1024] ^= 1;
        assert_eq!(identify(v, &st, &Shading { clut_y: 254, ..sh }), None);
        assert_eq!(identify(v, &st, &Shading { uv_limits: Some((0, 128, 79, 187)), ..sh }), None);
        // The pickup and direct-load paths move the same image; their
        // palette rows are not interchangeable while the load is in flight.
        let alternate = DrawState { tex_x: 960, ..st };
        for y in 128..224 {
            let at = 1024 * y + 448;
            v.pixels.copy_within(at..at + 64, 1024 * y + 960);
            v.pixels.copy_within(at..at + 64, 1024 * (y - 128) + 960);
        }
        v.pixels.copy_within(253 * 1024..253 * 1024 + 256, 254 * 1024);
        assert_eq!(identify(v, &alternate, &Shading { clut_y: 254, ..sh }), Some((slot, 128)));
        assert_eq!(identify(v, &alternate, &Shading { uv_limits: Some((0, 0, 127, 95)), ..sh }), Some((slot, 0)));
    }

    #[test]
    #[ignore = "requires PE2_KEY_FIXTURES and portable key art"]
    fn keyitem_previews() {
        use crate::runtime::gpu;
        let dir = std::path::PathBuf::from(std::env::var_os("PE2_KEY_FIXTURES").unwrap());
        gpu::start();
        let mut guard = gpu::GPU.lock().unwrap();
        let g = guard.as_mut().unwrap();
        g.state.area_x2 = 319;
        g.state.area_y2 = 239;
        g.state.offset_x = 0;
        g.state.offset_y = 0;
        for (slot, &(_, id)) in ITEMS.iter().enumerate() {
            load(&mut g.vram, &dir, slot);
            let sample = matches!(id, 0x113 | 0x10c | 0x11e | 0x106);
            if !sample && std::env::var_os("PE2_ALL_KEYS").is_none() {
                continue;
            }
            // Exact MENU tpage/CLUT and UV extents of itemMenuDrawPreview,
            // with its top left shifted to the output origin for inspection.
            g.command(&[0x2d808080, 0, 0x3f408000, 128, 0x00878080, 96 << 16, 0xe000, (96 << 16) | 128, 0xe080]);
            g.hw.flush(&g.vram);
            let s = g.hw.scale as u32;
            let out = dir.join(format!("preview-{id:03x}-{s}x.png"));
            if sample {
                gpu::save_card_region(&g.hw.target, (0, 0, 128 * s, 96 * s), out.to_str().unwrap());
                assert!(out.is_file());
            }
            let key = (0x4b45_5949_544d_0000 | u64::from(id), 0);
            assert!(g.hw.atlas.index(key).is_some(), "preview {id:03x} did not bind");
        }
        eprintln!("Verified {} distinct key-item pictures and palette guards", ITEMS.len());
    }
}
