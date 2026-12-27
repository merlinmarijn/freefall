//! Which shortcuts can be used, and how they are written. Pure, so the rules
//! are tested without registering anything.

use std::fmt;

/// One key with its modifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub win: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Windows' virtual key code.
    pub key: u16,
    name: String,
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [
            (self.win, "Win"),
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
        ] {
            if held {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.name)
    }
}

/// Name, other spellings, virtual key code. Punctuation is left out: which
/// key it is on depends on the keyboard layout.
const NAMED: [(&str, &[&str], u16); 16] = [
    ("Space", &["spacebar"], 0x20),
    ("Enter", &["return"], 0x0D),
    ("Tab", &[], 0x09),
    ("Backspace", &["bksp"], 0x08),
    ("Insert", &["ins"], 0x2D),
    ("Delete", &["del"], 0x2E),
    ("Home", &[], 0x24),
    ("End", &[], 0x23),
    ("PageUp", &["pgup"], 0x21),
    ("PageDown", &["pgdn", "pgdown"], 0x22),
    ("Left", &["arrowleft", "leftarrow"], 0x25),
    ("Up", &["arrowup", "uparrow"], 0x26),
    ("Right", &["arrowright", "rightarrow"], 0x27),
    ("Down", &["arrowdown", "downarrow"], 0x28),
    ("Menu", &["apps", "contextmenu"], 0x5D),
    ("Esc", &["escape"], 0x1B),
];

const F1: u16 = 0x70;
const F24: u16 = F1 + 23;

fn key(text: &str) -> Option<(u16, String)> {
    if let &[c] = text.as_bytes()
        && c.is_ascii_alphanumeric()
    {
        // Letters and digits have their capital character as key code.
        let c = c.to_ascii_uppercase();
        return Some((u16::from(c), char::from(c).to_string()));
    }
    // Only plain digits: "f+1" and "f01" are not names of keys.
    if let Some(n) = text.strip_prefix('f').and_then(|n| n.parse::<u16>().ok())
        && (1..=24).contains(&n)
        && text == format!("f{n}")
    {
        return Some((F1 + n - 1, format!("F{n}")));
    }
    let (name, _, code) = NAMED
        .iter()
        .find(|(name, other, _)| name.eq_ignore_ascii_case(text) || other.contains(&text))?;
    Some((*code, (*name).to_string()))
}

/// Shortcuts of Windows and those every program uses: taking one from them
/// would break, for example, copying everywhere.
const TAKEN: &[(&str, &str)] = &[
    ("Ctrl+Alt+Delete", "the security screen"),
    ("Alt+Tab", "switching windows"),
    ("Alt+Shift+Tab", "switching windows"),
    ("Ctrl+Alt+Tab", "switching windows"),
    ("Alt+F4", "closing windows"),
    ("Alt+Space", "the window menu"),
    ("Shift+F10", "the context menu"),
    ("F12", "debuggers"),
    ("Win+Ctrl+D", "a new desktop"),
    ("Win+Ctrl+F4", "closing a desktop"),
    ("Win+Ctrl+Left", "switching desktops"),
    ("Win+Ctrl+Right", "switching desktops"),
    ("Win+Ctrl+Enter", "Narrator"),
    ("Win+Ctrl+Space", "the keyboard language"),
    ("Win+Shift+Space", "the keyboard language"),
    ("Win+Shift+S", "screenshots"),
    ("Win+Shift+M", "restoring windows"),
    ("Win+Shift+Left", "moving windows"),
    ("Win+Shift+Right", "moving windows"),
    ("Win+Shift+Up", "resizing windows"),
    ("Win+Shift+Down", "resizing windows"),
    ("Win+Ctrl+Shift+B", "restarting the graphics driver"),
    ("Ctrl+C", "Copy"),
    ("Ctrl+V", "Paste"),
    ("Ctrl+X", "Cut"),
    ("Ctrl+Z", "Undo"),
    ("Ctrl+Y", "Redo"),
    ("Ctrl+A", "Select all"),
    ("Ctrl+S", "Save"),
    ("Ctrl+P", "Print"),
    ("Ctrl+N", "New"),
    ("Ctrl+O", "Open"),
    ("Ctrl+F", "Find"),
    ("Ctrl+W", "Close"),
    ("Ctrl+T", "New tab"),
];

