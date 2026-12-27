//! Stage-zero 103xx packages, first held model only. The controlled actor
//! supplies the slot, source address and packet range. Check the live
//! indexed page and palette separately before replacing any pixels.
use super::{Material, m4};

struct Sheet {
    slot: u32,
    source: u32,
    half: u32,
    path: &'static str,
    key: (u64, u64),
}

#[rustfmt::skip]
const SHEETS: &[Sheet] = &[
    Sheet { slot:  2, source: 0x8011da74, half: 1616, path: "weapons/m93r.png", key: (0xe9dfc4912d0c0b09, 0xd279e2fd0d15ccc6) },
    Sheet { slot:  3, source: 0x8011da9c, half: 1616, path: "weapons/m950.png", key: (0x7734c580d10be4f0, 0x97c56b98b0b874e7) },
    Sheet { slot:  4, source: 0x8011d924, half: 1408, path: "weapons/p08.png", key: (0x05caa87e5369f352, 0xb1d7cb9d392e2d93) },
    Sheet { slot:  5, source: 0x8011e5e4, half: 1368, path: "weapons/p229.png", key: (0xa3e49e5f1ee8d507, 0x26256d06119f66ec) },
    Sheet { slot:  9, source: 0x8011d934, half: 1408, path: "weapons/mongoose.png", key: (0x011d34617febc62c, 0xbd4d8106b2cc953d) },
    Sheet { slot: 11, source: 0x8011e28c, half: 1796, path: "weapons/grenade_pistol.png", key: (0x42ffbcfd6405c343, 0xcaf5a96b76624d9c) },
    Sheet { slot: 12, source: 0x8011e494, half: 2292, path: "weapons/mm1.png", key: (0x85100dd3406de93c, 0x59c76ca59e694d90) },
    Sheet { slot: 13, source: 0x8011da04, half: 1276, path: "weapons/pa3.png", key: (0x2968648b5db9401e, 0x4d85d7281fa077c1) },
    Sheet { slot: 14, source: 0x8011db44, half: 1692, path: "weapons/sp12.png", key: (0x15e3fd75894003c5, 0xa759fe99c46630e0) },
    Sheet { slot: 15, source: 0x8011dcf0, half: 2212, path: "weapons/as12.png", key: (0xdc2657fb9353ea48, 0x4234c41043d4e333) },
    Sheet { slot: 16, source: 0x8011dec4, half: 2940, path: "m4a1.png", key: m4::TEXTURE_KEY },
    Sheet { slot: 17, source: 0x8011de74, half: 3052, path: "weapons/m249.png", key: (0xfc551d10332a264e, 0x1f39621b4c0fe082) },
    Sheet { slot: 19, source: 0x8011e460, half:  832, path: "weapons/tonfa_baton.png", key: (0x2bccc65653db083f, 0x659d6c68af74f3a2) },
    Sheet { slot: 22, source: 0x801202f8, half: 2096, path: "weapons/hypervelocity.png", key: (0x43f4e6685fa380ef, 0xc8049c186373aa0e) },
    Sheet { slot: 23, source: 0x8011eeb0, half: 2224, path: "weapons/gunblade.png", key: (0x811265a66ed4fbad, 0x2373e22a2af50c76) },
    Sheet { slot: 25, source: 0x8011f778, half: 3564, path: "weapons/m4a1_hammer.png", key: (0xfa85b50c284c6042, 0x0bbf2b4ffd594666) },
    Sheet { slot: 26, source: 0x8011e9fc, half: 3256, path: "weapons/m4a1_bayonet.png", key: (0x2c0c7bd97a78d8ed, 0x2ddd40ce768cbdf9) },
    Sheet { slot: 27, source: 0x8011ea2c, half: 3356, path: "weapons/m4a1_grenade.png", key: (0xd199b17923e8dc05, 0xefebad73b4bd4b1c) },
    Sheet { slot: 28, source: 0x8011f56c, half: 3668, path: "weapons/m4a1_pyke.png", key: (0x937f9fdf86ec8a56, 0xddae3bd9ee40a430) },
    Sheet { slot: 29, source: 0x8012071c, half: 3668, path: "weapons/m4a1_javelin.png", key: (0xefb21c4aec569c02, 0x48c005c9f75d87b7) },
    Sheet { slot: 30, source: 0x8011eafc, half: 2824, path: "weapons/mp5a5.png", key: (0x0ecb7fcebfeaa721, 0x7eb017af640d6cb5) },
];
pub(super) const COUNT: usize = SHEETS.len();

pub(in crate::runtime::gpu) fn atlas_key(id: u8) -> (u64, u64) {
    (0x574541505f484400 | u64::from(id), 0)
}

pub(super) fn warm() {
    if !crate::pack_store::is_dir(&crate::paths::user_dir().join("weapons")) {
        return;
    }
    for (i, sheet) in SHEETS.iter().enumerate() {
        if sheet.slot != 16 {
            Material::Weapon(i as u8).picture();
        }
    }
}

pub(super) fn identify(slot: u32, source: u32, bytes: u32) -> Option<u8> {
    let canonical = match slot {
        1 => 4,        // P08, snail magazine
        20 | 21 => 16, // M4A1 +1/+2
        31 | 32 => 30, // MP5A5 +1/+2
        _ => slot,
    };
    SHEETS.iter().position(|s| (s.slot, s.source, 2 * s.half) == (canonical, source, bytes)).map(|i| i as u8)
}

