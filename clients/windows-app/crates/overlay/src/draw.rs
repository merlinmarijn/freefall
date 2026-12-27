//! One `point` or drawing line: read by the brain's parser, placed on the
//! desktop, laid out and given a lifetime. Pure (text is measured through a
//! trait). References: `DrawGeometry.swift`, `DrawLayer.swift`, `ClientSession.show`.

use std::collections::BTreeMap;

use freefall_client_core::plan::Mapping;
use freefall_lines::commands::{Command, Elements, Parsed, parse_line};
use freefall_lines::draw::{base_verb, tokens};
use serde_json::{Value, json};

use crate::card::{self, Card};
use crate::geometry::{
    Pt, Rect, Screen, arrow_control, arrow_head, arrow_to, bounding, curve, edge_point, ellipse, ink_seconds, length,
    pt, rect, rounded, screen_at, smooth, trim,
};
use crate::text::{Font, Measure, Weight, font, widest, wrap};
use crate::theme::{LIGHT, Rgba, draw_color};

/// Seconds a drawing stays before it fades, unless kept.
pub const LIFE: f64 = 6.0;
pub const FADE_IN: f64 = 0.15;
pub const FADE_OUT: f64 = 0.8;
/// The disc with an "F" that starts every drawn word, so none passes for the
/// system's or another app's, and its width with the gap after it.
pub const MARK: f64 = 14.0;
pub const MARK_SPAN: f64 = 18.0;
pub const BADGE: f64 = 26.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Box,
    Circle,
    Ellipse,
    Line,
    Arrow,
    Stroke,
    Step,
    Label,
    Text,
    Card,
    Pen,
    Marker,
    Answer,
}

/// Where a drawing goes, in global pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub rect: Rect,
    /// Line and arrow ends, stroke and ink points.
    pub points: Vec<Pt>,
    /// Where text, badges and cards attach.
    pub anchor: Pt,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub shape: Shape,
    /// None: an answer without a target.
    pub place: Option<Place>,
    pub on_element: bool,
    pub step: i64,
    pub text: String,
    pub id: Option<String>,
    pub color: Option<Rgba>,
    pub keep: bool,
    pub width: Option<f64>,
    pub speed: Option<f64>,
    pub straight: bool,
}

