use super::*;

#[test]
fn presentation_migrates_only_the_old_whole_pack_switch() {
    let original = |text: &str| toml::from_str::<crate::config::Config>(text).unwrap().original_presentation();
    assert!(!original(""));
    assert!(!original("[video]\noriginal_maps=true"));
    assert!(original("[mods]\nenabled=false"));
    assert!(!original("[mods]\nenabled=false\n[video]\noriginal_presentation=false"));
    assert!(original("[video]\noriginal_maps=false\noriginal_presentation=true"));
}

#[test]
#[ignore = "requires isolated PE2_HOME with installed pack and video.original_presentation=true"]
fn original_keeps_the_installed_pack_offline() {
    assert!(installed());
    assert!(crate::config::get().original_presentation());
    assert!(!artwork_active());
    assert!(modules().is_empty());
    assert!(!crate::runtime::gpu::aya_enabled());
    let home = crate::paths::user_dir();
    for asset in ["models/aya.bin", "maps/icons.png", "aya.png", "cast/aya-jacket-0.png"] {
        assert!(!is_file(&home.join(asset)));
        assert_eq!(open(home.join(asset)).err().unwrap().kind(), io::ErrorKind::NotFound);
    }
    assert!(installed());
}

#[test]
fn bounded_seek_keeps_independent_cursors() {
    let file = Arc::new(Mutex::new(File::open(std::env::current_exe().unwrap()).unwrap()));
    let mut a = Reader { file: file.clone(), base: 0, len: 2, pos: 0 };
    let mut b = Reader { file, base: 1, len: 1, pos: 0 };
    let mut buf = [0u8; 8];
    assert_eq!(a.read(&mut buf).unwrap(), 2);
    assert_eq!(&buf[..2], b"MZ");
    assert_eq!(a.read(&mut buf).unwrap(), 0);
    assert_eq!(b.read(&mut buf).unwrap(), 1);
    assert_eq!(buf[0], b'Z');
    assert!(b.seek(SeekFrom::Current(-2)).is_err());
    assert_eq!(a.seek(SeekFrom::End(-1)).unwrap(), 1);
    assert_eq!(a.read(&mut buf).unwrap(), 1);
    assert_eq!(buf[0], b'Z');
}

#[test]
#[ignore = "requires an isolated PE2_HOME with the release ZIP and PE2_ORIGINAL_ZIP"]
fn compare_release() {
    use sha2::{Digest, Sha256};
    let home = crate::paths::user_dir();
    assert!(!home.join("mods").exists());
    println!("{}", verify(|_, _| {}).unwrap());
    let mut original =
        Archive::new(io::BufReader::new(File::open(std::env::var_os("PE2_ORIGINAL_ZIP").unwrap()).unwrap())).unwrap();
    let mut movies = 0;
    let mut compared = 0;
    let mut webp = 0;
    let modules = crate::mods::installed();
    assert_eq!(modules.len(), 29);
    assert!(modules.iter().all(|m| m.enabled));
    let mut archive = Archive::new(io::BufReader::new(File::open(archive_path()).unwrap())).unwrap();
    let manifest = read_manifest(&mut archive, &current().manifest).unwrap();
    let (items, _) = assets(Some(&archive), &manifest, &format!("PE2DE-HD\t{}\n", current().version())).unwrap();
    assert_eq!(items.len() + 1, original.len());
    let mut buf = vec![0; 256 * 1024];
    for mut item in items {
        let encoded = item.path.extension().unwrap() == "webp";
        if encoded {
            item.path.set_extension("png");
        }
        let path = home.join(&item.path);
        let mut stream = open(&path).unwrap();
        let mut hash = Sha256::new();
        loop {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        assert_eq!(format!("{:x}", hash.finalize()), item.hash, "{}", path.display());
        if encoded {
            let old = original.by_name(&item.path.to_str().unwrap().replace('\\', "/")).unwrap();
            let expected = crate::mods::decode_png(old, true).unwrap();
            let got = crate::mods::read_png(&path, true).unwrap();
            assert_eq!((expected.width, expected.height), (got.width, got.height));
            assert!(expected.rgba == got.rgba, "{}", path.display());
            webp += 1;
        }
        if path.extension().unwrap() == "mp4" {
            let len = stream.len();
            stream.rewind().unwrap();
            let track = mp4::Mp4Reader::read_header(io::BufReader::new(stream), len).unwrap();
            assert!(!track.tracks().is_empty());
            movies += 1;
        }
        compared += 1;
    }
    assert_eq!(movies, 25);
    assert!(webp > 0);
    println!("{compared} members verified, {webp} identical decoded backgrounds, {movies} movies");
    assert!(!home.join("mods").exists());
}

#[test]
#[ignore = "requires an empty isolated PE2_HOME and PE2_TEST_LOCAL_ZIP"]
fn local_install_round_trip() {
    use std::sync::atomic::AtomicBool;
    let home = crate::paths::user_dir();
    let source = PathBuf::from(std::env::var_os("PE2_TEST_LOCAL_ZIP").unwrap());
    let dst = archive_path();
    assert!(!dst.exists() && !home.join("mods").exists() && !home.join("PE2DE-HD.active").exists());
    assert_eq!(dst.parent().unwrap(), home.join(PACK_DIR));
    let stop = AtomicBool::new(false);
    let idle = |_, _| {};
    let result = import_zip(&source, None, &stop, idle, idle).unwrap();
    assert!(result.contains("1.1.1"));
    assert!(source.is_file() && installed());
    assert_eq!(archive_path(), dst);
    assert!(dst.is_file() && !home.join("PE2DE-HD.active").exists());
    assert_eq!(std::fs::read_dir(home.join(PACK_DIR)).unwrap().count(), 1);
    assert_eq!(mounted().unwrap().entries.len(), 7561);
    assert_eq!(crate::mods::installed().len(), 29);
    assert!(!home.join("mods").exists());
    println!("{result} Mounted 7561 entries, 29 modules, no loose mods.");
    import_zip(&dst, None, &stop, |_, _| panic!("copied over itself"), idle).unwrap();
    println!("In-place verification passed.");
}

#[test]
#[ignore = "requires a mounted release and PE2_PACK_CHANGES with source-relative PNG paths"]
fn compare_changed_images() {
    let home = crate::paths::user_dir();
    let originals = PathBuf::from(std::env::var_os("PE2_PACK_ORIGINALS").unwrap());
    let paths = std::fs::read_to_string(std::env::var_os("PE2_PACK_CHANGES").unwrap()).unwrap();
    let mut checked = 0;
    for name in paths.lines() {
        let path = home.join(name);
        assert!(open(&path).is_ok() && !path.exists(), "{name}");
        let old = File::open(originals.join(name)).unwrap();
        let expected = crate::mods::decode_png(io::BufReader::new(old), true).unwrap();
        let got = crate::mods::read_png(&path, true).unwrap();
        assert_eq!((got.width, got.height), (expected.width, expected.height), "{name}");
        assert!(got.rgba == expected.rgba, "{name}");
        checked += 1;
    }
    assert!(checked > 0);
    println!("{checked} changed images matched the original pixels through the mounted pack.");
}
