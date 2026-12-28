//! Backgrounds and full-screen pictures (docs/MODDING.md): a mod's
//! `backgrounds/<hash>.png`, where the hash is `screen_hash` of the
//! 320x240 (or so) image the game sends to the GPU, or
//! `backgrounds/<place>.png` (`place_name`: the disc file and chunk it comes
//! from, the same on any version's discs), found on the discs when the game
//! starts and remembered in `background-places.tsv`. The extract saves each
//! one the discs hold as `dumps/backgrounds/<folder>/<place>.png`. Loaded
//! as their disc file is read (`file_read`), the GPU shows them in place of
//! the game's screen images (runtime/gpu/mod.rs).

pub mod preload;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use super::{Library, Mod, Picture, enabled, files, indexed_textures, installed, mod_files, read_png, textures};

// Keep existing HD Pack installations usable. Only the known legacy title
// plate is eligible, so future packs and user replacements take precedence.
const MENU_PLATE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/title-menu.png"));

pub(super) fn menu_override(path: &Path, webp: &[u8]) -> Option<Picture> {
    use sha2::{Digest, Sha256};
    if MENU_PLATE.is_empty() || !path.ends_with("reforged-backgrounds/backgrounds/ad23c2f4f81a0da4.png") {
        return None;
    }
    let expected = "5c355a7e9b1b81f9fe4342e2e7eb86368121490bb0a0fb30155b87dbc11e4733";
    if format!("{:x}", Sha256::digest(webp)) != expected {
        return None;
    }
    super::decode_png(MENU_PLATE, false).ok()
}

/// Bytes of loaded backgrounds kept (a few rooms' worth at 8x).
const BACKGROUNDS_BUDGET: usize = 320 << 20;

fn backgrounds() -> &'static Library<u64> {
    static INDEX: OnceLock<Library<u64>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let library = Library::scan(
            "backgrounds",
            ".png",
            |s| match background_name(s)? {
                BackgroundName::Hash(hash) => Some(hash),
                BackgroundName::Place(..) => None,
            },
            |p| read_png(p, false),
            BACKGROUNDS_BUDGET,
        );
        if enabled() {
            let mods: Vec<Mod> = installed().into_iter().filter(|m| m.enabled).collect();
            for m in &mods {
                let version = m.version.as_deref().map(|v| format!(" {v}")).unwrap_or_default();
                let author = m.author.as_deref().map(|a| format!(" by {a}")).unwrap_or_default();
                let about = m.description.as_deref().map(|d| format!(": {d}")).unwrap_or_default();
                eprintln!("pe2: mod: {}{version}{author}{about}", m.name);
            }
            if !mods.is_empty() {
                eprintln!(
                    "pe2: mods: {} on, {} backgrounds ({} by place), {} textures, {} indexed textures",
                    mods.len(),
                    library.files.len() + background_places().len(),
                    background_places().len(),
                    textures().files.len(),
                    indexed_textures().files.len()
                );
            }
        }
        library
    })
}

/// What a background's file name says: the hash of the picture the game
/// shows, or where the picture is on the discs (`place_name`).
#[derive(Debug, PartialEq)]
enum BackgroundName {
    Hash(u64),
    Place(String, usize),
}

/// The name of the background at chunk `chunk` of the disc file `key`:
/// `stage1/1001/file2` chunk 3 is `stage1_1001_file2_3`.
pub fn place_name(key: &str, chunk: usize) -> String {
    format!("{}_{chunk}", key.replace('/', "_"))
}

fn background_name(stem: &str) -> Option<BackgroundName> {
    if stem.len() == 16
        && let Ok(hash) = u64::from_str_radix(stem, 16)
    {
        return Some(BackgroundName::Hash(hash));
    }
    let (key, chunk) = stem.rsplit_once('_')?;
    let key = key.replace('_', "/");
    if !(key.starts_with("stage") && key.contains("/file")) {
        return None;
    }
    Some(BackgroundName::Place(key, chunk.parse().ok()?))
}

