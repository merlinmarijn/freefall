//! Start at sign-in: the HKCU Run entry of this user.

use std::path::Path;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::core::HSTRING;

const VALUE: &str = "Freefall";

/// The keys under HKCU this uses. Tests pass their own.
struct Keys {
    run: String,
    /// Where Task Manager and Settings note that the user switched an entry off.
    approved: String,
}

impl Keys {
    fn real() -> Self {
        let base = r"Software\Microsoft\Windows\CurrentVersion";
        Keys {
            run: format!(r"{base}\Run"),
            approved: format!(r"{base}\Explorer\StartupApproved\Run"),
        }
    }
}

/// Windows starts this very program at sign-in. False for an entry of another
/// copy of Freefall, and for one switched off in Task Manager.
pub fn enabled() -> bool {
    std::env::current_exe().is_ok_and(|exe| enabled_in(&Keys::real(), &exe))
}

/// Start this program at sign-in, in the background, or stop doing so.
pub fn set(on: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the path of this program: {e}"))?;
    set_in(&Keys::real(), on.then_some(exe.as_path()))
}

fn command(exe: &Path) -> Option<String> {
    // Quoted: without quotes Windows would try "C:\Program.exe" first.
    exe.to_str()
        .filter(|p| !p.contains('"'))
        .map(|p| format!("\"{p}\" --background"))
}

fn enabled_in(keys: &Keys, exe: &Path) -> bool {
    let (Some(want), Some(found)) = (command(exe), read_text(&keys.run)) else {
        return false;
    };
    // Windows paths do not differ by case.
    found.to_lowercase() == want.to_lowercase() && !switched_off(&keys.approved)
}

fn set_in(keys: &Keys, exe: Option<&Path>) -> Result<(), String> {
    let Some(exe) = exe else { return remove(&keys.run) };
    let command = command(exe).ok_or("the path of this program cannot be used for start at sign-in")?;
    let mut data: Vec<u16> = command.encode_utf16().chain([0]).collect();
    let (key, value) = (HSTRING::from(&keys.run), HSTRING::from(VALUE));
    let bytes = (data.len() * 2) as u32;
    // SAFETY: `data` is a zero-terminated string of `bytes` bytes that outlives
    // the call, as do both names.
    let code = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &key,
            &value,
            REG_SZ.0,
            Some(data.as_mut_ptr().cast_const().cast()),
            bytes,
        )
    };
    done(code, "save")?;
    // The user switches it on here, now: an older "off" in Task Manager would
    // silently win otherwise.
    remove(&keys.approved)
}

fn remove(key: &str) -> Result<(), String> {
    // SAFETY: both names outlive the call.
    let code = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(VALUE)) };
    if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
        Ok(())
    } else {
        done(code, "remove")
    }
}

fn done(code: WIN32_ERROR, what: &str) -> Result<(), String> {
    code.ok()
        .map_err(|e| format!("cannot {what} the start at sign-in entry: {e}"))
}

fn read_text(key: &str) -> Option<String> {
    // Longer than any path Windows runs from a Run entry (260 characters).
    let mut buf = [0u16; 2048];
    let mut size = size_of_val(&buf) as u32;
    let mut kind = REG_VALUE_TYPE(0);
    // SAFETY: `buf` holds `size` bytes and the out pointers are valid.
    // RegGetValueW zero-terminates the text within the buffer or fails.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(VALUE),
            RRF_RT_REG_SZ,
            Some(&mut kind),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    let text = buf.split(|c| *c == 0).next()?;
    if code == ERROR_SUCCESS {
        String::from_utf16(text).ok()
    } else {
        None
    }
}

fn switched_off(key: &str) -> bool {
    let mut buf = [0u8; 64];
    let mut size = size_of_val(&buf) as u32;
    // SAFETY: as in `read_text`, for bytes instead of text.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(VALUE),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    // Windows writes an even first byte for on (2, 6) and an odd one for off (3, 7).
    code == ERROR_SUCCESS && size > 0 && buf[0] & 1 == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{REG_BINARY, RegDeleteTreeW};

    /// A key of this test alone under HKCU\Software, removed afterwards.
    struct TestKeys(String, Keys);

    impl TestKeys {
        fn new() -> Self {
            let root = format!(r"Software\Freefall-test-{}", crate::test_util::unique());
            let keys = Keys {
                run: format!(r"{root}\Run"),
                approved: format!(r"{root}\Approved"),
            };
            TestKeys(root, keys)
        }
    }

    impl Drop for TestKeys {
        fn drop(&mut self) {
            // SAFETY: the name outlives the call and is never empty, so this
            // can only delete the test's own key.
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&self.0)) };
        }
    }

    fn approve(keys: &Keys, first: u8) {
        let data = [first, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        // SAFETY: `data` holds 12 bytes and outlives the call.
        let code = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(&keys.approved),
                &HSTRING::from(VALUE),
                REG_BINARY.0,
                Some(data.as_ptr().cast()),
                12,
            )
        };
        assert_eq!(code, ERROR_SUCCESS);
    }

    #[test]
    fn the_entry_is_quoted_and_starts_in_the_background() {
        let exe = Path::new(r"C:\Program Files\Freefall\app\Freefall.exe");
        assert_eq!(
            command(exe).unwrap(),
            r#""C:\Program Files\Freefall\app\Freefall.exe" --background"#
        );
        assert_eq!(command(Path::new("a\"b")), None);
    }

    #[test]
    fn on_and_off_for_this_program_only() {
        let test = TestKeys::new();
        let keys = &test.1;
        let exe = Path::new(r"C:\Program Files\Freefall\app\Freefall.exe");
        assert!(!enabled_in(keys, exe));
        set_in(keys, None).unwrap();
        set_in(keys, Some(exe)).unwrap();
        assert!(enabled_in(keys, exe));
        assert!(enabled_in(
            keys,
            Path::new(r"c:\program files\freefall\APP\freefall.exe")
        ));
        assert!(!enabled_in(
            keys,
            Path::new(r"C:\src\freefall\target\debug\Freefall.exe")
        ));
        set_in(keys, None).unwrap();
        assert!(!enabled_in(keys, exe));
    }

    #[test]
    fn switched_off_in_task_manager_is_off_until_switched_on_here() {
        let test = TestKeys::new();
        let keys = &test.1;
        let exe = Path::new(r"C:\Freefall.exe");
        set_in(keys, Some(exe)).unwrap();
        approve(keys, 3);
        assert!(!enabled_in(keys, exe));
        approve(keys, 2);
        assert!(enabled_in(keys, exe));
        approve(keys, 3);
        set_in(keys, Some(exe)).unwrap();
        assert!(enabled_in(keys, exe));
    }
}
