// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::desk::NoKeyMap;
use crate::geometry::Rect;
use crate::profile::{ControlKind, parse_profile};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use wsa_proto::touch::{Contact, Frame, Op};

const K: u32 = b'K' as u32;
const Q: u32 = b'Q' as u32;

/// A desktop without Windows: what the session did to it.
#[derive(Default)]
struct Fake {
    cursor: Cell<(i32, i32)>,
    held: Cell<Option<(i32, i32)>>,
    keyboard: Cell<bool>,
    mouse: Cell<bool>,
    key_maps: RefCell<HashMap<String, Profile>>,
    broken: Cell<bool>,
}

struct FakeDesk(Rc<Fake>);

impl Desk for FakeDesk {
    fn cursor(&self) -> Option<(i32, i32)> {
        Some(self.0.cursor.get())
    }
    fn set_cursor(&self, at: (i32, i32)) {
        self.0.held.set(Some(at));
    }
    fn key_down(&self, _: u32) -> bool {
        true
    }
    fn hooked(&self, which: Hooked) -> bool {
        match which {
            Hooked::Keyboard => self.0.keyboard.get(),
            Hooked::Mouse => self.0.mouse.get(),
        }
    }
    fn hook(&mut self, which: Hooked, on: bool) {
        match which {
            Hooked::Keyboard => self.0.keyboard.set(on),
            Hooked::Mouse => self.0.mouse.set(on),
        }
    }
    fn link(&self) -> TouchLink {
        let link = TouchLink::detached();
        link.connect_for_test(2);
        link
    }
    fn load(&self, package: &str) -> Result<Profile, NoKeyMap> {
        self.0.key_maps.borrow().get(package).cloned().ok_or(NoKeyMap {
            file: self.0.broken.get(),
            why: "none".into(),
        })
    }
    fn save(&self, profile: &Profile) -> Result<(), String> {
        if self.0.broken.get() {
            return Err("disk full".into());
        }
        self.0
            .key_maps
            .borrow_mut()
            .insert(profile.package.clone(), profile.clone());
        Ok(())
    }
}

