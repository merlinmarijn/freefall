//! The companion: where the Drop is, what it shows and when it needs the
//! next frame (`BuddyModel.swift`). Pure; the overlay thread steps it.

use std::f64::consts::PI;

use crate::BuddyState;
use crate::flight::{Flight, TrailDot};
use crate::geometry::{Pt, Rect, Screen, desktop, length, pt, rect, screen_at, trim};
use crate::text::{Font, Measure, Weight, cut, font, widest, wrap};
use crate::theme::word;

/// The Drop is drawn in a 28 point box: its tip at (3, 3), its body around (16, 16).
pub const TIP_TO_CENTER: f64 = 13.0;
/// The tip rests this far from the pointer.
const REST: (f64, f64) = (24.0, 20.0);
/// Seconds it stays on a point before it goes back to the pointer.
const POINT_HOLD: f64 = 6.0;
/// Done and Error go back to idle after this long.
const RESULT_HOLD: f64 = 4.0;
const BREATH: f64 = 3.6;
/// It breathes a few times after something happened and then rests, so an
/// idle companion costs nothing (the Mac app breathes on at 12 Hz).
const BREATHS: f64 = 3.0;
const BURST: f64 = 0.6;
const SHAKE: f64 = 0.4;
/// Seconds between frames of slow, small animations (shimmer, pulse, breath).
const SLOW: f64 = 1.0 / 30.0;

/// When the overlay has to look again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Next {
    /// The next display frame.
    Frame,
    /// At this time.
    At(f64),
    Never,
}

