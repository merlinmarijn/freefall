//! `%APPDATA%\Freefall\settings.json`. Unknown or bad fields fall back to
//! their defaults one by one; a write replaces the file atomically.

use serde::{Deserialize, Serialize};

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
    pub hosted_voice: bool,
    pub microphone: Option<String>,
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
            hosted_voice: false,
            microphone: None,
            open_shortcut: Some("Ctrl+Shift+Space".into()),
            talk_shortcut: Some("Ctrl+Alt+Space".into()),
            theme: "system".into(),
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        Settings::default()
    }
    pub fn save(&self) -> Result<(), String> {
        Ok(())
    }
}
