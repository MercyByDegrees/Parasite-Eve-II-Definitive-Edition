//! No public ZIP URL or storage credentials. A short-lived proof covers this
//! specific release and resume offset. Only the two US boot images are read.
use super::catalog::CHUNK;
use super::*;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    os::windows::fs::OpenOptionsExt,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const SERVICE: Option<&str> = option_env!("PE2DE_PACK_ORIGIN");

pub(super) fn origin() -> Option<&'static str> {
    // Both update checks and the pack download require this origin.
    SERVICE.filter(|s| *s == "https://packs.pe2de.com" && !crate::recomplauncher::managed())
}
pub fn available() -> bool {
    origin().is_some()
}
pub(super) fn tls() {
    #[allow(deprecated)] // ring supports the 32-bit Windows target.
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn disc_key(paths: &[String; 2]) -> Result<[u8; 32], String> {
    let mut h = Sha256::new();
    h.update(b"PE2DE US discs v1");
    for (i, name) in paths.iter().enumerate() {
        let path = crate::paths::user_dir().join(name.trim());
        let mut image = crate::disc::open(&path).map_err(|_| format!("Check Disc {} in Setup.", i + 1))?;
        let (exe, bytes) = crate::disc::iso9660::boot_executable(image.as_mut())
            .map_err(|_| format!("Cannot read Disc {}.", i + 1))?;
        if crate::disc::iso9660::pe2_disc(&exe) != Some(i) || bytes.is_empty() {
            return Err(format!("Select US Disc {}.", i + 1));
        }
        h.update(Sha256::digest(bytes));
    }
    Ok(h.finalize().into())
}
fn proof(key: &[u8; 32], challenge: &str, sha: &str, offset: u64) -> String {
    sign_request(key, &format!("PE2DE/1\n{challenge}\n{sha}\n{offset}"))
}

fn sign_request(key: &[u8; 32], message: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
    mac.update(message.as_bytes());
    format!("{:x}", mac.finalize().into_bytes())
}

fn partial(dst: &Path, release: &Release) -> PathBuf {
    dst.with_extension(format!("{}.part", &release.sha[..16]))
}
fn saved_path(home: &Path, release: &Release) -> PathBuf {
    let staged = partial(&release.path(home), release);
    if !staged.exists() {
        let name = staged.file_name().unwrap();
        if let Some(old) = legacy_dir(home).map(|dir| dir.join(name)).filter(|p| p.is_file()) {
            return old;
        }
        let old = home.join(name);
        if old.is_file() {
            return old;
        }
    }
    staged
}
pub fn saved_bytes(target: Option<&Release>) -> u64 {
    let release = target.cloned().unwrap_or_else(current);
    let path = saved_path(crate::paths::user_dir(), &release);
    let len = path.metadata().map_or(0, |m| m.len().min(release.size));
    if len > 0 && path.with_extension("resume").is_file() {
        return ranges::saved(&path, &release, len);
    }
    len
}

fn valid_chunk(f: &mut File, start: u64, length: u64, digest: &str) -> Result<bool, String> {
    f.seek(SeekFrom::Start(start)).map_err(invalid)?;
    let mut h = Sha256::new();
    let n = io::copy(&mut f.take(length), &mut h).map_err(invalid)?;
    Ok(n == length && format!("{:x}", h.finalize()) == digest)
}

mod incremental;
mod ranges;

fn challenge(agent: &ureq::Agent, origin: &str) -> Result<String, String> {
    let mut c = agent.get(format!("{origin}/challenge")).call().map_err(|_| "Pack service unavailable.")?;
    if c.status() != 200 {
        return Err("Pack service unavailable.".into());
    }
    let ticket = c.body_mut().with_config().limit(256).read_to_string().map_err(invalid)?;
    if ticket.len() != 32 + 1 + 13 + 1 + 64 || !ticket.bytes().all(|b| b.is_ascii_hexdigit() || b == b'.') {
        return Err("Invalid challenge.".into());
    }
    Ok(ticket)
}

fn stream(
    release: &Release,
    agent: &ureq::Agent,
    origin: &str,
    key: &[u8; 32],
    offset: u64,
    end: u64,
    stop: &AtomicBool,
    mut write: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let (size, sha) = (release.size, release.sha.as_str());
    if stop.load(Ordering::Relaxed) {
        return Err("Download paused.".into());
    }
    let boundary = size.min((offset / CHUNK + 1) * CHUNK);
    if end <= offset || end > boundary {
        return Err(invalid("range outside chunk"));
    }
    let retry = "Download interrupted. Try again to resume.";
    let ticket = challenge(agent, origin)?;
    let mut req = agent
        .post(format!("{origin}/pack"))
        .header("X-Challenge", &ticket)
        .header("X-Release", sha)
        .header("X-Offset", offset.to_string());
    let tag = if end == boundary {
        proof(key, &ticket, sha, offset)
    } else {
        let len = end - offset;
        req = req.header("X-Length", len.to_string());
        sign_request(key, &format!("PE2DE/range/1\n{ticket}\n{sha}\n{offset}\n{len}"))
    };
    let mut r = req.header("X-Proof", tag)
        .send_empty()
        .map_err(|e| match e {
            ureq::Error::StatusCode(403) => "Could not verify both original US discs.",
            ureq::Error::StatusCode(409) => "Pack version changed. Reopen the launcher and try again.",
            _ => retry,
        })?;
    if r.status() != 206
        || r.headers().get("Content-Range").and_then(|h| h.to_str().ok())
            != Some(&format!("bytes {offset}-{}/{size}", end - 1))
    {
        return Err("The server returned an unexpected pack range.".into());
    }
    let mut body = r.body_mut().with_config().limit(end - offset).reader();
    // A TLS read can be tiny. Amortize seeks and progress messages, but
    // keep the final short block on disconnect or pause.
    let mut buf = vec![0; 512 * 1024];
    let mut filled = 0;
    let mut remaining = end - offset;
    while remaining > 0 {
        if stop.load(Ordering::Relaxed) {
            if filled > 0 {
                write(&buf[..filled])?;
            }
            return Err("Download paused. Choose Resume to continue.".into());
        }
        let n = body.read(&mut buf[filled..]).unwrap_or(0);
        if n == 0 {
            if filled > 0 {
                write(&buf[..filled])?;
            }
            return Err(retry.into());
        }
        remaining -= n as u64;
        filled += n;
        if filled == buf.len() || remaining == 0 {
            write(&buf[..filled])?;
            filled = 0;
        }
    }
    Ok(())
}

#[cfg(test)]
fn receive(
    release: &Release,
    agent: &ureq::Agent,
    origin: &str,
    key: &[u8; 32],
    out: &mut File,
    mut offset: u64,
    stop: &AtomicBool,
    report: &impl Fn(u64, u64),
) -> Result<(), String> {
    out.seek(SeekFrom::Start(offset)).map_err(invalid)?;
    let end = release.size.min((offset / CHUNK + 1) * CHUNK);
    stream(release, agent, origin, key, offset, end, stop, |data| {
        out.write_all(data).map_err(invalid)?;
        offset += data.len() as u64;
        report(offset, release.size);
        Ok(())
    })?;
    out.sync_all().map_err(invalid)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackCheck {
    Existing,
    Reusing,
    Final,
}

pub fn download(
    offer: Option<Release>,
    paths: [String; 2],
    stop: &AtomicBool,
    report: impl Fn(u64, u64) + Sync,
    checking: impl Fn(PackCheck, u64, u64) + Sync,
) -> Result<String, String> {
    let origin = origin().ok_or("Downloads are not yet available.")?;
    let key = disc_key(&paths)?;
    let home = crate::paths::user_dir();
    let active = current();
    let target =
        offer.or_else(|| catalog::latest(origin)).filter(|r| r.newer_than(&active)).unwrap_or_else(|| active.clone());
    ensure_storage(home)?;
    let dst = target.path(home);
    if dst.is_file() && verify_file(&dst, &target, |n, size| checking(PackCheck::Existing, n, size)).is_ok() {
        target.activate(home)?;
        return Ok(format!("HD Pack {} is up to date.", target.version()));
    }
    tls();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_recv_body(Some(Duration::from_secs(300)))
        .build()
        .into();
    transfer(&target, &agent, origin, &key, home, stop, &report, &checking)?;
    target.activate(home)?;
    Ok(format!("HD Pack {} installed and verified.", target.version()))
}

pub(super) fn transfer(
    release: &Release,
    agent: &ureq::Agent,
    origin: &str,
    key: &[u8; 32],
    home: &Path,
    stop: &AtomicBool,
    report: &(impl Fn(u64, u64) + Sync),
    checking: &(impl Fn(PackCheck, u64, u64) + Sync),
) -> Result<String, String> {
    let size = release.size;
    let dst = release.path(home);
    let tmp = partial(&dst, release);
    let saved = saved_path(home, release);
    if saved != tmp && open_asset(&saved)?.is_some() {
        crate::paths::migrate(&saved, &tmp).map_err(invalid)?;
        // The journal is optional. Ranges are verified again before use.
        let journal = saved.with_extension("resume");
        if journal.is_file() {
            let _ = crate::paths::migrate(&journal, &tmp.with_extension("resume"));
        }
    }
    let active = Release::current(home);
    let previous = open_asset(&active.installed_path(home))?.map(|(f, _)| f);
    let mut f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .share_mode(1)
        .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&tmp)
        .map_err(invalid)?;
    use std::os::windows::fs::MetadataExt;
    let metadata = f.metadata().map_err(invalid)?;
    if metadata.file_attributes() & 0x400 != 0 || !metadata.is_file() {
        return Err("Unsafe staging path.".into());
    }
    // Check the actual opened handle for hard links before the first write.
    crate::hd_pack::regular_handle(&f, &tmp)?;
    if metadata.len() > size {
        f.set_len(0).map_err(invalid)?
    }
    if previous.is_some() || metadata.len() > 0 {
        checking(PackCheck::Existing, 0, 0);
    }
    let plan = if let Some(old) = previous.as_ref()
        && release.newer_than(&active) && !stop.load(Ordering::Relaxed)
    {
        incremental::prepare(&active, old, release, agent, origin, key)
    } else {
        None
    };
    ranges::fetch(release, agent, origin, key, &mut f, &tmp, previous, plan.as_ref(), stop, report, checking)?;
    drop(f);
    checking(PackCheck::Final, 0, size);
    let verify = |n, size| checking(PackCheck::Final, n, size);
    verify_file(&tmp, release, verify)?;
    if stop.load(Ordering::Relaxed) {
        return Err("Installation paused.".into());
    }
    if open_asset(&dst)?.is_some() {
        if verify_file(&dst, release, verify).is_ok() {
            return Ok("The HD Pack is up to date.".into());
        }
    }
    std::fs::rename(&tmp, &dst).map_err(invalid)?;
    Ok("HD Pack installed and verified.".into())
}

#[cfg(test)]
#[test]
fn old_partial_resumes_in_the_new_directory_without_contacting_the_server() {
    let dir = std::env::temp_dir().join(format!("pe2de-resume-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let release = Release::baseline();
    let dst = release.path(&dir);
    let part = partial(&dst, &release);
    let old = dir.join(part.file_name().unwrap());
    std::fs::write(&old, b"partial").unwrap();
    assert_eq!(saved_path(&dir, &release), old);
    assert!(!dir.join(PACK_DIR).exists());
    ensure_storage(&dir).unwrap();
    let idle = |_, _| {};
    let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
    let paused = AtomicBool::new(true);
    let result = transfer(&release, &agent, "", &[0; 32], &dir, &paused, &idle, &|_, _, _| {});
    assert!(result.unwrap_err().contains("paused"));
    assert_eq!(saved_path(&dir, &release), part);
    assert_eq!(std::fs::read(&part).unwrap(), b"partial");
    assert!(!old.exists() && !dst.exists());
    std::fs::remove_file(part).unwrap();
    std::fs::remove_dir(dir.join(PACK_DIR)).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[cfg(test)]
#[test]
#[ignore = "real US disc pair and an isolated local Worker fixture required"]
fn local_delivery() {
    use std::{
        io::BufRead,
        process::{Command, Stdio},
    };
    let baseline = Release::baseline();
    let config = std::fs::read_to_string(std::env::var_os("PE2_TEST_CONFIG").unwrap()).unwrap();
    let doc = config.parse::<toml_edit::DocumentMut>().unwrap();
    let paths = ["disc1", "disc2"].map(|k| doc["discs"][k].as_str().unwrap().to_string());
    assert!(disc_key(&[paths[1].clone(), paths[0].clone()]).is_err());
    assert!(disc_key(&[paths[0].clone(), String::new()]).is_err());
    let key = disc_key(&paths).unwrap();
    let mut mock = Command::new("node")
        .arg(std::env::var_os("PE2_WORKER_FIXTURE").unwrap())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(mock.stdin.as_mut().unwrap(), "{:x}", sha2::digest::Output::<Sha256>::from(key)).unwrap();
    let mut port = String::new();
    io::BufReader::new(mock.stdout.take().unwrap()).read_line(&mut port).unwrap();
    let origin = format!("http://127.0.0.1:{}", port.trim().parse::<u16>().unwrap());
    assert_eq!(catalog::latest(&origin).unwrap().sha, baseline.sha);
    let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
    let dest = archive_path().with_extension(format!("fixture-{}", std::process::id()));
    let mut out = File::options().create_new(true).write(true).read(true).open(&dest).unwrap();
    let stop = AtomicBool::new(false);
    let no_progress = |_, _| {};
    assert!(
        receive(&baseline, &agent, &origin, &[0; 32], &mut out, 0, &stop, &no_progress)
            .unwrap_err()
            .contains("verify both")
    );
    assert_eq!(out.metadata().unwrap().len(), 0);
    let pause = |n, _| {
        if n > 1048576 {
            stop.store(true, Ordering::Relaxed)
        }
    };
    assert!(receive(&baseline, &agent, &origin, &key, &mut out, 0, &stop, &pause).unwrap_err().contains("paused"));
    let offset = out.metadata().unwrap().len();
    assert!(offset > 0 && offset < 32 * 1024 * 1024);
    drop(out);
    let mut out = File::options().read(true).write(true).open(&dest).unwrap();
    stop.store(false, Ordering::Relaxed);
    receive(&baseline, &agent, &origin, &key, &mut out, offset, &stop, &no_progress).unwrap();
    assert_eq!(out.metadata().unwrap().len(), CHUNK);
    let mut original = File::open(archive_path()).unwrap();
    out.rewind().unwrap();
    let mut a = vec![0; 1024 * 1024];
    let mut b = vec![0; 1024 * 1024];
    loop {
        let n = out.read(&mut a).unwrap();
        if n == 0 {
            break;
        }
        original.read_exact(&mut b[..n]).unwrap();
        assert!(a[..n] == b[..n]);
    }
    drop(out);
    std::fs::remove_file(dest).unwrap();
    if std::env::var_os("PE2_TEST_FULL_TRANSFER").is_some() {
        let dir = std::env::temp_dir().join(format!("pe2-full-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        ensure_storage(&dir).unwrap();
        let target = baseline.path(&dir);
        std::fs::write(&target, b"previous").unwrap();
        let result = transfer(&baseline, &agent, &origin, &key, &dir, &stop, &pause, &|_, _, _| {});
        assert!(result.unwrap_err().contains("paused"));
        assert_eq!(std::fs::read(&target).unwrap(), b"previous");
        let part = partial(&target, &baseline);
        assert!(part.metadata().unwrap().len() > 0);
        let resume = part.with_extension("resume");
        let hints = std::fs::read(&resume).unwrap();
        assert_eq!(hints.len(), baseline.chunks.len() * 8);
        let (index, prefix) = hints.chunks_exact(8).enumerate().find_map(|(index, b)| {
            let n = u64::from_le_bytes(b.try_into().unwrap());
            (n % CHUNK != 0).then_some((index, n))
        }).expect("at least one incomplete worker should be resumable");
        assert!(prefix > index as u64 * CHUNK);
        // Simulate a corrupt partial range after closing the launcher.
        let mut damage = File::options().write(true).open(&part).unwrap();
        damage.seek(SeekFrom::Start(index as u64 * CHUNK)).unwrap();
        damage.write_all(b"BAD").unwrap();
        drop(damage);
        stop.store(false, Ordering::Relaxed);
        transfer(&baseline, &agent, &origin, &key, &dir, &stop, &no_progress, &|_, _, _| {}).unwrap();
        assert_eq!(target.metadata().unwrap().len(), baseline.size);
        assert!(!part.exists() && !resume.exists());
        std::fs::remove_file(target).unwrap();
        std::fs::remove_dir(dir.join(PACK_DIR)).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
    drop(mock.stdin.take());
    mock.wait().unwrap();
}

// Explicit release smoke test. Run only with an isolated home and a real disc pair.
#[cfg(test)]
#[test]
#[ignore = "downloads and installs the current full pack into a dedicated QA home"]
fn live_pack_install() {
    let root = std::env::var_os("PE2_HOME").unwrap();
    assert_eq!(Path::new(&root), crate::paths::user_dir());
    assert_eq!(Path::new(&root).file_name().unwrap(), "live-install");
    let config = std::fs::read_to_string(std::env::var_os("PE2_TEST_CONFIG").unwrap()).unwrap();
    let doc = config.parse::<toml_edit::DocumentMut>().unwrap();
    let paths = ["disc1", "disc2"].map(|k| doc["discs"][k].as_str().unwrap().to_string());
    let release = catalog::latest(origin().unwrap()).expect("no verified online release");
    let version = release.version();
    let result = download(
        Some(release),
        paths,
        &AtomicBool::new(false),
        |n, size| {
            if n % (CHUNK * 20) == 0 || n == size {
                eprintln!("{n} of {size}");
            }
        },
        |_, _, _| {},
    );
    assert!(result.is_ok(), "{result:?}");
    assert!(installed());
    assert_eq!(current().version(), version);
}

#[cfg(test)]
mod bench;
