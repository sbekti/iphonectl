//! Which keys to press for a piece of text, on a US keyboard.
//!
//! Key codes are usages on the Keyboard/Keypad page (0x07) of the USB HID Usage Tables. The phone reads
//! them through its current hardware keyboard layout, so this matches what's typed only when that layout is
//! US English, the default.

/// One key press, optionally with Shift held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stroke {
    pub usage: u64,
    pub shift: bool,
}

pub const LEFT_SHIFT: u64 = 0xE1;
/// The Command key, which HID calls Left GUI.
pub const LEFT_GUI: u64 = 0xE3;
pub const SPACE: u64 = 0x2C;
pub const KEY_A: u64 = 0x04;

/// Keys that don't type a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    Return,
    Delete,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
}

impl Key {
    pub fn usage(self) -> u64 {
        match self {
            Self::Return => 0x28,
            Self::Escape => 0x29,
            Self::Delete => 0x2A, // Backspace, which deletes to the left
            Self::Tab => 0x2B,
            Self::Right => 0x4F,
            Self::Left => 0x50,
            Self::Down => 0x51,
            Self::Up => 0x52,
        }
    }
}

/// The usage for a physical key, named as in the W3C `KeyboardEvent.code` list. The phone turns it into a
/// character through its own keyboard layout, as with a hardware keyboard.
pub fn usage_for_code(code: &str) -> Option<u64> {
    let letter_or_digit =
        |rest: &str| rest.len() == 1 && rest.as_bytes()[0].is_ascii_alphanumeric();
    if let Some(letter) = code.strip_prefix("Key").filter(|r| letter_or_digit(r)) {
        let c = letter.as_bytes()[0];
        return c.is_ascii_uppercase().then(|| 0x04 + u64::from(c - b'A'));
    }
    if let Some(digit) = code.strip_prefix("Digit").filter(|r| letter_or_digit(r)) {
        let c = digit.as_bytes()[0];
        return match c {
            b'1'..=b'9' => Some(0x1E + u64::from(c - b'1')),
            b'0' => Some(0x27),
            _ => None,
        };
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u64>().ok()) {
        return (1..=12).contains(&n).then(|| 0x3A + n - 1);
    }
    Some(match code {
        "Enter" => 0x28,
        "Escape" => 0x29,
        "Backspace" => 0x2A,
        "Tab" => 0x2B,
        "Space" => SPACE,
        "Minus" => 0x2D,
        "Equal" => 0x2E,
        "BracketLeft" => 0x2F,
        "BracketRight" => 0x30,
        "Backslash" => 0x31,
        "Semicolon" => 0x33,
        "Quote" => 0x34,
        "Backquote" => 0x35,
        "Comma" => 0x36,
        "Period" => 0x37,
        "Slash" => 0x38,
        "CapsLock" => 0x39,
        "Insert" => 0x49,
        "Home" => 0x4A,
        "PageUp" => 0x4B,
        "Delete" => 0x4C,
        "End" => 0x4D,
        "PageDown" => 0x4E,
        "ArrowRight" => 0x4F,
        "ArrowLeft" => 0x50,
        "ArrowDown" => 0x51,
        "ArrowUp" => 0x52,
        "NumLock" => 0x53,
        "NumpadDivide" => 0x54,
        "NumpadMultiply" => 0x55,
        "NumpadSubtract" => 0x56,
        "NumpadAdd" => 0x57,
        "NumpadEnter" => 0x58,
        "Numpad1" => 0x59,
        "Numpad2" => 0x5A,
        "Numpad3" => 0x5B,
        "Numpad4" => 0x5C,
        "Numpad5" => 0x5D,
        "Numpad6" => 0x5E,
        "Numpad7" => 0x5F,
        "Numpad8" => 0x60,
        "Numpad9" => 0x61,
        "Numpad0" => 0x62,
        "NumpadDecimal" => 0x63,
        "IntlBackslash" => 0x64,
        "ContextMenu" => 0x65,
        "NumpadEqual" => 0x67,
        "ControlLeft" => 0xE0,
        "ShiftLeft" => LEFT_SHIFT,
        "AltLeft" => 0xE2,
        "MetaLeft" => LEFT_GUI,
        "ControlRight" => 0xE4,
        "ShiftRight" => 0xE5,
        "AltRight" => 0xE6,
        "MetaRight" => 0xE7,
        _ => return None,
    })
}

