//! Only release metadata is fetched at startup. Both the launcher and the
//! offline game validate the same signed description before trusting new pins.
use super::*;
use ring::signature::{ED25519, UnparsedPublicKey};
use std::io::Write;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const KEY: &[u8; 32] = include_bytes!("pack-public.ed25519");
const MAX_RECORD: u64 = 128 * 1024;
const ACTIVE: &str = "PE2DE-HD.active";
pub(super) const CHUNK: u64 = 32 * 1024 * 1024;

#[derive(Clone)]
pub struct Release {
    version: [u32; 3],
    pub(crate) size: u64,
    pub(super) sha: String,
    pub(super) manifest: String,
    pub(super) chunks: Vec<String>,
    record: Vec<u8>,
}
impl Release {
    pub fn version(&self) -> String {
        let [a, b, c] = self.version;
        format!("{a}.{b}.{c}")
    }
    pub(super) fn path(&self, home: &Path) -> PathBuf {
        home.join(PACK_DIR).join(format!("PE2DE-HD-{}.zip", self.version()))
    }
    // Older launchers kept the archive beside the executable. Only read that
    // layout for a previous install. A loose copy of the new bundled ZIP is
    // an import source, not proof that first-time setup has run.
    pub(super) fn installed_path(&self, home: &Path) -> PathBuf {
        let dst = self.path(home);
        if dst.is_file() {
            return dst;
        }
        if let Some(dir) = legacy_dir(home) {
            let previous = dir.join(dst.file_name().unwrap());
            if previous.is_file() {
                return previous;
            }
        }
        if self.version != Self::baseline().version || home.join(ACTIVE).is_file() {
            let old = home.join(dst.file_name().unwrap());
            if old.is_file() {
                return old;
            }
        }
        dst
    }
    fn parse(raw: Vec<u8>, key: &[u8]) -> Option<Self> {
        if raw.len() as u64 > MAX_RECORD {
            return None;
        }
        let (msg, sig) = raw.split_at_checked(raw.len().checked_sub(64)?)?;
        UnparsedPublicKey::new(&ED25519, key).verify(msg, sig).ok()?;
        let mut lines = std::str::from_utf8(msg).ok()?.strip_suffix('\n')?.split('\n');
        if lines.next()? != "PE2DE-RELEASE-1" {
            return None;
        }
        let version = lines.next()?;
        let parts = version.split('.').map(|v| v.parse::<u32>().ok()).collect::<Option<Vec<_>>>()?;
        let size = lines.next()?.parse::<u64>().ok()?;
        let sha = lines.next()?.to_owned();
        let manifest = lines.next()?.to_owned();
        let chunks: Vec<_> = lines.map(str::to_owned).collect();
        let hex = |s: &String| s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'));
        if size == 0
            || size.div_ceil(CHUNK) != chunks.len() as u64
            || !hex(&sha)
            || !hex(&manifest)
            || !chunks.iter().all(hex)
        {
            return None;
        }
        let digits = parts.try_into().ok()?;
        let [a, b, c] = digits;
        if version != format!("{a}.{b}.{c}") {
            return None;
        }
        Some(Self { version: digits, size, sha, manifest, chunks, record: raw })
    }

    pub(super) fn companion(source: &Path) -> Result<Option<Self>, String> {
        let Some((file, _)) = open_asset(&source.with_extension("release"))? else { return Ok(None) };
        let mut record = Vec::new();
        file.take(MAX_RECORD + 1).read_to_end(&mut record).map_err(invalid)?;
        Self::parse(record, KEY).map(Some).ok_or_else(|| invalid("invalid .release signature"))
    }

