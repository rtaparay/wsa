// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The keymapper's window over the game (on the session's watch thread). Port of
//! `legacy/src/keymap/Overlay.{h,cpp}`: its modes and what reaches the editor are here, the window in
//! [`crate::window`], the editor's logic in [`crate::editor`], the shapes in [`crate::view`] and the
//! drawing in [`crate::scene`].
//!
//! In play it draws the key map's controls over the game; while the mouse looks around it also hides
//! the cursor where the session holds it. In the editor, controls are added from a toolbar, dragged
//! onto the game's buttons with the mouse and given keys by pressing them. The game stays the
//! foreground window all along: the overlay never activates, and the editor gets its keys and the wheel
//! from the session's hooks. Drawn with Direct2D into a premultiplied DIB shown with
//! `UpdateLayeredWindow`, in the GUI's palette and fonts.
//!
//! Fixed against the C++ (and there too), K14: a drag whose mouse went away (Alt+Tab with the button
//! held) stayed on, and the control then followed the mouse with no button down.

use crate::draw::{Canvas, Graphics};
use crate::editor::{Editor, Step};
use crate::game_window::GameWindow;
use crate::profile::Profile;
use crate::scene;
use crate::view::View;
use crate::window::{self, Cursor, Message, Window};
use std::sync::Arc;
use wsa_lang::Catalog;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Hidden,
    Play,
    Edit,
}

/// What is shown in play.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Playing {
    pub profile: Profile,
    /// The key map is on (off: nothing is shown).
    pub enabled: bool,
    /// The cursor is held here (screen) for the look finger.
    pub hold: Option<(i32, i32)>,
    /// The skill whose key is held (its control's index): its range is drawn.
    pub aiming: Option<usize>,
}

/// The editor closed: the profile to save, or `None` when it was canceled.
pub(crate) type Closed = Option<Profile>;

/// The overlay.
pub(crate) struct Overlay {
    window: Option<Window>,
    graphics: Option<Graphics>,
    texts: Arc<Catalog<'static>>,
    mode: Mode,
    game: GameWindow,
    play: Playing,
    editor: Option<Editor>,
}

impl Overlay {
    /// With its window (not shown yet), or without one (nothing is ever shown).
    pub(crate) fn new(window: Option<Window>) -> Self {
        Self {
            window,
            graphics: Graphics::new(),
            texts: crate::texts::catalog(),
            mode: Mode::Hidden,
            game: GameWindow::default(),
            play: Playing::default(),
            editor: None,
        }
    }

    /// In play over `game` (`Play`).
    pub(crate) fn play(&mut self, game: &GameWindow, mut play: Playing) {
        if !play.profile.hints || !play.profile.moba() {
            play.aiming = None; // nothing would show it
        }
        if self.mode == Mode::Play && self.game == *game && self.play == play {
            return; // nothing that shows changed
        }
        let cursor_changed = self.play.hold.is_some() != play.hold.is_some();
        let (enabled, looking) = (play.enabled, play.hold.is_some());
        if self.mode != Mode::Play {
            self.texts = crate::texts::catalog(); // the language may have changed meanwhile
        }
        self.mode = Mode::Play;
        self.game = game.clone();
        self.play = play;
        self.render();
        // The cursor rests on the overlay and the hook keeps it still: no WM_SETCURSOR would come.
        if cursor_changed && enabled && self.window.is_some() {
            window::set_cursor(if looking { Cursor::Hidden } else { Cursor::Arrow });
        }
    }

    /// Nothing is shown; an open editor stays open for when its game comes back (`Hide`).
    pub(crate) fn hide(&mut self) {
        self.mode = Mode::Hidden;
        self.play.hold = None;
        if let Some(editor) = &mut self.editor {
            editor.cancel_drag(); // the button's release goes elsewhere (K14)
        }
        self.hide_window();
    }

    fn hide_window(&self) {
        if let Some(window) = &self.window {
            window.capture(false);
            window.hide();
        }
    }

