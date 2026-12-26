//! Adapted from the supplied PE2 Reforged Combined-R10.patch.
//! Frame-accurate artwork for the longer RGB16 room streams. Decode stays on
//! the native game clock; only a complete, recognized VRAM upload is replaced.
use super::{Library, Picture};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

type Rect = [i32; 4];
const INITIAL: u64 = 0xcbf29ce484222325;
const DISPLAY_STRIDE: i32 = 272;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Frame {
    rect: Rect,
    native: u64,
    picture: u64,
}
struct Entry {
    variants: Vec<Frame>,
    ahead: Vec<u64>,
}
struct Catalog {
    entries: HashMap<u64, Entry>,
    pictures: Library<u64>,
}

fn fingerprint(hash: u64, pixels: &[u16]) -> u64 {
    pixels.iter().flat_map(|s| s.to_le_bytes()).fold(hash, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3))
}

fn parse(line: &str) -> Option<(u64, u64, Frame)> {
    let mut fields = line.split_ascii_whitespace();
    let mut hex = || u64::from_str_radix(fields.next()?, 16).ok();
    let (clip, payload, native, picture) = (hex()?, hex()?, hex()?, hex()?);
    let mut number = || fields.next()?.parse::<i32>().ok();
    let rect = [number()?, number()?, number()?, number()?];
    let [x, y, w, h] = rect;
    if fields.next().is_some()
        || !(16..=320).contains(&w)
        || !(16..=240).contains(&h)
        || w % 16 != 0
        || h % 16 != 0
        || !(0..=1024 - w).contains(&x)
        || !(0..=512 - h).contains(&y)
    {
        return None;
    }
    Some((clip, payload, Frame { rect, native, picture }))
}