impl Spec {
    /// A shape in Freefall's colour that fades like any other.
    pub fn plain(shape: Shape, place: Place, text: &str) -> Spec {
        Spec {
            shape,
            place: Some(place),
            on_element: false,
            step: 0,
            text: text.into(),
            id: None,
            color: None,
            keep: false,
            width: None,
            speed: None,
            straight: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Point {
        at: Pt,
        label: String,
        element: Option<Rect>,
    },
    Clear,
    EraseId(String),
    EraseRect(Rect),
    Draw(Box<Spec>),
}

/// A frame rectangle `[x, y, w, h]` in global pixels.
pub fn frame_rect(m: &Mapping, r: [f64; 4]) -> Rect {
    let sx = m.region[2] / m.frame[0].max(1) as f64;
    let sy = m.region[3] / m.frame[1].max(1) as f64;
    rect(m.region[0] + r[0] * sx, m.region[1] + r[1] * sy, r[2] * sx, r[3] * sy)
}

/// The N of the line's `#N`. A colour is written `color=#...`, so only a
/// token of its own counts.
fn element_number(line: &str) -> Option<i64> {
    tokens(line)
        .ok()?
        .iter()
        .take_while(|t| !t.starts_with(['"', '\'']))
        .find_map(|t| t.strip_prefix('#')?.parse().ok())
}

/// Read and place one line. Err is the protocol's client error.
pub fn read(line: &str, m: &Mapping, element: Option<[f64; 4]>, screens: &[Screen]) -> Result<Line, String> {
    let bad = |why: &str| format!("bad_command: {why}");
    let number = element_number(line.trim());
    if number.is_some() && element.is_none() {
        return Err("stale_target".into());
    }
    // The parser checks #N against the turn's table. The caller already
    // looked the element up, so its table here has that one element.
    let table = Elements {
        table: json!(0),
        items: number.map(|n| (n, json!({}))).into_iter().collect::<BTreeMap<_, _>>(),
    };
    let (w, h) = (m.frame[0] as i64, m.frame[1] as i64);
    let c = match parse_line(line, Some(w), Some(h), 0, Some(&table), true) {
        Some(Parsed::Command(c)) => c,
        Some(Parsed::Rejected(r)) => return Err(bad(&r.reason)),
        None => return Err(bad("not a drawing line")),
    };
    let el = element.filter(|_| number.is_some()).map(|r| frame_rect(m, r));
    let word = |k: &str| c.args.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let verb = base_verb(&c.verb);
    let shape = match verb {
        "point_at" => {
            return Ok(Line::Point {
                at: global(m, c.int("x"), c.int("y")),
                label: word("label"),
                element: None,
            });
        }
        "el_point" => {
            let r = el.ok_or("stale_target")?;
            return Ok(Line::Point {
                at: r.center(),
                label: word("label"),
                element: Some(r),
            });
        }
        "clear" => return Ok(Line::Clear),
        "erase" if c.args.contains_key("id") => return Ok(Line::EraseId(word("id"))),
        "erase" => return Ok(Line::EraseRect(box_rect(m, &c))),
        "box" | "highlight" => Shape::Box,
        "circle" => Shape::Circle,
        "ellipse" => Shape::Ellipse,
        "line" => Shape::Line,
        "arrow" => Shape::Arrow,
        "stroke" => Shape::Stroke,
        "step" => Shape::Step,
        "label" => Shape::Label,
        "text" => Shape::Text,
        "card" => Shape::Card,
        "pen" => Shape::Pen,
        "marker" => Shape::Marker,
        "answer" => Shape::Answer,
        _ => return Err(bad("not a drawing line")),
    };
    let place = match el {
        Some(r) => Some(place_on(shape, r, screens)),
        None => place_at(shape, m, &c),
    };
    let text = if c.args.contains_key("text") {
        word("text")
    } else {
        word("label")
    };
    let number_of = |k: &str| c.args.get(k).and_then(Value::as_i64).map(|v| v as f64);
    let yes = |k: &str| c.args.get(k) == Some(&Value::Bool(true));
    Ok(Line::Draw(Box::new(Spec {
        shape,
        place,
        on_element: el.is_some(),
        step: c.int("n"),
        text,
        id: c.args.get("id").and_then(Value::as_str).map(str::to_string),
        color: draw_color(&word("color")),
        keep: yes("keep"),
        width: number_of("width"),
        speed: number_of("speed"),
        straight: yes("straight"),
    })))
}

/// The centre of a frame pixel (`Mapping::to_global`; the parser has already
/// checked that it is inside the frame).
fn global(m: &Mapping, x: i64, y: i64) -> Pt {
    let r = frame_rect(m, [x as f64 + 0.5, y as f64 + 0.5, 0.0, 0.0]);
    pt(r.x, r.y)
}

fn box_rect(m: &Mapping, c: &Command) -> Rect {
    frame_rect(m, ["x", "y", "w", "h"].map(|k| c.int(k) as f64))
}

/// Pairs of numbers under `key`: `pts` or `moves`.
fn pairs(c: &Command, key: &str) -> Vec<(i64, i64)> {
    let list = c.args.get(key).and_then(Value::as_array).into_iter().flatten();
    list.filter_map(|p| Some((p.get(0)?.as_i64()?, p.get(1)?.as_i64()?)))
        .collect()
}

fn along(points: Vec<Pt>) -> Place {
    let r = bounding(&points);
    Place {
        rect: r,
        anchor: points.first().copied().unwrap_or(r.center()),
        points,
    }
}

fn area(r: Rect) -> Place {
    Place {
        rect: r,
        points: vec![],
        anchor: pt(r.center().x, r.bottom()),
    }
}

/// A coordinate line. None: an answer that names no place.
fn place_at(shape: Shape, m: &Mapping, c: &Command) -> Option<Place> {
    let at = |x: &str, y: &str| global(m, c.int(x), c.int(y));
    Some(match shape {
        Shape::Box | Shape::Ellipse => area(box_rect(m, c)),
        Shape::Circle => {
            let r = c.int("r") as f64 * m.region[2] / m.frame[0].max(1) as f64;
            area(Rect::around(at("x", "y"), r))
        }
        Shape::Line | Shape::Arrow => along(vec![at("x1", "y1"), at("x2", "y2")]),
        Shape::Stroke => along(pairs(c, "pts").into_iter().map(|(x, y)| global(m, x, y)).collect()),
        Shape::Pen | Shape::Marker => {
            let (mut x, mut y) = (c.int("x"), c.int("y"));
            let mut points = vec![global(m, x, y)];
            for (dx, dy) in pairs(c, "moves") {
                (x, y) = (x + dx, y + dy);
                points.push(global(m, x, y));
            }
            along(points)
        }
        Shape::Answer if !c.args.contains_key("x") => return None,
        Shape::Step | Shape::Label | Shape::Text | Shape::Card | Shape::Answer => {
            let p = at("x", "y");
            Place {
                rect: Rect::around(p, 13.0),
                points: vec![],
                anchor: p,
            }
        }
    })
}

fn place_on(shape: Shape, el: Rect, screens: &[Screen]) -> Place {
    let c = el.center();
    let screen = screen_at(screens, c);
    let s = screen.scale;
    let at = |r: Rect, anchor: Pt| Place {
        rect: r,
        points: vec![],
        anchor,
    };
    match shape {
        Shape::Ellipse => area(el.grow(10.0 * s, 8.0 * s)),
        Shape::Circle => area(Rect::around(c, el.w.hypot(el.h) / 2.0 + 4.0 * s)),
        Shape::Arrow => {
            let (a, b) = arrow_to(&el, &screen.bounds, s);
            along(vec![a, b])
        }
        Shape::Step => {
            // Pinned to the left edge, like a number in the margin.
            let p = pt(el.x - 4.0 * s, c.y);
            at(Rect::around(p, BADGE / 2.0 * s), p)
        }
        Shape::Label => at(el, pt(c.x, el.bottom() + 6.0 * s)),
        Shape::Card | Shape::Answer => at(el, pt(el.right() + 12.0 * s, el.y)),
        _ => area(el.grow(4.0 * s, 4.0 * s)),
    }
}

/// A label pill with its lines.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub rect: Rect,
    pub lines: Vec<String>,
    pub font: Font,
    pub line_height: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// `line` is what the pen draws; a closed one ends where it starts.
    Path {
        line: Vec<Pt>,
        closed: bool,
        fill: bool,
        head: Option<[Pt; 3]>,
    },
    Badge,
    /// The label pill alone.
    Pill,
    Text {
        font: Font,
        height: f64,
    },
    Card {
        card: Card,
        /// From the card to what it is about.
        connector: Option<(Pt, Pt)>,
    },
}

/// A drawing laid out: nothing about it changes but its clock.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Names what is painted, for the window that shows it.
    pub key: u64,
    pub spec: Spec,
    pub body: Body,
    pub label: Option<Label>,
    pub color: Rgba,
    /// Pixels.
    pub width: f64,
    pub scale: f64,
    pub anchor: Pt,
    /// What the shape itself covers: the eraser and the password check use it.
    pub covers: Rect,
    /// Everything that is painted, glow and shadows included.
    pub paint: Rect,
    pub start: f64,
    pub draw_time: f64,
}

