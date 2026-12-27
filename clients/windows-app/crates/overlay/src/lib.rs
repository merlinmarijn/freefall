//! The companion and the model's drawings: one click-through, topmost layered
//! window per monitor on its own thread, left out of screen capture.
//! All coordinates are global physical pixels.
#![cfg(windows)]

use freefall_client_core::plan::Mapping;

/// What the companion shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuddyState {
    #[default]
    Idle,
    Listening,
    Thinking,
    Working,
    Waiting,
    Paused,
    Error,
    Done,
}

/// A cheap, cloneable handle; dropping the last one ends the thread.
#[derive(Clone)]
pub struct Overlay {}

impl Overlay {
    pub fn start() -> Result<Overlay, String> {
        Ok(Overlay {})
    }
    pub fn set_state(&self, _state: BuddyState) {}
    /// Show or hide the companion (Settings). Drawings are not affected.
    pub fn show_companion(&self, _on: bool) {}
    /// A speech bubble next to the companion; it fades by itself.
    pub fn say(&self, _text: &str) {}
    /// Fly the companion to a global point, with a label.
    pub fn fly_to(&self, _x: f64, _y: f64, _label: Option<&str>) {}
    /// Run one `point` or drawing line (protocol x-draw; `freefall_lines::draw`
    /// parses it). `element`: the frame-pixel rect of the line's `#N`.
    /// `secure`: frame-pixel rects of password fields, never drawn over.
    /// Err is the protocol's client error (`draw_limit`, `draw_secure_field`, ...).
    pub fn run_line(
        &self,
        _line: &str,
        _mapping: &Mapping,
        _element: Option<[f64; 4]>,
        _secure: &[[f64; 4]],
    ) -> Result<(), String> {
        Ok(())
    }
    /// Remove every drawing. True when there was something to remove.
    pub fn clear(&self) -> bool {
        false
    }
}
