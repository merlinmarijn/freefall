//! What layout needs to know about text, and how lines are broken. Lines are
//! broken here, once, so what is measured is what is drawn and words do not
//! jump while a bubble is typed on.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Font {
    /// Em size in pixels.
    pub px: i32,
    pub weight: Weight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Bold,
    Mono,
}

pub fn font(points: f64, weight: Weight, scale: f64) -> Font {
    Font {
        px: ((points * scale).round() as i32).max(1),
        weight,
    }
}

pub trait Measure {
    fn width(&self, text: &str, font: Font) -> f64;
    /// Height of one line.
    fn height(&self, font: Font) -> f64;
}

/// Break `text` into lines at most `width` wide: at line ends, then spaces,
/// and inside a word only when it is wider than a whole line.
pub fn wrap(m: &dyn Measure, text: &str, font: Font, width: f64) -> Vec<String> {
    let mut out = vec![];
    for paragraph in text.replace('\t', "    ").lines() {
        let mut line = String::new();
        // `split_inclusive` keeps the spaces, so indented code stays indented.
        for word in paragraph.split_inclusive(' ') {
            if m.width(&format!("{line}{}", word.trim_end()), font) <= width {
                line.push_str(word);
                continue;
            }
            if !line.trim().is_empty() {
                out.push(std::mem::take(&mut line).trim_end().to_string());
            }
            for c in word.chars() {
                line.push(c);
                if c != ' ' && line.chars().count() > 1 && m.width(&line, font) > width {
                    line.pop();
                    out.push(std::mem::take(&mut line));
                    line.push(c);
                }
            }
        }
        out.push(line.trim_end().to_string());
    }
    out
}

/// At most `max` lines; the last one ends in "…" when some were cut.
pub fn cut(mut lines: Vec<String>, max: usize) -> Vec<String> {
    if lines.len() > max {
        lines.truncate(max);
        if let Some(last) = lines.last_mut() {
            last.push('…');
        }
    }
    lines
}

/// The width of the widest line.
pub fn widest(m: &dyn Measure, lines: &[String], font: Font) -> f64 {
    lines.iter().map(|l| m.width(l, font)).fold(0.0, f64::max)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Every character half an em wide, lines 1.3 em high.
    pub struct Fake;
    impl Measure for Fake {
        fn width(&self, text: &str, font: Font) -> f64 {
            text.chars().count() as f64 * font.px as f64 * 0.5
        }
        fn height(&self, font: Font) -> f64 {
            font.px as f64 * 1.3
        }
    }

    const F: Font = Font {
        px: 10,
        weight: Weight::Regular,
    };

    #[test]
    fn lines_break_at_spaces_and_line_ends() {
        assert_eq!(
            wrap(&Fake, "one two three\n\nfour", F, 40.0),
            ["one two", "three", "", "four"]
        );
        assert_eq!(wrap(&Fake, "  code here", F, 40.0), ["  code", "here"]);
        assert!(wrap(&Fake, "", F, 40.0).is_empty());
    }

    #[test]
    fn a_long_word_is_broken_and_nothing_is_lost() {
        let lines = wrap(&Fake, "see https://example.com/a/long/path ok", F, 50.0);
        assert!(lines.iter().all(|l| Fake.width(l, F) <= 50.0), "{lines:?}");
        assert_eq!(lines.concat().replace(' ', ""), "seehttps://example.com/a/long/pathok");
        // Narrower than one character: one each, and no endless loop.
        assert_eq!(wrap(&Fake, "abc", F, 1.0), ["a", "b", "c"]);
    }

    #[test]
    fn cut_lines_say_so() {
        let l = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>();
        assert_eq!(cut(l(3), 2), ["0", "1…"]);
        assert_eq!(cut(l(2), 2), ["0", "1"]);
    }
}