fn label_at(m: &dyn Measure, text: &str, scale: f64) -> Label {
    let f = font(12.5, Weight::Semibold, scale);
    let lines = wrap(m, text, f, 280.0 * scale);
    let line_height = m.height(f);
    Label {
        rect: rect(
            0.0,
            0.0,
            widest(m, &lines, f) + (20.0 + MARK_SPAN) * scale,
            (line_height * lines.len() as f64 + 8.0 * scale).max(22.0 * scale),
        ),
        lines,
        font: f,
        line_height,
    }
}

/// The top left of a shape's label: beside the shape when there is room on
/// the display, else under it, else over it. Beside covers the least of the
/// app: lists and forms run down, not across.
fn label_spot(shape: Shape, place: &Place, size: Rect, screen: &Screen) -> Pt {
    let (s, b) = (screen.scale, screen.bounds);
    let (a, r) = (place.anchor, place.rect);
    let gap = 8.0 * s;
    match shape {
        Shape::Arrow | Shape::Line => {
            // At the tail, away from the head.
            let end = place.points.last().copied().unwrap_or(a);
            let y = if a.y <= end.y { a.y - size.h - gap } else { a.y + gap };
            pt(a.x - size.w / 2.0, y)
        }
        Shape::Step => {
            // In the margin left of the badge, else right of it.
            let beside = (BADGE / 2.0 + 6.0) * s;
            let left = a.x - beside - size.w;
            let x = if left >= b.x + gap { left } else { a.x + beside };
            pt(x, a.y - size.h / 2.0)
        }
        Shape::Label => pt(a.x - size.w / 2.0, a.y),
        _ => {
            let side = r.right() + 10.0 * s;
            if side + size.w <= b.right() - gap {
                return pt(side, r.center().y - size.h / 2.0);
            }
            let below = r.bottom() + gap;
            let y = if below + size.h + gap > b.bottom() {
                r.y - size.h - gap
            } else {
                below
            };
            pt(r.center().x - size.w / 2.0, y)
        }
    }
}

