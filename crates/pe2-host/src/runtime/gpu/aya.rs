//! HD geometry is private to the controlled player. NPCs use verified texture pages. The game retains its
//! model allocations, animation, weapon grip, collision and save data.
use crate::mods::Picture;
#[path = "creatures.rs"]
mod creatures;
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
};
#[path = "aya9/m4.rs"]
pub(super) mod m4;

static ENABLED: AtomicBool = AtomicBool::new(true);
static STATE: AtomicU32 = AtomicU32::new(0);
static WEAPON: AtomicU64 = AtomicU64::new(0);
const START: u32 = 0x80e00000;
const STRIDE: usize = 0x20000;
const OFFSETS: [usize; 5] = [0, 0xd000, 0xd800, 0xe000, 0xe800];

struct Outfit {
    name: &'static str,
    models: &'static [&'static [u8]],
    packets: &'static [u8],
    // 10200 and 10500 share their palette and both complete indexed pages.
    textures: u8,
}

// Without local model data the game retains its original geometry.
#[cfg(not(pe2_local_models))]
const OUTFITS: &[Outfit] = &[];

#[cfg(pe2_local_models)]
const OUTFITS: &[Outfit] = &[
    Outfit {
        name: "leather 10300",
        models: &[
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya9/body.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya9/8011b128.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya9/8011b568.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya9/8011ba58.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya9/8011be98.bin")),
        ],
        packets: include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya9/packets.bin")),
        textures: 0,
    },
    Outfit {
        name: "jacket 10200",
        models: &[
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10200/body.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10200/80115b90.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10200/80115fd0.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10200/801164c0.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10200/80116900.bin")),
        ],
        packets: include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10200/packets.bin")),
        textures: 2,
    },
    Outfit {
        name: "tank 10400",
        models: &[
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10400/body.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10400/8011b4cc.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10400/8011b9bc.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10400/8011be10.bin")),
        ],
        packets: include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10400/packets.bin")),
        textures: 4,
    },
    Outfit {
        name: "10500/10600",
        models: &[
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10500/body.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10500/80115b90.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10500/80115fd0.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10500/801164c0.bin")),
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10500/80116900.bin")),
        ],
        packets: include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya11/10500/packets.bin")),
        textures: 2,
    },
];

pub fn enabled() -> bool {
    ENABLED.load(Relaxed)
}
pub fn toggle() {
    ENABLED.fetch_xor(true, Relaxed);
    STATE.store(0, Relaxed);
    eprintln!("[aya] HD cast, weapons and maps requested={}", enabled());
}

