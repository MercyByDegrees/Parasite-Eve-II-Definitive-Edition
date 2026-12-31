//! `import_language` on made-up dumps: nothing of the game is needed.

use std::path::{Path, PathBuf};

use pe2_lang_import::import_language;

/// A folder of the test's own, removed at its end.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!("pe2-lang-import-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder");
        Temp(dir)
    }

    /// The dumps `name`, with only the executable `exe`.
    fn dumps(&self, name: &str, exe: &str) -> PathBuf {
        let dumps = self.0.join(name);
        let mut data = b"PS-X EXE".to_vec();
        data.resize(0x1000, 0);
        write(&dumps.join("files").join(exe), &data);
        dumps
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, data: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
    std::fs::write(path, data).expect("a file");
}

/// A dialogue file as the extract writes it.
fn dialogue(dumps: &Path, file: &str, cap: &str, lines: &[(u32, &str)]) {
    let mut text = format!("cap = \"{cap}\"\n");
    for (record, original) in lines {
        text += &format!("\n[[line]]\nrecord = 0x{record:04X}\noriginal = '''\n{original}'''\ntext = ''\n");
    }
    write(&dumps.join("text").join(file), text.as_bytes());
}

fn read(path: &Path) -> toml::Table {
    std::fs::read_to_string(path).expect("a file").parse().expect("toml")
}

/// (record, text) of each line of a file made.
fn made(path: &Path) -> Vec<(i64, String)> {
    let table = read(path);
    let lines = table["line"].as_array().expect("lines");
    lines
        .iter()
        .map(|l| (l["record"].as_integer().expect("record"), l["text"].as_str().expect("text").to_string()))
        .collect()
}

const ROOM: &str = "stage1/101/file0/4-0.toml";

#[test]
fn english_pairs_by_file_and_record() {
    let temp = Temp::new("pairs");
    let (usa, pal) = (temp.dumps("usa", "SLUS_010.42"), temp.dumps("pal", "SLES_025.58"));
    dialogue(
        &usa,
        ROOM,
        "00000000000000aa",
        &[
            (0x10, "The color."),
            (0x1C, "{8100}Yes\n{8101}No"),
            (0x28, "Only here."),
            (0x34, "Choice{8100}"),
            (0x40, "Unread"),
            (0x4C, "Blank"),
            (0x58, "\"Same\"{_}{color 2}'line'"),
        ],
    );
    // another order, another hash, and a record the game has not
    dialogue(
        &pal,
        ROOM,
        "00000000000000bb",
        &[
            (0x58, "\"Same\"{_}{color 2}'line'"),
            (0x1C, "{8100}Aye\n{8101}No"),
            (0x10, "The colour."),
            (0x34, "Choice{8101}"),
            (0x40, "Unr{g12}ad"),
            (0x4C, ""),
            (0x64, "Only there."),
        ],
    );
    dialogue(&usa, "stage2/201/file0/6-0.toml", "00000000000000cc", &[(0x10, "No such file there.")]);
    write(&usa.join("text/speakers.toml"), b"# names\n");
    let out = temp.0.join("out");
    // what another release's import left
    write(&out.join("strings/old.toml"), b"");
    write(&out.join("captions.toml"), b"");

    assert_eq!(import_language(&usa, &pal, &out), Ok(3));
    assert_eq!(read(&out.join("text").join(ROOM))["cap"].as_str(), Some("00000000000000aa"));
    assert_eq!(
        made(&out.join("text").join(ROOM)),
        [
            (0x10, "The colour.".to_string()),
            (0x1C, "{8100}Aye\n{8101}No".to_string()),
            (0x58, "\"Same\"{_}{color 2}'line'".to_string()),
        ]
    );
    assert!(!out.join("text/stage2").exists() && !out.join("text/speakers.toml").exists());
    assert!(!out.join("strings").exists() && !out.join("captions.toml").exists());
    assert_eq!(read(&out.join("mod.toml"))["name"].as_str(), Some("English (PAL version)"));
    let report = std::fs::read_to_string(out.join("report.txt")).expect("report");
    for note in [
        "0x0028: no line there",
        "0x0034: controls differ",
        "0x0040: glyphs not read",
        "0x004C: no text there",
        "0x0064: a line only there",
        "stage2/201/file0/6-0.toml: not in the other release",
        "3 lines, 2 of them not as in the game",
    ] {
        assert!(report.contains(note), "{note}: {report}");
    }
}

#[test]
fn wrong_dumps_are_errors() {
    let temp = Temp::new("wrong");
    let (usa, pal) = (temp.dumps("usa", "SLUS_010.42"), temp.dumps("pal", "SLES_025.58"));
    let out = temp.0.join("out");
    let error = |game: &Path, other: &Path| import_language(game, other, &out).expect_err("an error");
    assert!(error(&pal, &usa).contains("not the USA game"));
    assert!(error(&usa, &usa).contains("not a release this knows"));
    assert!(error(&usa, &pal).contains("no dialogue extracted"));
    dialogue(&usa, ROOM, "00000000000000aa", &[(0x10, "Here.")]);
    dialogue(&pal, ROOM, "00000000000000bb", &[(0x1C, "Elsewhere.")]);
    assert!(error(&usa, &pal).contains("no line of dialogue"));
}

/// The output's folders are cleared: never the dumps'.
#[test]
fn output_is_apart_from_the_dumps() {
    let temp = Temp::new("apart");
    let (usa, pal) = (temp.dumps("usa", "SLUS_010.42"), temp.dumps("pal", "SLES_025.58"));
    dialogue(&usa, ROOM, "00000000000000aa", &[(0x10, "Here.")]);
    dialogue(&pal, ROOM, "00000000000000bb", &[(0x10, "There.")]);
    for out in [usa.clone(), pal.clone(), temp.0.clone(), pal.join("text"), usa.join("new/out")] {
        assert!(import_language(&usa, &pal, &out).expect_err("an error").contains("apart"), "{}", out.display());
    }
    assert!(usa.join("text").join(ROOM).is_file() && pal.join("text").join(ROOM).is_file());
    assert!(!usa.join("new").exists());
}
