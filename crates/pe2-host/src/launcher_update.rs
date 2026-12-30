//! Signed launcher updates. Neither mirror supplies paths or commands.
//! A copy of the old launcher performs the swap after the UI exits.
use ring::signature::{ED25519, UnparsedPublicKey};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Cursor, Read, Write},
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};
const KEY: &[u8; 32] = include_bytes!("launcher-public.ed25519");
pub const VERSION: &str = "1.1.11";
const GITHUB: &str = "https://github.com/MercyByDegrees/Parasite-Eve-II-Divergent-Evolution/releases";
const SITE: &str = "https://pe2de.com/updates";
const ASSET: &str = "PE2DE-windows-x86";
const EXE: &str = "PE2DE.exe";
const MAX: u64 = 96 * 1024 * 1024;
const APPLY: &str = "--apply-launcher-update";
const DIR: &str = ".pe2de-update";
const READY: &str = "PE2DE_UPDATE_READY";
#[derive(Clone, Debug)]
pub struct Offer {
    version: [u32; 3],
    size: u64,
    hash: String,
    record: Vec<u8>,
}
pub(crate) fn version(v: &str) -> Option<[u32; 3]> {
    let digits: [u32; 3] = v.split('.').map(str::parse).collect::<Result<Vec<_>, _>>().ok()?.try_into().ok()?;
    (display(digits) == v).then_some(digits)
}
fn display([a, b, c]: [u32; 3]) -> String {
    format!("{a}.{b}.{c}")
}
impl Offer {
    pub fn label(&self) -> String {
        display(self.version)
    }
    fn parse(record: Vec<u8>, key: &[u8]) -> Option<Self> {
        if record.len() > 512 {
            return None;
        }
        let (msg, sig) = record.split_at_checked(record.len().checked_sub(64)?)?;
        UnparsedPublicKey::new(&ED25519, key).verify(msg, sig).ok()?;
        let mut fields = std::str::from_utf8(msg).ok()?.strip_suffix('\n')?.split('\n');
        if fields.next()? != "PE2DE-LAUNCHER-1" {
            return None;
        }
        let next = version(fields.next()?)?;
        let size = fields.next()?.parse::<u64>().ok()?;
        let hash = fields.next()?.to_owned();
        if fields.next().is_some()
            || next <= version(VERSION)?
            || !(1..=MAX).contains(&size)
            || hash.len() != 64
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        Some(Self { version: next, size, hash, record })
    }
    fn matches(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.size && format!("{:x}", Sha256::digest(bytes)) == self.hash
    }
}
fn fetch(url: &str, limit: u64, timeout: u64) -> Option<Vec<u8>> {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(5)
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(timeout)))
        .build()
        .into();
    let mut response = agent.get(url).header("User-Agent", "PE2DE-Launcher").call().ok()?;
    if response.status() != 200 {
        return None;
    }
    response.body_mut().with_config().limit(limit).read_to_vec().ok()
}
fn latest(get: impl Fn(&str) -> Option<Vec<u8>>, key: &[u8]) -> Option<Offer> {
    [format!("{GITHUB}/latest/download/{ASSET}.release"), format!("{SITE}/{ASSET}.release")]
        .iter()
        .filter_map(|url| Offer::parse(get(url)?, key))
        .max_by_key(|o| o.version)
}
fn package(o: &Offer, get: impl Fn(&str) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let v = o.label();
    [format!("{GITHUB}/download/v{v}/{ASSET}.zip"), format!("{SITE}/{v}/{ASSET}.zip")]
        .iter()
        .find_map(|url| get(url).filter(|data| o.matches(data)))
}
pub fn check() -> Option<Receiver<Offer>> {
    if crate::recomplauncher::managed()
        || !crate::pack_store::available()
        || std::env::var_os("PE2_LAUNCHER_SHOT").is_some()
    {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("launcher-check".into())
        .spawn(move || {
            if let Some(o) = latest(|url| fetch(url, 512, 8), KEY) {
                let _ = tx.send(o);
            }
        })
        .ok()?;
    Some(rx)
}
fn ensure(ok: bool) -> io::Result<()> {
    if ok { Ok(()) } else { Err(io::Error::other("Launcher update verification failed.")) }
}
fn regular(dir: &Path) -> io::Result<()> {
    let m = dir.symlink_metadata()?;
    ensure(
        m.is_dir() && m.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT == 0,
    )
}
fn write_new(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut f = File::create_new(path)?;
    f.write_all(data)?;
    f.sync_all()
}
fn cmd(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.creation_flags(0x08000000).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd
}
fn stage(home: &Path, o: &Offer, bytes: &[u8]) -> io::Result<PathBuf> {
    ensure(o.matches(bytes))?;
    let dir = home.join(DIR);
    fs::create_dir_all(&dir)?;
    regular(&dir)?;
    let stage = dir.join(format!(
        "stage-{}",
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(io::Error::other)?.as_nanos()
    ));
    fs::create_dir(&stage)?;
    write_new(&stage.join("bundle.zip"), bytes)?;
    write_new(&stage.join("bundle.release"), &o.record)?;
    fs::copy(home.join(EXE), stage.join("apply.exe"))?;
    Ok(stage)
}
pub fn start(o: Offer) -> Receiver<Result<PathBuf, String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = (|| {
            ensure(!crate::recomplauncher::managed())?;
            let exe = std::env::current_exe()?;
            ensure(exe.file_name() == Some(EXE.as_ref()))?;
            let bytes = package(&o, |url| fetch(url, o.size, 300))
                .ok_or_else(|| io::Error::other("Unable to verify the download from either mirror."))?;
            stage(exe.parent().unwrap(), &o, &bytes)
        })();
        let _ = tx.send(result.map_err(|e: io::Error| e.to_string()));
    });
    rx
}
pub fn launch(stage: &Path) -> io::Result<()> {
    ensure(!crate::recomplauncher::managed())?;
    cmd(&stage.join("apply.exe")).arg(APPLY).arg(std::process::id().to_string()).spawn()?;
    Ok(())
}
fn allowed(name: &str) -> bool {
    name == EXE
        || name == "recomplauncher.json"
        || name.strip_prefix("licenses/").is_some_and(|n| {
            (n.starts_with("LICENSE") || n.starts_with("THIRD-PARTY"))
                && n.ends_with(".txt")
                && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}
fn extract(stage: &Path, data: &[u8]) -> io::Result<Vec<String>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(data))?;
    ensure((2..=32).contains(&zip.len()))?;
    let mut names = Vec::new();
    let mut remaining = MAX;
    fs::create_dir(stage.join("licenses"))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name = entry.name()?.into_owned();
        ensure(allowed(&name) && entry.is_file() && entry.size() > 0 && entry.size() <= remaining)?;
        let mut f = File::create_new(stage.join(&name))?;
        let count = io::copy(&mut entry.by_ref().take(remaining + 1), &mut f)?;
        ensure(count == entry.size())?;
        remaining -= count;
        f.sync_all()?;
        names.push(name);
    }
    ensure(names.iter().any(|n| n == EXE) && names.iter().any(|n| n == "licenses/THIRD-PARTY-NOTICES.txt"))?;
    names.sort_by_key(|n| n == EXE);
    Ok(names)
}
fn swap(home: &Path, stage: &Path, names: &[String], restart: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let licenses = home.join("licenses");
    fs::create_dir_all(&licenses)?;
    regular(&licenses)?;
    let backup = stage.join("previous");
    fs::create_dir(&backup)?;
    fs::create_dir(backup.join("licenses"))?;
    let mut changed = Vec::new();
    let result = (|| {
        for name in names {
            let dst = home.join(name);
            if dst.try_exists()? {
                ensure(dst.symlink_metadata()?.is_file())?;
                fs::copy(&dst, backup.join(name))?;
            }
            fs::rename(stage.join(name), &dst)?;
            changed.push(name);
        }
        restart()
    })();
    if result.is_err() {
        let mut restored = true;
        for name in changed.iter().rev() {
            let old = backup.join(name);
            let dst = home.join(name);
            restored &= if old.exists() { fs::rename(old, dst) } else { fs::remove_file(dst) }.is_ok();
        }
        if !restored {
            return Err(io::Error::other("Close PE2DE and restore the backup in .pe2de-update."));
        }
    }
    result
}

