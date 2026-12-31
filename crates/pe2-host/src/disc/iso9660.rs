//! Just enough ISO 9660 to find files on a PlayStation disc (mode 2 form 1
//! sectors, 2048 data bytes at offset 24).

use super::{Disc, DiscError, RawSector, Result};

const USER_DATA: std::ops::Range<usize> = 24..24 + 2048;
const PVD_LBA: u32 = 16;

/// A file's extent on disc.
#[derive(Debug, Clone, Copy)]
pub struct FileExtent {
    pub lba: u32,
    pub size: u32,
}

fn read_user_data(disc: &mut dyn Disc, lba: u32) -> Result<Vec<u8>> {
    let mut raw: RawSector = [0; 2352];
    disc.read_sector(lba, &mut raw)?;
    Ok(raw[USER_DATA].to_vec())
}

fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// Finds `path` ("SYSTEM.CNF", "DIR/FILE.EXT", case-insensitive, `;1`
/// version suffix optional).
pub fn find_file(disc: &mut dyn Disc, path: &str) -> Result<FileExtent> {
    let pvd = read_user_data(disc, PVD_LBA)?;
    if &pvd[1..6] != b"CD001" {
        return Err(DiscError::Format("not an ISO 9660 disc".into()));
    }
    let root = &pvd[156..156 + 34];
    let mut dir = FileExtent { lba: u32le(&root[2..]), size: u32le(&root[10..]) };

    let wanted: Vec<String> = path
        .trim_start_matches(['\\', '/'])
        .split(['\\', '/'])
        .map(|p| p.split(';').next().unwrap_or(p).to_ascii_uppercase())
        .collect();
    for (depth, name) in wanted.iter().enumerate() {
        let is_last = depth + 1 == wanted.len();
        let entry =
            find_in_dir(disc, dir, name)?.ok_or_else(|| DiscError::Format(format!("{path}: not found on disc")))?;
        if !is_last && !entry.1 {
            return Err(DiscError::Format(format!("{path}: {name} is not a directory")));
        }
        dir = entry.0;
    }
    Ok(dir)
}

/// Returns the entry named `name` in `dir` and whether it is a directory.
fn find_in_dir(disc: &mut dyn Disc, dir: FileExtent, name: &str) -> Result<Option<(FileExtent, bool)>> {
    let sectors = dir.size.div_ceil(2048);
    for i in 0..sectors {
        let data = read_user_data(disc, dir.lba + i)?;
        let mut off = 0;
        while off < data.len() {
            let len = data[off] as usize;
            if len == 0 {
                break; // records do not cross sectors
            }
            // A damaged or foreign image must not bring the launcher down.
            let bad = || DiscError::Format("damaged ISO 9660 directory".into());
            let rec = data.get(off..off + len).filter(|r| r.len() > 33).ok_or_else(bad)?;
            let name_len = rec[32] as usize;
            let rec_name = String::from_utf8_lossy(rec.get(33..33 + name_len).ok_or_else(bad)?);
            let rec_name = rec_name.split(';').next().unwrap_or_default();
            if rec_name.eq_ignore_ascii_case(name) {
                let extent = FileExtent { lba: u32le(&rec[2..]), size: u32le(&rec[10..]) };
                return Ok(Some((extent, rec[25] & 0x02 != 0)));
            }
            off += len;
        }
    }
    Ok(None)
}

/// Reads a whole file.
pub fn read_file(disc: &mut dyn Disc, extent: FileExtent) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(extent.size as usize);
    for i in 0..extent.size.div_ceil(2048) {
        out.extend_from_slice(&read_user_data(disc, extent.lba + i)?);
    }
    out.truncate(extent.size as usize);
    Ok(out)
}

/// The boot executables of Parasite Eve II (USA)'s two discs, which the
/// Brazilian Portuguese translation's discs keep.
pub const PE2_DISCS: [&str; 2] = ["SLUS_010.42", "SLUS_010.55"];

/// Which of Parasite Eve II (USA)'s discs boots `exe_name` (0: the first),
/// if one does.
pub fn pe2_disc(exe_name: &str) -> Option<usize> {
    let name = exe_name.to_ascii_uppercase();
    PE2_DISCS.iter().position(|s| name.starts_with(s))
}