    // Pre-1.1.1 portable installs have a root ZIP and no active record.
    pub(super) fn previous() -> Self {
        static PREVIOUS: OnceLock<Release> = OnceLock::new();
        PREVIOUS
            .get_or_init(|| {
                Self::parse(include_bytes!("previous.release").to_vec(), KEY).expect("previous pack signature")
            })
            .clone()
    }
    pub(super) fn baseline() -> Self {
        static BASE: OnceLock<Release> = OnceLock::new();
        BASE.get_or_init(|| Self::parse(include_bytes!("base.release").to_vec(), KEY).expect("built-in pack signature"))
            .clone()
    }
    pub(super) fn current(home: &Path) -> Self {
        Self::current_with_key(home, KEY)
    }
    fn current_with_key(home: &Path, key: &[u8; 32]) -> Self {
        let base = Self::baseline();
        let read = |dir: &Path| {
            let mut record = Vec::new();
            let (file, _) = open_asset(&dir.join(ACTIVE)).ok()??;
            file.take(MAX_RECORD + 1).read_to_end(&mut record).ok()?;
            Self::parse(record, key)
        };
        let legacy = legacy_dir(home).and_then(|dir| read(&dir)).filter(|r| r.installed_path(home).is_file());
        if let Some(active) = [read(home), legacy, read(&home.join(PACK_DIR))]
            .into_iter()
            .flatten()
            .filter(|r| r.version > base.version)
            .max_by_key(|r| r.version)
        {
            return active;
        }
        if !base.installed_path(home).is_file() {
            let previous = Self::previous();
            if previous.installed_path(home).is_file() {
                return previous;
            }
        }
        base
    }
    pub(super) fn newer_than(&self, current: &Self) -> bool {
        self.version > current.version && self.sha != current.sha
    }
    // Called only after the staged or existing archive passed verify_file.
    pub(super) fn activate(&self, home: &Path) -> Result<(), String> {
        self.activate_with_key(home, KEY)
    }
    fn activate_with_key(&self, home: &Path, key: &[u8; 32]) -> Result<(), String> {
        let current = Self::current_with_key(home, key);
        if current.version == self.version && current.sha == self.sha {
            return Ok(());
        }
        if !self.newer_than(&current) {
            return Err("Pack changed during download. Reopen the launcher.".into());
        }
        if self.path(home).metadata().map_err(invalid)?.len() != self.size {
            return Err(invalid("missing or incomplete update"));
        }
        ensure_storage(home)?;
        let dir = home.join(PACK_DIR);
        let dst = dir.join(ACTIVE);
        let tmp = dir.join(format!(".{ACTIVE}.{}.tmp", std::process::id()));
        let mut file = File::create_new(&tmp).map_err(invalid)?;
        let result = (|| {
            file.write_all(&self.record)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, &dst)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result.map_err(invalid)?;
        // Read back the signed selection before retiring anything. A failed
        // cleanup (e.g. an open game) must never undo a successful install.
        let selected = Self::current_with_key(home, key);
        if selected.version != self.version || selected.sha != self.sha {
            return Err("Could not confirm the active pack. Reopen the launcher.".into());
        }
        self.retire(home, &current);
        // Launcher 1.1.4 also left the bundled 1.1.1 behind on upgrade.
        let base = Self::baseline();
        if current.version > base.version {
            self.retire(home, &base);
        }
        Ok(())
    }

    fn retire(&self, home: &Path, old: &Self) {
        // Only a known, signed version at its managed path. No directory
        // sweep, root-level ZIPs, offline sources or links.
        let path = old.path(home);
        if self.newer_than(old) && index(&path, old).is_ok()
            && let Err(e) = std::fs::remove_file(&path)
        {
            eprintln!("Could not remove previous HD Pack {}: {e}", old.version());
        }
    }
}

pub(super) fn latest(origin: &str) -> Option<Release> {
    fetch(origin, KEY)
}

fn fetch(origin: &str, key: &[u8; 32]) -> Option<Release> {
    delivery::tls();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(5)))
        .timeout_connect(Some(Duration::from_secs(3)))
        .build()
        .into();
    let mut response = agent.get(format!("{origin}/latest")).call().ok()?;
    if response.status() != 200 {
        return None;
    }
    let data = response.body_mut().with_config().limit(MAX_RECORD).read_to_vec().ok()?;
    Release::parse(data, key)
}