/// The mods' backgrounds named by place, lowest priority first.
pub(crate) fn background_places() -> &'static [(PathBuf, String)] {
    static PLACES: OnceLock<Vec<(PathBuf, String)>> = OnceLock::new();
    PLACES.get_or_init(|| {
        mod_files("backgrounds", ".png")
            .into_iter()
            .filter(|(_, stem)| matches!(background_name(stem), Some(BackgroundName::Place(..))))
            .collect()
    })
}

/// Finds on the discs the pictures of the backgrounds mods name by place,
/// then lets them be used. What was found before is kept in
/// `background-places.tsv` in the data folder, so with the same discs only
/// places not looked up yet are read (on a thread: a few seconds for a
/// whole translation's, while the title shows, when only those named by
/// hash are used).
pub(super) fn resolve_background_places(discs: &[PathBuf]) {
    if background_places().is_empty() || discs.is_empty() {
        return;
    }
    let since = std::time::Instant::now();
    let wanted: std::collections::HashSet<files::Place> = background_places()
        .iter()
        .filter_map(|(_, stem)| match background_name(stem)? {
            BackgroundName::Place(key, chunk) => Some((key, chunk)),
            BackgroundName::Hash(_) => None,
        })
        .collect();
    let cache = if crate::recomplauncher::managed() {
        let dir = crate::paths::user_file("cache");
        let _ = std::fs::create_dir_all(&dir);
        dir.join("background-places.tsv")
    } else {
        crate::paths::user_file("background-places.tsv")
    };
    let signature = discs_signature(discs);
    let mut known = read_places(&cache, &signature);
    known.retain(|place, _| wanted.contains(place));
    let missing: std::collections::HashSet<files::Place> =
        wanted.iter().filter(|p| !known.contains_key(*p)).cloned().collect();
    if missing.is_empty() {
        use_background_places(&wanted, &known, since);
        return;
    }
    let discs = discs.to_vec();
    std::thread::spawn(move || {
        // Each disc on a thread of its own.
        let found: Vec<_> = std::thread::scope(|scope| {
            let jobs: Vec<_> =
                discs.iter().map(|image| scope.spawn(|| files::background_hashes(image, &missing))).collect();
            jobs.into_iter()
                .zip(&discs)
                .filter_map(|(job, image)| match job.join() {
                    Ok(Ok(found)) => Some(found),
                    Ok(Err(e)) => {
                        eprintln!("pe2: mods: {}: {e}", image.display());
                        None
                    }
                    Err(_) => None,
                })
                .flatten()
                .collect()
        });
        // Looked up: those not found too (no background there).
        for place in &missing {
            known.entry(place.clone()).or_default();
        }
        // A place on both discs is there twice, most often the same picture.
        for (place, hash) in found {
            let hashes = known.entry(place).or_default();
            if !hashes.contains(&hash) {
                hashes.push(hash);
            }
        }
        use_background_places(&wanted, &known, since);
        if let Err(e) = write_places(&cache, &signature, &known) {
            eprintln!("pe2: mods: {}: {e}", cache.display());
        }
    });
}

/// Where each place's pictures are now known: the backgrounds named by place
/// are used from here on, with those named by hash.
fn use_background_places(
    wanted: &std::collections::HashSet<files::Place>,
    hashes: &HashMap<files::Place, Vec<u64>>,
    since: std::time::Instant,
) {
    let mut by_file: HashMap<String, Vec<u64>> = HashMap::new();
    for (place, found) in hashes {
        by_file.entry(place.0.clone()).or_default().extend(found);
    }
    let _ = BACKGROUNDS_BY_FILE.set(by_file);
    // All of them again in priority order, those named by hash too.
    let mut files = HashMap::new();
    for (path, stem) in mod_files("backgrounds", ".png") {
        match background_name(&stem) {
            Some(BackgroundName::Hash(hash)) => {
                files.insert(hash, path);
            }
            Some(BackgroundName::Place(key, chunk)) => {
                for &hash in hashes.get(&(key, chunk)).into_iter().flatten() {
                    files.insert(hash, path.clone());
                }
            }
            None => {}
        }
    }
    let missing = wanted.iter().filter(|p| hashes.get(*p).is_none_or(Vec::is_empty)).count();
    let not = if missing > 0 { format!(", {missing} not (no background there)") } else { String::new() };
    eprintln!(
        "pe2: mods: {} backgrounds by place found on the discs in {:.1} s{not}",
        wanted.len() - missing,
        since.elapsed().as_secs_f32()
    );
    let _ = backgrounds().resolved.set(files);
}