/// A release of Parasite Eve II. Each PAL language is a release of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    Usa,
    PalEn,
    PalFr,
    PalDe,
    PalEs,
    PalIt,
    Japan,
}

impl Region {
    pub fn label(self) -> &'static str {
        match self {
            Region::Usa => "USA",
            Region::PalEn => "PAL English",
            Region::PalFr => "PAL French",
            Region::PalDe => "PAL German",
            Region::PalEs => "PAL Spanish",
            Region::PalIt => "PAL Italian",
            Region::Japan => "Japan",
        }
    }
}

/// The boot executables of each release's two discs.
const PE2_RELEASES: [(Region, [&str; 2]); 7] = [
    (Region::Usa, PE2_DISCS),
    (Region::PalEn, ["SLES_025.58", "SLES_125.58"]),
    (Region::PalFr, ["SLES_025.59", "SLES_125.59"]),
    (Region::PalDe, ["SLES_025.60", "SLES_125.60"]),
    (Region::PalEs, ["SLES_025.61", "SLES_125.61"]),
    (Region::PalIt, ["SLES_025.62", "SLES_125.62"]),
    (Region::Japan, ["SLPS_024.80", "SLPS_024.81"]),
];

/// Which release and disc (0: the first) of Parasite Eve II boots `name`.
/// Recognizing one does not mean it can be played: see `pe2_disc`.
pub fn identify_pe2(name: &str) -> Option<(Region, usize)> {
    let name = name.to_ascii_uppercase();
    PE2_RELEASES.iter().find_map(|(region, discs)| discs.iter().position(|s| name.starts_with(s)).map(|n| (*region, n)))
}

/// Why two of the game's discs are not a pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairProblem {
    Mixed(Region, Region),
    Reversed,
    /// Both are this disc (0: the first).
    SameDisc(usize),
}

/// The release that discs identified as `one` and `two`, in that order, are
/// the pair of. The caller decides whether that release is supported.
pub fn check_pair(one: (Region, usize), two: (Region, usize)) -> std::result::Result<Region, PairProblem> {
    match (one.1, two.1) {
        _ if one.0 != two.0 => Err(PairProblem::Mixed(one.0, two.0)),
        (0, 1) => Ok(one.0),
        (1, 0) => Err(PairProblem::Reversed),
        (n, _) => Err(PairProblem::SameDisc(n)),
    }
}

