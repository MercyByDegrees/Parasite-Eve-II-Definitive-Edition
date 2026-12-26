//! Creature materials. The renderer samples live VRAM wherever detail alpha is zero.
use super::Picture;
use std::collections::HashSet;

const ORB: &str = "brahman-503500-p5.png";
const SMALL: &[&str] = &[
    "bass-104100-p0.png",
    "bat-103700-p0.png",
    "black_beetle-103800-p0.png",
    "blood_suckler-104000-p0.png",
    "bone_suckler-101200-p0.png",
    "caterpillar-105500-p0.png",
    "green_and_red_amoeba-102400-p0-alt.png",
    "green_and_red_amoeba-102400-p0.png",
    "maggot-102600-p0.png",
    "mind_suckler-101500-p0.png",
    "rat_and_moth-100700-p0.png",
    "rat_and_moth-100700-p1.png",
    "scavenger-101600-p0.png",
    "scorpion-102500-p0.png",
    "watcher-102100-p0.png",
];

pub(super) fn binding<'a>(name: &'a str, files: &HashSet<String>) -> Option<&'a str> {
    if files.contains(name) {
        return Some(name);
    }
    match name {
        "brahman-503500-p2.png" | "brahman-503500-p4.png" | "brahman-503500-p6.png" if files.contains(ORB) => Some(ORB),
        _ => None,
    }
}

// These four pages share membrane UVs. Only 2 and 5 include the lower plate.
// Never borrow the destroyed orb for either intact side.
fn allow(name: &str, shared: bool, x: usize, y: usize) -> bool {
    if shared {
        let intact = matches!(name, "brahman-503500-p2.png" | "brahman-503500-p4.png");
        if intact && (39..73).contains(&x) && (50..109).contains(&y) {
            return false;
        }
        if name != "brahman-503500-p2.png" && y >= 160 {
            return false;
        }
    }
    match name {
        "eve-4220113-p1.png" => y < 128,
        "eve-4220113-p1-alt.png" => y >= 128,
        _ => true,
    }
}

pub(super) fn material(name: &str, source: &str, mut pic: Picture) -> Picture {
    if name != source || matches!(name, "eve-4220113-p1.png" | "eve-4220113-p1-alt.png") {
        let w = pic.width as usize;
        for (i, p) in pic.rgba.chunks_exact_mut(4).enumerate() {
            let x = ((i % w) * 2 + 1) * 64 / w;
            let y = ((i / w) * 2 + 1) * 64 / w;
            if !allow(name, name != source, x, y) {
                p[3] = 0;
            }
        }
    }
    if SMALL.contains(&name) && pic.width > 512 {
        return compact(pic);
    }
    pic
}

// The cast cache is permanent in a 32-bit host. Use four times native size
// for small enemies. Weight RGB by coverage to avoid dark fringes in gutters.
fn compact(pic: Picture) -> Picture {
    let w = pic.width as usize;
    let mut rgba = Vec::with_capacity(512 * 1024 * 4);
    for y in 0..1024 {
        for x in 0..512 {
            let mut sum = [0u64; 4];
            let mut n = 0;
            for j in y * w / 512..(y + 1) * w / 512 {
                for i in x * w / 512..(x + 1) * w / 512 {
                    let p = &pic.rgba[(j * w + i) * 4..][..4];
                    let a = u64::from(p[3]);
                    for c in 0..3 {
                        sum[c] += a * u64::from(p[c]);
                    }
                    sum[3] += a;
                    n += 1;
                }
            }
            let a = sum[3];
            for c in &sum[..3] {
                rgba.push(((c + a / 2) / a.max(1)) as u8);
            }
            rgba.push(((a + n / 2) / n) as u8);
        }
    }
    Picture { width: 512, height: 1024, rgba }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn orb_transitions_and_eve_palette_halves() {
        let mut files = HashSet::from([ORB.to_owned()]);
        for intact in ["brahman-503500-p2.png", "brahman-503500-p4.png"] {
            assert_eq!(binding(intact, &files), Some(ORB));
            assert!(!allow(intact, true, 56, 72));
            assert!(allow(intact, true, 90, 49));
            assert!(allow(intact, false, 56, 72));
            files.insert(intact.to_owned());
            assert_eq!(binding(intact, &files), Some(intact));
        }
        assert!(allow("brahman-503500-p6.png", true, 56, 72));
        assert!(!allow("brahman-503500-p6.png", true, 60, 200));
        for y in 0..256 {
            assert_eq!(allow("eve-4220113-p1.png", false, 45, y), y < 128);
            assert_eq!(allow("eve-4220113-p1-alt.png", false, 45, y), y >= 128);
        }
    }

    #[test]
    #[ignore = "requires the Creature Test cast directory"]
    fn installed_creatures() {
        use super::super::super::textures::npc::{COUNT, name};
        use super::super::{Material, npc};
        let mut count = 0;
        let mut bytes = 0;
        for id in 0..COUNT as u16 {
            let n = name(id).unwrap();
            if !(n.starts_with("brahman") || n.starts_with("eve-4220113-") || SMALL.contains(&n)) {
                continue;
            }
            let m = npc((id, true));
            assert_eq!(m, Material::Npc(id), "{n}");
            let p = m.picture().unwrap();
            assert_eq!(p.width, if SMALL.contains(&n) { 512 } else { 887 }, "{n}");
            assert_eq!(p.height, 2 * p.width);
            assert_eq!(npc((id, false)), Material::NativeDetail);
            let alpha = |x: usize, y: usize| {
                let w = p.width as usize;
                p.rgba[4 * ((y * w / 128) * w + x * w / 128) + 3]
            };
            if n.starts_with("brahman-503500-p") && ["2.png", "4.png", "5.png", "6.png"].iter().any(|s| n.ends_with(s))
            {
                assert_eq!(alpha(56, 72) > 0, n.ends_with("5.png") || n.ends_with("6.png"));
            }
            bytes += p.rgba.len();
            count += 1;
        }
        eprintln!("Creature textures: {count}, {bytes} bytes decoded");
        assert_eq!(count, 29);
    }
}