fn check(home: PathBuf, origin: String, key: [u8; 32]) -> Option<Receiver<Release>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("pack-update".into())
        .spawn(move || {
            let active = Release::current_with_key(&home, &key);
            if !active.installed_path(&home).is_file() {
                return;
            }
            if let Some(next) = fetch(&origin, &key).filter(|r| r.newer_than(&active)) {
                let _ = tx.send(next);
            }
        })
        .ok()?;
    Some(rx)
}
pub fn check_installed() -> Option<Receiver<Release>> {
    check(crate::paths::user_dir().to_path_buf(), delivery::origin()?.to_owned(), *KEY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use sha2::{Digest, Sha256};
    use std::{fs, io::BufRead, net::TcpListener, sync::mpsc::RecvTimeoutError};

    fn pair() -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap()
    }
    fn key() -> [u8; 32] {
        pair().public_key().as_ref().try_into().unwrap()
    }

    #[test]
    #[ignore = "requires local Worker, candidate directory and installed baseline ZIP fixture"]
    fn incremental_install_over_loopback() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let dir = PathBuf::from(std::env::var_os("PE2_CANDIDATE_DIR").unwrap());
        let mut raw = fs::read(dir.join("descriptor.unsigned")).unwrap();
        raw.extend_from_slice(pair().sign(&raw).as_ref());
        let target = Release::parse(raw, &key()).unwrap();
        let home = PathBuf::from(std::env::var_os("PE2_INCREMENTAL_QA").unwrap());
        assert_eq!(home.file_name().unwrap(), "incremental-qa");
        let base = Release::baseline();
        assert!(target.newer_than(&base));
        assert_eq!(Release::current(&home).sha, base.sha);
        assert!(!target.path(&home).exists());
        index(&base.path(&home), &base).unwrap();
        let mut mock = Command::new("node")
            .arg(std::env::var_os("PE2_WORKER_FIXTURE").unwrap())
            .arg(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn().unwrap();
        let mut input = mock.stdin.take().unwrap();
        writeln!(input, "{}", "ab".repeat(32)).unwrap();
        let mut lines = io::BufReader::new(mock.stdout.take().unwrap()).lines();
        let port = lines.next().unwrap().unwrap().parse::<u16>().unwrap();
        let origin = format!("http://127.0.0.1:{port}");
        let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
        let stop = AtomicBool::new(false);
        let total = AtomicU64::new(0);
        let saved = AtomicU64::new(0);
        let pause = |n, size| {
            total.store(size, Ordering::Relaxed);
            saved.store(n, Ordering::Relaxed);
            if n >= 8 * 1024 * 1024 {
                stop.store(true, Ordering::Relaxed);
            }
        };
        let checked = AtomicBool::new(false);
        let assembled = AtomicBool::new(false);
        let verified = AtomicBool::new(false);
        let progress = |stage, n, size| {
            assert!(n <= size);
            if n == size && size > 0 {
                match stage {
                    delivery::PackCheck::Existing => &checked,
                    delivery::PackCheck::Reusing => &assembled,
                    delivery::PackCheck::Final => &verified,
                }.store(true, Ordering::Relaxed);
            }
        };
        let result = delivery::transfer(&target, &agent, &origin, &[0xab; 32], &home, &stop, &pause, &progress);
        assert!(result.unwrap_err().contains("paused"));
        assert!(base.path(&home).is_file());
        assert!(!verified.load(Ordering::Relaxed));
        let planned = total.load(Ordering::Relaxed);
        assert!(planned > 0 && planned < target.size);
        assert!(!target.path(&home).exists());
        assert_eq!(Release::current(&home).sha, base.sha);
        stop.store(false, Ordering::Relaxed);
        let remaining = planned - saved.load(Ordering::Relaxed);
        assert!(remaining < planned);
        let completed = AtomicU64::new(0);
        let report = |n, size| {
            assert_eq!(size, remaining, "ineffective resume or unexpected full chunk retry");
            assert!(n <= size);
            completed.store(n, Ordering::Relaxed);
        };
        delivery::transfer(&target, &agent, &origin, &[0xab; 32], &home, &stop, &report, &progress).unwrap();
        assert!(base.path(&home).is_file());
        assert!(checked.load(Ordering::Relaxed));
        assert!(assembled.load(Ordering::Relaxed));
        assert!(verified.load(Ordering::Relaxed));
        assert_eq!(completed.load(Ordering::Relaxed), remaining);
        println!("Payload received {planned}, including {remaining} after resume");
        writeln!(input, "stats").unwrap();
        let stats = lines.next().unwrap().unwrap();
        println!("Worker requested bytes, requests, layout bytes: {stats}");
        // One interrupted request per parallel worker may have been billed
        // for its entire range even though only a prefix reached the client.
        let requested = stats.split_whitespace().next().unwrap().parse::<u64>().unwrap();
        assert!((planned..=planned + CHUNK * 8).contains(&requested));
        drop(input);
        assert!(mock.wait().unwrap().success());
        target.activate_with_key(&home, &key()).unwrap();
        assert_eq!(Release::current_with_key(&home, &key()).sha, target.sha);
        assert_eq!(Release::current(&home).sha, base.sha);
        assert!(!base.path(&home).exists());
    }

    #[test]
    #[ignore = "requires PE2_CANDIDATE_DIR with descriptor.unsigned and PE2_ORIGINAL_ZIP"]
    fn lossless_repack_matches_original() {
        let dir = PathBuf::from(std::env::var_os("PE2_CANDIDATE_DIR").unwrap());
        let source = PathBuf::from(std::env::var_os("PE2_ORIGINAL_ZIP").unwrap());
        // Test the candidate before release signing. The test signature exists only in memory.
        let mut raw = fs::read(dir.join("descriptor.unsigned")).unwrap();
        raw.extend_from_slice(pair().sign(&raw).as_ref());
        let release = Release::parse(raw, &key()).unwrap();
        let path = dir.join(format!("PE2DE-HD-{}.zip", release.version()));
        let mount = Mount::load(&path, &release).unwrap();
        let mut file = io::BufReader::new(File::open(&path).unwrap());
        let mut buf = vec![0; CHUNK as usize];
        let mut whole = Sha256::new();
        let mut remaining = release.size;
        for hash in &release.chunks {
            let chunk = &mut buf[..remaining.min(CHUNK) as usize];
            file.read_exact(chunk).unwrap();
            assert_eq!(&format!("{:x}", Sha256::digest(&*chunk)), hash);
            whole.update(&*chunk);
            remaining -= chunk.len() as u64;
        }
        assert_eq!(remaining, 0);
        assert_eq!(format!("{:x}", whole.finalize()), release.sha);

        let (zip, manifest) = index(&path, &release).unwrap();
        let header = format!("PE2DE-HD\t{}\n", release.version());
        let (items, _) = assets(Some(&zip), &manifest, &header).unwrap();
        let mut original = Archive::new(io::BufReader::new(File::open(source).unwrap())).unwrap();
        assert_eq!(original.len(), items.len() + 1);
        let mut changed = 0;
        for item in items {
            let name = item.path.to_str().unwrap().replace('\\', "/");
            let mut logical = item.path;
            if name.ends_with(".webp") {
                logical.set_extension("png");
            }
            let (base, len) = mount.entries[&logical];
            let mut reader = Reader { file: mount.file.clone(), base, len, pos: 0 };
            let mut hash = Sha256::new();
            io::copy(&mut reader, &mut hash).unwrap();
            assert_eq!(format!("{:x}", hash.finalize()), item.hash, "{name}");
            if let Ok(mut old) = original.by_name(&name) {
                let mut hash = Sha256::new();
                io::copy(&mut old, &mut hash).unwrap();
                assert_eq!(format!("{:x}", hash.finalize()), item.hash, "{name}");
                continue;
            }
            assert!(name.ends_with(".webp") && !name.ends_with(".idx.webp"), "{name}");
            let old = original.by_name(&logical.to_str().unwrap().replace('\\', "/")).unwrap();
            let png = crate::mods::decode_png(old, true).unwrap();
            reader.rewind().unwrap();
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes.get(8..16), Some(&b"WEBPVP8L"[..]), "{name}");
            let (rgba, w, h) = crate::splash::decode(&bytes).unwrap();
            assert_eq!((w, h), (png.width, png.height), "{name}");
            assert!(png.rgba == rgba, "{name}");
            changed += 1;
            if changed % 500 == 0 {
                println!("Verified {changed} WebP conversions");
            }
        }
        // A later staging archive may already contain only lossless WebP and exempt PNGs.
        let expected = fs::read_to_string(dir.join("updates.tsv")).unwrap().lines().count();
        assert_eq!(changed, expected, "unexpected number of image conversions");
        println!("{} entries verified, {changed} pixel-identical conversions", mount.entries.len());
    }

    fn record(version: &str, data: &[u8], manifest: &[u8]) -> Vec<u8> {
        let sha = Sha256::digest(data);
        let mut bytes =
            format!("PE2DE-RELEASE-1\n{version}\n{}\n{sha:x}\n{:x}\n{sha:x}\n", data.len(), Sha256::digest(manifest))
                .into_bytes();
        bytes.extend_from_slice(pair().sign(&bytes).as_ref());
        bytes
    }
    fn home(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("pe2de-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        path
    }
    fn response(home: &Path, status: u16, bytes: Vec<u8>) -> Option<Release> {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let rx = check(home.to_owned(), origin, key()).unwrap();
        let handle = std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            let mut lines = io::BufReader::new(&socket).lines();
            assert_eq!(lines.next().unwrap().unwrap(), "GET /latest HTTP/1.1");
            for line in lines {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                assert!(!line.to_lowercase().starts_with("x-proof:"));
            }
            write!(socket, "HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", bytes.len())
                .unwrap();
            let _ = socket.write_all(&bytes);
        });
        let result = rx.recv_timeout(Duration::from_secs(7));
        assert!(!matches!(result, Err(RecvTimeoutError::Timeout)));
        handle.join().unwrap();
        result.ok()
    }

    #[test]
    fn baseline_matches_original_pins() {
        let base = Release::baseline();
        assert_eq!(base.version(), "1.1.1");
        assert_eq!(Release::previous().version(), "1.1.0");
        assert!(base.newer_than(&Release::previous()));
        assert_eq!(
            include_str!("../pack_release.txt").lines().collect::<Vec<_>>(),
            [base.size.to_string(), base.sha, base.manifest]
        );
        assert_eq!(include_str!("../pack_chunks.sha256").lines().collect::<Vec<_>>(), base.chunks);
    }

    #[test]
    fn shelter_migrates_signed_pack_and_paused_download_once() {
        let dir = home("shelter-upgrade");
        let old = dir.join(LEGACY_DIR);
        let new = dir.join(PACK_DIR);
        migrate_pack(&dir).unwrap();
        assert!(!new.exists());
        fs::create_dir_all(old.join("Install")).unwrap();
        let (signed, bytes) = fixture("1.10.0");
        let file = "PE2DE-HD-1.10.0.zip";
        fs::write(old.join(file), &bytes).unwrap();
        fs::write(old.join(ACTIVE), &signed).unwrap();
        fs::write(old.join("PE2DE-HD-2.0.0.part"), b"paused").unwrap();
        fs::write(old.join("PE2DE-HD-2.0.0.resume"), b"hints").unwrap();
        fs::write(old.join("Install/source.zip"), b"offline").unwrap();
        let active = Release::current_with_key(&dir, &key());
        assert_eq!(active.installed_path(&dir), old.join(file));
        assert!(!new.exists());
        migrate_pack(&dir).unwrap();
        migrate_pack(&dir).unwrap();
        assert!(!old.exists());
        assert_eq!(offline_source_dir(&dir), new.join("Install"));
        assert_eq!(fs::read(new.join("Install/source.zip")).unwrap(), b"offline");
        assert_eq!(fs::read(new.join("PE2DE-HD-2.0.0.part")).unwrap(), b"paused");
        assert_eq!(fs::read(new.join("PE2DE-HD-2.0.0.resume")).unwrap(), b"hints");
        let active = Release::current_with_key(&dir, &key());
        assert_eq!(active.installed_path(&dir), new.join(file));
        assert!(Mount::load(&new.join(file), &active).is_ok());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shelter_merges_without_overwriting_existing_files() {
        let dir = home("shelter-merge");
        let old = dir.join(LEGACY_DIR);
        let new = dir.join(PACK_DIR);
        fs::create_dir_all(new.join("Install")).unwrap();
        fs::create_dir(&old).unwrap();
        fs::write(new.join("Install/local.zip"), b"mine").unwrap();
        fs::write(old.join("PE2DE-HD-1.1.3.zip"), b"installed").unwrap();
        fs::write(old.join(ACTIVE), b"original").unwrap();
        fs::write(new.join(ACTIVE), b"current").unwrap();
        assert_eq!(migrate_pack(&dir).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(new.join(ACTIVE)).unwrap(), b"current");
        assert_eq!(fs::read(old.join(ACTIVE)).unwrap(), b"original");
        assert!(old.join("PE2DE-HD-1.1.3.zip").exists());
        fs::remove_file(new.join(ACTIVE)).unwrap();
        migrate_pack(&dir).unwrap();
        assert!(!old.exists());
        assert_eq!(fs::read(new.join("Install/local.zip")).unwrap(), b"mine");
        assert_eq!(fs::read(new.join(ACTIVE)).unwrap(), b"original");
        assert_eq!(fs::read(new.join("PE2DE-HD-1.1.3.zip")).unwrap(), b"installed");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shelter_skips_unrelated_directories_and_blocked_destinations() {
        let dir = home("shelter-blocked");
        let old = dir.join(LEGACY_DIR);
        fs::create_dir(&old).unwrap();
        fs::write(old.join("notes.txt"), b"personal").unwrap();
        migrate_pack(&dir).unwrap();
        assert!(old.is_dir());
        let base = Release::baseline();
        let zip = old.join(base.path(&dir).file_name().unwrap());
        fs::write(&zip, b"archive").unwrap();
        fs::write(dir.join(PACK_DIR), b"blocked").unwrap();
        assert!(migrate_pack(&dir).is_err());
        assert_eq!(base.installed_path(&dir), zip);
        assert_eq!(fs::read(old.join("notes.txt")).unwrap(), b"personal");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn root_install_survives_until_the_nested_upgrade_is_ready() {
        let dir = home("older-layout");
        let base = Release::baseline();
        let old = Release::previous();
        let source = dir.join(base.path(&dir).file_name().unwrap());
        fs::write(&source, b"local installer").unwrap();
        assert_eq!(Release::current(&dir).installed_path(&dir), base.path(&dir));
        assert!(!dir.join(PACK_DIR).exists());
        let legacy = dir.join(old.path(&dir).file_name().unwrap());
        fs::write(&legacy, b"legacy").unwrap();
        assert_eq!(Release::current(&dir).installed_path(&dir), legacy);
        ensure_storage(&dir).unwrap();
        assert_eq!(Release::current(&dir).installed_path(&dir), legacy);
        fs::write(base.path(&dir), b"new").unwrap();
        assert_eq!(Release::current(&dir).installed_path(&dir), base.path(&dir));
        assert_eq!(fs::read(&legacy).unwrap(), b"legacy");
        assert_eq!(fs::read(&source).unwrap(), b"local installer");
        for f in [legacy, source, base.path(&dir)] {
            fs::remove_file(f).unwrap();
        }
        fs::remove_dir(dir.join(PACK_DIR)).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn first_run_skips_the_request_and_offline_is_silent() {
        let dir = home("first-run");
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        server.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let quiet = || {
            assert!(matches!(
                check(dir.clone(), origin.clone(), *KEY).unwrap().recv_timeout(Duration::from_secs(7)),
                Err(RecvTimeoutError::Disconnected)
            ))
        };
        quiet();
        assert_eq!(server.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(server);
        assert!(!dir.join(PACK_DIR).exists());
        ensure_storage(&dir).unwrap();
        let path = Release::baseline().path(&dir);
        fs::write(&path, b"installed").unwrap();
        quiet();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir.join(PACK_DIR)).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn no_offer_for_errors_stale_or_bad_metadata() {
        let dir = home("no-offer");
        ensure_storage(&dir).unwrap();
        let path = Release::baseline().path(&dir);
        fs::write(&path, b"installed").unwrap();
        let mut tampered = record("2.0.0", b"x", b"y");
        tampered[16] ^= 1;
        for (status, body) in [
            (204, vec![]),
            (503, vec![]),
            (200, tampered),
            (200, vec![1; MAX_RECORD as usize + 1]),
            (200, record("1.1.1", b"x", b"y")),
            (200, record("1.1.0", b"x", b"y")),
            (200, record("1.0.9", b"x", b"y")),
            (200, record("01.2.0", b"x", b"y")),
            (200, record("1.2", b"x", b"y")),
        ] {
            assert!(response(&dir, status, body).is_none());
        }
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir.join(PACK_DIR)).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    fn fixture(version: &str) -> (Vec<u8>, Vec<u8>) {
        let manifest = format!("PE2DE-HD\t{version}\n{:x}\t3\taya.png\n", Sha256::digest(b"art"));
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("PE2DE-HD.tsv", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file("aya.png", options).unwrap();
        zip.write_all(b"art").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        (record(version, &bytes, manifest.as_bytes()), bytes)
    }

    #[test]
    fn only_retire_previous_managed_pack_after_successful_switch() {
        let dir = home("retire");
        ensure_storage(&dir).unwrap();
        let (record, bytes) = fixture("1.1.2");
        let old = Release::parse(record, &key()).unwrap();
        let archive = old.path(&dir);
        let offline = dir.join(archive.file_name().unwrap());
        fs::write(&archive, &bytes).unwrap();
        fs::write(&offline, &bytes).unwrap();
        old.activate_with_key(&dir, &key()).unwrap();
        let (record, bytes) = fixture("1.1.3");
        let next = Release::parse(record, &key()).unwrap();
        assert!(next.activate_with_key(&dir, &key()).is_err());
        verify_file(&archive, &old, |_, _| {}).unwrap();
        let dst = next.path(&dir);
        fs::write(&dst, &bytes).unwrap();
        verify_file(&dst, &next, |_, _| {}).unwrap();
        next.activate_with_key(&dir, &key()).unwrap();
        assert!(!archive.exists());
        verify_file(&offline, &old, |_, _| {}).unwrap();
        assert_eq!(Release::current_with_key(&dir, &key()).sha, next.sha);
        fs::hard_link(&offline, &archive).unwrap();
        next.retire(&dir, &old);
        assert!(archive.is_file() && offline.is_file());
        for f in [archive, offline, dst, dir.join(PACK_DIR).join(ACTIVE)] {
            fs::remove_file(f).unwrap();
        }
        fs::remove_dir(dir.join(PACK_DIR)).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn newer_offer_requires_verified_install_and_survives_reopen() {
        let dir = home("newer");
        ensure_storage(&dir).unwrap();
        let old = Release::baseline().path(&dir);
        fs::write(&old, b"original").unwrap();
        let (signed, bytes) = fixture("1.10.0");
        assert!(Release::parse(signed.clone(), KEY).is_none());
        let next = response(&dir, 200, signed.clone()).unwrap();
        assert_eq!(next.version(), "1.10.0");
        assert!(next.activate(&dir).is_err());
        let active = dir.join(PACK_DIR).join(ACTIVE);
        assert!(!active.exists());
        let dst = next.path(&dir);
        fs::write(&dst, &bytes).unwrap();
        verify_file(&dst, &next, |_, _| {}).unwrap();
        next.activate_with_key(&dir, &key()).unwrap();
        assert!(active.is_file() && !dir.join(ACTIVE).exists());
        let reopened = Release::current_with_key(&dir, &key());
        assert_eq!(reopened.version(), "1.10.0");
        assert!(Mount::load(&dst, &reopened).unwrap().entries.contains_key(Path::new("aya.png")));
        assert!(response(&dir, 200, signed).is_none());
        assert!(response(&dir, 200, record("1.9.0", b"x", b"y")).is_none());
        assert_eq!(fs::read(&old).unwrap(), b"original");
        fs::write(&active, b"bad").unwrap();
        assert_eq!(Release::current_with_key(&dir, &key()).version(), "1.1.1");
        for f in [old, dst, active] {
            fs::remove_file(f).unwrap();
        }
        fs::remove_dir(dir.join(PACK_DIR)).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
