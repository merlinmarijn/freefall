//! The companion and the model's drawings: click-through, topmost layered
//! windows on their own thread, left out of screen capture.
//! All coordinates are global physical pixels.
//!
//! The companion, its label pill, its speech bubble and every drawing each
//! have a small window the size of what they show. A window is painted when
//! its content changes and otherwise left to the compositor, so nothing runs
//! while nothing moves: there is no timer, and a system event says when the
//! pointer moved.
//!
//! What to show is decided in pure modules (`buddy`, `draw`, `card`, `board`);
//! `render` paints it, `gdi` draws text and `win` owns the windows and thread.
//!
//! Not here, unlike on the Mac: drawings do not follow a window that moves,
//! and they are always click-through, so there is no click to dismiss one, no
//! context menu, and no scrolling in an answer (its card grows instead).
//! `icon=` names an SF Symbol, which Windows does not have; it is ignored.
#![cfg(windows)]

mod board;
mod buddy;
mod card;
mod draw;
mod flight;
mod gdi;
mod geometry;
mod render;
mod text;
mod theme;
mod win;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use freefall_client_core::plan::Mapping;

use board::Board;
use buddy::Buddy;
use draw::{Line, Place, Shape, Spec};
use geometry::{Pt, Rect, Screen, pt, screen_at};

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

/// Everything on screen. The handles change it and the thread shows it; the
/// lock is only held for that, never while anything is painted.
struct Stage {
    buddy: Buddy,
    board: Board,
    screens: Vec<Screen>,
    quit: bool,
}

struct Shared {
    stage: Mutex<Stage>,
    /// Wakes the thread.
    wake: win::Signal,
    epoch: Instant,
    keys: AtomicU64,
}

impl Shared {
    fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }
    fn stage(&self) -> MutexGuard<'_, Stage> {
        self.stage.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Change something and have it shown.
    fn change<T>(&self, f: impl FnOnce(&mut Stage, f64) -> T) -> T {
        let out = f(&mut self.stage(), self.now());
        self.wake.set();
        out
    }
}

/// Ends the thread when the last handle goes.
struct Owner(Arc<Shared>);

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.change(|s, _| s.quit = true);
    }
}

/// A cheap, cloneable handle; dropping the last one ends the thread.
#[derive(Clone)]
pub struct Overlay {
    owner: Arc<Owner>,
}

impl Overlay {
    pub fn start() -> Result<Overlay, String> {
        let screens = win::screens();
        let shared = Arc::new(Shared {
            stage: Mutex::new(Stage {
                buddy: Buddy::new(win::pointer().unwrap_or_default(), 0.0, win::animation_off()),
                board: Board::default(),
                screens,
                quit: false,
            }),
            wake: win::Signal::new()?,
            epoch: Instant::now(),
            keys: AtomicU64::new(1),
        });
        win::spawn(shared.clone())?;
        Ok(Overlay {
            owner: Arc::new(Owner(shared)),
        })
    }

    fn shared(&self) -> &Shared {
        &self.owner.0
    }

    pub fn set_state(&self, state: BuddyState) {
        self.shared().change(|s, now| s.buddy.set_state(state, now));
    }

    /// Show or hide the companion (Settings). Drawings are not affected.
    pub fn show_companion(&self, on: bool) {
        let pointer = win::pointer();
        self.shared().change(|s, now| {
            let pointer = pointer.unwrap_or(s.buddy.pose.tip);
            s.buddy.show(on, pointer, now);
        });
    }

    /// A speech bubble next to the companion; it fades by itself.
    pub fn say(&self, text: &str) {
        self.shared().change(|s, now| s.buddy.say(text, now));
    }

    /// Fly the companion to a global point, with a label.
    pub fn fly_to(&self, x: f64, y: f64, label: Option<&str>) {
        self.shared()
            .change(|s, now| s.buddy.fly_to(pt(x, y), label.unwrap_or_default(), &s.screens, now));
    }

