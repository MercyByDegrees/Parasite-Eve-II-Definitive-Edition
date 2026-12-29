//! RecompLauncher and Quiver own executable updates. PE2DE manages optional artwork.
//! The named input arguments are also usable by hand to diagnose disc setup.
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Standalone,
    Direct,
    Launcher,
}

pub fn mode() -> Mode {
    // Quiver's "Open the app's own launcher first" removes the direct-play
    // flag, but keeps both the data directory and mode. A data path alone
    // remains a standalone path override, and an explicit 0 stays off.
    match std::env::var_os("RECOMPLAUNCHER") {
        Some(flag) if flag == "1" => Mode::Direct,
        None if std::env::var_os("RECOMPLAUNCHER_DATA").is_some_and(|d| !d.is_empty())
            && matches!(std::env::var("RECOMPLAUNCHER_MODE").as_deref(), Ok("desktop" | "bigpicture")) =>
        {
            Mode::Launcher
        }
        _ => Mode::Standalone,
    }
}

pub fn managed() -> bool {
    mode() != Mode::Standalone
}

pub const PACK_CHECK: &str = "--pe2de-pack-check";
pub const CANCELLED: u8 = 2;
pub const WITHOUT_TRACKING: u8 = 3;

pub enum Start {
    Play,
    WithoutTracking,
    Cancel,
}

/// The launcher and game each need a winit event loop. Keep the game in the
/// original process RecompLauncher tracks. Only the helper opens a prompt.
pub fn startup(discs: &[PathBuf]) -> Start {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IDCONTINUE, IDTRYAGAIN, MB_CANCELTRYCONTINUE, MB_ICONWARNING, MB_SETFOREGROUND, MessageBoxW,
    };
    loop {
        let result = std::env::current_exe().and_then(|exe| {
            // Local library entries may not have supplied any arguments.
            // Give the helper the exact pair that the game validated.
            let mut command = prompt_command(exe);
            command.arg(PACK_CHECK);
            for (key, path) in ["--disc1=", "--disc2="].into_iter().zip(discs) {
                let mut arg = std::ffi::OsString::from(key);
                arg.push(path);
                command.arg(arg);
            }
            command.status()
        });
        match result {
            Ok(status) if status.code() == Some(CANCELLED.into()) => return Start::Cancel,
            Ok(status) if status.code() == Some(WITHOUT_TRACKING.into()) => return Start::WithoutTracking,
            Ok(status) if status.success() => return Start::Play,
            other => eprintln!("pe2: startup prompts unavailable ({other:?})"),
        }
        if !crate::launcher::needs_sign_in() {
            return Start::Play;
        }
        // A failed helper is not consent to skip the sign-in for this session.
        // SAFETY: both strings are static and NUL-terminated. No owner window yet.
        let choice = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                windows_sys::w!("PE2DE couldn't open RetroAchievements sign-in.\n\nChoose Try Again to sign in, Continue to play without tracking this time, or Cancel to stop."),
                windows_sys::w!("PE2DE - RetroAchievements"),
                MB_CANCELTRYCONTINUE | MB_ICONWARNING | MB_SETFOREGROUND,
            )
        };
        match choice {
            IDTRYAGAIN => continue,
            IDCONTINUE => return Start::WithoutTracking,
            _ => return Start::Cancel,
        }
    }
}

fn prompt_command(exe: PathBuf) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(exe);
    // FreeConsole can leave stale standard handles. Inheriting even one
    // makes Windows fail the spawn with ERROR_INVALID_HANDLE before any UI.
    cmd.creation_flags(0x08000000) // CREATE_NO_WINDOW
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

pub enum StartupPrompt {
    News,
    Install,
    Update(crate::pack_store::Release),
    SignIn,
}

/// Never hold up an installed game for a slow or unreachable catalog.
fn offer(
    installed: bool,
    original: bool,
    check: impl FnOnce() -> Option<std::sync::mpsc::Receiver<crate::pack_store::Release>>,
    timeout: std::time::Duration,
) -> Option<StartupPrompt> {
    if !installed {
        return (!original).then_some(StartupPrompt::Install);
    }
    check()?.recv_timeout(timeout).ok().map(StartupPrompt::Update)
}

pub fn pack_check(discs: [PathBuf; 2]) -> std::process::ExitCode {
    use crate::pack_store;
    let installed = pack_store::installed();
    let prompt = offer(
        installed,
        crate::config::get().original_presentation(),
        pack_store::check_installed,
        std::time::Duration::from_secs(3),
    )
    .or_else(|| crate::launcher::needs_sign_in().then_some(StartupPrompt::SignIn))
    .or_else(|| crate::launcher::news::managed_pending(installed).then_some(StartupPrompt::News));
    let Some(prompt) = prompt else { return std::process::ExitCode::SUCCESS };
    let result = crate::launcher::run(Some(discs), Some(prompt));
    crate::dualsense::rumble::shutdown();
    result
}

