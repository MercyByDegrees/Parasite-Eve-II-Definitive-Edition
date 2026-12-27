//! Original loose-file installer retained only for migration regression tests.
use super::*;
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    sync::Mutex,
};
use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
const HEADER: &str = "PE2DE-HD\t1.0.0\n";
const PIN: &str = include_str!("../hd_pack.sha256");
// Only HEADER + PIN is an update source. Keep prior trusted installations
// readable when advancing both constants to a newer release.
const V1_HEADER: &str = "PE2DE-HD\t1.0.0\n";
const V1_PIN: &str = "2f9305ae8f122678d653524e02912ef366c460ae21b2fbdf585e1ba99147e3eb";
pub fn install(zip_path: &Path, home: &Path, progress: impl Fn(u64, u64)) -> Result<String, String> {
    install_pinned(zip_path, home, PIN.trim(), progress)
}

/// Return false only for a missing path. Never follow junctions or dangling links.
fn directory(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => Ok(true),
        Ok(_) => Err(format!("Cannot install over an existing file or link: {}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(at(path)(e)),
    }
}

fn require_dir(path: &Path) -> Result<(), String> {
    if !directory(path)? {
        return Err(format!("Missing directory: {}", path.display()));
    }
    Ok(())
}

/// Stop at each first missing component so large trees need just one rename.
/// Existing folders (including mods) can be shared, existing files never are.
fn plan(home: &Path, files: &[Asset<'_>]) -> Result<Vec<PathBuf>, String> {
    let mut shared = HashSet::new();
    let mut moves = BTreeSet::new();
    if directory(&home.join(MANIFEST))? {
        return Err(format!("{MANIFEST} already exists"));
    }
    for file in files {
        let mut rel = PathBuf::new();
        for part in file.path.iter() {
            rel.push(part);
            if moves.contains(&rel) {
                break;
            }
            if !shared.contains(&rel) && !directory(&home.join(&rel))? {
                moves.insert(rel);
                break;
            }
            if rel == file.path {
                return Err(format!("{} already exists", rel.display()));
            }
            shared.insert(rel.clone());
        }
    }
    let mut moves: Vec<_> = moves.into_iter().collect();
    moves.push(MANIFEST.into());
    Ok(moves)
}

fn extract(
    zip: &mut Archive,
    stage: &Path,
    files: &[Asset<'_>],
    total: u64,
    progress: &impl Fn(u64, u64),
) -> Result<(), String> {
    let mut buf = vec![0u8; 512 * 1024];
    let mut done = 0u64;
    let mut reported = 0;
    let mut dirs = HashSet::new();
    progress(0, total);
    require_dir(stage)?;
    for file in files {
        let path = stage.join(&file.path);
        let mut parent = stage.to_path_buf();
        for part in file.path.parent().unwrap().iter() {
            parent.push(part);
            if dirs.insert(parent.clone()) {
                // A new stage must contain only directories created by this install.
                fs::create_dir(&parent).map_err(at(&parent))?;
            }
        }
        let mut input = zip
            .by_index_with_options(file.index, ZipReadOptions::new().enforce_header_consistency(true))
            .map_err(invalid)?;
        let mut output = File::create_new(&path).map_err(at(&path))?;
        let mut digest = Sha256::new();
        let start = done;
        loop {
            let n = input.read(&mut buf).map_err(at(&file.path))?;
            if n == 0 {
                break;
            }
            // Bound the decompressed stream by the authenticated size, even
            // when a damaged Deflate stream disagrees with the ZIP header.
            if n as u64 > file.size - (done - start) {
                return Err(invalid(format!("excess data for {}", file.path.display())));
            }
            output.write_all(&buf[..n]).map_err(at(&path))?;
            digest.update(&buf[..n]);
            done += n as u64;
            if done < total && done - reported >= 4 * 1024 * 1024 {
                progress(done, total);
                reported = done;
            }
        }
        if done - start != file.size || !format!("{:x}", digest.finalize()).eq_ignore_ascii_case(file.hash) {
            return Err(invalid(format!("integrity check failed for {}", file.path.display())));
        }
    }
    Ok(())
}

fn move_new(from: &Path, to: &Path) -> Result<(), String> {
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (src, dst) = (wide(from), wide(to));
    // SAFETY: both UTF-16 paths are NUL terminated and live for the call.
    // No REPLACE_EXISTING flag, even if a file appeared after preflight.
    if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) } == 0 {
        return Err(at(to)(io::Error::last_os_error()));
    }
    Ok(())
}

fn promote(stage: &Path, home: &Path, moves: &[PathBuf]) -> Result<(), String> {
    let transfer = |from: &Path, to: &Path, rel: &Path| {
        let mut parent = PathBuf::new();
        for part in rel.parent().unwrap().iter() {
            parent.push(part);
            require_dir(&from.join(&parent))?;
            require_dir(&to.join(&parent))?;
        }
        move_new(&from.join(rel), &to.join(rel))
    };
    require_dir(stage)?;
    require_dir(home)?;
    for (i, rel) in moves.iter().enumerate() {
        if let Err(mut error) = transfer(stage, home, rel) {
            for old in moves[..i].iter().rev() {
                if let Err(e) = transfer(home, stage, old) {
                    error.push_str(&format!("\nCould not roll back {}: {e}", old.display()));
                }
            }
            return Err(error);
        }
    }
    Ok(())
}

fn install_pinned(zip_path: &Path, home: &Path, pin: &str, progress: impl Fn(u64, u64)) -> Result<String, String> {
    let file = File::open(zip_path).map_err(at(zip_path))?;
    let mut zip = ZipArchive::new(BufReader::new(file)).map_err(invalid)?;
    let manifest = read_manifest(&mut zip, pin)?;
    let (files, total) = assets(Some(&zip), &manifest, HEADER)?;
    let home = std::path::absolute(home).map_err(at(home))?;
    for dir in home.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if dir.is_absolute() && !directory(dir)? {
            fs::create_dir(dir).map_err(at(dir))?;
        }
    }
    let home = fs::canonicalize(&home).map_err(at(&home))?;
    let moves = plan(&home, &files)?;
    let stage = home.join(format!(".pe2de-hd-{}", std::process::id()));
    fs::create_dir(&stage).map_err(at(&stage))?;
    let result = (|| {
        extract(&mut zip, &stage, &files, total, &progress)?;
        let marker = stage.join(MANIFEST);
        File::create_new(&marker).and_then(|mut f| f.write_all(manifest.as_bytes())).map_err(at(&marker))?;
        promote(&stage, &home, &moves)
    })();
    let cleanup = fs::remove_dir_all(&stage);
    if let Err(mut error) = result {
        if let Err(e) = cleanup {
            error.push_str(&format!("\nCould not remove {}: {e}", stage.display()));
        }
        return Err(error);
    }
    progress(total, total);
    let mut message = format!("HD pack installed. Verified {} files.", files.len());
    if let Err(e) = cleanup {
        message.push_str(&format!(" Could not remove {}: {e}", stage.display()));
    }
    Ok(message)
}

