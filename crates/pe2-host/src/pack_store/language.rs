//! Game text imported from the player's own regional discs, in
//! `languages/<code>/` of the data folder. This is not a mod folder: only the
//! names `allowed` accepts are read, each must match the SHA-256 recorded in
//! `language.toml`, and only the dialogue, menu, caption and font loaders ask
//! for them. It does not depend on the HD Pack or on the presentation.
//!
//! The pack is read into memory once. An importer replacing the folder while
//! the game runs cannot mix two versions.

use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// The importable languages. English is the US discs' own text, not a pack.
pub const CODES: [&str; 6] = ["en-GB", "fr", "de", "es", "it", "ja"];

const MANIFEST: &str = "language.toml";
const FORMAT: u32 = 1;
const MAX_FILES: usize = 4096;
const MAX_TOML: u64 = 2 << 20;
const MAX_FONT: u64 = 16 << 20;
const MAX_TOTAL: u64 = 48 << 20;

#[derive(serde::Deserialize, serde::Serialize)]
struct Manifest {
    format: u32,
    language: String,
    /// Path (with `/`) -> lowercase SHA-256.
    files: BTreeMap<String, String>,
}

/// What a pack holds, and how many entries its loaders left in English.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub lines: usize,
    pub strings: usize,
    pub captions: usize,
    pub speakers: usize,
    pub skipped: usize,
}

pub struct Pack {
    pub code: &'static str,
    files: BTreeMap<String, Vec<u8>>,
}

/// The pack for a `game_language` setting. None for English.
fn code(setting: Option<&str>) -> Result<Option<&'static str>, String> {
    let wanted = setting.unwrap_or("en").trim();
    if wanted.is_empty() || wanted.eq_ignore_ascii_case("en") {
        return Ok(None);
    }
    let found = CODES.iter().find(|c| c.eq_ignore_ascii_case(wanted));
    found.map(|c| Some(*c)).ok_or_else(|| format!("unknown game language {wanted:?}"))
}

/// Where the pack of `code` is kept.
pub fn dir(home: &Path, code: &str) -> PathBuf {
    home.join("languages").join(code)
}

/// The selected language's pack, or None for the discs' English: none
/// selected, or one missing or damaged.
pub fn active() -> Option<&'static Pack> {
    static PACK: OnceLock<Option<Pack>> = OnceLock::new();
    PACK.get_or_init(|| {
        let setting = crate::config::get().general.game_language.as_deref();
        let read = code(setting).and_then(|code| {
            let Some(code) = code else { return Ok(None) };
            let home = crate::paths::user_dir();
            // The data folder may be a link. What is inside it may not.
            if !is_directory(&home.join("languages")) {
                return Err("not imported".into());
            }
            let pack = Pack::read(&dir(home, code), code)?;
            Ok(Some((pack.check()?, pack)))
        });
        match read {
            Ok(None) => None,
            Ok(Some((s, pack))) => {
                eprintln!(
                    "pe2: game language {}: {} lines, {} texts, {} captions, {} speakers, {} left in English",
                    pack.code, s.lines, s.strings, s.captions, s.speakers, s.skipped
                );
                Some(pack)
            }
            Err(e) => {
                eprintln!("pe2: game language {}: {e}. Playing in English.", setting.unwrap_or("en"));
                None
            }
        }
    })
    .as_ref()
}

/// Whether the importer's folder `dir` is a usable pack of `language`: every
/// check the game makes.
#[allow(dead_code)] // For the launcher's importer.
pub fn verify(dir: &Path, language: &str) -> Result<Summary, String> {
    let code = code(Some(language))?.ok_or("English needs no pack")?;
    Pack::read(dir, code)?.check()
}

/// Completes the importer's staging folder `dir`: checks its language files
/// and writes the manifest, last, so an interrupted import is never a pack.
/// Other files there are left alone and never read by the game.
#[allow(dead_code)] // For the launcher's importer.
pub fn seal(dir: &Path, language: &str) -> Result<Summary, String> {
    let code = code(Some(language))?.ok_or("English needs no pack")?;
    let path = dir.join(MANIFEST);
    if path.symlink_metadata().is_ok() {
        return Err(format!("{} already exists: seal a new staging folder", path.display()));
    }
    let mut names = Vec::new();
    list(dir, "", &mut names)?;
    let files = read_all(dir, names)?;
    let hashes = files.iter().map(|(name, bytes)| (name.clone(), sha(bytes))).collect();
    Pack { code, files }.check()?;
    let manifest = Manifest { format: FORMAT, language: code.into(), files: hashes };
    let text = toml::to_string(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    verify(dir, code)
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The files a language may have. `/` separated plain names, so none can
/// leave the folder, name a drive or stream, or hide an extension.
fn allowed(name: &str) -> bool {
    let plain = |s: &str| {
        !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    };
    if matches!(name, "captions.toml" | "fonts/captions.toml" | "fonts/captions.ttf" | "fonts/captions.otf") {
        return true;
    }
    let Some(stem) = name.strip_suffix(".toml") else { return false };
    let parts: Vec<&str> = stem.split('/').collect();
    (2..=8).contains(&parts.len()) && matches!(parts[0], "text" | "strings") && parts.iter().all(|p| plain(p))
}

// A junction or symbolic link is neither a file nor a directory here.
fn is_directory(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.file_type().is_dir())
}

fn list(root: &Path, inside: &str, out: &mut Vec<String>) -> Result<(), String> {
    if !is_directory(&root.join(inside)) {
        return Err(format!("{}: expected a regular folder", root.join(inside).display()));
    }
    let failed = |e: std::io::Error| format!("{}: {e}", root.join(inside).display());
    for entry in std::fs::read_dir(root.join(inside)).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let file_name = entry.file_name();
        let Some(leaf) = file_name.to_str() else { continue };
        let name = if inside.is_empty() { leaf.to_string() } else { format!("{inside}/{leaf}") };
        let kind = entry.file_type().map_err(failed)?;
        if kind.is_dir() && name.split('/').count() <= 8 {
            if matches!(name.split('/').next(), Some("text" | "strings" | "fonts")) {
                list(root, &name, out)?;
            }
        } else if kind.is_file() && allowed(&name) {
            out.push(name);
        }
    }
    Ok(())
}

