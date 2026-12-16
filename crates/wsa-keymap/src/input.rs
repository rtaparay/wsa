// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the low-level hooks saw of the keyboard and the mouse buttons: which keys are down, whose
//! their releases are, the Ctrl+Shift+K shortcut and which keys the editor leaves to Windows. Port of
//! the key state of `legacy/src/keymap/Session.cpp` (`Session::held`, `modAlone`, `alt`, `altAlone`,
//! `win`, `passedDown`, `mouseTaken`, `ForgetReleasedModifiers`, `Mods`, `EditorTakes` and the
//! bookkeeping of `Through`), as plain logic.
//!
//! Fixed against the C++ (and there too):
//!
//! - K8: a mouse button pressed in the game and let go beside it counted as held, and its release as
//!   the game's, at its next press: the game then saw a release without a press.
//! - K9: Alt or Win let go after the editor closed counted as held when it opened again: Esc no longer
//!   left the editor, or no key reached it.

use crate::keys::{CTRL, SHIFT, modifier_key, mouse_key, vk};

/// A set of virtual keys (`std::bitset<256>`); keys past 255 are never in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct KeySet([u64; 4]);

impl KeySet {
    fn has(&self, key: u32) -> bool {
        self.0.get(key as usize / 64).is_some_and(|w| w >> (key % 64) & 1 != 0)
    }

    fn set(&mut self, key: u32, on: bool) {
        if let Some(w) = self.0.get_mut(key as usize / 64) {
            let bit = 1 << (key % 64);
            if on { *w |= bit } else { *w &= !bit }
        }
    }
}

const MOUSE_BUTTONS: [u32; 5] = [vk::LBUTTON, vk::RBUTTON, vk::MBUTTON, vk::XBUTTON1, vk::XBUTTON2];

/// What a key does to the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EditorStep {
    /// Windows must not see the key.
    pub taken: bool,
    /// The editor gets this key press, with these modifiers.
    pub press: Option<(u32, u32)>,
}

impl EditorStep {
    const WINDOWS: Self = Self {
        taken: false,
        press: None,
    };
}

/// The keyboard and the mouse buttons as the hooks saw them.
#[derive(Debug, Default)]
pub(crate) struct Keys {
    /// Down now (Ctrl and Shift make combinations).
    held: KeySet,
    /// Keys and buttons whose press the game saw: their release is its too.
    passed: KeySet,
    /// Mouse buttons the key map took over the game: their release is its, wherever it happens.
    taken: KeySet,
    /// The editor: Ctrl or Shift is held and no other key came meanwhile.
    mod_alone: bool,
    /// The editor leaves Windows its own keys: Alt is down...
    alt: bool,
    /// ...and no other key came meanwhile.
    alt_alone: bool,
    /// The Windows key is down.
    win: bool,
}

impl Keys {
    /// The release of a Ctrl or Shift is lost while Windows shows its secure desktop (Ctrl+Alt+Del,
    /// Win+L), where no hook sees keys, and Q would stay Ctrl+Q. Windows' own state (`is_down`) tells
    /// for one the game saw too; a modifier the key map took never reached it, so there only the hook
    /// knows (`ForgetReleasedModifiers`).
    pub(crate) fn forget_released(&mut self, is_down: impl Fn(u32) -> bool) {
        for key in [vk::LCONTROL, vk::RCONTROL, vk::LSHIFT, vk::RSHIFT] {
            if self.held.has(key) && self.passed.has(key) && !is_down(key) {
                self.held.set(key, false);
                self.passed.set(key, false);
            }
        }
    }

    /// A key or a button went down or up; true for the keyboard's auto-repeat.
    pub(crate) fn note(&mut self, key: u32, down: bool) -> bool {
        // A mouse button does not repeat: one that seems to was let go beside the game (K8).
        let repeat = down && !mouse_key(key) && self.held.has(key);
        self.held.set(key, down);
        repeat
    }

    /// Ctrl and Shift held now ([`CTRL`], [`SHIFT`]), either side (`Mods`).
    pub(crate) fn mods(&self) -> u32 {
        let any = |keys: [u32; 3]| keys.iter().any(|&k| self.held.has(k));
        let ctrl = any([vk::LCONTROL, vk::RCONTROL, vk::CONTROL]);
        let shift = any([vk::LSHIFT, vk::RSHIFT, vk::SHIFT]);
        (if ctrl { CTRL } else { 0 }) | (if shift { SHIFT } else { 0 })
    }