unsafe extern "C" {
    fn pc_aya_reserve() -> *mut u8;
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_aya_status(state: i32) {
    let bit = 1u32 << (state + 2).clamp(0, 31);
    if STATE.fetch_or(bit, Relaxed) & bit != 0 {
        return;
    }
    match state {
        1..=20 => {
            let Some(outfit) = OUTFITS.get((state as usize - 1) / 5) else { return };
            let slot = (state - 1) % 5;
            eprintln!("[aya] {} drawn, slot {slot} (0=body), precise culling", outfit.name);
        }
        -1 => eprintln!("[aya] skeleton mismatch, keeping original"),
        _ => eprintln!("[aya] could not reserve model memory, keeping original"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Material {
    Aya(u8),
    Npc(u16),
    Rifle(u32),
    NativeDetail,
}

const SHEETS: [&str; 6] = [
    "aya.png",
    "aya-outfit.png",
    "cast/aya-jacket-0.png",
    "cast/aya-jacket-1.png",
    "cast/aya-tank-0.png",
    "cast/aya-tank-1.png",
];

// One directory scan also avoids a network round trip for each missing sheet.
fn cast_files() -> Option<&'static std::collections::HashSet<String>> {
    static FILES: OnceLock<Option<std::collections::HashSet<String>>> = OnceLock::new();
    FILES.get_or_init(|| {
        std::fs::read_dir(crate::paths::user_dir().join("cast")).ok()?
            .map(|entry| Some(entry.ok()?.file_name().to_string_lossy().to_ascii_lowercase()))
            .collect()
    }).as_ref()
}

// Avoid reading the first several MB from a network install mid-scene.
// Texture loads still work synchronously if thread creation fails.
pub(super) fn warm_cast() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = std::thread::Builder::new().name("cast-textures".into()).spawn(|| {
            if cfg!(pe2_local_models) {
                for i in [2, 3, 0, 1, 4, 5] {
                    Material::Aya(i).picture();
                }
            }
            let Some(files) = cast_files() else { return };
            for id in 0..super::textures::npc::COUNT as u16 {
                if super::textures::npc::name(id).is_some_and(|n| creatures::binding(n, files).is_some()) {
                    Material::Npc(id).picture();
                }
            }
        });
    });
}
impl Material {
    pub(super) fn picture(self) -> Option<&'static Picture> {
        type Cached = OnceLock<Option<Picture>>;
        static AYA: [Cached; SHEETS.len()] = [const { OnceLock::new() }; SHEETS.len()];
        static NPC: [Cached; super::textures::npc::COUNT] = [const { OnceLock::new() }; super::textures::npc::COUNT];
        static GUN: Cached = OnceLock::new();
        let (cell, name, alpha) = match self {
            Self::Aya(i) => (AYA.get(i as usize)?, SHEETS[i as usize], false),
            Self::Npc(i) => (NPC.get(i as usize)?, super::textures::npc::name(i)?, false),
            Self::Rifle(_) if !cfg!(pe2_local_models) => return None,
            Self::Rifle(_) => (&GUN, "m4a1.png", true),
            Self::NativeDetail => return None,
        };
        cell.get_or_init(|| {
            let mut path = crate::paths::user_dir().to_owned();
            let mut source = name;
            if matches!(self, Self::Npc(_)) {
                if let Some(files) = cast_files() {
                    source = creatures::binding(name, files)?;
                }
                path.push("cast");
            }
            path.push(source);
            match crate::mods::read_png(&path, alpha || matches!(self, Self::Npc(_))) {
                Ok(pic)
                    if (if alpha {
                        (pic.width, pic.height) == (1024, 256)
                    } else {
                        pic.width >= 128 && pic.width.checked_mul(2) == Some(pic.height)
                    }) =>
                {
                    Some(if matches!(self, Self::Npc(_)) {
                        creatures::material(name, source, pic)
                    } else { pic })
                }
                _ => {
                    eprintln!("[cast] {name} unavailable, using native detail");
                    None
                }
            }
        })
        .as_ref()
    }

    pub(super) fn flag(self) -> u32 {
        match self {
            Self::Aya(i) => (1 << 30) | (u32::from(i & 1) << 28) | (u32::from(i >= 2) << 26),
            Self::Npc(_) => (1 << 30) | (1 << 26) | (1 << 25),
            Self::Rifle(bit) => (1 << 29) | (bit << 20),
            Self::NativeDetail => 1 << 27,
        }
    }
}

// Only exact, untouched sheets can receive HD art. If the game updates an
// expression or a costume, reconstruct the live texture until it is restored.
pub(super) fn npc((id, pristine): (u16, bool)) -> Material {
    const COUNT: usize = super::textures::npc::COUNT;
    static LOGGED: [[AtomicBool; COUNT]; 2] = [const { [const { AtomicBool::new(false) }; COUNT] }; 2];
    let m = Material::Npc(id);
    let hd = pristine && m.picture().is_some();
    let logged = &LOGGED[hd as usize][id as usize];
    if !logged.load(Relaxed) && !logged.swap(true, Relaxed) {
        eprintln!("[cast] matched {} HD={hd}", super::textures::npc::name(id).unwrap_or("?"));
    }
    if hd { m } else { Material::NativeDetail }
}

