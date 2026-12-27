//! `%APPDATA%\Freefall\settings.json`. Unknown or bad fields fall back to
//! their defaults one by one; a write replaces the file atomically.
//!
//! API keys never go here: they live in Windows Credential Manager
//! (`secrets.rs`), and this struct has no field for one.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MODES: [&str; 4] = ["dry-run", "background", "drive", "guide"];
const VOICES: [&str; 3] = ["off", "parakeet:v3", "openai"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub onboarded: bool,
    /// A `vendor` of the brain, for example "openrouter".
    pub provider: String,
    /// Model per vendor; missing: that provider's default.
    pub models: std::collections::BTreeMap<String, String>,
    /// "dry-run", "background", "drive" or "guide".
    pub mode: String,
    /// The user accepted Drive (real mouse and keyboard) in Settings.
    pub drive_consent: bool,
    pub companion: bool,
    pub speak_replies: bool,
    /// What turns speech into text: "off", "parakeet:v3" (on this PC) or "openai".
    pub voice: String,
    pub microphone: Option<String>,
    /// The app a task is limited to; None: the whole screen.
    pub target_app: Option<String>,
    pub open_shortcut: Option<String>,
    pub talk_shortcut: Option<String>,
    pub theme: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            onboarded: false,
            provider: "fake".into(),
            models: Default::default(),
            mode: "dry-run".into(),
            drive_consent: false,
            companion: true,
            speak_replies: false,
            voice: "off".into(),
            microphone: None,
            target_app: None,
            open_shortcut: Some("Ctrl+Shift+Space".into()),
            talk_shortcut: Some("Ctrl+Alt+Space".into()),
            theme: "system".into(),
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        path().map(|p| Settings::load_from(&p)).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&path()?)
    }

    /// `load`, from another file. A file that is not settings at all is moved
    /// aside (`settings.json.bad`), so the user can still repair it.
    pub fn load_from(path: &Path) -> Settings {
        match read(path) {
            Ok(Some(text)) => parse(&text).unwrap_or_else(|| {
                // If this fails the file stays where it is, and `save` tries again.
                let _ = std::fs::rename(path, bad_name(path));
                Settings::default()
            }),
            _ => Settings::default(),
        }
    }

    /// `save`, to another file.
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let fail = |what: &str, e: std::io::Error| format!("cannot {what} {}: {e}", path.display());
        let dir = path.parent().ok_or("the settings file has no folder")?;
        std::fs::create_dir_all(dir).map_err(|e| fail("create the folder of", e))?;
        // Never write over a file this program could not read: it may hold
        // settings that a locked file or a typing slip hid from `load`.
        let old = read(path).map_err(|e| fail("read (so it was not replaced)", e))?;
        if old.is_some_and(|text| parse(&text).is_none()) {
            std::fs::rename(path, bad_name(path)).map_err(|e| fail("set aside the damaged", e))?;
        }
        let mut json = serde_json::to_vec_pretty(self).map_err(|e| format!("cannot write the settings: {e}"))?;
        json.push(b'\n');
        // A whole new file next to the old one, then one rename over it: a
        // crash or a full disk leaves the old settings, never half a file.
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let tmp = with_suffix(path, &format!(".{}-{n}.tmp", std::process::id()));
        let written = std::fs::File::create_new(&tmp)
            .and_then(|mut f| f.write_all(&json).and_then(|()| f.sync_all()))
            .and_then(|()| patiently(|| std::fs::rename(&tmp, path)));
        written.map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            fail("write", e)
        })
    }
}

/// Where the settings of this Windows user are.
pub fn path() -> Result<PathBuf, String> {
    let dir = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|d| d.is_absolute());
    Ok(dir
        .ok_or("APPDATA does not name a folder")?
        .join("Freefall")
        .join("settings.json"))
}

/// Virus scanners and backup tools hold a new file open for a moment: try a
/// few times before calling it a failure.
fn patiently<T>(mut f: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 0..5 {
        match f() {
            Err(e) if e.kind() != ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(20)),
            done => return done,
        }
    }
    f()
}

