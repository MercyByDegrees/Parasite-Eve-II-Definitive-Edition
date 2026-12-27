//! Menu floor plans and dynamic markers. Only bind a matching original
//! panel so another 8-bit menu upload cannot accidentally select a plan.
use super::{DrawState, Hw, Shading, Vram};
use std::sync::OnceLock;

const PAGES: [(u64, u16); 17] = [
    (0x6448c4838b68de0d, 30100),
    (0xd4188b42fe2fb345, 30102),
    (0xf1ab481579ae6735, 30103),
    (0x44b328203b4fd0b3, 30200),
    (0x220a17d2a6df4831, 30202),
    (0x5d120d7f7a8d64cc, 30203),
    (0xb9cadf808c71dae1, 30400),
    (0xc80e264eb9bc0d0f, 30402),
    (0xd34f434cf14267f2, 30403),
    (0x416cd5f5b791a67b, 30404),
    (0x50345a8fa67245ba, 30405),
    (0xed933161ea083e1d, 30406),
    (0x38a4de7064ed47a0, 30407),
    (0x842b2145b8c6fdcb, 30500),
    (0xbc1578a7f62bcccf, 30502),
    (0x86d21b94cce0c303, 30503),
    (0x0d1ce58dd7107e2a, 30504),
];

// Keep the plan, enemy stencil and marker sheet together. For Crisp, skip
// even the filtered map fallback so the GPU samples native texels directly.
pub(super) fn redrawn() -> bool {
    !crate::config::get().video.original_maps.unwrap_or(false)
}

pub(super) fn marker(st: &DrawState, sh: &Shading, rect: (i32, i32, i32, i32)) -> bool {
    if !sh.textured
        || sh.clut_y != 257
        || st.tex_disable
        || st.rect_flip_x
        || st.rect_flip_y
        || (st.tex_x, st.tex_y, st.tex_depth, st.win_mask_x, st.win_mask_y) != (896, 0, 0, 0, 0)
    {
        return false;
    }
    match (sh.clut_x, rect) {
        (0, (u @ 64..=176, 16, 16, 16)) => u % 16 == 0,
        (16, (64, 0, 16, 16))
        | (32, (80, 0, 16, 16))
        | (48, (96, 0, 16, 16))
        | (64, (112, 0, 16, 16))
        | (80, (128 | 136, 0, 8, 16))
        | (96, (144, 0, 16, 16))
        | (112, (192, 0, 32, 24)) => true,
        _ => false,
    }
}

fn load(id: u16) -> Option<crate::mods::Picture> {
    let name = if id == 0 { "icons.png".to_owned() } else { format!("{id}.png") };
    let path = crate::paths::user_dir().join("maps").join(name);
    let mut picture = crate::mods::read_png(&path, id == 0).ok()?;
    let dims = if id == 0 { (2048, 256) } else { (2032, 1664) };
    if (picture.width, picture.height) != dims {
        return None;
    }
    if id != 0 {
        // An optional stencil is authored against the HD walls. Pair any revised
        // floor plan with the stencil from the same mod, or keep the old pair.
        static ROOTS: OnceLock<Vec<std::path::PathBuf>> = OnceLock::new();
        let roots = ROOTS.get_or_init(|| {
            crate::mods::installed()
                .into_iter()
                .filter(|m| m.enabled)
                .map(|m| m.dir.join("map-bounds"))
                .filter(|d| crate::pack_store::is_dir(d))
                .collect()
        });
        for root in roots {
            let mask_path = root.join(format!("{id}.png"));
            if !crate::pack_store::is_file(&mask_path) {
                continue;
            }
            let Ok(mask) = crate::mods::read_png(&mask_path, false) else { continue };
            if (mask.width, mask.height) != dims {
                continue;
            }
            let plan = root.join(format!("{id}.plan.png"));
            if crate::pack_store::is_file(&plan) {
                let Ok(art) = crate::mods::read_png(&plan, false) else { continue };
                if (art.width, art.height) != dims {
                    continue;
                }
                picture = art;
            }
            // Plan alpha is otherwise opaque and not used for PSX transparency.
            for (dst, src) in picture.rgba.chunks_exact_mut(4).zip(mask.rgba.chunks_exact(4)) {
                dst[3] = src[0];
            }
            eprintln!("[maps] enemy bounds loaded for {id}");
            break;
        }
    }
    Some(picture)
}

