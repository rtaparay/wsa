// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The keymapper at work. Port of `legacy/src/keymap/Session.{h,cpp}`. It follows the foreground window
//! ([`crate::watch`]); while an Android game with a key map ([`crate::profile`]) is in front, keyboard
//! and mouse go through low-level hooks ([`crate::desk`]) into the game's [`Mapper`], and its frames go
//! to Android's touchscreen ([`TouchLink`]), at most one per display frame (the compositor's clock), at
//! once when no finger is down. The hooks exist only while such a game is in front; everything else
//! reaches Windows untouched.
//!
//! Fixed against the C++ (and there too):
//!
//! - K11: Ctrl+Shift+K over another app than the one whose key map was left open only saved that one;
//!   now it also opens the editor for the app in front.
//! - K12: the game's window moved (to another monitor, into full screen) while the mouse looked around:
//!   the cursor stayed held where the window had been, visible and clicking there.

use crate::desk::{Desk, Hooked, MouseEvent, Windows};
use crate::game_window::GameWindow;
use crate::input::Keys;
use crate::keys::{key_name, mouse_key, vk};
use crate::mapper::Mapper;
use crate::overlay::{Closed, Overlay, Playing};
use crate::profile::Profile;
use crate::sys::{Event, FrameClock, PhysicalPixels, tick_count};
use crate::touch_link::TouchLink;
use crate::watch::watch_game_window;
use crate::window::{Message, Window};
use std::cell::RefCell;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use wsa_core::hooks::log;
use wsa_hyperv::StopToken;

/// What the frames' thread shares with the hooks.
#[derive(Debug, Default)]
struct Game {
    /// Connected from the first game with a key map on (kept to the end).
    link: Option<Arc<TouchLink>>,
    /// The Android app in front.
    window: Option<GameWindow>,
    /// Its key map, if it has one.
    mapper: Option<Mapper>,
}

#[derive(Debug)]
struct Shared {
    game: Mutex<Game>,
    /// The mapper changed.
    input: Event,
    stopped: Event,
}