fn installed(home: &Path, pin: &str) -> Result<(PathBuf, String, &'static str, Stamp), String> {
    let home = std::path::absolute(home).map_err(at(home))?;
    for dir in home.ancestors().collect::<Vec<_>>().into_iter().rev().filter(|p| p.is_absolute()) {
        require_dir(dir)?;
    }
    let home = fs::canonicalize(&home).map_err(at(&home))?;
    let path = home.join(MANIFEST);
    let (file, stamp) = open_asset(&path)?.ok_or_else(|| format!("Missing {MANIFEST}. Install the HD pack first."))?;
    let mut text = String::new();
    file.take(MAX_MANIFEST + 1).read_to_string(&mut text).map_err(at(&path))?;
    let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
    let header = if hash.eq_ignore_ascii_case(pin) {
        HEADER
    } else if hash == V1_PIN {
        V1_HEADER
    } else {
        return Err(invalid("unknown or damaged installed manifest. Check your launcher version."));
    };
    Ok((home, text, header, stamp))
}

fn is_mod(path: &Path) -> bool {
    path.starts_with("mods") && path.ends_with("mod.toml")
}

// The launcher rewrites mod.toml with toml_edit. Recover the exact shipped
// bytes for the hash check, including v1's BOMs and mixed line endings.
// Only valid switches and load orders are variable, never names or versions.
fn matches_mod(asset: &Asset<'_>, text: &str) -> bool {
    let Ok(mut doc) = text.parse::<toml_edit::DocumentMut>() else {
        return false;
    };
    if doc.get("enabled").and_then(|v| v.as_bool()).is_none()
        || doc.get("priority").and_then(|v| v.as_integer()).is_none()
    {
        return false;
    }
    doc["enabled"] = toml_edit::value(true);
    for priority in [0i64, 1, 40, 50, 55] {
        doc["priority"] = toml_edit::value(priority);
        let serialized = doc.to_string();
        let body = serialized.trim_start_matches('\u{feff}').trim_end_matches('\n');
        for eol in ["\n", "\r\n"] {
            let body = body.replace('\n', eol);
            for prefix in ["", "\u{feff}"] {
                for end in ["", "\n", "\r\n"] {
                    if (prefix.len() + body.len() + end.len()) as u64 == asset.size
                        && format!("{:x}", Sha256::digest(format!("{prefix}{body}{end}")))
                            .eq_ignore_ascii_case(asset.hash)
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn matches_asset(asset: &Asset<'_>, file: File, size: u64, buf: &mut [u8]) -> Result<bool, String> {
    if is_mod(&asset.path) && size <= 64 * 1024 {
        let mut bytes = Vec::new();
        file.take(size + 1).read_to_end(&mut bytes).map_err(at(&asset.path))?;
        return Ok(format!("{:x}", Sha256::digest(&bytes)).eq_ignore_ascii_case(asset.hash)
            || std::str::from_utf8(&bytes).is_ok_and(|text| matches_mod(asset, text)));
    }
    if size != asset.size {
        return Ok(false);
    }
    let mut input = file.take(size + 1);
    let mut hash = Sha256::new();
    loop {
        let n = input.read(buf).map_err(at(&asset.path))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize()).eq_ignore_ascii_case(asset.hash))
}

struct Change<'a> {
    asset: Asset<'a>,
    before: Option<Stamp>,
}

fn scan<'a>(
    home: &Path,
    files: &[Asset<'a>],
    total: u64,
    repairing: bool,
    progress: &(impl Fn(u64, u64) + Sync),
) -> Result<Vec<Change<'a>>, String> {
    progress(0, total);
    // During repair, count extraction work only as damaged assets are found.
    let bytes = Mutex::new((0, total));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    let mut changes = Vec::new();
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for i in 0..threads {
            let bytes = &bytes;
            jobs.push(scope.spawn(move || {
                let mut changes = Vec::new();
                let mut buf = vec![0; 512 * 1024];
                let mut checked = HashSet::new();
                for asset in files.iter().skip(i).step_by(threads) {
                    let mut parent = home.to_owned();
                    for part in asset.path.parent().unwrap().iter() {
                        parent.push(part);
                        if !checked.contains(&parent) {
                            if !directory(&parent)? {
                                break;
                            }
                            checked.insert(parent.clone());
                        }
                    }
                    let path = home.join(&asset.path);
                    let (matches, before) = match open_asset(&path)? {
                        Some((file, stamp)) => (matches_asset(asset, file, stamp.size, &mut buf)?, Some(stamp)),
                        None => (false, None),
                    };
                    let mut count = bytes.lock().unwrap();
                    if !matches {
                        changes.push(Change { asset: asset.clone(), before });
                        if repairing {
                            count.1 += asset.size;
                        }
                    }
                    count.0 += asset.size;
                    progress(count.0, count.1);
                }
                Ok::<_, String>(changes)
            }));
        }
        for job in jobs {
            changes.extend(job.join().map_err(|_| "HD verification stopped unexpectedly.")??);
        }
        Ok::<_, String>(())
    })?;
    changes.sort_unstable_by_key(|change| change.asset.index);
    Ok(changes)
}