pub fn parse(text: &str) -> Result<Shortcut, String> {
    let mut shortcut = Shortcut {
        win: false,
        ctrl: false,
        alt: false,
        shift: false,
        key: 0,
        name: String::new(),
    };
    if text.trim().is_empty() {
        return Err("Type a shortcut, for example Ctrl+Shift+Space.".into());
    }
    for part in text.split('+') {
        let plain: String = part
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_'))
            .collect();
        match plain.to_lowercase().as_str() {
            "ctrl" | "control" => shortcut.ctrl = true,
            "alt" => shortcut.alt = true,
            "shift" => shortcut.shift = true,
            "win" | "windows" | "super" | "meta" => shortcut.win = true,
            "" => {
                return Err(format!(
                    "\"{}\" is not a shortcut. Write it like Ctrl+Shift+Space.",
                    text.trim()
                ));
            }
            other => {
                let (code, name) =
                    key(other).ok_or_else(|| format!("\"{}\" is not a key you can use.", part.trim()))?;
                if shortcut.key != 0 {
                    return Err(format!(
                        "Use one key with modifiers, not both {} and {name}.",
                        shortcut.name
                    ));
                }
                (shortcut.key, shortcut.name) = (code, name);
            }
        }
    }
    if shortcut.key == 0 {
        return Err("Add a key to the modifiers, for example Space.".into());
    }
    if shortcut.name == "Esc" {
        return Err("Esc is kept for stopping: Esc twice always stops everything.".into());
    }
    let function_key = (F1..=F24).contains(&shortcut.key);
    if !(shortcut.win || shortcut.ctrl || shortcut.alt || function_key) {
        return Err("Add Ctrl, Alt or Win so normal typing never triggers it.".into());
    }
    let written = shortcut.to_string();
    if let Some((_, purpose)) = TAKEN.iter().find(|(taken, _)| *taken == written) {
        return Err(format!("{written} is used by Windows for {purpose}."));
    }
    // Win with one key: Windows uses nearly all of them (Win+L locks), and a
    // free one may get a meaning with any update.
    if shortcut.win && !(shortcut.ctrl || shortcut.alt || shortcut.shift) {
        return Err(format!("{written} is reserved by Windows. Add Ctrl, Alt or Shift."));
    }
    Ok(shortcut)
}

/// Normalized shortcut text, or why it cannot be used.
pub fn check_shortcut(text: &str) -> Result<String, String> {
    parse(text).map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_written_one_way() {
        for (text, expected) in [
            ("ctrl+shift+space", "Ctrl+Shift+Space"),
            (" SHIFT + Control+ spacebar ", "Ctrl+Shift+Space"),
            ("shift+alt+ctrl+win+k", "Win+Ctrl+Alt+Shift+K"),
            ("ctrl+alt+7", "Ctrl+Alt+7"),
            ("f9", "F9"),
            ("shift+f24", "Shift+F24"),
            ("ctrl+f12", "Ctrl+F12"),
            ("alt+page down", "Alt+PageDown"),
            ("ctrl+alt+return", "Ctrl+Alt+Enter"),
            ("ctrl+ctrl+space", "Ctrl+Space"),
        ] {
            assert_eq!(check_shortcut(text).as_deref(), Ok(expected), "{text}");
            assert_eq!(check_shortcut(expected).as_deref(), Ok(expected));
        }
    }

    #[test]
    fn key_codes_are_those_of_windows() {
        let code = |text| parse(text).unwrap().key;
        assert_eq!(code("ctrl+shift+a"), 0x41);
        assert_eq!(code("ctrl+0"), 0x30);
        assert_eq!(code("f1"), 0x70);
        assert_eq!(code("f24"), 0x87);
        assert_eq!(code("ctrl+space"), 0x20);
    }

    #[test]
    fn what_is_not_a_shortcut_is_refused() {
        for text in [
            "",
            " ",
            "+",
            "ctrl",
            "ctrl+",
            "ctrl++",
            "ctrl+shift",
            "ctrl+a+b",
            "ctrl+é",
            "ctrl+nope",
            "f0",
            "f25",
            "f01",
            "f+1",
            "ctrl+f+1",
            "ctrl+ü",
        ] {
            assert!(check_shortcut(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn typing_never_triggers_a_shortcut() {
        for text in ["a", "space", "shift+a", "shift+space", "enter"] {
            assert!(check_shortcut(text).unwrap_err().contains("normal typing"), "{text}");
        }
    }

    #[test]
    fn escape_and_the_shortcuts_of_windows_are_kept() {
        for text in ["esc", "ctrl+escape", "ctrl+shift+esc", "win+alt+esc"] {
            assert!(check_shortcut(text).unwrap_err().starts_with("Esc is kept"), "{text}");
        }
        for text in [
            "ctrl+alt+del",
            "win+l",
            "alt+tab",
            "shift+alt+tab",
            "alt+f4",
            "win+space",
            "win+shift+s",
            "ctrl+c",
            "f12",
        ] {
            assert!(check_shortcut(text).unwrap_err().contains("by Windows"), "{text}");
        }
    }

    #[test]
    fn the_table_is_written_the_normal_way() {
        for (taken, _) in TAKEN {
            assert!(
                check_shortcut(taken)
                    .unwrap_err()
                    .starts_with(&format!("{taken} is used")),
                "{taken}"
            );
        }
    }
}
