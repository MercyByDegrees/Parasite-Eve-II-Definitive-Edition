//! Offline language installation. Use isolated extractor children because each
//! invocation maps its own PS-X address space and reads its own configuration.
use crate::disc::{
    self,
    iso9660::{self, Region},
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Raise it when an import would come out better than the last release's: the
/// setup step then imports the player's language again.
const IMPORTER: u32 = 1;
const MARKER: &str = "pe2de-import-v1";

pub const OPTIONS: &[(&str, &str)] = &[
    ("en", "Disc default"),
    ("en-GB", "English (PAL)"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("it", "Italiano"),
    ("ja", "Japanese"),
];

/// What an import has done so far, for the launcher to show.
#[derive(Default)]
pub struct Progress {
    language: OnceLock<&'static str>,
    us: AtomicBool,
    region: AtomicBool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Waiting,
    Running,
    Done,
}

impl Progress {
    /// Its steps in order. The discs are read at the same time.
    pub fn steps(&self) -> [(String, Step); 3] {
        let read = |done: &AtomicBool| if done.load(Ordering::Relaxed) { Step::Done } else { Step::Running };
        let (us, region) = (read(&self.us), read(&self.region));
        let matching = if us == Step::Done && region == Step::Done { Step::Running } else { Step::Waiting };
        let language = self.language.get().copied().unwrap_or("language");
        [
            ("Reading the US discs".into(), us),
            (format!("Reading the {language} discs"), region),
            ("Matching the text".into(), matching),
        ]
    }
}

/// The language in English, for messages.
fn english_name(code: &str) -> &'static str {
    match code {
        "fr" => "French",
        "de" => "German",
        "es" => "Spanish",
        "it" => "Italian",
        "ja" => "Japanese",
        _ => "English",
    }
}

/// The name of an installed language, as the settings list it.
pub fn name(code: &str) -> &'static str {
    OPTIONS.iter().find(|(c, _)| *c == code).map_or("The language", |(_, name)| name)
}

pub fn installed() -> Vec<(String, String)> {
    let base = crate::paths::user_dir().join("languages");
    OPTIONS
        .iter()
        .filter(|(code, _)| *code == "en" || base.join(code).join("language.toml").is_file())
        .map(|(code, name)| (code.to_string(), name.to_string()))
        .collect()
}

fn language(region: Region) -> Result<&'static str, String> {
    Ok(match region {
        Region::Usa => return Err("Choose the two discs of the language to import, not your US pair.".into()),
        Region::PalEn => "en-GB",
        Region::PalFr => "fr",
        Region::PalDe => "de",
        Region::PalEs => "es",
        Region::PalIt => "it",
        Region::Japan => "ja",
    })
}

fn pair(mut paths: [PathBuf; 2], source: bool) -> Result<(Region, [PathBuf; 2]), String> {
    let mut ids = Vec::new();
    for path in &mut paths {
        if path.is_relative() {
            *path = crate::paths::user_dir().join(&*path);
        }
        let mut disc = disc::open(path).map_err(|e| format!("Could not open {} ({e})", path.display()))?;
        let (name, _) = iso9660::boot_executable(disc.as_mut()).map_err(|e| e.to_string())?;
        let (region, index) = iso9660::identify_pe2(&name).ok_or_else(|| format!("Unrecognized disc ({name})."))?;
        ids.push((region, index));
    }
    if source && ids[0].1 == 1 {
        paths.swap(0, 1);
        ids.swap(0, 1);
    }
    iso9660::check_pair(ids[0], ids[1]).map_err(|_| "Choose Disc 1 and Disc 2 from the same release.")?;
    if !source && (ids[0].0 != Region::Usa || ids[0].1 != 0) {
        return Err("Set US Disc 1 and Disc 2 in order for gameplay first.".into());
    }
    Ok((ids[0].0, paths))
}