pub fn verify(home: &Path, progress: impl Fn(u64, u64) + Sync) -> Result<String, String> {
    verify_pinned(home, PIN.trim(), progress)
}

fn verify_pinned(home: &Path, pin: &str, progress: impl Fn(u64, u64) + Sync) -> Result<String, String> {
    let (home, text, header, _) = installed(home, pin)?;
    let (files, total) = assets(None, &text, header)?;
    let changes = scan(&home, &files, total, false, &progress)?;
    if let Some(first) = changes.first() {
        let missing = changes.iter().filter(|c| c.before.is_none()).count();
        return Err(format!(
            "HD pack: {missing} missing, {} changed. First: {}. Run Update / Repair.",
            changes.len() - missing,
            first.asset.path.display()
        ));
    }
    Ok(format!("HD pack verified. All {} files passed.", files.len()))
}

fn keep_mod_settings(old: &Path, new: &Path, asset: &Asset<'_>) -> Result<(), String> {
    // A broken value elsewhere in the file shouldn't erase either setting.
    let bytes = fs::read(old).map_err(at(old))?;
    let text = String::from_utf8_lossy(&bytes);
    let before = text.parse::<toml_edit::DocumentMut>().unwrap_or_else(|_| {
        let mut recovered = toml_edit::DocumentMut::new();
        for line in text.lines() {
            if let Ok(doc) = line.parse::<toml_edit::DocumentMut>() {
                for key in ["enabled", "priority"] {
                    if let Some(value) = doc.get(key) {
                        recovered[key] = value.clone();
                    }
                }
            }
        }
        recovered
    });
    let enabled = before.get("enabled").and_then(|v| v.as_bool());
    let priority = before.get("priority").and_then(|v| v.as_integer());
    if enabled.is_none() && priority.is_none() {
        return Ok(());
    }
    let mut doc = fs::read_to_string(new).map_err(at(new))?.parse::<toml_edit::DocumentMut>().map_err(invalid)?;
    if let Some(enabled) = enabled {
        doc["enabled"] = toml_edit::value(enabled);
    }
    if let Some(priority) = priority {
        doc["priority"] = toml_edit::value(priority);
    }
    let merged = doc.to_string();
    if !matches_mod(asset, &merged) {
        return Err(format!("Cannot safely preserve the settings in {}", old.display()));
    }
    fs::write(new, merged).map_err(at(new))
}

