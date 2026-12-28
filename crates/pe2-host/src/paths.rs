//! Where the player's files go: the settings (pe2.toml), the default memory
//! cards, screenshots and the game's log.
//!
//! RecompLauncher owns the data path during managed runs. Otherwise
//! the files live in one folder, the first of:
//!
//! 1. `PE2_HOME`, when set;
//! 2. `RECOMPLAUNCHER_DATA`, when set: the game's data folder when
//!    RecompLauncher starts it;
//! 3. the executable's folder for a PE2DE release, an existing portable
//!    installation or an executable that already has a local pe2.toml;
//! 4. an existing working-directory or system profile for legacy builds;
//! 5. the executable's folder by default.
//!
//! The folder is created when something is first written there.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const SETTINGS: &str = "settings/pe2.toml";
const LEGACY_SETTINGS: &str = "pe2.toml";

fn has_settings(dir: &Path) -> bool {
    dir.join(SETTINGS).is_file() || dir.join(LEGACY_SETTINGS).is_file()
}

/// Next to pe2.exe, makes the executable's folder the data folder.
pub const PORTABLE: &str = "portable.txt";

/// The folder of the player's files.
pub fn user_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let var = |name: &str| std::env::var_os(name).filter(|d| !d.is_empty());
        if crate::recomplauncher::managed() {
            return var("RECOMPLAUNCHER_DATA").map(PathBuf::from)
                .unwrap_or_else(|| exe_dir().unwrap_or_default().join("recompdata"));
        }
        if let Some(dir) = var("PE2_HOME").or_else(|| var("RECOMPLAUNCHER_DATA")) {
            return PathBuf::from(dir);
        }
        default_dir(exe_dir(), std::env::current_dir().ok(), system_dir())
    })
}

fn default_dir(exe: Option<PathBuf>, cwd: Option<PathBuf>, system: Option<PathBuf>) -> PathBuf {
    // A newly unpacked distribution must not adopt a different install's
    // settings or memory cards, even when launched from its working directory.
    if let Some(dir) = &exe
        && (dir.join("licenses").is_dir() || dir.join(PORTABLE).is_file() || has_settings(dir))
    {
        return dir.clone();
    }
    [cwd, system].into_iter().flatten().find(|d| has_settings(d)).or(exe).unwrap_or_default()
}

#[test]
fn release_is_portable_without_an_extra_marker_file() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("pe2de-portable-{}", std::process::id()));
    let exe = root.join("release");
    fs::create_dir_all(exe.join("licenses")).unwrap();
    fs::write(root.join(LEGACY_SETTINGS), b"another install").unwrap();
    assert_eq!(default_dir(Some(exe.clone()), Some(root.clone()), Some(root.clone())), exe);
    fs::remove_dir(exe.join("licenses")).unwrap();
    assert_eq!(default_dir(Some(exe.clone()), None, Some(root.clone())), root);
    let path = settings_at(&root);
    assert_eq!(path, root.join(SETTINGS));
    assert_eq!(fs::read(&path).unwrap(), b"another install");
    assert!(!root.join(LEGACY_SETTINGS).exists());
    assert_eq!(default_dir(Some(root.clone()), None, Some(exe.clone())), root);
    fs::write(root.join(LEGACY_SETTINGS), b"stale").unwrap();
    assert_eq!(fs::read(settings_at(&root)).unwrap(), b"another install");
    assert_eq!(fs::read(root.join(LEGACY_SETTINGS)).unwrap(), b"stale");
    fs::remove_file(root.join(SETTINGS)).unwrap();
    fs::remove_file(root.join(LEGACY_SETTINGS)).unwrap();
    fs::remove_dir(root.join("settings")).unwrap();
    assert_eq!(default_dir(Some(exe.clone()), None, Some(root.clone())), exe);
    fs::remove_dir(exe).unwrap();
    fs::remove_dir(root).unwrap();
}

/// Whether the data folder is the executable's own folder (portable setup,
/// e.g. `portable.txt` next to `pe2.exe` and no override pointing elsewhere).
pub fn is_portable() -> bool {
    exe_dir().is_some_and(|d| user_dir() == d)
}

