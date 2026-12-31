//! The European English release's dialogue (SLES-02558). Its dialogue files
//! have the game's own layout, so a line is the game's line at the same
//! record offset of the same file: no alignment, as the translations need
//! (dialogue.rs). Its text goes under the game's CAP file's hash, which is
//! what PE2PC knows the file by. A line without a match there, or whose
//! text cannot be put in the game's, is left out: the game's English stays.

use std::collections::HashMap;
use std::path::Path;

use crate::Result;
use crate::dialogue::{Line, NOT_READ, controls, lines_of};
use crate::dumps::{literal, read_toml, rel, toml_files};

/// Why `theirs` cannot stand in for the game's line `mine`, if it cannot.
fn refused(mine: &Line, theirs: &Line) -> Option<&'static str> {
    if theirs.original.trim().is_empty() {
        Some("no text there")
    } else if NOT_READ.is_match(&theirs.original) {
        Some("glyphs not read")
    } else if controls(&theirs.original) != controls(&mine.original) {
        Some("controls differ")
    } else {
        None
    }
}

/// Writes the mod's `text/` from the game's and the English release's
/// `dumps/text`; answers how many lines and adds its notes to `report`.
pub fn import(game: &Path, other: &Path, out: &Path, name: &str, report: &mut Vec<String>) -> Result<usize> {
    for dir in [game, other] {
        if !dir.is_dir() {
            return Err(format!("{}: no dialogue extracted (extract texts)", dir.display()).into());
        }
    }
    let (mut count, mut changed) = (0, 0);
    for game_path in toml_files(game, true) {
        let rel = rel(game, &game_path);
        let game_table = read_toml(&game_path)?;
        let Some(cap) = game_table.get("cap").and_then(|c| c.as_str()) else {
            continue; // not a dialogue file (speakers.toml)
        };
        let other_path = other.join(&rel);
        if !other_path.is_file() {
            report.push(format!("{rel}: not in the other release, stays as it is"));
            continue;
        }
        let theirs = lines_of(&read_toml(&other_path)?);
        let mut theirs: HashMap<i64, Line> = theirs.into_iter().map(|l| (l.record, l)).collect();
        let mut text = format!("# {name}: {rel}\ncap = {}\n", toml::Value::from(cap));
        let mut here = 0;
        for mine in lines_of(&game_table) {
            let record = mine.record;
            let Some(line) = theirs.remove(&record) else {
                report.push(format!("{rel} record 0x{record:04X}: no line there, stays as it is"));
                continue;
            };
            if let Some(why) = refused(&mine, &line) {
                report.push(format!(
                    "{rel} record 0x{record:04X}: {why}, stays as it is\n    here:  {:?}\n    there: {:?}",
                    mine.original, line.original
                ));
                continue;
            }
            text += &format!(
                "\n[[line]]\nrecord = 0x{record:04X}\noriginal = {}\ntext = {}\n",
                literal(&mine.original)?,
                literal(&line.original)?
            );
            here += 1;
            changed += usize::from(mine.original != line.original);
        }
        let mut left: Vec<i64> = theirs.into_keys().collect();
        left.sort_unstable();
        report.extend(left.iter().map(|r| format!("{rel} record 0x{r:04X}: a line only there, left out")));
        if here > 0 {
            let dest = out.join("text").join(&rel);
            std::fs::create_dir_all(dest.parent().unwrap_or(out))?;
            std::fs::write(&dest, text)?;
            count += here;
        }
    }
    report.push(format!("{count} lines, {changed} of them not as in the game"));
    Ok(count)
}