pub(super) fn path(id: u8) -> Option<&'static str> {
    Some(SHEETS.get(id as usize)?.path)
}

pub(in crate::runtime::gpu) fn resolve(id: u8, key: (u64, u64)) -> Material {
    let Some(sheet) = SHEETS.get(id as usize).filter(|s| s.key == key) else {
        return Material::NativeDetail;
    };
    // Attachment PNGs include the accepted M4 base pixels. Older packs
    // still use the shared base tile and its per-attachment coverage bits.
    let full = Material::Weapon(id);
    if sheet.slot != 16 && full.picture().is_some() {
        return full;
    }
    if let Some(bit) = m4::mask_bit(sheet.slot) {
        let base = Material::Rifle(bit);
        if base.picture().is_some() {
            return base;
        }
    }
    Material::NativeDetail
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::gpu::{textures::Tracker, vram::Vram};

    #[test]
    fn weapon_slots_and_packet_sizes() {
        let mut matched = Vec::new();
        let mut distinct = std::collections::HashSet::new();
        for (i, s) in SHEETS.iter().enumerate() {
            let bytes = 2 * s.half;
            assert!(distinct.insert(s.key));
            assert_eq!(identify(s.slot, s.source, bytes), Some(i as u8));
            assert_eq!(identify(s.slot, s.source + 4, bytes), None);
            assert_eq!(identify(s.slot, s.source, bytes + 1), None);
            assert_eq!(identify(s.slot, s.source, bytes - 2), None);
            for slot in 1..=32 {
                if identify(slot, s.source, bytes) == Some(i as u8) {
                    matched.push(slot);
                }
            }
            assert_eq!(resolve(i as u8, (s.key.0 ^ 1, s.key.1)), Material::NativeDetail);
            assert_eq!(resolve(i as u8, (s.key.0, s.key.1 ^ 1)), Material::NativeDetail);
        }
        assert_eq!(distinct.len(), 21);
        matched.sort_unstable();
        let expected: Vec<_> = (1..=32).filter(|s| !matches!(*s, 6 | 7 | 8 | 10 | 18 | 24)).collect();
        assert_eq!(matched, expected);
        assert_eq!(identify(26, 0x8011e9fc, 2 * 3255), None);
        assert_eq!(identify(27, 0x8012e1fc, 2 * 312), None); // launcher projectile
        assert_eq!(identify(16, 0x8011ace8, 2 * 21504), None); // body
    }

    #[test]
    fn weapon_cache_tracks_both_regions_and_restoration() {
        let mut vram = Vram::default();
        let mut tracker = Tracker::default();
        let original = tracker.weapon_key(&vram);
        for (x, y) in [(448, 0), (511, 63), (0, 243), (15, 243)] {
            vram.set(x, y, 0x8000);
            tracker.write(x, y, 1, 1);
            let changed = tracker.weapon_key(&vram);
            assert_eq!(changed.0 != original.0, y < 64);
            assert_eq!(changed.1 != original.1, y == 243);
            vram.set(x, y, 0);
            tracker.upload(x, y, 1, 1, &[0]);
            assert_eq!(tracker.weapon_key(&vram), original);
        }
    }

    #[test]
    #[ignore = "requires PE2_HOME art and PE2_WEAPON_FIXTURES packed original sheets"]
    fn portable_weapon_sheets() {
        let dir = std::path::PathBuf::from(std::env::var_os("PE2_WEAPON_FIXTURES").unwrap());
        let mut vram = Vram::default();
        let mut tracker = Tracker::default();
        for (i, sheet) in SHEETS.iter().enumerate() {
            let filename = std::path::Path::new(sheet.path).file_name().unwrap();
            let data = std::fs::read(dir.join(filename).with_extension("bin")).unwrap();
            assert_eq!(data.len(), 8192 + 32);
            let words: Vec<_> = data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            vram.write_rect(448, 0, 64, 64, &words[..4096]);
            vram.write_rect(0, 243, 16, 1, &words[4096..]);
            tracker.upload(448, 0, 64, 64, &words[..4096]);
            tracker.upload(0, 243, 16, 1, &words[4096..]);
            let id = i as u8;
            let material = resolve(id, tracker.weapon_key(&vram));
            let expected = if sheet.slot == 16 { Material::Rifle(0) } else { Material::Weapon(id) };
            assert_eq!(material, expected, "{}", sheet.path);
            assert_eq!(material.flag(), 1 << 29);
            let pic = material.picture().unwrap();
            assert_eq!((pic.width, pic.height, pic.rgba.len()), (1024, 256, 1024 * 256 * 4));
            for (x, y) in [(448, 0), (15, 243)] {
                let old = vram.get(x, y);
                vram.set(x, y, old ^ 1);
                tracker.write(x, y, 1, 1);
                assert_eq!(resolve(id, tracker.weapon_key(&vram)), Material::NativeDetail);
                vram.set(x, y, old);
                tracker.write(x, y, 1, 1);
                assert_eq!(resolve(id, tracker.weapon_key(&vram)), material);
            }
        }
    }
}