    /// The editor for `profile` over `game` (`Edit`).
    pub(crate) fn edit(&mut self, game: &GameWindow, mut profile: Profile) {
        profile.package.clone_from(&game.package);
        self.editor = Some(Editor::new(profile));
        self.texts = crate::texts::catalog();
        self.game = game.clone();
        self.mode = Mode::Edit;
        self.play.hold = None;
        self.render();
    }

    /// Moves the editor with its game, or shows it again (`Follow`).
    pub(crate) fn follow(&mut self, game: &GameWindow) {
        if self.edited_package() != Some(&game.package) || (self.mode == Mode::Edit && self.game == *game) {
            return;
        }
        self.game = game.clone();
        self.mode = Mode::Edit;
        self.render();
    }

    /// The package whose key map is edited, `None` when the editor is closed (`Editing`,
    /// `EditedPackage`).
    pub(crate) fn edited_package(&self) -> Option<&str> {
        self.editor.as_ref().map(|e| e.profile().package.as_str())
    }

    /// Ends the editor as if Save or Cancel was clicked; `None` when it is not open (`Finish`).
    pub(crate) fn finish(&mut self, save: bool) -> Option<Closed> {
        let editor = self.editor.take()?;
        self.mode = Mode::Hidden;
        self.hide_window();
        Some(editor.finish(save))
    }

    fn after(&mut self, step: Step) -> Option<Closed> {
        if let (Some(window), Some(editor)) = (&self.window, &self.editor) {
            window.capture(editor.dragging());
        }
        match step {
            Step::Nothing => None,
            Step::Redraw => {
                self.render();
                None
            }
            Step::Close(save) => self.finish(save),
        }
    }