impl Hw {
    pub(super) fn plan_page(&mut self, vram: &mut Vram, icons: bool) -> Option<u32> {
        let hash = self.tracker.plan_hash(vram);
        let slot = PAGES.iter().position(|&(key, _)| key == hash)?;
        let (id, w, h) = if icons { (0, 256, 32) } else { (PAGES[slot].1, 254, 208) };
        let key = (0x4d41505f48440000 | u64::from(id), 0);
        let index = if let Some(i) = self.atlas.index(key) {
            i
        } else {
            // Decoded plans live in the existing bounded atlas. Retain only
            // failure flags on the CPU to avoid repeating missing network reads.
            static MISSING: [OnceLock<()>; 18] = [const { OnceLock::new() }; 18];
            let failed = &MISSING[if icons { 17 } else { slot }];
            if failed.get().is_some() {
                return None;
            }
            let Some(pic) = load(id) else {
                failed.get_or_init(|| eprintln!("[maps] unavailable {id}, using live drawing"));
                return None;
            };
            let i = self.atlas.add(key, &pic, w, h).or_else(|| {
                self.flush(vram);
                self.atlas.clear();
                self.atlas.add(key, &pic, w, h)
            })?;
            eprintln!(
                "[maps] loaded {} {}x{}",
                if icons { "icons".to_string() } else { id.to_string() },
                pic.width,
                pic.height
            );
            i
        };
        self.atlas.page([index, index, 0, 0, 0, 0, 0, 0])
    }
}

#[cfg(test)]
mod tests {
    use super::super::textures::Tracker;
    use super::*;

    #[test]
    fn select_only_map_sprites() {
        let st = DrawState { tex_x: 896, ..Default::default() };
        let mut sh = Shading {
            textured: true,
            raw_texture: false,
            gouraud: false,
            semi_transparent: true,
            clut_x: 0,
            clut_y: 257,
            uv_limits: None,
        };
        for slot in 0..8 {
            assert!(marker(&st, &sh, (64 + 16 * slot, 16, 16, 16)));
        }
        assert!(!marker(&st, &sh, (65, 16, 16, 16)));
        for (x, u, w, h) in [
            (16, 64, 16, 16),
            (32, 80, 16, 16),
            (48, 96, 16, 16),
            (64, 112, 16, 16),
            (80, 128, 8, 16),
            (80, 136, 8, 16),
            (96, 144, 16, 16),
            (112, 192, 32, 24),
        ] {
            sh.clut_x = x;
            assert!(marker(&st, &sh, (u, 0, w, h)));
            assert!(!marker(&st, &Shading { clut_y: 256, ..sh }, (u, 0, w, h)));
        }
    }

    #[test]
    #[ignore = "requires PE2_MAP_FIXTURES and portable map art"]
    fn installed_plans() {
        let dir = std::path::PathBuf::from(std::env::var_os("PE2_MAP_FIXTURES").unwrap());
        let mut v = Vram::default();
        let mut cache = Tracker::default();
        for (hash, id) in PAGES {
            let raw = std::fs::read(dir.join(format!("map-{id}.idx"))).unwrap();
            assert_eq!(raw.len(), 65536);
            for (y, row) in raw.chunks_exact(256).enumerate() {
                for (i, word) in row.chunks_exact(2).enumerate() {
                    v.pixels[y * 1024 + 896 + i] = u16::from_le_bytes([word[0], word[1]]);
                }
            }
            cache.write(896, 0, 128, 256);
            assert_eq!(cache.plan_hash(&v), hash, "{id}");
            assert!(load(id).is_some(), "{id}");
            v.pixels[1024 * 54 + 980] ^= 1;
            cache.write(980, 54, 1, 1);
            assert_ne!(cache.plan_hash(&v), hash);
        }
        assert!(load(0).is_some());
        let dump = std::fs::read(dir.join("../../../maps13/pe2-vram-before.bin")).unwrap();
        for (dest, word) in v.pixels.iter_mut().zip(dump.chunks_exact(2)) {
            *dest = u16::from_le_bytes([word[0], word[1]]);
        }
        cache.write(0, 0, 1024, 512);
        assert_eq!(cache.plan_hash(&v), PAGES[9].0);
        eprintln!("17 plans, icons and captured Shelter B2 passed");
    }

    #[test]
    #[ignore = "needs GPU, captured B2 map packets and local art"]
    fn replay_captured_plan() {
        replay("PE2_MAP_CAPTURE", "shelter-b2");
    }

