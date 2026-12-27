//! Painting with tiny-skia, in global pixels, onto a bitmap that shows one
//! part of the desktop. The windows and the PNG test paint the same way.

use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder, PixmapMut, Point,
    Shader, SpreadMode, Stroke, StrokeDash, Transform,
};

use crate::buddy::{BubbleLook, Buddy, PillLook, TIP_TO_CENTER};
use crate::draw::{BADGE, Body, Item, Label, MARK, MARK_SPAN, Shape};
use crate::gdi::Text;
use crate::geometry::{Pt, Rect, pt, rect, rounded, trim};
use crate::text::{Font, Measure, Weight, font};
use crate::theme::{BLACK, Palette, Rgba, WHITE};
use crate::{BuddyState, card::Card};

pub struct Canvas<'a> {
    pub pixels: PixmapMut<'a>,
    /// The global pixel at the bitmap's top left.
    pub origin: Pt,
    /// Windows wants blue first. Red and blue are swapped in the colours,
    /// which costs nothing, instead of in the finished bitmap.
    pub blue_first: bool,
    pub text: &'a Text,
}

fn path(points: &[Pt], closed: bool) -> Option<Path> {
    let mut b = PathBuilder::new();
    for (i, p) in points.iter().enumerate() {
        if i == 0 {
            b.move_to(p.x as f32, p.y as f32);
        } else {
            b.line_to(p.x as f32, p.y as f32);
        }
    }
    if closed {
        b.close();
    }
    b.finish()
}

fn disc(c: Pt, r: f64) -> Option<Path> {
    PathBuilder::from_circle(c.x as f32, c.y as f32, r.max(0.0) as f32)
}

/// The Drop, in its 28 point box: a circle around (16, 16) with the corner at
/// the tip (3, 3), where it points.
fn drop_path() -> Option<Path> {
    let c = pt(16.0, 16.0);
    let from = (7.34f64 - 16.0).atan2(18.43 - 16.0);
    let to = (18.43f64 - 16.0).atan2(7.34 - 16.0);
    let mut points = vec![pt(3.0, 3.0)];
    points.extend((0..=48).map(|i| {
        let a = from + (to - from) * i as f64 / 48.0;
        pt(c.x + 9.0 * a.cos(), c.y + 9.0 * a.sin())
    }));
    path(&points, true)
}

fn color(c: Rgba, blue_first: bool) -> Color {
    let (r, b) = if blue_first { (c.b, c.r) } else { (c.r, c.b) };
    let k = |v: f32| v.clamp(0.0, 1.0);
    Color::from_rgba(k(r), k(c.g), k(b), k(c.a)).unwrap_or(Color::TRANSPARENT)
}

