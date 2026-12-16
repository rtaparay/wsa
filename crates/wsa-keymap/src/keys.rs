// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Key names as key maps write them, combinations with Ctrl and Shift, and how a key from the
//! keyboard hook matches a key map's key. Port of the key part of `legacy/src/keymap/Profile.{h,cpp}`
//! (`KeyFromName`, `KeyName`, `ChordFromName`, `ChordName`, `ModifierKey`, `KeyMatches`).
//!
//! Keys are Windows virtual-key codes (`VK_*`, mouse buttons too); the constants below are the
//! values of `WinUser.h`, so this module needs no Windows API and is tested anywhere.
//!
//! Fixed against the C++ (legacy bug K1): a name with an embedded NUL ("Tab\u0000x" in a key map)
//! made `_wcsnicmp` stop early and the code read past the end of the table's string literal; the
//! comparison here is by length first, and the C++ now does the same.

/// Virtual-key codes (`WinUser.h`).
#[allow(missing_docs)]
pub mod vk {
    pub const LBUTTON: u32 = 0x01;
    pub const RBUTTON: u32 = 0x02;
    pub const MBUTTON: u32 = 0x04;
    pub const XBUTTON1: u32 = 0x05;
    pub const XBUTTON2: u32 = 0x06;
    pub const BACK: u32 = 0x08;
    pub const TAB: u32 = 0x09;
    pub const RETURN: u32 = 0x0D;
    pub const SHIFT: u32 = 0x10;
    pub const CONTROL: u32 = 0x11;
    pub const MENU: u32 = 0x12;
    pub const PAUSE: u32 = 0x13;
    pub const CAPITAL: u32 = 0x14;
    pub const ESCAPE: u32 = 0x1B;
    pub const SPACE: u32 = 0x20;
    pub const PRIOR: u32 = 0x21;
    pub const NEXT: u32 = 0x22;
    pub const END: u32 = 0x23;
    pub const HOME: u32 = 0x24;
    pub const LEFT: u32 = 0x25;
    pub const UP: u32 = 0x26;
    pub const RIGHT: u32 = 0x27;
    pub const DOWN: u32 = 0x28;
    pub const INSERT: u32 = 0x2D;
    pub const DELETE: u32 = 0x2E;
    pub const LWIN: u32 = 0x5B;
    pub const RWIN: u32 = 0x5C;
    pub const NUMPAD0: u32 = 0x60;
    pub const MULTIPLY: u32 = 0x6A;
    pub const ADD: u32 = 0x6B;
    pub const SUBTRACT: u32 = 0x6D;
    pub const DECIMAL: u32 = 0x6E;
    pub const DIVIDE: u32 = 0x6F;
    pub const F1: u32 = 0x70;
    pub const F4: u32 = 0x73;
    pub const F12: u32 = 0x7B;
    pub const F24: u32 = 0x87;
    pub const LSHIFT: u32 = 0xA0;
    pub const RSHIFT: u32 = 0xA1;
    pub const LCONTROL: u32 = 0xA2;
    pub const RCONTROL: u32 = 0xA3;
    pub const LMENU: u32 = 0xA4;
    pub const RMENU: u32 = 0xA5;
    pub const OEM_1: u32 = 0xBA;
    pub const OEM_PLUS: u32 = 0xBB;
    pub const OEM_COMMA: u32 = 0xBC;
    pub const OEM_MINUS: u32 = 0xBD;
    pub const OEM_PERIOD: u32 = 0xBE;
    pub const OEM_2: u32 = 0xBF;
    pub const OEM_3: u32 = 0xC0;
    pub const OEM_4: u32 = 0xDB;
    pub const OEM_5: u32 = 0xDC;
    pub const OEM_6: u32 = 0xDD;
    pub const OEM_7: u32 = 0xDE;
}

/// Ctrl held with a tap's, a swipe's or a skill's key ([`crate::Control::mods`]).
pub const CTRL: u32 = 1;
/// Shift held with the key.
pub const SHIFT: u32 = 2;

