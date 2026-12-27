//! Cards: the short note and the written answer. A small Markdown subset
//! (headings, paragraphs, bullets, numbered steps, code, rules) laid out as
//! wrapped plain text.

use crate::geometry::{Pt, Rect, Screen, pt, rect};
use crate::text::{Font, Measure, Weight, font, widest, wrap};

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading(usize, String),
    Paragraph(String),
    Bullet(String),
    Numbered(u32, String),
    Code(String),
    Rule,
}

/// One line of text; positions are relative to the card's top left.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub at: Pt,
    pub text: String,
    pub font: Font,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Card {
    /// Global pixels.
    pub rect: Rect,
    pub answer: bool,
    pub runs: Vec<Run>,
    /// Bullet centres.
    pub dots: Vec<Pt>,
    /// Numbered steps: the badge's centre and its number.
    pub numbers: Vec<(Pt, u32)>,
    /// Backgrounds of code blocks.
    pub panels: Vec<Rect>,
    /// Rules: y.
    pub rules: Vec<f64>,
}

const PAD: f64 = 14.0;
/// The "Freefall" line every card starts with, so it never passes for a
/// system alert or another app's.
pub const HEADER: f64 = 32.0;

/// Digits, then `.` or `)`, then a space: `1. text`.
fn numbered(line: &str) -> Option<(u32, &str)> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let n = line.get(..digits).filter(|d| (1..=3).contains(&d.len()))?;
    let rest = line[digits..].strip_prefix(['.', ')'])?;
    let text = rest.trim_start();
    (text.len() < rest.len() && !text.is_empty()).then_some((n.parse().ok()?, text))
}

pub fn blocks(text: &str) -> Vec<Block> {
    fn flush(paragraph: &mut Vec<&str>, out: &mut Vec<Block>) {
        if !paragraph.is_empty() {
            out.push(Block::Paragraph(inline(&paragraph.join(" "))));
            paragraph.clear();
        }
    }
    let mut out = vec![];
    let mut paragraph: Vec<&str> = vec![];
    let mut code: Option<Vec<&str>> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("```") {
            match code.take() {
                Some(c) => out.push(Block::Code(c.join("\n"))),
                None => {
                    flush(&mut paragraph, &mut out);
                    code = Some(vec![]);
                }
            }
            continue;
        }
        if let Some(c) = &mut code {
            c.push(raw);
            continue;
        }
        let hashes = line.bytes().take_while(|b| *b == b'#').count();
        let block = if line.is_empty() {
            None
        } else if (1..=3).contains(&hashes) && line[hashes..].starts_with(' ') {
            Some(Block::Heading(hashes, inline(line[hashes..].trim_start())))
        } else if line == "---" || line == "***" {
            Some(Block::Rule)
        } else if let Some(t) = ["- ", "* ", "• "].iter().find_map(|m| line.strip_prefix(m)) {
            Some(Block::Bullet(inline(t.trim_start())))
        } else if let Some((n, t)) = numbered(line) {
            Some(Block::Numbered(n, inline(t)))
        } else {
            paragraph.push(line);
            continue;
        };
        flush(&mut paragraph, &mut out);
        out.extend(block);
    }
    if let Some(c) = code {
        out.push(Block::Code(c.join("\n")));
    }
    flush(&mut paragraph, &mut out);
    out
}

/// Inline Markdown as plain text: the marks of **bold**, *italic* and `code`
/// go, and a mark without its partner stays (2 * 3).
pub fn inline(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find(['*', '`']) {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let mark = ["**", "*", "`"]
            .into_iter()
            .find(|m| rest.starts_with(m))
            .unwrap_or("*");
        let body = &rest[mark.len()..];
        let end = body
            .find(mark)
            .filter(|e| *e > 0 && !body.starts_with(' ') && !body[..*e].ends_with(' '));
        match end {
            Some(e) => {
                out.push_str(&if mark == "`" {
                    body[..e].to_string()
                } else {
                    inline(&body[..e])
                });
                rest = &body[e + mark.len()..];
            }
            None => {
                out.push_str(mark);
                rest = body;
            }
        }
    }
    out + rest
}