enum Undo {
    Move(PathBuf, PathBuf),
    Directory(PathBuf),
}

fn ensure_parents(home: &Path, rel: &Path, journal: &mut Vec<Undo>) -> Result<(), String> {
    require_dir(home)?;
    let mut parent = home.to_owned();
    for part in rel.parent().unwrap().iter() {
        parent.push(part);
        if !directory(&parent)? {
            fs::create_dir(&parent).map_err(at(&parent))?;
            journal.push(Undo::Directory(parent.clone()));
        }
    }
    Ok(())
}

fn check_stamp(path: &Path, expected: Option<Stamp>) -> Result<(), String> {
    if open_asset(path)?.map(|(_, stamp)| stamp) != expected {
        return Err(format!("File changed during repair: {}", path.display()));
    }
    Ok(())
}

// Only paths from the authenticated installed manifest may be replaced.
// New paths are always no-clobber, even when upgrading to a later pack.
fn commit_update(
    stage: &Path,
    home: &Path,
    changes: &[Change<'_>],
    marker: Stamp,
    upgrade: bool,
    journal: &mut Vec<Undo>,
) -> Result<(), String> {
    let backup = stage.join("originals");
    fs::create_dir(&backup).map_err(at(&backup))?;
    let replace = |rel: &Path, before: Option<Stamp>, journal: &mut Vec<Undo>| {
        ensure_parents(home, rel, journal)?;
        let source = stage.join(rel);
        let live = home.join(rel);
        check_stamp(&live, before)?;
        if before.is_some() {
            let saved = backup.join(journal.len().to_string());
            move_new(&live, &saved)?;
            journal.push(Undo::Move(saved, live.clone()));
        }
        move_new(&source, &live)?;
        journal.push(Undo::Move(live, source));
        Ok::<_, String>(())
    };
    check_stamp(&home.join(MANIFEST), Some(marker))?;
    for change in changes {
        replace(&change.asset.path, change.before, journal)?;
    }
    if upgrade {
        replace(Path::new(MANIFEST), Some(marker), journal)?;
    } else {
        check_stamp(&home.join(MANIFEST), Some(marker))?;
    }
    Ok(())
}

pub fn update(zip_path: &Path, home: &Path, progress: impl Fn(u64, u64) + Sync) -> Result<String, String> {
    update_pinned(zip_path, home, PIN.trim(), progress)
}

fn update_pinned(
    zip_path: &Path,
    home: &Path,
    pin: &str,
    progress: impl Fn(u64, u64) + Sync,
) -> Result<String, String> {
    let (home, installed_text, header, marker) = installed(home, pin)?;
    let (old, _) = assets(None, &installed_text, header)?;
    let file = File::open(zip_path).map_err(at(zip_path))?;
    let mut zip = ZipArchive::new(BufReader::new(file)).map_err(invalid)?;
    let manifest = read_manifest(&mut zip, pin)?;
    let (files, total) = assets(Some(&zip), &manifest, HEADER)?;
    let upgrade = manifest != installed_text;
    let changes = scan(&home, &files, total, true, &progress)?;
    if changes.is_empty() && !upgrade {
        return Ok(format!("HD pack is up to date. Verified {} files.", files.len()));
    }
    let owned: HashSet<_> = old.iter().map(|a| a.path.as_path()).collect();
    let mut needed = Vec::with_capacity(changes.len());
    let mut bytes = 0;
    for change in &changes {
        if change.before.is_some() && !owned.contains(change.asset.path.as_path()) {
            return Err(format!("Cannot replace unrelated file: {}", change.asset.path.display()));
        }
        bytes += change.asset.size;
        needed.push(change.asset.clone());
    }
    let stage = home.join(format!(".pe2de-hd-{}", std::process::id()));
    fs::create_dir(&stage).map_err(at(&stage))?;
    let mut journal = Vec::new();
    let result = (|| {
        extract(&mut zip, &stage, &needed, bytes, &|done, _| progress(total + done, total + bytes))?;
        for change in &changes {
            let rel = &change.asset.path;
            if let Some(stamp) = change.before
                && is_mod(rel)
            {
                let old = home.join(rel);
                if stamp.size > 64 * 1024 {
                    return Err(format!("Cannot safely preserve oversized settings: {}", old.display()));
                }
                ensure_parents(&home, rel, &mut journal)?;
                check_stamp(&old, Some(stamp))?;
                keep_mod_settings(&old, &stage.join(rel), &change.asset)?;
            }
        }
        if upgrade {
            let path = stage.join(MANIFEST);
            File::create_new(&path).and_then(|mut f| f.write_all(manifest.as_bytes())).map_err(at(&path))?;
        }
        commit_update(&stage, &home, &changes, marker, upgrade, &mut journal)
    })();
    if let Err(mut error) = result {
        let mut rollback_failed = false;
        for action in journal.into_iter().rev() {
            let undo = match action {
                Undo::Move(from, to) => move_new(&from, &to),
                Undo::Directory(path) => fs::remove_dir(&path).map_err(at(&path)),
            };
            if let Err(e) = undo {
                rollback_failed = true;
                error.push_str(&format!("\nRollback failed: {e}"));
            }
        }
        if rollback_failed {
            error.push_str(&format!("\nRecovery folder retained: {}", stage.display()));
        } else if let Err(e) = fs::remove_dir_all(&stage) {
            error.push_str(&format!("\nCould not remove {}: {e}", stage.display()));
        }
        return Err(error);
    }
    let mut message = format!("HD pack updated. Replaced or restored {} of {} files.", changes.len(), files.len());
    if let Err(e) = fs::remove_dir_all(&stage) {
        message.push_str(&format!(" Could not remove {}: {e}", stage.display()));
    }
    progress(total + bytes, total + bytes);
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!("pe2de-hd-{}-{tag}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn pack(&self, files: &[(&str, &str, &str)]) -> (PathBuf, String) {
            let path = self.0.join("fixture.zip");
            let mut zip = zip::ZipWriter::new(File::create_new(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            let mut text = HEADER.to_owned();
            for &(name, expected, _) in files {
                text.push_str(&format!("{:x}\t{}\t{name}\n", Sha256::digest(expected.as_bytes()), expected.len()));
            }
            zip.start_file(MANIFEST, options.compression_method(CompressionMethod::Deflated)).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
            for (n, &(name, _, data)) in files.iter().enumerate() {
                let method = if n % 2 == 0 { CompressionMethod::Stored } else { CompressionMethod::Deflated };
                zip.start_file(name, options.compression_method(method).large_file(true)).unwrap();
                zip.write_all(data.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
            (path, format!("{:x}", Sha256::digest(text.as_bytes())))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn verifies_without_zip_and_repairs_only_missing_or_changed_assets() {
        let f = Fixture::new("maintenance");
        let home = f.0.join("home");
        let meta = "\u{feff}name = \"HD\"\npriority = 50\nenabled = true\r\n";
        let edited = "name = \"HD\"\npriority = -42\nenabled = false\n";
        let (zip, pin) = f.pack(&[
            ("mods/hd/mod.toml", meta, meta),
            ("aya.png", "image", "image"),
            ("mods/hd/room/a.png", "room", "room"),
        ]);
        install_pinned(&zip, &home, &pin, |_, _| {}).unwrap();
        let saved_zip = f.0.join("unavailable.zip");
        fs::rename(&zip, &saved_zip).unwrap();
        let config = home.join("mods/hd/mod.toml");
        fs::write(&config, edited).unwrap();
        let original = open_asset(&config).unwrap().unwrap().1;
        verify_pinned(&home, &pin, |_, _| {}).unwrap();
        fs::write(home.join("aya.png"), "other").unwrap();
        fs::remove_dir_all(home.join("mods/hd/room")).unwrap();
        let error = verify_pinned(&home, &pin, |_, _| {}).unwrap_err();
        assert!(error.contains("1 missing, 1 changed"));
        for name in ["pe2.toml", "save.bin", "mods/other.png"] {
            fs::write(home.join(name), "keep").unwrap();
        }
        let result = update_pinned(&saved_zip, &home, &pin, |_, _| {}).unwrap();
        assert!(result.contains("2 of 3"));
        assert!(open_asset(&config).unwrap().unwrap().1 == original);
        assert_eq!(fs::read_to_string(&config).unwrap(), edited);
        for name in ["pe2.toml", "save.bin", "mods/other.png"] {
            assert_eq!(fs::read_to_string(home.join(name)).unwrap(), "keep");
        }
        verify_pinned(&home, &pin, |_, _| {}).unwrap();
        assert!(update_pinned(&saved_zip, &home, &pin, |_, _| {}).unwrap().contains("up to date"));
        fs::write(&config, edited.replace("HD", "broken")).unwrap();
        assert!(verify_pinned(&home, &pin, |_, _| {}).is_err());
        update_pinned(&saved_zip, &home, &pin, |_, _| {}).unwrap();
        let text = fs::read_to_string(&config).unwrap();
        assert!(text.contains("priority = -42") && text.contains("enabled = false") && text.contains("\"HD\""));
        verify_pinned(&home, &pin, |_, _| {}).unwrap();
    }

    #[test]
    fn refuses_untrusted_manifests_hard_links_and_bad_replacements() {
        let f = Fixture::new("untrusted");
        let home = f.0.join("home");
        let (zip, pin) = f.pack(&[("aya.png", "aaa", "aaa"), ("m4a1.png", "bbb", "bbb")]);
        install_pinned(&zip, &home, &pin, |_, _| {}).unwrap();
        let marker = home.join(MANIFEST);
        let original = fs::read(&marker).unwrap();
        fs::write(&marker, "changed").unwrap();
        assert!(verify_pinned(&home, &pin, |_, _| {}).is_err());
        assert!(update_pinned(&zip, &home, &pin, |_, _| {}).is_err());
        fs::write(&marker, original).unwrap();
        let image = home.join("aya.png");
        let save = home.join("save.bin");
        fs::write(&save, "keep").unwrap();
        fs::remove_file(&image).unwrap();
        fs::hard_link(&save, &image).unwrap();
        assert!(update_pinned(&zip, &home, &pin, |_, _| {}).is_err());
        assert_eq!(fs::read_to_string(&save).unwrap(), "keep");
        fs::remove_file(&image).unwrap();
        fs::write(&image, "old").unwrap();
        fs::remove_file(home.join("m4a1.png")).unwrap();
        fs::remove_file(&zip).unwrap();
        let (bad, _) = f.pack(&[("aya.png", "aaa", "aaa"), ("m4a1.png", "bbb", "bad")]);
        assert!(update_pinned(&bad, &home, &pin, |_, _| {}).unwrap_err().contains("integrity"));
        assert_eq!(fs::read_to_string(&image).unwrap(), "old");
        assert!(!home.join("m4a1.png").exists());
    }

    #[test]
    fn rolls_back_repairs_if_a_missing_file_appears() {
        let f = Fixture::new("repair-rollback");
        let home = f.0.join("home");
        let (zip, pin) = f.pack(&[("aya.png", "aaa", "aaa"), ("m4a1.png", "bbb", "bbb")]);
        install_pinned(&zip, &home, &pin, |_, _| {}).unwrap();
        fs::write(home.join("aya.png"), "old").unwrap();
        fs::remove_file(home.join("m4a1.png")).unwrap();
        let result = update_pinned(&zip, &home, &pin, |done, total| {
            if done == total / 2 && !home.join("m4a1.png").exists() {
                fs::write(home.join("m4a1.png"), "keep").unwrap();
            }
        });
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(home.join("aya.png")).unwrap(), "old");
        assert_eq!(fs::read_to_string(home.join("m4a1.png")).unwrap(), "keep");
        assert_eq!(fs::read_dir(&home).unwrap().count(), 3);
    }

    #[test]
    #[ignore = "requires PE2_HOME pointing to an installed HD pack"]
    fn verify_real_pack() {
        let home = PathBuf::from(std::env::var_os("PE2_HOME").filter(|v| !v.is_empty()).expect("PE2_HOME"));
        let message = verify(&home, |_, _| {}).unwrap();
        println!("{message}");
    }

    #[test]
    fn installs_beside_other_mods_and_refuses_replacement() {
        let f = Fixture::new("success");
        let home = f.0.join("home");
        let existing = home.join("mods/old/mod.toml");
        fs::create_dir_all(existing.parent().unwrap()).unwrap();
        fs::write(&existing, "keep").unwrap();
        let (zip, pin) = f.pack(&[("mods/new/mod.toml", "new", "new"), ("aya.png", "image", "image")]);
        let last = Cell::new(0);
        install_pinned(&zip, &home, &pin, |done, total| {
            assert_eq!(total, 8);
            assert_eq!(home.join(MANIFEST).is_file(), done == total);
            last.set(done);
        })
        .unwrap();
        assert_eq!(last.get(), 8);
        assert_eq!(fs::read_to_string(&existing).unwrap(), "keep");
        assert_eq!(fs::read_to_string(home.join("mods/new/mod.toml")).unwrap(), "new");
        assert_eq!(fs::read_to_string(home.join("aya.png")).unwrap(), "image");
        assert!(install_pinned(&zip, &home, &pin, |_, _| {}).is_err());
        fs::remove_file(home.join(MANIFEST)).unwrap();
        fs::remove_file(home.join("aya.png")).unwrap();
        fs::write(home.join("mods/new/mod.toml"), "edited").unwrap();
        assert!(install_pinned(&zip, &home, &pin, |_, _| {}).is_err());
        assert_eq!(fs::read_to_string(home.join("mods/new/mod.toml")).unwrap(), "edited");
        assert!(!home.join("aya.png").exists());
    }

    #[test]
    fn rejects_bad_pin_and_corrupt_payload_without_leaving_files() {
        let f = Fixture::new("corrupt");
        let home = f.0.join("home");
        fs::create_dir(&home).unwrap();
        let (zip, pin) = f.pack(&[("aya.png", "a", "a"), ("mods/new/asset.png", "abc", "xyz")]);
        assert!(install_pinned(&zip, &home, &"0".repeat(64), |_, _| {}).unwrap_err().contains("manifest"));
        assert!(install_pinned(&zip, &home, &pin, |_, _| {}).unwrap_err().contains("integrity"));
        assert_eq!(fs::read_dir(home).unwrap().count(), 0);
    }

    #[test]
    fn rejects_unsafe_names_and_windows_duplicates() {
        for name in [
            "../aya.png", "mods/../x.png", "mods//x.png", "mods/./x.png", "mods/dir./x.png", "mods/dir /x.png",
            "mods/C:/x.png", "mods/x:ads.png", r"mods/..\x.png", "mods/con.png", "mods/lpt1.png", "mods/NUL .png",
            "mods/x.exe", "other/x.png", "pe2.toml", "/mods/x.png",
        ] {
            assert!(!allowed(name), "{name}");
        }
        let f = Fixture::new("duplicates");
        let home = f.0.join("home");
        let (zip, pin) = f.pack(&[("mods/HD/a.png", "a", "a"), ("mods/hd/A.png", "b", "b")]);
        assert!(install_pinned(&zip, &home, &pin, |_, _| {}).unwrap_err().contains("duplicate"));
        assert!(!home.exists());
    }

    #[test]
    fn rejects_zip_links_and_reparse_points() {
        let f = Fixture::new("links");
        let home = f.0.join("home");
        let path = f.0.join("links.zip");
        for attributes in [FILE_ATTRIBUTE_REPARSE_POINT, 0o120777 << 16] {
            let options = zip::write::SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
            let manifest = format!("{HEADER}{:x}\t1\taya.png\n", Sha256::digest(b"x"));
            zip.start_file(MANIFEST, options).unwrap();
            zip.write_all(manifest.as_bytes()).unwrap();
            zip.start_file("aya.png", options.external_attributes(attributes)).unwrap();
            zip.write_all(b"x").unwrap();
            zip.finish().unwrap();
            let pin = format!("{:x}", Sha256::digest(manifest.as_bytes()));
            assert!(install_pinned(&path, &home, &pin, |_, _| {}).unwrap_err().contains("regular"));
            assert!(!home.exists());
        }
    }

    #[test]
    fn rolls_back_if_another_file_appears_during_install() {
        let f = Fixture::new("rollback");
        let home = f.0.join("home");
        let (zip, pin) = f.pack(&[("aya.png", "a", "a"), ("mods/new/mod.toml", "m", "m")]);
        let marker = home.join(MANIFEST);
        let result = install_pinned(&zip, &home, &pin, |done, _| {
            if done == 0 {
                fs::write(&marker, "keep").unwrap();
            }
        });
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(marker).unwrap(), "keep");
        assert_eq!(fs::read_dir(home).unwrap().count(), 1);
    }

    #[test]
    #[ignore = "requires PE2_PACK_FILE and 11 GiB temporary disk space"]
    fn repair_real_pack() {
        let path = PathBuf::from(std::env::var_os("PE2_PACK_FILE").unwrap());
        let f = Fixture::new("real-repair");
        let home = f.0.join("home");
        println!("{}", install(&path, &home, |_, _| {}).unwrap());
        let mut edits = Vec::new();
        for entry in fs::read_dir(home.join("mods")).unwrap() {
            let file = entry.unwrap().path().join("mod.toml");
            let mut doc = fs::read_to_string(&file).unwrap().parse::<toml_edit::DocumentMut>().unwrap();
            doc["enabled"] = toml_edit::value(false);
            doc["priority"] = toml_edit::value(23i64);
            let text = doc.to_string();
            fs::write(&file, &text).unwrap();
            edits.push((file, text));
        }
        fs::remove_file(home.join("models/aya.bin")).unwrap();
        fs::write(home.join("ui/portrait.png"), "damaged").unwrap();
        let message = update(&path, &home, |_, _| {}).unwrap();
        println!("{message}");
        assert!(message.contains("restored 2 of"), "{message}");
        for (file, text) in edits {
            assert_eq!(fs::read_to_string(file).unwrap(), text);
        }
        println!("{}", verify(&home, |_, _| {}).unwrap());
    }

    #[test]
    #[ignore = "requires PE2_PACK_FILE and PE2_INSTALL_TEST_HOME pointing to a disposable installation"]
    fn install_real_pack() {
        let path = |key| PathBuf::from(std::env::var_os(key).filter(|v| !v.is_empty()).expect(key));
        let home = path("PE2_INSTALL_TEST_HOME");
        let message = install(&path("PE2_PACK_FILE"), &home, |_, _| {}).unwrap();
        let manifest = fs::read(home.join(MANIFEST)).unwrap();
        assert!(format!("{:x}", Sha256::digest(&manifest)).eq_ignore_ascii_case(PIN.trim()));
        println!("{message}");
    }
}