/// Lay a drawing out. `pointer` picks the display of an answer without a place.
pub fn layout(spec: Spec, screens: &[Screen], pointer: Pt, m: &dyn Measure, key: u64) -> Item {
    let near = spec.place.as_ref().map_or(pointer, |p| match p.points.first() {
        Some(first) => *first,
        None => p.rect.center(),
    });
    let screen = screen_at(screens, near);
    let s = screen.scale;
    let place = spec.place.clone().unwrap_or(Place {
        rect: Rect::default(),
        points: vec![],
        anchor: pointer,
    });
    let color = spec.color.unwrap_or(LIGHT.canopy);
    let width = s * spec.width.unwrap_or(match spec.shape {
        Shape::Marker => 16.0,
        Shape::Arrow | Shape::Stroke | Shape::Pen => 3.5,
        _ => 3.0,
    });
    let path = |line, closed, fill| Body::Path {
        line,
        closed,
        fill,
        head: None,
    };
    let r = place.rect;
    let body = match spec.shape {
        Shape::Box => {
            let k = (8.0 * s).min(r.w.min(r.h) / 3.0);
            path(rounded(&r, k), true, true)
        }
        Shape::Circle | Shape::Ellipse => path(ellipse(&r), true, false),
        Shape::Line => path(place.points.clone(), false, false),
        Shape::Arrow => {
            let (a, b) = (place.points[0], place.points[1]);
            let control = arrow_control(a, b, spec.straight, s);
            let size = 11.0 * s + width * 1.6;
            let line = curve(a, control, b);
            // The line ends inside the head: its round end would blunt the tip.
            let end = 1.0 - (size * 0.6 / length(&line).max(1.0)).min(0.9);
            Body::Path {
                line: trim(&line, end),
                closed: false,
                fill: false,
                head: Some(arrow_head(control.unwrap_or(a), b, size)),
            }
        }
        Shape::Stroke | Shape::Pen | Shape::Marker => path(smooth(&place.points), false, false),
        Shape::Step => Body::Badge,
        Shape::Label => Body::Pill,
        Shape::Text => {
            let f = font(15.0, Weight::Semibold, s);
            Body::Text {
                font: f,
                height: m.height(f),
            }
        }
        Shape::Card | Shape::Answer => {
            let target = spec.place.as_ref().map(|p| {
                if spec.on_element {
                    p.rect
                } else {
                    Rect::around(p.anchor, 0.0)
                }
            });
            let card = if spec.shape == Shape::Answer {
                card::answer(m, &spec.text, target, &screen)
            } else {
                card::note(m, &spec.text, target.unwrap_or_default(), &screen)
            };
            let connector = target.and_then(|t| {
                let from = edge_point(&card.rect, t.center());
                let to = edge_point(&t.grow(4.0 * s, 4.0 * s), from);
                (from.distance(to) > 12.0 * s).then_some((from, to))
            });
            Body::Card { card, connector }
        }
    };
    let labelled = !matches!(spec.shape, Shape::Text | Shape::Card | Shape::Answer) && !spec.text.is_empty();
    let label = labelled.then(|| {
        let mut l = label_at(m, &spec.text, s);
        let at = label_spot(spec.shape, &place, l.rect, &screen);
        l.rect = l.rect.offset(at.x, at.y).inside(&screen.bounds);
        l
    });

    // What it covers, and what is painted around that.
    let covers = match &body {
        Body::Path { line, head, .. } => {
            let mut b = bounding(line);
            if let Some(h) = head {
                b = b.union(&bounding(h));
            }
            b.grow(width / 2.0, width / 2.0)
        }
        Body::Badge => Rect::around(place.anchor, BADGE / 2.0 * s),
        Body::Pill => label.as_ref().map_or(Rect::default(), |l| l.rect),
        Body::Text { font, height } => rect(
            place.anchor.x,
            place.anchor.y - height / 2.0,
            m.width(&spec.text, *font) + MARK_SPAN * s,
            *height,
        ),
        Body::Card { card, .. } => card.rect,
    };
    let mut paint = covers;
    if let Some(l) = &label {
        paint = paint.union(&l.rect);
    }
    if let Body::Card {
        connector: Some((a, b)),
        ..
    } = &body
    {
        paint = paint.union(&bounding(&[*a, *b]));
    }
    let draw_time = match spec.shape {
        Shape::Pen | Shape::Marker | Shape::Stroke => {
            let speed = spec.speed.unwrap_or(match spec.shape {
                Shape::Marker => 900.0,
                Shape::Stroke => 1400.0,
                _ => 700.0,
            });
            ink_seconds(&place.points, speed * s)
        }
        _ => 0.45,
    };
    Item {
        key,
        body,
        label,
        color,
        width,
        scale: s,
        anchor: place.anchor,
        covers,
        paint: paint.grow(24.0 * s, 24.0 * s).outward(),
        start: 0.0,
        draw_time,
        spec,
    }
}

