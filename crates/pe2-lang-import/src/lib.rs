//! Makes a language mod for the USA game from extracts of the player's own
//! discs (`pe2 --extract`): the importer, without its window (the `gui`
//! feature, on by default, is only for the pe2-lang-import program). Nothing
//! of the game is in it. See README.md for what a mod holds.

mod dialogue;
mod dumps;
mod english;
pub mod import;
mod japanese;
pub mod lang;
mod py;
mod release;
mod strings;

use std::path::Path;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The USA disc 1's executable.
const GAME: &str = "SLUS_010.42";

/// Makes the language mod in `out` from the USA game's dumps `game` and
/// another release's `other` (each the `dumps` folder of an extract, the
/// one that holds `files`), which release it is read from its executable.
/// Answers how many lines of dialogue it has; none is an error.
///
/// Both extracts need the parts:
/// - Japanese: `files`;
/// - European English: `files,texts`;
/// - French, German, Spanish, Italian: `files,textures,texts`.
///
/// `out` is made if missing. Its `text`, `strings`, `files` and `fonts`
/// folders and `captions.toml` are removed first, and an error can leave it
/// half made: give it a folder of its own and move it in place on success.
/// `out` may not be, hold or be in `game` or `other`.
pub fn import_language(game: &Path, other: &Path, out: &Path) -> std::result::Result<usize, String> {
    apart(out, &[game, other])?;
    let version = dumps::Version::open(game).map_err(|e| e.to_string())?;
    if !version.exe_name.eq_ignore_ascii_case(GAME) {
        return Err(format!("{}: {} is not the USA game ({GAME})", game.display(), version.exe_name));
    }
    let made = import::make(game, other, out, None).map_err(|e| e.to_string())?;
    if made.lines == 0 {
        return Err(format!("{}: no line of dialogue matches the USA game's", other.display()));
    }
    Ok(made.lines)
}

/// Checks that clearing `out` cannot touch `inputs`, nor `out` add to them.
fn apart(out: &Path, inputs: &[&Path]) -> std::result::Result<(), String> {
    let full = std::path::absolute(out).map_err(|e| format!("{}: {e}", out.display()))?;
    // `out` may not exist yet: the nearest folder that does
    let Some((near, real)) = full.ancestors().find_map(|a| Some((a, a.canonicalize().ok()?))) else {
        return Err(format!("{}: no such drive", out.display()));
    };
    for input in inputs {
        let input_real = input.canonicalize().map_err(|e| format!("{}: {e}", input.display()))?;
        if real.starts_with(&input_real) || (near == full && input_real.starts_with(&real)) {
            return Err(format!("{}: the output must be apart from the dumps {}", out.display(), input.display()));
        }
    }
    Ok(())
}