impl Canvas<'_> {
    fn color(&self, c: Rgba) -> Color {
        color(c, self.blue_first)
    }

    fn paint(&self, c: Rgba) -> Paint<'static> {
        Paint {
            shader: Shader::SolidColor(self.color(c)),
            anti_alias: true,
            ..Paint::default()
        }
    }

    /// Global pixels to the bitmap's.
    fn here(&self) -> Transform {
        Transform::from_translate(-self.origin.x as f32, -self.origin.y as f32)
    }

    fn fill(&mut self, p: Option<Path>, c: Rgba) {
        let (paint, t) = (self.paint(c), self.here());
        if let Some(p) = p {
            self.pixels.fill_path(&p, &paint, FillRule::Winding, t, None);
        }
    }

    fn stroke(&mut self, p: &Option<Path>, width: f64, c: Rgba) {
        let t = self.here();
        self.stroke_in(p, width, c, t);
    }

    fn stroke_in(&mut self, p: &Option<Path>, width: f64, c: Rgba, t: Transform) {
        let paint = self.paint(c);
        let pen = Stroke {
            width: width as f32,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        if let Some(p) = p {
            self.pixels.stroke_path(p, &paint, &pen, t, None);
        }
    }

    /// A soft edge `radius` wide around a path's outline: wide, faint strokes
    /// under narrower ones. A real blur would touch every pixel of a
    /// full-screen box; this only touches its outline.
    fn soft(&mut self, p: &Option<Path>, core: f64, radius: f64, c: Rgba, t: Transform) {
        const LAYERS: usize = 16;
        let mut under = 0.0f32;
        for i in 0..LAYERS {
            let out = 1.0 - (i as f64 + 0.5) / LAYERS as f64;
            // The falloff of a blur: slow at both ends.
            let goal = c.a * (1.0 - (out * out * (3.0 - 2.0 * out)) as f32);
            // What this layer adds to reach the goal over those below it.
            let add = (goal - under) / (1.0 - under).max(0.001);
            under = goal;
            self.stroke_in(p, core + 2.0 * radius * out, Rgba { a: add, ..c }, t);
        }
    }

    /// A floating surface: shadow, fill, hairline.
    fn surface(&mut self, p: Option<Path>, fill: Rgba, edge: Rgba, s: f64) {
        let t = self.here().pre_translate(0.0, (3.0 * s) as f32);
        self.soft(&p, 0.0, 12.0 * s, BLACK.fade(0.14), t);
        self.stroke(&p, 1.5 * s, edge);
        self.fill(p, fill);
    }

    /// One line of text with its top left at `at`; `tint` may change the
    /// colour along the line (0..=1).
    fn text_tinted(&mut self, text: &str, f: Font, at: Pt, tint: &dyn Fn(f32) -> Rgba) {
        let Some(m) = self.text.mask(text, f) else {
            return;
        };
        let x0 = (at.x - self.origin.x).round() as i32 - m.left;
        let y0 = (at.y - self.origin.y).round() as i32;
        let (w, h) = (self.pixels.width() as i32, self.pixels.height() as i32);
        let span = (m.width as i32 - 2 * m.left).max(1) as f32;
        let tints: Vec<_> = (0..m.width)
            .map(|x| {
                let c = self.color(tint((x as f32 - m.left as f32) / span));
                [c.red(), c.green(), c.blue(), c.alpha()]
            })
            .collect();
        let data = self.pixels.data_mut();
        for (row, line) in m.coverage.chunks_exact(m.width).enumerate() {
            let y = y0 + row as i32;
            if !(0..h).contains(&y) {
                continue;
            }
            for (col, cover) in line.iter().enumerate() {
                let x = x0 + col as i32;
                if *cover == 0 || !(0..w).contains(&x) {
                    continue;
                }
                let i = (y as usize * w as usize + x as usize) * 4;
                let [r, g, b, a] = tints[col];
                let a = a * *cover as f32 / 255.0;
                // Source over, premultiplied.
                for (p, c) in data[i..i + 4].iter_mut().zip([r * a, g * a, b * a, a]) {
                    *p = (c * 255.0 + *p as f32 * (1.0 - a)).round().min(255.0) as u8;
                }
            }
        }
    }

    fn write(&mut self, text: &str, f: Font, at: Pt, c: Rgba) {
        self.text_tinted(text, f, at, &|_| c);
    }

    fn write_centered(&mut self, text: &str, f: Font, c: Pt, color: Rgba) {
        let at = pt(c.x - self.text.width(text, f) / 2.0, c.y - self.text.height(f) / 2.0);
        self.write(text, f, at, color);
    }

    /// The Freefall mark: the same small disc with an "F" on every drawn word.
    fn mark(&mut self, c: Pt, disc_color: Rgba, ink: Rgba, s: f64) {
        self.fill(disc(c, MARK / 2.0 * s), disc_color);
        self.write_centered("F", font(9.5, Weight::Bold, s), c, ink);
    }

    // -------------------------------------------------------- companion

    pub fn buddy(&mut self, b: &Buddy, t: f64, s: f64, p: &Palette) {
        for d in &b.pose.trail {
            self.fill(disc(d.at, d.size / 2.0 * s), p.canopy.fade(d.alpha as f32));
        }
        if let Some((at, k)) = b.ripple(t).filter(|_| !b.still) {
            let ring = disc(at, 13.0 * (0.4 + 1.2 * k) * s);
            self.stroke(&ring, 2.0 * s, p.canopy.fade((0.7 * (1.0 - k)) as f32));
        }
        let breath = b.breath(t);
        let c = b.center(s).offset(b.shake(t) * s, -1.5 * breath * s);
        if b.state == BuddyState::Listening {
            let k = b.pulse(t);
            self.stroke(&disc(c, 11.0 * (1.15 + 0.25 * k) * s), 1.6 * s, p.canopy.fade(0.55));
            if !b.still {
                self.stroke(&disc(c, 11.0 * (1.45 + 0.5 * k) * s), 1.2 * s, p.canopy.fade(0.25));
            }
        }
        if let Some(k) = b.burst(t) {
            let ring = disc(c, 11.0 * (0.6 + 1.6 * k) * s);
            self.stroke(&ring, 2.0 * s, p.landed.fade((0.6 * (1.0 - k)) as f32));
        }
        // From the Drop's own box to the screen: around its body's centre.
        let size = (s * b.pose.size * (1.0 + 0.035 * breath)) as f32;
        let place = self
            .here()
            .pre_translate(c.x as f32, c.y as f32)
            .pre_rotate(b.pose.tilt as f32)
            .pre_scale(size, size)
            .pre_translate(-16.0, -16.0);
        self.drop_shape(b.state, b.shimmer(t), place, s, p);
    }

    fn drop_shape(&mut self, state: BuddyState, shimmer: Option<f64>, place: Transform, s: f64, p: &Palette) {
        let shape = drop_path();
        let Some(body) = shape.clone() else { return };
        let (glow, radius, down) = p.glow(state);
        // The glow falls straight down, however the Drop is tilted.
        let below = place.post_translate(0.0, (down * s) as f32);
        self.soft(&shape, 0.0, radius * 1.6, glow, below);
        let fills = p.body(state);
        let blue_first = self.blue_first;
        let stops = |c: &[Rgba]| -> Vec<GradientStop> {
            let last = (c.len() - 1).max(1) as f32;
            let stop = |(i, c): (usize, &Rgba)| GradientStop::new(i as f32 / last, color(*c, blue_first));
            c.iter().enumerate().map(stop).collect()
        };
        let line = |a: (f32, f32), b: (f32, f32), stops| {
            LinearGradient::new(
                Point::from_xy(a.0, a.1),
                Point::from_xy(b.0, b.1),
                stops,
                SpreadMode::Pad,
                Transform::identity(),
            )
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.shader =
            line((3.0, 3.0), (25.0, 25.0), stops(&fills)).unwrap_or(Shader::SolidColor(self.color(fills[1])));
        self.pixels.fill_path(&body, &paint, FillRule::Winding, place, None);
        if let Some(k) = shimmer {
            // A slanted band of light sweeping over the body.
            let x = (-10.0 + 48.0 * k) as f32;
            let light = [WHITE.fade(0.0), WHITE.fade(0.8), p.sky.fade(0.5), p.sky.fade(0.0)];
            if let Some(band) = line((x - 7.0, 13.0), (x + 7.0, 19.0), stops(&light)) {
                paint.shader = band;
                self.pixels.fill_path(&body, &paint, FillRule::Winding, place, None);
            }
        }
        // The highlight: an ellipse of 9 by 6 at (12.5, 12.5), along the tip.
        let shine = tiny_skia::Rect::from_xywh(-4.5, -3.0, 9.0, 6.0).and_then(PathBuilder::from_oval);
        if let Some(shine) = shine {
            let t = place.pre_translate(12.5, 12.5).pre_rotate(-45.0);
            let light = self.paint(WHITE.fade(0.35));
            self.pixels.fill_path(&shine, &light, FillRule::Winding, t, None);
        }
        self.stroke_in(&shape, 1.6, WHITE.fade(0.95), place);
        let mut glyph = |points: &[Pt], w: f64| self.stroke_in(&path(points, false), w, WHITE, place);
        match state {
            BuddyState::Waiting | BuddyState::Paused => {
                glyph(&[pt(13.8, 13.6), pt(13.8, 18.4)], 2.2);
                glyph(&[pt(18.2, 13.6), pt(18.2, 18.4)], 2.2);
            }
            BuddyState::Error => {
                glyph(&[pt(16.0, 12.4), pt(16.0, 16.6)], 2.0);
                glyph(&[pt(16.0, 19.5), pt(16.0, 19.6)], 2.2);
            }
            BuddyState::Done => glyph(&[pt(12.8, 16.3), pt(15.2, 18.6), pt(19.4, 13.6)], 1.9),
            _ => {}
        }
    }

    pub fn pill(&mut self, l: &PillLook, p: &Palette) {
        let (r, s) = (l.rect, l.scale);
        self.surface(path(&rounded(&r, r.h), true), p.surface, p.hairline, s);
        let mid = r.center().y;
        self.fill(
            disc(pt(r.x + 13.0 * s, mid), 3.0 * s),
            p.dot(l.state).fade(l.dot as f32),
        );
        let at = pt(r.x + 23.0 * s, mid - self.text.height(l.font) / 2.0);
        self.text_tinted(&l.text, l.font, at, &|x| match l.shimmer {
            Some(k) => {
                // The light comes in before the word and leaves after it.
                let far = (x - (k as f32 * 1.5 - 0.25)).abs() / 0.25;
                p.ink.mix(p.sky, (1.0 - far).max(0.0))
            }
            None => p.ink,
        });
    }

    pub fn bubble(&mut self, l: &BubbleLook, p: &Palette) {
        let (r, s) = (l.rect, l.scale);
        let tail = 8.0 * s;
        let body = rect(if l.tail_left { r.x + tail } else { r.x }, r.y, r.w - tail, r.h);
        // One outline, so the hairline does not cut the tail off.
        let mut points = rounded(&body, 14.0 * s);
        points.pop();
        let y = r.y + l.tail_y;
        let (edge, tip) = if l.tail_left {
            (body.x, r.x)
        } else {
            (body.right(), r.right())
        };
        let mut tail_points = vec![pt(edge, y - 5.0 * s), pt(tip, y), pt(edge, y + 5.0 * s)];
        // `rounded` goes clockwise: down the right side, up the left one.
        let at = if l.tail_left {
            tail_points.reverse();
            // Before the last corner, the top left one.
            points.len() - 8
        } else {
            points.iter().position(|q| q.y >= y).unwrap_or(points.len())
        };
        points.splice(at..at, tail_points);
        self.surface(path(&points, true), p.surface, p.hairline, s);
        let mut left = l.shown;
        for (i, line) in l.lines.iter().enumerate() {
            let shown: String = line.chars().take(left).collect();
            left = left.saturating_sub(line.chars().count());
            let at = pt(body.x + 12.0 * s, r.y + 9.0 * s + i as f64 * l.line_height);
            self.write(&shown, l.font, at, p.ink);
        }
    }

    // --------------------------------------------------------- drawings

    pub fn drawing(&mut self, i: &Item, t: f64, still: bool, p: &Palette) {
        let k = i.progress(t, still);
        let (s, c, w) = (i.scale, i.color, i.width);
        match &i.body {
            Body::Path {
                line,
                closed,
                fill,
                head,
            } => {
                let whole = k >= 1.0;
                let shape = path(&trim(line, k), *closed && whole);
                if i.spec.shape == Shape::Marker {
                    self.stroke(&shape, w, c.fade(0.38));
                } else {
                    // A glow, a dark halo for light backgrounds, then the ink.
                    let here = self.here();
                    self.soft(&shape, w, 9.0 * s, c.fade(0.5), here);
                    self.stroke(&shape, w + 2.5 * s, BLACK.fade(0.28));
                    if *fill && whole {
                        self.fill(shape.clone(), c.fade(0.08));
                    }
                    self.stroke(&shape, w, c);
                }
                if let Some(h) = head.as_ref().filter(|_| k > 0.8) {
                    let tip = path(h, true);
                    let shown = ((k - 0.8) / 0.2) as f32;
                    self.stroke(&tip, 2.5 * s, BLACK.fade(0.28 * shown));
                    self.fill(tip, c.fade(shown));
                }
            }
            Body::Badge => {
                // A small pop: 0.6, 1.08, 1.
                let pop = if k < 0.7 {
                    0.6 + 0.48 * k / 0.7
                } else {
                    1.08 - 0.08 * (k - 0.7) / 0.3
                };
                let circle = disc(i.anchor, BADGE / 2.0 * pop * s);
                let below = self.here().pre_translate(0.0, (2.0 * s) as f32);
                self.soft(&circle, 0.0, 7.0 * s, BLACK.fade(0.3), below);
                self.fill(circle.clone(), c);
                self.stroke(&circle, 2.0 * s, WHITE);
                let n = font(13.0 * pop, Weight::Bold, s);
                self.write_centered(&i.spec.step.to_string(), n, i.anchor, c.text_on());
            }
            Body::Pill => {}
            Body::Text { font, height } => {
                let a = i.anchor;
                self.mark(a.offset(MARK / 2.0 * s, 0.0), c, c.text_on(), s);
                let at = pt(a.x + MARK_SPAN * s, a.y - height / 2.0);
                // A dark halo: the text may lie on anything.
                let r = 1.2 * s;
                for (dx, dy) in [
                    (-r, 0.0),
                    (r, 0.0),
                    (0.0, -r),
                    (0.0, r),
                    (-r, -r),
                    (r, r),
                    (-r, r),
                    (r, -r),
                ] {
                    self.write(&i.spec.text, *font, at.offset(dx, dy), BLACK.fade(0.22));
                }
                self.write(&i.spec.text, *font, at, c);
            }
            Body::Card { card, connector } => {
                if let Some((a, b)) = connector {
                    self.connector(*a, *b, c.fade(0.8), s);
                }
                self.card(card, c, s, p);
            }
        }
        if let Some(l) = i.label.as_ref() {
            let shown = match i.body {
                Body::Pill => 1.0,
                _ => ((k - 0.6) / 0.4).clamp(0.0, 1.0),
            };
            if shown > 0.0 {
                self.label(l, c, shown as f32, s);
            }
        }
    }

    fn label(&mut self, l: &Label, c: Rgba, shown: f32, s: f64) {
        let r = l.rect;
        let ink = c.text_on();
        let shape = path(&rounded(&r, 11.0 * s), true);
        let below = self.here().pre_translate(0.0, (2.0 * s) as f32);
        self.soft(&shape, 0.0, 7.0 * s, BLACK.fade(0.25 * shown), below);
        self.stroke(&shape, 2.0 * s, ink.fade(0.85 * shown));
        // Solid under a see-through colour too, so the words stay readable.
        self.fill(shape, Rgba { a: shown, ..c });
        let first = l.line_height / 2.0;
        let top = r.center().y - l.line_height * l.lines.len() as f64 / 2.0;
        let mark = pt(r.x + (8.0 + MARK / 2.0) * s, top + first);
        self.mark(mark, ink.fade(shown), Rgba { a: shown, ..c }, s);
        for (i, line) in l.lines.iter().enumerate() {
            let at = pt(r.x + (10.0 + MARK_SPAN) * s, top + i as f64 * l.line_height);
            self.write(line, l.font, at, ink.fade(shown));
        }
    }

    /// A thin dashed line from a card to what it is about.
    fn connector(&mut self, a: Pt, b: Pt, c: Rgba, s: f64) {
        let pen = Stroke {
            width: (1.5 * s) as f32,
            line_cap: LineCap::Round,
            dash: StrokeDash::new(vec![(4.0 * s) as f32; 2], 0.0),
            ..Stroke::default()
        };
        let (paint, t) = (self.paint(c), self.here());
        if let Some(p) = path(&[a, b], false) {
            self.pixels.stroke_path(&p, &paint, &pen, t, None);
        }
        self.fill(disc(b, 3.0 * s), c);
    }

    fn card(&mut self, k: &Card, accent: Rgba, s: f64, p: &Palette) {
        let r = k.rect;
        let radius = if k.answer { 14.0 } else { 10.0 };
        self.surface(path(&rounded(&r, radius * s), true), p.surface, p.hairline, s);
        let at = |q: Pt| q.offset(r.x, r.y);
        // The header: a little Drop and the name.
        let size = (0.55 * s) as f32;
        let place = self
            .here()
            .pre_translate((r.x + 12.0 * s) as f32, (r.y + 9.0 * s) as f32)
            .pre_scale(size, size);
        if let Some(d) = drop_path() {
            let paint = self.paint(accent);
            self.pixels.fill_path(&d, &paint, FillRule::Winding, place, None);
        }
        let caption = font(11.0, Weight::Semibold, s);
        let y = 17.0 * s - self.text.height(caption) / 2.0;
        self.write("Freefall", caption, at(pt(30.0 * s, y)), p.ink2);
        if !k.answer {
            let bar = rect(r.x + 4.0 * s, r.y + 8.0 * s, 3.0 * s, r.h - 16.0 * s);
            self.fill(path(&rounded(&bar, 1.5 * s), true), accent);
        }
        for panel in &k.panels {
            let q = panel.offset(r.x, r.y);
            self.fill(path(&rounded(&q, 6.0 * s), true), p.sunken);
        }
        for y in &k.rules {
            let (a, b) = (at(pt(14.0 * s, *y)), at(pt(r.w - 14.0 * s, *y)));
            self.stroke(&path(&[a, b], false), s, p.hairline);
        }
        for d in &k.dots {
            self.fill(disc(at(*d), 2.5 * s), accent);
        }
        for (c, n) in &k.numbers {
            self.fill(disc(at(*c), 9.0 * s), accent);
            self.write_centered(&n.to_string(), font(10.5, Weight::Bold, s), at(*c), accent.text_on());
        }
        for run in &k.runs {
            self.write(&run.text, run.font, at(run.at), p.ink);
        }
    }
}

/// What the companion's window has to show: the Drop with its glow and
/// rings, the trail behind it and the ripple where it landed.
pub fn buddy_bounds(b: &Buddy, t: f64, s: f64) -> Rect {
    let mut r = Rect::around(b.pose.tip.offset(TIP_TO_CENTER * s, TIP_TO_CENTER * s), 44.0 * s);
    for d in &b.pose.trail {
        r = r.union(&Rect::around(d.at, 5.0 * s));
    }
    if let Some((at, _)) = b.ripple(t) {
        r = r.union(&Rect::around(at, 24.0 * s));
    }
    r.outward()
}

/// Room for the shadow around a pill or bubble.
pub fn with_shadow(r: &Rect, s: f64) -> Rect {
    r.grow(18.0 * s, 18.0 * s).outward()
}