/// The boot executable named by SYSTEM.CNF (`BOOT = cdrom:\SLUS_010.42;1`).
pub fn boot_executable(disc: &mut dyn Disc) -> Result<(String, Vec<u8>)> {
    let cnf_extent = find_file(disc, "SYSTEM.CNF")?;
    let cnf = read_file(disc, cnf_extent)?;
    let cnf = String::from_utf8_lossy(&cnf);
    let boot = cnf
        .lines()
        .find_map(|l| {
            let (key, value) = l.split_once('=')?;
            key.trim().eq_ignore_ascii_case("BOOT").then(|| value.trim().to_string())
        })
        .ok_or_else(|| DiscError::Format("SYSTEM.CNF has no BOOT line".into()))?;
    let path = boot.trim_start_matches("cdrom:").trim_start_matches(['\\', '/']);
    let exe_extent = find_file(disc, path)?;
    let exe = read_file(disc, exe_extent)?;
    Ok((path.split(';').next().unwrap_or(path).to_string(), exe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_every_release_and_disc() {
        let discs = [
            ("SLUS_010.42", Region::Usa, 0),
            ("SLUS_010.55", Region::Usa, 1),
            ("SLES_025.58", Region::PalEn, 0),
            ("SLES_125.58", Region::PalEn, 1),
            ("SLES_025.59", Region::PalFr, 0),
            ("SLES_125.59", Region::PalFr, 1),
            ("SLES_025.60", Region::PalDe, 0),
            ("SLES_125.60", Region::PalDe, 1),
            ("SLES_025.61", Region::PalEs, 0),
            ("SLES_125.61", Region::PalEs, 1),
            ("SLES_025.62", Region::PalIt, 0),
            ("SLES_125.62", Region::PalIt, 1),
            ("SLPS_024.80", Region::Japan, 0),
            ("SLPS_024.81", Region::Japan, 1),
        ];
        for (name, region, disc) in discs {
            assert_eq!(identify_pe2(name), Some((region, disc)), "{name}");
            assert_eq!(identify_pe2(&format!("{};1", name.to_lowercase())), Some((region, disc)), "{name}");
            // The runtime and the HD Pack's key still take the US discs only.
            assert_eq!(pe2_disc(name), (region == Region::Usa).then_some(disc), "{name}");
        }
        for name in ["", "SLUS_006.62", "SLES_025.63", "PSX.EXE"] {
            assert_eq!(identify_pe2(name), None, "{name}");
        }
    }

    #[test]
    fn pairs_are_one_release_in_order() {
        for (region, _) in PE2_RELEASES {
            assert_eq!(check_pair((region, 0), (region, 1)), Ok(region));
            assert_eq!(check_pair((region, 1), (region, 0)), Err(PairProblem::Reversed));
            assert_eq!(check_pair((region, 0), (region, 0)), Err(PairProblem::SameDisc(0)));
            assert_eq!(check_pair((region, 1), (region, 1)), Err(PairProblem::SameDisc(1)));
        }
        let (us, pal, fr) = (Region::Usa, Region::PalEn, Region::PalFr);
        assert_eq!(check_pair((us, 0), (pal, 1)), Err(PairProblem::Mixed(us, pal)));
        assert_eq!(check_pair((pal, 0), (fr, 1)), Err(PairProblem::Mixed(pal, fr)));
    }

    /// Sectors from LBA 16, each its 2048 data bytes.
    struct Image(Vec<Vec<u8>>);

    impl Disc for Image {
        fn tracks(&self) -> &[crate::disc::Track] {
            &[]
        }

        fn read_sector(&mut self, lba: u32, out: &mut RawSector) -> Result<()> {
            out.fill(0);
            if let Some(data) = lba.checked_sub(PVD_LBA).and_then(|n| self.0.get(n as usize)) {
                out[USER_DATA][..data.len()].copy_from_slice(data);
            }
            Ok(())
        }
    }

    fn record(name: &str, lba: u32, size: usize) -> Vec<u8> {
        let mut rec = vec![0; (33 + name.len()).next_multiple_of(2)];
        rec[0] = rec.len() as u8;
        rec[2..6].copy_from_slice(&lba.to_le_bytes());
        rec[10..14].copy_from_slice(&(size as u32).to_le_bytes());
        rec[32] = name.len() as u8;
        rec[33..33 + name.len()].copy_from_slice(name.as_bytes());
        rec
    }

    fn image(root: Vec<u8>, cnf: &str) -> Image {
        let mut pvd = vec![0; 2048];
        pvd[1..6].copy_from_slice(b"CD001");
        pvd[156..156 + 34].copy_from_slice(&record("\0", 17, 2048));
        Image(vec![pvd, root, cnf.as_bytes().to_vec(), b"PS-X EXE".to_vec()])
    }

    #[test]
    fn finds_a_regional_boot_executable() {
        let cnf = "BOOT = cdrom:\\SLES_125.58;1\r\nTCB = 4\r\n";
        let root = [record("SYSTEM.CNF;1", 18, cnf.len()), record("SLES_125.58;1", 19, 8)].concat();
        let (name, exe) = boot_executable(&mut image(root, cnf)).unwrap();
        assert_eq!(identify_pe2(&name), Some((Region::PalEn, 1)));
        assert_eq!(exe, b"PS-X EXE");
    }

    #[test]
    fn damaged_directories_are_errors() {
        let mut long_name = record("SYSTEM.CNF;1", 18, 0);
        long_name[32] = 200;
        let mut past_the_sector = vec![0; 2048];
        for off in (0..2000).step_by(40) {
            past_the_sector[off] = 40;
        }
        past_the_sector[2000] = 200;
        for root in [vec![5; 10], long_name, past_the_sector] {
            assert!(boot_executable(&mut image(root, "")).is_err());
        }
    }
}
