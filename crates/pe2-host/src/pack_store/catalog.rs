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
        if !dst.is_file() && (self.version != Self::baseline().version || home.join(ACTIVE).is_file()) {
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
        if let Some(active) = [read(home), read(&home.join(PACK_DIR))]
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
    // A failure before the final same-volume rename leaves the previous
    // version active. Never touch the previous archive on an upgrade.
    pub(super) fn activate(&self, home: &Path) -> Result<(), String> {
        let current = Self::current(home);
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
        result.map_err(invalid)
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

    #[test]
    fn newer_offer_requires_verified_install_and_survives_reopen() {
        let dir = home("newer");
        ensure_storage(&dir).unwrap();
        let old = Release::baseline().path(&dir);
        fs::write(&old, b"original").unwrap();
        let manifest = format!("PE2DE-HD\t1.10.0\n{:x}\t3\taya.png\n", Sha256::digest(b"art"));
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("PE2DE-HD.tsv", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file("aya.png", options).unwrap();
        zip.write_all(b"art").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let signed = record("1.10.0", &bytes, manifest.as_bytes());
        assert!(Release::parse(signed.clone(), KEY).is_none());
        let next = response(&dir, 200, signed.clone()).unwrap();
        assert_eq!(next.version(), "1.10.0");
        assert!(next.activate(&dir).is_err());
        let active = dir.join(PACK_DIR).join(ACTIVE);
        assert!(!active.exists());
        let dst = next.path(&dir);
        fs::write(&dst, &bytes).unwrap();
        verify_file(&dst, &next, |_, _| {}).unwrap();
        next.activate(&dir).unwrap();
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