fn relocate(bytes: &mut [u8], base: u32) {
    let pos = bytes.len() - 20;
    for field in bytes[pos..].chunks_exact_mut(4) {
        let offset = u32::from_le_bytes(field[..].try_into().unwrap());
        field.copy_from_slice(&(base + offset).to_le_bytes());
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_aya_source(outfit: u32, slot: u32) -> usize {
    let index = outfit as usize;
    let Some(pack) = OUTFITS.get(index) else { return 0 };
    if !enabled() || slot as usize >= pack.models.len() {
        return 0;
    }
    static REGION: OnceLock<usize> = OnceLock::new();
    static SOURCES: [OnceLock<[usize; 5]>; 4] = [const { OnceLock::new() }; 4];
    SOURCES[index].get_or_init(|| {
        if Material::Aya(pack.textures).picture().is_none() || Material::Aya(pack.textures + 1).picture().is_none() {
            return [0; 5];
        }
        if *REGION.get_or_init(|| unsafe { pc_aya_reserve() as usize }) != START as usize {
            pc_aya_status(-2);
            return [0; 5];
        }
        // Permanently separate packet arenas so buffered draws cannot pick
        // up another outfit's UV table during a costume or room transition.
        let base = START as usize + OUTFITS.len() * STRIDE + index * 0x10000;
        let mut result = [0; 5];
        for (i, model) in pack.models.iter().enumerate() {
            let addr = base + OFFSETS[i];
            let bytes = unsafe { std::slice::from_raw_parts_mut(addr as *mut u8, model.len()) };
            bytes.copy_from_slice(model);
            relocate(bytes, addr as u32);
            result[i] = addr + bytes.len() - 36;
        }
        result
    })[slot as usize]
}

// Each 4-byte packet location holds a 16-bit lookup index, or 0xffff.
// The selected record holds corner count, sheet and quarter-texel UVs.
pub(super) fn mapping(packet: u32, quad: bool) -> Option<(Material, [[f32; 2]; 4])> {
    let offset = packet.wrapping_sub(START) as usize;
    let outfit = OUTFITS.get(offset / STRIDE)?;
    let packets = outfit.packets;
    let offset = offset % STRIDE;
    if offset & 3 != 0 {
        return None;
    }
    let p = offset / 2;
    let ix = u16::from_le_bytes([packets[p], packets[p + 1]]);
    if ix == 0xffff {
        return None;
    }
    let pos = 65536 + ix as usize * 18;
    let row = packets.get(pos..pos + 18)?;
    if row[0] != 3 + u8::from(quad) {
        return None;
    }
    let material = match row[1] {
        0 | 1 => Material::Aya(outfit.textures + row[1]),
        _ => return None,
    };
    let uv = std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            let k = 2 + i * 4 + j * 2;
            u16::from_le_bytes([row[k], row[k + 1]]) as f32 * 0.25
        })
    });
    Some((material, uv))
}

// Track only the equipped weapon. No address is dereferenced by the host.
#[unsafe(no_mangle)]
pub extern "C" fn pc_aya_weapon(start: u32, bytes: u32, weapon: u32, source: u32) {
    let kind = match (weapon, m4::variant_bit(source, bytes / 2)) {
        (16 | 20 | 21, Some(0)) => 1,
        (25..=29, Some(bit)) if bit == 1 << (weapon - 25) => 1 + bit,
        _ => 0,
    };
    let tag = if bytes > 0 && bytes <= 0xffff && (1..=32).contains(&weapon) {
        start as u64 | ((bytes as u64) << 32) | ((kind as u64) << 48)
    } else {
        0
    };
    let prev = WEAPON.swap(tag, Relaxed);
    if prev != tag && tag != 0 {
        eprintln!("[aya] equipped weapon {weapon}, model={source:#010x}, HD rifle={}", kind > 0);
    }
}
pub(super) fn weapon(packet: u32) -> Option<Material> {
    let tag = WEAPON.load(Relaxed);
    if packet.wrapping_sub(tag as u32) >= ((tag >> 32) as u32 & 0xffff) || !enabled() {
        return None;
    }
    Some(match (tag >> 48) as u32 {
        0 => Material::NativeDetail,
        n => Material::Rifle(n - 1),
    })
}