/// RecompLauncher combines start.args and the player's Game Settings.
pub fn take_launcher_choice(args: &mut Vec<PathBuf>) -> bool {
    let Some(index) = args.iter().position(|p| p.as_os_str() == "--pe2de-launcher") else { return false };
    args.remove(index);
    true
}

/// Leave positional paths, --play and the normal launcher untouched. Never
/// fill a missing named input from the player's saved [discs] configuration.
pub fn disc_args(args: &[PathBuf]) -> Option<Result<[PathBuf; 2], ()>> {
    let is_disc = |p: &PathBuf| p.to_str().is_some_and(|s| s.starts_with("--disc1=") || s.starts_with("--disc2="));
    if !args.iter().any(is_disc) {
        return None;
    }
    let mut discs = [PathBuf::new(), PathBuf::new()];
    for arg in args {
        let Some((key, path)) = arg.to_str().and_then(|a| a.split_once('=')) else { return Some(Err(())) };
        let slot = match key {
            "--disc1" => &mut discs[0],
            "--disc2" => &mut discs[1],
            _ => return Some(Err(())),
        };
        if path.is_empty() || !slot.as_os_str().is_empty() {
            return Some(Err(()));
        }
        *slot = PathBuf::from(path);
    }
    Some(if args.len() == 2 { Ok(discs) } else { Err(()) })
}

/// A managed card must stay in the folder that RecompLauncher backs up.
pub fn local_card(home: &Path, path: &Path) -> bool {
    path.parent().is_some_and(|dir| dir == home.join("memcards")) && path.file_name().is_some()
}