    /// The key that just went down makes Ctrl+Shift+K. The first press toggles the editor; the
    /// keyboard's auto-repeat is only swallowed: K held a little longer toggled the editor some 30
    /// times a second, so it flashed and ended open or closed by chance (#177, #179), and its repeats
    /// must not bind Ctrl+Shift+K in the editor either.
    pub(crate) fn is_editor_shortcut(&self, key: u32, down: bool) -> bool {
        down && key == u32::from(b'K') && self.mods() == CTRL | SHIFT
    }

    /// Whose the key is after the key map or the editor said so (`taken`): a key pressed before the
    /// key map took it goes up in the game too, so none is stuck there. True when the game must not
    /// see it.
    pub(crate) fn settle(&mut self, key: u32, down: bool, repeat: bool, taken: bool) -> bool {
        if down {
            if !taken {
                self.passed.set(key, true);
            } else if !repeat {
                self.passed.set(key, false); // a new press, the key map's (K8)
            }
            return taken;
        }
        if self.passed.has(key) {
            self.passed.set(key, false);
            return false;
        }
        taken
    }

    /// A key for the editor, which binds it to the chosen control, except Windows' own: the Windows
    /// key and whatever is pressed with it (Win+D, Win+Tab), Alt+Tab, Alt+Esc and Alt+F4. Switching
    /// away keeps the editor open for when the game comes back. Alt itself reaches Windows and binds on
    /// its release, when no other key came while it was held. Ctrl and Shift do the same, as a key
    /// pressed while they are held binds the combination (Ctrl+Q, #155) (`EditorTakes`).
    pub(crate) fn editor(&mut self, key: u32, down: bool, repeat: bool) -> EditorStep {
        if matches!(key, vk::LMENU | vk::RMENU | vk::MENU) {
            let mut press = None;
            if down {
                if !self.alt {
                    self.alt_alone = true;
                }
                self.alt = true;
                self.mod_alone = false; // AltGr is LCtrl with RAlt: it binds RAlt, not the Ctrl
            } else {
                if self.alt && self.alt_alone {
                    press = Some((key, 0));
                }
                self.alt = false;
                self.alt_alone = false;
            }
            return EditorStep { taken: false, press };
        }
        if down {
            self.alt_alone = false;
        }
        if matches!(key, vk::LWIN | vk::RWIN) {
            self.win = down;
            return EditorStep::WINDOWS;
        }
        if self.win || (self.alt && matches!(key, vk::TAB | vk::ESCAPE | vk::F4)) {
            return EditorStep::WINDOWS;
        }
        if modifier_key(key) {
            let mut press = None;
            if down && !repeat {
                // alone when no other Ctrl or Shift is down (two together bind nothing)
                self.mod_alone = [vk::LCONTROL, vk::RCONTROL, vk::LSHIFT, vk::RSHIFT]
                    .iter()
                    .all(|&other| other == key || !self.held.has(other));
            } else if !down {
                if self.mod_alone {
                    press = Some((key, 0));
                }
                self.mod_alone = false;
            }
            return EditorStep { taken: true, press };
        }
        if down {
            self.mod_alone = false;
        }
        EditorStep {
            taken: true,
            press: down.then(|| (key, self.mods())),
        }
    }

    /// The editor opens: a modifier held now binds nothing when it goes up, and Alt and the Windows key
    /// are as the hook saw them last (K9).
    pub(crate) fn editor_opens(&mut self) {
        self.mod_alone = false;
        self.alt_alone = false;
        self.alt = [vk::LMENU, vk::RMENU, vk::MENU].iter().any(|&k| self.held.has(k));
        self.win = self.held.has(vk::LWIN) || self.held.has(vk::RWIN);
    }

    /// A click binds its button: the modifier held meanwhile is not bound after it.
    pub(crate) fn clicked(&mut self) {
        self.mod_alone = false;
        self.alt_alone = false;
    }

    /// The key map took (or let go) a mouse button over the game.
    pub(crate) fn take_button(&mut self, key: u32, taken: bool) {
        self.taken.set(key, taken);
    }

