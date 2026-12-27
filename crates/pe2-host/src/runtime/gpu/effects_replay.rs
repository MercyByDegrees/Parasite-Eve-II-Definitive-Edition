//! Run alone, the GPU and F6 switch are process-wide. The local fixture contains
//! disc pixels and synthetic FT4 packets with the game's UVs and palettes.
use crate::runtime::gpu;
use std::path::PathBuf;

#[test]
#[ignore = "needs PE2_FX_FIXTURES, PE2_HOME with effects/field.bin, PE2_SCALE>=2 and a GPU"]
fn replay_battle_effects() {
    let dir = PathBuf::from(std::env::var_os("PE2_FX_FIXTURES").unwrap());
    let draws = std::fs::read_to_string(dir.join("draws.tsv")).unwrap();
    // One 80x80 tile per case. The final row includes all three exclusion paths.
    let cases = [
        ("muzzle core", 1), ("grenade explosion", 1), ("pyro and combustion puffs", 1), ("combustion large flame", 1),
        ("plasma energyball energyshot hypervelocity", 1), ("inferno and pyro cone", 1), ("javelin launch", 1),
        ("smoke and thrown sparks", 1), ("smoke", 2), ("smoke", 0), ("shadow", 2), ("bouncing spark", 1),
    ];
    let mut packets = Vec::new();
    for (i, &(name, blend)) in cases.iter().enumerate() {
        let row = draws.lines().skip(1).find(|line| {
            let mut cells = line.split('\t');
            cells.next() == Some(name) && cells.nth(7).unwrap().parse::<u32>().unwrap() == blend
        }).unwrap_or_else(|| panic!("missing {name}, blend {blend}"));
        let mut packet: Vec<u32> = row.rsplit('\t').next().unwrap().split_ascii_whitespace()
            .map(|word| u32::from_str_radix(word, 16).unwrap()).collect();
        assert_eq!(packet.len(), 9);
        let x = (i % 4 * 80 + 4) as u32;
        let y = (i / 4 * 80 + 4) as u32;
        for k in 0..4 {
            packet[1 + 2 * k] = (x + (k as u32 & 1) * 72) | ((y + (k as u32 >> 1) * 72) << 16);
        }
        packets.push(packet);
    }

    assert!(gpu::scale() >= 2, "use PE2_SCALE=4");
    gpu::start();
    let mut guard = gpu::GPU.lock().unwrap();
    let g = guard.as_mut().unwrap();
    g.state.area_x2 = 319;
    g.state.area_y2 = 239;
    let scale = g.hw.scale as u32;
    let initial = gpu::aya::enabled();
    if initial {
        gpu::aya::toggle();
    }
    // Load only once, while disabled, through the normal image transfer path.
    for x in [512, 576, 640] {
        let raw = std::fs::read(dir.join(format!("page{x}.bin"))).unwrap();
        assert_eq!(raw.len(), 64 * 256 * 2);
        for (i, piece) in raw.chunks_exact(64 * 32 * 2).enumerate() {
            g.load_image(x, i as i32 * 32, 64, 32, piece.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])));
        }
    }
    let palette = std::fs::read(dir.join("clut.bin")).unwrap();
    assert_eq!(palette.len(), 320 * 5 * 2);
    g.load_image(0, 265, 320, 5, palette.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])));

    let mut draw = || {
        // Mid-grey makes a subtractive effect visible too.
        g.command(&[0x02404040, 0, 320 | (240 << 16)]);
        for packet in &packets {
            assert_eq!(g.command(packet), packet.len());
        }
        g.hw.flush(&g.vram);
        gpu::read_card_region(&g.hw.target, (0, 0, 320 * scale, 240 * scale)).unwrap()
    };
    let native = draw();
    gpu::aya::toggle();
    let hd = draw();
    gpu::aya::toggle();
    let restored = draw();
    if initial {
        gpu::aya::toggle();
    }
    assert!(native == restored, "F6 failed to restore the native frame");
    let mut changes = [0usize; 12];
    let mut visible = [0usize; 12];
    let side = 80 * scale as usize;
    for (i, (a, b)) in native.chunks_exact(3).zip(hd.chunks_exact(3)).enumerate() {
        let tile = (i / (4 * side) / side) * 4 + i % (4 * side) / side;
        changes[tile] += usize::from(a != b);
        visible[tile] += usize::from(a != &native[..3]);
    }
    for (i, (name, blend)) in cases.iter().enumerate() {
        eprintln!("{name} blend {blend}, visible {}, changed {}", visible[i], changes[i]);
        assert!(visible[i] > 0, "{name} did not draw");
        let enhanced = *blend != 0 && !matches!(*name, "shadow" | "bouncing spark");
        assert_eq!(changes[i] > 0, enhanced, "{name}, blend {blend}");
    }
}
