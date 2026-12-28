//! Bounded parallel downloads into one protected file. Never use its length
//! as evidence of completion: a faster request can write beyond a slow one.
use super::*;
use incremental::{Plan, Source};
use std::sync::atomic::AtomicUsize;

const WORKERS: usize = 8;
const PAUSED: &str = "Download paused. Choose Resume to continue.";

struct Output<'a> {
    file: &'a mut File,
    checking: &'a (dyn Fn(PackCheck, u64, u64) + Sync),
    assembled: u64,
    offsets: Vec<u64>,
    done: u64,
    total: u64,
    dirty: u64,
}

// Only hints. Validate every prefix against its signed chunk digest after
// appending. A missing/stale hint can cost a retry but cannot bless any data.
fn hints(path: &Path, count: usize) -> Vec<u64> {
    let mut offsets = vec![0; count];
    if let Ok(Some((mut f, _))) = open_asset(path) {
        for offset in &mut offsets {
            let mut b = [0; 8];
            if f.read_exact(&mut b).is_err() {
                break;
            }
            *offset = u64::from_le_bytes(b);
        }
    }
    offsets
}

// A later parallel write can extend the partial ZIP well past gaps.
// Report actual checkpointed prefixes, never the sparse file's apparent size.
pub(super) fn saved(path: &Path, release: &Release, len: u64) -> u64 {
    hints(&path.with_extension("resume"), release.chunks.len())
        .into_iter()
        .enumerate()
        .map(|(i, offset)| {
            let start = i as u64 * CHUNK;
            if offset <= (start + CHUNK).min(len) { offset.saturating_sub(start) } else { 0 }
        })
        .sum()
}

fn checkpoint(path: &Path, offsets: &[u64]) {
    if let Ok(mut f) = File::options().create_new(true).write(true).open(path) {
        let bytes: Vec<_> = offsets.iter().flat_map(|x| x.to_le_bytes()).collect();
        let _ = f.write_all(&bytes);
    }
}