/// Easy Setup bypasses PE2DE's slot validation. Never silently replace
/// malformed cards or create blank copies of a missing custom card.
pub fn prepare_card(home: &Path, path: &Path) -> bool {
    use crate::runtime::memcard;
    if path == memcard::default_path(home, 0) {
        memcard::create_default(path).is_ok()
    } else {
        local_card(home, path) && memcard::check_image(path).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_survives_stale_console_handles() {
        use windows_sys::Win32::System::Console::{STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
        const CHILD: &str = "PE2_TEST_STALE_HANDLES";
        let exe = std::env::current_exe().unwrap();
        if std::env::var_os(CHILD).is_some() {
            // Only change handles in this isolated process. Simulate a closed
            // console left behind by a desktop launch, with stderr still valid.
            for stream in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE] {
                // SAFETY: SetStdHandle stores the value without dereferencing it.
                assert_ne!(unsafe { SetStdHandle(stream, 0x7fff_fffcusize as _) }, 0);
            }
            let status = prompt_command(exe).args(["--list", "--exact", "no_such_test"]).status();
            if !matches!(status, Ok(s) if s.success()) {
                eprintln!("prompt child failed: {status:?}");
                std::process::exit(1);
            }
            std::process::exit(0);
        }
        let status = std::process::Command::new(exe)
            .args(["--exact", "recomplauncher::tests::prompt_survives_stale_console_handles"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn artwork_is_optional_and_a_slow_or_empty_check_never_prompts() {
        use std::time::Duration;
        assert!(matches!(
            offer(false, false, || panic!("first run should be local"), Duration::ZERO),
            Some(StartupPrompt::Install)
        ));
        assert!(offer(false, true, || panic!("Original needs no pack"), Duration::ZERO).is_none());
        assert!(offer(true, false, || None, Duration::ZERO).is_none());
        let (_tx, rx) = std::sync::mpsc::channel();
        assert!(offer(true, false, || Some(rx), Duration::ZERO).is_none());
        let (tx, rx) = std::sync::mpsc::channel();
        drop(tx);
        assert!(offer(true, false, || Some(rx), Duration::ZERO).is_none());
        let mut checked = false;
        assert!(offer(true, true, || { checked = true; None }, Duration::ZERO).is_none());
        assert!(checked, "Original still checks for updates to an installed pack");
    }

    #[test]
    fn easy_setup_inputs() {
        let parse = |args: &[&str]| disc_args(&args.iter().map(PathBuf::from).collect::<Vec<_>>());
        let first = r"--disc1=D:\My Games\日本語=1.chd";
        let second = r"--disc2=C:\Disc 2.cue";
        let expected = [PathBuf::from(&first[8..]), PathBuf::from(&second[8..])];
        assert_eq!(parse(&[first, second]), Some(Ok(expected.clone())));
        assert_eq!(parse(&[second, first]), Some(Ok(expected)));
        for index in 0..=2 {
            let mut args = vec![PathBuf::from(first), PathBuf::from(second)];
            assert!(!take_launcher_choice(&mut args));
            args.insert(index, "--pe2de-launcher".into());
            assert!(take_launcher_choice(&mut args));
            assert_eq!(disc_args(&args), parse(&[first, second]));
        }
        for args in [
            vec![first],
            vec![first, first],
            vec![first, "--disc2="],
            vec![first, "b.cue"],
            vec![first, second, "--play"],
        ] {
            assert_eq!(parse(&args), Some(Err(())));
        }
        for args in [vec![], vec!["--play"], vec!["a.cue", "b.chd"]] {
            assert_eq!(parse(&args), None);
        }
    }

    #[test]
    fn managed_cards_protect_custom_and_damaged_images() {
        let home = std::env::temp_dir().join(format!("pe2de-managed-{}", std::process::id()));
        let card = crate::runtime::memcard::default_path(&home, 0);
        let custom = home.join("memcards/custom.mcd");
        assert!(!prepare_card(&home, &custom));
        assert!(!custom.exists());
        assert!(prepare_card(&home, &card));
        std::fs::rename(&card, &custom).unwrap();
        assert!(prepare_card(&home, &custom));
        std::fs::write(&card, b"damaged").unwrap();
        assert!(!prepare_card(&home, &card));
        assert_eq!(std::fs::read(&card).unwrap(), b"damaged");
        std::fs::remove_file(card).unwrap();
        std::fs::remove_file(custom).unwrap();
        std::fs::remove_dir(home.join("memcards")).unwrap();
        std::fs::remove_dir(home).unwrap();
    }

    #[test]
    fn managed_settings_and_loose_assets() {
        const CHILD: &str = "PE2_TEST_MANAGED_PROFILE";
        if let Ok(enabled) = std::env::var(CHILD) {
            let home = crate::paths::user_dir();
            let loose = home.join("mods/loose/mod.toml");
            assert!(loose.is_file());
            assert!(!crate::pack_store::is_file(&loose));
            assert!(!crate::pack_store::is_dir(&home.join("mods")));
            assert!(crate::pack_store::read(&loose).is_err());
            assert!(crate::mods::installed().is_empty());
            assert!(!crate::mods::enabled());
            assert!(!crate::runtime::gpu::aya_enabled());
            crate::runtime::gpu::toggle_aya();
            assert!(!crate::runtime::gpu::aya_enabled());
            assert_eq!(crate::config::get().general.retroachievements, Some(enabled == "true"));
            assert_eq!(crate::launcher::needs_sign_in(), enabled == "true");
            return;
        }
        let dir = std::env::temp_dir().join(format!("pe2de-profile-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir_all(dir.join("mods/loose")).unwrap();
        std::fs::write(dir.join("mods/loose/mod.toml"), "enabled = true").unwrap();
        std::fs::create_dir(dir.join("settings")).unwrap();
        for value in ["true", "false"] {
            std::fs::write(dir.join("settings/pe2.toml"), format!("[general]\nretroachievements = {value}\n")).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "recomplauncher::tests::managed_settings_and_loose_assets"])
                .env(CHILD, value)
                .env("RECOMPLAUNCHER", "1")
                .env("RECOMPLAUNCHER_DATA", &dir)
                .env("PE2_MODS", "1")
                // Exercise the signed-out path without touching the user's credential store.
                .env("PE2_LAUNCHER_SHOT", "test")
                .status()
                .unwrap();
            assert!(status.success());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn managed_environment() {
        // Child test processes get isolated environments and OnceLocks.
        const CHILD: &str = "PE2_TEST_MANAGED";
        if let Ok(case) = std::env::var(CHILD) {
            let expected = match case.as_str() {
                "1" => Mode::Direct,
                "quiver" | "quiver-big" => Mode::Launcher,
                _ => Mode::Standalone,
            };
            assert_eq!(mode(), expected);
            let active = expected != Mode::Standalone;
            assert_eq!(managed(), active);
            assert_eq!(crate::paths::user_dir(), Path::new(if active { "managed" } else { "standalone" }));
            if active {
                let online = option_env!("PE2DE_PACK_ORIGIN") == Some("https://packs.pe2de.com");
                assert_eq!(crate::pack_store::available(), online);
                assert_eq!(crate::pack_store::check_installed().is_some(), online);
                assert!(crate::launcher_update::check().is_none());
                assert_eq!(crate::config::get().video.fullscreen, (case != "quiver").then_some(true));
                let data = crate::paths::user_dir();
                assert!(local_card(data, &crate::runtime::memcard::default_path(data, 0)));
                assert!(!local_card(data, Path::new("standalone/memcards/save.mcd")));
                assert!(!local_card(data, Path::new("managed/memcards/../outside.mcd")));
            }
            return;
        }
        for case in ["1", "0", "quiver", "quiver-big", "data-only", "mode-only"] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "recomplauncher::tests::managed_environment"])
                .env(CHILD, case)
                .env_remove("RECOMPLAUNCHER")
                .env("RECOMPLAUNCHER_MODE", "bigpicture")
                .env("RECOMPLAUNCHER_DATA", "managed")
                .env("PE2_HOME", "standalone")
                .env_remove("PE2_LAUNCHER_SHOT");
            match case {
                "1" | "0" => command.env("RECOMPLAUNCHER", case),
                "quiver" => command.env("RECOMPLAUNCHER_MODE", "desktop"),
                "data-only" => command.env_remove("RECOMPLAUNCHER_MODE"),
                "mode-only" => command.env_remove("RECOMPLAUNCHER_DATA"),
                _ => &mut command,
            };
            assert!(command.status().unwrap().success(), "{case}");
        }
    }
}
