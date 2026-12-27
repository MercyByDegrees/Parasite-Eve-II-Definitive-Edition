//! One fixed layout for both developer builds and the optional portable pack.
//! Only the host supplies boundaries and offsets. No section from a disk file
//! becomes visible to the renderer until the complete payload has been verified.
use std::sync::LazyLock;

pub(super) struct Outfit {
    pub(super) name: &'static str,
    pub(super) models: Vec<&'static [u8]>,
    pub(super) packets: &'static [u8],
    // 10200 and 10500 share their palette and both complete indexed pages.
    pub(super) textures: u8,
}

struct Pack {
    outfits: [Outfit; 4],
    mask: &'static [u8; 256 * 64],
}

static PACK: LazyLock<Option<Pack>> = LazyLock::new(load);

pub(super) fn outfits() -> &'static [Outfit] {
    match PACK.as_ref() {
        Some(pack) => &pack.outfits,
        None => &[],
    }
}

pub(super) fn mask() -> Option<&'static [u8; 256 * 64]> {
    Some(PACK.as_ref()?.mask)
}

fn load() -> Option<Pack> {
    // Local builds keep their existing compile-time inputs and never probe disk.
    #[cfg(pe2_local_models)]
    macro_rules! part {
        ($path:literal, $len:literal) => {
            include_bytes!(concat!(env!("PE2_MODEL_DIR"), $path)).as_slice()
        };
    }

    #[cfg(not(pe2_local_models))]
    let mut rest = portable::bytes()?;
    #[cfg(not(pe2_local_models))]
    macro_rules! part {
        ($path:literal, $len:literal) => {{
            let (section, tail) = rest.split_at_checked($len)?;
            rest = tail;
            section
        }};
    }

    let outfits = [
        Outfit {
            name: "leather 10300",
            models: vec![
                part!("/aya9/body.bin", 51368),
                part!("/aya9/8011b128.bin", 1444),
                part!("/aya9/8011b568.bin", 1444),
                part!("/aya9/8011ba58.bin", 1620),
                part!("/aya9/8011be98.bin", 1444),
            ],
            packets: part!("/aya9/packets.bin", 91042),
            textures: 0,
        },
        Outfit {
            name: "jacket 10200",
            models: vec![
                part!("/aya11/10200/body.bin", 51156),
                part!("/aya11/10200/80115b90.bin", 1444),
                part!("/aya11/10200/80115fd0.bin", 1444),
                part!("/aya11/10200/801164c0.bin", 1620),
                part!("/aya11/10200/80116900.bin", 1444),
            ],
            packets: part!("/aya11/10200/packets.bin", 90916),
            textures: 2,
        },
        Outfit {
            name: "tank 10400",
            models: vec![
                part!("/aya11/10400/body.bin", 51508),
                part!("/aya11/10400/8011b4cc.bin", 1464),
                part!("/aya11/10400/8011b9bc.bin", 1620),
                part!("/aya11/10400/8011be10.bin", 1464),
            ],
            packets: part!("/aya11/10400/packets.bin", 90106),
            textures: 4,
        },
        Outfit {
            name: "10500/10600",
            models: vec![
                part!("/aya11/10500/body.bin", 51980),
                part!("/aya11/10500/80115b90.bin", 1444),
                part!("/aya11/10500/80115fd0.bin", 1444),
                part!("/aya11/10500/801164c0.bin", 1620),
                part!("/aya11/10500/80116900.bin", 1444),
            ],
            packets: part!("/aya11/10500/packets.bin", 91132),
            textures: 2,
        },
    ];
    let mask = part!("/aya9/m4mask.bin", 16384).try_into().ok()?;
    #[cfg(not(pe2_local_models))]
    if !rest.is_empty() {
        return None;
    }
    // Check the arena and relocation invariants even if the host layout
    // changes later. The four fixed-size source arenas follow the packet data.
    for outfit in &outfits {
        if outfit.packets.len() < super::STRIDE / 2 {
            return None;
        }
        for (slot, model) in outfit.models.iter().enumerate() {
            let start = super::OFFSETS.get(slot)?;
            let end = super::OFFSETS.get(slot + 1).copied().unwrap_or(0x10000);
            if model.len() < 36 || start + model.len() > end {
                return None;
            }
            for field in model[model.len() - 20..].chunks_exact(4) {
                if u32::from_le_bytes(field.try_into().ok()?) as usize >= model.len() {
                    return None;
                }
            }
        }
    }
    Some(Pack { outfits, mask })
}