    /// Run one `point` or drawing line (protocol x-draw; `freefall_lines::draw`
    /// parses it). `element`: the frame-pixel rect of the line's `#N`.
    /// `secure`: frame-pixel rects of password fields, never drawn over.
    /// Err is the protocol's client error (`draw_limit`, `draw_secure_field`, ...).
    ///
    /// Rects are `[x, y, width, height]`. A line with `#N` and no `element` is
    /// `stale_target`; one that does not parse is `bad_command: why`.
    pub fn run_line(
        &self,
        line: &str,
        mapping: &Mapping,
        element: Option<[f64; 4]>,
        secure: &[[f64; 4]],
    ) -> Result<(), String> {
        let shared = self.shared();
        let screens = shared.stage().screens.clone();
        let fields: Vec<Rect> = secure.iter().map(|r| draw::frame_rect(mapping, *r)).collect();
        match draw::read(line, mapping, element, &screens)? {
            Line::Clear => {
                self.clear();
                Ok(())
            }
            Line::EraseId(id) => {
                shared.change(|s, _| s.board.erase_id(&id));
                Ok(())
            }
            Line::EraseRect(r) => {
                shared.change(|s, _| s.board.erase(&r));
                Ok(())
            }
            Line::Point { at, label, element } => {
                self.point(at, &label, element, &fields, &screens);
                Ok(())
            }
            Line::Draw(spec) => self.draw(*spec, &fields, &screens),
        }
    }

    fn draw(&self, spec: Spec, fields: &[Rect], screens: &[Screen]) -> Result<(), String> {
        let shared = self.shared();
        let pointer = win::pointer().unwrap_or_default();
        let key = shared.keys.fetch_add(1, Ordering::Relaxed);
        // Laid out here and not under the lock: measuring text takes a moment.
        let mut item = draw::layout(spec, screens, pointer, &gdi::Text::new(), key);
        if item.covers_any(fields) {
            return Err("draw_secure_field: never drawn over a password field".into());
        }
        shared.change(|s, now| {
            s.board.expire(now);
            s.board.check(&item)?;
            item.start = now;
            if item.is_ink() && buddy::worth_tracing(item.ink_points()) {
                item.start += s.buddy.trace(item.ink_points(), item.draw_time, &s.screens, now);
            }
            s.board.add(item)
        })
    }

    /// Fly there and outline the element. The companion carries the label; a
    /// hidden one cannot, so then the label is drawn. Both are extras: over a
    /// limit or a password field they are left out and the point still counts.
    fn point(&self, at: Pt, label: &str, element: Option<Rect>, fields: &[Rect], screens: &[Screen]) {
        let hidden = self.shared().change(|s, now| {
            s.buddy.fly_to(at, label, &s.screens, now);
            !s.buddy.visible
        });
        let scale = screen_at(screens, at).scale;
        let extra = |shape, rect, anchor, text: &str| {
            let spec = Spec::plain(
                shape,
                Place {
                    rect,
                    points: vec![],
                    anchor,
                },
                text,
            );
            let _ = self.draw(spec, fields, screens);
        };
        let mut below = at.y + 8.0 * scale;
        if let Some(r) = element.filter(|r| r.w > 2.0 && r.h > 2.0) {
            extra(Shape::Box, r.grow(4.0 * scale, 4.0 * scale), r.center(), "");
            below = below.max(r.bottom() + 8.0 * scale);
        }
        if hidden && !label.is_empty() {
            extra(Shape::Label, Rect::around(at, 0.0), pt(at.x, below), label);
        }
    }

    /// Remove every drawing. True when there was something to remove.
    pub fn clear(&self) -> bool {
        self.shared().change(|s, now| {
            s.board.expire(now);
            s.buddy.let_go();
            s.board.clear()
        })
    }
}

#[cfg(test)]
mod tests;