/// The disc images as the places' cache was made from: their paths, sizes
/// and times of change.
fn discs_signature(discs: &[PathBuf]) -> String {
    discs
        .iter()
        .map(|d| {
            let meta = std::fs::metadata(d).ok();
            let size = meta.as_ref().map_or(0, std::fs::Metadata::len);
            let time = meta
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |t| t.as_secs());
            format!("{} {size} {time}", d.display())
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The places' cache: `# discs <signature>`, then a line for each place
/// looked up, `<file key> <chunk> <hashes>` (none when there was no
/// background there). Empty when made from other discs.
fn read_places(cache: &Path, signature: &str) -> HashMap<files::Place, Vec<u64>> {
    let Ok(text) = std::fs::read_to_string(cache) else { return HashMap::new() };
    let mut lines = text.lines();
    if lines.next() != Some(&format!("# discs {signature}")) {
        return HashMap::new();
    }
    lines
        .filter_map(|line| {
            let mut parts = line.split(' ');
            let key = parts.next()?.to_string();
            let chunk = parts.next()?.parse().ok()?;
            let hashes = parts.map(|h| u64::from_str_radix(h, 16)).collect::<Result<_, _>>().ok()?;
            Some(((key, chunk), hashes))
        })
        .collect()
}

fn write_places(cache: &Path, signature: &str, places: &HashMap<files::Place, Vec<u64>>) -> std::io::Result<()> {
    let mut lines: Vec<String> = places
        .iter()
        .map(|((key, chunk), hashes)| {
            std::iter::once(format!("{key} {chunk}"))
                .chain(hashes.iter().map(|h| format!("{h:016x}")))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    lines.sort();
    std::fs::write(cache, format!("# discs {signature}\n{}\n", lines.join("\n")))
}

/// Disc file -> the screen images of its backgrounds that mods name by
/// place (found when the game starts).
static BACKGROUNDS_BY_FILE: OnceLock<HashMap<String, Vec<u64>>> = OnceLock::new();

// Hash-named HD backgrounds can be loaded before the GPU sees the image.
// These hints never select a replacement: the actual screen hash still does.
#[derive(Default)]
pub(super) struct Hints {
    pub(super) files: HashMap<String, Vec<u64>>,
    rooms: HashMap<String, Vec<u64>>,
    variants: HashMap<(u64,super::TextureKey),super::TextureKey>,
    front: HashMap<u64, Vec<super::TextureKey>>,
}
impl Hints {
    fn add(&mut self, text: &str) {
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            let (Some(key), Some(hex), None) = (parts.next(), parts.next(), parts.next()) else { continue };
            let Ok(hash) = u64::from_str_radix(hex, 16) else { continue };
            let Some((room, _)) = key.rsplit_once('/') else { continue };
            let list = self.files.entry(key.to_owned()).or_default();
            if !list.contains(&hash) && list.len() < 4 {
                list.push(hash);
            }
            if room.contains('/') {
                let views = self.rooms.entry(room.to_owned()).or_default();
                if !views.contains(&hash) {
                    views.push(hash);
                }
            }
        }
    }
}
pub(super) fn prefetch() -> &'static Hints {
    static MAP: OnceLock<Hints> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut hints = Hints::default();
        if enabled() {
            for m in installed().into_iter().filter(|m| m.enabled) {
                if let Ok(text) = crate::pack_store::text(m.dir.join("prefetch.tsv")) {
                    hints.add(&text);
                }
                if let Ok(text)=crate::pack_store::text(m.dir.join("views.tsv")){
                    let key=|s:&str|->Option<super::TextureKey>{
                        let (a,b)=s.split_once('-')?;
                        Some((u64::from_str_radix(a,16).ok()?,u64::from_str_radix(b,16).ok()?))
                    };
                    for line in text.lines(){
                        let cols:Vec<_>=line.split_whitespace().collect();
                        if let [h,k,v]=cols.as_slice() && let (Ok(hash),Some(original),Some(variant))=(u64::from_str_radix(h,16),key(k),key(v)){
                            hints.variants.insert((hash,original),variant);
                        }
                    }
                }
                if let Ok(text) = crate::pack_store::text(m.dir.join("visible.tsv")) {
                    for line in text.lines() {
                        let Some((bg, tex)) = line.split_once(' ') else { continue };
                        let Some((sheet, pal)) = tex.split_once('-') else { continue };
                        let hex = |s| u64::from_str_radix(s, 16);
                        if let (Ok(h), Ok(a), Ok(b)) = (hex(bg), hex(sheet), hex(pal)) {
                            let list = hints.front.entry(h).or_default();
                            if list.len() < 16 && !list.contains(&(a, b)) {
                                list.push((a, b));
                            }
                        }
                    }
                }
            }
        }
        eprintln!("pe2: cache: {} file hints, {} rooms", hints.files.len(), hints.rooms.len());
        hints
    })
}
fn start_front(hash: u64) -> &'static [super::TextureKey] {
    let layers = prefetch().front.get(&hash).map_or(&[][..], Vec::as_slice);
    for &key in layers {
        super::texture(key);
    }
    layers
}
static LAST: std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
pub fn variant(key:super::TextureKey)->super::TextureKey{
    let view=LAST.load(std::sync::atomic::Ordering::Relaxed);
    prefetch().variants.get(&(view,key)).copied().unwrap_or(key)
}
pub fn prepare_view(hash: u64, source: &str) {
    use std::sync::atomic::Ordering::Relaxed;

    if LAST.swap(hash, Relaxed) == hash {
        return;
    }
    let now = std::time::Instant::now();
    let layers = start_front(hash);
    let limit = std::time::Duration::from_millis(45);
    let ready = layers
        .iter()
        .filter(|&&key| super::textures().wait(key, limit.saturating_sub(now.elapsed())).is_some())
        .count();
    eprintln!(
        "pe2: transition: {hash:016x} via {source} HD foregrounds {ready}/{} in {} ms",
        layers.len(),
        now.elapsed().as_millis()
    );
}
fn warm_room(room: &str, views: &'static [u64], first: u64) {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    static GEN: AtomicUsize = AtomicUsize::new(0);
    let mut last = LAST.lock().unwrap();
    if *last == room {
        return;
    }
    *last = room.into();
    let generation = GEN.fetch_add(1, Relaxed) + 1;
    let at = views.iter().position(|&v| v == first).unwrap_or(0);
    // One speculative decode at a time. Give actual disc requests priority.
    std::thread::spawn(move || {
        for i in 1..views.len().min(10) {
            if GEN.load(Relaxed) != generation {
                break;
            }
            let h = views[(at + i) % views.len()];
            backgrounds().wait(h, std::time::Duration::from_millis(700));
            if GEN.load(Relaxed) == generation {
                start_front(h);
            }
        }
    });
}

