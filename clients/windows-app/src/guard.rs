//! Drive mode never acts on Freefall itself: a click or a key meant for
//! another app could land on this app's window, even on its Approve button.

use freefall_client_core::backend::Input;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId, WindowFromPoint,
};

pub struct OwnWindowGuard(pub Box<dyn Input>);

/// Whether `events` press or type into this app. `at(None)` is the window in
/// front, `at(Some(point))` the one under a point; `start` is the pointer now.
fn hits_own_window(
    events: &[PlannedEvent],
    start: (f64, f64),
    own_at: &dyn Fn((f64, f64)) -> bool,
    own_in_front: bool,
) -> bool {
    let mut at = start;
    events.iter().any(|e| match e {
        PlannedEvent::MouseMove { x, y } => {
            at = (*x, *y);
            false
        }
        PlannedEvent::MouseDown { .. } | PlannedEvent::Scroll { .. } => own_at(at),
        PlannedEvent::KeyDown { .. } | PlannedEvent::Unicode { .. } => own_in_front,
        PlannedEvent::MouseUp { .. } | PlannedEvent::KeyUp { .. } | PlannedEvent::Sleep { .. } => false,
    })
}

/// Whether one of this app's windows is in front.
pub fn in_front() -> bool {
    // SAFETY: a plain query.
    is_own(unsafe { GetForegroundWindow() })
}

fn is_own(h: HWND) -> bool {
    let mut pid = 0;
    // SAFETY: a plain query; a stale or null handle leaves pid at 0.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid == std::process::id()
}

impl Input for OwnWindowGuard {
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        if mode == Mode::Drive {
            let mut p = POINT::default();
            // SAFETY: plain reads into a local.
            let front = unsafe {
                let _ = GetCursorPos(&mut p);
                GetForegroundWindow()
            };
            let own_at = |(x, y): (f64, f64)| {
                // SAFETY: a plain query. The overlay is click-through, so
                // this never returns it.
                is_own(unsafe {
                    WindowFromPoint(POINT {
                        x: x.floor() as i32,
                        y: y.floor() as i32,
                    })
                })
            };
            if hits_own_window(events, (p.x as f64, p.y as f64), &own_at, is_own(front)) {
                return Err("covered_by_window".into());
            }
        }
        self.0.post(events, mode, target)
    }
    fn held(&self) -> Vec<String> {
        self.0.held()
    }
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.0.release_all()
    }
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.0.let_go()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::plan::{Mapping, plan, plan_unmapped};

    fn events(line: &str) -> Vec<PlannedEvent> {
        let line = freefall_client_core::lines::parse(line).unwrap();
        let m = Mapping {
            region: [0.0, 0.0, 100.0, 100.0],
            frame: [100, 100],
        };
        plan(&line, &m).or_else(|_| plan_unmapped(&line)).unwrap()
    }

    #[test]
    fn clicks_and_keys_into_this_app_are_refused() {
        let left_half = |(x, _): (f64, f64)| x < 50.0;
        let hits = |line: &str, front: bool| hits_own_window(&events(line), (10.0, 10.0), &left_half, front);
        assert!(hits("click 20 20", false));
        assert!(!hits("click 80 20", false));
        assert!(
            !hits("click 80 20", true),
            "clicking another window brings it to the front"
        );
        assert!(!hits("move 20 20", false), "moving presses nothing");
        assert!(hits("type \"x\"", true) && !hits("type \"x\"", false));
        assert!(hits("press return", true));
    }
}