    /// The key map took this mouse button: its release is its too, wherever it happens (the walk
    /// button let go beside the game).
    pub(crate) fn button_taken(&self, key: u32) -> bool {
        self.taken.has(key)
    }

    /// Nothing is hooked any more: nothing is known of any key or button.
    pub(crate) fn forget_all(&mut self) {
        *self = Self::default();
    }

    /// The mouse is not hooked any more (the keyboard is).
    pub(crate) fn forget_mouse(&mut self) {
        self.taken = KeySet::default();
        for button in MOUSE_BUTTONS {
            self.held.set(button, false);
            self.passed.set(button, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: u32 = b'K' as u32;
    const Q: u32 = b'Q' as u32;

    /// A key through the editor, as the session does.
    fn edit(keys: &mut Keys, key: u32, down: bool) -> EditorStep {
        let repeat = keys.note(key, down);
        keys.editor(key, down, repeat)
    }

    fn bound(taken: bool, key: u32, mods: u32) -> EditorStep {
        EditorStep {
            taken,
            press: Some((key, mods)),
        }
    }

    const SWALLOWED: EditorStep = EditorStep {
        taken: true,
        press: None,
    };

    #[test]
    fn modifiers_of_either_side() {
        let mut keys = Keys::default();
        assert_eq!(keys.mods(), 0);
        keys.note(vk::RCONTROL, true);
        assert_eq!(keys.mods(), CTRL);
        keys.note(vk::LSHIFT, true);
        assert_eq!(keys.mods(), CTRL | SHIFT);
        keys.note(vk::RCONTROL, false);
        assert_eq!(keys.mods(), SHIFT);
        assert!(!keys.note(999, true)); // out of the set: never held
        assert!(!keys.note(999, true));
    }

    #[test]
    fn the_shortcut_counts_its_first_press_only() {
        let mut keys = Keys::default();
        keys.note(vk::LCONTROL, true);
        assert!(!keys.note(K, true));
        assert!(!keys.is_editor_shortcut(K, true)); // Ctrl+K
        keys.note(K, false);
        keys.note(vk::RSHIFT, true);
        assert!(!keys.note(K, true));
        assert!(keys.is_editor_shortcut(K, true));
        assert!(keys.note(K, true)); // a repeat, still the shortcut's: swallowed
        assert!(keys.is_editor_shortcut(K, true));
        assert!(!keys.is_editor_shortcut(K, false));
        assert!(!keys.is_editor_shortcut(Q, true));
    }

    #[test]
    fn releases_go_where_the_press_went() {
        let mut keys = Keys::default();
        // Pressed before the key map took the key (the toggle turned it on meanwhile).
        assert!(!keys.settle(Q, true, false, false));
        assert!(keys.settle(Q, true, true, true)); // its repeats are taken...
        assert!(!keys.settle(Q, false, false, true)); // ...its release is the game's
        assert!(keys.settle(Q, false, false, true)); // a press that was taken: so is its release
        // K8: a right button pressed in the game and let go beside it, unseen.
        assert!(!keys.note(vk::RBUTTON, true));
        assert!(!keys.settle(vk::RBUTTON, true, false, false));
        let repeat = keys.note(vk::RBUTTON, true);
        assert!(!repeat);
        assert!(keys.settle(vk::RBUTTON, true, repeat, true));
        assert!(keys.settle(vk::RBUTTON, false, false, true));
    }

    #[test]
    fn modifiers_lost_on_the_secure_desktop_are_forgotten() {
        let mut keys = Keys::default();
        keys.note(vk::LCONTROL, true);
        keys.settle(vk::LCONTROL, true, false, false); // the game saw it
        keys.note(vk::LSHIFT, true); // the key map took it: only the hook knows
        keys.settle(vk::LSHIFT, true, false, true);
        keys.forget_released(|_| true);
        assert_eq!(keys.mods(), CTRL | SHIFT);
        keys.forget_released(|_| false);
        assert_eq!(keys.mods(), SHIFT);
    }

    #[test]
    fn the_editor_binds_keys_and_combinations() {
        let mut keys = Keys::default();
        assert_eq!(edit(&mut keys, Q, true), bound(true, Q, 0));
        assert_eq!(edit(&mut keys, Q, false), SWALLOWED);
        assert_eq!(edit(&mut keys, vk::LCONTROL, true), SWALLOWED);
        assert_eq!(edit(&mut keys, vk::LCONTROL, true), SWALLOWED); // auto-repeat
        assert_eq!(edit(&mut keys, Q, true), bound(true, Q, CTRL));
        edit(&mut keys, Q, false);
        assert_eq!(edit(&mut keys, vk::LCONTROL, false), SWALLOWED); // Ctrl was part of Ctrl+Q
        // Alone, it binds when let go.
        edit(&mut keys, vk::LSHIFT, true);
        assert_eq!(edit(&mut keys, vk::LSHIFT, false), bound(true, vk::LSHIFT, 0));
        // Two together bind nothing.
        edit(&mut keys, vk::LSHIFT, true);
        edit(&mut keys, vk::LCONTROL, true);
        assert_eq!(edit(&mut keys, vk::LCONTROL, false), SWALLOWED);
        assert_eq!(edit(&mut keys, vk::LSHIFT, false), SWALLOWED);
        // A click meanwhile: not bound after it.
        edit(&mut keys, vk::LSHIFT, true);
        keys.clicked();
        assert_eq!(edit(&mut keys, vk::LSHIFT, false), SWALLOWED);
    }

    #[test]
    fn the_editor_leaves_windows_its_keys() {
        let mut keys = Keys::default();
        // Alt alone binds on its release, and Windows sees it.
        assert_eq!(edit(&mut keys, vk::LMENU, true), EditorStep::WINDOWS);
        assert_eq!(edit(&mut keys, vk::LMENU, false), bound(false, vk::LMENU, 0));
        // Alt+Tab, Alt+F4, Alt+Esc are Windows' and bind nothing.
        edit(&mut keys, vk::LMENU, true);
        for key in [vk::TAB, vk::F4, vk::ESCAPE] {
            assert_eq!(edit(&mut keys, key, true), EditorStep::WINDOWS);
            assert_eq!(edit(&mut keys, key, false), EditorStep::WINDOWS);
        }
        assert_eq!(edit(&mut keys, vk::LMENU, false), EditorStep::WINDOWS);
        // AltGr comes as LCtrl and RAlt: it binds RAlt.
        edit(&mut keys, vk::LCONTROL, true);
        edit(&mut keys, vk::RMENU, true);
        assert_eq!(edit(&mut keys, vk::LCONTROL, false), SWALLOWED);
        assert_eq!(edit(&mut keys, vk::RMENU, false), bound(false, vk::RMENU, 0));
        // The Windows key and what comes with it.
        assert_eq!(edit(&mut keys, vk::LWIN, true), EditorStep::WINDOWS);
        assert_eq!(edit(&mut keys, u32::from(b'D'), true), EditorStep::WINDOWS);
        assert_eq!(edit(&mut keys, vk::LWIN, false), EditorStep::WINDOWS);
        assert_eq!(edit(&mut keys, vk::TAB, true), bound(true, vk::TAB, 0));
    }

    #[test]
    fn alt_let_go_after_the_editor_closed_is_not_held_in_the_next() {
        // K9: Esc stayed Alt+Esc in the C++.
        let mut keys = Keys::default();
        edit(&mut keys, vk::LMENU, true);
        edit(&mut keys, vk::LWIN, true);
        keys.note(vk::LMENU, false); // the editor is closed: its logic sees nothing
        keys.note(vk::LWIN, false);
        keys.editor_opens();
        assert_eq!(edit(&mut keys, vk::ESCAPE, true), bound(true, vk::ESCAPE, 0));
    }

    #[test]
    fn what_the_hooks_no_longer_see_is_forgotten() {
        let mut keys = Keys::default();
        keys.note(vk::LCONTROL, true);
        keys.note(vk::RBUTTON, true);
        keys.take_button(vk::RBUTTON, true);
        keys.forget_mouse();
        assert!(!keys.button_taken(vk::RBUTTON) && !keys.held.has(vk::RBUTTON));
        assert_eq!(keys.mods(), CTRL);
        keys.forget_all();
        assert_eq!(keys.mods(), 0);
    }
}