/// Keys that are not a letter, a digit or F1..F24 (`kNamedKeys`, in its order: the first name of a
/// key is the one written).
const NAMED_KEYS: &[(&str, u32)] = &[
    ("LButton", vk::LBUTTON),
    ("RButton", vk::RBUTTON),
    ("MButton", vk::MBUTTON),
    ("XButton1", vk::XBUTTON1),
    ("XButton2", vk::XBUTTON2),
    ("Backspace", vk::BACK),
    ("Tab", vk::TAB),
    ("Enter", vk::RETURN),
    ("Shift", vk::SHIFT),
    ("Ctrl", vk::CONTROL),
    ("Alt", vk::MENU),
    ("Pause", vk::PAUSE),
    ("CapsLock", vk::CAPITAL),
    ("Escape", vk::ESCAPE),
    ("Space", vk::SPACE),
    ("PageUp", vk::PRIOR),
    ("PageDown", vk::NEXT),
    ("End", vk::END),
    ("Home", vk::HOME),
    ("Left", vk::LEFT),
    ("Up", vk::UP),
    ("Right", vk::RIGHT),
    ("Down", vk::DOWN),
    ("Insert", vk::INSERT),
    ("Delete", vk::DELETE),
    ("Numpad0", vk::NUMPAD0),
    ("Numpad1", vk::NUMPAD0 + 1),
    ("Numpad2", vk::NUMPAD0 + 2),
    ("Numpad3", vk::NUMPAD0 + 3),
    ("Numpad4", vk::NUMPAD0 + 4),
    ("Numpad5", vk::NUMPAD0 + 5),
    ("Numpad6", vk::NUMPAD0 + 6),
    ("Numpad7", vk::NUMPAD0 + 7),
    ("Numpad8", vk::NUMPAD0 + 8),
    ("Numpad9", vk::NUMPAD0 + 9),
    ("Multiply", vk::MULTIPLY),
    ("Add", vk::ADD),
    ("Subtract", vk::SUBTRACT),
    ("Decimal", vk::DECIMAL),
    ("Divide", vk::DIVIDE),
    ("LShift", vk::LSHIFT),
    ("RShift", vk::RSHIFT),
    ("LCtrl", vk::LCONTROL),
    ("RCtrl", vk::RCONTROL),
    ("LAlt", vk::LMENU),
    ("RAlt", vk::RMENU),
    ("Semicolon", vk::OEM_1),
    ("Equals", vk::OEM_PLUS),
    ("Comma", vk::OEM_COMMA),
    ("Minus", vk::OEM_MINUS),
    ("Period", vk::OEM_PERIOD),
    ("Slash", vk::OEM_2),
    ("Grave", vk::OEM_3),
    ("LBracket", vk::OEM_4),
    ("Backslash", vk::OEM_5),
    ("RBracket", vk::OEM_6),
    ("Quote", vk::OEM_7),
];

/// A key with its modifiers ("Ctrl+Q"); the key 0 when the name is not one (`Chord`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Chord {
    /// Virtual key, 0 when the name was not a key.
    pub key: u32,
    /// [`CTRL`], [`SHIFT`].
    pub mods: u32,
}

/// The key a key map names ("W", "Space", "LButton", "F12", "LAlt"); 0 when unknown
/// (`KeyFromName`). Case does not matter.
#[must_use]
pub fn key_from_name(name: &str) -> u32 {
    let units: Vec<u16> = name.encode_utf16().collect();
    if units.len() == 1 {
        // VK_A.. and VK_0.. are the characters (towupper of the "C" locale: ASCII only).
        let c = u32::from(units[0]);
        let upper = if (u32::from(b'a')..=u32::from(b'z')).contains(&c) {
            c - 32
        } else {
            c
        };
        if (u32::from(b'A')..=u32::from(b'Z')).contains(&upper) || (u32::from(b'0')..=u32::from(b'9')).contains(&upper)
        {
            return upper;
        }
    }
    if (2..=3).contains(&units.len()) && (units[0] == u16::from(b'F') || units[0] == u16::from(b'f')) {
        let mut n = 0u32;
        for &c in &units[1..] {
            if !(u16::from(b'0')..=u16::from(b'9')).contains(&c) {
                return 0;
            }
            n = n * 10 + u32::from(c - u16::from(b'0'));
        }
        return if (1..=24).contains(&n) { vk::F1 + n - 1 } else { 0 };
    }
    NAMED_KEYS
        .iter()
        .find(|(named, _)| named.len() == name.len() && named.eq_ignore_ascii_case(name))
        .map_or(0, |&(_, key)| key)
}

