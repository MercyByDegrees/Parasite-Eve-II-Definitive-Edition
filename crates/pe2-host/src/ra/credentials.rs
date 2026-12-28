//! One generic credential for PE2DE, scoped to the current Windows
//! user on this PC. The blob is the UTF-8 login token, never the password.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME, GetLastError};

const TARGET: *const u16 = windows_sys::w!("PE2DE/RetroAchievements");
const CRED_TYPE_GENERIC: u32 = 1;
const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;
const MAX_BLOB: usize = 2560;
const MAX_USERNAME: usize = 513;
const INVALID: &str = "Invalid saved RetroAchievements sign-in.";

// wincred.h (Win32_Security_Credentials is not enabled in this build).
#[repr(C)]
struct Credential {
    flags: u32,
    kind: u32,
    target: *const u16,
    comment: *const u16,
    last_written: FILETIME,
    blob_size: u32,
    blob: *mut u8,
    persist: u32,
    attribute_count: u32,
    attributes: *const c_void,
    target_alias: *const u16,
    username: *const u16,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn CredReadW(target: *const u16, kind: u32, flags: u32, out: *mut *mut Credential) -> i32;
    fn CredFree(buffer: *mut c_void);
    fn CredWriteW(credential: *const Credential, flags: u32) -> i32;
    fn CredDeleteW(target: *const u16, kind: u32, flags: u32) -> i32;
}

fn valid(user: &str, token: &str) -> bool {
    !user.trim().is_empty()
        && !user.chars().any(char::is_control)
        && !token.is_empty()
        && token.len() <= MAX_BLOB
        && token.bytes().all(|b| b.is_ascii_graphic())
}

// SAFETY: called only on a live CredReadW result. The username (when
// present) is NUL-terminated and the blob is counted in bytes.
unsafe fn decode(cred: &Credential) -> Option<(String, String)> {
    let size = cred.blob_size as usize;
    if cred.username.is_null() || cred.blob.is_null() || !(1..=MAX_BLOB).contains(&size) {
        return None;
    }
    let n = (0..=MAX_USERNAME).find(|&i| unsafe { *cred.username.add(i) == 0 })?;
    let user = String::from_utf16(unsafe { std::slice::from_raw_parts(cred.username, n) }).ok()?;
    let token = std::str::from_utf8(unsafe { std::slice::from_raw_parts(cred.blob, size) }).ok()?;
    valid(&user, token).then(|| (user, token.to_owned()))
}

pub fn read() -> Result<Option<(String, String)>, String> {
    let mut raw = null_mut();
    // SAFETY: TARGET is static and terminated. Windows owns the returned
    // allocation until CredFree, including both strings and the blob.
    unsafe {
        if CredReadW(TARGET, CRED_TYPE_GENERIC, 0, &mut raw) == 0 {
            return if GetLastError() == ERROR_NOT_FOUND {
                Ok(None)
            } else {
                Err("Could not read Windows Credential Manager.".into())
            };
        }
        let cred = raw.as_ref().ok_or(INVALID)?;
        let value = decode(cred);
        if !cred.blob.is_null() {
            for i in 0..cred.blob_size as usize {
                cred.blob.add(i).write_volatile(0);
            }
        }
        CredFree(raw.cast());
        value.map(Some).ok_or_else(|| INVALID.into())
    }
}

pub(crate) fn write(user: &str, token: &str) -> Result<(), String> {
    if !valid(user, token) || user.encode_utf16().count() > MAX_USERNAME {
        return Err(INVALID.into());
    }
    let username: Vec<u16> = user.encode_utf16().chain([0]).collect();
    let credential = Credential {
        flags: 0,
        kind: CRED_TYPE_GENERIC,
        target: TARGET,
        comment: null(),
        last_written: FILETIME::default(),
        blob_size: token.len() as u32,
        blob: token.as_ptr().cast_mut(),
        persist: CRED_PERSIST_LOCAL_MACHINE,
        attribute_count: 0,
        attributes: null(),
        target_alias: null(),
        username: username.as_ptr(),
    };
    // SAFETY: CredWriteW copies these input buffers during the call.
    if unsafe { CredWriteW(&credential, 0) } == 0 {
        return Err("Could not save the sign-in in Windows Credential Manager.".into());
    }
    Ok(())
}

pub(crate) fn delete() -> Result<(), String> {
    // SAFETY: only our fixed generic target is eligible for removal.
    if unsafe { CredDeleteW(TARGET, CRED_TYPE_GENERIC, 0) == 0 && GetLastError() != ERROR_NOT_FOUND } {
        return Err("Could not remove the sign-in from Windows Credential Manager.".into());
    }
    Ok(())
}
