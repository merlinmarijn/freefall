//! API keys in Windows Credential Manager (`Freefall/OPENAI_API_KEY`), never in
//! files, logs or arguments. `account` is the environment variable name.
//!
//! No error here ever holds a key. Errors about a key say only what is wrong
//! with it.

use std::sync::atomic::{Ordering, compiler_fence};

use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CRED_FLAGS, CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW,
    CredFree, CredReadW, CredWriteW,
};
use windows::core::{HRESULT, HSTRING, PWSTR};

/// The saved key; None when there is none. Keep the returned text out of logs.
pub fn get(account: &str) -> Result<Option<String>, String> {
    let target = target(account)?;
    let mut found: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `target` outlives the call and `found` is a valid out pointer.
    match unsafe { CredReadW(&target, CRED_TYPE_GENERIC, None, &mut found) } {
        Err(e) if e.code() == HRESULT::from(ERROR_NOT_FOUND) => return Ok(None),
        Err(e) => return Err(format!("Windows Credential Manager could not read {account}: {e}")),
        Ok(()) => {}
    }
    // SAFETY: on success `found` points at one credential, ours until CredFree.
    // Its blob holds CredentialBlobSize bytes (possibly none, with a null
    // pointer) and is copied and cleared before it is freed.
    let mut blob = unsafe {
        let c = &*found;
        let mut copy = Vec::new();
        if !c.CredentialBlob.is_null() {
            let bytes = std::slice::from_raw_parts_mut(c.CredentialBlob, c.CredentialBlobSize as usize);
            copy.extend_from_slice(bytes);
            wipe(bytes);
        }
        CredFree(found.cast());
        copy
    };
    let key = decode(&blob);
    wipe(&mut blob);
    match key.as_deref().map(check) {
        // Emptied by hand in Credential Manager: the same as no key.
        Some(Err(Bad::Empty)) => Ok(None),
        Some(Ok(k)) => Ok(Some(k.to_string())),
        _ => Err(format!("the key saved as {account} is damaged: enter it again")),
    }
}

/// Save `key`, replacing an earlier one. Spaces and line ends around it are dropped.
pub fn set(account: &str, key: &str) -> Result<(), String> {
    let mut target = wide(&target(account)?.to_string_lossy());
    let key = check(key).map_err(|bad| {
        match bad {
            Bad::Empty => "the key is empty",
            Bad::Control => "the key holds a line break or another control character: copy it again",
        }
        .to_string()
    })?;
    // UTF-16, as Credential Manager's own window writes and shows passwords.
    // Sized up front, so no half of the key stays behind in a grown buffer.
    let mut blob = Vec::with_capacity(key.len() * 2);
    blob.extend(key.encode_utf16().flat_map(u16::to_le_bytes));
    if blob.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
        wipe(&mut blob);
        return Err("the key is too long for Windows Credential Manager".into());
    }
    let mut user = wide(account);
    let credential = CREDENTIALW {
        Flags: CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        // This user on this PC, and not copied to other PCs with a roaming profile.
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_mut_ptr()),
        ..Default::default()
    };
    // SAFETY: every pointer in `credential` is to a buffer that outlives the
    // call; the names are zero-terminated and the blob has the given size.
    let done = unsafe { CredWriteW(&credential, 0) };
    wipe(&mut blob);
    done.map_err(|e| format!("Windows Credential Manager could not save {account}: {e}"))
}

/// Forget the key. Fine when there is none.
pub fn delete(account: &str) -> Result<(), String> {
    let target = target(account)?;
    // SAFETY: `target` outlives the call.
    match unsafe { CredDeleteW(&target, CRED_TYPE_GENERIC, None) } {
        Err(e) if e.code() != HRESULT::from(ERROR_NOT_FOUND) => {
            Err(format!("Windows Credential Manager could not delete {account}: {e}"))
        }
        _ => Ok(()),
    }
}

/// `Freefall/<account>`, for `[A-Z0-9_]+_API_KEY` only: a caller's mistake can
/// never read or replace another program's credential. The name itself is left
/// out of the error, in case a key was passed in its place.
fn target(account: &str) -> Result<HSTRING, String> {
    let ok = account.strip_suffix("_API_KEY").is_some_and(|vendor| {
        !vendor.is_empty()
            && account.len() <= 100
            && vendor
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    });
    if ok {
        Ok(format!("Freefall/{account}").into())
    } else {
        Err("not the name of an API key setting".into())
    }
}