/// The bytes of the file; None when there is none.
fn read(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match patiently(|| std::fs::read(path)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// `settings.json.bad`, or `.bad2`, `.bad3`... when an earlier one is still there.
fn bad_name(path: &Path) -> PathBuf {
    let first = with_suffix(path, ".bad");
    if !first.exists() {
        return first;
    }
    (2u32..)
        .map(|n| with_suffix(path, &format!(".bad{n}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// The settings in `text`, each bad field at its default. None: not a JSON object.
fn parse(text: &[u8]) -> Option<Settings> {
    // Notepad and PowerShell may put a byte order mark in front.
    let text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(text);
    let Ok(Value::Object(mut found)) = serde_json::from_slice(text) else {
        return None;
    };
    // One model that is not text costs that model, not the whole list.
    if let Some(Value::Object(models)) = found.get_mut("models") {
        models.retain(|_, m| m.is_string());
    }
    let mut good = Settings::default();
    for (name, value) in found {
        let Ok(Value::Object(mut trial)) = serde_json::to_value(&good) else {
            continue;
        };
        if let Some(slot) = trial.get_mut(&name) {
            *slot = value;
            if let Ok(s) = serde_json::from_value(Value::Object(trial)) {
                good = s;
            }
        }
    }
    // An unknown mode must not reach the brain, and must never end up as one that acts.
    if !MODES.contains(&good.mode.as_str()) {
        good.mode = Settings::default().mode;
    }
    // Nor may an unknown voice end up as one that sends sound to a service.
    if !VOICES.contains(&good.voice.as_str()) {
        good.voice = Settings::default().voice;
    }
    Some(good)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    fn changed() -> Settings {
        Settings {
            onboarded: true,
            provider: "openrouter".into(),
            models: [("openrouter".to_string(), "some/model".to_string())].into(),
            mode: "background".into(),
            drive_consent: true,
            companion: false,
            speak_replies: true,
            voice: "parakeet:v3".into(),
            microphone: Some("Mikrofon (Ü)".into()),
            target_app: Some("notepad".into()),
            open_shortcut: None,
            talk_shortcut: Some("Ctrl+F9".into()),
            theme: "dark".into(),
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn what_is_saved_is_loaded_and_nothing_else_is_left() {
        let dir = TempDir::new();
        let file = dir.path().join("Freefall").join("settings.json");
        assert_eq!(Settings::load_from(&file), Settings::default(), "no file yet");
        Settings::default().save_to(&file).unwrap();
        changed().save_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file), changed());
        assert_eq!(names(file.parent().unwrap()), ["settings.json"]);
    }

    #[test]
    fn a_bad_field_costs_only_itself() {
        let s = parse(
            br#"{"provider": 7, "onboarded": true, "companion": "no", "models": {"a": "x", "b": 1},
                "mode": "warp", "open_shortcut": null, "microphone": [], "voice": "cloud", "target_app": 5, "theme": "dark", "from_the_future": {}}"#,
        )
        .unwrap();
        let want = Settings {
            onboarded: true,
            models: [("a".to_string(), "x".to_string())].into(),
            open_shortcut: None,
            theme: "dark".into(),
            ..Settings::default()
        };
        assert_eq!(s, want);
        assert_eq!(parse(br#"{"models": 3, "mode": "drive"}"#).unwrap().mode, "drive");
        assert_eq!(parse(br#"{"voice": "openai"}"#).unwrap().voice, "openai");
        // The field "voice" replaced; it must not switch a hosted service on.
        assert_eq!(parse(br#"{"hosted_voice": true}"#).unwrap().voice, "off");
        assert_eq!(parse(b"\xEF\xBB\xBF{}"), Some(Settings::default()));
        for bad in [&b""[..], b"[]", b"{\"onboarded\": true", b"\xff\xfe{\0}\0"] {
            assert_eq!(parse(bad), None);
        }
    }

    #[test]
    fn a_damaged_file_is_kept_aside() {
        let dir = TempDir::new();
        let file = dir.path().join("settings.json");
        std::fs::write(&file, "{ first").unwrap();
        assert_eq!(Settings::load_from(&file), Settings::default());
        assert_eq!(names(dir.path()), ["settings.json.bad"]);
        // Damaged again after `load`: `save` keeps that one too, under its own name.
        std::fs::write(&file, "second }").unwrap();
        changed().save_to(&file).unwrap();
        assert_eq!(
            names(dir.path()),
            ["settings.json", "settings.json.bad", "settings.json.bad2"]
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("settings.json.bad")).unwrap(),
            "{ first"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("settings.json.bad2")).unwrap(),
            "second }"
        );
        assert_eq!(Settings::load_from(&file), changed());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = TempDir::new();
        let file = dir.path().join("settings.json");
        changed().save_to(&file).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&file)
            .unwrap();
        assert_eq!(Settings::load_from(&file), Settings::default());
        assert!(Settings::default().save_to(&file).is_err());
        drop(lock);
        assert_eq!(Settings::load_from(&file), changed());
        assert_eq!(names(dir.path()), ["settings.json"]);
    }
}
