use super::*;
use std::fs;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("pe2de-language-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const TEXT: &str = "text/stage1/101/file0/2-0.toml";
const LINE: &str = "cap = '00000000000000ab'\n[[line]]\nrecord = 0x34\noriginal = 'Hi'\ntext = 'Salut'\n";

#[test]
fn settings_name_a_supported_language() {
    for english in [None, Some(""), Some("en"), Some(" EN ")] {
        assert_eq!(code(english), Ok(None));
    }
    assert_eq!(code(Some("en-gb")), Ok(Some("en-GB")));
    for c in CODES {
        assert_eq!(code(Some(c)), Ok(Some(c)));
    }
    for unknown in ["pt", "..", "fr/../de", "C:"] {
        assert!(code(Some(unknown)).is_err(), "{unknown}");
    }
}

#[test]
fn only_language_files_are_allowed() {
    for good in [
        TEXT,
        "text/speakers.toml",
        "strings/exe/release.toml",
        "strings/stage0/file20300/txt-0.toml",
        "captions.toml",
        "fonts/captions.toml",
        "fonts/captions.ttf",
        "fonts/captions.otf",
    ] {
        assert!(allowed(good), "{good}");
    }
    for bad in [
        "mod.toml",
        "patches.toml",
        "language.toml",
        "files/stage0/file10/0.pe2img",
        "textures/a.png",
        "movies/0d17397b6feab122.mp4",
        "fonts/other.ttf",
        "text",
        "text/a.exe",
        "text/a.toml.exe",
        "text/../strings/a.toml",
        "text//a.toml",
        "text/a:b.toml",
        "text\\a.toml",
        "/text/a.toml",
        "C:/text/a.toml",
        "text/a.b.toml",
    ] {
        assert!(!allowed(bad), "{bad}");
    }
}

#[test]
fn a_sealed_import_reads_back() {
    let f = Folder::new("seal");
    f.write(TEXT, LINE);
    f.write("text/speakers.toml", "AYA = 'AYA B.'\n");
    // The importer's other output, never read.
    for other in ["mod.toml", "report.txt", "files/stage0/file10/0.pe2img", "patches.toml", "text/labels.tsv"] {
        f.write(other, "not a language file");
    }
    assert!(verify(&f.0, "fr").is_err(), "not sealed");
    let made = seal(&f.0, "fr").unwrap();
    assert_eq!(made, Summary { lines: 1, speakers: 1, ..Default::default() });
    assert_eq!(verify(&f.0, "fr"), Ok(made));
    let pack = Pack::read(&f.0, "fr").unwrap();
    assert_eq!(pack.files.keys().collect::<Vec<_>>(), ["text/speakers.toml", TEXT]);
    assert_eq!(pack.texts("text").count(), 2);
    assert!(verify(&f.0, "de").is_err(), "another language's folder");
    assert!(seal(&f.0, "fr").is_err(), "sealed twice");
    assert!(verify(&f.0, "en").is_err());
}

#[test]
fn a_changed_or_missing_file_refuses_the_pack() {
    let f = Folder::new("changed");
    f.write(TEXT, LINE);
    seal(&f.0, "fr").unwrap();
    // A file added later is not in the manifest: not read.
    f.write("text/added.toml", "broken");
    verify(&f.0, "fr").unwrap();
    f.write(TEXT, LINE.replace("Salut", "Adieu"));
    assert!(verify(&f.0, "fr").unwrap_err().contains("does not match"));
    fs::remove_file(f.0.join(TEXT)).unwrap();
    assert!(verify(&f.0, "fr").unwrap_err().contains("missing"));
}

#[test]
fn a_manifest_cannot_name_other_files() {
    let f = Folder::new("manifest");
    f.write(TEXT, LINE);
    let manifest = |format: u32, name: &str| {
        format!("format = {format}\nlanguage = 'fr'\n[files]\n'{name}' = '{}'\n", sha(LINE.as_bytes()))
    };
    f.write(MANIFEST, manifest(FORMAT, TEXT));
    verify(&f.0, "fr").unwrap();
    f.write(MANIFEST, manifest(FORMAT + 1, TEXT));
    assert!(verify(&f.0, "fr").unwrap_err().contains("import it again"));
    for name in ["../outside.toml", "files/stage0/file10/0.pe2img", "patches.toml"] {
        f.write(MANIFEST, manifest(FORMAT, name));
        assert!(verify(&f.0, "fr").unwrap_err().contains("not a language file"), "{name}");
    }
}

#[test]
fn links_are_not_followed() {
    let (f, outside) = (Folder::new("links"), Folder::new("outside"));
    outside.write("a.toml", LINE);
    // A junction needs no privilege.
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([f.0.join("text"), outside.0.clone()])
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    assert!(seal(&f.0, "fr").is_err());
    f.write(MANIFEST, format!("format = 1\nlanguage = 'fr'\n[files]\n'text/a.toml' = '{}'\n", sha(LINE.as_bytes())));
    let read = verify(&f.0, "fr");
    fs::remove_dir(f.0.join("text")).unwrap();
    assert!(read.unwrap_err().contains("regular folder"));
}

#[test]
fn unusable_packs_are_refused() {
    let f = Folder::new("unusable");
    f.write("text/speakers.toml", "AYA = 'AYA B.'\n");
    assert!(seal(&f.0, "fr").unwrap_err().contains("no usable translations"));
    f.write(TEXT, LINE);
    assert!(seal(&f.0, "ja").unwrap_err().contains("fonts/captions"));
    f.write("fonts/captions.otf", "MZ not a font");
    assert!(seal(&f.0, "ja").is_err());
    f.write("fonts/captions.otf", crate::mods::capfont::BUILT_IN);
    f.write("fonts/captions.toml", "cap_height = 900.0");
    assert!(seal(&f.0, "ja").unwrap_err().contains("out of range"));
    assert!(!f.0.join(MANIFEST).exists(), "a refused import is never a pack");
    f.write("fonts/captions.toml", "cap_height = 9.0");
    seal(&f.0, "ja").unwrap();
    f.write("text/big.toml", vec![b'#'; MAX_TOML as usize + 1]);
    fs::remove_file(f.0.join(MANIFEST)).unwrap();
    assert!(seal(&f.0, "ja").unwrap_err().contains("larger"));
}

/// PE2_LANGUAGE_PACK=<code>=<folder>: a real import, checked as the game does.
#[test]
#[ignore = "requires PE2_LANGUAGE_PACK=<code>=<sealed folder>"]
fn check_import() {
    let given = std::env::var("PE2_LANGUAGE_PACK").unwrap();
    let (code, dir) = given.split_once('=').unwrap();
    println!("{:?}", verify(Path::new(dir), code).unwrap());
}

/// What each loader gives the game in a process of its own: the selection is
/// read once. Original presentation, no HD Pack.
#[test]
fn a_selected_language_needs_no_hd_pack() {
    use crate::mods::{capfont, files, labels, load_captions, strings, translate};
    const CASE: &str = "PE2_LANGUAGE_CASE";
    if let Ok(case) = std::env::var(CASE) {
        assert!(crate::config::get().original_presentation() && !super::super::artwork_active());
        let used = matches!(case.as_str(), "fr" | "ja");
        assert_eq!(active().map(|p| p.code), used.then_some(case.as_str()));
        assert_eq!(translate::wanted(), used);
        // ß and kana need a font at any scale. English at the console's does not.
        assert_eq!(capfont::active(), used);
        assert_eq!(strings::translated("Option"), if used { "Optionen" } else { "Option" });
        assert_eq!(files::replaced(), if used { vec!["stage0/file20300"] } else { vec![] });
        assert_eq!(load_captions::knows(&[1, 2]), used);
        let width = |name| labels::label(name, 10).unwrap().w;
        assert_eq!(width("AYA") > width("AYA B."), used, "speakers' names");
        return;
    }
    let cells = "00".repeat(70 * 4);
    for case in ["fr", "ja", "en", "missing", "damaged"] {
        let f = Folder::new(&format!("home-{case}"));
        let code = if matches!(case, "fr" | "ja") { case } else { "fr" };
        let selected = if case == "en" { "en" } else { code };
        f.write(
            "settings/pe2.toml",
            format!("[general]\ngame_language = '{selected}'\n[video]\noriginal_presentation = true\nscale = 1\n"),
        );
        let pack = Folder(dir(&f.0, code));
        if case != "missing" {
            pack.write(TEXT, LINE.replace("Salut", "Straße"));
            pack.write("text/speakers.toml", "AYA = 'AYA BREA THE THIRD'\n");
            let option = "[[string]]\noriginal = 'Option'\ntext = 'Optionen'\n";
            pack.write("strings/exe/release.toml", option);
            pack.write("strings/stage0/file20300/txt-0.toml", option);
            pack.write(
                "captions.toml",
                format!(
                    "cells = '{cells}'\n[[caption]]\noriginal = '0102'\ntext = '03'\nx = 0\ny = 0\n\
                     line_height = 15\nbox_width = 9\nbox_height = 9\n"
                ),
            );
            pack.write("fonts/captions.ttf", crate::mods::capfont::BUILT_IN);
            if case != "ja" {
                fs::remove_file(pack.0.join("fonts/captions.ttf")).unwrap();
            }
            seal(&pack.0, code).unwrap();
        }
        if case == "damaged" {
            pack.write(TEXT, LINE);
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["pack_store::language::tests::a_selected_language_needs_no_hd_pack", "--exact", "--nocapture"])
            .env("PE2_HOME", &f.0)
            .env(CASE, case)
            .env_remove("RECOMPLAUNCHER")
            .env_remove("RECOMPLAUNCHER_DATA")
            .output()
            .unwrap();
        assert!(child.status.success(), "{case}: {}", String::from_utf8_lossy(&child.stderr));
    }
}