#[cfg(test)]
mod tests {
    #[cfg(pe2_local_models)]
    use super::super::{Vertex, polygon_triangles};
    use super::*;
    #[test]
    #[cfg(pe2_local_models)]
    #[ignore = "requires the portable Aya test assets in PE2_HOME"]
    fn portable_materials_decode() {
        for mat in [
            Material::Aya(0),
            Material::Aya(1),
            Material::Aya(2),
            Material::Aya(3),
            Material::Aya(4),
            Material::Aya(5),
            Material::Rifle(2),
        ] {
            let pic = mat.picture().expect("portable HD material");
            assert_eq!(pic.rgba.len(), (pic.width * pic.height * 4) as usize);
            assert_eq!(mat.flag() & 0x7ffff, 0);
        }
    }
    #[test]
    #[ignore = "requires portable cast assets in PE2_HOME"]
    fn portable_cast_and_arenas() {
        let dir = crate::paths::user_dir().join("cast");
        let mut loaded = 0;
        for id in 0..super::super::textures::npc::COUNT as u16 {
            let name = super::super::textures::npc::name(id).unwrap();
            if dir.join(name).is_file() {
                assert_eq!(npc((id, true)), Material::Npc(id), "{name}");
                assert_eq!(npc((id, false)), Material::NativeDetail);
                loaded += 1;
            }
        }
        assert!(loaded >= 10);
        for (i, outfit) in OUTFITS.iter().enumerate() {
            for j in 0..5 {
                let ptr = pc_aya_source(i as u32, j as u32);
                if let Some(blob) = outfit.models.get(j) {
                    assert_eq!(ptr, START as usize + 0x80000 + 0x10000 * i + OFFSETS[j] + blob.len() - 36);
                } else {
                    assert_eq!(ptr, 0);
                }
            }
        }
        assert_eq!(pc_aya_source(4, 0), 0);
        assert_eq!(pc_aya_source(0, 5), 0);
        eprintln!("Verified {loaded} NPC sheets and all outfit arena addresses");
    }
    #[cfg(not(pe2_local_models))]
    #[test]
    fn missing_model_pack_uses_native_geometry() {
        assert_eq!(pc_aya_source(0, 0), 0);
        assert!(mapping(START, true).is_none());
        assert!(Material::Rifle(2).picture().is_none());
    }
    #[cfg(pe2_local_models)]
    #[test]
    fn packets_cover_every_corner_in_both_buffers() {
        let vertices = [0, 1, 2, 3].map(|key| Vertex { key, ..Vertex::default() });
        for (index, pack) in OUTFITS.iter().enumerate() {
            let mut total = 0;
            for (i, blob) in pack.models.iter().enumerate() {
                assert!(OFFSETS[i] + blob.len() <= OFFSETS.get(i + 1).copied().unwrap_or(0x10000));
                let descriptor = &blob[blob.len() - 36..];
                let half = u32::from_le_bytes(descriptor[4..8].try_into().unwrap());
                let mut copy = blob.to_vec();
                relocate(&mut copy, START + OFFSETS[i] as u32);
                for field in copy[copy.len() - 20..].chunks_exact(4) {
                    let addr = u32::from_le_bytes(field.try_into().unwrap());
                    assert!((addr - START - OFFSETS[i] as u32) < blob.len() as u32);
                }
                let base = START + (index * STRIDE) as u32 + if i == 0 { 0 } else { 0x1c000 + 4096 * (i as u32 - 1) };
                assert!(half * 2 <= if i == 0 { 0x1c000 } else { 4096 });
                let mut p = 0;
                while p < half {
                    let quad = mapping(base + p, true).is_some();
                    let (material, uv) = mapping(base + p, quad).unwrap();
                    assert_eq!(Some((material, uv)), mapping(base + p + half, quad));
                    assert!(mapping(base + p, !quad).is_none());
                    for (points, coords) in polygon_triangles(&vertices, Some(uv), quad) {
                        assert_eq!(coords.unwrap(), points.map(|v| uv[v.key as usize]));
                    }
                    p += if quad { 52 } else { 40 };
                    total += 1;
                }
                assert_eq!(p, half);
            }
            assert_eq!(total, [1417, 1410, 1365, 1422][index]);
        }
        assert!(mapping(0x801cc7f8, false).is_none());
        assert!(mapping(START + 0x80000, true).is_none());
        assert!(polygon_triangles(&vertices, None, true).all(|(_, uv)| uv.is_none()));
    }
    #[test]
    fn weapon_only_in_own_buffer() {
        pc_aya_weapon(0x80100000, 6512, 26, 0x8011e9fc);
        assert_eq!(weapon(0x80100000), Some(Material::Rifle(2)));
        assert!(weapon(0x80100000 + 6512).is_none());
        assert!(weapon(0x800fffff).is_none());
        pc_aya_weapon(0, 0, 0, 0);
        assert!(weapon(0x80100000).is_none());
    }
}