fn restart(home: &Path, stage: &Path) -> io::Result<()> {
    let mut child = cmd(&home.join(EXE)).current_dir(home).env(READY, stage.file_name().unwrap()).spawn()?;
    for _ in 0..600 {
        if stage.join("ready").exists() {
            return Ok(());
        }
        if child.try_wait()?.is_some() {
            return Err(io::Error::other("The new launcher failed to start."));
        }
        thread::sleep(Duration::from_millis(100));
    }
    child.kill()?;
    child.wait()?;
    Err(io::Error::other("The new launcher did not respond."))
}
// The child acknowledges only after it has drawn the launcher.
pub fn ready() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // If the upgrade rolls back before its first frame, the old launcher
        // must still find its pack. Only migrate after startup is acknowledged.
        if !crate::recomplauncher::managed()
            && let Some(id) = std::env::var(READY).ok().filter(|s| stage_name(s))
        {
            let Ok(exe) = std::env::current_exe() else { return };
            let dir = exe.parent().unwrap().join(DIR).join(id);
            if regular(&dir).is_err() || write_new(&dir.join("ready"), b"ok").is_err() {
                return;
            }
        }
        if let Err(e) = crate::pack_store::migrate_pack(crate::paths::user_dir()) {
            eprintln!("HD Pack migration deferred: {e}");
        }
    });
}
fn stage_name(s: &str) -> bool {
    s.strip_prefix("stage-").is_some_and(|v| v.parse::<u128>().is_ok())
}
pub(crate) fn restarting() -> bool {
    !crate::recomplauncher::managed() && std::env::var(READY).is_ok_and(|s| stage_name(&s))
}
fn apply(parent: u32) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    let helper = std::env::current_exe()?;
    let stage = helper.parent().unwrap();
    ensure(stage.file_name().and_then(|s| s.to_str()).is_some_and(stage_name))?;
    let root = stage.parent().unwrap();
    ensure(root.file_name() == Some(DIR.as_ref()))?;
    regular(root)?;
    regular(stage)?;
    let home = root.parent().unwrap();
    let read = |name: &str, limit: u64| -> io::Result<Vec<u8>> {
        let mut data = vec![];
        File::open(stage.join(name))?.take(limit + 1).read_to_end(&mut data)?;
        ensure(data.len() as u64 <= limit)?;
        Ok(data)
    };
    // SAFETY: request only permission to wait; close the handle before returning.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, parent) };
    if !handle.is_null() {
        let result = unsafe { WaitForSingleObject(handle, 30000) };
        unsafe { CloseHandle(handle) };
        ensure(result == WAIT_OBJECT_0)?;
    }
    ensure(fs::read(&helper)? == fs::read(home.join(EXE))?)?;
    let offer = Offer::parse(read("bundle.release", 512)?, KEY)
        .ok_or_else(|| io::Error::other("Untrusted launcher release."))?;
    let data = read("bundle.zip", MAX)?;
    ensure(offer.matches(&data))?;
    let names = extract(stage, &data)?;
    let result = swap(home, stage, &names, || restart(home, stage));
    if result.is_ok() {
        let _ = fs::remove_file(stage.join("bundle.zip"));
        let _ = fs::remove_file(stage.join("bundle.release"));
    }
    result
}
pub fn entry() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()?.to_str()? != APPLY {
        return None;
    }
    if crate::recomplauncher::managed() {
        return Some(ExitCode::FAILURE);
    }
    let Some(pid) = args.next().and_then(|s| s.to_str()?.parse::<u32>().ok()) else { return Some(ExitCode::FAILURE) };
    Some(match apply(pid) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            crate::show_error(&format!("Launcher update failed. {e}"));
            ExitCode::FAILURE
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    fn signed(k: &Ed25519KeyPair, v: &str) -> Vec<u8> {
        let mut record = format!("PE2DE-LAUNCHER-1\n{v}\n3\n{:x}\n", Sha256::digest(b"abc")).into_bytes();
        record.extend_from_slice(k.sign(&record).as_ref());
        record
    }
    #[test]
    fn verified_mirrors_and_rollback_guard() {
        let k = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let key = k.public_key().as_ref();
        let mut invalid = signed(&k, "99.1.0");
        invalid[0] ^= 1;
        for bad in [signed(&k, VERSION), signed(&k, "1.0.0"), signed(&k, "2.00.0"), invalid.clone(), vec![]] {
            assert!(Offer::parse(bad, key).is_none());
        }
        assert!(latest(|_| None, key).is_none());
        let offer =
            latest(|url| Some(if url.starts_with(GITHUB) { invalid.clone() } else { signed(&k, "9.0.0") }), key)
                .unwrap();
        assert_eq!(offer.label(), "9.0.0");
        let newest =
            latest(|url| Some(signed(&k, if url.starts_with(GITHUB) { "9.10.0" } else { "9.2.0" })), key).unwrap();
        assert_eq!(newest.label(), "9.10.0");
        assert!(package(&offer, |_| Some(b"bad".to_vec())).is_none());
        let got = package(&offer, |url| {
            if url.starts_with(GITHUB) {
                Some(b"bad".to_vec())
            } else {
                assert_eq!(url, "https://pe2de.com/updates/9.0.0/PE2DE-windows-x86.zip");
                Some(b"abc".to_vec())
            }
        });
        assert_eq!(got.unwrap(), b"abc");
    }
    #[test]
    fn install_only_launcher_files() {
        for path in [
            "../PE2DE.exe",
            "licenses/../../settings/pe2.toml",
            "licenses/LICENSE\\..\\x.txt",
            "memcards/a.mcd",
            "licenses/LICENSE.txt:stream.txt",
            "PE2DE.exe.dll",
            "other.json",
            "licenses/recomplauncher.json",
            "recomplauncher.json.exe",
        ] {
            assert!(!allowed(path));
        }
        assert!(allowed("licenses/THIRD-PARTY-NOTICES.txt"));
        assert!(allowed(EXE));
        assert!(allowed("recomplauncher.json"));
    }
    #[test]
    fn rollback_on_failed_restart() {
        let home = std::env::temp_dir().join(format!("pe2de-swap-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let dir = home.join("staging");
        fs::create_dir_all(dir.join("licenses")).unwrap();
        let paths = [String::from("licenses/LICENSE.txt"), String::from("recomplauncher.json"), EXE.to_owned()];
        for name in &paths {
            write_new(&dir.join(name), b"new").unwrap();
        }
        write_new(&home.join(EXE), b"working").unwrap();
        write_new(&home.join("slot1.mcd"), b"save").unwrap();
        assert!(
            swap(&home, &dir, &paths, || {
                assert_eq!(fs::read(home.join(EXE))?, b"new");
                Err(io::Error::other("simulated start failure"))
            })
            .is_err()
        );
        assert_eq!(fs::read(home.join(EXE)).unwrap(), b"working");
        assert!(!home.join(&paths[0]).exists());
        assert!(!home.join(&paths[1]).exists());
        assert_eq!(fs::read(home.join("slot1.mcd")).unwrap(), b"save");
        fs::remove_dir_all(home).unwrap();
    }
}