/// The executable's folder.
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// The system's folder for this program's data, if the system names one.
fn system_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        var("APPDATA").map(|d| d.join("PE2PC"))
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|d| d.join("Library/Application Support/PE2PC"))
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|d| d.join(".local/share"))).map(|d| d.join("pe2pc"))
    }
}

/// `name` inside the folder of the player's files, creating the folder.
pub fn user_file(name: &str) -> PathBuf {
    let _ = std::fs::create_dir_all(user_dir());
    user_dir().join(name)
}

/// The settings file (which may not exist yet).
pub fn settings() -> PathBuf {
    settings_at(user_dir())
}

// Move old portable files only if the destination is still absent. Never
// replace the player's current settings, even if two launchers race.
pub(crate) fn migrate(old: &Path, new: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    std::fs::create_dir_all(new.parent().unwrap())?;
    let wide = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (src, dst) = (wide(old), wide(new));
    // SAFETY: NUL-terminated UTF-16 buffers remain alive for the call.
    if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn settings_at(home: &Path) -> PathBuf {
    let path = home.join(SETTINGS);
    let old = home.join(LEGACY_SETTINGS);
    if !path.is_file() && old.is_file() && migrate(&old, &path).is_err() && !path.is_file() {
        // A read-only installation can still load its existing configuration.
        return old;
    }
    path
}

/// Keep one previous attempt so a retry doesn't erase the failed startup.
pub fn new_log() -> std::io::Result<std::fs::File> {
    new_log_at(user_dir())
}

fn new_log_at(home: &Path) -> std::io::Result<std::fs::File> {
    let dir = home.join("logs");
    std::fs::create_dir_all(&dir)?;
    let current = dir.join("pe2.log");
    let previous = dir.join("pe2.previous.log");
    if current.is_file() {
        let _ = std::fs::rename(&current, &previous);
    } else if home.join("pe2.log").is_file() {
        let _ = migrate(&home.join("pe2.log"), &previous);
    }
    std::fs::File::create(current)
}

#[test]
fn clean_install_and_log_rotation() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("pe2de-logs-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    assert_eq!(settings_at(&root), root.join(SETTINGS));
    assert!(!root.join("settings").exists());
    fs::write(root.join("pe2.log"), b"legacy").unwrap();
    drop(new_log_at(&root).unwrap());
    assert!(!root.join("pe2.log").exists());
    assert_eq!(fs::read(root.join("logs/pe2.previous.log")).unwrap(), b"legacy");
    fs::write(root.join("logs/pe2.log"), b"first try").unwrap();
    drop(new_log_at(&root).unwrap());
    assert_eq!(fs::read(root.join("logs/pe2.previous.log")).unwrap(), b"first try");
    assert_eq!(fs::metadata(root.join("logs/pe2.log")).unwrap().len(), 0);
    fs::write(root.join(LEGACY_SETTINGS), b"preserve").unwrap();
    fs::write(root.join("settings"), b"blocked").unwrap();
    assert_eq!(settings_at(&root), root.join(LEGACY_SETTINGS));
    fs::remove_dir_all(root).unwrap();
}

/// Opens the folder of the player's files in the system's file manager,
/// starting it on a thread of its own (starting a program can take a
/// moment, which the launcher's window would otherwise hang for).
/// `failed` gets why, if it could not be started.
pub fn open_user_dir(failed: impl FnOnce(String) + Send + 'static) {
    let _ = std::fs::create_dir_all(user_dir());
    open_dir(user_dir().to_path_buf(), failed);
}

/// Opens `dir` in the system's file manager, as open_user_dir does.
pub fn open_dir(dir: PathBuf, failed: impl FnOnce(String) + Send + 'static) {
    open_with_system(dir.into_os_string(), failed);
}

/// Hands `target` (a folder or a web address) to what the system opens it
/// with: Explorer on Windows (also under Wine, which passes addresses on to
/// the browser), `open` on macOS, `xdg-open` elsewhere.
fn open_with_system(target: std::ffi::OsString, failed: impl FnOnce(String) + Send + 'static) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::thread::spawn(move || {
        use std::process::Stdio;
        // Not the standard handles: a launcher without a console has none
        // that are valid to pass on, and starting the program would fail.
        let started = std::process::Command::new(program)
            .arg(&target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Err(e) = started {
            failed(format!("{program} {}: {e}", target.to_string_lossy()));
        }
    });
}
