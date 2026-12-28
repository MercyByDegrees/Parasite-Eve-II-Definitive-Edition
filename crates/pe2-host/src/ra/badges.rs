//! Public badge downloads are independent of the signed-in client. A local
//! trigger can start fetching art, but only a matching server acknowledgement
//! can display an unlock. No user credentials or game snapshots enter this thread.
use super::overlay;
use crate::mods::Picture;
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    thread,
    time::Duration,
};

const MAX_BYTES: u64 = 256 * 1024;
const MAX_SIDE: u32 = 256;

enum Job {
    Prepare(u32, String),
    Confirmed(u32, String, String, u32),
}

fn media_agent() -> ureq::Agent {
    super::client::https_agent_with_timeout(
        format!("PE2DE/{} (Windows)", crate::launcher_update::VERSION),
        Duration::from_secs(2),
    )
}

fn queue(job: Job) {
    static WORKER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let sender = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let _ = thread::Builder::new().name("ra-badges".into()).spawn(move || {
            let cache = if crate::recomplauncher::managed() {
                Some(crate::paths::user_dir().join("cache/RetroAchievements/Badges"))
            } else {
                std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join("PE2DE/Cache/RetroAchievements/Badges"))
            };
            let agent = media_agent();
            let mut art = HashMap::new();
            for job in rx {
                match job {
                    Job::Prepare(id, name) => {
                        if let Some(picture) = load(cache.as_deref(), &name, |url| download(&agent, url)) {
                            art.insert(id, picture);
                        }
                    }
                    Job::Confirmed(id, title, description, points) => {
                        overlay::award(&title, &description, points, art.remove(&id).as_ref());
                    }
                }
            }
        });
        tx
    });
    if let Err(mpsc::SendError(Job::Confirmed(_, title, description, points))) = sender.send(job) {
        overlay::award(&title, &description, points, None);
    }
}

pub(super) fn prepare(id: u32, name: String) {
    queue(Job::Prepare(id, name));
}
pub(super) fn confirmed(id: u32, title: String, description: String, points: u32) {
    queue(Job::Confirmed(id, title, description, points));
}

fn download(agent: &ureq::Agent, url: &str) -> Option<Vec<u8>> {
    let mut response = agent.get(url).call().ok()?;
    if response.status() != 200 {
        return None;
    }
    response.body_mut().with_config().limit(MAX_BYTES).read_to_vec().ok()
}

// Cap both compressed and decoded sizes before the shared PNG reader allocates.
fn decode(bytes: &[u8]) -> Option<Picture> {
    if bytes.len() as u64 > MAX_BYTES || bytes.get(..8)? != b"\x89PNG\r\n\x1a\n" || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let side = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    if !(1..=MAX_SIDE).contains(&side) || bytes.get(16..20)? != bytes.get(20..24)? {
        return None;
    }
    let pic = crate::mods::decode_png(bytes, true).ok()?;
    (pic.width == side && pic.height == side && pic.rgba.chunks_exact(4).any(|px| px[3] != 0)).then_some(pic)
}

fn load(cache: Option<&Path>, name: &str, fetch: impl FnOnce(&str) -> Option<Vec<u8>>) -> Option<Picture> {
    // Accept only the canonical identifier from rc_client, never an arbitrary
    // host, path or URL. Preserve the leading zeroes on older badges.
    if !(1..=7).contains(&name.len()) || !name.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let path = cache.map(|dir| dir.join(format!("{name}.png")));
    if let Some(path) = path.as_ref()
        && let Ok(file) = fs::File::open(path)
    {
        let mut buf = Vec::new();
        if file.take(MAX_BYTES + 1).read_to_end(&mut buf).is_ok()
            && let Some(pic) = decode(&buf)
        {
            return Some(pic);
        }
    }
    let bytes = fetch(&format!("https://media.retroachievements.org/Badge/{name}.png"))?;
    let pic = decode(&bytes)?;
    // Read-only profiles still display the downloaded artwork.
    if let Some(path) = path
        && let Some(parent) = path.parent()
        && fs::create_dir_all(parent).is_ok()
    {
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        if fs::write(&temp, &bytes).is_err() || fs::rename(&temp, path).is_err() {
            let _ = fs::remove_file(temp);
        }
    }
    Some(pic)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires the public RA badge CDN only"]
    fn public_badge_art() {
        let agent = media_agent();
        for name in ["108349", "108344", "108343"] {
            let pic = load(None, name, |url| download(&agent, url)).expect("public artwork");
            assert_eq!((pic.width, pic.height), (64, 64));
        }
    }
    fn image() -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut enc = png::Encoder::new(&mut bytes, 2, 2);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&[127; 12]).unwrap();
        bytes
    }
    #[test]
    fn cache_and_repair_without_account_requests() {
        let dir = std::env::temp_dir().join(format!(
            "pe2de-badge-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let file = dir.join("00001.png");
        let pic = load(Some(&dir), "00001", |url| {
            assert_eq!(url, "https://media.retroachievements.org/Badge/00001.png");
            Some(image())
        })
        .unwrap();
        assert_eq!(pic.rgba.len(), 16);
        assert_eq!(load(Some(&dir), "00001", |_| panic!("cache hit")).unwrap().rgba, pic.rgba);
        fs::write(&file, b"truncated").unwrap();
        assert!(load(Some(&dir), "00001", |_| Some(image())).is_some());
        assert_eq!(fs::read(&file).unwrap(), image());
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn rejects_badge_paths_and_invalid_images() {
        for name in ["../1", "a", "10_lock", "12.png", "0000/02", "", "12345678", "https://example.org/"] {
            assert!(load(None, name, |_| panic!("invalid badge")).is_none());
        }
        assert!(load(None, "00001", |_| None).is_none());
        assert!(decode(b"not an image").is_none());
        let mut oversized = image();
        oversized[16..20].copy_from_slice(&99999u32.to_be_bytes());
        assert!(decode(&oversized).is_none());
        assert!(decode(&vec![0; MAX_BYTES as usize + 1]).is_none());
    }
}