    /// Gives the editor something of the mouse, with the view it is drawn in.
    fn point(&mut self, act: impl FnOnce(&mut Editor, &View<'_>) -> Step) -> Option<Closed> {
        let (Some(editor), Some(graphics)) = (&mut self.editor, &self.graphics) else {
            return None;
        };
        let step = act(editor, &View::new(&self.game.content, graphics.fonts(), &self.texts));
        self.after(step)
    }

    /// The editor's keyboard, from the session's hooks (`EditorKey`).
    pub(crate) fn editor_key(&mut self, key: u32, mods: u32) -> Option<Closed> {
        let step = self.editor.as_mut()?.key(key, mods);
        self.after(step)
    }

    /// The editor's wheel, from the session's hook; whether it was the editor's (`EditorWheel`).
    pub(crate) fn editor_wheel(&mut self, at: (i32, i32), delta: i16) -> bool {
        if self.mode != Mode::Edit || !self.game.content.contains(at) {
            return false;
        }
        let Some(editor) = &mut self.editor else {
            return false;
        };
        let step = editor.wheel(delta > 0);
        self.after(step);
        true
    }

    fn cursor(&self) -> Cursor {
        if self.mode == Mode::Play && self.play.hold.is_some() {
            Cursor::Hidden
        } else if self.editor.as_ref().is_some_and(Editor::dragging) {
            Cursor::Move
        } else {
            Cursor::Arrow
        }
    }

    /// A message of its window (`OnMessage`): whether the overlay took it, and the editor's end.
    pub(crate) fn message(&mut self, message: Message) -> (bool, Option<Closed>) {
        let closed = match message {
            Message::SetCursor => {
                window::set_cursor(self.cursor());
                return (true, None);
            }
            Message::Wheel { message, wp, lp } => {
                // the game's, in play (the hook gives the editor its own)
                let to_game = self.mode == Mode::Play && self.game.window != 0;
                if to_game {
                    window::forward(self.game.window, message, wp, lp);
                }
                return (to_game, None);
            }
            _ if self.mode != Mode::Edit => return (false, None),
            Message::Press(at) => self.point(|e, v| e.press(v, at)),
            Message::Motion(at) => self.point(|e, v| e.motion(v, at)),
            Message::Release => self.point(|e, _| e.release()),
            Message::Click { button, at } => self.point(|e, v| e.click(v, button, at)),
            Message::CaptureLost => self.point(|e, _| {
                e.cancel_drag();
                Step::Nothing
            }),
        };
        (true, closed)
    }

    /// Draws what is shown now and puts it over the game (`Render`).
    fn render(&mut self) {
        let Some(graphics) = &mut self.graphics else {
            return;
        };
        graphics.set_dpi(self.game.dpi); // the editor measures with the fonts too
        let Some(window) = &self.window else {
            return;
        };
        let content = self.game.content;
        let editor = self.editor.as_ref().filter(|_| self.mode == Mode::Edit);
        let visible = editor.is_some() || (self.mode == Mode::Play && self.play.enabled);
        let draw = |canvas: &Canvas<'_>| {
            let view = View::new(&content, canvas.fonts(), &self.texts);
            match editor {
                Some(editor) => scene::draw_editor(canvas, view, editor),
                None => scene::draw_play(
                    canvas,
                    view,
                    scene::Play {
                        profile: &self.play.profile,
                        looking: self.play.hold.is_some(),
                        aiming: self.play.aiming,
                    },
                ),
            }
        };
        if !visible || content.is_empty() {
            window.hide();
        } else if let Some(source) = graphics.paint(content.width(), content.height(), draw) {
            window.present(source, &content);
        } else {
            window.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Action;
    use crate::geometry::Rect;
    use crate::keys::vk;

    fn game() -> GameWindow {
        GameWindow {
            window: 0,
            package: "com.example.game".into(),
            content: Rect::new(100, 100, 1700, 900),
            client: Rect::new(100, 50, 1700, 900),
            monitor: Rect::new(0, 0, 1920, 1080),
            dpi: 96,
        }
    }

    #[test]
    fn the_editor_lives_through_its_games_absence() {
        let mut o = Overlay::new(None);
        assert_eq!(o.finish(true), None);
        assert_eq!(o.editor_key(vk::RETURN, 0), None);
        o.edit(&game(), Profile::default());
        assert_eq!(o.edited_package(), Some("com.example.game"));
        assert!(!o.editor_wheel((10, 10), 120)); // beside the game
        assert!(o.editor_wheel((200, 200), 120));
        o.hide();
        assert!(!o.editor_wheel((200, 200), 120));
        assert_eq!(o.message(Message::Press((5, 5))), (false, None));
        let mut other = game();
        other.package = "com.other".into();
        o.follow(&other);
        assert_eq!(o.mode, Mode::Hidden);
        o.follow(&game());
        assert_eq!(o.mode, Mode::Edit);
        let saved = o.editor_key(vk::RETURN, 0).unwrap().unwrap();
        assert_eq!(saved.package, "com.example.game");
        assert_eq!(o.edited_package(), None);
    }

    #[test]
    fn a_drag_ends_with_the_capture() {
        // K14: the control went on following the mouse in the C++.
        let mut o = Overlay::new(None);
        o.edit(&game(), Profile::default());
        o.point(|e, _| e.act(Action::AddTap));
        o.message(Message::Press((800, 400)));
        assert_eq!(o.cursor(), Cursor::Move);
        assert_eq!(o.message(Message::CaptureLost), (true, None));
        assert_eq!(o.cursor(), Cursor::Arrow);
        o.message(Message::Press((800, 400)));
        o.hide(); // Alt+Tab with the button held
        o.follow(&game());
        o.message(Message::Motion((1000, 500)));
        let at = o.editor.as_ref().unwrap().profile().controls[0].at;
        assert_eq!((at.x, at.y), (0.5, 0.5));
    }

    #[test]
    fn the_cursor_hides_while_the_mouse_looks() {
        let mut o = Overlay::new(None);
        let play = |hold| Playing {
            enabled: true,
            hold,
            aiming: Some(3),
            ..Playing::default()
        };
        o.play(&game(), play(Some((900, 500))));
        assert_eq!((o.cursor(), o.play.aiming), (Cursor::Hidden, None));
        o.play(&game(), play(None));
        assert_eq!(o.cursor(), Cursor::Arrow);
        assert_eq!(o.message(Message::Release), (false, None));
    }
}