/// Lay the blocks out `width` wide, with the header above them.
fn flow(m: &dyn Measure, text: &str, width: f64, s: f64) -> Card {
    let mut c = Card {
        answer: true,
        ..Card::default()
    };
    let (left, inner) = (PAD * s, width - 2.0 * PAD * s);
    let mut y = HEADER * s;
    let normal = font(13.0, Weight::Regular, s);
    for (i, b) in blocks(text).into_iter().enumerate() {
        if i > 0 {
            y += 8.0 * s;
        }
        let (t, f, indent) = match b {
            Block::Heading(level, t) => {
                y += 2.0 * s;
                let size = if level == 1 { 15.0 } else { 13.5 };
                (t, font(size, Weight::Semibold, s), 0.0)
            }
            Block::Paragraph(t) => (t, normal, 0.0),
            Block::Bullet(t) => {
                c.dots.push(pt(left + 2.5 * s, y + m.height(normal) * 0.55));
                (t, normal, 12.0 * s)
            }
            Block::Numbered(n, t) => {
                c.numbers.push((pt(left + 9.0 * s, y + m.height(normal) / 2.0), n));
                (t, normal, 25.0 * s)
            }
            Block::Code(t) => {
                let f = font(11.5, Weight::Mono, s);
                let pad = 8.0 * s;
                let lines = wrap(m, &t, f, inner - 2.0 * pad);
                let h = lines.len() as f64 * m.height(f) + 2.0 * pad;
                c.panels.push(rect(left, y, inner, h));
                push(&mut c, m, lines, f, pt(left + pad, y + pad));
                y += h;
                continue;
            }
            Block::Rule => {
                c.rules.push(y);
                y += s;
                continue;
            }
        };
        let lines = wrap(m, &t, f, inner - indent);
        let h = lines.len() as f64 * m.height(f);
        push(&mut c, m, lines, f, pt(left + indent, y));
        y += h;
    }
    c.rect = rect(0.0, 0.0, width, y + PAD * s);
    c
}

fn push(c: &mut Card, m: &dyn Measure, lines: Vec<String>, f: Font, at: Pt) {
    let h = m.height(f);
    c.runs.extend(lines.into_iter().enumerate().map(|(i, text)| Run {
        at: at.offset(0.0, i as f64 * h),
        text,
        font: f,
    }));
}

/// The written answer. The overlay takes no clicks, so a long one cannot
/// scroll: the card gets wider until it fits on the display, and only then
/// is it cut, with "…".
pub fn answer(m: &dyn Measure, text: &str, near: Option<Rect>, screen: &Screen) -> Card {
    let s = screen.scale;
    let room = screen.work.grow(-16.0 * s, -16.0 * s);
    let widths = [380.0, 520.0, 700.0, 900.0].map(|w| (w * s).min(room.w));
    let most = |w: f64| {
        if w == widths[0] {
            (420.0 * s).min(room.h)
        } else {
            room.h
        }
    };
    let mut card = widths
        .iter()
        .map(|w| flow(m, text, *w, s))
        .find(|c| c.rect.h <= most(c.rect.w))
        .unwrap_or_else(|| flow(m, text, widths[3], s));
    if card.rect.h > room.h {
        trim(&mut card, m, room.h, s);
    }
    card.rect = place(card.rect, near, &room, 14.0 * s);
    card
}

/// Cut a card to `height`; its last line ends in "…".
fn trim(c: &mut Card, m: &dyn Measure, height: f64, s: f64) {
    let bottom = height - PAD * s;
    c.runs.retain(|r| r.at.y + m.height(r.font) <= bottom);
    if let Some(last) = c.runs.last_mut() {
        last.text.push('…');
    }
    c.dots.retain(|d| d.y + 9.0 * s <= bottom);
    c.numbers.retain(|(d, _)| d.y + 9.0 * s <= bottom);
    c.rules.retain(|y| *y <= bottom);
    c.panels.retain_mut(|p| {
        p.h = p.h.min(bottom - p.y);
        p.h > 0.0
    });
    c.rect.h = height;
}