#[cfg(not(pe2_local_models))]
mod portable {
    use std::{io::Read, sync::OnceLock};

    const LENGTH: usize = 607_996;
    const SHA256: [u8; 32] = [
        0x73, 0xc5, 0x9c, 0x79, 0x34, 0x01, 0x4b, 0x5d, 0x82, 0x21, 0x59, 0xbd, 0x64, 0x26, 0x31, 0x56, 0x9a, 0x39,
        0x7e, 0xc5, 0x9c, 0xb2, 0x42, 0x27, 0x55, 0x71, 0x71, 0xff, 0x6d, 0x49, 0x4b, 0x66,
    ];

    pub(super) fn bytes() -> Option<&'static [u8]> {
        static DATA: OnceLock<Option<Vec<u8>>> = OnceLock::new();
        DATA.get_or_init(|| {
            let file = crate::pack_store::open(crate::paths::user_dir().join("models/aya.bin")).ok()?;
            let data = verified(file);
            if data.is_some() {
                eprintln!("[aya] verified models/aya.bin, four outfits and M4 mask available");
            } else {
                eprintln!("[aya] rejected models/aya.bin, keeping original geometry");
            }
            data
        })
        .as_deref()
    }

    fn verified(input: impl Read) -> Option<Vec<u8>> {
        // Cap even a growing file. Hash the same allocation the renderer keeps.
        let mut bytes = Vec::with_capacity(LENGTH + 1);
        input.take((LENGTH + 1) as u64).read_to_end(&mut bytes).ok()?;
        if bytes.len() != LENGTH {
            return None;
        }

        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptHash(
                algorithm: *mut std::ffi::c_void,
                secret: *const u8,
                secret_len: u32,
                data: *const u8,
                size: u32,
                digest: *mut u8,
                digest_len: u32,
            ) -> i32;
        }
        // Windows CNG pseudo-handle from bcrypt.h, no provider to close.
        const BCRYPT_SHA256_ALG_HANDLE: *mut std::ffi::c_void = 0x41 as _;
        let mut digest = [0u8; 32];
        // SAFETY: the input and output buffers are disjoint and remain valid for
        // their exact sizes for this synchronous call. SHA-256 needs no secret.
        let status = unsafe {
            BCryptHash(
                BCRYPT_SHA256_ALG_HANDLE,
                std::ptr::null(),
                0,
                bytes.as_ptr(),
                LENGTH as u32,
                digest.as_mut_ptr(),
                digest.len() as u32,
            )
        };
        (status == 0 && digest == SHA256).then_some(bytes)
    }

    #[test]
    fn rejects_bad_length_and_wrong_content() {
        for len in [0, LENGTH - 1, LENGTH, LENGTH + 1] {
            assert!(verified(vec![0; len].as_slice()).is_none());
        }
    }

    #[test]
    #[ignore = "requires models/aya.bin in PE2_HOME"]
    fn portable_pack_rejects_single_byte_changes() {
        let mut copy = bytes().expect("verified pack").to_vec();
        assert!(verified(&copy[..LENGTH - 1]).is_none());
        copy.push(0);
        assert!(verified(copy.as_slice()).is_none());
        copy.pop();
        for pos in [0, 51368 - 1, 60000, LENGTH - 1] {
            copy[pos] ^= 1;
            assert!(verified(copy.as_slice()).is_none());
            copy[pos] ^= 1;
        }
    }
}
