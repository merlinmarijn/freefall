//! Colours, sizes and times: `app/Sources/FreefallClient/UI/Theme.swift`.

use crate::BuddyState;

/// sRGB, 0..=1, not premultiplied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

pub const fn hex(v: u32) -> Rgba {
    Rgba {
        r: ((v >> 16) & 0xFF) as f32 / 255.0,
        g: ((v >> 8) & 0xFF) as f32 / 255.0,
        b: (v & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

impl Rgba {
    pub const fn fade(self, k: f32) -> Rgba {
        Rgba { a: self.a * k, ..self }
    }
    /// Text that reads on this colour: white, or ink on yellow and white.
    pub fn text_on(self) -> Rgba {
        let lin = |v: f32| v.powf(2.2);
        let light = 0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b);
        if light > 0.5 { LIGHT.ink } else { WHITE }
    }
}

pub const WHITE: Rgba = hex(0xFFFFFF);
pub const BLACK: Rgba = hex(0x000000);

pub struct Palette {
    pub canopy: Rgba,
    pub canopy_hi: Rgba,
    pub canopy_deep: Rgba,
    pub sky: Rgba,
    pub hold: Rgba,
    pub hold_deep: Rgba,
    pub cutaway: Rgba,
    pub landed: Rgba,
    pub ink: Rgba,
    pub ink2: Rgba,
    pub hairline: Rgba,
    pub surface: Rgba,
    pub sunken: Rgba,
}

pub const LIGHT: Palette = Palette {
    canopy: hex(0xFF6233),
    canopy_hi: hex(0xFF8F61),
    canopy_deep: hex(0xE34A1C),
    sky: hex(0x5E9BFF),
    hold: hex(0xF2A600),
    hold_deep: hex(0xD48A00),
    cutaway: hex(0xE3365A),
    landed: hex(0x1FA971),
    ink: hex(0x15171C),
    ink2: hex(0x5A606C),
    hairline: hex(0x15171C).fade(0.16),
    surface: hex(0xFFFFFF),
    sunken: hex(0xF2F3F5),
};

pub const DARK: Palette = Palette {
    canopy: hex(0xFF7246),
    canopy_hi: hex(0xFF9C73),
    canopy_deep: hex(0xF0582B),
    sky: hex(0x7EAFFF),
    hold: hex(0xFFBB2E),
    hold_deep: hex(0xE8A010),
    cutaway: hex(0xFF5577),
    landed: hex(0x38C98B),
    ink: hex(0xF3F4F7),
    ink2: hex(0xA4A9B5),
    hairline: WHITE.fade(0.16),
    surface: hex(0x1D1F26),
    sunken: hex(0x15171C),
};

pub fn palette(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
}

impl Palette {
    /// The Drop's fill, top left to bottom right.
    pub fn body(&self, s: BuddyState) -> [Rgba; 3] {
        match s {
            BuddyState::Waiting | BuddyState::Paused => [self.hold.mix(WHITE, 0.15), self.hold, self.hold_deep],
            BuddyState::Error => [self.cutaway.mix(WHITE, 0.15), self.cutaway, self.cutaway],
            _ => [self.canopy_hi, self.canopy, self.canopy_deep],
        }
    }
    /// The dot on the label pill.
    pub fn dot(&self, s: BuddyState) -> Rgba {
        match s {
            BuddyState::Waiting | BuddyState::Paused => self.hold,
            BuddyState::Error => self.cutaway,
            BuddyState::Done => self.landed,
            _ => self.canopy,
        }
    }
    /// Colour, radius and drop of the glow, in points.
    pub fn glow(&self, s: BuddyState) -> (Rgba, f64, f64) {
        match s {
            BuddyState::Waiting | BuddyState::Paused => (self.hold.fade(0.45), 7.0, 4.0),
            BuddyState::Error => (self.cutaway.fade(0.4), 6.0, 4.0),
            BuddyState::Working => (self.canopy.fade(0.55), 10.0, 6.0),
            _ => (self.canopy.fade(0.40), 6.0, 4.0),
        }
    }
}

impl Rgba {
    pub fn mix(self, o: Rgba, k: f32) -> Rgba {
        let m = |a: f32, b: f32| a + (b - a) * k;
        Rgba {
            r: m(self.r, o.r),
            g: m(self.g, o.g),
            b: m(self.b, o.b),
            a: m(self.a, o.a),
        }
    }
}

/// The word on the label pill.
pub fn word(s: BuddyState) -> &'static str {
    match s {
        BuddyState::Idle => "",
        BuddyState::Listening => "Listening",
        BuddyState::Thinking => "Thinking",
        BuddyState::Working => "Working",
        BuddyState::Waiting => "Waiting for you",
        BuddyState::Paused => "Paused",
        BuddyState::Error => "Error",
        BuddyState::Done => "Done",
    }
}

/// A drawing's colour: a name or #rrggbb[aa], as the parser wrote it.
pub fn draw_color(s: &str) -> Option<Rgba> {
    let named = match s {
        "red" => 0xFF3B30,
        "orange" => 0xFF9500,
        "yellow" => 0xFFCC00,
        "green" => 0x34C759,
        "mint" => 0x00C7BE,
        "teal" => 0x30B0C7,
        "cyan" => 0x32ADE6,
        "blue" => 0x007AFF,
        "indigo" => 0x5856D6,
        "purple" => 0xAF52DE,
        "pink" => 0xFF2D55,
        "brown" => 0xA2845E,
        "gray" => 0x8E8E93,
        "white" => 0xFFFFFF,
        "black" => 0x000000,
        _ => {
            let digits = s.strip_prefix('#')?;
            let v = u32::from_str_radix(digits, 16).ok()?;
            return match digits.len() {
                6 => Some(hex(v)),
                8 => Some(hex(v >> 8).fade((v & 0xFF) as f32 / 255.0)),
                _ => None,
            };
        }
    };
    Some(hex(named))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_colour_name_of_the_parser_is_known() {
        for name in freefall_lines::draw::COLORS {
            assert!(draw_color(name).is_some(), "{name}");
        }
        assert_eq!(draw_color("#ff0000"), Some(hex(0xFF0000)));
        let c = draw_color("#00ff0080").unwrap();
        assert!((c.a - 0.502).abs() < 0.001 && c.g == 1.0);
        assert_eq!(draw_color("#12345"), None);
        assert_eq!(draw_color("chartreuse"), None);
    }

    #[test]
    fn text_reads_on_light_colours() {
        assert_eq!(draw_color("white").unwrap().text_on(), LIGHT.ink);
        assert_eq!(draw_color("yellow").unwrap().text_on(), LIGHT.ink);
        assert_eq!(draw_color("blue").unwrap().text_on(), WHITE);
        assert_eq!(LIGHT.canopy.text_on(), WHITE);
    }
}
