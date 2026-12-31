//! Loading captions from another release's discs: a mod's `captions.toml`
//! (see docs/MODDING.md), the captions of the loading screens (date and
//! place) as that release shows them.
//!
//! A caption is a `TextStream` record of the game's executable (main/text.h:
//! a script of glyph indices into the caption font's cell table, where to
//! draw it and its plate). Another release built again (a European one)
//! has its records and scripts elsewhere and may show them otherwise (the
//! French release draws its own captions, in a secondary record, at the
//! bottom right): their bytes cannot be patched into the game's places. So
//! before a caption is shown (`pc_caption_translate`), the record whose
//! script is one the mod knows is pointed at the mod's script, cell table
//! and plate instead, kept in the host's memory. The pictures of the cells
//! the other release adds (its accented letters) come with the mod's
//! `files/` (the captions' font).
//!
//! ```toml
//! cells = "00000a0a1000090a..."  # the cell table (u, v, width, height bytes), hex
//!
//! [[caption]]
//! original = "121e292d..."       # the game's script, hex, without its end byte
//! text = "37452c1e..."           # the one shown instead
//! x = -34                        # where (draw-environment pixels)
//! y = 54
//! line_height = 15
//! box_width = 190                # its plate
//! box_height = 32
//! ```

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

use super::installed;

/// The file of a mod's captions.
const FILE: &str = "captions.toml";

/// The script's end byte (main/text.h `TEXT_STREAM_END`).
const END: u8 = 0xFF;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptionFile {
    cells: String,
    caption: Vec<CaptionEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptionEntry {
    original: String,
    text: String,
    x: i16,
    y: i16,
    line_height: i16,
    box_width: i16,
    box_height: i16,
}

/// The game's `TextStream` (main/text.h), as laid out in its memory.
#[repr(C)]
pub struct TextStream {
    x: i16,
    y: i16,
    tpage_x: i16,
    tpage_y: i16,
    clut_x: i16,
    clut_y: i16,
    char_delay: i16,
    cursor: i16,
    chars: *const u8,
    glyphs: *const u8,
    line_height: i16,
    delay_reload: i16,
    box_width: i16,
    box_height: i16,
}

/// A caption as the mod shows it: its script (with its end byte) and cell
/// table, leaked for the whole run (records point at them).
pub struct Shown {
    chars: &'static [u8],
    cells: &'static [u8],
    /// Drawn from the game's own cells, which `cells` must match (a language
    /// pack brings no picture of its letters).
    own_cells: bool,
    entry: CaptionEntry,
}

/// Cells of the game's caption font (TEXT_CAPTION_GLYPH_CELL_COUNT).
const GAME_CELLS: usize = 70;

/// A European release's script in the game's own cells: the letters that
/// release adds after them made plain. None with one that has no such form.
fn in_game_cells(script: &[u8]) -> Option<Vec<u8>> {
    const A: u8 = 0x00;
    const E: u8 = 0x1E;
    const O: u8 = 0x28;
    const S: u8 = 0x2C;
    const U: u8 = 0x2E;
    const SPACE: u8 = 0x45;
    let mut out = Vec::with_capacity(script.len());
    for &b in script {
        if b == 0xFE {
            out.push(b);
            continue;
        }
        let marked = b & 0x80;
        let plain: &[u8] = match b & 0x7F {
            i if usize::from(i) < GAME_CELLS => &[i],
            0x46 | 0x47 => &[E],
            0x48 => &[U],
            0x49 => &[S, S],
            0x4A => &[SPACE],
            0x4C => &[O],
            0x4D => &[A],
            _ => return None,
        };
        out.extend(plain.iter().map(|i| i | marked));
    }
    Some(out)
}

/// A language pack's captions by the game's script, and how many were left
/// out. The scripts have their end byte.
pub fn from_language(pack: &crate::pack_store::language::Pack) -> Result<(HashMap<Vec<u8>, Shown>, usize), String> {
    let (mut out, mut skipped) = (HashMap::new(), 0);
    let Some(text) = pack.text(FILE) else { return Ok((out, 0)) };
    let file: CaptionFile = toml::from_str(text).map_err(|e| format!("{FILE}: {e}"))?;
    let cells = hex(&file.cells).filter(|c| c.len() >= GAME_CELLS * 4 && c.len() <= 128 * 4 && c.len() % 4 == 0);
    let cells: &'static [u8] = Box::leak(cells.ok_or("captions.toml: not a cell table")?.into_boxed_slice());
    for entry in file.caption {
        let script = |s: &str| hex(s).filter(|s| (1..256).contains(&s.len()) && !s.contains(&END));
        let original = script(&entry.original);
        let shown = script(&entry.text).and_then(|s| in_game_cells(&s)).filter(|s| s.len() < 256);
        let placed = [entry.x, entry.y].iter().all(|v| (-320..=320).contains(v))
            && (1..=64).contains(&entry.line_height)
            && (0..=320).contains(&entry.box_width)
            && (0..=240).contains(&entry.box_height);
        let (Some(original), Some(mut shown), true) = (original, shown, placed) else {
            skipped += 1;
            continue;
        };
        shown.push(END);
        out.insert(original, Shown { chars: Box::leak(shown.into_boxed_slice()), cells, own_cells: true, entry });
    }
    Ok((out, skipped))
}

/// Whether each cell `script` draws is the same in both tables.
fn same_cells(script: &[u8], ours: &[u8], game: &[u8]) -> bool {
    script.iter().filter(|&&b| b < 0xFE).all(|b| {
        let at = usize::from(b & 0x7F) * 4;
        ours.get(at..at + 4).is_some_and(|cell| Some(cell) == game.get(at..at + 4))
    })
}

fn hex(text: &str) -> Option<Vec<u8>> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// The game's script -> the caption shown instead, from the enabled mods
/// (the highest priority's wins).
fn captions() -> &'static HashMap<Vec<u8>, Shown> {
    static CAPTIONS: OnceLock<HashMap<Vec<u8>, Shown>> = OnceLock::new();
    CAPTIONS.get_or_init(|| {
        let mut out = HashMap::new();
        for m in installed().into_iter().filter(|m| m.enabled).rev() {
            let path = m.dir.join(FILE);
            let Ok(text) = crate::pack_store::text(&path) else { continue };
            let file = match toml::from_str::<CaptionFile>(&text) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("pe2: mods: {}: {e}", path.display());
                    continue;
                }
            };
            let Some(cells) = hex(&file.cells).filter(|c| !c.is_empty() && c.len() % 4 == 0) else {
                eprintln!("pe2: mods: {}: cells is not a cell table", path.display());
                continue;
            };
            let cells: &'static [u8] = Box::leak(cells.into_boxed_slice());
            for entry in file.caption {
                let (Some(original), Some(mut script)) = (hex(&entry.original), hex(&entry.text)) else {
                    eprintln!("pe2: mods: {}: a caption is not hex", path.display());
                    continue;
                };
                // every glyph a cell of the table (0xFE: a line break)
                if script.iter().any(|&b| b != 0xFE && usize::from(b & 0x7F) >= cells.len() / 4) {
                    eprintln!("pe2: mods: {}: a caption uses a cell the table lacks", path.display());
                    continue;
                }
                script.push(END);
                out.insert(original, Shown { chars: Box::leak(script.into_boxed_slice()), cells, own_cells: false, entry });
            }
        }
        // The player's game language wins, with or without the HD Pack.
        let language = crate::pack_store::language::active().map(from_language);
        out.extend(language.and_then(Result::ok).unwrap_or_default().0);
        if !out.is_empty() {
            eprintln!("pe2: mods: {} loading captions", out.len());
        }
        out
    })
}

