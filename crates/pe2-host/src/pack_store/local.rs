//! Offline install. Never use the selected filename as the version or destination.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
};

pub fn import_zip(
    source: &Path,
    offer: Option<&Release>,
    stop: &AtomicBool,
    copying: impl Fn(u64, u64),
    checking: impl Fn(u64, u64),
) -> Result<String, String> {
    let home = crate::paths::user_dir();
    let active = Release::current(home);
    let (mut file, stamp) = open_asset(source)?.ok_or("The selected ZIP is missing.")?;
    let size = file.metadata().map_err(invalid)?.len();
    // Future offline releases may travel with their signed companion record.
    // For the bundled version and known updates, the ZIP alone is sufficient.
    let companion = Release::companion(source)?;
    // An older root install remains playable until its upgrade has passed
    // verification. Allow the newer bundled ZIP without a companion file.
    let bundled = Release::baseline();
    let mut candidates = [Some(&active), bundled.newer_than(&active).then_some(&bundled), offer, companion.as_ref()]
        .into_iter()
        .flatten()
        .filter(|r| r.size == size && (r.sha == active.sha || r.newer_than(&active)));
    let mut release = candidates.next().ok_or("Unrecognized or incomplete PE2DE pack. Choose the original ZIP. A newer offline pack needs its matching .release file.")?;
    // Even identically sized releases have different versioned manifests at byte zero.
    if let Some(other) = candidates.next() {
        let mut hash = Sha256::new();
        io::copy(&mut Read::by_ref(&mut file).take(catalog::CHUNK), &mut hash).map_err(invalid)?;
        file.rewind().map_err(invalid)?;
        let first = format!("{:x}", hash.finalize());
        release = [release, other]
            .into_iter()
            .chain(candidates)
            .find(|r| r.chunks[0] == first)
            .ok_or_else(|| invalid("unrecognized pack contents"))?;
    }
    install(home, file, stamp, release, stop, copying, checking)
}

fn install(
    home: &Path,
    mut input: File,
    source_stamp: Stamp,
    release: &Release,
    stop: &AtomicBool,
    copying: impl Fn(u64, u64),
    checking: impl Fn(u64, u64),
) -> Result<String, String> {
    ensure_storage(home)?;
    let dst = release.path(home);
    let existing = open_asset(&dst)?.map(|(_, stamp)| stamp);
    if existing == Some(source_stamp) {
        verify_file(&dst, release, checking)?;
    } else {
        // A private, same-volume staging file keeps a failed import from replacing a working pack.
        let tmp = dst.with_extension(format!("{}.import", std::process::id()));
        let mut output = File::create_new(&tmp).map_err(|e| format!("Cannot stage the pack: {e}"))?;
        let result = (|| {
            let mut buf = vec![0; 1024 * 1024];
            let mut done = 0;
            for digest in &release.chunks {
                let end = (done + catalog::CHUNK).min(release.size);
                let mut chunk = Sha256::new();
                while done < end {
                    if stop.load(Ordering::Relaxed) {
                        return Err("Import cancelled.".to_owned());
                    }
                    let n = (end - done).min(buf.len() as u64) as usize;
                    input.read_exact(&mut buf[..n]).map_err(invalid)?;
                    chunk.update(&buf[..n]);
                    output.write_all(&buf[..n]).map_err(|e| format!("Cannot copy pack: {e}"))?;
                    done += n as u64;
                    copying(done, release.size);
                }
                if format!("{:x}", chunk.finalize()) != *digest {
                    return Err(invalid("damaged or incorrect ZIP. Choose an original PE2DE pack."));
                }
            }
            output.sync_all().map_err(invalid)?;
            drop(output);
            checking(0, release.size);
            verify_file(&tmp, release, checking)?;
            if stop.load(Ordering::Relaxed) {
                return Err("Import cancelled.".to_owned());
            }
            if open_asset(&dst)?.map(|(_, stamp)| stamp) != existing {
                return Err("The installed pack changed. Try again.".to_owned());
            }
            fs::rename(&tmp, &dst).map_err(|e| format!("Cannot install pack: {e}"))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result?;
    }
    release.activate(home)?;
    Ok(format!("Definitive Pack {} installed and verified.", release.version()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_and_cancelled_imports_leave_the_install_alone() {
        let home = std::env::temp_dir().join(format!("pe2-import-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let release = Release::baseline();
        ensure_storage(&home).unwrap();
        let dst = release.path(&home);
        let input = home.join("renamed.zip");
        fs::write(&dst, b"preserve me").unwrap();
        fs::write(&input, b"not a pack").unwrap();
        let idle = |_, _| {};
        let stop = AtomicBool::new(false);
        assert!(import_zip(&input, None, &stop, idle, idle).is_err());
        fs::write(input.with_extension("release"), b"tampered").unwrap();
        assert!(Release::companion(&input).is_err());
        fs::remove_file(input.with_extension("release")).unwrap();
        File::create(&input).unwrap().set_len(catalog::CHUNK).unwrap();
        for cancel in [true, false] {
            let (f, id) = open_asset(&input).unwrap().unwrap();
            let result = install(&home, f, id, &release, &AtomicBool::new(cancel), idle, idle);
            assert!(result.unwrap_err().contains(if cancel { "cancelled" } else { "damaged" }));
            assert_eq!(fs::read(&dst).unwrap(), b"preserve me");
            assert_eq!(fs::read_dir(&home).unwrap().count(), 2);
            assert_eq!(fs::read_dir(home.join(PACK_DIR)).unwrap().count(), 1);
        }
        fs::remove_file(input).unwrap();
        fs::remove_file(dst).unwrap();
        fs::remove_dir(home.join(PACK_DIR)).unwrap();
        fs::remove_dir(home).unwrap();
    }
}