/// The name a key map writes for `key`; empty when it has none (`KeyName`).
#[must_use]
pub fn key_name(key: u32) -> String {
    if (u32::from(b'A')..=u32::from(b'Z')).contains(&key) || (u32::from(b'0')..=u32::from(b'9')).contains(&key) {
        return char::from_u32(key).map(String::from).unwrap_or_default();
    }
    if (vk::F1..=vk::F24).contains(&key) {
        return format!("F{}", key - vk::F1 + 1);
    }
    NAMED_KEYS
        .iter()
        .find(|&&(_, named)| named == key)
        .map(|&(name, _)| name.to_owned())
        .unwrap_or_default()
}

/// Ctrl and Shift, either side: they make combinations and bind on their own only when let go
/// (`ModifierKey`).
#[must_use]
pub const fn modifier_key(key: u32) -> bool {
    matches!(
        key,
        vk::CONTROL | vk::LCONTROL | vk::RCONTROL | vk::SHIFT | vk::LSHIFT | vk::RSHIFT
    )
}

/// A mouse button (`VK_LBUTTON`, `VK_RBUTTON`, `VK_MBUTTON`, `VK_XBUTTON1`, `VK_XBUTTON2`).
#[must_use]
pub const fn mouse_key(key: u32) -> bool {
    matches!(
        key,
        vk::LBUTTON | vk::RBUTTON | vk::MBUTTON | vk::XBUTTON1 | vk::XBUTTON2
    )
}

/// A key with its modifiers from its name ("Ctrl+Q", "Shift+1", "Ctrl+Shift+E", "Q"); the key 0
/// when the name is not one (`ChordFromName`). "Ctrl+Shift" alone is two modifiers, not a key.
#[must_use]
pub fn chord_from_name(name: &str) -> Chord {
    let mut chord = Chord::default();
    let mut rest = name;
    while let Some(plus) = rest.find('+') {
        let part = &rest[..plus];
        let modifier = if part.len() == 4 && part.eq_ignore_ascii_case("Ctrl") {
            CTRL
        } else if part.len() == 5 && part.eq_ignore_ascii_case("Shift") {
            SHIFT
        } else {
            0
        };
        if modifier == 0 || chord.mods & modifier != 0 {
            return Chord::default();
        }
        chord.mods |= modifier;
        rest = &rest[plus + 1..];
    }
    chord.key = key_from_name(rest);
    if chord.mods != 0 && modifier_key(chord.key) {
        return Chord::default();
    }
    chord
}

/// The name of a key with its modifiers ("Ctrl+Shift+Q"); empty when the key has no name
/// (`ChordName`).
#[must_use]
pub fn chord_name(key: u32, mods: u32) -> String {
    let name = key_name(key);
    if name.is_empty() {
        return name;
    }
    let mut out = String::new();
    if mods & CTRL != 0 {
        out.push_str("Ctrl+");
    }
    if mods & SHIFT != 0 {
        out.push_str("Shift+");
    }
    out + &name
}

