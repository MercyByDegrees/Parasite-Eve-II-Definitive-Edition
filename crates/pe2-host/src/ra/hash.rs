//! Identify the player's original disc through rcheevos' PlayStation hasher.

use crate::disc::{self, Disc, RAW_SECTOR_SIZE, SECTOR_SIZE, Track, TrackKind};
use std::ffi::{c_int, c_void};
use std::mem::MaybeUninit;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

type ReadSector = unsafe extern "C" fn(*mut c_void, u32, *mut c_void, usize) -> usize;

unsafe extern "C" {
    fn pe2_ra_hash_psx(disc: *mut c_void, read_sector: ReadSector, hash: *mut u8) -> c_int;
}

pub fn identify(path: &Path) -> Result<String, String> {
    let disc = disc::open(path).map_err(|e| format!("Could not open disc for identification: {e}"))?;
    let track = disc
        .tracks()
        .iter()
        .find(|t| t.number == 1 && t.kind == TrackKind::Data)
        .cloned()
        .ok_or("PlayStation disc requires a data track at track 1")?;
    let mut reader = Reader { disc, track, error: None };
    let mut hash = [0u8; 33];
    // SAFETY: the iterator borrows this reader synchronously, with one callback at a
    // time. Neither pointer is retained. rc_hash writes 32 hex digits and a NUL.
    let ok = unsafe { pe2_ra_hash_psx((&raw mut reader).cast(), read_sector, hash.as_mut_ptr()) };
    // rc_hash_cd_file can finish after a short read. Never submit a partial hash.
    if let Some(error) = reader.error {
        return Err(error);
    }
    if ok == 0 || hash[32] != 0 || !hash[..32].iter().all(u8::is_ascii_hexdigit) {
        return Err("rcheevos could not identify the PlayStation boot executable".into());
    }
    Ok(String::from_utf8_lossy(&hash[..32]).into_owned())
}

struct Reader {
    disc: Box<dyn Disc>,
    track: Track,
    error: Option<String>,
}

impl Reader {
    fn read(&mut self, sector: u32, out: &mut [MaybeUninit<u8>]) -> Result<(), String> {
        // Expose a single logical track. ISO extents, including the root directory,
        // are relative to INDEX 01. Disc handles BIN file offsets and CHD padding.
        let mut raw = [0; RAW_SECTOR_SIZE];
        for (i, block) in out.chunks_mut(SECTOR_SIZE).enumerate() {
            let lba = sector
                .checked_add(i as u32)
                .filter(|&s| s < self.track.sectors)
                .and_then(|s| self.track.start_lba.checked_add(s))
                .ok_or("PlayStation hash read past the end of track 1")?;
            self.disc.read_sector(lba, &mut raw).map_err(|e| format!("Reading sector {lba}: {e}"))?;
            let offset = match raw[15] {
                1 => 16,
                2 => 24, // skip the additional XA subheader
                mode => return Err(format!("Unsupported CD mode {mode} at sector {lba}")),
            };
            block.write_copy_of_slice(&raw[offset..offset + block.len()]);
        }
        Ok(())
    }
}

unsafe extern "C" fn read_sector(handle: *mut c_void, sector: u32, buffer: *mut c_void, bytes: usize) -> usize {
    // SAFETY: open_track returns the live, exclusive Reader pointer passed to
    // pe2_ra_hash_psx. The caller supplies writable, initially uninitialized bytes.
    let reader = unsafe { &mut *handle.cast::<Reader>() };
    if reader.error.is_some() || bytes == 0 {
        return 0;
    }
    let out = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<MaybeUninit<u8>>(), bytes) };
    reader.error = match catch_unwind(AssertUnwindSafe(|| reader.read(sector, out))) {
        Ok(Ok(())) => return bytes,
        Ok(Err(error)) => Some(error),
        Err(_) => Some("Disc reader panicked during PlayStation identification".into()),
    };
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    // A small synthetic ISO with a stored, two-sector pregap. The directory size
    // includes padding that the PS-X EXE header excludes from the hash.
    fn image(mode: u8) -> Vec<disc::RawSector> {
        let mut raw = vec![[0; RAW_SECTOR_SIZE]; 2 + 21];
        let offset = if mode == 1 { 16 } else { 24 };
        let mut sectors = raw[2..].iter_mut().map(|s| {
            s[15] = mode;
            &mut s[offset..offset + SECTOR_SIZE]
        });
        let pvd = sectors.nth(16).unwrap();
        pvd[1..6].copy_from_slice(b"CD001");
        pvd[128..130].copy_from_slice(&2048u16.to_le_bytes());
        pvd[158] = 17;
        pvd[166..170].copy_from_slice(&2048u32.to_le_bytes());

        let dir = sectors.next().unwrap();
        for (at, lba, name, size) in [(0, 18, b"SYSTEM.CNF;1".as_slice(), 32u32), (48, 19, b"TEST_000.01;1", 4096)] {
            let entry = &mut dir[at..at + 48];
            entry[0] = 48;
            entry[2] = lba;
            entry[10..14].copy_from_slice(&size.to_le_bytes());
            entry[32] = name.len() as u8;
            entry[33..33 + name.len()].copy_from_slice(name);
        }
        let boot = b"BOOT = cdrom:\\TEST_000.01;1\r\n";
        sectors.next().unwrap()[..boot.len()].copy_from_slice(boot);
        let exe = sectors.next().unwrap();
        exe[..8].copy_from_slice(b"PS-X EXE");
        exe[28] = 5;
        sectors.next().unwrap()[..5].copy_from_slice(b"abcde");
        raw
    }

    fn identify_cue(mode: &str, raw: &[disc::RawSector]) -> Result<String, String> {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("pe2-ra-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let cue = dir.join("test.cue");
        let sheet = format!("FILE \"test.bin\" BINARY\n TRACK 01 {mode}\n INDEX 00 00:00:00\n INDEX 01 00:00:02\n");
        fs::write(&cue, sheet).unwrap();
        fs::write(dir.join("test.bin"), raw.as_flattened()).unwrap();
        let result = identify(&cue);
        fs::remove_dir_all(dir).unwrap();
        result
    }

    #[test]
    fn hashes_boot_name_and_declared_executable_across_sector_formats() {
        // MD5 of TEST_000.01, the synthetic 2048-byte header, and "abcde".
        for mode in [1, 2] {
            let hash = identify_cue(&format!("MODE{mode}/2352"), &image(mode)).unwrap();
            assert_eq!(hash, "4e33c53a815e9a30fe8cb5201a213383");
        }
    }

    #[test]
    fn rejects_truncated_executable_and_audio_track() {
        let mut raw = image(2);
        raw.pop();
        assert!(identify_cue("MODE2/2352", &raw).unwrap_err().contains("end of track"));
        assert!(identify_cue("AUDIO", &raw).unwrap_err().contains("data track"));
    }
}
