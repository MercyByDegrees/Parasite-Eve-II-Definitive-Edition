pub(super) fn crc(header: u8, bytes: &[u8]) -> u32 {
    // Table stays in the binary. Verify full Bluetooth inputs without allocating per frame.
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut word = i as u32;
            let mut bits = 8;
            while bits > 0 {
                word = (word >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(word & 1));
                bits -= 1;
            }
            table[i] = word;
            i += 1;
        }
        table
    };
    let mut v = !0u32;
    for b in std::iter::once(header).chain(bytes.iter().copied()) {
        v = (v >> 8) ^ TABLE[((v as u8) ^ b) as usize];
    }
    !v
}