/// Whether a key from the keyboard hook (which tells left from right) is the key map's `profile_key`
/// ("Shift" matches both shift keys, "LShift" only the left one); 0 matches nothing (a joystick's
/// key that is not there) (`KeyMatches`).
#[must_use]
pub const fn key_matches(profile_key: u32, hook_key: u32) -> bool {
    if profile_key == 0 {
        return false;
    }
    if profile_key == hook_key {
        return true;
    }
    match profile_key {
        vk::SHIFT => hook_key == vk::LSHIFT || hook_key == vk::RSHIFT,
        vk::CONTROL => hook_key == vk::LCONTROL || hook_key == vk::RCONTROL,
        vk::MENU => hook_key == vk::LMENU || hook_key == vk::RMENU,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_and_function_keys() {
        assert_eq!(key_from_name("W"), u32::from(b'W'));
        assert_eq!(key_from_name("w"), u32::from(b'W'));
        assert_eq!(key_from_name("7"), u32::from(b'7'));
        assert_eq!(key_from_name("F1"), vk::F1);
        assert_eq!(key_from_name("f12"), vk::F12);
        assert_eq!(key_from_name("F24"), vk::F24);
        assert_eq!(key_from_name("F01"), vk::F1); // as the C++ reads it
        assert_eq!(key_from_name("F0"), 0);
        assert_eq!(key_from_name("F25"), 0);
        assert_eq!(key_from_name("Fx"), 0);
        assert_eq!(key_from_name("é"), 0);
        assert_eq!(key_from_name(""), 0);
    }

    #[test]
    fn named_keys_any_case() {
        assert_eq!(key_from_name("Space"), vk::SPACE);
        assert_eq!(key_from_name("space"), vk::SPACE);
        assert_eq!(key_from_name("LALT"), vk::LMENU);
        assert_eq!(key_from_name("XButton2"), vk::XBUTTON2);
        assert_eq!(key_from_name("Grave"), vk::OEM_3);
        assert_eq!(key_from_name("Numpad9"), vk::NUMPAD0 + 9);
        assert_eq!(key_from_name("Spac"), 0);
        assert_eq!(key_from_name("Spacebar"), 0);
        // Legacy bug K1: an embedded NUL matched "Tab" and read past its literal in the C++.
        assert_eq!(key_from_name("Tab\0x"), 0);
        assert_eq!(chord_from_name("Ctrl\0ab+Q"), Chord::default());
    }

    #[test]
    fn names_round_trip() {
        for key in 1..=0xFFu32 {
            let name = key_name(key);
            if !name.is_empty() {
                assert_eq!(key_from_name(&name), key, "{name}");
            }
        }
        assert_eq!(key_name(vk::F12), "F12");
        assert_eq!(key_name(vk::LMENU), "LAlt");
        assert_eq!(key_name(0), "");
        assert_eq!(key_name(0xFF), "");
    }

    #[test]
    fn chords() {
        assert_eq!(
            chord_from_name("Ctrl+Q"),
            Chord {
                key: u32::from(b'Q'),
                mods: CTRL
            }
        );
        assert_eq!(
            chord_from_name("shift+1"),
            Chord {
                key: u32::from(b'1'),
                mods: SHIFT
            }
        );
        assert_eq!(
            chord_from_name("Ctrl+Shift+E"),
            Chord {
                key: u32::from(b'E'),
                mods: CTRL | SHIFT
            }
        );
        assert_eq!(
            chord_from_name("Q"),
            Chord {
                key: u32::from(b'Q'),
                mods: 0
            }
        );
        assert_eq!(chord_from_name("Ctrl+Ctrl+Q"), Chord::default());
        assert_eq!(chord_from_name("Alt+Q"), Chord::default());
        assert_eq!(chord_from_name("Ctrl+Shift"), Chord::default());
        assert_eq!(chord_from_name("Ctrl+LShift"), Chord::default());
        assert_eq!(chord_from_name("Ctrl+"), Chord { key: 0, mods: CTRL });
        assert_eq!(chord_from_name("+Q"), Chord::default());
        // Alt is not a modifier of combinations: Ctrl+Alt is Alt with Ctrl, as in the C++.
        assert_eq!(
            chord_from_name("Ctrl+Alt"),
            Chord {
                key: vk::MENU,
                mods: CTRL
            }
        );
        assert_eq!(chord_name(u32::from(b'Q'), CTRL | SHIFT), "Ctrl+Shift+Q");
        assert_eq!(chord_name(u32::from(b'Q'), 0), "Q");
        assert_eq!(chord_name(0, CTRL), "");
        assert_eq!(chord_name(vk::LBUTTON, SHIFT), "Shift+LButton");
    }

    #[test]
    fn matching() {
        assert!(key_matches(vk::SHIFT, vk::LSHIFT) && key_matches(vk::SHIFT, vk::RSHIFT));
        assert!(!key_matches(vk::LSHIFT, vk::RSHIFT));
        assert!(key_matches(vk::CONTROL, vk::RCONTROL) && key_matches(vk::MENU, vk::LMENU));
        assert!(key_matches(u32::from(b'W'), u32::from(b'W')));
        assert!(!key_matches(0, 0));
        assert!(modifier_key(vk::LCONTROL) && !modifier_key(vk::LMENU));
        assert!(mouse_key(vk::XBUTTON1) && !mouse_key(vk::BACK));
    }
}
