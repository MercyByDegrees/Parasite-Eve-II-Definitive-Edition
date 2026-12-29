//! NPC and enemy texture identification by the palette and eight 64-word
//! strips actually in VRAM. IDs are stable in first-seen manifest order.
use super::{DrawState, PIECES, Shading, Tracker, Vram};

struct Page {
    name: &'static str,
    palette: u64,
    parts: [u64; 8],
}

pub(crate) const COUNT: usize = PAGES.len();

pub(crate) fn name(id: u16) -> Option<&'static str> {
    PAGES.get(id as usize).map(|page| page.name)
}

type Match = Option<(u16, bool)>;

#[derive(Clone, Copy, Default)]
struct Entry {
    palette: u64,
    matched: Match,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: [Entry; 32],
    // One bit per 64-word by 256-row page, including cached misses.
    valid: u32,
    // Exact copied page identities at x=384,448,512,576 in the lower VRAM half.
    // Never mark a copy as an upload in the general texture or font trackers.
    repaint: [Option<u16>; 4],
}

impl Cache {
    pub(super) fn invalidate(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        if x < 0 || y < 0 || x.saturating_add(w) > 1024 || y.saturating_add(h) > 512 {
            self.valid = 0;
            self.repaint = [None; 4];
            return;
        }
        let cols = u32::from(super::column_bits(x / 64, (x + w - 1) / 64));
        if y < 256 {
            self.valid &= !cols;
        }
        if y + h > 256 {
            self.valid &= !(cols << 16);
            for (i, id) in self.repaint.iter_mut().enumerate() {
                if cols & (1 << (i + 6)) != 0 {
                    *id = None;
                }
            }
        }
    }
}

// The same palette can be used with different pictures. A full match is
// unique by construction. Never choose among competing partial matches.
fn identify(parts: &[Option<u64>; 8], candidates: &[u16], pages: &[Page]) -> Match {
    let mut possible = None;
    let mut ambiguous = false;
    for &id in candidates {
        let expected = &pages[id as usize].parts;
        let matched = expected
            .iter()
            .zip(parts)
            .filter(|(a, b)| Some(**a) == **b)
            .count();
        if matched == 8 {
            return Some((id, true));
        }
        if matched >= 6 {
            ambiguous |= possible.is_some();
            possible = Some((id, false));
        }
    }
    if ambiguous { None } else { possible }
}

impl Tracker {
    /// Hash the complete resulting page. Its CLUT may arrive separately,
    /// so only store the indexed identity, with the normal draw-time CLUT check.
    pub(crate) fn record_boss_repaint(&mut self, vram: &Vram, x: i32) {
        let expected = match x {
            384 => "eve-4220113-p1.png",
            448 => "brahman-503500-p5.png",
            576 => "brahman-503500-p6.png",
            _ => return,
        };
        let col = x as usize / 64;
        self.npc.valid &= !(1 << (16 + col));
        let parts: [u64; 8] = std::array::from_fn(|k| {
            let y = 256 + k as i32 * 32;
            let words = (y..y + 32).flat_map(|r| (x..x + 64).map(move |c| vram.get(c, r)));
            super::sheets::piece_hash(words, 0)
        });
        self.npc.repaint[col - 6] =
            PAGES.iter().position(|p| p.name == expected && p.parts == parts).map(|i| i as u16);
    }

    #[cfg(test)]
    fn npc_sheet(&mut self, vram: &Vram, st: &DrawState, sh: &Shading) -> Match {
        self.actor_sheet(vram, st, sh, || true)
    }

    // A missing upload record is not proof that the game changed the page.
    // Only recheck Aya's player slots, on a cache miss, against live VRAM.
    pub(crate) fn actor_sheet(
        &mut self, vram: &Vram, st: &DrawState, sh: &Shading, current: impl FnOnce() -> bool,
    ) -> Match {
        if st.tex_depth != 1
            || st.tex_disable
            || !sh.textured
            || !sh.gouraud
            || sh.raw_texture
            || st.win_mask_x != 0
            || st.win_mask_y != 0
            || st.tex_x & 63 != 0
            || !(0..=960).contains(&st.tex_x)
            || !matches!(st.tex_y, 0 | 256)
            || !(0..=768).contains(&sh.clut_x)
            || !(0..512).contains(&sh.clut_y)
        {
            return None;
        }
        let (u0, v0, u1, v1) = sh.uv_limits?;
        if u0 < 0 || u0 > u1 || u1 > 127 || v0 < 0 || v0 > v1 || v1 > 255 {
            return None;
        }
        let col = st.tex_x as usize / 64;
        let top = st.tex_y as usize;
        let slot = col + top / 256 * 16;
        // Tracker::write invalidates palettes even when the CLUT is outside
        // this page, so a palette-only change also triggers a new lookup.
        let palette = self.palette(vram, sh.clut_x, sh.clut_y, 256);
        let entry = self.npc.entries[slot];
        if self.npc.valid & (1 << slot) != 0 && entry.palette == palette {
            return entry.matched;
        }
        let mut matched = self.identify_actor_page(col, top, palette);
        if !matches!(matched, Some((_, true)))
            && matches!((st.tex_x, st.tex_y, sh.clut_x, sh.clut_y), (768, 256, 0, 245) | (832, 256, 0, 246))
        {
            // GPU-only changes can leave the CPU mirror stale. Do not cache a
            // failed attempt before a later readback can supply the real data.
            if !current() {
                return matched;
            }
            if let Some(id) = restored_player_page(vram, st.tex_x, palette) {
                matched = Some((id, true));
            }
        }
        self.npc.entries[slot] = Entry { palette, matched };
        self.npc.valid |= 1 << slot;
        matched
    }

    fn identify_actor_page(&self, col: usize, top: usize, palette: u64) -> Match {
        let first = BY_PALETTE.partition_point(|&id| PAGES[id as usize].palette < palette);
        let ids = &BY_PALETTE[first..];
        let n = ids
            .iter()
            .take_while(|&&id| PAGES[id as usize].palette == palette)
            .count();
        if n == 0 {
            return None;
        }
        if top == 256 && (6..=9).contains(&col)
            && let Some(id) = self.npc.repaint[col - 6]
        {
            let parts = &PAGES[id as usize].parts;
            return ids[..n].iter().copied().find(|&i| &PAGES[i as usize].parts == parts).map(|i| (i, true));
        }
        let start = col * PIECES as usize + top / 32;
        let parts = std::array::from_fn(|k| {
            let piece = self.pieces[start + k]?;
            let y = top + k * 32;
            self.loaded[y..y + 32]
                .iter()
                .all(|bits| bits & (1 << col) != 0)
                .then_some(piece.hash)
        });
        identify(&parts, &ids[..n], PAGES)
    }
}

