//! Local replay of the Brahman view 3 GPU dump. Run alone as the renderer is global.
use crate::{mods, runtime::gpu};
use std::path::PathBuf;
#[test]
#[ignore = "needs PE2_BRAHMAN_CAPTURE, DISC_ROOT, GPU and Creature Test data"]
fn replay_brahman_view3() {
    let dir = PathBuf::from(std::env::var_os("PE2_BRAHMAN_CAPTURE").unwrap());
    let root = PathBuf::from(std::env::var_os("DISC_ROOT").unwrap());
    let discs = [1, 2].map(|d| root.join(format!("Parasite Eve II (USA) (Disc {d}).chd")));
    mods::start(&discs);
    for _ in 0..600 {
        if mods::sheets::catalog().is_some_and(|(_, c)| c.complete) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let (_, catalog) = mods::sheets::catalog().unwrap();
    assert!(catalog.complete);
    let raw = std::fs::read(dir.join("pe2-vram-before.bin")).unwrap();
    assert_eq!(raw.len(), 1024 * 512 * 2);
    let list = std::fs::read_to_string(dir.join("pe2-gpudump.txt")).unwrap();
    // Optional Field Test capture. Restore only the known held M950 packet
    // addresses so the other packets still exercise the original replay path.
    let m950 = std::env::var_os("PE2_WEAPON_FIXTURES").is_some();
    let mut addresses = Vec::new();
    let packets: Vec<Vec<u32>> = list
        .lines()
        .filter_map(|l| {
            let tail = l.split_once(" words [")?.1;
            let address = if m950 && l.contains("clut (0,243)") {
                let addr = l.split_once("pkt 0x").unwrap().1.split_whitespace().next().unwrap();
                u32::from_str_radix(addr, 16).unwrap()
            } else { 0 };
            addresses.push(address);
            Some(tail.split_once(']').unwrap().0.split(", ").map(|w| u32::from_str_radix(w, 16).unwrap()).collect())
        })
        .collect();
    if m950 {
        assert_eq!(addresses.iter().filter(|&&a| a != 0).count(), 16);
        gpu::aya::pc_aya_weapon(0x801bcf10, 3232, 3, 0x8011da9c);
    }
    gpu::start();
    let mut guard = gpu::GPU.lock().unwrap();
    let g = guard.as_mut().unwrap();
    g.state.area_x2 = 319;
    g.state.area_y1 = 272;
    g.state.area_y2 = 511;
    g.state.offset_x = 160;
    g.state.offset_y = 392;
    for (dst, v) in g.vram.pixels.iter_mut().zip(raw.chunks_exact(2)) {
        *dst = u16::from_le_bytes([v[0], v[1]]);
    }
    g.hw.after_cpu_write(0, 0, 1024, 512);
    for y in [0, 256] {
        for x in (320..1024).step_by(64) {
            let mut col = vec![0; 64 * 256];
            g.vram.read_rect(x, y, 64, 256, &mut col);
            g.hw.tracker.upload(x, y, 64, 256, &col);
        }
    }
    // Restore upload provenance for the HUD fonts, which have overlapping palette writes.
    for s in &catalog.sheets {
        if s.origin.starts_with("stage0/file1/") {
            g.hw.tracker.upload(s.place.0 as i32, s.place.1 as i32, 64, s.rows.len() as i32, s.rows.as_flattened());
        }
    }
    mods::backgrounds::prepare_view(0xacae6923839f1474, "view3 test");
    g.hw.flush(&g.vram);
    g.hw.take_frame();
    let s = g.hw.scale as u32;
    let region = (0, 272 * s, 320 * s, 240 * s);
    eprintln!("replaying {} packets at {s}x", packets.len());
    let mut interp = gpu::interp::Interp::default();
    for pass in 0..7 {
        g.hw.keep_before(region);
        g.hw.keep_vram();
        let start = std::time::Instant::now();
        for (i, packet) in packets.iter().enumerate() {
            if pass == 5 && i == packets.len() / 2 {
                eprintln!("forcing mid-frame reset");
                g.hw.flush(&g.vram);
                g.hw.atlas.clear();
            }
            g.cur_packet = addresses[i];
            g.command(packet);
        }
        g.cur_packet = 0;
        if m950 && pass != 5 {
            let Some(gpu::aya::Material::Weapon(id)) = gpu::aya::weapon(0x801bcf10) else {
                panic!("M950 packet was not recognized");
            };
            assert!(g.hw.atlas.index(gpu::aya::weapons::atlas_key(id)).is_some());
        }
        g.hw.flush(&g.vram);
        let mut frame = g.hw.take_frame();
        let elapsed = start.elapsed();
        assert_eq!(g.hw.replay_safe(&frame), pass != 5);
        assert_eq!(g.hw.atlas.generation, u64::from(pass >= 5));
        // Dumps lack the game's vertex IDs. Give one stationary vertex a stable key
        // to exercise the actual two-blank scheduler, including reset and recovery.
        *frame.iter_mut().flat_map(|c| &mut c.keys).next().unwrap() = 1;
        interp.blank();
        interp.blank();
        let drawn = interp.new_frame(&mut g.hw, &frame, Some(region), region, false, std::time::Instant::now());
        assert_eq!(drawn, pass != 0 && pass != 5);
        assert_eq!(interp.take_pending().is_some(), drawn);
        if pass == 5 {
            eprintln!("mid-frame reset skipped unsafe replay");
            continue;
        }
        if pass == 0 {
            g.hw.draw_between(&frame, &Default::default(), [0., 0.], 1., 256.);
        }
        let a = gpu::read_card_region(&g.hw.target, region).unwrap();
        let b = gpu::read_card_region(g.hw.between.as_ref().unwrap(), region).unwrap();
        let mismatch = a.chunks_exact(3).zip(b.chunks_exact(3)).filter(|(a, b)| a != b).count();
        eprintln!("capture pass={pass} direct={elapsed:?} mismatched_pixels={mismatch}");
        assert_eq!(mismatch, 0);
        if pass == 6 {
            eprintln!("interpolation resumed");
        }
    }
    if m950 {
        gpu::aya::pc_aya_weapon(0, 0, 0, 0);
    }
}