/// The short note, next to its point or element.
pub fn note(m: &dyn Measure, text: &str, near: Rect, screen: &Screen) -> Card {
    let s = screen.scale;
    let f = font(12.5, Weight::Regular, s);
    let lines = wrap(m, text, f, 232.0 * s);
    let width = widest(m, &lines, f).max(92.0 * s) + 2.0 * PAD * s;
    let height = (HEADER + 11.0) * s + lines.len() as f64 * m.height(f);
    let mut c = Card::default();
    push(&mut c, m, lines, f, pt(PAD * s, HEADER * s));
    c.rect = place(
        rect(0.0, 0.0, width, height),
        Some(near),
        &screen.work.grow(-8.0 * s, -8.0 * s),
        14.0 * s,
    );
    c
}

/// Right of `near`, else left, else below, kept in `area`; without a target
/// the top right corner.
fn place(size: Rect, near: Option<Rect>, area: &Rect, gap: f64) -> Rect {
    let r = match near {
        None => size.offset(area.right() - size.w, area.y),
        Some(n) => {
            let spots = [
                pt(n.right() + gap, n.y),
                pt(n.x - gap - size.w, n.y),
                pt(n.x, n.bottom() + gap),
            ];
            let fits = |p: &&Pt| p.x >= area.x && p.x + size.w <= area.right() && p.y >= area.y && p.y <= area.bottom();
            let p = spots.iter().find(fits).unwrap_or(&spots[0]);
            size.offset(p.x, p.y)
        }
    };
    r.inside(area)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::tests::{two_screens, within};
    use crate::text::tests::Fake;

    #[test]
    fn markdown_becomes_blocks() {
        use Block::*;
        let t = "# Title\nSome **bold** and\n`code`.\n\n- one\n* two\n12) three\n---\n```sh\nls  *a*\n```\n#5 is not a heading";
        assert_eq!(
            blocks(t),
            [
                Heading(1, "Title".into()),
                Paragraph("Some bold and code.".into()),
                Bullet("one".into()),
                Bullet("two".into()),
                Numbered(12, "three".into()),
                Rule,
                Code("ls  *a*".into()),
                Paragraph("#5 is not a heading".into()),
            ]
        );
        assert_eq!(blocks("```\nopen"), [Code("open".into())]);
        assert_eq!(blocks("2026. "), [Paragraph("2026.".into())]);
    }

    #[test]
    fn inline_marks_go_and_lone_ones_stay() {
        for (md, plain) in [
            ("**a *b* c**", "a b c"),
            ("2 * 3 * 4", "2 * 3 * 4"),
            ("5*", "5*"),
            ("`a*b*c`", "a*b*c"),
            ("**open", "**open"),
            ("é*ü*ß", "éüß"),
            ("****", "****"),
        ] {
            assert_eq!(inline(md), plain, "{md}");
        }
    }

    #[test]
    fn an_answer_without_a_place_is_top_right_and_grows_with_its_text() {
        let screen = two_screens()[0];
        let short = answer(&Fake, "Hi", None, &screen);
        assert_eq!((short.rect.right(), short.rect.y, short.rect.w), (1904.0, 16.0, 380.0));
        let long = answer(&Fake, &"word ".repeat(700), None, &screen);
        assert!(long.rect.w > 380.0);
        let room = screen.work;
        assert!(within(&room, &long.rect));
        assert!(long.runs.iter().all(|r| !r.text.contains('…')));
    }

    #[test]
    fn an_answer_too_long_for_the_display_is_cut_and_says_so() {
        let screen = two_screens()[0];
        let c = answer(&Fake, &"- line\n".repeat(500), None, &screen);
        assert_eq!(c.rect.h, 1000.0);
        assert!(c.runs.last().unwrap().text.ends_with('…'));
        assert!(c.runs.iter().all(|r| r.at.y < c.rect.h - 14.0));
        assert_eq!(c.dots.len(), c.runs.len());
    }

    #[test]
    fn a_note_goes_beside_its_target_on_its_display() {
        let screen = two_screens()[1];
        let el = rect(-3000.0, 300.0, 100.0, 30.0);
        let c = note(&Fake, "Click here", el, &screen);
        assert_eq!((c.rect.x, c.rect.y), (-2900.0 + 21.0, 300.0));
        // At the right edge: on the left.
        let el = rect(-60.0, 300.0, 50.0, 30.0);
        let c = note(&Fake, "Click here", el, &screen);
        assert!(c.rect.right() < el.x);
        assert!(c.runs[0].at.x > 0.0);
    }
}