    #[test]
    #[ignore = "needs GPU, status menu capture and local art"]
    fn replay_captured_status() {
        use crate::mods;
        for (i,hash) in [0xcaee0c46028f89fc,0xdd89ffe511647fc6].into_iter().enumerate() {
            let sheet=mods::mod_indexed_sheet(hash,&format!("stage0/file2/0#{i}"),1).unwrap();
            assert_eq!(sheet.size,(1024,2048));
            assert_eq!(sheet.native,(128,256));
        }
        let dir=std::path::PathBuf::from(std::env::var_os("DISC_ROOT").unwrap());
        mods::fontsheets::start(dir.join("Parasite Eve II (USA) (Disc 1).chd"));
        for _ in 0..300 {
            if mods::sheets::catalog().is_some() {break;}
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(mods::sheets::catalog().is_some());
        replay("PE2_UI_CAPTURE", "inventory");
        if std::env::var_os("PE2_ENERGY_CAPTURE").is_some() {
            replay("PE2_ENERGY_CAPTURE", "energy");
        }
        render_title(&dir.join("Parasite Eve II (USA) (Disc 1).chd"));
    }

    fn render_title(path: &std::path::Path) {
        use crate::{mods, runtime::gpu};
        let mut disc = crate::disc::open(path).unwrap();
        let source = mods::files::sources_of(disc.as_mut(), |key| key == "stage0/file2");
        let catalog = mods::sheets::Catalog::new(&mods::files::catalog_sources(&source));
        mods::resolve_texture_places(&catalog);
        let dir=std::path::PathBuf::from(std::env::var_os("PE2_UI_CAPTURE").unwrap());
        gpu::start();
        let mut guard=gpu::GPU.lock().unwrap();
        let g=guard.as_mut().unwrap();
        g.state.area_x2=319;
        g.state.area_y2=239;
        g.state.offset_x=160;
        g.state.offset_y=120;
        for sheet in &catalog.sheets {
            if !sheet.origin.starts_with("stage0/file2/0#") {continue;}
            let (x,y)=(sheet.place.0 as usize,sheet.place.1 as usize);
            for (r,row) in sheet.rows.iter().enumerate(){
                let start=(y+r)*1024+x;
                g.vram.pixels[start..start+64].copy_from_slice(row);
            }
            g.hw.tracker.upload(x as i32,y as i32,64,sheet.rows.len() as i32,sheet.rows.as_flattened());
            for _ in 0..100 {
                if mods::indexed_texture(sheet.hash,1).is_some(){break;}
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(mods::indexed_texture(sheet.hash,1).unwrap().1);
        }
        mods::sheets::set_catalog(catalog);
        let palette=std::fs::read(dir.join("startmenu/data/palette.bin")).unwrap();
        for (dest,word) in g.vram.pixels[255*1024..].iter_mut().zip(palette.chunks_exact(2)){
            *dest=u16::from_le_bytes([word[0],word[1]]);
        }
        let title=crate::paths::user_dir().join("mods/reforged-backgrounds/backgrounds/ad23c2f4f81a0da4.png");
        let logo=mods::read_png(&title,false).unwrap();
        g.hw.upload_picture(&g.vram,0,0,320,240,0xad23c2f4f81a0da4,&logo);
        g.command(&[0xe10000bc]);
        for (v,y) in [(32,56),(48,56),(64,70),(80,84)] {
            g.command(&[0x66808080,(y<<16)|0xff80,0x3fc00000|(v<<8),0x00100100]);
        }
        g.hw.flush(&g.vram);
        let s=g.hw.scale as u32;
        let out=dir.join(format!("title-{s}x.png"));
        gpu::save_card_region(&g.hw.target,(0,0,320*s,240*s),out.to_str().unwrap());
        assert!(out.is_file());
    }

    fn replay(source: &str, name: &str) {
        use crate::runtime::gpu;
        let dir = std::path::PathBuf::from(std::env::var_os(source).unwrap());
        let dump = std::fs::read(dir.join("pe2-vram-before.bin")).unwrap();
        let list = std::fs::read_to_string(dir.join("pe2-gpudump.txt")).unwrap();
        gpu::start();
        let mut guard = gpu::GPU.lock().unwrap();
        let g = guard.as_mut().unwrap();
        g.state.area_x2 = 319;
        g.state.area_y2 = 239;
        g.state.offset_x = 160;
        g.state.offset_y = 120;
        for (dest, word) in g.vram.pixels.iter_mut().zip(dump.chunks_exact(2)) {
            *dest = u16::from_le_bytes([word[0], word[1]]);
        }
        if matches!(name, "inventory" | "energy") {
            // Reconstruct resident font uploads, preserving the palette
            // subsequently written into the last row of the captured VRAM.
            let (_,catalog)=crate::mods::sheets::catalog().unwrap();
            for sheet in &catalog.sheets {
                if !sheet.origin.starts_with("stage0/file1/") { continue; }
                let (x,y)=(sheet.place.0 as i32,sheet.place.1 as i32);
                g.hw.tracker.upload(x,y,64,sheet.rows.len() as i32,sheet.rows.as_flattened());
            }
        }
        for line in list.lines() {
            let Some((_, tail)) = line.split_once(" words [") else { continue };
            let (packet, _) = tail.split_once(']').unwrap();
            let words = packet.split(", ").map(|hex| u32::from_str_radix(hex, 16).unwrap()).collect::<Vec<_>>();
            assert!(matches!(words[0]>>24,0|0x24|0x28|0x2c..=0x2e|0x3c|0x48|0x60|0x64|0x66|0x67|0x75|0x7e|0x7f|0xe1|0xe2));
            g.command(&words);
        }
        g.hw.flush(&g.vram);
        let s = g.hw.scale as u32;
        let out = dir.join(format!("{name}-{s}x.png"));
        gpu::save_card_region(&g.hw.target, (0,0,320*s,240*s), out.to_str().unwrap());
        assert!(out.is_file());
    }
}
