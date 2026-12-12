//! Secrets in Windows Credential Manager: the keys for /claude and /gpt, and the
//! streaming services' sign-ins. Each is a generic credential under a name of ours.
//! Stream keys and passphrases the user types (custom servers, external sources) are in
//! the settings database, sealed for this Windows user (`Settings::set_sealed`).
//!
//! An entry holds at most 2,560 bytes (Windows' limit), which is why a sign-in keeps
//! its refresh token here and not the access token with it.

use windows::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};
use windows::core::{PCWSTR, PWSTR};

/// Windows' limit on what one entry holds.
const MOST: usize = 2560;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The secret under `target`, if there is one and it is text.
pub fn read(target: &str) -> Option<String> {
    let target = wide(target);
    let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred).ok()?;
        let c = &*cred;
        // A credential saved by another program may hold nothing at all: then there is
        // no memory to read, and the secret counts as not set.
        let bytes = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
        };
        CredFree(cred as *const core::ffi::c_void);
        String::from_utf8(bytes).ok().filter(|k| !k.is_empty())
    }
}

/// Saves `value` under `target`.
pub fn write(target: &str, value: &str) -> Result<(), String> {
    if value.len() > MOST {
        return Err("That is too long for Windows to keep.".into());
    }
    let target = wide(target);
    let user = wide("Anchor Watch");
    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_ptr() as *mut u16),
        CredentialBlobSize: value.len() as u32,
        CredentialBlob: value.as_ptr() as *mut u8,
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_ptr() as *mut u16),
        ..Default::default()
    };
    unsafe { CredWriteW(&cred, 0).map_err(|e| format!("Windows could not save it: {e}")) }
}

/// Removes the secret under `target`; fine if there was none.
pub fn delete(target: &str) {
    let target = wide(target);
    unsafe {
        let _ = CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_kept_and_forgotten() {
        let target = format!("AnchorWatch/test/secrets-{}", std::process::id());
        assert_eq!(read(&target), None);
        write(&target, "one").unwrap();
        assert_eq!(read(&target).as_deref(), Some("one"));
        write(&target, "twö").unwrap();
        assert_eq!(read(&target).as_deref(), Some("twö"));
        assert!(write(&target, &"x".repeat(MOST + 1)).is_err());
        assert_eq!(read(&target).as_deref(), Some("twö"));
        delete(&target);
        assert_eq!(read(&target), None);
        delete(&target);
    }
}
