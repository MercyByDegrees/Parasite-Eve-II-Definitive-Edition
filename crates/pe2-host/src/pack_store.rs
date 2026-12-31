//! The installed ZIP64 is read in place. Each movie gets an independent,
//! bounded, seekable reader. Keep the archive handle open through a game session.
use crate::hd_pack::*;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

mod catalog;
mod delivery;
pub mod language;
mod local;
pub use catalog::{Release, check_installed};
pub use delivery::{PackCheck, available, download, saved_bytes};
pub use local::import_zip;

const PACK_DIR: &str = "DivergentEvolution";
const LEGACY_DIR: &str = "DefinitiveEdition";

fn regular_directory(path: &Path) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    match path.symlink_metadata() {
        Ok(m) => Ok(m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

// Read-only fallback for direct play, the first frame of an upgrade, or a
// locked directory. Never follow a junction to another installation.
fn legacy_dir(home: &Path) -> Option<PathBuf> {
    let dir = home.join(LEGACY_DIR);
    regular_directory(&dir).unwrap_or(false).then_some(dir)
}

/// The launcher calls this after acknowledging startup. No ZIP copy or
/// recursive deletion. A failed move can be retried on the next launch.
pub(crate) fn migrate_pack(home: &Path) -> io::Result<()> {
    use crate::paths::migrate;
    use std::fs;
    let old = home.join(LEGACY_DIR);
    if !regular_directory(&old)? {
        return Ok(());
    }
    let new = home.join(PACK_DIR);
    let mut entries = fs::read_dir(&old)?.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()?;
    if entries.is_empty() {
        return fs::remove_dir(old);
    }
    if !entries.iter().any(|n| n == "Install" || n.to_string_lossy().starts_with("PE2DE-HD")) {
        return Ok(());
    }
    if !new.try_exists()? {
        return migrate(&old, &new);
    }
    if !regular_directory(&new)? {
        return Err(io::Error::other("Expected a regular HD Pack directory"));
    }
    // A player may already have prepared an Install folder. Check all names
    // before merging. The move itself also refuses to replace anything.
    for name in &entries {
        match new.join(name).symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(_) => return Err(io::Error::new(io::ErrorKind::AlreadyExists, "HD Pack directories overlap")),
        }
    }
    // If interrupted, the old record can still locate the archive in either folder.
    entries.sort_by_key(|name| name == "PE2DE-HD.active");
    for name in entries {
        migrate(&old.join(&name), &new.join(name))?;
    }
    fs::remove_dir(old)
}

/// An optional offline source is kept separate from the verified, mounted ZIP.
pub fn offline_source_dir(home: &Path) -> PathBuf {
    let dir = home.join(PACK_DIR).join("Install");
    if !dir.is_dir() && let Some(old) = legacy_dir(home).map(|p| p.join("Install")).filter(|p| p.is_dir()) {
        return old;
    }
    dir
}

// Reads (including the launcher's first-run check) must never create directories.
fn ensure_storage(home: &Path) -> Result<(), String> {
    let dir = home.join(PACK_DIR);
    std::fs::create_dir_all(&dir).map_err(invalid)?;
    if !regular_directory(&dir).map_err(invalid)? {
        return Err(format!("Expected a regular pack directory: {}", dir.display()));
    }
    Ok(())
}

fn current() -> Release {
    Release::current(crate::paths::user_dir())
}
#[cfg(test)]
fn archive_path() -> PathBuf {
    current().installed_path(crate::paths::user_dir())
}
pub fn installed() -> bool {
    let release = current();
    index(&release.installed_path(crate::paths::user_dir()), &release).is_ok()
}
pub fn installed_version() -> String {
    current().version()
}

// Read the newly activated pack, even in Original mode. A process-wide
// artwork mount would retain the old archive and interfere with updates.
pub(crate) fn highlights(version: &str) -> Option<String> {
    let release = current();
    if release.version() != version {
        return None;
    }
    let (mut zip, manifest) = index(&release.installed_path(crate::paths::user_dir()), &release).ok()?;
    read_highlights(&mut zip, &manifest, version)
}

fn read_highlights(zip: &mut Archive, manifest: &str, version: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let (items, _) = assets(Some(zip), manifest, &format!("PE2DE-HD\t{version}\n")).ok()?;
    let item = items.iter().find(|a| a.path == Path::new("launcher/highlights.toml"))?;
    if item.size > 16384 {
        return None;
    }
    let mut text = String::new();
    zip.by_index_with_options(item.index, zip::read::ZipReadOptions::new().enforce_header_consistency(true))
        .ok()?.take(item.size + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 == item.size && format!("{:x}", Sha256::digest(text.as_bytes())) == item.hash)
        .then_some(text)
}
pub fn release_size() -> u64 {
    current().size
}

type Shared = Arc<Mutex<File>>;
struct Mount {
    file: Shared,
    entries: BTreeMap<PathBuf, (u64, u64)>,
}
// Check the signed release's size and manifest without hashing 10 GB or
// keeping an archive handle open in the launcher while it installs updates.
fn index(path: &Path, release: &Release) -> Result<(Archive, String), String> {
    let (file, _) = open_asset(path)?.ok_or("HD Pack missing.")?;
    if file.metadata().map_err(invalid)?.len() != release.size {
        return Err(invalid("incorrect download length"));
    }
    let mut zip = Archive::new(io::BufReader::new(file)).map_err(invalid)?;
    let manifest = read_manifest(&mut zip, &release.manifest)?;
    Ok((zip, manifest))
}

impl Mount {
    fn load(path: &Path, release: &Release) -> Result<Self, String> {
        let size = release.size;
        let (mut zip, manifest) = index(path, release)?;
        let (assets, _) = assets(Some(&zip), &manifest, &format!("PE2DE-HD\t{}\n", release.version()))?;
        let mut entries = BTreeMap::new();
        for asset in assets {
            let raw = zip
                .by_index_with_options(asset.index, zip::read::ZipReadOptions::new().enforce_header_consistency(true))
                .map_err(invalid)?;
            let start = raw.data_start().ok_or("Missing member offset")?;
            if raw.compression() != zip::CompressionMethod::Stored
                || start.checked_add(asset.size).is_none_or(|end| end > size)
            {
                return Err(invalid("expected a seekable member"));
            }
            // The existing scene and priority tables use logical PNG names.
            let mut rel = asset.path;
            if rel.extension().is_some_and(|e| e == "webp") {
                rel.set_extension("png");
            }
            if entries.insert(rel, (start, asset.size)).is_some() {
                return Err(invalid("duplicate logical path"));
            }
        }
        Ok(Self { file: Arc::new(Mutex::new(zip.into_inner().into_inner())), entries })
    }
}

pub fn verify(report: impl Fn(u64, u64)) -> Result<String, String> {
    let release = current();
    verify_file(&release.installed_path(crate::paths::user_dir()), &release, report)
}
fn verify_file(path: &Path, release: &Release, report: impl Fn(u64, u64)) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let (size, expected) = (release.size, &release.sha);
    let mount = Mount::load(path, release)?;
    let mut f = mount.file.lock().unwrap();
    f.rewind().map_err(invalid)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 1024 * 1024];
    let mut done = 0;
    loop {
        let n = f.read(&mut buf).map_err(invalid)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        done += n as u64;
        report(done, size);
    }
    if done != size || format!("{:x}", hash.finalize()) != *expected {
        return Err(invalid("checksum mismatch. Run Update / Repair."));
    }
    Ok(format!("HD Pack {} verified. {} files.", release.version(), mount.entries.len()))
}
// Independent of installed(): the launcher can still verify, update or resume
// a pack while the game uses only the discs.
pub fn artwork_active() -> bool {
    mounted().is_some()
}