impl Shared {
    fn new() -> Option<Self> {
        Some(Self {
            game: Mutex::default(),
            input: Event::new(false)?,
            stopped: Event::new(true)?,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Game> {
        self.game.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The watch thread's own: the hooks, the windows' notices and the overlay run on it.
struct Session {
    shared: Arc<Shared>,
    desk: Box<dyn Desk>,
    overlay: Overlay,
    keys: Keys,
    /// The cursor is held here for the look finger.
    hold: Option<(i32, i32)>,
    /// The free cursor's finger is down: its release is ours, wherever it happens.
    pointer_down: bool,
    /// The package in front, empty when none.
    front: String,
}

thread_local! {
    /// The session of this thread, for the hooks and the overlay's window.
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

/// Runs `act` on this thread's session; `None` when there is none, or it is at work already (a message
/// Windows delivered meanwhile: it goes its normal way).
fn with_session<R>(act: impl FnOnce(&mut Session) -> R) -> Option<R> {
    SESSION.with(|session| session.try_borrow_mut().ok()?.as_mut().map(act))
}

/// A key from the keyboard's hook; true when the game must not see it.
pub(crate) fn keyboard(key: u32, down: bool) -> bool {
    with_session(|s| s.through(key, down)).unwrap_or(false)
}

/// The mouse from its hook; true when the game must not see it.
pub(crate) fn mouse(event: MouseEvent) -> bool {
    with_session(|s| s.mouse(event)).unwrap_or(false)
}

/// A message of the overlay's window; whether it was taken.
pub(crate) fn window_message(message: Message) -> bool {
    with_session(|s| {
        let (taken, closed) = s.overlay.message(message);
        s.editor_closed(closed);
        taken
    })
    .unwrap_or(false)
}

impl Session {
    fn new(shared: Arc<Shared>, desk: Box<dyn Desk>, overlay: Overlay) -> Self {
        Self {
            shared,
            desk,
            overlay,
            keys: Keys::default(),
            hold: None,
            pointer_down: false,
            front: String::new(),
        }
    }

    /// The editor is open for the app in front.
    fn editing_front(&self) -> bool {
        !self.front.is_empty() && self.overlay.edited_package() == Some(&self.front)
    }

    /// What the overlay shows: the editor, the key map in play, or nothing (`ShowOverlay`).
    fn show_overlay(&mut self) {
        let (window, playing) = {
            let game = self.shared.lock();
            let playing = game.mapper.as_ref().map(|mapper| Playing {
                profile: mapper.profile().clone(),
                enabled: mapper.enabled(),
                hold: self.hold,
                aiming: mapper.aiming_skill(),
            });
            (game.window.clone(), playing)
        };
        let editing = self.overlay.edited_package().is_some();
        match (window, playing) {
            (Some(window), _) if self.editing_front() => self.overlay.follow(&window),
            (Some(window), Some(playing)) if !editing => self.overlay.play(&window, playing),
            _ => self.overlay.hide(),
        }
    }

    /// The cursor stays in the middle of the game while the mouse looks around: the hook takes every
    /// movement, so the cursor does not move and each one is the distance from there. The overlay owns
    /// the pixel it rests on, which hides it (`HoldCursor`).
    fn hold_cursor(&mut self) {
        let hold = {
            let game = self.shared.lock();
            let looking = game.mapper.as_ref().is_some_and(Mapper::looking) && !self.editing_front();
            game.window
                .as_ref()
                .filter(|_| looking)
                .map(|window| window.content.middle())
        };
        if hold == self.hold {
            return; // and the window did not move either (K12)
        }
        self.hold = hold;
        self.show_overlay();
        if let Some(at) = hold {
            self.desk.set_cursor(at);
        }
    }

    /// The keyboard is hooked while an Android app is in front (Ctrl+Shift+K opens the editor for any),
    /// the mouse while its key map plays or is edited. Nothing is hooked otherwise (`Hook`).
    fn hook(&mut self) {
        let mapped = self.shared.lock().mapper.is_some();
        let keyboard = !self.front.is_empty();
        let mouse = keyboard && (mapped || self.editing_front());
        if !keyboard && self.desk.hooked(Hooked::Keyboard) {
            self.keys.forget_all();
        }
        self.desk.hook(Hooked::Keyboard, keyboard);
        if !mouse && self.desk.hooked(Hooked::Mouse) {
            self.pointer_down = false;
            self.keys.forget_mouse();
        }
        self.desk.hook(Hooked::Mouse, mouse);
    }

    /// Everything that depends on the game, the key map or the editor.
    fn update(&mut self) {
        self.hook();
        self.hold_cursor();
        self.show_overlay();
        self.shared.input.set();
    }

    /// Ctrl+Shift+K: the editor for the app in front opens, or closes saving (`ToggleEditor`).
    fn toggle_editor(&mut self) {
        let front = self.editing_front();
        let closed = self.overlay.finish(true); // one left open for another app is saved too (K11)
        self.editor_closed(closed);
        if front {
            return;
        }
        let window = {
            let mut game = self.shared.lock();
            if let Some(mapper) = &mut game.mapper {
                mapper.reset(); // its fingers are lifted while the key map is edited
            }
            game.window.clone()
        };
        self.pointer_down = false;
        self.keys.editor_opens();
        let Some(window) = window else {
            return;
        };
        let profile = self.desk.load(&window.package).unwrap_or_else(|none| {
            if none.file {
                log(&format!("keymapper: {} - editing a new key map", none.why));
            }
            Profile::default()
        });
        log(&format!("keymapper: editing the key map of {}", window.package));
        self.overlay.edit(&window, profile);
        self.update();
    }

    /// The editor closed: a saved key map is in play at once (`EditorDone`).
    fn editor_closed(&mut self, closed: Option<Closed>) {
        let Some(saved) = closed else {
            return;
        };
        if let Some(profile) = saved {
            match self.desk.save(&profile) {
                Err(e) => log(&format!("keymapper: the key map was not saved: {e}")),
                Ok(()) => {
                    log(&format!(
                        "keymapper: key map of {} saved ({} controls)",
                        profile.package,
                        profile.controls.len()
                    ));
                    self.play_key_map(profile);
                }
            }
        }
        self.update();
    }

    /// `profile` plays when its app is in front, its fingers going to Android's touchscreen.
    fn play_key_map(&mut self, profile: Profile) {
        let mut game = self.shared.lock();
        if game.window.as_ref().is_none_or(|w| w.package != profile.package) {
            return;
        }
        let link = game.link.get_or_insert_with(|| Arc::new(self.desk.link()));
        link.set_target(&profile.package);
        game.mapper = Some(Mapper::new(profile));
    }

    /// A key or button through the editor or the mapper; true when the game must not see it
    /// (`Through`).
    fn through(&mut self, key: u32, down: bool) -> bool {
        self.keys.forget_released(|key| self.desk.key_down(key));
        let repeat = self.keys.note(key, down);
        let mut taken = false;
        if self.keys.is_editor_shortcut(key, down) && !self.front.is_empty() {
            if !repeat {
                self.toggle_editor();
            }
            taken = true;
        } else if self.editing_front() {
            if !mouse_key(key) {
                let step = self.keys.editor(key, down, repeat);
                if let Some((key, mods)) = step.press {
                    let closed = self.overlay.editor_key(key, mods);
                    self.editor_closed(closed);
                }
                taken = step.taken;
            } else if down {
                self.keys.clicked(); // clicks go to the overlay itself
            }
        } else {
            let cursor = self.desk.cursor();
            let mut game = self.shared.lock();
            let place = cursor.zip(game.window.as_ref()).map(|(at, w)| w.content.place(at));
            if let Some(mapper) = &mut game.mapper {
                if let Some(place) = place {
                    mapper.set_cursor(place); // walking and skills aim at the cursor
                }
                taken = mapper.button(key, down, self.keys.mods());
            }
        }
        let taken = self.keys.settle(key, down, repeat, taken);
        self.shared.input.set();
        self.hold_cursor();
        self.show_overlay(); // the key map turned on or off (nothing is drawn when nothing changed)
        taken
    }

    /// The mouse; true when the game must not see it (`OnMouse`).
    fn mouse(&mut self, event: MouseEvent) -> bool {
        match event {
            MouseEvent::Move(at) => self.mouse_moved(at),
            MouseEvent::Wheel { at, delta } => self.editing_front() && self.overlay.editor_wheel(at, delta),
            MouseEvent::Button { key, down, at } => self.mouse_button(key, down, at),
        }
    }

    fn mouse_moved(&mut self, at: (i32, i32)) -> bool {
        let mut changed = self.hold.is_some();
        {
            let mut game = self.shared.lock();
            let game = &mut *game;
            if let (Some(mapper), Some(window)) = (&mut game.mapper, &game.window) {
                let place = window.content.place(at);
                if self.pointer_down {
                    mapper.pointer_move(place); // the cursor's finger follows it: a drag
                    changed = true;
                }
                if mapper.follows_cursor() {
                    mapper.set_cursor(place); // the hero walks toward it, or a skill aims at it
                    changed = true;
                }
                if let Some(hold) = self.hold {
                    mapper.motion(at.0 - hold.0, at.1 - hold.1);
                }
            }
        }
        if changed {
            self.shared.input.set();
        }
        self.hold.is_some()
    }

    fn mouse_button(&mut self, key: u32, down: bool, at: (i32, i32)) -> bool {
        let editing = self.editing_front();
        let (place, in_game, playing) = {
            let game = self.shared.lock();
            let content = game.window.as_ref().map(|w| w.content);
            (
                content.map(|c| c.place(at)).unwrap_or_default(),
                content.is_some_and(|c| c.contains(at)),
                game.mapper.as_ref().is_some_and(Mapper::enabled),
            )
        };
        // A free cursor outside the game (the taskbar, WsaClient's caption, another window) is not the
        // key map's, except the release of a click that began in the game...
        let pointer_up = key == vk::LBUTTON && !down && self.pointer_down;
        // ...and the release of a button the key map took (the walk button let go beside the game).
        let taken_up = !down && self.keys.button_taken(key);
        if self.hold.is_none() && !editing && !in_game && !pointer_up && !taken_up {
            return false;
        }
        let mut taken = self.through(key, down);
        self.keys.take_button(key, down && taken && !editing);
        if !taken && key == vk::LBUTTON && !editing && self.hold.is_none() {
            // The free cursor clicks with a finger of the keys' touchscreen where it points
            // (Mapper::pointer): a click through WsaClient would cancel the fingers of held keys.
            let mut game = self.shared.lock();
            if down && playing && in_game && game.mapper.is_some() {
                self.pointer_down = true;
                taken = true;
            } else if pointer_up {
                self.pointer_down = false;
                taken = true;
            }
            if taken && let Some(mapper) = &mut game.mapper {
                mapper.pointer(down, place);
            }
        }
        if taken {
            self.shared.input.set();
        }
        taken
    }

    /// An Android app came to the front, moved, or left (`None`). Its key map is read anew each time it
    /// comes to the front, so an edited file counts from the next time (`OnGame`).
    fn game_changed(&mut self, window: Option<&GameWindow>) {
        let package = window.map_or("", |w| w.package.as_str());
        let arrived = window.is_some() && package != self.front; // not only moved or resized
        package.clone_into(&mut self.front);
        {
            let mut game = self.shared.lock();
            game.window = window.cloned();
            if (arrived || window.is_none()) && game.mapper.take().is_some() {
                if let Some(link) = &game.link {
                    link.release_all();
                }
                self.pointer_down = false;
            }
        }
        if arrived {
            match self.desk.load(package) {
                Ok(profile) => {
                    log(&format!(
                        "keymapper: {package} in front, {} controls (toggle {})",
                        profile.controls.len(),
                        key_name(profile.toggle)
                    ));
                    self.play_key_map(profile);
                }
                Err(none) if none.file => log(&format!("keymapper: {}", none.why)),
                Err(_) => {}
            }
        }
        if window.is_some()
            && let Some(link) = &self.shared.lock().link
        {
            // Android puts the touchscreen on the display of the app in front (a monitor each).
            link.set_target(package);
        }
        self.update();
    }
}

/// Frames to Android (`RunFrames`): at once when nothing is down (a tap is not delayed), then on the
/// compositor's clock while fingers are down (the mouse moves a thousand times a second; Android takes
/// one frame per display frame). After a frame that changed nothing, the next change goes out at once
/// too: a turn of the camera starts without waiting for the display's next frame (#143). After a frame
/// that put a finger down, the next waits a whole display frame: a tick can come a moment after that
/// frame, and the game would see the touch begin and move in one of its frames, so a skill's quick press
/// would begin beside the skill's button.
fn run_frames(shared: &Shared) {
    let _pixels = PhysicalPixels::new(); // the display in physical pixels
    let mut clock = FrameClock::new();
    let mut quiet = false; // the last frame changed nothing
    let mut began = false; // the last frame put a finger down
    loop {
        let busy = shared.lock().mapper.as_ref().is_some_and(Mapper::busy);
        if busy {
            if began && !clock.tick(&shared.stopped, None) {
                return;
            }
            if !clock.tick(&shared.stopped, quiet.then_some(&shared.input)) {
                return;
            }
        } else if Event::wait_either(&shared.stopped, &shared.input) {
            return;
        }
        let (frame, link) = {
            let mut game = shared.lock();
            let game = &mut *game;
            let mut frame = Vec::new();
            began = false;
            if let (Some(mapper), Some(window)) = (&mut game.mapper, &game.window) {
                let (content, display) = window.on_display();
                frame = mapper.frame(&content, display, tick_count());
                began = mapper.began();
            }
            (frame, game.link.clone())
        };
        quiet = frame.is_empty();
        if let Some(link) = link.filter(|_| !quiet) {
            link.send(&frame);
        }
    }
}

/// Runs the keymapper on the calling thread until `stop` (`RunKeymapper`). Administrator (the Hyper-V
/// socket to Android). One at a time on a thread.
pub fn run(stop: &StopToken) {
    // Physical pixels everywhere: the overlay's window, the cursor, the hooks' points.
    let _pixels = PhysicalPixels::new();
    let Some(shared) = Shared::new().map(Arc::new) else {
        log("keymapper: Windows has no more events");
        return;
    };
    let session = Session::new(
        Arc::clone(&shared),
        Box::new(Windows::default()),
        Overlay::new(Window::new()),
    );
    SESSION.set(Some(session));
    let frames = std::thread::Builder::new().name("keymapper frames".into()).spawn({
        let shared = Arc::clone(&shared);
        move || run_frames(&shared)
    });
    match &frames {
        Err(e) => log(&format!("keymapper: no thread for its frames ({e})")),
        Ok(_) => {
            let on_stop = stop.on_stop({
                let shared = Arc::clone(&shared);
                move || shared.stopped.set()
            });
            watch_game_window(stop, |window| {
                with_session(|s| s.game_changed(window));
            });
            drop(on_stop);
        }
    }
    // The hooks go with the session's desk, and its window; the messages that brings find no session.
    let session = SESSION.take();
    drop(session);
    shared.stopped.set();
    if let Ok(frames) = frames {
        let _ = frames.join();
    }
    let link = shared.lock().link.take();
    if let Some(link) = link {
        link.release_all();
    }
}

#[cfg(test)]
mod tests;