#[cfg(test)]
pub(crate) fn knows(script: &[u8]) -> bool {
    captions().contains_key(script)
}

/// Before caption `stream` is shown: when its script is one a mod gives
/// another for, the record is pointed at that one (its script, cell table,
/// place and plate). The script then is the mod's, so a record is changed
/// once.
#[unsafe(no_mangle)]
pub extern "C" fn pc_caption_translate(stream: *mut TextStream) {
    // Not interrupted while holding the log, a lock or the heap (the first
    // call reads the mods' files).
    let _g = crate::runtime::irq::guard();
    if stream.is_null() || captions().is_empty() {
        return;
    }
    // SAFETY: a caption record of the game's, its script ended by END (read
    // up to 256 bytes).
    let s = unsafe { &mut *stream };
    if s.chars.is_null() {
        return;
    }
    let script: Vec<u8> = (0..256).map(|i| unsafe { *s.chars.add(i) }).take_while(|&b| b != END).collect();
    let Some(shown) = captions().get(&script) else { return };
    if shown.own_cells {
        if s.glyphs.is_null() {
            return;
        }
        // SAFETY: a record whose script a language pack knows is one of the
        // game's own, on its table of GAME_CELLS cells.
        let game = unsafe { std::slice::from_raw_parts(s.glyphs, GAME_CELLS * 4) };
        if !same_cells(shown.chars, shown.cells, game) {
            return;
        }
    } else {
        s.glyphs = shown.cells.as_ptr();
    }
    s.chars = shown.chars.as_ptr();
    s.x = shown.entry.x;
    s.y = shown.entry.y;
    s.line_height = shown.entry.line_height;
    s.box_width = shown.entry.box_width;
    s.box_height = shown.entry.box_height;
    if crate::runtime::trace("text") {
        eprintln!("[text] loading caption {stream:p}: the mod's");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack_store::language::Pack;

    fn caption(original: &str, text: &str, x: i32) -> String {
        format!(
            "[[caption]]\noriginal = '{original}'\ntext = '{text}'\nx = {x}\ny = 54\n\
             line_height = 15\nbox_width = 190\nbox_height = 32\n"
        )
    }

    /// A language pack's captions use the game's cells, the letters the
    /// European releases add made plain; malformed ones are left out.
    #[test]
    fn language_captions_use_the_games_cells() {
        let cells: Vec<u8> = (0..=255).cycle().take(0x4E * 4).collect();
        let cells_hex: String = cells.iter().map(|b| format!("{b:02x}")).collect();
        let text = format!(
            "cells = '{cells_hex}'\n{}{}{}{}{}",
            caption("0102", "4649fe8a", -34),
            caption("0103", "4b", 0),
            caption("0104", "00", 4000),
            caption("0105", "00ff", 0),
            caption("0106", "é0", 0)
        );
        let (shown, skipped) = from_language(&Pack::of("de", &[(FILE, text.as_bytes())])).unwrap();
        assert_eq!((shown.len(), skipped), (1, 4));
        let entry = &shown[&vec![1, 2]];
        assert_eq!(entry.chars, [0x1E, 0x2C, 0x2C, 0xFE, 0x8A, END]);
        assert!(entry.own_cells && entry.entry.x == -34);

        let mut game = cells[..GAME_CELLS * 4].to_vec();
        assert!(same_cells(entry.chars, entry.cells, &game));
        game[0x1E * 4] ^= 1;
        assert!(!same_cells(entry.chars, entry.cells, &game));
        assert!(from_language(&Pack::of("de", &[(FILE, b"cells = '00'\ncaption = []")])).is_err());
    }
}