/// A session with the key maps of `maps` (package, controls), nothing in front.
fn session(maps: &[(&str, &str)]) -> (Session, Rc<Fake>) {
    let fake = Rc::new(Fake::default());
    for (package, controls) in maps {
        let text = format!(r#"{{"package":"{package}","controls":[{controls}]}}"#);
        let profile = parse_profile(text.as_bytes()).unwrap();
        fake.key_maps.borrow_mut().insert((*package).to_owned(), profile);
    }
    let shared = Arc::new(Shared::new().unwrap());
    (
        Session::new(shared, Box::new(FakeDesk(Rc::clone(&fake))), Overlay::new(None)),
        fake,
    )
}

/// A game window of 1000 x 500 below a 50-pixel caption, on a monitor that starts at 1920,0.
fn window(package: &str) -> GameWindow {
    GameWindow {
        window: 1,
        package: package.into(),
        content: Rect::new(2000, 150, 3000, 650),
        client: Rect::new(2000, 100, 3000, 650),
        monitor: Rect::new(1920, 0, 3920, 1000),
        dpi: 96,
    }
}

impl Session {
    fn press(&mut self, keys: &[u32]) {
        for &key in keys {
            self.through(key, true);
        }
    }

    fn let_go(&mut self, keys: &[u32]) {
        for &key in keys {
            self.through(key, false);
        }
    }

    fn shortcut(&mut self) {
        self.press(&[vk::LCONTROL, vk::LSHIFT, K]);
        self.let_go(&[K, vk::LSHIFT, vk::LCONTROL]);
    }

    fn click(&mut self, key: u32, down: bool, at: (i32, i32)) -> bool {
        self.mouse(MouseEvent::Button { key, down, at })
    }

    /// The next frame, as the frames' thread makes it.
    fn frame(&self) -> Vec<Contact> {
        let mut game = self.shared.lock();
        let game = &mut *game;
        let (content, display) = game.window.as_ref().unwrap().on_display();
        game.mapper
            .as_mut()
            .map(|m| m.frame(&content, display, 0))
            .unwrap_or_default()
    }

    fn sent(&self) -> Vec<Op> {
        let link = self.shared.lock().link.clone().unwrap();
        link.take_queued()
            .iter()
            .map(|m| Frame::decode(m).unwrap().op().unwrap())
            .collect()
    }

    fn mapped(&self) -> bool {
        self.shared.lock().mapper.is_some()
    }
}

const TAP: &str = r#"{"type":"tap","key":"Q","x":0.5,"y":0.5}"#;
const GAME: &str = "com.example.game";

#[test]
fn hooks_exist_only_while_they_serve() {
    let (mut s, fake) = session(&[(GAME, TAP)]);
    s.game_changed(None);
    assert!(!fake.keyboard.get() && !fake.mouse.get());
    s.game_changed(Some(&window("com.android.settings"))); // an Android app without a key map
    assert!(fake.keyboard.get() && !fake.mouse.get() && !s.mapped());
    assert!(s.shared.lock().link.is_none()); // no connection until a key map plays
    s.game_changed(Some(&window(GAME)));
    assert!(fake.keyboard.get() && fake.mouse.get() && s.mapped());
    assert_eq!(s.sent(), [Op::Target]);
    s.game_changed(Some(&window("com.android.settings")));
    assert!(fake.keyboard.get() && !fake.mouse.get() && !s.mapped());
    assert_eq!(s.sent(), [Op::Release, Op::Target]);
    s.game_changed(None);
    assert!(!fake.keyboard.get());
    assert!(s.sent().is_empty());
}

#[test]
fn keys_become_touches_on_the_games_display() {
    let (mut s, _) = session(&[(GAME, TAP)]);
    s.game_changed(Some(&window(GAME)));
    assert!(s.through(Q, true));
    let frame = s.frame();
    assert_eq!(frame.len(), 1);
    // 500,250 in the game is 2500,400 on screen, 580,400 on a display of 2000 x 1000.
    assert_eq!(
        (frame[0].x, frame[0].y),
        ((580 * 65536 / 2000) as u16, (400 * 65536 / 1000) as u16)
    );
    let mut moved = window(GAME);
    moved.content = moved.content.offset(100, 0);
    s.game_changed(Some(&moved)); // only moved: the key map goes on
    assert!(s.through(Q, false));
    assert!(!s.through(u32::from(b'X'), true) && !s.through(u32::from(b'X'), false));
}

#[test]
fn a_key_pressed_before_the_key_map_took_it_goes_up_in_the_game() {
    let (mut s, _) = session(&[(GAME, TAP)]);
    s.game_changed(Some(&window(GAME)));
    s.press(&[vk::F12]);
    s.let_go(&[vk::F12]); // off
    assert!(!s.through(Q, true));
    s.press(&[vk::F12]); // on again
    assert!(!s.through(Q, false));
}

#[test]
fn ctrl_shift_k_opens_the_editor_once_however_long_it_is_held() {
    let (mut s, fake) = session(&[(GAME, TAP)]);
    s.game_changed(Some(&window(GAME)));
    s.press(&[vk::LCONTROL, vk::LSHIFT]);
    for _ in 0..30 {
        assert!(s.through(K, true)); // swallowed, its repeats too (#177, #179)
    }
    assert_eq!(s.overlay.edited_package(), Some(GAME));
    s.let_go(&[K, vk::LSHIFT, vk::LCONTROL]);
    assert!(fake.mouse.get());
    assert!(s.through(Q, true)); // the editor's, not the game's
    assert!(s.frame().is_empty());
    s.let_go(&[Q]);
    s.shortcut();
    assert_eq!(s.overlay.edited_package(), None);
}

#[test]
fn the_editor_opens_for_an_app_without_a_key_map_and_saves_one() {
    let (mut s, fake) = session(&[]);
    s.shortcut(); // no app in front
    assert_eq!(s.overlay.edited_package(), None);
    s.game_changed(Some(&window(GAME)));
    s.shortcut();
    assert!(fake.mouse.get());
    // "+ Button" is the first of the toolbar; its click comes through the overlay's window.
    let x = (0..1000).step_by(10).find(|&x| {
        s.overlay.message(Message::Press((x, 30)));
        s.overlay.editor_key(u32::from(b'E'), 0);
        s.keys.mods() == 0 && s.overlay.message(Message::Release).0 && x > 60
    });
    assert!(x.is_some());
    let closed = s.overlay.editor_key(vk::RETURN, 0);
    s.editor_closed(closed);
    let saved = fake.key_maps.borrow()[GAME].clone();
    assert!(
        saved
            .controls
            .iter()
            .any(|c| c.kind == ControlKind::Tap && c.key == u32::from(b'E'))
    );
    assert!(s.mapped()); // in play at once
    assert_eq!(s.sent(), [Op::Target]);
}

#[test]
fn a_canceled_editor_leaves_the_key_map_and_windows_its_keys() {
    let (mut s, _) = session(&[(GAME, TAP)]);
    s.game_changed(Some(&window(GAME)));
    s.shortcut();
    assert!(!s.through(vk::LMENU, true));
    assert!(!s.through(vk::TAB, true) && !s.through(vk::TAB, false)); // Alt+Tab
    s.game_changed(None); // away: the editor stays open, hidden
    assert_eq!(s.overlay.edited_package(), Some(GAME));
    s.game_changed(Some(&window(GAME)));
    assert!(s.through(vk::ESCAPE, true));
    assert_eq!(s.overlay.edited_package(), None);
    assert!(s.through(Q, true));
    assert_eq!(s.frame().len(), 1);
}

#[test]
fn the_shortcut_over_another_app_saves_the_open_editor_and_opens_its_own() {
    // K11: the C++ only closed the editor left open for the other app.
    let (mut s, fake) = session(&[]);
    s.game_changed(Some(&window("com.first")));
    s.shortcut();
    s.game_changed(Some(&window("com.second")));
    assert_eq!(s.overlay.edited_package(), Some("com.first"));
    s.shortcut();
    assert_eq!(s.overlay.edited_package(), Some("com.second"));
    assert!(fake.key_maps.borrow().contains_key("com.first"));
}

#[test]
fn an_unsaved_key_map_does_not_play() {
    let (mut s, fake) = session(&[]);
    fake.broken.set(true);
    s.game_changed(Some(&window(GAME)));
    s.shortcut();
    s.shortcut();
    assert!(!s.mapped() && s.overlay.edited_package().is_none());
}

#[test]
fn the_free_cursor_clicks_with_a_finger() {
    let (mut s, fake) = session(&[(GAME, TAP)]);
    s.game_changed(Some(&window(GAME)));
    assert!(!s.click(vk::LBUTTON, true, (10, 10))); // beside the game: Windows'
    assert!(s.click(vk::LBUTTON, true, (2100, 250)));
    assert_eq!(s.frame().len(), 1);
    assert!(!s.mouse(MouseEvent::Move((2200, 250)))); // the cursor moves, and the finger with it
    assert_eq!(s.frame().len(), 1);
    assert!(s.click(vk::LBUTTON, false, (10, 10))); // its release is ours wherever it happens
    assert!(!s.frame()[0].is_down());
    assert!(!s.click(vk::RBUTTON, true, (2100, 250))); // no control has it: the overlay swallows it
    assert_eq!(fake.held.get(), None);
}

#[test]
fn a_walk_button_let_go_beside_the_game_stops_the_walk() {
    let walk = r#"{"type":"joystick","x":0.2,"y":0.7,"keys":[],"walk":"RButton"}"#;
    let (mut s, fake) = session(&[(GAME, walk)]);
    s.game_changed(Some(&window(GAME)));
    fake.cursor.set((2900, 400));
    assert!(!s.click(vk::RBUTTON, true, (100, 100)));
    assert!(s.click(vk::RBUTTON, true, (2900, 400)));
    s.frame();
    assert_eq!(s.frame().len(), 1); // toward the cursor
    assert!(!s.mouse(MouseEvent::Move((2500, 600))));
    assert_eq!(s.frame().len(), 1); // which it follows
    assert!(s.click(vk::RBUTTON, false, (100, 100)));
    assert!(!s.shared.lock().mapper.as_ref().unwrap().follows_cursor());
    assert!(!s.click(vk::RBUTTON, false, (100, 100)));
}

#[test]
fn the_cursor_is_held_while_the_mouse_looks() {
    let (mut s, fake) = session(&[(GAME, r#"{"type":"look","x":0.6,"y":0.5}"#)]);
    s.game_changed(Some(&window(GAME)));
    assert!(!s.mouse(MouseEvent::Move((2500, 400))));
    s.press(&[vk::OEM_3]);
    assert_eq!(fake.held.get(), Some((2500, 400)));
    s.frame();
    assert!(s.mouse(MouseEvent::Move((2510, 400)))); // taken: the cursor stays
    assert_eq!(s.frame().len(), 1);
    // K12: the window went to another place; the C++ held the cursor where it had been.
    let mut moved = window(GAME);
    moved.content = moved.content.offset(-1500, 0);
    s.game_changed(Some(&moved));
    assert_eq!(fake.held.get(), Some((1000, 400)));
    s.press(&[vk::LMENU]);
    assert_eq!(s.hold, None);
    s.let_go(&[vk::LMENU]);
    assert_eq!(s.hold, Some((1000, 400)));
    s.shortcut(); // the editor frees it
    assert_eq!(s.hold, None);
}

#[test]
fn frames_go_out_until_the_stop() {
    let (mut s, _) = session(&[(GAME, TAP)]);
    s.game_changed(Some(&window(GAME)));
    s.sent();
    let shared = Arc::clone(&s.shared);
    let frames = std::thread::spawn(move || run_frames(&shared));
    s.press(&[Q]);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut sent = Vec::new();
    while sent.is_empty() && std::time::Instant::now() < end {
        std::thread::yield_now();
        sent = s.sent();
    }
    assert_eq!(sent, [Op::Contacts]);
    s.shared.stopped.set();
    frames.join().unwrap();
}

#[test]
fn a_thread_without_a_session_takes_nothing() {
    assert!(!keyboard(Q, true));
    assert!(!mouse(MouseEvent::Move((0, 0))));
    assert!(!window_message(Message::Release));
}

#[test]
#[ignore = "hooks this desktop's keyboard and mouse and connects to the installed WSA, for a minute"]
fn plays_the_key_maps_of_this_user() {
    wsa_core::hooks::set_log_sink(Some(|line| eprintln!("{line}")));
    let source = wsa_hyperv::StopSource::new();
    let token = source.token();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(60));
        source.request_stop();
    });
    run(&token);
    stopper.join().unwrap();
}