/// The drive starts reading the disc file `key`: the mods' backgrounds of
/// its pictures start loading, to be ready when the game shows them.
pub fn file_read(key: &str) {
    let hints = prefetch();
    if let Some(ids) = hints.files.get(key) {
        for &hash in ids {
            backgrounds().get(hash);
            start_front(hash);
        }
        if let Some((room, _)) = key.rsplit_once('/')
            && let Some(views) = hints.rooms.get(room)
            && let Some(&first) = ids.first()
        {
            warm_room(room, views, first);
        }
    }
    let Some(hashes) = BACKGROUNDS_BY_FILE.get().and_then(|m| m.get(key)) else { return };
    for &hash in hashes {
        backgrounds().get(hash);
    }
}

/// Whether a mod has a background for the screen image `hash` (loaded or
/// not).
pub fn has_background(hash: u64) -> bool {
    let library = backgrounds();
    library.resolved.get().unwrap_or(&library.files).contains_key(&hash)
}

/// The background a mod supplies for the screen image `hash`, once loaded
/// (see Library::get).
pub fn background(hash: u64) -> Option<Arc<Picture>> {
    backgrounds().get(hash)
}

/// The same, waiting up to `limit` for it to load.
pub fn background_wait(hash: u64, limit: std::time::Duration) -> Option<Arc<Picture>> {
    if let Some(pic) = backgrounds().get(hash) {
        static HITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let hits = HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if hits <= 6 || hits % 50 == 0 {
            eprintln!("pe2: cache: ready #{hits} {hash:016x}");
        }
        return Some(pic);
    }
    let now = std::time::Instant::now();
    let result = backgrounds().wait(hash, limit);
    eprintln!("pe2: cache: {hash:016x} waited {} ms ready={}", now.elapsed().as_millis(), result.is_some());
    result
}

