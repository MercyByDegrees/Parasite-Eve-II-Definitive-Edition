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
    fountain: HashMap<u64, usize>,
    plates: [Option<Picture>; 2],
}

// A8.4 copies a whole 176x144 movie into the scene at (77,17), including
// the original architecture. A8.7 does the same behind foliage at (0,8).
// Each registered HD plate stores dry luminance
// in alpha (255 outside the spray). Only moving highlights survive.
fn spray(frame: &mut Picture, plate: &Picture) {
    if (frame.width, frame.height) != (plate.width, plate.height) {
        return;
    }
    for (p, base) in frame.rgba.chunks_exact_mut(4).zip(plate.rgba.chunks_exact(4)) {
        let luma = (u16::from(p[0]) + 2*u16::from(p[1]) + u16::from(p[2])) / 4;
        let water = luma.saturating_sub(u16::from(base[3]));
        for k in 0..3 {
            let value = u16::from(base[k]);
            let tint = [211u16, 231, 235][k];
            p[k] = (value + (tint.saturating_sub(value) * water + 127) / 255) as u8;
        }
        p[3] = 255;
    }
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
    let mut src = super::read_png(path, false)?;
    let c = catalog();
    if let Some(key) = path.file_stem().and_then(|n| n.to_str()).and_then(|n| u64::from_str_radix(n, 16).ok())
        && let Some(&angle) = c.fountain.get(&key)
        && let Some(base) = &c.plates[angle]
    {
        spray(&mut src, base);
    }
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
        let mut fountain = HashMap::new();
        #[cfg(test)]
        let root = std::env::var_os("MOTION_ROOT").map(std::path::PathBuf::from);
        #[cfg(not(test))]
        let root = super::enabled()
            .then(|| {
                super::installed()
                    .into_iter()
                    .find(|m| m.enabled && crate::pack_store::is_file(&m.dir.join("stream-art/frames.tsv")))
                    .map(|m| m.dir)
            })
            .flatten();
        if let Some(path) = root.map(|p| p.join("stream-art"))
            && let Ok(text) = crate::pack_store::text(path.join("frames.tsv"))
        {
            let rows: Vec<_> = text.lines().filter_map(parse).collect();
            for (i, &(clip, payload, frame)) in rows.iter().enumerate() {
                if clip == 0xc1a87b32e3fbc8e4 && frame.rect == [384, 256, 176, 144] {
                    fountain.insert(frame.picture, 0);
                } else if clip == 0xd820ead0b2f16ce6 && frame.rect == [384, 256, 176, 128] {
                    fountain.insert(frame.picture, 1);
                }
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
        let plates = [("poseidon.png", 576), ("poseidon-garden.png", 512)].map(|(file, height)| {
            if fountain.is_empty() { return None; }
            super::installed().into_iter().filter(|m| m.enabled)
                .map(|m| m.dir.join("panoramas").join(file)).find(|p| crate::pack_store::is_file(p))
                .and_then(|path| super::read_png(&path, true).ok())
                .filter(|p| (p.width, p.height) == (704, height))
        });
        let restored = fountain.values().filter(|&&angle| plates[angle].is_some()).count();
        if restored > 0 {
            eprintln!("[fountain] masking {restored} Poseidon frames");
        }
        Catalog {
            plates,
            fountain,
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
    pending_plaza: Option<Frame>,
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
    if sx == 704 && sy == 0 && sh == 192 {
        a.pending_plaza = None;
    }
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
    let Some(picture) = c.pictures.get(f.picture) else {
        // Keep the restored scene during cold reads. A distinct key prevents
        // the GPU cache retaining this still in place of a later moving frame.
        if let Some(&angle) = c.fountain.get(&f.picture) && let Some(base) = &c.plates[angle] {
            static STILL: [OnceLock<Arc<Picture>>; 2] = [const { OnceLock::new() }; 2];
            let still = STILL[angle].get_or_init(|| {
                let mut rgba = base.rgba.clone();
                for a in rgba[3..].iter_mut().step_by(4) { *a = 255; }
                Arc::new(Picture { width: base.width, height: base.height, rgba })
            });
            return Some((0x504f_5345_4944_4f4e + angle as u64, Arc::clone(still), done.rect));
        }
        if done.rect == PLAZA {
            a.pending_plaza = Some(f);
        }
        return None;
    };
    drop(a);
    Some(matched(f, picture, done.rect))
}

pub(crate) const PLAZA: Rect = [704, 0, 320, 192];

// A stopped traversal keeps copying this staging rectangle without decoding
// another frame. Retry asynchronously, checking the original column order
// again before allowing a late PNG to replace anything on the card.
pub(crate) fn plaza_ready(vram: &[u16]) -> Option<(u64, Arc<Picture>, Rect)> {
    let mut a = active().lock().unwrap();
    let f = a.pending_plaza?;
    let picture = catalog().pictures.get(f.picture)?;
    a.pending_plaza = None;
    let mut hash = INITIAL;
    for x in (704..1024).step_by(16) {
        for y in 0..192 {
            let pos = 1024 * y + x;
            hash = fingerprint(hash, &vram[pos..pos + 16]);
        }
    }
    if hash != f.native {
        return None;
    }
    eprintln!("pe2: motion: caught up on held plaza frame {:016x}", f.picture);
    Some(matched(f, picture, PLAZA))
}

fn matched(f: Frame, picture: Arc<Picture>, rect: Rect) -> (u64, Arc<Picture>, Rect) {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n <= 3 || n % 120 == 0 {
        eprintln!("pe2: motion: matched #{n} {:016x} {:?}", f.picture, rect);
    }
    #[cfg(not(test))]
    if crate::runtime::trace("artwork") {
        eprintln!("[artwork] rgb16 stream frame {:016x} applied at {:?}", f.picture, rect);
    }
    let key = super::fnv1a(b"rgb16-stream".iter().copied().chain(f.picture.to_le_bytes()));
    (key, picture, rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fountain_preserves_architecture_and_masks_dry_picture() {
        let plate = Picture { width: 3, height: 1, rgba: vec![10,20,30,255, 10,20,30,100, 10,20,30,20] };
        let mut movie = Picture { width: 3, height: 1, rgba: vec![255,255,255,255, 80,80,80,255, 210,210,210,255] };
        spray(&mut movie, &plate);
        assert_eq!(&movie.rgba[..8], &[10,20,30,255, 10,20,30,255]);
        assert!(movie.rgba[8] > 130 && movie.rgba[10] > movie.rgba[8]);
        assert_eq!(movie.rgba[11], 255);
    }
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
#[test]
#[ignore = "needs MOTION_ROOT and PE2_HOME with both fountain plates"]
fn garden_spray_assets() {
    let c = catalog();
    // A8.7 has 315 frames. One still is reused 49 times.
    assert_eq!(c.fountain.values().filter(|&&a| a == 1).count(), 267);
    let dry = fountain_sample(0x8786265fc0340543);
    let wet = fountain_sample(0x3ca53ec5163b518c);
    assert_eq!((dry.width, dry.height), (704, 512));
    let mut moving = 0;
    for (idx, (a, b)) in dry.rgba.chunks_exact(4).zip(wet.rgba.chunks_exact(4)).enumerate() {
        assert_eq!((a[3], b[3]), (255, 255));
        if a != b {
            assert_ne!(c.plates[1].as_ref().unwrap().rgba[idx*4+3], 255);
            moving += 1;
        }
    }
    eprintln!("garden changes: {moving}");
    assert!(moving > 100);
}

#[cfg(test)]
pub(crate) fn fountain_sample(id: u64) -> Arc<Picture> {
    let c = catalog();
    assert_eq!(c.fountain.values().filter(|&&a| a == 0).count(), 315);
    assert!(c.plates[c.fountain[&id]].is_some());
    c.pictures.wait(id, Duration::from_secs(5)).unwrap()
}

#[cfg(test)]
pub(super) fn check_held_plaza(id: u64, decoded: &[u32]) {
    let mut vram = vec![0u16;1024*512];
    let pixels: Vec<_> = decoded.iter().flat_map(|v| [*v as u16, (*v >> 16) as u16]).collect();
    for (i,col) in pixels.chunks_exact(16*192).take(20).enumerate() {
        for (y,r) in col.chunks_exact(16).enumerate() {
            let start = 704+i*16+y*1024;
            vram[start..start+16].copy_from_slice(r);
        }
    }
    // Force an uncached first look-up with no prefetch.
    let mut a = active().lock().unwrap();
    a.recent.push_front(id);
    a.at = Some(Instant::now());
    drop(a);
    for (i,col) in pixels.chunks_exact(16*192).take(20).enumerate() {
        assert!(replacement([704+i as i32*16,0,16,192],col).is_none());
    }
    let pending = active().lock().unwrap().pending_plaza.unwrap();
    let pic = catalog().pictures.wait(id,Duration::from_secs(5)).unwrap();
    vram[704] ^= 1;
    assert!(plaza_ready(&vram).is_none());
    active().lock().unwrap().pending_plaza = Some(pending);
    vram[704] ^= 1;
    let (_,late,rect) = plaza_ready(&vram).unwrap();
    assert!(Arc::ptr_eq(&pic,&late));
    assert_eq!(rect,PLAZA);
    assert!(plaza_ready(&vram).is_none());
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