fn fetch_one(
    release: &Release,
    agent: &ureq::Agent,
    origin: &str,
    key: &[u8; 32],
    output: &Mutex<Output<'_>>,
    mut plan: Option<&Plan>,
    i: usize,
    stop: &AtomicBool,
    abort: &AtomicBool,
    report: &(impl Fn(u64, u64) + Sync),
) -> Result<(), String> {
    let start = i as u64 * CHUNK;
    let end = (start + CHUNK).min(release.size);
    let mut buf = vec![0; 512 * 1024];
    let mut received = 0;
    let reusing = plan.is_some();
    let mut digest = Sha256::new();
    let mut offset = {
        let mut out = output.lock().unwrap();
        let offset = out.offsets[i];
        if offset > start {
            out.file.seek(SeekFrom::Start(start)).map_err(invalid)?;
            io::copy(&mut out.file.take(offset - start), &mut digest).map_err(invalid)?;
        }
        offset
    };
    for attempt in 0..3 {
        let result = (|| {
            while offset < end {
                if stop.load(Ordering::Relaxed) {
                    return Err(PAUSED.to_owned());
                }
                let at = offset;
                let (source, until) = plan.map_or((Source::Network, end), |p| p.piece(at, end));
                let mut write = |bytes: &[u8]| {
                    if abort.load(Ordering::Relaxed) {
                        return Err("Transfer stopped.".to_owned());
                    }
                    digest.update(bytes);
                    let mut out = output.lock().unwrap();
                    out.file.seek(SeekFrom::Start(offset)).map_err(invalid)?;
                    out.file.write_all(bytes).map_err(invalid)?;
                    offset += bytes.len() as u64;
                    out.offsets[i] = offset;
                    out.assembled += bytes.len() as u64;
                    out.dirty += bytes.len() as u64;
                    if out.dirty >= 8 * CHUNK {
                        out.file.sync_data().map_err(invalid)?;
                        out.dirty = 0;
                    }
                    if matches!(source, Source::Network) {
                        received += bytes.len() as u64;
                        out.done += bytes.len() as u64;
                        report(out.done, out.total);
                    }
                    if reusing {
                        (out.checking)(PackCheck::Reusing, out.assembled, release.size);
                    }
                    Ok(())
                };
                if matches!(source, Source::Network) {
                    stream(release, agent, origin, key, at, until, stop, write)?;
                } else {
                    let n = (until - at).min(buf.len() as u64) as usize;
                    if plan.unwrap().copy(source, &mut buf[..n]).is_err() {
                        // A truncated or unreadable old file cannot block an update.
                        break;
                    }
                    write(&buf[..n])?;
                }
            }
            Ok::<(), String>(())
        })();
        match result {
            Ok(()) => {
                let hash = format!("{:x}", digest.finalize_reset());
                if offset == end && hash == release.chunks[i] {
                    return Ok(());
                }
                let mut out = output.lock().unwrap();
                // A bad prefix, layout, or local asset only invalidates this
                // chunk. Retry it from the signed full download, without reuse.
                if let Some(p) = plan.take() {
                    out.total += end - start - received - p.network_bytes(offset, end);
                    out.done -= received;
                } else {
                    out.done -= offset - start;
                }
                out.assembled -= offset - start;
                received = 0;
                offset = start;
                out.offsets[i] = start;
                report(out.done, out.total);
                if reusing {
                    (out.checking)(PackCheck::Reusing, out.assembled, release.size);
                }
                if attempt == 2 {
                    return Err("Download damaged. Resume to retry this chunk.".into());
                }
            }
            Err(e)
                if attempt < 2
                    && !stop.load(Ordering::Relaxed)
                    && (e.starts_with("Download interrupted") || e.starts_with("Pack service")) =>
            {
                std::thread::sleep(Duration::from_secs(1 << attempt));
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

pub(super) fn fetch(
    release: &Release,
    agent: &ureq::Agent,
    origin: &str,
    key: &[u8; 32],
    file: &mut File,
    tmp: &Path,
    mut previous: Option<File>,
    plan: Option<&Plan>,
    stop: &AtomicBool,
    report: &(impl Fn(u64, u64) + Sync),
    checking: &(impl Fn(PackCheck, u64, u64) + Sync),
) -> Result<(), String> {
    let size = release.size;
    let count = release.chunks.len();
    if count as u64 != size.div_ceil(CHUNK) {
        return Err(invalid("chunk count"));
    }
    let len = file.metadata().map_err(invalid)?.len();
    let resume = tmp.with_extension("resume");
    let mut offsets = hints(&resume, count);
    let mut pending = Vec::new();
    let mut done = 0;
    let mut download_size = 0;
    let mut buf = vec![0; 512 * 1024];
    if plan.is_some() {
        previous = None;
    }
    let scan = len.max(previous.as_ref().map(|f| f.metadata().map_or(0, |m| m.len())).unwrap_or(0)).min(size);
    for (i, hash) in release.chunks.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return Err(PAUSED.into());
        }
        let start = i as u64 * CHUNK;
        let end = (start + CHUNK).min(size);
        let mut valid = len >= end && valid_chunk(file, start, end - start, hash)?;
        if !valid
            && let Some(old) = previous.as_mut()
            && valid_chunk(old, start, end - start, hash)?
        {
            old.seek(SeekFrom::Start(start)).map_err(invalid)?;
            file.seek(SeekFrom::Start(start)).map_err(invalid)?;
            let mut left = end - start;
            while left > 0 {
                let n = left.min(buf.len() as u64) as usize;
                old.read_exact(&mut buf[..n]).map_err(invalid)?;
                file.write_all(&buf[..n]).map_err(invalid)?;
                left -= n as u64;
            }
            valid = true;
        }
        if valid {
            offsets[i] = end;
        } else {
            // Also resume a legacy, contiguous download without a checkpoint.
            offsets[i] = if (start..end).contains(&offsets[i]) && offsets[i] <= len {
                offsets[i]
            } else if len < end {
                len.max(start)
            } else {
                start
            };
            pending.push(i);
            if let Some(p) = plan {
                download_size += p.network_bytes(offsets[i], end);
            }
        }
        done += offsets[i] - start;
        if start < scan {
            checking(PackCheck::Existing, end.min(scan), scan);
        }
    }
    if open_asset(&resume)?.is_some() {
        std::fs::remove_file(&resume).map_err(invalid)?;
    }
    let assembled = done;
    let (done, total) = if plan.is_some() { (0, download_size) } else { (done, size) };
    report(done, total);
    let out = Mutex::new(Output { file, offsets, checking, assembled, done, total, dirty: 0 });
    let next = AtomicUsize::new(0);
    let abort = AtomicBool::new(false);
    let failure = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS.min(pending.len()) {
            scope.spawn(|| {
                while !abort.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                    let Some(&i) = pending.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                    if let Err(e) = fetch_one(release, agent, origin, key, &out, plan, i, stop, &abort, report) {
                        failure.lock().unwrap().get_or_insert(e);
                        abort.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            });
        }
    });
    let out = out.into_inner().unwrap();
    out.file.sync_all().map_err(invalid)?;
    if let Some(e) = failure.into_inner().unwrap().or_else(|| stop.load(Ordering::Relaxed).then(|| PAUSED.to_owned())) {
        checkpoint(&resume, &out.offsets);
        return Err(e);
    }
    Ok(())
}

#[test]
fn a_later_complete_chunk_does_not_hide_a_gap_or_lose_a_partial_prefix() {
    let mut release = Release::baseline();
    release.size = CHUNK + 4;
    release.chunks = vec!["bad".to_owned(), format!("{:x}", Sha256::digest(b"last"))];
    let path = std::env::temp_dir().join(format!("pe2de-gap-{}.part", std::process::id()));
    let resume = path.with_extension("resume");
    let mut file = File::options().read(true).write(true).create_new(true).open(&path).unwrap();
    file.write_all(b"prefix").unwrap();
    file.seek(SeekFrom::Start(CHUNK)).unwrap();
    file.write_all(b"last").unwrap();
    checkpoint(&resume, &[6, u64::MAX]);
    let stop = AtomicBool::new(false);
    let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
    let result = fetch(
        &release,
        &agent,
        "",
        &[0; 32],
        &mut file,
        &path,
        None,
        None,
        &stop,
        &|done, total| {
            assert_eq!((done, total), (10, CHUNK + 4));
            stop.store(true, Ordering::Relaxed);
        },
        &|phase, _, _| assert_eq!(phase, PackCheck::Existing),
    );
    assert!(result.unwrap_err().contains("paused"));
    assert_eq!(hints(&resume, 2), vec![6, CHUNK + 4]);
    assert_eq!(saved(&path, &release, CHUNK + 4), 10);
    drop(file);
    std::fs::remove_file(resume).unwrap();
    std::fs::remove_file(path).unwrap();
}