/// Whether anything here wants screen images: mods with backgrounds (named
/// by hash or by place).
pub fn wants_screens() -> bool {
    !backgrounds().files.is_empty() || !background_places().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Backgrounds are named by hash or by place.
    #[test]
    fn prefetch_groups_and_deduplicates() {
        let mut hints = Hints::default();
        hints.add("stage3/1501/file2 ab\nstage3/1501/file2 ab\nstage3/1501/file3 cd\nstage0/file4 ef\ninvalid");
        assert_eq!(hints.files.len(), 3);
        assert_eq!(hints.rooms["stage3/1501"], [0xab, 0xcd]);
        assert_eq!(hints.files["stage3/1501/file2"], [0xab]);
    }

    #[test]
    fn other_title_art_is_preserved() {
        let path = Path::new("mods/reforged-backgrounds/backgrounds/ad23c2f4f81a0da4.png");
        assert!(menu_override(path, b"custom artwork").is_none());
        assert!(menu_override(Path::new("other.png"), b"").is_none());
    }

    #[test]
    fn title_leaves_room_for_menu_when_present() {
        if MENU_PLATE.is_empty() {
            return;
        }
        let pic = super::super::decode_png(MENU_PLATE, true).unwrap();
        assert_eq!(pic.width * 3, pic.height * 4);
        let split = (pic.width * (pic.height * 2 / 3) * 4) as usize;
        assert!(pic.rgba[..split].chunks_exact(4).any(|p| p[1] > 100));
        assert!(pic.rgba[split..].chunks_exact(4).all(|p| p == [0, 0, 0, 255]));
    }

    #[test]
    fn background_names() {
        assert_eq!(place_name("stage1/1001/file2", 3), "stage1_1001_file2_3");
        assert_eq!(background_name("stage1_1001_file2_3"), Some(BackgroundName::Place("stage1/1001/file2".into(), 3)));
        assert_eq!(background_name("stage0_file120_0"), Some(BackgroundName::Place("stage0/file120".into(), 0)));
        assert_eq!(background_name("00000000deadbeef"), Some(BackgroundName::Hash(0xDEAD_BEEF)));
        assert_eq!(background_name("my_picture_1"), None);
        assert_eq!(background_name("stage1_1001_file2"), None);
    }
}

#[test]
#[ignore = "portable balcony correction pack"]
fn balcony_plates() {
    for (slot, hash) in [(4,0xe23a9e76a254a06c), (5,0x18851b6384d04a25)] {
        let key = format!("stage3/2901/file{slot}");
        let name = format!("{hash:016x}.png");
        let root = crate::paths::user_dir().join("mods");
        assert!(prefetch().files[&key].contains(&hash));
        assert_eq!(backgrounds().files[&hash], root.join("definitive-balcony/backgrounds").join(&name));
        file_read(&key);
        let pic = background_wait(hash,std::time::Duration::from_secs(3)).unwrap();
        assert_eq!((pic.width,pic.height), (1448,1086));
        let original = read_png(&root.join("reforged-backgrounds/backgrounds").join(name),false).unwrap();
        let changed = pic.rgba.chunks_exact(4).zip(original.rgba.chunks_exact(4)).filter(|(a,b)| a!=b).count();
        assert_eq!(changed, if slot==4 {26396} else {28466});
        prepare_view(hash,"balcony");
        assert_eq!(prefetch().front[&hash].len(),1);
        assert!(prefetch().front[&hash].iter().all(|&k| super::texture(k).is_some()));
        eprintln!("{key} loaded with matched foreground and {changed} fixed pixels");
    }
}