#[derive(Debug, PartialEq)]
enum Bad {
    Empty,
    Control,
}

fn check(key: &str) -> Result<&str, Bad> {
    let key = key.trim();
    if key.is_empty() {
        Err(Bad::Empty)
    } else if key.chars().any(char::is_control) {
        Err(Bad::Control)
    } else {
        Ok(key)
    }
}

fn decode(blob: &[u8]) -> Option<String> {
    if !blob.len().is_multiple_of(2) {
        return None;
    }
    let mut units: Vec<u16> = blob.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let key = String::from_utf16(&units).ok();
    wipe(&mut units);
    key
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Overwrite a buffer that held a key, so it does not stay in freed memory.
fn wipe<T: Copy + Default>(buf: &mut [T]) {
    for x in buf {
        // SAFETY: `x` is a valid, exclusive reference. Volatile, because the
        // compiler may drop a plain write to memory nobody reads again.
        unsafe { std::ptr::write_volatile(x, T::default()) };
    }
    compiler_fence(Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name no real provider has, deleted again even when the test fails.
    struct Throwaway(String);

    impl Throwaway {
        fn new() -> Self {
            Throwaway(format!("FREEFALL_TEST_{}_API_KEY", crate::test_util::unique()))
        }
    }

    impl Drop for Throwaway {
        fn drop(&mut self) {
            let _ = delete(&self.0);
        }
    }

    #[test]
    fn only_api_key_names_are_accounts() {
        for good in ["OPENAI_API_KEY", "A_API_KEY", "X9_Y_API_KEY"] {
            assert_eq!(target(good).unwrap().to_string_lossy(), format!("Freefall/{good}"));
        }
        let long = format!("{}_API_KEY", "A".repeat(200));
        for bad in [
            "",
            "_API_KEY",
            "API_KEY",
            "openai_API_KEY",
            "OPENAI_API_KEY ",
            "A/B_API_KEY",
            "É_API_KEY",
            "sk-1",
            &long,
        ] {
            for e in [
                target(bad).map(|_| ()).unwrap_err(),
                get(bad).unwrap_err(),
                set(bad, "k").unwrap_err(),
            ] {
                assert_eq!(e, "not the name of an API key setting");
            }
            assert!(delete(bad).is_err());
        }
    }

    #[test]
    fn keys_are_trimmed_and_checked_without_being_repeated() {
        assert_eq!(check(" \tsk-abc\r\n"), Ok("sk-abc"));
        assert_eq!(check(" \n"), Err(Bad::Empty));
        let mine = Throwaway::new();
        for bad in [
            "sk-secret\nsk-other",
            "sk-secret\0",
            "sk-secret\u{7f}x",
            &"sk-secret".repeat(200),
        ] {
            let e = set(&mine.0, bad).unwrap_err();
            assert!(!e.contains("sk-") && !e.contains("secret"), "{e}");
        }
        assert_eq!(get(&mine.0), Ok(None), "a refused key is not saved");
    }

    #[test]
    fn a_key_is_saved_replaced_and_deleted() {
        let mine = Throwaway::new();
        assert_eq!(get(&mine.0), Ok(None));
        delete(&mine.0).unwrap();
        set(&mine.0, " first-value ").unwrap();
        assert_eq!(get(&mine.0).unwrap().as_deref(), Some("first-value"));
        set(&mine.0, "zweiter-schlüssel").unwrap();
        assert_eq!(get(&mine.0).unwrap().as_deref(), Some("zweiter-schlüssel"));
        delete(&mine.0).unwrap();
        assert_eq!(get(&mine.0), Ok(None));
    }

    #[test]
    fn a_damaged_blob_is_not_a_key() {
        assert_eq!(decode(b"abc"), None);
        assert_eq!(decode(&[0x00, 0xd8]), None, "half a surrogate pair");
        assert_eq!(decode(b"a\0b\0").as_deref(), Some("ab"));
        let mut buf = [7u8; 9];
        wipe(&mut buf);
        assert_eq!(buf, [0; 9]);
    }
}