impl Item {
    /// Stays until erased or cleared. An answer always does: it is there to
    /// be read.
    pub fn kept(&self) -> bool {
        self.spec.keep || self.spec.shape == Shape::Answer
    }
    pub fn is_ink(&self) -> bool {
        matches!(self.spec.shape, Shape::Pen | Shape::Marker)
    }
    /// The points the companion follows while it writes.
    pub fn ink_points(&self) -> &[Pt] {
        self.spec.place.as_ref().map_or(&[], |p| &p.points)
    }
    /// When it starts fading.
    pub fn until(&self) -> f64 {
        if self.kept() {
            f64::INFINITY
        } else {
            self.start + self.draw_time + LIFE
        }
    }
    pub fn gone(&self, t: f64) -> bool {
        t > self.until() + FADE_OUT
    }
    /// 0..=1: fades in, holds, fades out. Without animation it is there or not.
    pub fn opacity(&self, t: f64, still: bool) -> f64 {
        if still {
            return f64::from(t >= self.start && t < self.until());
        }
        let fade_in = ((t - self.start) / FADE_IN).clamp(0.0, 1.0);
        let fade_out = ((self.until() + FADE_OUT - t) / FADE_OUT).clamp(0.0, 1.0);
        fade_in * fade_out
    }
    /// 0..=1 of the stroke drawn so far.
    pub fn progress(&self, t: f64, still: bool) -> f64 {
        if still {
            return 1.0;
        }
        let u = ((t - self.start) / self.draw_time).clamp(0.0, 1.0);
        if matches!(self.spec.shape, Shape::Pen | Shape::Marker | Shape::Stroke) {
            u
        } else {
            1.0 - (1.0 - u).powi(3)
        }
    }
    /// When it next looks different from now: now while it is drawn or
    /// fades, else the moment it starts to fade. None: never.
    pub fn next_change(&self, t: f64) -> Option<f64> {
        let drawn = self.start + self.draw_time.max(FADE_IN);
        if t < self.start {
            Some(self.start)
        } else if t <= drawn || t >= self.until() {
            Some(t)
        } else {
            Some(self.until()).filter(|u| u.is_finite())
        }
    }
    /// Would it cover part of a password field? The whole bounds of a shape
    /// count, as on the Mac, so a box around a field counts too. So does
    /// what is written: a label or card lies beside its shape.
    pub fn covers_any(&self, fields: &[Rect]) -> bool {
        let place = self.spec.place.as_ref().map(|p| match self.spec.shape {
            Shape::Step | Shape::Label | Shape::Text | Shape::Card | Shape::Answer => {
                Rect::around(p.anchor, 14.0 * self.scale).union(&p.rect)
            }
            _ => p.rect.grow(4.0 * self.scale, 4.0 * self.scale),
        });
        let label = self.label.as_ref().map(|l| l.rect);
        let parts = [Some(self.covers), place, label];
        fields.iter().any(|f| parts.iter().flatten().any(|r| r.intersects(f)))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::geometry::tests::{two_screens, within};
    use crate::text::tests::Fake;

    /// The left display (4K, origin -3840,-200) shown at half size.
    pub const MAP: Mapping = Mapping {
        region: [-3840.0, -200.0, 3840.0, 2160.0],
        frame: [1920, 1080],
    };

    pub fn spec(line: &str) -> Spec {
        match read(line, &MAP, None, &two_screens()).unwrap() {
            Line::Draw(s) => *s,
            other => panic!("{other:?}"),
        }
    }

    pub fn item(line: &str) -> Item {
        layout(spec(line), &two_screens(), pt(10.0, 10.0), &Fake, 1)
    }

    fn on(line: &str, el: [f64; 4]) -> Item {
        let Line::Draw(s) = read(line, &MAP, Some(el), &two_screens()).unwrap() else {
            panic!()
        };
        layout(*s, &two_screens(), pt(10.0, 10.0), &Fake, 1)
    }

    #[test]
    fn frame_pixels_become_global_pixels() {
        assert_eq!(
            spec("box 100 50 20 10").place.unwrap().rect,
            rect(-3640.0, -100.0, 40.0, 20.0)
        );
        assert_eq!(
            spec("circle 100 50 10").place.unwrap().rect,
            rect(-3659.0, -119.0, 40.0, 40.0)
        );
        let pen = spec("pen 10 10 5 0 0 5").place.unwrap().points;
        assert_eq!(pen, [pt(-3819.0, -179.0), pt(-3809.0, -179.0), pt(-3809.0, -169.0)]);
        // The same point as the core's mapping.
        let (x, y) = MAP.to_global(10, 10).unwrap();
        assert_eq!(pen[0], pt(x, y));
        assert_eq!(
            read("erase 0 0 10 10", &MAP, None, &two_screens()),
            Ok(Line::EraseRect(rect(-3840.0, -200.0, 20.0, 20.0)))
        );
    }

    #[test]
    fn every_shape_of_the_protocol_is_read_and_laid_out() {
        for line in [
            "box 10 10 50 20 \"Save\"",
            "highlight 10 10 50 20",
            "circle 50 50 20 \"here\"",
            "ellipse 10 10 50 20 \"here\"",
            "line 1 1 90 90",
            "arrow 1 1 90 90 \"go\"",
            "arrow 1 1 90 90 straight",
            "stroke 1 1 90 90 20 40 speed=slow",
            "step 3 40 40 \"Open\"",
            "label 40 40 \"Hi\"",
            "text 40 40 \"Hi\"",
            "card 40 40 \"Hi\\nthere\"",
            "pen 10 10 5 5 5 -5",
            "marker 10 10 50 0 width=20",
            "answer \"# Title\\n- one\"",
            "answer 40 40 \"text\"",
        ] {
            let i = item(line);
            assert_eq!(i.scale, if line.starts_with("answer \"") { 1.0 } else { 1.5 }, "{line}");
            assert!(i.paint.w > 0.0 && i.paint.union(&i.covers) == i.paint, "{line}");
            assert_eq!(i.kept(), line.starts_with("answer"), "{line}");
        }
        for verb in [
            "box",
            "highlight",
            "circle",
            "ellipse",
            "arrow",
            "label",
            "card",
            "answer",
        ] {
            let i = on(
                &format!("{verb} #12 \"Save\" @a green keep"),
                [100.0, 100.0, 40.0, 10.0],
            );
            assert!(i.spec.on_element && i.kept() && i.spec.id.as_deref() == Some("a"));
        }
        let step = on("step 2 #12", [100.0, 100.0, 40.0, 10.0]);
        assert_eq!((step.spec.step, step.anchor), (2, pt(-3646.0, 10.0)));
    }

    #[test]
    fn options_change_colour_width_and_pace() {
        let i = item("line 0 0 100 0 color=#ff000080 width=10");
        assert!(i.color.r == 1.0 && (i.color.a - 0.5).abs() < 0.01 && i.width == 15.0);
        let slow = item("pen 0 0 100 0 speed=100");
        let fast = item("pen 0 0 100 0 speed=400");
        // 200 px at 100 points (150 px) a second.
        assert!((slow.draw_time - 200.0 / 150.0).abs() < 1e-9 && slow.draw_time > fast.draw_time);
    }

    #[test]
    fn errors_are_the_protocols() {
        let err = |l: &str| read(l, &MAP, None, &two_screens()).unwrap_err();
        assert_eq!(err("box #3"), "stale_target");
        assert_eq!(err("point #3"), "stale_target");
        for l in [
            "box 1 2 3",
            "circle 5000 5 5",
            "click 5 5",
            "hello",
            "",
            "label 5 5 \"Enter your password\"",
            "point 5000 5",
        ] {
            assert!(err(l).starts_with("bad_command: "), "{l}: {}", err(l));
        }
    }

    #[test]
    fn a_point_carries_its_label_and_element() {
        let s = two_screens();
        let at = pt(-3819.0, -179.0);
        assert_eq!(
            read("point 10 10 \"Here\"", &MAP, None, &s),
            Ok(Line::Point {
                at,
                label: "Here".into(),
                element: None
            })
        );
        // A caller may pass an element with a line that names none.
        let r = Some([0.0, 0.0, 9.0, 9.0]);
        assert!(matches!(read("point 10 10", &MAP, r, &s), Ok(Line::Point { at: p, element: None, .. }) if p == at));
        assert_eq!(
            read("point #7", &MAP, Some([0.0, 0.0, 10.0, 10.0]), &s),
            Ok(Line::Point {
                at: pt(-3830.0, -190.0),
                label: String::new(),
                element: Some(rect(-3840.0, -200.0, 20.0, 20.0)),
            })
        );
    }

    #[test]
    fn labels_sit_beside_their_shape_and_stay_on_the_display() {
        let i = item("box 100 100 50 20 \"Save\"");
        let l = i.label.unwrap().rect;
        assert_eq!(l.x, i.spec.place.unwrap().rect.right() + 15.0);
        // No room on the right: under it. None there either: over it.
        let i = item("box 1800 100 119 20 \"Save this one\"");
        assert!(i.label.unwrap().rect.y > i.spec.place.unwrap().rect.bottom());
        let i = item("box 1800 1050 119 29 \"Save this one\"");
        assert!(i.label.unwrap().rect.bottom() < i.spec.place.unwrap().rect.y);
        let screen = two_screens()[1].bounds;
        for l in ["label 0 1079 \"A longer label\"", "arrow 5 0 100 100 \"tail\""] {
            let r = item(l).label.unwrap().rect;
            assert!(within(&screen, &r), "{l} {r:?}");
        }
    }

    #[test]
    fn password_fields_are_not_covered_by_shapes_or_their_words() {
        let field = |r: [f64; 4]| [frame_rect(&MAP, r)];
        let i = item("box 100 100 200 100");
        assert!(
            i.covers_any(&field([150.0, 120.0, 50.0, 10.0])),
            "a box around the field"
        );
        assert!(!i.covers_any(&field([400.0, 120.0, 50.0, 10.0])));
        assert!(!i.covers_any(&[]));
        // The box is clear of the field; its label is not.
        let i = item("box 100 100 20 20 \"a long label here\"");
        assert!(i.covers_any(&field([140.0, 100.0, 50.0, 20.0])));
        let i = item("card 100 100 \"Some words on a card\"");
        assert!(i.covers_any(&field([130.0, 105.0, 50.0, 20.0])));
    }

    #[test]
    fn a_drawing_is_drawn_held_and_faded() {
        let mut i = item("line 0 0 100 100");
        i.start = 100.0;
        assert_eq!(i.until(), 106.45);
        assert_eq!((i.opacity(100.0, false), i.progress(100.0, false)), (0.0, 0.0));
        assert_eq!((i.opacity(103.0, false), i.progress(103.0, false)), (1.0, 1.0));
        assert!((i.opacity(106.85, false) - 0.5).abs() < 1e-9);
        assert!(!i.gone(107.0) && i.gone(107.3));
        // Animation off: there, then not.
        assert_eq!((i.opacity(100.0, true), i.progress(100.0, true)), (1.0, 1.0));
        assert_eq!(i.opacity(106.5, true), 0.0);
        // Only a drawing that moves asks for a frame.
        assert_eq!(i.next_change(99.0), Some(100.0));
        assert_eq!(i.next_change(100.2), Some(100.2));
        assert_eq!(i.next_change(103.0), Some(106.45));
        assert_eq!(i.next_change(106.5), Some(106.5));
        i.spec.keep = true;
        assert_eq!(i.next_change(103.0), None);
        assert!(!i.gone(1e9));
    }
}