#[test]
#[ignore = "portable Dryfield continuity pack"]
fn dryfield_shutter_priority() {
    let root = crate::paths::user_dir().join("mods");
    for (slot, hash, owner) in [
        (3, 0x367b5ae2130e76ab, "definitive-loft"),
        (10, 0x27ebd099420d2a99, "definitive-loft"),
        (4, 0x0d8df7b2e05f9808, "reforged-backgrounds"),
    ] {
        let key = format!("stage3/3101/file{slot}");
        assert!(prefetch().files[&key].contains(&hash));
        let expected = root.join(owner).join("backgrounds").join(format!("{hash:016x}.png"));
        assert_eq!(backgrounds().files[&hash], expected);
        file_read(&key);
        let pic = background_wait(hash, std::time::Duration::from_secs(3)).unwrap();
        assert_eq!((pic.width, pic.height), (1448, 1086));
        assert_eq!(pic.rgba, read_png(&expected, false).unwrap().rgba);
        eprintln!("{key} selected {owner} {hash:016x}");
    }
}

#[test]
#[ignore]
fn dryfield_preload_from_disc() {
    use std::time::{Duration, Instant};
    let path = PathBuf::from(std::env::var_os("DISC_ROOT").unwrap()).join("Parasite Eve II (USA) (Disc 1).chd");
    let mut disc = crate::disc::open(&path).unwrap();
    let (_, starts) = files::overrides(disc.as_mut(), 0);
    let key = "stage3/1501/file2";
    assert!(starts.values().any(|x| x == key));
    let ids = &prefetch().rooms["stage3/1501"];
    assert_eq!(ids.len(), 9);
    let _ = backgrounds();
    let start = Instant::now();
    file_read(key);
    let first = prefetch().files[key][0];
    let pic = background_wait(first, Duration::from_millis(800)).unwrap();
    prepare_view(first, "disc test");
    assert_eq!(prefetch().front[&first].len(), 2);
    assert!(prefetch().front[&first].iter().all(|&k| super::texture(k).is_some()));
    eprintln!("first {:?} {}x{}", start.elapsed(), pic.width, pic.height);
    while start.elapsed() < Duration::from_secs(5) {
        let count = {
            let loaded = backgrounds().loaded.lock().unwrap();
            ids.iter().filter(|id| matches!(loaded.get(id), Some(super::Slot::Ready(..)))).count()
        };
        if count == ids.len() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    eprintln!("room {:?}", start.elapsed());
    for &id in ids {
        assert!(background(id).is_some());
    }
}
 
#[test]
#[ignore]
fn asset4_layers() {
    let mut catalog=super::sheets::Catalog::default();
    for n in 1..=2 {
        let path=PathBuf::from(std::env::var_os("DISC_ROOT").unwrap()).join(format!("Parasite Eve II (USA) (Disc {n}).chd"));
        let src=files::dialogue_sources_of(&path,4).unwrap();
        catalog.extend(super::sheets::Catalog::new(&files::catalog_sources(&src)));
    }
    let hints=prefetch();
    let loft=0xe20d8cb1e52144ff;
    assert_eq!(hints.variants.len(),114);
    let _=backgrounds();
    file_read("stage3/3101/file11");
    background_wait(loft,std::time::Duration::from_millis(800)).unwrap();
    prepare_view(loft,"loft");
    let mut count=0;
    let mut matched=0;
    for (&(view,key),&new) in &hints.variants {
        if view==loft {assert_eq!(variant(key),new);count+=1;}
        if let Some(i)=catalog.find(key.0) {
            let s=&catalog.sheets[i as usize];
            matched+=1;
            if view==loft {eprintln!("loft {} {:?}",super::texture_name(key),s.rows.len());}
        }
        let pic=super::textures().wait(new,std::time::Duration::from_secs(3)).unwrap();
        assert!(pic.width>0 && pic.height>0);
    }
    eprintln!("layers {matched} of 114 found on disc");
    assert_eq!(count,6);
    for k in [(0x0044fab58cb6be7a,0x77f267123bb66c8a),(0x1d103d57376aa1e5,0x2c3446db55914a3d),(0xcf85140e81f0cecb,0x77f267123bb66c8a)] {
        let p=super::textures().wait(k,std::time::Duration::from_secs(3)).unwrap();
        eprintln!("puzzle {} {:?} {}x{}",super::texture_name(k),catalog.find(k.0).map(|i|catalog.sheets[i as usize].rows.len()),p.width,p.height);
    }
}

