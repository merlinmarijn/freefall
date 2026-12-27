//! Push to talk, spoken replies and global shortcuts.
#![cfg(windows)]

mod audio;
mod hotkeys;
mod mic;
mod shortcut;
mod speaker;

pub use hotkeys::{HotkeyConfig, HotkeyEvent, Hotkeys};
pub use mic::{Mic, microphones};
pub use shortcut::check_shortcut;
pub use speaker::Speaker;
