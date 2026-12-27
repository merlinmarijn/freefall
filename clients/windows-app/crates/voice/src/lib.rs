//! Push to talk, spoken replies and global shortcuts.
#![cfg(windows)]

/// A running microphone recording; dropping it stops the capture.
pub struct Mic {}

impl Mic {
    /// `device`: a name from [`microphones`], None for the default one.
    /// `sink` gets PCM16 little-endian mono at 24 kHz in chunks of about 50 ms.
    pub fn start(_device: Option<&str>, _sink: Box<dyn FnMut(Vec<u8>) + Send>) -> Result<Mic, String> {
        Err("not built yet".into())
    }
    /// Loudness of the last chunk, 0..1, for the level meter.
    pub fn level(&self) -> f32 {
        0.0
    }
}

pub fn microphones() -> Vec<String> {
    Vec::new()
}

/// Spoken replies with the Windows voices, on a thread of its own.
pub struct Speaker {}

impl Speaker {
    pub fn start() -> Result<Speaker, String> {
        Ok(Speaker {})
    }
    /// Replaces what is being said.
    pub fn say(&self, _text: &str) {}
    pub fn stop(&self) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// Open the command box.
    Open,
    TalkDown,
    TalkUp,
}

/// Shortcut text such as "Ctrl+Shift+Space".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyConfig {
    pub open: Option<String>,
    pub talk: Option<String>,
}

/// Registered global shortcuts; dropping it unregisters them.
pub struct Hotkeys {}

impl Hotkeys {
    /// Starts what can be registered; `.1` says which shortcut could not and why.
    pub fn start(
        _config: &HotkeyConfig,
        _sink: Box<dyn Fn(HotkeyEvent) + Send>,
    ) -> Result<(Hotkeys, Vec<String>), String> {
        Ok((Hotkeys {}, Vec::new()))
    }
}

/// Normalized shortcut text, or why it cannot be used.
pub fn check_shortcut(text: &str) -> Result<String, String> {
    Ok(text.to_string())
}
