//! The Drop's flight: a curve that always arcs over, up the screen, to its
//! target (`Flight.swift`).

use std::f64::consts::PI;

use crate::geometry::{Pt, arc_control, pt, quad};

const MAX_TILT: f64 = 40.0;
const TRAIL: usize = 12;
const TRAIL_STEP: f64 = 0.022;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flight {
    start: Pt,
    control: Pt,
    pub end: Pt,
    duration: f64,
    start_time: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailDot {
    pub at: Pt,
    /// Points.
    pub size: f64,
    pub alpha: f64,
}

fn ease(u: f64) -> f64 {
    if u < 0.5 {
        4.0 * u * u * u
    } else {
        1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
    }
}

impl Flight {
    /// `scale`: of the display it starts on, so a flight takes the same time
    /// and has the same arc on every display.
    pub fn plan(start: Pt, end: Pt, now: f64, scale: f64) -> Flight {
        let points = start.distance(end) / scale;
        Flight {
            start,
            control: arc_control(start, end, (points * 0.22).min(110.0) * scale),
            end,
            duration: (points / 900.0).clamp(0.55, 1.2),
            start_time: now,
        }
    }

    pub fn ends(&self) -> f64 {
        self.start_time + self.duration
    }

    fn progress(&self, t: f64) -> f64 {
        ((t - self.start_time) / self.duration).clamp(0.0, 1.0)
    }

    /// Where the tip is, its tilt in degrees and its size.
    pub fn pose(&self, t: f64) -> (Pt, f64, f64) {
        let u = self.progress(t);
        let e = ease(u);
        let (s, c, g) = (self.start, self.control, self.end);
        let tangent = pt(
            2.0 * (1.0 - e) * (c.x - s.x) + 2.0 * e * (g.x - c.x),
            2.0 * (1.0 - e) * (c.y - s.y) + 2.0 * e * (g.y - c.y),
        );
        // Turn toward the travel; at rest the tip points up and left (-135 degrees).
        let mut angle = tangent.y.atan2(tangent.x).to_degrees() + 135.0;
        if angle > 180.0 {
            angle -= 360.0;
        }
        let w = (PI * u).sin();
        (quad(s, c, g, e), (angle * w).clamp(-MAX_TILT, MAX_TILT), 1.0 + 0.12 * w)
    }

    /// Dots behind the Drop, newest first.
    pub fn trail(&self, t: f64) -> Vec<TrailDot> {
        if t >= self.ends() {
            return vec![];
        }
        (1..=TRAIL)
            .map(|i| (i, t - i as f64 * TRAIL_STEP))
            .take_while(|(_, at)| *at > self.start_time)
            .map(|(i, at)| {
                let k = (i - 1) as f64 / (TRAIL - 1) as f64;
                TrailDot {
                    at: quad(self.start, self.control, self.end, ease(self.progress(at))),
                    size: 7.0 - 6.0 * k,
                    alpha: 0.45 * (1.0 - k),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flight_starts_and_lands_level_on_its_points() {
        let (a, b) = (pt(-500.0, 300.0), pt(400.0, 100.0));
        let f = Flight::plan(a, b, 10.0, 1.0);
        let (p, tilt, size) = f.pose(10.0);
        assert!(p.distance(a) < 1e-9 && tilt.abs() < 1e-9 && size == 1.0);
        let (p, tilt, size) = f.pose(f.ends() + 5.0);
        assert!(p.distance(b) < 1e-9 && tilt.abs() < 1e-6 && (size - 1.0).abs() < 1e-9);
        assert!(f.trail(f.ends()).is_empty());
    }

    #[test]
    fn it_arcs_over_tilts_and_leaves_a_fading_trail() {
        let f = Flight::plan(pt(0.0, 500.0), pt(900.0, 500.0), 0.0, 1.0);
        let mid = f.ends() / 2.0;
        let (p, tilt, size) = f.pose(mid);
        assert!((p.y - (500.0 - 55.0)).abs() < 1e-6, "{p:?}");
        assert_eq!(tilt, MAX_TILT);
        assert!((size - 1.12).abs() < 1e-9);
        let trail = f.trail(mid);
        assert_eq!(trail.len(), TRAIL);
        assert!(
            trail
                .windows(2)
                .all(|w| w[0].at.x > w[1].at.x && w[0].alpha > w[1].alpha)
        );
    }

    #[test]
    fn durations_are_bounded_and_the_same_on_a_scaled_display() {
        let d = |len: f64, scale: f64| Flight::plan(pt(0.0, 0.0), pt(len, 0.0), 0.0, scale).ends();
        assert_eq!(d(0.0, 1.0), 0.55);
        assert_eq!(d(9000.0, 1.0), 1.2);
        assert!((d(900.0, 1.0) - 1.0).abs() < 1e-9);
        assert_eq!(d(900.0, 1.0), d(1800.0, 2.0));
    }
}