/// A regular file of `root`, with no link on the way, of at most `limit` bytes.
fn read_file(root: &Path, name: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut path = root.to_path_buf();
    for part in name.split('/') {
        if !is_directory(&path) {
            return Err(format!("{name}: expected a regular folder"));
        }
        path.push(part);
    }
    if !path.symlink_metadata().is_ok_and(|m| m.file_type().is_file()) {
        return Err(format!("{name}: missing or not a regular file"));
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(&path).map_err(|e| format!("{name}: {e}"))?;
    file.take(limit + 1).read_to_end(&mut bytes).map_err(|e| format!("{name}: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{name}: larger than {limit} bytes"));
    }
    Ok(bytes)
}

fn read_all(root: &Path, names: impl IntoIterator<Item = String>) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut out = BTreeMap::new();
    let mut total = 0;
    for name in names {
        let font = !name.ends_with(".toml");
        let bytes = read_file(root, &name, if font { MAX_FONT } else { MAX_TOML })?;
        if !font && std::str::from_utf8(&bytes).is_err() {
            return Err(format!("{name}: not UTF-8"));
        }
        total += bytes.len() as u64;
        out.insert(name, bytes);
        if out.len() > MAX_FILES || total > MAX_TOTAL {
            return Err("too many files or bytes".into());
        }
    }
    Ok(out)
}

impl Pack {
    fn read(dir: &Path, code: &'static str) -> Result<Pack, String> {
        let bytes = read_file(dir, MANIFEST, MAX_TOML)?;
        let text = String::from_utf8(bytes).map_err(|_| format!("{MANIFEST}: not UTF-8"))?;
        let manifest: Manifest = toml::from_str(&text).map_err(|e| format!("{MANIFEST}: {e}"))?;
        if manifest.format != FORMAT {
            return Err(format!("format {}: import it again", manifest.format));
        }
        if manifest.language != code {
            return Err(format!("the folder holds {:?}", manifest.language));
        }
        if let Some(name) = manifest.files.keys().find(|n| !allowed(n)) {
            return Err(format!("{name:?} is not a language file"));
        }
        let files = read_all(dir, manifest.files.keys().cloned())?;
        for (name, hash) in &manifest.files {
            if sha(&files[name]) != *hash {
                return Err(format!("{name}: does not match {MANIFEST}"));
            }
        }
        Ok(Pack { code, files })
    }

    /// Reads everything as the game's loaders do.
    fn check(&self) -> Result<Summary, String> {
        use crate::mods::{capfont, labels, load_captions, strings, translate};
        let font = capfont::from_language(self)?;
        let (lines, bad_lines) = translate::from_language(self)?;
        let (texts, bad_texts) = strings::from_language(self)?;
        let (captions, bad_captions) = load_captions::from_language(self)?;
        let summary = Summary {
            lines: lines.values().map(|l| l.len()).sum(),
            strings: texts.iter().map(|(_, f)| f.len()).sum(),
            captions: captions.len(),
            speakers: labels::from_language(self)?.len(),
            skipped: bad_lines + bad_texts + bad_captions,
        };
        if self.code == "ja" && font.is_none() {
            return Err("Japanese needs fonts/captions.otf or fonts/captions.ttf".into());
        }
        if summary.lines + summary.strings == 0 {
            return Err("no usable translations".into());
        }
        Ok(summary)
    }

    pub fn bytes(&self, name: &str) -> Option<&[u8]> {
        self.files.get(name).map(Vec::as_slice)
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        std::str::from_utf8(self.bytes(name)?).ok()
    }

    /// The files under `folder/`: their paths inside it, and their text.
    pub fn texts<'a>(&'a self, folder: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.files.keys().filter_map(move |name| {
            let inside = name.strip_prefix(folder)?.strip_prefix('/')?;
            Some((inside, self.text(name)?))
        })
    }

    #[cfg(test)]
    pub(crate) fn of(code: &'static str, files: &[(&str, &[u8])]) -> Pack {
        Pack { code, files: files.iter().map(|(n, b)| (n.to_string(), b.to_vec())).collect() }
    }
}

#[cfg(test)]
mod tests;
