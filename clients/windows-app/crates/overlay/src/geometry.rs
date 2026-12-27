//! Points, rectangles and paths. Everything here is pure and in global
//! physical pixels (Y down, negative on displays left of or above the main one).

use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pt {
    pub x: f64,
    pub y: f64,
}

pub const fn pt(x: f64, y: f64) -> Pt {
    Pt { x, y }
}

impl Pt {
    pub fn offset(self, dx: f64, dy: f64) -> Pt {
        pt(self.x + dx, self.y + dy)
    }
    pub fn distance(self, o: Pt) -> f64 {
        (self.x - o.x).hypot(self.y - o.y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub const fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn center(&self) -> Pt {
        pt(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn around(c: Pt, half: f64) -> Rect {
        rect(c.x - half, c.y - half, 2.0 * half, 2.0 * half)
    }
    /// Grown by `d` on every side (negative shrinks).
    pub fn grow(&self, dx: f64, dy: f64) -> Rect {
        rect(self.x - dx, self.y - dy, self.w + 2.0 * dx, self.h + 2.0 * dy)
    }
    pub fn offset(&self, dx: f64, dy: f64) -> Rect {
        rect(self.x + dx, self.y + dy, self.w, self.h)
    }
    pub fn contains(&self, p: Pt) -> bool {
        self.x <= p.x && p.x < self.right() && self.y <= p.y && p.y < self.bottom()
    }
    /// True when both share some area (touching edges do not count).
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
    pub fn union(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        rect(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }
    pub fn intersection(&self, o: &Rect) -> Option<Rect> {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        (r > x && b > y).then(|| rect(x, y, r - x, b - y))
    }
    /// The whole pixels this touches.
    pub fn outward(&self) -> Rect {
        let (x, y) = (self.x.floor(), self.y.floor());
        rect(x, y, self.right().ceil() - x, self.bottom().ceil() - y)
    }
    /// Moved the least to lie inside `area`; its top left wins when it is larger.
    pub fn inside(&self, area: &Rect) -> Rect {
        rect(
            self.x.min(area.right() - self.w).max(area.x),
            self.y.min(area.bottom() - self.h).max(area.y),
            self.w,
            self.h,
        )
    }
    pub fn distance(&self, p: Pt) -> f64 {
        let dx = (self.x - p.x).max(0.0).max(p.x - self.right());
        let dy = (self.y - p.y).max(0.0).max(p.y - self.bottom());
        dx.hypot(dy)
    }
}

pub fn bounding(points: &[Pt]) -> Rect {
    let Some(first) = points.first() else {
        return Rect::default();
    };
    let (mut a, mut b) = (*first, *first);
    for p in points {
        a = pt(a.x.min(p.x), a.y.min(p.y));
        b = pt(b.x.max(p.x), b.y.max(p.y));
    }
    rect(a.x, a.y, b.x - a.x, b.y - a.y)
}

/// One display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    pub bounds: Rect,
    /// Without the taskbar.
    pub work: Rect,
    /// 1.0 at 96 DPI. Every size in points is multiplied by it.
    pub scale: f64,
}

/// The display `p` is on, else the nearest one.
pub fn screen_at(screens: &[Screen], p: Pt) -> Screen {
    let near = |s: &&Screen| s.bounds.distance(p);
    screens
        .iter()
        .find(|s| s.bounds.contains(p))
        .or_else(|| screens.iter().min_by(|a, b| near(a).total_cmp(&near(b))))
        .copied()
        .unwrap_or(Screen {
            bounds: rect(0.0, 0.0, 1920.0, 1080.0),
            work: rect(0.0, 0.0, 1920.0, 1040.0),
            scale: 1.0,
        })
}

/// The rectangle around every display.
pub fn desktop(screens: &[Screen]) -> Rect {
    screens
        .iter()
        .map(|s| s.bounds)
        .reduce(|a, b| a.union(&b))
        .unwrap_or_default()
}

/// The unit normal of a to b that points up the screen: flights and arrows
/// always bend that way.
fn up_normal(a: Pt, b: Pt, d: f64) -> Pt {
    let n = pt(-(b.y - a.y) / d, (b.x - a.x) / d);
    if n.y > 0.0 || (n.y == 0.0 && n.x > 0.0) {
        pt(-n.x, -n.y)
    } else {
        n
    }
}

/// Control point of the quadratic curve from a to b, `lift` above its middle.
pub fn arc_control(a: Pt, b: Pt, lift: f64) -> Pt {
    let d = a.distance(b).max(0.001);
    let n = up_normal(a, b, d);
    pt((a.x + b.x) / 2.0 + n.x * lift, (a.y + b.y) / 2.0 + n.y * lift)
}

pub fn quad(a: Pt, c: Pt, b: Pt, t: f64) -> Pt {
    let (p, q, r) = ((1.0 - t) * (1.0 - t), 2.0 * (1.0 - t) * t, t * t);
    pt(p * a.x + q * c.x + r * b.x, p * a.y + q * c.y + r * b.y)
}

/// The control point of a curved arrow; None when straight or too short.
pub fn arrow_control(a: Pt, b: Pt, straight: bool, scale: f64) -> Option<Pt> {
    let d = a.distance(b);
    (!straight && d > 1.0).then(|| arc_control(a, b, (d * 0.2).min(80.0 * scale)))
}

/// The three corners of an arrow head at `tip`, arriving from `from`.
pub fn arrow_head(from: Pt, tip: Pt, size: f64) -> [Pt; 3] {
    let angle = (tip.y - from.y).atan2(tip.x - from.x);
    let back = |a: f64| pt(tip.x - a.cos() * size, tip.y - a.sin() * size);
    [tip, back(angle - PI / 7.0), back(angle + PI / 7.0)]
}

/// Where the segment from `p` to the centre of `r` enters `r`.
pub fn edge_point(r: &Rect, p: Pt) -> Pt {
    let c = r.center();
    let (dx, dy) = (p.x - c.x, p.y - c.y);
    let along = |d: f64, half: f64| if d == 0.0 { f64::INFINITY } else { half / d.abs() };
    let t = along(dx, r.w / 2.0).min(along(dy, r.h / 2.0)).min(1.0);
    pt(c.x + dx * t, c.y + dy * t)
}

/// An arrow that comes in from outside the element (up-left first, then the
/// other corners that fit on the display) and stops just short of its edge.
pub fn arrow_to(el: &Rect, bounds: &Rect, scale: f64) -> (Pt, Pt) {
    let reach = 90.0 * scale;
    let starts = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].map(|(dx, dy)| {
        pt(
            if dx < 0.0 { el.x } else { el.right() } + dx * reach,
            if dy < 0.0 { el.y } else { el.bottom() } + dy * reach * 0.6,
        )
    });
    let area = bounds.grow(-12.0 * scale, -12.0 * scale);
    let start = starts.into_iter().find(|p| area.contains(*p)).unwrap_or(starts[0]);
    (start, edge_point(&el.grow(6.0 * scale, 6.0 * scale), start))
}

/// A smooth curve through every point (Catmull-Rom), as short segments.
pub fn smooth(points: &[Pt]) -> Vec<Pt> {
    const STEPS: usize = 12;
    let n = points.len();
    let Some(first) = points.first() else {
        return vec![];
    };
    let mut out = vec![*first];
    for i in 0..n - 1 {
        let (p0, p1) = (points[i.saturating_sub(1)], points[i]);
        let (p2, p3) = (points[i + 1], points[(i + 2).min(n - 1)]);
        let c1 = pt(p1.x + (p2.x - p0.x) / 6.0, p1.y + (p2.y - p0.y) / 6.0);
        let c2 = pt(p2.x - (p3.x - p1.x) / 6.0, p2.y - (p3.y - p1.y) / 6.0);
        for s in 1..=STEPS {
            let t = s as f64 / STEPS as f64;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            out.push(pt(
                a * p1.x + b * c1.x + c * c2.x + d * p2.x,
                a * p1.y + b * c1.y + c * c2.y + d * p2.y,
            ));
        }
    }
    out
}

/// A quadratic curve as short segments.
pub fn curve(a: Pt, control: Option<Pt>, b: Pt) -> Vec<Pt> {
    match control {
        None => vec![a, b],
        Some(c) => (0..=32).map(|i| quad(a, c, b, i as f64 / 32.0)).collect(),
    }
}

/// An ellipse from the top, the way a hand draws it. The last point is the first.
pub fn ellipse(r: &Rect) -> Vec<Pt> {
    let c = r.center();
    (0..=96)
        .map(|i| {
            let a = -PI / 2.0 + 2.0 * PI * i as f64 / 96.0;
            pt(c.x + r.w / 2.0 * a.cos(), c.y + r.h / 2.0 * a.sin())
        })
        .collect()
}

/// A rounded rectangle from its top left, clockwise. The last point is the first.
pub fn rounded(r: &Rect, radius: f64) -> Vec<Pt> {
    let k = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    let corners = [
        (pt(r.right() - k, r.y + k), -PI / 2.0),
        (pt(r.right() - k, r.bottom() - k), 0.0),
        (pt(r.x + k, r.bottom() - k), PI / 2.0),
        (pt(r.x + k, r.y + k), PI),
    ];
    let mut out = vec![pt(r.x + k, r.y)];
    for (c, start) in corners {
        for i in 0..=8 {
            let a = start + PI / 2.0 * i as f64 / 8.0;
            out.push(pt(c.x + k * a.cos(), c.y + k * a.sin()));
        }
    }
    out
}

pub fn length(points: &[Pt]) -> f64 {
    points.windows(2).map(|w| w[0].distance(w[1])).sum()
}

/// The first `fraction` (0..=1) of a path, by length. Never empty for a
/// path that has points; its last point is where the pen is.
pub fn trim(points: &[Pt], fraction: f64) -> Vec<Pt> {
    let Some(first) = points.first() else {
        return vec![];
    };
    if fraction >= 1.0 {
        return points.to_vec();
    }
    let mut left = fraction.max(0.0) * length(points);
    let mut out = vec![*first];
    for w in points.windows(2) {
        let d = w[0].distance(w[1]);
        if left <= d {
            let k = if d == 0.0 { 0.0 } else { left / d };
            out.push(pt(w[0].x + (w[1].x - w[0].x) * k, w[0].y + (w[1].y - w[0].y) * k));
            break;
        }
        left -= d;
        out.push(w[1]);
    }
    out
}

/// Seconds ink takes at `speed` pixels a second.
pub fn ink_seconds(points: &[Pt], speed: f64) -> f64 {
    (length(points) / speed.max(1.0)).clamp(0.2, 6.0)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `r` lies inside `area`, rounding aside.
    pub fn within(area: &Rect, r: &Rect) -> bool {
        let e = 1e-6;
        r.x >= area.x - e && r.y >= area.y - e && r.right() <= area.right() + e && r.bottom() <= area.bottom() + e
    }

    /// A 4K display at 150 % left of a full HD main display.
    pub fn two_screens() -> Vec<Screen> {
        vec![
            Screen {
                bounds: rect(0.0, 0.0, 1920.0, 1080.0),
                work: rect(0.0, 0.0, 1920.0, 1032.0),
                scale: 1.0,
            },
            Screen {
                bounds: rect(-3840.0, -200.0, 3840.0, 2160.0),
                work: rect(-3840.0, -200.0, 3840.0, 2088.0),
                scale: 1.5,
            },
        ]
    }

    #[test]
    fn a_point_belongs_to_its_display_or_the_nearest() {
        let s = two_screens();
        assert_eq!(screen_at(&s, pt(5.0, 5.0)).scale, 1.0);
        assert_eq!(screen_at(&s, pt(-1.0, 5.0)).scale, 1.5);
        assert_eq!(screen_at(&s, pt(-10.0, -900.0)).scale, 1.5);
        assert_eq!(screen_at(&s, pt(9000.0, 0.0)).scale, 1.0);
        assert_eq!(desktop(&s), rect(-3840.0, -200.0, 5760.0, 2160.0));
    }

    #[test]
    fn arcs_bend_up_the_screen_both_ways() {
        for (a, b) in [
            (pt(0.0, 0.0), pt(400.0, 0.0)),
            (pt(400.0, 0.0), pt(0.0, 0.0)),
            (pt(0.0, 0.0), pt(300.0, 100.0)),
        ] {
            let c = arrow_control(a, b, false, 1.0).unwrap();
            assert!(c.y < (a.y + b.y) / 2.0, "{a:?} {b:?} {c:?}");
        }
        assert_eq!(arrow_control(pt(0.0, 0.0), pt(9.0, 0.0), true, 1.0), None);
        // Long arrows bend at most 80 points.
        let c = arrow_control(pt(0.0, 0.0), pt(4000.0, 0.0), false, 1.5).unwrap();
        assert!((c.y + 120.0).abs() < 1e-9);
    }

    #[test]
    fn an_arrow_to_an_element_starts_on_the_display_and_stops_outside_it() {
        let screen = rect(0.0, 0.0, 1920.0, 1080.0);
        let el = rect(500.0, 500.0, 100.0, 40.0);
        let (a, b) = arrow_to(&el, &screen, 1.0);
        assert_eq!(a, pt(410.0, 446.0));
        assert!(!el.contains(b) && el.grow(7.0, 7.0).contains(b), "{b:?}");
        // In the top left corner there is only room at the bottom right.
        let (a, _) = arrow_to(&rect(0.0, 0.0, 100.0, 40.0), &screen, 1.0);
        assert_eq!(a, pt(190.0, 94.0));
    }

    #[test]
    fn a_path_is_trimmed_by_length() {
        let p = [pt(0.0, 0.0), pt(10.0, 0.0), pt(10.0, 30.0)];
        assert_eq!(length(&p), 40.0);
        assert_eq!(trim(&p, 0.5), [pt(0.0, 0.0), pt(10.0, 0.0), pt(10.0, 10.0)]);
        assert_eq!(trim(&p, 0.0), [pt(0.0, 0.0), pt(0.0, 0.0)]);
        assert_eq!(trim(&p, 1.0), p);
        assert!(trim(&[], 0.5).is_empty());
        assert_eq!(ink_seconds(&p, 1e9), 0.2);
        assert_eq!(ink_seconds(&p, 1.0), 6.0);
    }

    #[test]
    fn smoothing_goes_through_every_point() {
        let p = [pt(0.0, 0.0), pt(50.0, 80.0), pt(100.0, 0.0)];
        let s = smooth(&p);
        for q in p {
            assert!(s.iter().any(|x| x.distance(q) < 1e-9), "{q:?}");
        }
        assert_eq!(smooth(&p[..1]), p[..1]);
    }

    #[test]
    fn closed_shapes_end_where_they_start() {
        let r = rect(-50.0, 10.0, 80.0, 20.0);
        for p in [ellipse(&r), rounded(&r, 8.0), rounded(&r, 900.0), rounded(&r, 0.0)] {
            assert!(p[0].distance(p[p.len() - 1]) < 1e-9);
            let b = bounding(&p);
            assert!((b.x - r.x).abs() < 0.01 && (b.w - r.w).abs() < 0.01 && (b.h - r.h).abs() < 0.01);
        }
    }

    #[test]
    fn a_box_is_moved_inside_its_area() {
        let a = rect(-100.0, 0.0, 200.0, 100.0);
        assert_eq!(rect(90.0, 90.0, 50.0, 50.0).inside(&a), rect(50.0, 50.0, 50.0, 50.0));
        assert_eq!(
            rect(-300.0, 5.0, 500.0, 50.0).inside(&a),
            rect(-100.0, 5.0, 500.0, 50.0)
        );
    }
}
