// Quarter-resolution metadata in the same source coordinates as the M4A1's
// 256 x 64, 4-bit PSX texture page. Each byte holds the exact-match bits
// for Hammer, Bayonet, Grenade, Pyke, Javelin, respectively.
pub fn mask() -> Option<&'static [u8; 256 * 64]> {
    super::pack::mask()
}
pub const TEXTURE_KEY: (u64, u64) = (0x9f63ee22cfd39182, 0x2ddd40ce768cbdf9);

// Only after weapons::identify has verified the held model. Base, +1
// and +2 all resolve to the base slot, which needs no mask.
pub fn mask_bit(slot: u32) -> Option<u32> {
    match slot {
        16 => Some(0),
        25..=29 => Some(1 << (slot - 25)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg_attr(not(pe2_local_models), ignore = "requires models/aya.bin in PE2_HOME")]
    fn original_palette_match_counts() {
        let bits = mask().expect("M4 mask");
        for (i, expected) in [11242, 15474, 11909, 11032, 10817].into_iter().enumerate() {
            assert_eq!(bits.iter().filter(|&&v| v & (1 << i) != 0).count(), expected);
        }
        assert!(bits.iter().all(|&v| v < 32));
    }
    #[test]
    #[cfg_attr(not(pe2_local_models), ignore = "requires models/aya.bin in PE2_HOME")]
    fn bayonet_mask() {
        let bits = mask().expect("M4 mask");
        let bayonet = mask_bit(26).unwrap() as u8;
        assert_eq!(bayonet, 2);
        assert_eq!(bits[55 * 256 + 240] & bayonet, 0);
        assert_ne!(bits[20 * 256 + 60] & bayonet, 0);
    }
}
