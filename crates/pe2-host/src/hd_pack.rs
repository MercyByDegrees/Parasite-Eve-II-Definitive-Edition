//! ZIP and pinned-manifest checks shared by the reader and installer tests.

use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    GetFileInformationByHandle,
};
use zip::{CompressionMethod, ZipArchive, read::ZipReadOptions};

const MANIFEST: &str = "PE2DE-HD.tsv";
const MAX_MANIFEST: u64 = 4 * 1024 * 1024;
pub(crate) type Archive = ZipArchive<BufReader<File>>;

pub(crate) fn invalid(error: impl std::fmt::Display) -> String {
    format!("Invalid HD pack: {error}")
}

fn at(path: &Path) -> impl FnOnce(io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

fn allowed(name: &str) -> bool {
    let Some((root, _)) = name.split_once('/') else {
        return matches!(name, "aya.png" | "aya-outfit.png" | "m4a1.png");
    };
    matches!(root, "mods" | "models" | "cast" | "launcher" | "maps" | "weapons" | "ui" | "effects")
        && matches!(name.rsplit_once('.'), Some((_, "png" | "webp" | "toml" | "mp4" | "txt" | "tsv" | "bin")))
        && name.split('/').all(|part| {
            if part.is_empty()
                || part.ends_with(['.', ' '])
                || !part.bytes().all(|c| c.is_ascii_alphanumeric() || b"._- ".contains(&c))
            {
                return false;
            }
            let stem = part.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
            !matches!(stem.as_str(), "" | "CON" | "PRN" | "AUX" | "NUL")
                && !matches!(stem.as_bytes(), [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9'])
        })
}

#[derive(Clone)]
pub(crate) struct Asset<'a> {
    pub(crate) index: usize,
    pub(crate) path: PathBuf,
    pub(crate) size: u64,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) hash: &'a str,
}

pub(crate) fn read_manifest(zip: &mut Archive, pin: &str) -> Result<String, String> {
    if zip.has_duplicate_names() || zip.len() < 2 {
        return Err(invalid("empty pack or duplicate entries"));
    }
    for i in 0..zip.len() {
        let entry = zip.by_index_data(i).map_err(invalid)?;
        if !entry.is_file()
            || entry.encrypted()
            || !matches!(entry.compression(), CompressionMethod::Stored | CompressionMethod::Deflated)
            || (entry.compression() == CompressionMethod::Stored && entry.size() != entry.compressed_size())
            || entry.external_attributes() & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || !matches!(entry.external_attributes() >> 16 & 0o170000, 0 | 0o100000)
        {
            return Err(invalid("expected regular files using ZIP Store or Deflate"));
        }
    }
    let entry =
        zip.by_index_with_options(0, ZipReadOptions::new().enforce_header_consistency(true)).map_err(invalid)?;
    if entry.name_raw() != MANIFEST.as_bytes() || entry.size() > MAX_MANIFEST {
        return Err(invalid("missing or oversized manifest"));
    }
    let mut text = String::new();
    let size = entry.size();
    entry.take(size + 1).read_to_string(&mut text).map_err(invalid)?;
    if text.len() as u64 != size {
        return Err(invalid("incorrect manifest length"));
    }
    if !format!("{:x}", Sha256::digest(text.as_bytes())).eq_ignore_ascii_case(pin) {
        return Err(invalid("the manifest does not match this release"));
    }
    Ok(text)
}

pub(crate) fn assets<'a>(
    zip: Option<&Archive>,
    manifest: &'a str,
    header: &str,
) -> Result<(Vec<Asset<'a>>, u64), String> {
    let rows = manifest.strip_prefix(header).ok_or_else(|| invalid("wrong version"))?;
    if !rows.ends_with('\n') || rows.contains('\r') {
        return Err(invalid("expected LF-terminated manifest rows"));
    }
    let mut names = HashSet::new();
    let mut files = Vec::new();
    let mut total = 0u64;
    for line in rows.lines() {
        let bad_row = || invalid("malformed manifest row");
        let (hash, rest) = line.split_once('\t').ok_or_else(bad_row)?;
        let (size, name) = rest.split_once('\t').ok_or_else(bad_row)?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) || !size.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(bad_row());
        }
        if !allowed(name) || !names.insert(name.to_ascii_lowercase()) {
            return Err(invalid(format!("unsafe or duplicate path {name}")));
        }
        let size = size.parse::<u64>().map_err(invalid)?;
        let index = if let Some(zip) = zip {
            let index = zip.index_for_name_raw(name.as_bytes()).ok_or_else(|| invalid(format!("missing {name}")))?;
            if zip.by_index_data(index).map_err(invalid)?.size() != size {
                return Err(invalid(format!("wrong size for {name}")));
            }
            index
        } else {
            files.len()
        };
        total = total.checked_add(size).ok_or_else(bad_row)?;
        files.push(Asset { index, path: name.split('/').collect(), size, hash });
    }
    if zip.is_some_and(|zip| files.len() + 1 != zip.len()) {
        return Err(invalid("unlisted files"));
    }
    files.sort_unstable_by_key(|f| f.index);
    Ok((files, total))
}

// Compare the same file again at commit. Never truncate a live file, even if
// somebody linked it to a save, an unrelated mod or the settings file.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    id: (u32, u32, u32),
    written: (u32, u32),
    size: u64,
}

pub(crate) fn open_asset(path: &Path) -> Result<Option<(File, Stamp)>, String> {
    let file = match File::options().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(at(path)(e)),
    };
    let stamp = regular_handle(&file, path)?;
    Ok(Some((file, stamp)))
}

pub(crate) fn regular_handle(file: &File, path: &Path) -> Result<Stamp, String> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle belongs to the live File; info is a writable output.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(at(path)(io::Error::last_os_error()));
    }
    if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        || info.nNumberOfLinks != 1
    {
        return Err(format!("Expected a regular file without links: {}", path.display()));
    }
    let stamp = Stamp {
        id: (info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow),
        written: (info.ftLastWriteTime.dwHighDateTime, info.ftLastWriteTime.dwLowDateTime),
        size: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
    };
    Ok(stamp)
}

// The public launcher never extracts an archive.
#[cfg(test)]
mod legacy;