// Decode and expand streaming artwork on the prefetch thread. The authored
// frames have four texels per retail pixel. Integer display scales just
// replicate those texels, leaving the expensive presenting thread free.
fn load_frame(path: &std::path::Path) -> Result<Picture, String> {
    let src = super::read_png(path, false)?;
    #[cfg(not(test))]
    let scale = crate::config::get().video.scale.unwrap_or(4);
    #[cfg(test)]
    let scale = 4;
    if src.width > 1280
        || src.height > 960
        || (src.width == 896 && src.height == 1024)
        || (src.width == 1024 && src.height == 1152)
    {
        return Ok(src);
    }
    if scale == 4 || !(1..=8).contains(&scale) {
        return Ok(src);
    }
    if scale != 8 {
        let width = src.width / 4 * scale as u32;
        let height = src.height / 4 * scale as u32;
        let rgba = super::resize(&src, width, height);
        return Ok(Picture { width, height, rgba });
    }
    let width = src.width as usize * 2;
    let mut rgba = vec![0; width * src.height as usize * 2 * 4];
    for (row, data) in src.rgba.chunks_exact(src.width as usize * 4).enumerate() {
        let dest = &mut rgba[row * width * 8..(row + 1) * width * 8];
        let (top, bottom) = dest.split_at_mut(width * 4);
        for (two, one) in top.chunks_exact_mut(8).zip(data.chunks_exact(4)) {
            two[..4].copy_from_slice(one);
            two[4..].copy_from_slice(one);
        }
        bottom.copy_from_slice(top);
    }
    Ok(Picture { width: src.width * 2, height: src.height * 2, rgba })
}
fn catalog() -> &'static Catalog {
    static INDEX: OnceLock<Catalog> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut entries: HashMap<u64, Entry> = HashMap::new();
        let mut files = HashMap::new();
        #[cfg(test)]
        let root = std::env::var_os("MOTION_ROOT").map(std::path::PathBuf::from);
        #[cfg(not(test))]
        let root = super::enabled()
            .then(|| {
                super::installed()
                    .into_iter()
                    .find(|m| m.enabled && m.dir.join("stream-art/frames.tsv").is_file())
                    .map(|m| m.dir)
            })
            .flatten();
        if let Some(path) = root.map(|p| p.join("stream-art"))
            && let Ok(text) = std::fs::read_to_string(path.join("frames.tsv"))
        {
            let rows: Vec<_> = text.lines().filter_map(parse).collect();
            for (i, &(clip, payload, frame)) in rows.iter().enumerate() {
                let entry = entries.entry(payload).or_insert_with(|| Entry { variants: Vec::new(), ahead: Vec::new() });
                if !entry.variants.contains(&frame) {
                    entry.variants.push(frame);
                }
                files.entry(frame.picture).or_insert_with(|| path.join(format!("{:016x}.png", frame.picture)));
                for &(next, _, f) in rows[i..].iter().take(5) {
                    if next != clip {
                        break;
                    }
                    if !entry.ahead.contains(&f.picture) {
                        entry.ahead.push(f.picture);
                    }
                }
            }
        }
        if !entries.is_empty() {
            eprintln!("pe2: motion: {} frame keys, {} pictures", entries.len(), files.len());
        }
        Catalog {
            entries,
            pictures: Library {
                files,
                resolved: OnceLock::new(),
                loaded: Mutex::new(HashMap::new()),
                load: load_frame,
                budget: 128 << 20,
                clock: Default::default(),
            },
        }
    })
}
struct Upload {
    rect: Rect,
    next: i32,
    hash: u64,
}
#[derive(Default)]
struct Active {
    recent: VecDeque<u64>,
    upload: Option<Upload>,
    at: Option<Instant>,
}
fn active() -> &'static Mutex<Active> {
    static CURRENT: OnceLock<Mutex<Active>> = OnceLock::new();
    CURRENT.get_or_init(Default::default)
}
pub fn enabled() -> bool {
    !catalog().entries.is_empty()
}
pub fn frame(payload: u64) {
    let c = catalog();
    if c.entries.is_empty() {
        return;
    }
    let mut a = active().lock().unwrap();
    let Some(e) = c.entries.get(&payload) else {
        *a = Active::default();
        return;
    };
    if a.recent.front() != Some(&payload) {
        a.recent.push_front(payload);
        a.recent.truncate(4);
    }
    a.at = Some(Instant::now());
    drop(a);
    for &id in &e.ahead {
        let _ = c.pictures.get(id);
    }
}
fn destination(rect: Rect, sy: i32) -> Option<Rect> {
    let [x, y, w, h] = rect;
    (sy == y || (x + w <= 320 && y + h <= 240 && sy == y + DISPLAY_STRIDE)).then_some([x, sy, w, h])
}
pub fn replacement([sx, sy, sw, sh]: Rect, pixels: &[u16]) -> Option<(u64, Arc<Picture>, Rect)> {
    if sw != 16 || sh < 16 || pixels.len() != 16 * sh as usize || !enabled() {
        return None;
    }
    let c = catalog();
    let mut a = active().lock().unwrap();
    if a.at?.elapsed() > Duration::from_secs(1) {
        return None;
    }
    let candidates = |key: u64| c.entries[&key].variants.iter();
    if let Some(rect) = a
        .recent
        .iter()
        .flat_map(|&k| candidates(k))
        .filter(|f| f.rect[0] == sx && f.rect[3] == sh)
        .find_map(|f| destination(f.rect, sy))
    {
        a.upload = Some(Upload { rect, next: sx, hash: INITIAL });
    }
    let u = a.upload.as_mut()?;
    if u.rect[1] != sy || u.rect[3] != sh || u.next != sx {
        return None;
    }
    u.hash = fingerprint(u.hash, pixels);
    u.next += 16;
    if u.next != u.rect[0] + u.rect[2] {
        return None;
    }
    let done = a.upload.take()?;
    let f = *a
        .recent
        .iter()
        .flat_map(|&k| candidates(k))
        .find(|f| f.native == done.hash && destination(f.rect, sy) == Some(done.rect))?;
    drop(a);
    let picture = c.pictures.get(f.picture)?;
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n <= 3 || n % 120 == 0 {
        eprintln!("pe2: motion: matched #{n} {:016x} {:?}", f.picture, done.rect);
    }
    #[cfg(not(test))]
    if crate::runtime::trace("artwork") {
        eprintln!("[artwork] rgb16 stream frame {:016x} applied at {:?}", f.picture, done.rect);
    }
    let key = super::fnv1a(b"rgb16-stream".iter().copied().chain(f.picture.to_le_bytes()));
    Some((key, picture, done.rect))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stream_destination_matches_front_back_and_staging() {
        assert_eq!(destination([0, 24, 320, 192], 296), Some([0, 296, 320, 192]));
        assert_eq!(destination([640, 256, 48, 32], 256), Some([640, 256, 48, 32]));
        assert_eq!(destination([0, 24, 320, 192], 272), None);
        assert_eq!(destination([640, 256, 48, 32], 528), None);
        assert!(parse("10 20 30 40 1020 0 320 192").is_none());
    }
}

#[cfg(test)]
pub(super) fn check_frame(id: u64, decoded: &[u32]) {
    let Some(entry) = catalog().entries.get(&id) else { return };
    frame(id);
    let f = entry.variants[0];
    assert!(catalog().pictures.wait(f.picture, Duration::from_secs(5)).is_some());
    let [x, y, w, h] = f.rect;
    let mut pixels: Vec<_> =
        decoded.iter().flat_map(|v| [*v as u16, (*v >> 16) as u16]).take((w * h) as usize).collect();
    let feed = |p: &[u16], sy| {
        let mut out = None;
        for (i, col) in p.chunks_exact(16 * h as usize).enumerate() {
            out = replacement([x + i as i32 * 16, sy, 16, h], col);
        }
        out
    };
    pixels[0] ^= 1;
    assert!(feed(&pixels, y).is_none());
    pixels[0] ^= 1;
    assert_eq!(feed(&pixels, y).unwrap().2, f.rect);
    if x + w <= 320 && y + h <= 240 {
        assert_eq!(feed(&pixels, y + 272).unwrap().2, [x, y + 272, w, h]);
    }
}