impl Next {
    pub fn sooner(self, o: Next) -> Next {
        match (self, o) {
            (Next::Frame, _) | (_, Next::Frame) => Next::Frame,
            (Next::At(a), Next::At(b)) => Next::At(a.min(b)),
            (Next::Never, n) | (n, Next::Never) => n,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Bubble {
    text: String,
    start: f64,
}

impl Bubble {
    /// Seconds the text takes to type on.
    fn typing(&self) -> f64 {
        (0.022 * self.text.chars().count() as f64).min(0.9)
    }
    fn fades(&self) -> f64 {
        self.start + self.typing() + 3.0 + 0.04 * self.text.split_whitespace().count() as f64
    }
    fn gone(&self) -> f64 {
        self.fades() + 0.4
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Trace {
    points: Vec<Pt>,
    start: f64,
    duration: f64,
}

/// How the Drop is drawn at one moment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pose {
    pub tip: Pt,
    pub tilt: f64,
    pub size: f64,
    pub trail: Vec<TrailDot>,
}

#[derive(Debug, Clone)]
pub struct Buddy {
    /// The user's setting.
    pub enabled: bool,
    /// On screen now.
    pub visible: bool,
    /// Windows' "animation effects" are off: no flights, no shimmer, no fades.
    pub still: bool,
    pub state: BuddyState,
    pub pose: Pose,
    /// Counts what should bring the companion back on top.
    pub raised: u64,
    velocity: Pt,
    flight: Option<Flight>,
    trace: Option<Trace>,
    /// Stay here until then instead of following the pointer.
    hold: Option<f64>,
    point_label: String,
    bubble: Option<Bubble>,
    /// The last state change: the shake and the burst start there.
    changed: f64,
    /// The last thing that happened; breathing starts after it.
    active: f64,
    reset: Option<f64>,
    ripple: Option<(Pt, f64)>,
    settled: bool,
    last_step: f64,
}

/// The label pill, placed.
#[derive(Debug, Clone, PartialEq)]
pub struct PillLook {
    pub rect: Rect,
    pub text: String,
    pub font: Font,
    pub state: BuddyState,
    pub scale: f64,
    /// 0..1 of the light passing over the word while thinking.
    pub shimmer: Option<f64>,
    /// Opacity of the dot.
    pub dot: f64,
}

/// The speech bubble, placed.
#[derive(Debug, Clone, PartialEq)]
pub struct BubbleLook {
    pub rect: Rect,
    pub tail_left: bool,
    /// Where the tail points, from the top of `rect`.
    pub tail_y: f64,
    pub lines: Vec<String>,
    pub font: Font,
    pub line_height: f64,
    /// Characters typed on so far.
    pub shown: usize,
    pub opacity: f64,
    pub scale: f64,
}

impl Buddy {
    pub fn new(pointer: Pt, now: f64, still: bool) -> Buddy {
        Buddy {
            enabled: true,
            visible: false,
            still,
            state: BuddyState::Idle,
            pose: Pose {
                tip: pointer,
                size: 1.0,
                ..Pose::default()
            },
            raised: 0,
            velocity: Pt::default(),
            flight: None,
            trace: None,
            hold: None,
            point_label: String::new(),
            bubble: None,
            changed: now,
            active: now,
            reset: None,
            ripple: None,
            settled: false,
            last_step: now,
        }
    }

    pub fn set_state(&mut self, s: BuddyState, now: f64) {
        // Done or Error again starts its four seconds and its burst again.
        let again = matches!(s, BuddyState::Done | BuddyState::Error);
        if s == self.state && !again {
            return;
        }
        self.state = s;
        self.changed = now;
        self.active = now;
        self.reset = again.then_some(now + RESULT_HOLD);
        self.raised += 1;
    }

    /// The user's setting. On, it still shows only while it has something
    /// to show (`busy`).
    pub fn enable(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.stop_moving();
            self.point_label.clear();
            self.visible = false;
        }
    }

    /// Whether there is a reason to be on screen: a task or the microphone
    /// (any state but idle), something being said, or something pointed at.
    /// At rest the pointer is the user's alone.
    fn busy(&self) -> bool {
        self.state != BuddyState::Idle
            || self.bubble.is_some()
            || self.flight.is_some()
            || self.trace.is_some()
            || self.hold.is_some()
    }

    pub fn say(&mut self, text: &str, now: f64) {
        let text = text.trim();
        self.bubble = (!text.is_empty()).then(|| Bubble {
            text: text.into(),
            start: now,
        });
        self.raised += 1;
    }

    fn stop_moving(&mut self) {
        self.flight = None;
        self.trace = None;
        self.hold = None;
        self.velocity = Pt::default();
        self.pose.trail.clear();
        self.pose.tilt = 0.0;
        self.pose.size = 1.0;
    }

    /// Fly the tip to `to` and stay there a while, with a label.
    pub fn fly_to(&mut self, to: Pt, label: &str, screens: &[Screen], now: f64) {
        if !(to.x.is_finite() && to.y.is_finite()) {
            return;
        }
        let all = desktop(screens);
        let to = pt(
            to.x.clamp(all.x, all.right().max(all.x)),
            to.y.clamp(all.y, all.bottom().max(all.y)),
        );
        self.stop_moving();
        self.point_label = label.trim().to_string();
        self.raised += 1;
        if self.still || !self.visible {
            self.active = now;
            self.pose.tip = to;
            self.hold = Some(now + POINT_HOLD);
            return;
        }
        let f = Flight::plan(self.pose.tip, to, now, screen_at(screens, self.pose.tip).scale);
        self.hold = Some(f.ends() + POINT_HOLD);
        self.flight = Some(f);
    }

    /// Fly to the start of the ink and move along it like a hand with a pen.
    /// Returns when the ink starts, in seconds from now.
    pub fn trace(&mut self, points: &[Pt], duration: f64, screens: &[Screen], now: f64) -> f64 {
        let Some(first) = points.first().filter(|_| self.visible && !self.still) else {
            return 0.0;
        };
        self.fly_to(*first, "", screens, now);
        let start = self.flight.map_or(now, |f| f.ends()) + 0.05;
        self.trace = Some(Trace {
            points: points.to_vec(),
            start,
            duration,
        });
        self.hold = Some(start + duration + 1.5);
        start - now
    }

    /// `clear`: whatever it was pointing at is over.
    pub fn let_go(&mut self) {
        self.trace = None;
        self.hold = None;
        self.point_label.clear();
    }

    /// Whether the pointer moving moves it.
    pub fn follows(&self, now: f64) -> bool {
        self.visible
            && self.flight.is_none()
            && self.trace.is_none()
            && !matches!(self.state, BuddyState::Working | BuddyState::Waiting)
            && self.hold.is_none_or(|h| now >= h)
    }

    fn rest(pointer: Pt, screens: &[Screen]) -> Pt {
        let screen = screen_at(screens, pointer);
        let s = screen.scale;
        // Kept on the display, so it does not vanish at the right and bottom edges.
        let r = rect(pointer.x + REST.0 * s, pointer.y + REST.1 * s, 28.0 * s, 28.0 * s).inside(&screen.bounds);
        pt(r.x, r.y)
    }

    /// Advance to `t`.
    pub fn step(&mut self, t: f64, pointer: Pt, screens: &[Screen]) {
        let dt = (t - self.last_step).clamp(0.0, 0.05);
        self.last_step = t;
        if self.reset.is_some_and(|r| t >= r) {
            self.set_state(BuddyState::Idle, t);
        }
        if self.bubble.as_ref().is_some_and(|b| t >= b.gone()) {
            self.bubble = None;
        }
        if self.enabled && !self.visible && self.busy() {
            self.visible = true;
            self.active = t;
            self.raised += 1;
            if self.flight.is_none() && self.hold.is_none() {
                // Beside the pointer, not flying in from where it last was.
                self.velocity = Pt::default();
                self.pose.tip = Self::rest(pointer, screens);
            }
        }
        if self.ripple.is_some_and(|(_, at)| t - at > BURST) {
            self.ripple = None;
        }
        if self.still {
            // Turned off halfway a flight: be where it was going.
            if let Some(f) = self.flight.take() {
                self.stop_moving();
                self.pose.tip = f.end;
                self.hold = Some(t + POINT_HOLD);
            }
            self.trace = None;
        }
        if let Some(f) = self.flight {
            let (tip, tilt, size) = f.pose(t);
            self.pose = Pose {
                tip,
                tilt,
                size,
                trail: f.trail(t),
            };
            if t >= f.ends() {
                self.flight = None;
                self.active = t;
                if self.trace.is_none() {
                    self.ripple = Some((f.end, t));
                }
            }
        } else if let Some(tr) = &self.trace {
            let k = ((t - tr.start) / tr.duration.max(0.01)).max(0.0);
            if let Some(p) = trim(&tr.points, k).last() {
                self.pose.tip = *p;
            }
            if k >= 1.0 {
                self.trace = None;
            }
        }
        if self.hold.is_some_and(|h| t >= h) {
            self.hold = None;
            self.velocity = Pt::default();
            self.point_label.clear();
        }
        self.settled = true;
        if self.visible && !self.busy() {
            self.stop_moving();
            self.point_label.clear();
            self.ripple = None;
            self.visible = false;
        }
        if self.follows(t) {
            let goal = Self::rest(pointer, screens);
            self.follow(goal, dt, screen_at(screens, pointer).scale);
        }
    }

    /// A soft spring toward the resting place.
    fn follow(&mut self, goal: Pt, dt: f64, scale: f64) {
        const K: f64 = 120.0;
        let speed = self.velocity.x.hypot(self.velocity.y);
        let near = self.pose.tip.distance(goal) < 0.5 && speed < 8.0 * scale;
        if near || self.still {
            self.pose.tip = goal;
            self.velocity = Pt::default();
            return;
        }
        self.settled = false;
        let damp = 2.0 * K.sqrt() * 0.72;
        // Small steps: one long frame must not make the spring jump.
        let n = (dt / 0.008).ceil().max(1.0);
        let h = dt / n;
        for _ in 0..n as usize {
            let (p, v) = (self.pose.tip, self.velocity);
            self.velocity = pt(
                v.x + (K * (goal.x - p.x) - damp * v.x) * h,
                v.y + (K * (goal.y - p.y) - damp * v.y) * h,
            );
            self.pose.tip = p.offset(self.velocity.x * h, self.velocity.y * h);
        }
    }

    /// Breathing: 0..=1.
    pub fn breath(&self, t: f64) -> f64 {
        let u = (t - self.active - 2.0) / BREATH;
        if self.still || self.flight.is_some() || !(0.0..BREATHS).contains(&u) {
            return 0.0;
        }
        (1.0 - (2.0 * PI * u).cos()) / 2.0
    }

    /// The error shake, in points.
    pub fn shake(&self, t: f64) -> f64 {
        let u = (t - self.changed) / SHAKE;
        if self.state != BuddyState::Error || self.still || !(0.0..1.0).contains(&u) {
            return 0.0;
        }
        6.0 * (u * 6.0 * PI).sin() * (1.0 - u)
    }

    /// 0..1 through the ring of a finished task.
    pub fn burst(&self, t: f64) -> Option<f64> {
        let u = (t - self.changed) / BURST;
        (self.state == BuddyState::Done && !self.still && (0.0..1.0).contains(&u)).then_some(u)
    }

    /// Where it landed and 0..1 through the ripple.
    pub fn ripple(&self, t: f64) -> Option<(Pt, f64)> {
        self.ripple.map(|(p, at)| (p, ((t - at) / BURST).clamp(0.0, 1.0)))
    }

    /// 0..1 of the light sweeping over the Drop and its word while thinking.
    pub fn shimmer(&self, t: f64) -> Option<f64> {
        (self.state == BuddyState::Thinking && !self.still).then(|| (t / 1.1).fract())
    }

    /// The slow pulse while listening: 0..=1. There is no microphone level
    /// here, so the rings only say that it listens.
    pub fn pulse(&self, t: f64) -> f64 {
        if self.state != BuddyState::Listening || self.still {
            return 0.0;
        }
        (1.0 - (2.0 * PI * t / 1.2).cos()) / 2.0
    }

    /// When the companion needs its next frame.
    pub fn next(&self, t: f64) -> Next {
        let state = self.reset.map_or(Next::Never, Next::At);
        if !self.visible {
            return state;
        }
        let moving = self.flight.is_some() || self.trace.is_some() || !self.settled || self.ripple.is_some();
        if moving || self.shake(t) != 0.0 || self.burst(t).is_some() {
            return Next::Frame;
        }
        let mut next = state.sooner(self.hold.map_or(Next::Never, Next::At));
        if let Some(b) = &self.bubble {
            next = next.sooner(if self.still {
                Next::At(b.gone())
            } else if t < b.start + b.typing() || t >= b.fades() {
                Next::Frame
            } else {
                Next::At(b.fades())
            });
        }
        if self.still {
            return next;
        }
        let first = self.active + 2.0;
        if matches!(self.state, BuddyState::Thinking | BuddyState::Listening) {
            next.sooner(Next::At(t + SLOW))
        } else if t < first {
            next.sooner(Next::At(first))
        } else if t < first + BREATHS * BREATH {
            next.sooner(Next::At(t + SLOW))
        } else {
            next
        }
    }

    pub fn center(&self, scale: f64) -> Pt {
        self.pose.tip.offset(TIP_TO_CENTER * scale, TIP_TO_CENTER * scale)
    }

    /// The label under the Drop: where it points at, else its state.
    pub fn pill(&self, t: f64, screens: &[Screen], m: &dyn Measure) -> Option<PillLook> {
        let labelled = !self.point_label.is_empty();
        let text = if labelled {
            self.point_label.as_str()
        } else {
            word(self.state)
        };
        if text.is_empty() || !self.visible {
            return None;
        }
        let screen = screen_at(screens, self.pose.tip);
        let s = screen.scale;
        let f = font(12.0, Weight::Semibold, s);
        let line = cut(wrap(m, text, f, 420.0 * s), 1).pop()?;
        let size = pt((10.0 + 6.0 + 7.0 + 12.0) * s + m.width(&line, f), 28.0 * s);
        Some(PillLook {
            rect: pill_rect(self.center(s), size, &screen),
            text: line,
            font: f,
            state: self.state,
            scale: s,
            shimmer: self.shimmer(t).filter(|_| !labelled),
            dot: 1.0 - 0.6 * self.pulse(t),
        })
    }

    pub fn bubble(&self, t: f64, screens: &[Screen], m: &dyn Measure) -> Option<BubbleLook> {
        let b = self.bubble.as_ref().filter(|_| self.visible)?;
        let screen = screen_at(screens, self.pose.tip);
        let s = screen.scale;
        let f = font(13.5, Weight::Medium, s);
        let lines = cut(wrap(m, &b.text, f, 216.0 * s), 4);
        let line_height = m.height(f);
        let size = pt(
            widest(m, &lines, f) + 32.0 * s,
            line_height * lines.len() as f64 + 18.0 * s,
        );
        let c = self.center(s);
        let tail_left = c.x + 16.0 * s + size.x <= screen.bounds.right();
        let x = if tail_left {
            c.x + 16.0 * s
        } else {
            c.x - 16.0 * s - size.x
        };
        let r = rect(x, c.y - size.y / 2.0, size.x, size.y).inside(&screen.bounds);
        let count = b.text.chars().count();
        let (shown, opacity) = if self.still {
            (usize::MAX, 1.0)
        } else {
            let k = (t - b.start) / b.typing().max(0.001);
            let shown = if k >= 1.0 {
                usize::MAX
            } else {
                (k.max(0.0) * count as f64) as usize
            };
            (shown, 1.0 - ((t - b.fades()) / 0.4).clamp(0.0, 1.0))
        };
        Some(BubbleLook {
            tail_left,
            tail_y: (c.y - r.y).clamp(12.0 * s, (r.h - 12.0 * s).max(12.0 * s)),
            // It lifts a little as it goes.
            rect: r.offset(0.0, -4.0 * s * (1.0 - opacity)),
            lines,
            font: f,
            line_height,
            shown,
            opacity,
            scale: s,
        })
    }
}

/// Centred under the body, above it when there is no room below, and always
/// inside the display without its taskbar (`PillPlacement.swift`).
fn pill_rect(c: Pt, size: Pt, screen: &Screen) -> Rect {
    let s = screen.scale;
    let area = screen.work.grow(-8.0 * s, -8.0 * s);
    let drop = 37.0 * s;
    let y = if c.y + drop + size.y / 2.0 > area.bottom() {
        c.y - drop
    } else {
        c.y + drop
    };
    rect(c.x - size.x / 2.0, y - size.y / 2.0, size.x, size.y).inside(&area)
}

/// Whether there is any ink to follow: a dot is not worth a flight.
pub fn worth_tracing(points: &[Pt]) -> bool {
    length(points) > 0.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::tests::{two_screens, within};
    use crate::text::tests::Fake;

    const HERE: Pt = pt(800.0, 400.0);

    /// On screen and following the pointer: a paused task.
    fn buddy() -> Buddy {
        let mut b = Buddy::new(HERE, 0.0, false);
        b.set_state(BuddyState::Paused, 0.0);
        run(&mut b, 0.0, 3.0, HERE);
        b
    }

    /// Step at 60 Hz.
    fn run(b: &mut Buddy, from: f64, to: f64, pointer: Pt) {
        let n = ((to - from) * 60.0).round() as usize;
        for i in 1..=n {
            b.step(from + (to - from) * i as f64 / n as f64, pointer, &two_screens());
        }
    }

    #[test]
    fn it_settles_near_the_pointer_and_then_costs_nothing() {
        let mut b = buddy();
        assert_eq!(b.pose.tip, pt(824.0, 420.0));
        // It breathes three times, then rests for good.
        assert!(matches!(b.next(3.0), Next::At(_)) && b.breath(3.8) > 0.99);
        run(&mut b, 3.0, 13.0, HERE);
        assert_eq!((b.next(13.0), b.breath(13.0)), (Next::Never, 0.0));
        // The pointer moves: frames until it has caught up.
        b.step(13.1, pt(100.0, 100.0), &two_screens());
        assert_eq!(b.next(13.1), Next::Frame);
        run(&mut b, 13.1, 15.0, pt(100.0, 100.0));
        assert_eq!((b.pose.tip, b.next(15.0)), (pt(124.0, 120.0), Next::Never));
    }

    #[test]
    fn it_rests_on_the_display_at_its_edges_and_scales() {
        let s = two_screens();
        assert_eq!(Buddy::rest(pt(1919.0, 1079.0), &s), pt(1892.0, 1052.0));
        assert_eq!(Buddy::rest(pt(-3000.0, 0.0), &s), pt(-2964.0, 30.0));
    }

    #[test]
    fn a_long_pause_between_frames_does_not_throw_it() {
        let mut b = buddy();
        b.step(500.0, pt(900.0, 400.0), &two_screens());
        assert!((824.0..=924.0).contains(&b.pose.tip.x), "{:?}", b.pose.tip);
    }

    #[test]
    fn a_flight_lands_holds_its_label_and_returns() {
        let mut b = buddy();
        b.fly_to(pt(-1000.0, 200.0), " Save ", &two_screens(), 3.0);
        assert_eq!(b.next(3.0), Next::Frame);
        run(&mut b, 3.0, 5.0, HERE);
        assert_eq!(b.pose.tip, pt(-1000.0, 200.0));
        assert_eq!(b.pill(5.0, &two_screens(), &Fake).unwrap().text, "Save");
        // The pointer does not pull it away.
        run(&mut b, 5.0, 8.0, pt(0.0, 0.0));
        assert_eq!(b.pose.tip, pt(-1000.0, 200.0));
        run(&mut b, 8.0, 13.0, HERE);
        assert_eq!(b.pose.tip, pt(824.0, 420.0));
        assert_eq!(b.pill(13.0, &two_screens(), &Fake).unwrap().text, "Paused");
        // Off every display or not a number: never out of sight.
        b.fly_to(pt(1e12, 5.0), "", &two_screens(), 13.0);
        run(&mut b, 13.0, 15.0, HERE);
        assert_eq!(b.pose.tip, pt(1920.0, 5.0));
        b.fly_to(pt(f64::NAN, 5.0), "", &two_screens(), 15.0);
        assert!(b.flight.is_none());
    }

    #[test]
    fn with_animation_off_it_jumps_and_nothing_moves() {
        let mut b = Buddy::new(HERE, 0.0, true);
        b.set_state(BuddyState::Paused, 0.0);
        b.step(0.0, HERE, &two_screens());
        assert_eq!((b.pose.tip, b.next(0.0)), (pt(824.0, 420.0), Next::Never));
        b.fly_to(pt(50.0, 60.0), "x", &two_screens(), 1.0);
        b.step(1.0, HERE, &two_screens());
        assert_eq!((b.pose.tip, b.next(1.0)), (pt(50.0, 60.0), Next::At(7.0)));
        for s in [BuddyState::Thinking, BuddyState::Listening, BuddyState::Working] {
            b.set_state(s, 2.0);
            assert_eq!((b.next(2.0), b.shimmer(2.5), b.pulse(2.5)), (Next::At(7.0), None, 0.0));
        }
        assert_eq!(b.trace(&[pt(0.0, 0.0), pt(9.0, 9.0)], 1.0, &two_screens(), 3.0), 0.0);
    }

    #[test]
    fn results_go_back_to_idle() {
        let mut b = buddy();
        for s in [BuddyState::Done, BuddyState::Error] {
            b.set_state(s, 20.0);
            b.step(20.1, HERE, &two_screens());
            assert_eq!(b.next(20.1), Next::Frame);
            b.step(23.9, HERE, &two_screens());
            assert_eq!(b.state, s);
            b.step(24.1, HERE, &two_screens());
            assert_eq!(b.state, BuddyState::Idle);
        }
    }

    #[test]
    fn it_stays_put_while_it_works_and_follows_again_after() {
        let mut b = buddy();
        b.set_state(BuddyState::Working, 3.0);
        run(&mut b, 3.0, 5.0, pt(0.0, 0.0));
        assert_eq!(b.pose.tip, pt(824.0, 420.0));
        b.set_state(BuddyState::Paused, 5.0);
        run(&mut b, 5.0, 8.0, pt(0.0, 0.0));
        assert_eq!(b.pose.tip, pt(24.0, 20.0));
    }

    #[test]
    fn it_writes_along_the_ink() {
        let mut b = buddy();
        let ink = [pt(100.0, 100.0), pt(200.0, 100.0)];
        let wait = b.trace(&ink, 2.0, &two_screens(), 3.0);
        assert!(wait > 0.5);
        run(&mut b, 3.0, 3.0 + wait + 1.0, HERE);
        assert!(b.pose.tip.distance(pt(150.0, 100.0)) < 1.0, "{:?}", b.pose.tip);
        run(&mut b, 4.0 + wait, 5.5 + wait, HERE);
        assert_eq!(b.pose.tip, ink[1]);
        b.let_go();
        run(&mut b, 5.5 + wait, 8.0 + wait, HERE);
        assert_eq!(b.pose.tip, pt(824.0, 420.0));
    }

    #[test]
    fn a_bubble_types_on_holds_and_goes() {
        let mut b = buddy();
        let s = two_screens();
        b.say("Click the blue button to save it", 10.0);
        let half = b.bubble(10.3, &s, &Fake).unwrap();
        assert!(half.shown > 5 && half.shown < 32 && half.tail_left);
        assert_eq!(b.next(10.3), Next::Frame);
        assert_eq!(b.bubble(12.0, &s, &Fake).unwrap().opacity, 1.0);
        assert!(b.bubble(14.1, &s, &Fake).unwrap().opacity < 1.0);
        b.step(15.0, HERE, &s);
        assert!(b.bubble(15.0, &s, &Fake).is_none());
        b.say("  ", 16.0);
        assert!(b.bubble(16.0, &s, &Fake).is_none());
        b.say(&"many words ".repeat(60), 16.0);
        let long = b.bubble(17.0, &s, &Fake).unwrap();
        assert!(long.lines.len() == 4 && long.lines[3].ends_with('…'));
    }

    #[test]
    fn pill_and_bubble_stay_on_the_display() {
        let s = two_screens();
        let mut b = buddy();
        b.set_state(BuddyState::Paused, 3.0);
        b.say("Something to say at the edge", 3.0);
        for tip in [pt(1892.0, 1052.0), pt(0.0, 0.0), pt(-3840.0, 1950.0), pt(-30.0, 500.0)] {
            b.pose.tip = tip;
            let screen = screen_at(&s, tip);
            let p = b.pill(3.0, &s, &Fake).unwrap().rect;
            assert!(within(&screen.work, &p), "{tip:?} {p:?}");
            let r = b.bubble(5.0, &s, &Fake).unwrap().rect;
            assert!(within(&screen.bounds, &r), "{tip:?} {r:?}");
        }
    }

    #[test]
    fn it_is_on_screen_only_while_there_is_something_to_show() {
        let mut b = Buddy::new(HERE, 0.0, false);
        run(&mut b, 0.0, 1.0, HERE);
        assert!(
            !b.visible && b.next(1.0) == Next::Never,
            "at rest there is nothing by the pointer"
        );

        // A task: it appears beside the pointer, stays, and goes after the result.
        b.set_state(BuddyState::Thinking, 1.0);
        run(&mut b, 1.0, 1.1, HERE);
        assert!(b.visible && b.pose.tip.distance(pt(824.0, 420.0)) < 1.0);
        run(&mut b, 1.1, 60.0, HERE);
        assert!(b.visible, "as long as the task takes");
        b.set_state(BuddyState::Done, 60.0);
        run(&mut b, 60.0, 63.5, HERE);
        assert!(b.visible, "the result shows for a moment");
        run(&mut b, 63.5, 64.5, HERE);
        assert!(!b.visible && b.next(64.5) == Next::Never);

        // A stop: gone at once.
        b.set_state(BuddyState::Working, 70.0);
        run(&mut b, 70.0, 71.0, HERE);
        b.let_go();
        b.set_state(BuddyState::Idle, 71.0);
        run(&mut b, 71.0, 71.1, HERE);
        assert!(!b.visible);

        // A reply at the end of a task stays until it was readable.
        b.say("It is on the left.", 80.0);
        run(&mut b, 80.0, 81.0, HERE);
        assert!(b.visible);
        run(&mut b, 81.0, 110.0, HERE);
        assert!(!b.visible);
    }

    #[test]
    fn turned_off_it_never_shows() {
        let mut b = Buddy::new(HERE, 0.0, false);
        b.enable(false);
        b.set_state(BuddyState::Thinking, 3.0);
        b.say("hello", 3.0);
        b.fly_to(pt(5.0, 5.0), "here", &two_screens(), 3.0);
        run(&mut b, 3.0, 3.2, HERE);
        assert!(!b.visible && b.next(3.2) == Next::Never);
        assert!(b.pill(3.2, &two_screens(), &Fake).is_none() && b.bubble(3.2, &two_screens(), &Fake).is_none());
        b.enable(true);
        run(&mut b, 3.2, 3.3, HERE);
        assert!(b.visible, "back on while the task still runs");
    }

    #[test]
    fn the_sooner_wake_up_wins() {
        assert_eq!(Next::At(2.0).sooner(Next::At(1.0)), Next::At(1.0));
        assert_eq!(Next::Never.sooner(Next::At(1.0)), Next::At(1.0));
        assert_eq!(Next::At(1.0).sooner(Next::Frame), Next::Frame);
    }
}