/// The keys for `text`, or the first character that can't be typed.
pub fn strokes(text: &str) -> Result<Vec<Stroke>, char> {
    text.chars().map(|c| stroke(c).ok_or(c)).collect()
}

fn stroke(c: char) -> Option<Stroke> {
    let plain = |usage| Some(Stroke { usage, shift: false });
    let shifted = |usage| Some(Stroke { usage, shift: true });
    match c {
        'a'..='z' => plain(0x04 + (c as u64 - 'a' as u64)),
        'A'..='Z' => shifted(0x04 + (c as u64 - 'A' as u64)),
        '1'..='9' => plain(0x1E + (c as u64 - '1' as u64)),
        '0' => plain(0x27),
        '\n' => plain(Key::Return.usage()),
        '\t' => plain(Key::Tab.usage()),
        ' ' => plain(SPACE),
        // The rest are pairs that share a key: the first needs no Shift, the second does.
        '-' => plain(0x2D),
        '_' => shifted(0x2D),
        '=' => plain(0x2E),
        '+' => shifted(0x2E),
        '[' => plain(0x2F),
        '{' => shifted(0x2F),
        ']' => plain(0x30),
        '}' => shifted(0x30),
        '\\' => plain(0x31),
        '|' => shifted(0x31),
        ';' => plain(0x33),
        ':' => shifted(0x33),
        '\'' => plain(0x34),
        '"' => shifted(0x34),
        '`' => plain(0x35),
        '~' => shifted(0x35),
        ',' => plain(0x36),
        '<' => shifted(0x36),
        '.' => plain(0x37),
        '>' => shifted(0x37),
        '/' => plain(0x38),
        '?' => shifted(0x38),
        // Shifted digits, in keyboard order from 1 to 0.
        '!' => shifted(0x1E),
        '@' => shifted(0x1F),
        '#' => shifted(0x20),
        '$' => shifted(0x21),
        '%' => shifted(0x22),
        '^' => shifted(0x23),
        '&' => shifted(0x24),
        '*' => shifted(0x25),
        '(' => shifted(0x26),
        ')' => shifted(0x27),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(usage: u64, shift: bool) -> Stroke {
        Stroke { usage, shift }
    }

    #[test]
    fn letters_and_digits() {
        assert_eq!(
            strokes("aZ19 0"),
            Ok(vec![
                s(0x04, false),
                s(0x1D, true),
                s(0x1E, false),
                s(0x26, false),
                s(0x2C, false),
                s(0x27, false)
            ])
        );
    }

    #[test]
    fn symbols_share_keys_with_shift() {
        assert_eq!(
            strokes("-_!)?/"),
            Ok(vec![
                s(0x2D, false),
                s(0x2D, true),
                s(0x1E, true),
                s(0x27, true),
                s(0x38, true),
                s(0x38, false)
            ])
        );
    }

    #[test]
    fn stops_at_the_first_character_it_cannot_type() {
        assert_eq!(strokes("café"), Err('é'));
        assert_eq!(strokes("hi 👋"), Err('👋'));
    }

    #[test]
    fn every_printable_ascii_character_can_be_typed() {
        for c in ' '..='~' {
            assert!(stroke(c).is_some(), "{c:?} has no key");
        }
    }

    #[test]
    fn maps_physical_keys_to_usages() {
        assert_eq!(usage_for_code("KeyA"), Some(0x04));
        assert_eq!(usage_for_code("KeyZ"), Some(0x1D));
        assert_eq!(usage_for_code("Digit1"), Some(0x1E));
        assert_eq!(usage_for_code("Digit0"), Some(0x27));
        assert_eq!(usage_for_code("F12"), Some(0x45));
        assert_eq!(usage_for_code("MetaLeft"), Some(LEFT_GUI));
        for unknown in ["Keya", "Key", "KeyAB", "F13", "F0", "Fn", "MediaPlayPause"] {
            assert_eq!(usage_for_code(unknown), None, "{unknown}");
        }
    }
}