fn mounted() -> Option<&'static Mount> {
    static PACK: OnceLock<Option<Mount>> = OnceLock::new();
    PACK.get_or_init(|| {
        // Gate the entire virtual namespace. Cast, map and effect textures
        // can be requested directly, outside the module discovery path.
        if crate::config::get().original_presentation() || std::env::var("PE2_MODS").is_ok_and(|v| v.trim() == "0") {
            return None;
        }
        let release = current();
        let path = release.installed_path(crate::paths::user_dir());
        if !path.is_file() {
            return None;
        }
        Mount::load(&path, &release).map_err(|err| eprintln!("HD Pack: {err}")).ok()
    })
    .as_ref()
}
// These paths are a virtual namespace inside the HD Pack. Even when the
// player skips the pack, never resolve them against loose files on disk.
fn pack_path(path: &Path) -> Option<&Path> {
    let rel = path.strip_prefix(crate::paths::user_dir()).ok()?;
    match rel.iter().next()?.to_str()? {
        "mods" | "cast" | "weapons" | "maps" | "ui" | "models" | "effects" | "launcher" | "aya.png"
        | "aya-outfit.png" | "m4a1.png" => Some(rel),
        _ => None,
    }
}
pub fn files(dir: &Path) -> Option<Vec<PathBuf>> {
    let rel = pack_path(dir)?;
    let Some(m) = mounted() else { return Some(Vec::new()) };
    let root = crate::paths::user_dir();
    Some(
        m.entries
            .range(rel.to_path_buf()..)
            .take_while(|(p, _)| p.starts_with(rel))
            .map(|(p, _)| root.join(p))
            .collect(),
    )
}
pub fn modules() -> Vec<PathBuf> {
    files(&crate::mods::mods_dir())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.ends_with("mod.toml"))
        .filter_map(|p| p.parent().map(Path::to_owned))
        .collect()
}
pub fn is_file(path: &Path) -> bool {
    let Some(rel) = pack_path(path) else { return path.is_file() };
    mounted().is_some_and(|m| m.entries.contains_key(rel))
}
pub fn is_dir(path: &Path) -> bool {
    let Some(rel) = pack_path(path) else { return path.is_dir() };
    mounted().is_some_and(|m| {
        m.entries.range(rel.to_path_buf()..).next().is_some_and(|(p, _)| p.starts_with(rel) && p != rel)
    })
}
pub struct Reader {
    file: Shared,
    base: u64,
    len: u64,
    pos: u64,
}
impl Reader {
    pub fn len(&self) -> u64 {
        self.len
    }
}
pub fn open(path: impl AsRef<Path>) -> io::Result<Reader> {
    let path = path.as_ref();
    let (file, base, len) = if let Some(rel) = pack_path(path) {
        let m = mounted().ok_or(io::ErrorKind::NotFound)?;
        let &(base, len) = m.entries.get(rel).ok_or(io::ErrorKind::NotFound)?;
        (m.file.clone(), base, len)
    } else {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        (Arc::new(Mutex::new(file)), 0, len)
    };
    Ok(Reader { file, base, len, pos: 0 })
}
pub fn read(p: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    let mut f = open(p)?;
    let mut data = Vec::with_capacity(f.len.min(8 << 20) as usize);
    f.read_to_end(&mut data)?;
    Ok(data)
}
pub fn text(p: impl AsRef<Path>) -> io::Result<String> {
    String::from_utf8(read(p)?).map_err(|_| io::ErrorKind::InvalidData.into())
}
impl Read for Reader {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.len.saturating_sub(self.pos).min(b.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        let mut f = self.file.lock().unwrap();
        f.seek(SeekFrom::Start(self.base + self.pos))?;
        let count = f.read(&mut b[..n])?;
        self.pos += count as u64;
        Ok(count)
    }
}
impl Seek for Reader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.pos = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}
impl symphonia::core::io::MediaSource for Reader {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}
#[cfg(test)]
mod tests;