// A camera cut can invalidate a strip and then restore the same pixels
// without a complete aligned upload. Check the palette and every indexed
// strip, leaving the shared upload history and other actors untouched.
fn restored_player_page(vram: &Vram, x: i32, palette: u64) -> Option<u16> {
    let first = BY_PALETTE.partition_point(|&id| PAGES[id as usize].palette < palette);
    BY_PALETTE[first..].iter().copied()
        .take_while(|&id| PAGES[id as usize].palette == palette)
        .find(|&id| {
            let page = &PAGES[id as usize];
            (page.name.starts_with("aya-") || page.name.starts_with("aya_casual-"))
                && page.parts.iter().enumerate().all(|(i, &expected)| {
                    let y = 256 + i as i32 * 32;
                    let words = (y..y + 32).flat_map(|r| (x..x + 64).map(move |c| vram.get(c, r)));
                    super::sheets::piece_hash(words, 0) == expected
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_index_covers_catalog_once_and_in_order() {
        let mut seen = vec![false; COUNT];
        let mut palette = 0;
        let mut signatures = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for &id in BY_PALETTE {
            let page = &PAGES[id as usize];
            assert!(!seen[id as usize]);
            seen[id as usize] = true;
            assert!(page.palette >= palette);
            palette = page.palette;
            assert!(signatures.insert((palette, page.parts)));
            assert!(page.name.ends_with(".png") && names.insert(page.name));
        }
        assert!(seen.into_iter().all(|s| s));
    }

    #[test]
    fn exact_match_beats_partial_and_ambiguous_partials_are_rejected() {
        let pages = [
            Page {
                name: "first",
                palette: 7,
                parts: [0, 1, 2, 3, 4, 5, 6, 7],
            },
            Page {
                name: "second",
                palette: 7,
                parts: [0, 1, 2, 3, 4, 5, 8, 9],
            },
        ];
        let mut parts = pages[1].parts.map(Some);
        assert_eq!(identify(&parts, &[0, 1], &pages), Some((1, true)));
        assert_eq!(identify(&parts, &[1, 0], &pages), Some((1, true)));
        parts[7] = None;
        assert_eq!(identify(&parts, &[0, 1], &pages), None);
        assert_eq!(identify(&parts, &[1], &pages), Some((1, false)));
        parts[6] = None;
        parts[5] = None;
        assert_eq!(identify(&parts, &[0, 1], &pages), None);
    }

    #[test]
    #[ignore = "requires a Dryfield jacket capture via PE2_AYA_VRAM"]
    fn restored_aya_after_camera_cut() {
        let raw = std::fs::read(std::env::var_os("PE2_AYA_VRAM").unwrap()).unwrap();
        assert_eq!(raw.len(), 1024 * 512 * 2);
        let mut v = Vram::default();
        let mut t = Tracker::default();
        let words: Vec<_> = raw.chunks_exact(2).map(|w| u16::from_le_bytes([w[0], w[1]])).collect();
        v.write_rect(0, 0, 1024, 512, &words);
        for i in 0..2 {
            let x = 768 + 64 * i;
            let cy = 245 + i;
            let st = DrawState { tex_depth: 1, tex_x: x, tex_y: 256, ..Default::default() };
            let sh = Shading {
                textured: true, raw_texture: false, gouraud: true, semi_transparent: false,
                clut_x: 0, clut_y: cy, uv_limits: Some((0, 0, 127, 255)),
            };
            let expected = format!("aya-605300-p{i}.png");
            let id = PAGES.iter().position(|p| p.name == expected).unwrap() as u16;
            let pixels: Vec<_> = (256..512).flat_map(|y| {
                let start = (y * 1024 + x) as usize;
                words[start..start + 64].iter().copied()
            }).collect();
            t.write(x, 256, 64, 256);
            t.upload(x, 256, 64, 256, &pixels);
            assert_eq!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
            let (u, y) = (x + 3, 303);
            let original = v.get(u, y);
            t.write(u, y, 1, 1);
            // This was the native-detail fallback despite intact pixels.
            let palette = t.palette(&v, 0, cy, 256);
            assert_eq!(t.identify_actor_page(x as usize / 64, 256, palette), Some((id, false)));
            assert_eq!(t.actor_sheet(&v, &st, &sh, || false), Some((id, false)));
            assert_eq!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
            assert_eq!(t.actor_sheet(&v, &st, &sh, || panic!("not cached")), Some((id, true)));
            t.write(u, y, 1, 1);
            v.set(u, y, original ^ 1);
            assert_eq!(t.npc_sheet(&v, &st, &sh), Some((id, false)));
            t.write(u, y, 1, 1);
            v.set(u, y, original);
            assert_eq!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
            let color = v.get(1, cy);
            t.write(1, cy, 1, 1);
            v.set(1, cy, color ^ 1);
            assert_ne!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
            t.write(1, cy, 1, 1);
            v.set(1, cy, color);
            t.write(x, 256, 64, 256);
            assert_eq!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
        }
    }

    #[test]
    fn writes_invalidate_overlapping_slots() {
        let mut cache = Cache {
            valid: u32::MAX,
            ..Default::default()
        };
        cache.invalidate(63, 255, 2, 2);
        assert_eq!(cache.valid, !0x0003_0003);
        cache.invalidate(960, 256, 64, 256);
        assert_eq!(cache.valid, !0x8003_0003);
        cache.invalidate(1000, 0, 64, 1);
        assert_eq!(cache.valid, 0);
    }

    #[test]
    #[ignore = "requires local fixtures in PE2_NPC_FIXTURES"]
    fn replays_local_actor_sheets() {
        // Each record is u16 little-endian ID, 32768 indexed bytes and 512
        // palette bytes. A complete catalog replay exercises every ID.
        let data = std::fs::read(std::env::var_os("PE2_NPC_FIXTURES").unwrap()).unwrap();
        let mut t = Tracker::default();
        let mut v = Vram::default();
        let mut seen = vec![false; COUNT];
        let mut count = 0;
        let mut by_pixels = std::collections::HashMap::<[u64; 8], (u16, Vec<u16>)>::new();
        let mut swaps = 0;
        let mut records = data.chunks_exact(2 + 32768 + 512);
        for f in records.by_ref() {
            let id = u16::from_le_bytes([f[0], f[1]]);
            seen[id as usize] = true;
            let words: Vec<u16> = f[2..]
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            let (pixels, pal) = words.split_at(16384);
            let sh = Shading {
                textured: true,
                raw_texture: false,
                gouraud: true,
                semi_transparent: false,
                clut_x: 0,
                clut_y: 249,
                uv_limits: Some((0, 0, 127, 255)),
            };
            for (x, y) in [(384, 256), (448, 256), (960, 256), (832, 0)] {
                let st = DrawState {
                    tex_depth: 1,
                    tex_x: x,
                    tex_y: y,
                    ..Default::default()
                };
                t.write(0, 249, 256, 1);
                v.write_rect(0, 249, 256, 1, pal);
                t.upload(0, 249, 256, 1, pal);
                t.write(x, y, 64, 256);
                assert_eq!(t.npc_sheet(&v, &st, &sh), None);
                for (i, strip) in pixels.chunks_exact(2048).enumerate() {
                    let r = y + i as i32 * 32;
                    t.write(x, r, 64, 32);
                    v.write_rect(x, r, 64, 32, strip);
                    t.upload(x, r, 64, 32, strip);
                }
                assert_eq!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
                assert_eq!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
                assert_eq!(
                    t.npc_sheet(&v, &DrawState { tex_depth: 0, ..st }, &sh),
                    None
                );
                assert_eq!(
                    t.npc_sheet(
                        &v,
                        &DrawState {
                            win_mask_x: 1,
                            ..st
                        },
                        &sh
                    ),
                    None
                );
                assert_eq!(
                    t.npc_sheet(
                        &v,
                        &st,
                        &Shading {
                            raw_texture: true,
                            ..sh
                        }
                    ),
                    None
                );
                assert_eq!(
                    t.npc_sheet(
                        &v,
                        &st,
                        &Shading {
                            gouraud: false,
                            ..sh
                        }
                    ),
                    None
                );
                assert_eq!(
                    t.npc_sheet(
                        &v,
                        &st,
                        &Shading {
                            uv_limits: Some((0, 0, 128, 255)),
                            ..sh
                        }
                    ),
                    None
                );
                // A palette switch can swap actors without reloading the indexed page.
                if let Some((other, other_pal)) = by_pixels.get(&PAGES[id as usize].parts) {
                    if *other != id {
                        t.write(0, 246, 256, 1);
                        v.write_rect(0, 246, 256, 1, other_pal);
                        t.upload(0, 246, 256, 1, other_pal);
                        let alt = Shading { clut_y: 246, ..sh };
                        for _ in 0..4 {
                            assert_eq!(t.npc_sheet(&v, &st, &alt), Some((*other, true)));
                            assert_eq!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
                        }
                        t.write(0, 249, 256, 1);
                        v.write_rect(0, 249, 256, 1, &other_pal[..]);
                        t.upload(0, 249, 256, 1, &other_pal[..]);
                        assert_eq!(t.npc_sheet(&v, &st, &sh), Some((*other, true)));
                        t.write(0, 249, 256, 1);
                        v.write_rect(0, 249, 256, 1, pal);
                        t.upload(0, 249, 256, 1, pal);
                        assert_eq!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
                        swaps += 1;
                    }
                }
                t.write(244, 249, 1, 1);
                v.set(244, 249, pal[244] ^ 1);
                assert_ne!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
                t.write(244, 249, 1, 1);
                v.set(244, 249, pal[244]);
                assert_eq!(t.npc_sheet(&v, &st, &sh), Some((id, true)));
                for i in 0..3 {
                    let r = y + 32 * i + 2;
                    t.write(x + 2, r, 4, 4);
                    t.upload(x + 2, r, 4, 4, &[0; 16]);
                    let matched = t.npc_sheet(&v, &st, &sh);
                    assert!(matched.is_none() || (i < 2 && matched == Some((id, false))));
                }
                count += 1;
            }
            by_pixels.insert(PAGES[id as usize].parts, (id, pal.to_vec()));
        }
        assert!(records.remainder().is_empty());
        assert!(seen.into_iter().all(|v| v));
        eprintln!("verified {count} relocated page uploads and {swaps} CLUT-only swaps");
    }
}

// Local actor pages in manifest order. Generated by cast12/matcher/generate.py.
#[rustfmt::skip]
static PAGES: &[Page] = &[
    Page {
        name: "pierce-109300-p0.png",
        palette: 0x5091e6d6f8fea828,
        parts: [
            0xe3650810a6a2f0c7, 0xe785d546a48acee1, 0xb975cf4fa6f13530, 0xd56e68046ccbfa11,
            0x132e60f61a356846, 0x08a71cb839dbd051, 0x93f0a9e86f1ad14f, 0x5bf9c20491071050,
        ],
    },
    Page {
        name: "pierce-109300-p1.png",
        palette: 0xe703c25523bc315e,
        parts: [
            0xdac8a47f98f2dc51, 0xfb36f10ae4c9544d, 0x7caf4f53b3a8fb42, 0xa238fc781b49ad7d,
            0x87a77b43b8cf4c85, 0x0086013a87bc6c9a, 0xa44a739818152134, 0xcd85f4a14df8a524,
        ],
    },
    Page {
        name: "rupert-109400-p0.png",
        palette: 0x0c850a68f732750c,
        parts: [
            0x0234caafcc0e55c2, 0x717f26e09cce974e, 0x4b9f7dcfef4cc18e, 0x14cb6d095ce22f49,
            0xf517f43bcaa14663, 0xb6eda79afcbdd785, 0xc4b24821fbb9d797, 0x99c3b834a5b5e406,
        ],
    },
    Page {
        name: "rupert-109400-p1.png",
        palette: 0xe9d347fa272e7d4a,
        parts: [
            0xe18d0d88efd07cfd, 0xe133121d78c0a769, 0x19d9a603afa735db, 0x5a5e4ebfd1b773ae,
            0xb6e15a8693cc3c1d, 0xeebeae857b9f4fdc, 0x3a54467030f9421b, 0x77105839bc42dff5,
        ],
    },
    Page {
        name: "swat_member_2-110300-p0.png",
        palette: 0x6968cc87a956c63d,
        parts: [
            0x51ad591ae86af9b6, 0x5365fad49498d012, 0xac95f0f88991aca2, 0x57cd0a4baeeb8c6f,
            0x6c865a6c0f8adf5d, 0x4bd5dadf6955dfd1, 0x943454523a97277c, 0xedfef0ecfff963fd,
        ],
    },
    Page {
        name: "swat_member_2-110300-p1.png",
        palette: 0xacd422f2b21d8b80,
        parts: [
            0xdb1d7944f8e919ac, 0x6bdec1bbbb9b0ed3, 0xfe9f27b4050071a4, 0x06c43f508c92317d,
            0x591533eb20f98e57, 0x7666023c4d39de3a, 0x5bc8cddff6680f27, 0x8199e78ecdb08543,
        ],
    },
    Page {
        name: "rupert-113000-p0.png",
        palette: 0x0911675e08bd3af0,
        parts: [
            0x1e2bafdf8a5b6032, 0x12cacf2be88c2934, 0x27761df29d154431, 0xe2557b4352e3c4c7,
            0xea3c7f18bd6fdd21, 0x277db95ae48fbad7, 0xcf8b36f0e7871dc2, 0xab5b50e38cf3d5f1,
        ],
    },
    Page {
        name: "rupert-113000-p1.png",
        palette: 0x9d225bf99aa470f5,
        parts: [
            0xdcaf09c24bfebdca, 0x94e634bb201638ba, 0x7ea595884bd6e6cd, 0x8875b9cd1897f9a3,
            0xadafd6ee80738cc8, 0x7e3ce194388d907d, 0x1f036a596f1226e3, 0xb1318c63517b0d3b,
        ],
    },
    Page {
        name: "gary-120300-p0.png",
        palette: 0xe377b059fbd15721,
        parts: [
            0xed600d53029bdfac, 0x7039d5aaaa81b15e, 0x0906cc237b241849, 0x7a4fd4b8607e9cf5,
            0x7347d50396017dce, 0x848a7b1e861a6631, 0xf0f29e050af3a2bb, 0xaaf4882d338bec54,
        ],
    },
    Page {
        name: "gary-120300-p1.png",
        palette: 0xb158516f9be63267,
        parts: [
            0xc24e57d321b009d1, 0xe58eb38560385ebb, 0x1056c04232eeee94, 0x144dc6888260c94d,
            0x581190c5112c330f, 0x8b646f62f9c86d19, 0x439e0e1fae722d90, 0x4b3fd534198a1b90,
        ],
    },
    Page {
        name: "kyle-120400-p0.png",
        palette: 0x88f302433437a236,
        parts: [
            0x0ad0389f976df42e, 0x9da826c11713b642, 0xe00a4abc6a50e9ed, 0xbf8d7e80ff029ec0,
            0xd349ca6e8c188ef4, 0x3de786385be485c3, 0xf58a4680d0e234e8, 0xa3d1c0bc1ab72d44,
        ],
    },
    Page {
        name: "kyle-120400-p1.png",
        palette: 0x68d6d26ca833417f,
        parts: [
            0x502bbbb59547e960, 0x859f560532d4f12a, 0x90540c9c5bd6d47e, 0xf2cd44c9c8cb2422,
            0x629b4c7aa39eb45e, 0x336446776ffc9365, 0x83f13ee8f2b181a4, 0xa2bcec7796209e0c,
        ],
    },
    Page {
        name: "eve-121300-p0.png",
        palette: 0x245219e28f772217,
        parts: [
            0x082682d2c9a706bf, 0x260571d05b096372, 0x647c480cb112e683, 0x82ca9bb262083eac,
            0xcfa904be9bd2a329, 0xdb669e0ddfc48ec3, 0x9c22f0475a2c32d9, 0xbb4365472404aa07,
        ],
    },
    Page {
        name: "eve-121300-p1.png",
        palette: 0x8c14a6c210c81379,
        parts: [
            0x88c1e0f7babf7177, 0x3067edf5e8744c63, 0xecf6fb197a2efcd9, 0xdc6699db73c87f6e,
            0xb73c1e42283fe481, 0x7375ddab401cdeaa, 0x55d2aa70784090c0, 0x8444c31f56742895,
        ],
    },
    Page {
        name: "eve-141000-p0.png",
        palette: 0x035c797aea4ca70b,
        parts: [
            0x55052216f165d535, 0xf2bc057ba0446b82, 0xec163b03901ff753, 0xa06c20d7f451b76d,
            0xf23bb810db465fb1, 0xa195725a4c393b14, 0x27fd9d0b1723a380, 0x6c0dafc3244f9f10,
        ],
    },
    Page {
        name: "eve-141000-p1.png",
        palette: 0xf3fc01ee2b396d0a,
        parts: [
            0x5027f5ee605627ee, 0x56f94b691ea2813a, 0xd2c3c76c1a1376cb, 0x223d23d7688146e4,
            0xdb63f4cab36a69a7, 0x51d2dca4ea936493, 0xf846b5d1c47e3335, 0x3f3f4adda32d0647,
        ],
    },
    Page {
        name: "president-143900-p0.png",
        palette: 0xe39e982c58e3dbe7,
        parts: [
            0x372eb64b1c050d73, 0xcc0b7de837a1301e, 0x4975d7d7dd6a6622, 0xd1594d0d45649765,
            0xa393abab71b46345, 0x00906cb324173e15, 0x33463f1b7c3f7f64, 0x29db4035f3b3b8d2,
        ],
    },
    Page {
        name: "president-143900-p1.png",
        palette: 0xdb6aabfa6df4de91,
        parts: [
            0x221383ca41758b00, 0xa304727fa540eb70, 0x607722a949f696ea, 0x21a9ba1a9a30bf40,
            0x9279b754ce847b4f, 0x44678174fa8f57c2, 0x7fe894a4241fa44a, 0x2ce7021760b3b5ce,
        ],
    },
    Page {
        name: "pierce-146300-p0.png",
        palette: 0x25cfa7288ed4eb20,
        parts: [
            0x881f9f27f1ace453, 0x0a364cf825b17251, 0x74b962488a29463d, 0x21cc2cc83b026a4f,
            0x56f5150ddc015ddd, 0xe5f7ef10bdfbaef4, 0xe422996ec3045f04, 0x9703ed8abcf5153f,
        ],
    },
    Page {
        name: "pierce-146300-p1.png",
        palette: 0x3a5586a556c5ef32,
        parts: [
            0xeb9da0e2c35bf97b, 0xd6c28f3dbaafd269, 0xc50295f4d9b093f1, 0xa238fc781b49ad7d,
            0x87a77b43b8cf4c85, 0x0086013a87bc6c9a, 0xa44a739818152134, 0xcd85f4a14df8a524,
        ],
    },
    Page {
        name: "soldier_a-160600-p0.png",
        palette: 0x75e9506a6f05e384,
        parts: [
            0x004e90696a8a8cdd, 0x912825787b86dd0f, 0x7521db7e9ba8b34b, 0xd260a4995a7cfd41,
            0x96146a2bc3fa85a8, 0x866dc6ce7d05bada, 0x8738f62006d7488f, 0xe1e25f2e7573aa20,
        ],
    },
    Page {
        name: "soldier_a-160600-p1.png",
        palette: 0x00143b7de16e1476,
        parts: [
            0xca35482f72054f79, 0x5bd67fe156a1760a, 0xb9892f16c92439f5, 0x22240600695eeb71,
            0x190b1dcc342a272f, 0xe7e88ff1ac9a987c, 0x506573ef652d5b22, 0x0bb4772b3f00aa2b,
        ],
    },
    Page {
        name: "soldier_b-161500-p0.png",
        palette: 0x56771b2a866d0527,
        parts: [
            0x0082fd57c49b0522, 0xe594b89d409fbaf7, 0x5f45cddf192b0b31, 0x703c9f6f029e8768,
            0x6cfb64b87313629b, 0x6fb2a86650beeaf2, 0x2c7116dde82f085b, 0xd5653e20830fd0cd,
        ],
    },
    Page {
        name: "anmc_woman_2-202900-p0.png",
        palette: 0x3024fc63453b21bd,
        parts: [
            0x4f02d6a4eed23002, 0x38642be4948456eb, 0x7d9df35204f2e088, 0x7406f71ae416c065,
            0x60c074b2dfb402f9, 0x0c8ad3616c9ca021, 0x46c13ff8425d4133, 0xb83c9bc7514f82f0,
        ],
    },
    Page {
        name: "anmc_woman_2-202900-p1.png",
        palette: 0x53b03d55e42545a6,
        parts: [
            0xb8ad20b3a2718a23, 0x7379f46c6c4ec28a, 0x91d57f7617553ffa, 0xa3068c3911267923,
            0xd4184d8092f576c7, 0xfcf62655ca0cc7d3, 0xd8eaabd6578dd2ae, 0x3678ef22777344be,
        ],
    },
    Page {
        name: "eric-213000-p0.png",
        palette: 0xcf01adb1141f6823,
        parts: [
            0x43692e1c72b854d7, 0x296ca9bb024594c8, 0x8535cf3eda443020, 0x81059d5e9545ecb7,
            0x9ca3eff05c2796b1, 0x5f7873ed85fc6d17, 0x545ceb0131eabf79, 0x0799592b6b954dcb,
        ],
    },
    Page {
        name: "eric-213000-p1.png",
        palette: 0x1f9fb57f665817b5,
        parts: [
            0x5cee18c1cfb4972a, 0x411d566ea7722152, 0x40958cb19f1455cf, 0xc1f8c8bb682a1e1b,
            0x16d67d9465efe6bd, 0xdec3efd2500c641e, 0x829e655eb5fdca69, 0x1f3d06196dd78350,
        ],
    },
    Page {
        name: "jodie-213100-p0.png",
        palette: 0xd90d1fd18e6bd694,
        parts: [
            0xd4a6c4b0c4225ae7, 0x95032d4904af2a0d, 0xb3ffb8448fc19ecb, 0x737e3d56de9735a4,
            0x29d9b07267c0a01d, 0x24832f8249c1bbdf, 0x231d7f21a861d433, 0xf850a3291cf6e77d,
        ],
    },
    Page {
        name: "jodie-213100-p1.png",
        palette: 0x2ccbbe13dd12811a,
        parts: [
            0x9ae92eb1d720d779, 0xd9ffc08bcbadaa07, 0x7caf7f510c09a3de, 0x6bc92b852ee9dcd6,
            0x29899d71ea9165a9, 0xdc5470110d6feb53, 0x7cbe355ed548411f, 0xfb7b62bc2960d2fd,
        ],
    },
    Page {
        name: "jodie-260500-p0.png",
        palette: 0xbb8c937d93ba6b92,
        parts: [
            0xb4fadff1ce45b9e4, 0x3b04d72ecbd53d67, 0x1fa3fa1f4653168e, 0x9cfc7881e91e473f,
            0xb87eca85f91c64b1, 0x30418add18783209, 0x49c0984be64f0bd1, 0x3caf4ff7b673e2f3,
        ],
    },
    Page {
        name: "jodie-260500-p1.png",
        palette: 0x04300d3a8e19bfa1,
        parts: [
            0x667f46d71ff7ae6b, 0xc744d3e4b4d5d832, 0x19f05ab18287fce8, 0x31e3aff307b684b8,
            0x19dca73c091169e4, 0x495307d8019bc029, 0xc13bd5604142a3d6, 0xf40595e312a2dcc7,
        ],
    },
    Page {
        name: "police_rookie-310101-p0.png",
        palette: 0x2bd8743389d8341d,
        parts: [
            0xaf1f5172456b89c0, 0xa5a45d0a4e2a7428, 0x26acdc1ab1c39bca, 0x76afe84a098c3cb2,
            0x7c77230478ac213b, 0x4269472090a781fa, 0x3e69087f55efc406, 0x4eee56d0ff6d8d28,
        ],
    },
    Page {
        name: "police_rookie-310101-p1.png",
        palette: 0xe5d7731cfe57b00d,
        parts: [
            0x9347aeef93bf7c19, 0x6e271986aab43af8, 0x24b892feb652f855, 0x8663c354a502694a,
            0x8147778ad8715bc8, 0xac6c896cb9c03482, 0xeaeee92d1aff8815, 0xa1671593f8d36f12,
        ],
    },
    Page {
        name: "police_sergeant-310102-p0.png",
        palette: 0xccf490dd95633c45,
        parts: [
            0xc2132a7f9c2fd4bc, 0x88a49472db7d4de4, 0x1316edb2522f3e29, 0x517032666bb5c264,
            0xac8fe67e01a482a9, 0xb1565b7e62646aca, 0x6267bd013b1543bd, 0xe683d71ad3803c96,
        ],
    },
    Page {
        name: "police_sergeant-310102-p1.png",
        palette: 0x572691868f68a39e,
        parts: [
            0x2a8307df89ddc44a, 0xe10039f62a95fd56, 0xfbea9f0b416d28ad, 0xa8b090da4ad5beef,
            0xf05f6d41b7b4ddb7, 0xf265d7bfbd9ff6e5, 0x6126ddc5adc16db0, 0x486367a8424554cc,
        ],
    },
    Page {
        name: "rupert-310600-p0.png",
        palette: 0xfcfb39a40b5a0600,
        parts: [
            0xb2412cbdf90e8935, 0x815580183a8e57e1, 0x2a6562724fe3ae47, 0xe6f94e36c491092d,
            0x5223aed6ed0fe5b2, 0xdd2040a5d6e20465, 0x52fb67ac40223328, 0x7775cd7c1efd3a58,
        ],
    },
    Page {
        name: "swat_member_1-312200-p0.png",
        palette: 0x2f76cb2177a8a726,
        parts: [
            0xabc692cfd4aa0a2f, 0x09947f2cdbb3168f, 0xdfcad6f79364050d, 0xd6c237916e073f23,
            0xbdd2591bdfa8de7c, 0x4b30fcc6706faedb, 0x8dbab4029c8eb445, 0x55d412adebf4388c,
        ],
    },
    Page {
        name: "swat_member_1-312200-p1.png",
        palette: 0xc521f5472ab7d55e,
        parts: [
            0x9f626de6276ae59b, 0x82a7d05ae0985ffe, 0xe310756184c458fb, 0x8df425d9ffab8bf6,
            0x421e8cef4268833c, 0x6149019cace677ee, 0xf98e0ed08c43b092, 0x6e073d5a3ab0323e,
        ],
    },
    Page {
        name: "anmc_woman_1-323300-p0.png",
        palette: 0x3ad63fcbee434c57,
        parts: [
            0x40890c390db0efc6, 0x22062b3fb9424b4e, 0xbf014c7731a36628, 0x0efc32b848a67442,
            0xd7bd105d1db64eb4, 0x5f4a2c632953ceb6, 0x2ed2bdfbc35a9eaa, 0xf4c32c61ff477ac9,
        ],
    },
    Page {
        name: "anmc_woman_1-323300-p1.png",
        palette: 0x59fcfb59f158bdc9,
        parts: [
            0xe95fa98105c133cf, 0x80e674268cdd0e4b, 0x573d074c72d22925, 0x635e74feb89606da,
            0xcf6a7773934b688f, 0x979c978c9c95e4ad, 0x80b53f0c460d0fd8, 0x9255f179922b20a9,
        ],
    },
    Page {
        name: "eve-350500-p0.png",
        palette: 0xfa09b933590318ee,
        parts: [
            0x3e4c029cae1ccf11, 0xa0c95f05ee4a01d4, 0x940b27238ab3e3eb, 0xa755e10afbc2a8d3,
            0x4f4f24b55f0bc578, 0x768df3f929b8ca07, 0xd456a004ffa6d8b2, 0x73706d10ece9956b,
        ],
    },
    Page {
        name: "soldier_c-460200-p0.png",
        palette: 0xafd5ab62deb43cc1,
        parts: [
            0x632f02d6bd94f77d, 0xece9b7d983ccbe57, 0x4014866ad13b8bbf, 0x0db0f0dbcb78f23d,
            0x7adacd55cdd2d070, 0x68aa06950039dcb3, 0x7679b2e3034e7014, 0x463ada3d85b3afbc,
        ],
    },
    Page {
        name: "soldier_c-460200-p1.png",
        palette: 0xcf03f525be2a2d78,
        parts: [
            0xa6d5111975c5c15b, 0x4ee0f7b719398bc1, 0x16168ef01e25b89d, 0xa94d6f83d96d3998,
            0x4b9cd827f0baef7c, 0xc2c0a49ae2e1e702, 0x8712ba523f0bb6c8, 0xb9d792ac4e029056,
        ],
    },
    Page {
        name: "staff_officer-606200-p0.png",
        palette: 0x38b5cc3bfab83d92,
        parts: [
            0x33e6309c564b0347, 0x878bc92596096c6a, 0xc319bc37140ff2a5, 0xd5a9ac26a48d0f99,
            0x338aff88be989d43, 0x0ebd3c9fc5a855d0, 0xa4b08d82b893f710, 0xdff6bae8e3a20c12,
        ],
    },
    Page {
        name: "staff_officer-606200-p1.png",
        palette: 0x5858b68b751d4071,
        parts: [
            0xbd86da4e11896391, 0xe56fc18de945cfed, 0x205dab96974d4a52, 0x8d6bb9e524da98d2,
            0xa67afd55ba44833a, 0x1cc254aa36df1461, 0x729a53d1cae1860a, 0x769ce0a4758a03b5,
        ],
    },
    Page {
        name: "flint-606400-p0.png",
        palette: 0x61d4e5c4554571b6,
        parts: [
            0x57838b7ff84e78e0, 0x936ba9d8461f21b3, 0xa1a5e40863519535, 0xf809d08b644a7fa3,
            0x683ebbe66c5600e3, 0x0741d279f7923b7c, 0x3a2f07181eab1af5, 0x0fe9f956619ca639,
        ],
    },
    Page {
        name: "kyle-660802-p0.png",
        palette: 0x7ab9cfbe78c0d107,
        parts: [
            0x3b447564d0f57b7c, 0x97b02a884fd7344f, 0x6ee9027bfe719e6d, 0x086a605205dcf9dc,
            0xaa9280124fab0338, 0xa0d31dc245432f16, 0x5bae9849f95d9b61, 0x94ea4202166e025e,
        ],
    },
    Page {
        name: "no9-110700-p0.png",
        palette: 0xe0a98051a680e99c,
        parts: [
            0x3b8bb87336f326be, 0xd58a87b1d67010df, 0x2273529c07a5b3a5, 0x3c0e1c647e4c7cb6,
            0x6aeffa3b1fa22eac, 0xd4a252695c2f77e5, 0xc4614946be2f906f, 0x26c727cc8294a74e,
        ],
    },
    Page {
        name: "no9-110700-p1.png",
        palette: 0x6c902eeda07064e7,
        parts: [
            0x36a3a82ab97bb655, 0xeeab7a3710397ab0, 0x3f667ea492d4c3fc, 0x3260df11cd5497de,
            0x4e46e3f2208a459b, 0x474676ad403af24d, 0xe7a9010a18accc43, 0xee42b670f8949e5b,
        ],
    },
    Page {
        name: "no9-110700-p2.png",
        palette: 0x4037b8c877f82504,
        parts: [
            0xcb07af8093409d66, 0x6d18491f645fd2f4, 0xa92b12820eb52712, 0xf6c99789e7fcb838,
            0xad693fbc6ad8b93a, 0x45dc835775ee9482, 0x5f0da5f89dcc2e65, 0x626c238fb06149d6,
        ],
    },
    Page {
        name: "no9-150400-p0.png",
        palette: 0x2f7b9eca67211f76,
        parts: [
            0xf970b56f8657b812, 0xb7711e48f075e92c, 0xc2639d5af149005d, 0x81b2fe2bb7f44635,
            0x9bfba9ea2d509ac8, 0x8c8581ef2d714f5f, 0x132a67634601e8ea, 0x213729c1df8762cf,
        ],
    },
    Page {
        name: "no9-150400-p1.png",
        palette: 0x3ed479ded2c3c380,
        parts: [
            0x7c8b52acc7c5c62f, 0xdeae7c8b43cd1ee6, 0x27f4f121d553d1fb, 0x8660b273aa351930,
            0x65742118234d0300, 0x4ba154ea411ec7f9, 0x304c12b597b45922, 0x4b1034035f0398a2,
        ],
    },
    Page {
        name: "no9-150400-p2.png",
        palette: 0xcaa3ae75ec67ae3d,
        parts: [
            0xe34cd44265059ceb, 0xd5c2ca31257b0cd2, 0x34686487d9da9ac5, 0x473bcf602ec96031,
            0x6a353483cb1a191e, 0x54153eafce92c373, 0xe9d69a5a60795e10, 0xfbb484517b3f26a4,
        ],
    },
    Page {
        name: "stinger-100300-p0.png",
        palette: 0x7d548bd06d845ef2,
        parts: [
            0xe760e263bc549732, 0x8564ece34a04a12d, 0x2666755db4a0b8fb, 0x251c522d52064807,
            0x6e77c287ac8889d5, 0xa1ad5284c54119bc, 0x66afea164ed86738, 0xe3a0631e67c05d62,
        ],
    },
    Page {
        name: "stinger-100300-p1.png",
        palette: 0xab3a3dbb113999c4,
        parts: [
            0x3e8f257af1d3759d, 0xe31b17e5692484c0, 0x878cf041c5c28e8a, 0xc836cb8bfaddb50d,
            0xbb2dbdabcbb2f9d7, 0x713377bbefb3205b, 0xaf31eb0d0f282989, 0x39bef173fb24f7f2,
        ],
    },
    Page {
        name: "bog_diver-100400-p0.png",
        palette: 0x290371498cc24c81,
        parts: [
            0xc4c7dbcfe9cdcfad, 0x9edfb889d060c7b0, 0x8848bf071ce9ee9e, 0x945389d9f14cbb84,
            0xf2ad0d88490f5cff, 0xa0414ac6a61b0096, 0xf85cb9218d59e3ab, 0x35052b20b1364d2d,
        ],
    },
    Page {
        name: "bog_diver-100400-p1.png",
        palette: 0x51c9ff0f5988ebaf,
        parts: [
            0x9ed82211c0a462a6, 0xf524a2699dadeb7d, 0x59c8e1b0a48b06c3, 0x4fc6f5e7281fa2cc,
            0x54c15e28a9e503af, 0x605f576b94f45c00, 0x597d6366924106c7, 0xae429244241b6c06,
        ],
    },
    Page {
        name: "gray_stalker-100500-p0.png",
        palette: 0x552027a27eb245e7,
        parts: [
            0x3dce4939d1a2561d, 0x11655b8a1ee324ba, 0xc3a33b2d087f82b3, 0x86c9de49d7603c01,
            0xdac6f5fb649b73af, 0x32d5df5f2834b257, 0x2e6eb4afb98f3191, 0x06fbe6b51a330350,
        ],
    },
    Page {
        name: "rat_and_moth-100700-p0.png",
        palette: 0xf15f13613d133743,
        parts: [
            0xf3aea804543675e4, 0x8f12a88a6a2a0673, 0x3e38a4188d834955, 0x484a826bb617729d,
            0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325,
        ],
    },
    Page {
        name: "rat_and_moth-100700-p1.png",
        palette: 0x0c987b84118ad665,
        parts: [
            0xcef0fb316711bf86, 0x644444f17293a122, 0x82e55d7b74baadff, 0x6a13876cc5c4da1c,
            0xf64057edea22c462, 0x36f3cf45ca14cdd4, 0x3a99c186fe6a319c, 0x6e3484c0713793f0,
        ],
    },
    Page {
        name: "odd_stranger-101000-p0.png",
        palette: 0xb15d18689853ddcc,
        parts: [
            0x7abd7860307c146e, 0x7f68498f665af347, 0xdfb5fc8d9e722ed1, 0x62bdc48f813e6eaf,
            0x7fbb57d106818e31, 0x9f2c51b21db6b53b, 0xed3f5c87b08f7345, 0x7c84f9a4b658ef6c,
        ],
    },
    Page {
        name: "odd_stranger-101000-p1.png",
        palette: 0xe0674380e2062c5b,
        parts: [
            0xf6d272590598fc38, 0xd737c89ddb97c7d1, 0x7c1e2724039fb310, 0x41b5717062885733,
            0x625c04fe321d0314, 0x7422c3491e24ca60, 0xe55dfb392df41fb2, 0x62cd355b5aae6825,
        ],
    },
    Page {
        name: "brute_and_mossback-101100-p0.png",
        palette: 0x5d0808d6873ac97e,
        parts: [
            0x80aa5893b3e768c5, 0x47e0d81e17010f7a, 0x574335a8d51ce4ec, 0xb265c4d9d8eea219,
            0x83740ae8d4ad7322, 0x57ee7ad7ed97798e, 0x29b3a96a445d4735, 0x0875e4f7a254e0bc,
        ],
    },
    Page {
        name: "brute_and_mossback-101100-p1.png",
        palette: 0x7e2a7fad0a6fe797,
        parts: [
            0x56eba69208ca001f, 0x43cd0d5f1018c953, 0x1fe5d4c2384992ac, 0x28128d62e3fa2bce,
            0xaf564b83670de848, 0xf9598abbcd969673, 0xc27fc660550c5963, 0xc03e9534f840f3f1,
        ],
    },
    Page {
        name: "bone_suckler-101200-p0.png",
        palette: 0x665fc1cc65920e9b,
        parts: [
            0x62260c29a43c7547, 0x6980bfbf0eeabc9c, 0x052dcdccf9d65445, 0x0b741d0cca5a8640,
            0x1d7c4b8966cc9e5c, 0xbeb17c1ee233847b, 0x3c551c2fd8d250ba, 0x94c3c6896c3a40c1,
        ],
    },
    Page {
        name: "horned_stranger-101300-p0.png",
        palette: 0x7914f0a8c837e8c3,
        parts: [
            0x7242600e329c3079, 0x2515ce5d739919c5, 0xa3aff15a20cdaba5, 0x00185dc4e1bdbf1a,
            0x16f05725588a859d, 0x2dea7061c57ba807, 0x43b4c493ab19b144, 0x6e86183986f49c6e,
        ],
    },
    Page {
        name: "horned_stranger-101300-p1.png",
        palette: 0x140a569a2e1e1dd6,
        parts: [
            0xef9aa62fd0f84f26, 0x6fd34f96c69fa166, 0xeec8a2c6b8b6aee2, 0x500db23444175742,
            0x0ad5b3e00f5d9579, 0x1eae85c7075927fa, 0x09f607d8a93cd3f2, 0x5c9f8d38c0df4f7a,
        ],
    },
    Page {
        name: "mind_suckler-101500-p0.png",
        palette: 0xdc438b09446d640a,
        parts: [
            0xb7e64b10ceb6a61c, 0x1c5a3908e1d4de67, 0xd72cc95ed7944b61, 0x7df044200d7e5076,
            0x748223837c8db81c, 0xf1c0e9d31c6e680f, 0x916f035019279a9b, 0xb1060917ca37c6f3,
        ],
    },
    Page {
        name: "scavenger-101600-p0.png",
        palette: 0x07c73d2ac69b9d00,
        parts: [
            0xd1c4ba1544d4280e, 0xb623ddcbc571b45e, 0x0922a1b83644e76b, 0x181d21350ac878f5,
            0xde3f3447ab0ba550, 0xfa325d93061cdae1, 0x1667af5d42fe29bd, 0xfc9a046eb1eface2,
        ],
    },
    Page {
        name: "grinning_stranger-101900-p0.png",
        palette: 0x42ba5008aa5a7ac3,
        parts: [
            0x91a65620641f2198, 0x53bc9ea9f9c066e5, 0xe026cb2fbef7ef72, 0xc16ad55b43008dda,
            0xc042a6e07bfb9fde, 0xa5917b37d9ae6dbd, 0x2ee802a433b85487, 0x32568be7982d4345,
        ],
    },
    Page {
        name: "grinning_stranger-101900-p1.png",
        palette: 0xef3934f8eec0ad74,
        parts: [
            0x54c3e97d01d6fb89, 0x04e805418190e320, 0x5d8063d3dd7817fe, 0xf951d627350b1bb2,
            0xe8a0eac936c7b5fd, 0x4c06445bbc3d9cc0, 0x6b571ed09e78a172, 0xaf5deab4554539fc,
        ],
    },
    Page {
        name: "pawn_golem-102000-p0.png",
        palette: 0xced91548324b18c9,
        parts: [
            0xc9ecfae708204024, 0x851d9c4ac2f5da7c, 0xf19f7dadff4d9187, 0x139f13e8e0a85b80,
            0x5acfa0fe73db6bc7, 0x8d19f03103774c97, 0xc0a9461edd545a94, 0x788260760b5cf5cc,
        ],
    },
    Page {
        name: "pawn_golem-102000-p1.png",
        palette: 0xa7ab71d5f6a1713a,
        parts: [
            0xa6168ffa4307de6e, 0x97ef972296e74a64, 0x7faa96923206aaa8, 0x9d2fe73930db288d,
            0xe28e36b43ac8592f, 0xf262a102094cdbe1, 0x578ce8b5583fc08a, 0x81b777ff6d78c32a,
        ],
    },
    Page {
        name: "pawn_golem-102000-p2.png",
        palette: 0xea2675fe04acea08,
        parts: [
            0x0391f29bee22776c, 0xc0569db369a010fe, 0xfd8350c285ff9dd6, 0xdada82cbe385fc37,
            0x30e225531af344fc, 0x1fc76c73e83baf5b, 0x97fae9981a4d2093, 0x081708e24e58f2d4,
        ],
    },
    Page {
        name: "watcher-102100-p0.png",
        palette: 0xd69b8f43552295a0,
        parts: [
            0x1d9fb1edc1169541, 0xba41007a3feefa75, 0x1915388a3e10afb7, 0xecc47a99123596ff,
            0x58b83f2a37a55cd1, 0x0a642192a9ed735b, 0x279d76e49f5b9d0f, 0x914bc5a71eb63616,
        ],
    },
    Page {
        name: "rook_golem-102300-p0.png",
        palette: 0x45680b5856b4b336,
        parts: [
            0xea2d755fca44892a, 0xa497450150d409d5, 0x3a62d5e148b128df, 0x0b61a11633d549ba,
            0x51b75d59e0661839, 0x8a14107139ea3d8a, 0x068d795e79297503, 0x983cb40fa845f5e6,
        ],
    },
    Page {
        name: "rook_golem-102300-p1.png",
        palette: 0x5cd9e5334d644e6b,
        parts: [
            0x87cc02a4639ed616, 0x90947f122702d222, 0x2f4781a3050cc4c5, 0x03cfefd00d8788f7,
            0xb739017bf1f3f54a, 0xb27da9493b7e9420, 0x3115f490f30c1c84, 0xe095dfdd0abf2480,
        ],
    },
    Page {
        name: "green_and_red_amoeba-102400-p0.png",
        palette: 0xb39682d7c44add75,
        parts: [
            0x8b422d804631b897, 0xd22252cd93c5a5a8, 0x35b56c61f58999cc, 0x948a295d2c5633ec,
            0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325,
        ],
    },
    Page {
        name: "scorpion-102500-p0.png",
        palette: 0xbca103bbec35aee9,
        parts: [
            0x007bf96b5561fede, 0x8de4d67175b616b8, 0xea6a61f9ef1eddbb, 0x43a92542668be778,
            0xc71c219e376cf28c, 0x355edc832bc5f94a, 0x0744cea3988fa535, 0x1394ef80a899bc93,
        ],
    },
    Page {
        name: "maggot-102600-p0.png",
        palette: 0x6fd6a0db22ff8dfc,
        parts: [
            0xdc6674316cffd7f3, 0x65d7e66b94ec432f, 0xb62001dac6b8d9d3, 0x1085976bbd8d47dd,
            0xdce1c28d2815f274, 0x980f8950576171cf, 0xbc2ae345cea1beb3, 0xeeaafa6d680777aa,
        ],
    },
    Page {
        name: "bat-103700-p0.png",
        palette: 0x1ed460706e15a177,
        parts: [
            0xaee1a7fd8b00dc11, 0xf80e65a317d41865, 0x268e9f0acb479d7c, 0x09535862c22dd043,
            0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325,
        ],
    },
    Page {
        name: "black_beetle-103800-p0.png",
        palette: 0x0ba4f4fb845e5f1b,
        parts: [
            0x1ea08ae9d3dc70d3, 0xf4dcf1db798a6e1c, 0x78fa2d0568420ac5, 0x1354e0707623a4ef,
            0x482a075eb1060f66, 0x744e39f9eec474d6, 0x5c77d6eb86152e8a, 0xf5f241a57851a6a6,
        ],
    },
    Page {
        name: "blood_suckler-104000-p0.png",
        palette: 0x8fa338fb56e3858b,
        parts: [
            0x009818a0e053e501, 0x82db3db6245715d8, 0x643e7f63406f9ae2, 0xae154d69108451d6,
            0x4f6af366b148880f, 0xa8f1e28997cd8aec, 0x8d64cacab120a440, 0x6d061c66295abd23,
        ],
    },
    Page {
        name: "bass-104100-p0.png",
        palette: 0xa329c27ee449e873,
        parts: [
            0xb4b487bd6bee69cf, 0xf8d40e6fa2a6a781, 0xf36a81eba95f9bc6, 0x816443e53f4e7803,
            0xa20fc716e5182649, 0xadebb0bf1c550059, 0x9907d1494d35163c, 0x55d5ae4b4df48091,
        ],
    },
    Page {
        name: "mad_chaser-104400-p0.png",
        palette: 0xe4e31d880dc50bbc,
        parts: [
            0x33fd7204ea768622, 0xd233194acb93269d, 0x23156c0b7557315c, 0xa8217249a30ad4c6,
            0x2512fe448983a473, 0x67a0ba4f21a2ebb5, 0x60ad25ed5a70d9a6, 0xae47961aafb1de13,
        ],
    },
    Page {
        name: "mad_chaser-104400-p1.png",
        palette: 0xca1f806518bd08fb,
        parts: [
            0x16964c6796209dd9, 0xc8641fe1ea865cd2, 0x6c0d85e87e6882c9, 0xb4062e637a7ae113,
            0xc0b014328067f325, 0xc0b014328067f325, 0xc0b014328067f325, 0xc0b014328067f325,
        ],
    },
    Page {
        name: "brahman_tentacle-104500-p0.png",
        palette: 0x80121af52a4534d5,
        parts: [
            0xbc983727a5deebaf, 0xda856bd8de213255, 0x3d15fab8ebba7ab7, 0x86704a2dee77beba,
            0x3858aac811cd901e, 0xa27c10640e50eb6c, 0x206737fffa147cbe, 0xe40c44cb92875aab,
        ],
    },
    Page {
        name: "sucklerceph_and_skull_stalker-104600-p0.png",
        palette: 0x26e66ddc5d8c5738,
        parts: [
            0x7ec4031cdb108a2c, 0xded56381ae7cc5b3, 0xcebf0d5b4a6e9a80, 0xb958e1dbf51c6fb1,
            0x6dad7a26f100d6cf, 0xedc51b1ff9674385, 0x677152303ec84f1c, 0xf75162e84e15af91,
        ],
    },
    Page {
        name: "brute_and_mossback_recolor-104900-p0.png",
        palette: 0x97151c017c9a1ef2,
        parts: [
            0x61093f6863fb8060, 0x63e63d63d2fddb85, 0xd8460439c2799100, 0x670667b36524fe97,
            0xd789a0361844703d, 0x862b7499c1f17f89, 0x9489ed79ef6fad5a, 0xdde3330e13da130f,
        ],
    },
    Page {
        name: "brute_and_mossback_recolor-104900-p1.png",
        palette: 0x5876129803ef6a8c,
        parts: [
            0x50d73e0961c11ba9, 0x8580674212645416, 0xacb39dd3e54f1628, 0xe16d309befc31700,
            0x900645d064ce5f3e, 0x1f33f97fc2c69cc4, 0xa51d711c102fc91e, 0x2aaf6ab1755e52c8,
        ],
    },
    Page {
        name: "beta_generator-105300-p0.png",
        palette: 0xa64e6c944bc8b2b6,
        parts: [
            0x9e68cb34d3bb78f7, 0xcddc334c61bb277a, 0x53d16e72a588fe76, 0xf93e2ca5208a7b9c,
            0xd1136b306511579c, 0x99e950fd7bbc6497, 0x50c53a80fc53b912, 0xf23b21d02397a288,
        ],
    },
    Page {
        name: "beta_generator-105300-p1.png",
        palette: 0x86b4e526ec1124c4,
        parts: [
            0x363c3f8dd84665b9, 0x45e3ff06adc878f4, 0xf39a98c4ce9ba2dd, 0x26842311e9df5a34,
            0xfc483c45431b2755, 0x12c7c7d1147d3d9f, 0x56a534376be4efec, 0x26b9b56a7c81be35,
        ],
    },
    Page {
        name: "beta_generator-105300-p2.png",
        palette: 0xc46c76e6333f7e50,
        parts: [
            0xf2d14354a2913e79, 0x3f479cfb74b6e75e, 0x435de267ff861ab1, 0x0b482fbb59b78fa7,
            0x433746208a01de88, 0xabd37685b7378fa5, 0x15cfa9a03607b099, 0xdb3728b1aa76aec4,
        ],
    },
    Page {
        name: "proto_generator-105400-p0.png",
        palette: 0x9ea1ec1e46b4ba9a,
        parts: [
            0xe2804f0d0f3f5ac6, 0xf6e07e6cfac68adb, 0x4308f3576a35c0c6, 0x5d6b1a48568ad068,
            0x8230c38b8df097a0, 0x976f7a487d2aa068, 0x16fcad358006dad5, 0x2f09d7b67e6a1ce2,
        ],
    },
    Page {
        name: "proto_generator-105400-p1.png",
        palette: 0x8f9699600ac0b8a9,
        parts: [
            0xc077968e1fbff995, 0xd577cf8110f957ea, 0x8d459d6c713b19ea, 0xafdef84db9dba4ca,
            0xf819a9b840c7254f, 0xba71096f8449dcea, 0xbaf3e99cc2aacff7, 0x450974c0e7b9d98b,
        ],
    },
    Page {
        name: "proto_generator-105400-p2.png",
        palette: 0x2ee1f758d2d9d87d,
        parts: [
            0x8730b0369f28769d, 0x97a1430026a7fe2b, 0x65274394a8aab7c8, 0xd26e48f81e66069d,
            0x690a99cbf07009ed, 0xda2769f1ab92c1e2, 0x5def2fb7fcf70ea5, 0xb39ae5e7962125ec,
        ],
    },
    Page {
        name: "caterpillar-105500-p0.png",
        palette: 0x48506867561222ee,
        parts: [
            0x8ebf278c6cf6e017, 0x197e48f9fa196fbd, 0x34a921a9689a0d67, 0x4f13e71b1a6f1b84,
            0x207f0962e49f4bb4, 0x9bf13827354e00ac, 0x8450c4f012039f59, 0x547fc0be9e583270,
        ],
    },
    Page {
        name: "sucklerceph_and_slouch-107000-p0.png",
        palette: 0x73616bdb6a7e0b2a,
        parts: [
            0x0aebd2e48ae0a95e, 0x732742c75adf8f51, 0x764eb97c78e601d8, 0x4479ef2a73473800,
            0x4a36c06a18fcf6af, 0x35b126b41ea96a4e, 0xc38d3ccbe2aa78c1, 0xcd15bb379ee77c08,
        ],
    },
    Page {
        name: "skull_stalker_and_creeping_stranger-107200-p0.png",
        palette: 0xf963807399c4177d,
        parts: [
            0x6fe898cee092a725, 0xdfde7fb2f934b663, 0xbf6857186044153a, 0x84397c60fca6a8dd,
            0x41147d5e28875418, 0x24f4581151cad9cc, 0x80b377a162c01619, 0xbdc8246aeaea71c3,
        ],
    },
    Page {
        name: "desert_chaser-107500-p0.png",
        palette: 0xaf367824ace25549,
        parts: [
            0xa2d6647476535f6c, 0x057f26956ceca179, 0x453a5ff7e94c626e, 0x658b880ebc90ac20,
            0xf1fd88cba60d5ed9, 0xf15dc0116322aed5, 0xd7bed0e0d9468dc9, 0x22121372ba57be7f,
        ],
    },
    Page {
        name: "desert_chaser-107500-p1.png",
        palette: 0x2857c3ceae3e0725,
        parts: [
            0x21513150423797c6, 0x8662209592c389a7, 0x9a0eaa55238b1252, 0x65528cfd61c36437,
            0xf4f96df48f553db8, 0x1ee1ce1d1581123e, 0x98f0ee487c994870, 0xd55cf1b32e3996b2,
        ],
    },
    Page {
        name: "boss_stranger-110600-p0.png",
        palette: 0x2a09e9577e739e21,
        parts: [
            0xd7e5f64c79d610c6, 0x2f911c4c5c2bf768, 0x91970c99af45ead1, 0xc22fa9e8b33fa3ed,
            0x4d708609b4112970, 0x341a51f19b40590a, 0xc343fc210e767b40, 0xf2ec6674cbc61ae8,
        ],
    },
    Page {
        name: "boss_stranger-110600-p1.png",
        palette: 0x0b34d7646fa39d9d,
        parts: [
            0xc060071af6dde2b2, 0xff9aaef2f3e5274c, 0x2fe4edd1730295aa, 0xc1378cb3567027ac,
            0x8570c16453bcac0d, 0xfdaa9af732e23f09, 0x587db4f61e68eee0, 0xc67b113ddf286f53,
        ],
    },
    Page {
        name: "odd_stranger-111800-p0.png",
        palette: 0xf6f93e7c9ec68d45,
        parts: [
            0x1df4f8c43e6e97cc, 0x785ce5e92a1b5090, 0x99ee89599db0f126, 0xdfa2bee8fd2281f8,
            0x281946b783d24bc7, 0x98404b99411d7a2a, 0x44acb3dab3fdcc4f, 0x7649e097f5c38f78,
        ],
    },
    Page {
        name: "odd_stranger-111800-p1.png",
        palette: 0x6f65b27ac2c1bff8,
        parts: [
            0xc8ae9d17a85afe24, 0x2abb41e73f3d97c1, 0x36350b9625a7e7ff, 0x74e18d2fae0b8362,
            0x79da09e25642c42a, 0x3f8c6d72b8f45584, 0xe9933fd1c67aa7e4, 0xfe27d0defc765dd7,
        ],
    },
    Page {
        name: "sea_diver-206100-p0.png",
        palette: 0x288a99183be02cc5,
        parts: [
            0x936a3f2133ef3ca1, 0xa1020d6b49a19654, 0xe5f1df58ff875c92, 0x0036f0757b75017b,
            0x4484eedf5ae0431b, 0x5faa05d77a3ad1a6, 0x929a77269a99f5dd, 0x47e4500f8fe2c38f,
        ],
    },
    Page {
        name: "sea_diver-206100-p1.png",
        palette: 0xfb828896b005f1e5,
        parts: [
            0x9a8055ea3790a181, 0xd357abe5eb09afc2, 0x6af350932b2df609, 0x36159835b31a11c6,
            0x1a5b998aa196bb0b, 0x5367c51e1147efad, 0xc49584bead995997, 0x5065f5429d375c0f,
        ],
    },
    Page {
        name: "lesser_stranger-311500-p0.png",
        palette: 0xe4af54f69ae1d67e,
        parts: [
            0xdb78c613b4b70a19, 0x084135c1aee480e4, 0xf78a8d556bb2379d, 0x86c879bde9ccc1ae,
            0x5b67bddc3ceee85c, 0x8a578122721bfdca, 0xc1879a4d559be3f5, 0xcaba5662281c0acc,
        ],
    },
    Page {
        name: "zebra_stalker-400600-p0.png",
        palette: 0x9c838b43a32400a0,
        parts: [
            0x047ce6720ceef59f, 0xd6675a601c35cb12, 0x5a07673cc86f7697, 0x81c74e53eeb9d84c,
            0xfe3dde983b58a8b2, 0xf4cacdc32fca1004, 0xd811a46e6fb2696c, 0x069601d9b9ae9ef6,
        ],
    },
    Page {
        name: "zebra_stalker-400600-p1.png",
        palette: 0xb14911f1a47428ff,
        parts: [
            0x7a8835e8b3fe54a0, 0xd5d25098374bfc8d, 0x9117ce109ffc6f29, 0xf0c569e210a5deb6,
            0x13411b19e5157325, 0x13411b19e5157325, 0x13411b19e5157325, 0x13411b19e5157325,
        ],
    },
    Page {
        name: "odd_stranger-401800-p0.png",
        palette: 0x00fba611865e85d2,
        parts: [
            0x8d2f1019b82e6936, 0xcf380556e4cf97f0, 0x6e082fc538967ef7, 0x7733fcb5c731d31a,
            0xff08b0e25902e872, 0x0d3fb6695c600d2a, 0x0cab238666ce3cc0, 0xbcf83d4543a7076d,
        ],
    },
    Page {
        name: "odd_stranger-401800-p1.png",
        palette: 0xd2f13bd0e49441de,
        parts: [
            0x801e70afccc978f9, 0xc8f6b2d76c7ab3b5, 0x5aea1ac1fac3c014, 0xf9eb91b4a4313618,
            0x6fbe1b80ed6bcd87, 0xb76619b71f88ea81, 0x47808a5cdd05765b, 0x172e1a9db094f23b,
        ],
    },
    Page {
        name: "knight_golem-402200-p0.png",
        palette: 0x263238cbd735d2d2,
        parts: [
            0x827a3f3d8ceed1a6, 0xcd821565c8ce972c, 0xf60d579e759dbd5a, 0xb70e14ce5a4fd0bc,
            0x66922c788131202d, 0x667c6cb3da41b188, 0x0c1f8b596056f155, 0xd5d7e841da496a00,
        ],
    },
    Page {
        name: "blizzard_chasers-403000-p0.png",
        palette: 0x6a409f1471694c81,
        parts: [
            0xdcf4d0b9e3ea926a, 0xd4a894ce4a1d965e, 0x11c549cda77924fb, 0x452d3e13f535c892,
            0xa323db942750fa5e, 0x34fb54254afb326c, 0xc0b014328067f325, 0xc0b014328067f325,
        ],
    },
    Page {
        name: "blizzard_chasers-403000-p1.png",
        palette: 0x31e8eef9dfc34eef,
        parts: [
            0xd62c106422a90d87, 0x990292aea7304e3e, 0x4881131cb54e1601, 0x750c6bdf9a07b64c,
            0x1ff73924c7981954, 0x28b8b96d8d06ccdc, 0xa58936897cc261fc, 0x79cd4dcc8bc1e445,
        ],
    },
    Page {
        name: "blizzard_chasers-403000-p2.png",
        palette: 0x248ac9e5ef02b2ea,
        parts: [
            0xbc4ef61bc6a20590, 0x2c7d6b5e246df2ff, 0x848ed30475df11f0, 0x289e46fa8a2eea86,
            0x6cd5efe4f5b7442e, 0xbc09dd4b8ec8cd39, 0x7866570605c62325, 0x7866570605c62325,
        ],
    },
    Page {
        name: "blizzard_chasers-403000-p3.png",
        palette: 0x88a713709e7102d8,
        parts: [
            0x6041526f8846c298, 0xa5fd6897b2714232, 0xc01a3c12e22b71a1, 0x967070201d296622,
            0x0f597c18dd2d7e89, 0xdf68a8e431d5bac9, 0x1a8fd236bffb83f5, 0x9ef4e339ae8061ff,
        ],
    },
    Page {
        name: "burner-403100-p0.png",
        palette: 0xcb63a9ee82d6ef10,
        parts: [
            0x74b2b687a9faadbf, 0x488399c7f71ee1df, 0xd1c0b9610ea37715, 0x5018e8029c5b5fe5,
            0x71c9ba3813ba1e24, 0x199651c4c1a616ab, 0xc323b351b3903e46, 0x547325f45c0f0936,
        ],
    },
    Page {
        name: "burner-403100-p1.png",
        palette: 0xda5c1454a0556dd9,
        parts: [
            0x1dc3808f03b4b34a, 0xe148fe61e8d6656b, 0x332bea785d053a3b, 0xc945081e5689fe2d,
            0x534eda15c570e7e2, 0xfce96819be8cb932, 0xd6ce7c23076681fe, 0x9ef2ddba6fe73c0c,
        ],
    },
    Page {
        name: "burner-403100-p2.png",
        palette: 0x64ba1d72a2b88af9,
        parts: [
            0x4e6bfab968d041ff, 0x2d8839a82eafe25e, 0x69460ddcec4df3ef, 0x516b203ba07c8519,
            0x7e6342307a85d05b, 0x5aaf3105ea015633, 0x041a5c99f6f330e5, 0x8520d98426732a9c,
        ],
    },
    Page {
        name: "burner-403100-p3.png",
        palette: 0x436b2b2c025bb039,
        parts: [
            0x140e0ad4654e7f0c, 0xb459cfbba94cbfd7, 0x2176fb08330a1568, 0x330f94aa8ddbee0b,
            0xab655eee88cd0959, 0xd7f1f46a5b3a139a, 0xfcbe84421b29a0b4, 0x76f30bb420cfb0ef,
        ],
    },
    Page {
        name: "glutton-403200-p0.png",
        palette: 0x2f9fb90b3dc83b7f,
        parts: [
            0x6f150daa794d424d, 0x05c2d859975151d8, 0xb428b267f2fd7062, 0x9b3490a8cca542cf,
            0xe6c592809a99c2e3, 0x7f45cc33ec6ae77b, 0x2156403723ff0aa6, 0xc6bcf7e16125c4b0,
        ],
    },
    Page {
        name: "glutton-403200-p1.png",
        palette: 0xc7a565f936f9c053,
        parts: [
            0x752cbb3556369df1, 0xee0280fed811549b, 0x0a7df9a185746acb, 0xa15b42680a0aa6af,
            0x52f618a57c4e55e6, 0xce53ee9d9a2bca47, 0xf8dcf037318bd4a5, 0x226670a0f2a905b5,
        ],
    },
    Page {
        name: "glutton-403200-p2.png",
        palette: 0xab0f18949b68eac7,
        parts: [
            0x4acdf3ce806b95f7, 0x03d475382a328bce, 0xfef03150c663b136, 0xc5e74052194f8943,
            0x0b77b496a98e78d8, 0xd57accb18523d79b, 0x619c6ffa42486669, 0x9700b65410a1a7f6,
        ],
    },
    Page {
        name: "glutton-403200-p3.png",
        palette: 0xb3e39d1e09e0aeec,
        parts: [
            0xd584a075564650a5, 0x70e7b4791f01f749, 0x8c211dcb95ca0d14, 0xe701e0e2abbd97f8,
            0xb9119c94f6f698b7, 0xec805f58b193c1c8, 0x0a64bb2d1fb2adf1, 0xde11dd9a5a2d2657,
        ],
    },
    Page {
        name: "glutton-403200-p4.png",
        palette: 0x8504d6ebea9f1140,
        parts: [
            0x0e2b83835bb417b9, 0xa8a94993e523e55f, 0x29d015ba588a26b5, 0x1fc52153e49d96f6,
            0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325,
        ],
    },
    Page {
        name: "bishop_golem-403900-p0.png",
        palette: 0x1dca06ccd4bb43c9,
        parts: [
            0x287ed61561976a13, 0x709113a7b40bd9e4, 0x343e67268a4c1f22, 0x2dfae77c961caa9b,
            0xdd6ad7ddffc0a2a0, 0xf4b0d59a67d8854b, 0x73bdc1a89310d1ce, 0x6ef059176e3783da,
        ],
    },
    Page {
        name: "ivory_stalker-405800-p0.png",
        palette: 0xfcaafe781581ae2b,
        parts: [
            0x2ad4164ab27fbac1, 0x96a168c3ab594c94, 0x2650d328d5cfd691, 0xdb69f36b75281ccb,
            0x61b371e1314871cf, 0x591f1c793d592652, 0x4d689d7b5ec5ad2c, 0x933432545f98eb29,
        ],
    },
    Page {
        name: "brahman-503500-p0.png",
        palette: 0x665638a9c861a1bb,
        parts: [
            0x280e647356a43135, 0x70c61bb8ac86c434, 0x26cbbb19954d2696, 0x7c5fb3817496e594,
            0x591528944d6b7c1e, 0x8a3398829242e10c, 0x0b9d77b8697f8aa6, 0x6182d2fe00fe4b6a,
        ],
    },
    Page {
        name: "brahman-503500-p1.png",
        palette: 0x0a7d3d2626da086d,
        parts: [
            0xb16ac24a1bc3cc31, 0x9cc2bda0ce39e73b, 0xea1c98ea88a0f918, 0xe4bb3ecda208acd5,
            0x4827b0ff62ce1412, 0x6d6a9b08fc54268a, 0x253e0d7ac1ce04a9, 0x970cb81d892b3246,
        ],
    },
    Page {
        name: "brahman-503500-p2.png",
        palette: 0xfd7572fc7fe33327,
        parts: [
            0xdee9ac7e3d452a3f, 0x473f40062cd7e98c, 0x8ce698c9975bf9fe, 0xec2cb7f94921249b,
            0x42996724909b11f3, 0xf1ad06c6b6c7e584, 0xdd5be29d1afaf46a, 0x8748d1529beb3890,
        ],
    },
    Page {
        name: "brahman-503500-p3.png",
        palette: 0xd09a93ce55a932be,
        parts: [
            0x02e06aec29d8abf7, 0x266bfdb52f0492d5, 0x174458b74921a39a, 0x64fb256d039d42d3,
            0x97481124be428555, 0x3baef332a0fb66b0, 0x253b739aaf3ac503, 0xc1210546bc05f413,
        ],
    },
    Page {
        name: "brahman-503500-p4.png",
        palette: 0x3e9ff89be49059ed,
        parts: [
            0x3d38ffae36ca8d0f, 0x2f1301a7f3019539, 0x65a33262533a174a, 0x734192f09c7ad609,
            0x1fa74cfbe3a7875f, 0xb51b3ba4a05ed8ef, 0x567ad0c1a0559c0e, 0xe908d47c57d343e7,
        ],
    },
    Page {
        name: "brahman-503500-p5.png",
        palette: 0x8ae34ef861469649,
        parts: [
            0xc29223e994aa6968, 0x07093d27ed46c3fd, 0x839a4de0f1cfdd4e, 0x827587fb7ec07764,
            0xaa5dc257e6865e86, 0x5ea09eddfb32aaea, 0x93427c3b492b9c62, 0x1f956cf584545f76,
        ],
    },
    Page {
        name: "brahman-503500-p6.png",
        palette: 0x1be82961a8677fa2,
        parts: [
            0xceb30a56742177cf, 0x9fc3a403d11fecd9, 0xc924bffb0d823893, 0x3c9641a65a2bb49c,
            0xe597d9e56350a11c, 0x42ebe689a4f0e1a0, 0x80cc03a226662325, 0x80cc03a226662325,
        ],
    },
    Page {
        name: "anmc_woman_3-521200-p0.png",
        palette: 0x071bbf745127585f,
        parts: [
            0x80672ab7a3a2ed35, 0xf7d5b6d6c39a01c9, 0x55cc0bf21dfd753c, 0xebf16396df59f048,
            0x92dd98797c550e44, 0x45b70ed4e7eb4422, 0xa022773aef5fb464, 0x1ac7a678dbda82aa,
        ],
    },
    Page {
        name: "anmc_woman_3-521200-p1.png",
        palette: 0x354697cd91680b9f,
        parts: [
            0xa79b07f6196a3658, 0x710cd578b1c0cc7a, 0x280928e27e8db6cb, 0x5ccddbc6adfc61fe,
            0x35a484b0a7e8c0c9, 0xc2773dbddd40d0af, 0xb4829dc5a2adb9d3, 0x029d34533aa8fe8b,
        ],
    },
    Page {
        name: "aya-605300-p0.png",
        palette: 0x53e80733c7b2c49b,
        parts: [
            0x0bf458921fbfa303, 0xc1ef6c18191db76b, 0x37736e04a004a4bd, 0x25cefe2528c82f82,
            0x049a8078477f4741, 0xfae78d0df4eeea87, 0xf7e3df9467987690, 0x1c4630fa61985d89,
        ],
    },
    Page {
        name: "aya-605300-p1.png",
        palette: 0x3db5c01d604211b2,
        parts: [
            0x847df62a40d2392a, 0x99b0470951cdd55e, 0xada4143b798c5ee4, 0xa529fb0855aa2205,
            0xe94aeb0b1bda1c6c, 0x07ea416c0dac330c, 0x3783a93336aa36ff, 0xfdb070cd43c5bf39,
        ],
    },
    Page {
        name: "aya_casual-609100-p0.png",
        palette: 0x2b4a698e9de75528,
        parts: [
            0x3512c30f46142a00, 0x4af4da89674bbf16, 0xb77990033ed96e02, 0xfced7f2717d8e669,
            0xcc0b35473ba6c4cb, 0x3be0195fdba12d84, 0x25e4fbad53b3a20a, 0x090f390df6913d93,
        ],
    },
    Page {
        name: "aya_casual-609100-p1.png",
        palette: 0x4944dd235d21ce8a,
        parts: [
            0x6fbea35299c8ff62, 0x22eabd0ac39867c6, 0xbc70ff81856c73db, 0x38fc8c7266a36b30,
            0xf6b2894d3451e9a5, 0x71970d9558e9db08, 0xded3034a733aa5eb, 0xe98d0c9ca050dd72,
        ],
    },
    Page {
        name: "green_and_red_amoeba-102400-p0-alt.png",
        palette: 0x67b9e15189d44e5b,
        parts: [
            0x8b422d804631b897, 0xd22252cd93c5a5a8, 0x35b56c61f58999cc, 0x948a295d2c5633ec,
            0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325, 0xb93a0c83ce3b6325,
        ],
    },
    Page {
        name: "odd_stranger-101000-p1-torso.png",
        palette: 0xb15d18689853ddcc,
        parts: [
            0xf6d272590598fc38, 0xd737c89ddb97c7d1, 0x7c1e2724039fb310, 0x41b5717062885733,
            0x625c04fe321d0314, 0x7422c3491e24ca60, 0xe55dfb392df41fb2, 0x62cd355b5aae6825,
        ],
    },
    Page {
        name: "no9-160127-p0.png",
        palette: 0x387905131483cd0a,
        parts: [
            0xbfd7cdad850273da, 0xfd6c3d1113e1f031, 0xc83d58a070001c3f, 0x0d05f110d234b1b9,
            0xe6ef4772e96cb877, 0xe86ecdc939f88d31, 0x4c54ee56a2beff59, 0x82f793dca684ac24,
        ],
    },
    Page {
        name: "no9-90120-p0.png",
        palette: 0xf8039a7107520756,
        parts: [
            0x083bde1c2debfc96, 0x0bdec7a383a49d01, 0xef9682dc9151a5ef, 0xa9b09326e3d2a6e7,
            0xf50a869b78187bf3, 0xe6b7ebf22f64d23f, 0x8b7f47159135da49, 0xa0498391c20bd660,
        ],
    },
    Page {
        name: "no9-90120-p1.png",
        palette: 0x9da0917670cdb4da,
        parts: [
            0xe2b7e5566cff6e71, 0xddad0ee8c3fe5bfb, 0x0c97b673adb897b1, 0x03d9bc91d67c6d09,
            0xd2ae85674c0cba47, 0xa0cb25a56538bc30, 0xc5340a9ed75e46a5, 0xdf53aa2bb96c1366,
        ],
    },
    Page {
        name: "no9-90120-p2.png",
        palette: 0x87887e58f893fbca,
        parts: [
            0x7142dccf98133262, 0x6444b43a77474cbb, 0x8f074363b386897f, 0xfa8b4cdbed94c0fe,
            0xbd41dcbd8122eb89, 0xb8439b91bbce9792, 0xf6d20b64116f7c31, 0x1a136dcba1ae24d2,
        ],
    },
    Page {
        name: "brahman_tentacle-480117-p0.png",
        palette: 0x0afb09ca27b9502d,
        parts: [
            0x69a1355b2f73fb7b, 0xa6b419dca77c8ee0, 0x411ae08d2a915654, 0x20f6fe228f89b3ff,
            0xa1ccb4797fef6f18, 0xe34917f4662a8b4b, 0x7ccb5d4e427a504f, 0xbc8e654c62f26261,
        ],
    },
    Page {
        name: "brahman_arm-480119-p2.png",
        palette: 0x1140158652fdc49d,
        parts: [
            0x920efa8fd66e9ca0, 0xe5b92b67f243f25a, 0xcfd3ee5fea37534b, 0xe25797b5c4f159d8,
            0x5520c6a0fc12eebe, 0x5c79be6ef7db2070, 0x54177dba6e2d52c8, 0x415d2c051283549e,
        ],
    },
    Page {
        name: "brahman_arm-480120-p4.png",
        palette: 0xbfafc14a7f96a9df,
        parts: [
            0x57c10c32070aa01e, 0x0888a65a42e2ef01, 0x34757a81e00832a6, 0x994e5cf91bae5825,
            0xb2d7d4abc667bb44, 0xf860671c32ac0eb0, 0x5b395eacc6753bd4, 0x97635be7e4329c97,
        ],
    },
    Page {
        name: "flint-3290118-p0.png",
        palette: 0x61d4e5c4554571b6,
        parts: [
            0x4299506d0bf3fc23, 0x36c13919a7cca94e, 0x4c37b8947504147c, 0xf809d08b644a7fa3,
            0x683ebbe66c5600e3, 0x0741d279f7923b7c, 0x3a2f07181eab1af5, 0x0fe9f956619ca639,
        ],
    },
    Page {
        name: "gary-3290121-p0.png",
        palette: 0x2b5d691e49089f6f,
        parts: [
            0x34042105edb7a355, 0xbc1d888837ab9661, 0x2cfcbd2cc75994fe, 0x5b9afb23d684f859,
            0x227dd61331b7428d, 0x759459e4ef045077, 0xb2481f7704840869, 0x25a84e4d7824d491,
        ],
    },
    Page {
        name: "kyle-5220117-p0.png",
        palette: 0x2d5e8a9c422cb3d4,
        parts: [
            0xd024d6b3c3720aac, 0x51fa27f6204e537f, 0x3c02538d1b7ceb7d, 0x2f03f9cee9ac6b50,
            0x3b65351ad7282d52, 0x85242e63335f2c68, 0xadf97baa93b0c7a5, 0x22aa41b8b9fb6b6c,
        ],
    },
    Page {
        name: "eve-4220113-p0.png",
        palette: 0xc35f34550a16ecf8,
        parts: [
            0xb228846678a46748, 0x7e48d68ed03f7908, 0x2df9799d873b560f, 0x1680825ff720c1a4,
            0x8fe79e7259106d6e, 0xe81749583a566d89, 0xde1ff32f872ff502, 0x4ce0dec3c828f2e9,
        ],
    },
    Page {
        name: "eve-4220113-p1.png",
        palette: 0xea7a9946b40bb8ea,
        parts: [
            0x61feee150a5bb3b9, 0xc8e4d4e9704df976, 0xe1bac4f1b95bb208, 0x1930767e281bfc87,
            0x21dce84bacf6742b, 0xc4c38c42f2d465fb, 0xf8760b26dea6b4d1, 0xc0ead1a83ce1226b,
        ],
    },
    Page {
        name: "eve-4220113-p1-alt.png",
        palette: 0x0963cc4380d9c91c,
        parts: [
            0x61feee150a5bb3b9, 0xc8e4d4e9704df976, 0xe1bac4f1b95bb208, 0x1930767e281bfc87,
            0x21dce84bacf6742b, 0xc4c38c42f2d465fb, 0xf8760b26dea6b4d1, 0xc0ead1a83ce1226b,
        ],
    },
];

#[rustfmt::skip]
static BY_PALETTE: &[u16] = &[
    21, 110, 14, 30, 135, 68, 6, 155, 129, 147, 102, 81, 2, 59, 148, 66,
    134, 126, 80, 26, 12, 115, 18, 112, 87, 100, 105, 55, 101, 139, 151, 31,
    28, 152, 95, 36, 50, 121, 23, 114, 136, 143, 43, 19, 38, 138, 132, 51,
    49, 69, 120, 75, 96, 140, 0, 56, 24, 137, 57, 22, 34, 44, 89, 39,
    76, 62, 45, 150, 119, 128, 64, 141, 11, 4, 113, 48, 104, 79, 97, 20,
    65, 46, 53, 63, 86, 125, 91, 146, 116, 10, 133, 13, 94, 82, 88, 108,
    7, 145, 93, 83, 90, 72, 123, 54, 5, 99, 41, 109, 9, 60, 142, 77,
    124, 29, 78, 149, 153, 92, 37, 122, 85, 52, 117, 33, 71, 25, 42, 131,
    111, 74, 27, 118, 17, 67, 61, 47, 8, 16, 107, 84, 32, 1, 3, 73,
    154, 70, 58, 15, 103, 144, 98, 40, 106, 127, 35, 130,
];
