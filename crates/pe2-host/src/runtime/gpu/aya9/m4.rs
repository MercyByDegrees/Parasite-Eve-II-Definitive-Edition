// Quarter-resolution metadata in the same source coordinates as the M4A1's
// 256 x 64, 4-bit PSX texture page. Each byte holds the exact-match bits
// for Hammer, Bayonet, Grenade, Pyke, Javelin, respectively.
#[cfg(pe2_local_models)]
pub const MASK: &[u8; 256 * 64] = include_bytes!(concat!(env!("PE2_MODEL_DIR"), "/aya9/m4mask.bin"));
pub const TEXTURE_KEY: (u64, u64) = (0x9f63ee22cfd39182, 0x2ddd40ce768cbdf9);

// Call only for the controlled actor's weapon model (one part) and
// tpage 7/27, CLUT 0x3cc0. The standalone launcher projectile is excluded.
// Base, +1 and +2 share all model bytes relevant here. A zero mask bit
// means the whole atlas matches, None means use stock.
pub fn variant_bit(source: u32, half_bytes: u32) -> Option<u32> {
    match (source, half_bytes) {
        (0x8011dec4, 2940) => Some(0),
        (0x8011f778, 3564) => Some(1),
        (0x8011e9fc, 3256) => Some(2),
        (0x8011ea2c, 3356) => Some(4),
        (0x8011f56c, 3668) => Some(8),
        (0x8012071c, 3668) => Some(16),
        _ => None,
    }
}

#[cfg(all(test, pe2_local_models))]
mod tests {
    use super::*;
    #[test]
    fn original_palette_match_counts() {
        for (i, expected) in [11242, 15474, 11909, 11032, 10817].into_iter().enumerate() {
            assert_eq!(MASK.iter().filter(|&&v| v & (1 << i) != 0).count(), expected);
        }
        assert!(MASK.iter().all(|&v| v < 32));
    }
    #[test]
    fn bayonet_and_unrelated_packets() {
        let bayonet = variant_bit(0x8011e9fc, 3256).unwrap() as u8;
        assert_eq!(bayonet, 2);
        assert_eq!(MASK[55 * 256 + 240] & bayonet, 0);
        assert_ne!(MASK[20 * 256 + 60] & bayonet, 0);
        assert_eq!(variant_bit(0x8011e9fc, 3255), None);
        assert_eq!(variant_bit(0x8012e1fc, 312), None);
        assert_eq!(variant_bit(0x8011ace8, 21504), None);
    }
}