/// Reads `images` into `home` in a child process. An empty error: `stop` was
/// set, since the other pair failed.
fn extract(home: &Path, images: &[PathBuf; 2], parts: &str, stop: &AtomicBool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    fs::create_dir(home).map_err(|e| e.to_string())?;
    let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .args(["--extract", parts])
        .args(images)
        .env("PE2_HOME", home)
        .env("PE2_MODS", "0")
        .env_remove("RECOMPLAUNCHER")
        .env_remove("RECOMPLAUNCHER_DATA")
        .env_remove("PE2_LAUNCHER_SHOT")
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Cannot start disc reader ({e})."))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(()),
            Ok(Some(s)) => return Err(format!("Disc reader failed ({s}). Check the images and available space.")),
            Ok(None) if stop.load(Ordering::Relaxed) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(String::new());
            }
            Ok(None) if start.elapsed() < Duration::from_secs(600) => std::thread::sleep(Duration::from_millis(150)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Disc reader stopped responding. No changes made.".into());
            }
        }
    }
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Puts right what an import that was stopped partway left in `base`: a folder
/// of its temporary files, or the language it was about to replace.
fn recover(base: &Path) {
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        let Some(name) = name.to_str() else { continue };
        // Another import could be running: none takes this long.
        let old = || {
            let changed = entry.metadata().and_then(|m| m.modified()).ok();
            changed.and_then(|t| t.elapsed().ok()).is_some_and(|t| t > Duration::from_secs(3600))
        };
        if name.starts_with(".import-") && old() {
            let _ = fs::remove_dir_all(&path);
        } else if let Some(code) = name.strip_prefix(".previous-")
            && path.join(MARKER).is_file()
        {
            let dest = base.join(code);
            if !dest.exists() {
                let _ = fs::rename(&path, &dest);
            } else if dest.join(MARKER).is_file() {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
}

/// Reads both pairs at the same time, and stops one when the other fails.
fn extract_both(
    (us, game): (&Path, &[PathBuf; 2]),
    (region, other): (&Path, &[PathBuf; 2]),
    parts: &str,
    progress: &Progress,
) -> Result<(), String> {
    let stop = AtomicBool::new(false);
    let read = |home: &Path, images: &[PathBuf; 2], done: &AtomicBool| {
        let result = extract(home, images, parts, &stop);
        if result.is_ok() { done } else { &stop }.store(true, Ordering::Relaxed);
        result
    };
    let results = std::thread::scope(|scope| {
        let us = scope.spawn(|| read(us, game, &progress.us));
        let region = read(region, other, &progress.region);
        [us.join().unwrap_or_else(|_| Err("The disc reader stopped unexpectedly.".into())), region]
    });
    match results.into_iter().filter_map(Result::err).max_by_key(|e| !e.is_empty()) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Imports the language of the discs `other`. `scratch`: where the files read
/// from the discs go meanwhile (about 650 MB), if not beside the languages.
pub fn install(
    game: [PathBuf; 2],
    other: [PathBuf; 2],
    scratch: Option<&Path>,
    progress: &Progress,
) -> Result<(&'static str, usize), String> {
    let (_, game) = pair(game, false)?;
    let (region, other) = pair(other, true)?;
    let code = language(region)?;
    if region == Region::PalEn {
        return Err("Nothing to import: these PAL English discs have the same dialogue as your US discs.".into());
    }
    let _ = progress.language.set(english_name(code));
    let base = crate::paths::user_dir().join("languages");
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    recover(&base);
    let folder = format!(
        ".import-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
    );
    let temp = |parent: &Path| {
        let dir = parent.join(&folder);
        fs::create_dir(&dir).map_err(|e| e.to_string()).map(|()| Temp(dir))
    };
    // The finished language is moved into place, so it is made on that drive.
    let ready = temp(&base)?;
    let read = scratch.map(temp).transpose()?;
    let read = &read.as_ref().unwrap_or(&ready).0;
    let (us, local, out) = (read.join("us"), read.join("region"), ready.0.join("ready"));
    let parts = match code {
        "ja" => "files",
        _ => "files,textures,texts",
    };
    extract_both((&us, &game), (&local, &other), parts, progress)?;
    let lines = pe2_lang_import::import_language(&us.join("dumps"), &local.join("dumps"), &out)?;
    if lines == 0 || !out.join("text").is_dir() {
        return Err("No matching dialogue found.".into());
    }
    let checked = crate::pack_store::language::seal(&out, code)?;
    if checked.lines == 0 {
        return Err("No usable dialogue records. The existing installation was left alone.".into());
    }
    fs::write(out.join(MARKER), format!("{code}\n{}\nimporter {IMPORTER}\n", checked.lines))
        .map_err(|e| e.to_string())?;
    let dest = base.join(code);
    let previous = base.join(format!(".previous-{code}"));
    if previous.exists() {
        return Err(format!(
            "An earlier backup is still present in {}. Check it before importing again.",
            previous.display()
        ));
    }
    let replace = dest.exists();
    if replace {
        if !dest.join(MARKER).is_file() {
            return Err(format!("{} is not a PE2DE import. It was left alone.", dest.display()));
        }
        fs::rename(&dest, &previous).map_err(|e| format!("Could not back up the current import ({e})."))?;
    }
    if let Err(e) = fs::rename(&out, &dest) {
        if replace && fs::rename(&previous, &dest).is_err() {
            return Err(format!("Install failed. Recover the previous language from {}.", previous.display()));
        }
        return Err(format!("Could not install language ({e})."));
    }
    if replace {
        let _ = fs::remove_dir_all(&previous);
    }
    Ok((code, checked.lines))
}

pub fn cli() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(2).map(PathBuf::from).collect();
    let Ok([a, b, c, d]) = <[PathBuf; 4]>::try_from(args) else {
        eprintln!("Usage: PE2DE --import-language US1 US2 LANGUAGE1 LANGUAGE2");
        return ExitCode::FAILURE;
    };
    match install([a, b], [c, d], None, &Progress::default()) {
        Ok((code, count)) => {
            println!("Installed {code} ({count} unique dialogue overrides). Select it in Settings > General.");
            println!("Some text may be missed and stay in English.");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// RecompLauncher's setup step, `--setup-language`: imports the language of
/// the optional discs from Easy Setup, given as `--lang1=` and `--lang2=`
/// next to `--disc1=` and `--disc2=`. It runs again after every update, so it
/// is done at once when there is nothing to import.
pub fn setup() -> ExitCode {
    let base = crate::paths::user_dir().join("languages");
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    match setup_step(&base, &args) {
        Ok(said) => {
            println!("progress 1 {said}");
            ExitCode::SUCCESS
        }
        Err(Refused { input, reason }) => {
            println!("{reason}");
            // Easy Setup marks that row and keeps the other picks.
            if let Some(input) = input {
                println!("wrong-input {input} {reason}");
            }
            ExitCode::FAILURE
        }
    }
}

/// Why setup can't go on, and the picked file that is wrong, if it is one.
#[derive(Debug, PartialEq)]
struct Refused {
    input: Option<&'static str>,
    reason: String,
}

const SET_UP: &str = "Already built";
/// The language Easy Setup last chose. The player's own choice in the
/// settings stays until they give it discs of another language.
const CHOSEN: &str = ".easy-setup";

fn setup_step(base: &Path, args: &[std::ffi::OsString]) -> Result<String, Refused> {
    let picked = |key: &str| {
        let path = args.iter().find_map(|a| a.to_str()?.strip_prefix(key)?.strip_prefix('='));
        path.filter(|p| !p.is_empty()).map(PathBuf::from)
    };
    let failed = |reason: String| Refused { input: None, reason };
    let discs = [picked("--lang1"), picked("--lang2")];
    if discs.iter().all(Option::is_none) {
        let _ = fs::remove_file(base.join(CHOSEN));
        return Ok(SET_UP.into());
    }
    let ids = [region_disc("lang1", discs[0].as_deref())?, region_disc("lang2", discs[1].as_deref())?];
    let code = setup_language(ids)?;
    recover(base);
    let installed = base.join(code).join("language.toml").is_file();
    let marker = fs::read_to_string(base.join(code).join(MARKER)).unwrap_or_default();
    let current = marker.lines().any(|l| l == format!("importer {IMPORTER}"));
    let [Some(one), Some(two)] = discs else {
        // The other file was moved since. What was imported still works.
        if installed {
            return Ok(SET_UP.into());
        }
        let missing = if ids[0].is_none() { 1 } else { 2 };
        return Err(failed(format!(
            "Language Disc {missing} is missing. Press Try Again and add it, or remove the other one to play in English."
        )));
    };
    if installed && current {
        choose(base, code);
        return Ok(SET_UP.into());
    }
    let (Some(us1), Some(us2)) = (picked("--disc1"), picked("--disc2")) else {
        return Err(failed("Choose both US discs. The game plays from them in every language.".into()));
    };
    match import_with_progress([us1, us2], [one, two]) {
        Ok((code, _)) => {
            choose(base, code);
            Ok(format!("{} is ready. Some text may stay in English.", english_name(code)))
        }
        // An update must not keep the player from a game that already works.
        Err(_) if installed => Ok(format!("Kept the {} text imported before", english_name(code))),
        Err(reason) => Err(failed(reason)),
    }
}

/// Which release and disc the player picked for `input`.
fn region_disc(input: &'static str, path: Option<&Path>) -> Result<Option<(Region, usize)>, Refused> {
    let Some(path) = path else { return Ok(None) };
    let id = disc::open(path)
        .ok()
        .and_then(|mut d| iso9660::boot_executable(d.as_mut()).ok())
        .and_then(|(name, _)| iso9660::identify_pe2(&name));
    let reason = "This isn't a Parasite Eve II disc PE2DE can read. Choose a .chd, or a .cue with its .bin tracks beside it.";
    id.map(Some).ok_or_else(|| Refused { input: Some(input), reason: reason.into() })
}

/// The language of the discs picked, when they are a pair PE2DE can import.
fn setup_language(ids: [Option<(Region, usize)>; 2]) -> Result<&'static str, Refused> {
    let mut code = None;
    for (id, input) in ids.into_iter().zip(["lang1", "lang2"]) {
        let Some((region, _)) = id else { continue };
        let wrong = |reason: &str| Refused { input: Some(input), reason: reason.into() };
        code.get_or_insert(match region {
            Region::Usa => return Err(wrong("This is a US disc. Choose a French, German, Italian, Spanish or Japanese one, or remove it.")),
            Region::PalEn => {
                return Err(wrong("The European English discs have the same dialogue as your US discs. Remove this one to play in English."));
            }
            other => language(other).map_err(|e| wrong(&e))?,
        });
    }
    if let [Some(one), Some(two)] = ids {
        use iso9660::PairProblem;
        let wrong = |reason: String| Err(Refused { input: Some("lang2"), reason });
        match iso9660::check_pair(one, two) {
            Err(PairProblem::Mixed(one, two)) => {
                let [one, two] = [one, two].map(|r| language(r).map_or("English", english_name));
                return wrong(format!("Language Disc 1 is {one}, but this one is {two}. Choose two discs of the same language."));
            }
            Err(PairProblem::SameDisc(n)) => {
                return wrong(format!("Both language discs are Disc {}. Choose Disc {} here.", n + 1, 2 - n));
            }
            // import() puts them in order.
            Ok(_) | Err(PairProblem::Reversed) => {}
        }
    }
    code.ok_or(Refused { input: None, reason: "No language disc was chosen.".into() })
}

/// Runs the import, printing where it is for Easy Setup's progress bar.
fn import_with_progress(game: [PathBuf; 2], other: [PathBuf; 2]) -> Result<(&'static str, usize), String> {
    let progress = Progress::default();
    // RecompLauncher clears its own temporary folder, also after a Cancel.
    let scratch = crate::recomplauncher::managed().then(std::env::temp_dir).filter(|d| d.is_dir());
    std::thread::scope(|scope| {
        let import = scope.spawn(|| install(game, other, scratch.as_deref(), &progress));
        let mut last = String::new();
        while !import.is_finished() {
            let steps = progress.steps();
            let done = steps.iter().filter(|s| s.1 == Step::Done).count();
            let now: Vec<_> = steps.into_iter().filter(|s| s.1 == Step::Running).map(|s| s.0).collect();
            // Both pairs of discs are read at the same time.
            let now = if now.len() > 1 { "Reading the discs" } else { now.first().map_or("Matching the text", |s| s) };
            let line = format!("progress {} {now}", [0.05, 0.25, 0.45, 1.0][done]);
            if line != last {
                println!("{line}");
                last = line;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        import.join().unwrap_or_else(|_| Err("The language import stopped unexpectedly.".into()))
    })
}

/// Selects `code` in the settings the first time Easy Setup is given its discs.
fn choose(base: &Path, code: &str) {
    let chosen = base.join(CHOSEN);
    if fs::read_to_string(&chosen).is_ok_and(|c| c.trim() == code) {
        return;
    }
    let path = crate::config::file_path();
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return,
    };
    let selected = with_language(&text, code).is_some_and(|text| crate::launcher::replace_text(&path, &text).is_ok());
    if selected {
        let _ = fs::write(chosen, code);
    }
}

/// The settings file `text` with the game's language changed to `code`.
fn with_language(text: &str, code: &str) -> Option<String> {
    let mut doc = text.parse::<toml_edit::DocumentMut>().ok()?;
    let general = doc.entry("general").or_insert_with(toml_edit::table).as_table_like_mut()?;
    general.insert("game_language", toml_edit::value(code));
    Some(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_takes_only_one_language() {
        let ok = |a, b| setup_language([a, b]);
        let wrong = |a, b| setup_language([a, b]).unwrap_err().input;
        let (es, fr) = (Region::PalEs, Region::PalFr);
        assert_eq!(ok(Some((es, 0)), Some((es, 1))), Ok("es"));
        assert_eq!(ok(Some((es, 1)), Some((es, 0))), Ok("es"));
        assert_eq!(ok(None, Some((fr, 1))), Ok("fr"));
        assert_eq!(wrong(Some((es, 0)), Some((fr, 1))), Some("lang2"));
        assert_eq!(wrong(Some((es, 0)), Some((es, 0))), Some("lang2"));
        assert_eq!(wrong(Some((Region::Usa, 0)), Some((es, 1))), Some("lang1"));
        assert_eq!(wrong(Some((es, 0)), Some((Region::PalEn, 1))), Some("lang2"));
        let same = setup_language([Some((es, 0)), Some((es, 0))]).unwrap_err().reason;
        assert_eq!(same, "Both language discs are Disc 1. Choose Disc 2 here.");
    }

    #[test]
    fn setup_without_language_discs_does_nothing() {
        let base = std::env::temp_dir().join(format!("pe2de-no-language-{}", std::process::id()));
        let args = [r"--disc1=C:\a.chd".into(), r"--disc2=C:\b.chd".into()];
        assert_eq!(setup_step(&base, &args), Ok(SET_UP.into()));
        assert!(!base.exists());
        // RecompLauncher may hand over a file that is gone, or is no disc.
        let missing = [r"--lang1=C:\no such folder\disc.chd".into()];
        assert_eq!(setup_step(&base, &missing).unwrap_err().input, Some("lang1"));
    }

    #[test]
    fn choosing_a_language_keeps_the_other_settings() {
        let text = "# mine\n[general]\ndiscord = false # off\n\n[video]\nscale = 4\n";
        let changed = with_language(text, "de").unwrap();
        assert!(changed.starts_with("# mine\n[general]\ndiscord = false # off\n"));
        assert!(changed.contains("game_language = \"de\"\n"));
        assert!(changed.ends_with("[video]\nscale = 4\n"));
        assert_eq!(with_language("", "fr").unwrap(), "[general]\ngame_language = \"fr\"\n");
        assert_eq!(with_language("not toml", "fr"), None);
    }

    #[test]
    fn a_stopped_import_is_put_right() {
        let base = std::env::temp_dir().join(format!("pe2de-recover-{}", std::process::id()));
        let import = |name: &str| {
            fs::create_dir_all(base.join(name)).unwrap();
            fs::write(base.join(name).join(MARKER), "x").unwrap();
        };
        // es was moved aside and never replaced, fr was replaced
        [".previous-es", ".previous-fr", "fr"].into_iter().for_each(import);
        fs::create_dir_all(base.join(".import-1-1")).unwrap();
        fs::create_dir_all(base.join(".previous-it")).unwrap();
        recover(&base);
        assert!(base.join("es").join(MARKER).is_file() && !base.join(".previous-es").exists());
        assert!(base.join("fr").is_dir() && !base.join(".previous-fr").exists());
        assert!(base.join(".import-1-1").is_dir(), "it could still be running");
        assert!(base.join(".previous-it").is_dir(), "not made by an import");
        fs::remove_dir_all(&base).unwrap();
    }
    #[test]
    fn steps_follow_the_import() {
        let progress = Progress::default();
        let states = || progress.steps().map(|s| s.1);
        assert_eq!(states(), [Step::Running, Step::Running, Step::Waiting]);
        progress.language.set(english_name("es")).unwrap();
        assert_eq!(progress.steps()[1].0, "Reading the Spanish discs");
        progress.region.store(true, Ordering::Relaxed);
        assert_eq!(states(), [Step::Running, Step::Done, Step::Waiting]);
        progress.us.store(true, Ordering::Relaxed);
        assert_eq!(states(), [Step::Done, Step::Done, Step::Running]);
    }

    #[test]
    fn supported_languages_have_unique_local_names() {
        assert!(language(Region::Usa).is_err());
        let codes = [Region::PalEn, Region::PalFr, Region::PalDe, Region::PalEs, Region::PalIt, Region::Japan]
            .map(|region| language(region).unwrap());
        assert_eq!(codes, OPTIONS[1..].iter().map(|o| o.0).collect::<Vec<_>>().as_slice());
    }
}
