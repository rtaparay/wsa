// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::keys::{CTRL, SHIFT, vk};
use crate::profile::parse_profile;

/// A game of 1000 x 500 pixels that fills its display.
const GAME: Rect = Rect::new(0, 0, 1000, 500);
const DISPLAY: (i32, i32) = (1000, 500);

const Q: u32 = b'Q' as u32;
const W: u32 = b'W' as u32;
const D: u32 = b'D' as u32;

fn mapper(controls: &str) -> Mapper {
    let text = format!("{{\"perspective\":1,\"walkSpeed\":0.5,\"heroX\":0.5,\"heroY\":0.5,\"controls\":[{controls}]}}");
    Mapper::new(parse_profile(text.as_bytes()).unwrap())
}

impl Mapper {
    /// The next frame as (slot, down, x pixel, y pixel).
    fn step(&mut self, now: u64) -> Vec<(u8, bool, i32, i32)> {
        self.frame(&GAME, DISPLAY, now)
            .iter()
            .map(|c| {
                let pixel = |v: u16, size: f64| (f64::from(v) * size / 65536.0).round() as i32;
                (c.slot, c.is_down(), pixel(c.x, 1000.0), pixel(c.y, 500.0))
            })
            .collect()
    }
}

const TAP: &str = r#"{"type":"tap","key":"Q","x":0.2,"y":0.4}"#;
const JOYSTICK_KEYS: &str = r#"{"type":"joystick","x":0.2,"y":0.6,"radius":0.1}"#;
const LOOK_AT_MIDDLE: &str = r#"{"type":"look","x":0.5,"y":0.5}"#;

#[test]
fn a_held_button_is_one_touch() {
    let mut m = mapper(TAP);
    assert!(!m.busy());
    assert!(m.button(Q, true, 0));
    assert!(m.busy());
    assert_eq!(m.step(0), [(2, true, 200, 200)]);
    assert!(m.began());
    assert!(m.button(Q, true, 0)); // auto-repeat
    assert!(m.step(16).is_empty());
    assert!(!m.began());
    assert!(m.button(Q, false, 0));
    assert_eq!(m.step(32), [(2, false, 200, 200)]);
    assert!(!m.busy());
    assert!(m.step(48).is_empty());
    assert!(!m.button(u32::from(b'X'), true, 0)); // no control has it
}

#[test]
fn a_press_shorter_than_a_frame_still_touches() {
    let mut m = mapper(TAP);
    m.button(Q, true, 0);
    m.button(Q, false, 0);
    assert_eq!(m.step(0), [(2, true, 200, 200)]);
    assert_eq!(m.step(16), [(2, false, 200, 200)]);
    assert!(!m.busy());
}

#[test]
fn pressed_again_before_a_frame_is_a_new_touch() {
    // K6: the C++ went on with the first touch.
    let mut m = mapper(TAP);
    m.button(Q, true, 0);
    m.step(0);
    m.button(Q, false, 0);
    m.button(Q, true, 0);
    assert_eq!(m.step(16), [(2, false, 200, 200)]);
    assert_eq!(m.step(32), [(2, true, 200, 200)]);
    assert!(m.step(48).is_empty());
    m.button(Q, false, 0);
    assert_eq!(m.step(64), [(2, false, 200, 200)]);
}

#[test]
fn a_timed_tap_lifts_by_itself() {
    let mut m = mapper(r#"{"type":"tap","key":"Q","x":0.2,"y":0.4,"duration":50}"#);
    m.button(Q, true, 0);
    assert_eq!(m.step(100), [(2, true, 200, 200)]);
    m.button(Q, false, 0); // its release does not lift it
    assert!(m.step(149).is_empty());
    assert_eq!(m.step(150), [(2, false, 200, 200)]);
    // Held, its repeats are no new press.
    m.button(Q, true, 0);
    m.step(200);
    m.button(Q, true, 0);
    assert_eq!(m.step(260), [(2, false, 200, 200)]);
    m.button(Q, true, 0);
    assert!(m.step(270).is_empty());
    // Pressed again while its finger is down: lifted first.
    m.button(Q, false, 0);
    m.button(Q, true, 0);
    m.step(300);
    m.button(Q, false, 0);
    m.button(Q, true, 0);
    assert_eq!(m.step(310), [(2, false, 200, 200)]);
    assert_eq!(m.step(320), [(2, true, 200, 200)]);
    assert!(m.step(360).is_empty());
    assert_eq!(m.step(370), [(2, false, 200, 200)]);
}

#[test]
fn a_swipe_moves_and_lifts_at_its_end() {
    let mut m = mapper(r#"{"type":"swipe","key":"Q","x":0.2,"y":0.4,"toX":0.4,"toY":0.4,"duration":100}"#);
    m.button(Q, true, 0);
    assert_eq!(m.step(0), [(2, true, 200, 200)]);
    m.button(Q, false, 0);
    assert_eq!(m.step(50), [(2, true, 300, 200)]);
    assert_eq!(m.step(100), [(2, true, 400, 200)]);
    assert_eq!(m.step(116), [(2, false, 400, 200)]);
    assert!(!m.busy());
}

#[test]
fn the_joystick_touches_its_centre_first() {
    let mut m = mapper(JOYSTICK_KEYS);
    assert!(m.button(W, true, 0));
    assert_eq!(m.step(0), [(0, true, 200, 300)]);
    assert!(m.began());
    assert_eq!(m.step(16), [(0, true, 200, 250)]); // radius 0.1 of 500
    m.button(D, true, 0);
    let diagonal = 50.0 * 0.5f64.sqrt();
    assert_eq!(
        m.step(32),
        [(
            0,
            true,
            (200.0 + diagonal).round() as i32,
            (300.0 - diagonal).round() as i32
        )]
    );
    m.button(u32::from(b'S'), true, 0); // up and down cancel out
    assert_eq!(m.step(48), [(0, true, 250, 300)]);
    for key in *b"WSD" {
        m.button(u32::from(key), false, 0);
    }
    assert_eq!(m.step(64), [(0, true, 200, 300)]); // back to its centre
    assert_eq!(m.step(80), [(0, false, 200, 300)]);
}

#[test]
fn eight_taps_at_once_and_the_ninth_waits_for_a_finger() {
    let controls: Vec<String> = (1..=9)
        .map(|n| format!(r#"{{"type":"tap","key":"{n}","x":0.{n},"y":0.5}}"#))
        .collect();
    let mut m = mapper(&controls.join(","));
    let key = |n: u32| u32::from(b'0') + n;
    for n in 1..=9 {
        assert!(m.button(key(n), true, 0));
    }
    let slots: Vec<u8> = m.step(0).iter().map(|c| c.0).collect();
    assert_eq!(slots, [2, 3, 4, 5, 6, 7, 8, 9]);
    m.button(key(1), false, 0);
    m.step(16);
    assert!(m.button(key(9), true, 0)); // its auto-repeat
    assert_eq!(m.step(32), [(2, true, 900, 250)]);
}

#[test]
fn combinations_take_the_key_of_the_plain_binding() {
    let mut m = mapper(&format!(
        r#"{TAP},{{"type":"tap","key":"Ctrl+Q","x":0.4,"y":0.4}},{{"type":"tap","key":"Ctrl+W","x":0.8,"y":0.4}},{JOYSTICK_KEYS}"#
    ));
    m.button(Q, true, CTRL);
    assert_eq!(m.step(0), [(2, true, 400, 200)]);
    m.button(Q, false, 0); // Ctrl let go first: the release is the combination's
    assert_eq!(m.step(16), [(2, false, 400, 200)]);
    m.button(Q, true, SHIFT); // no Shift+Q: the plain one's
    assert_eq!(m.step(32), [(2, true, 200, 200)]);
    m.button(Q, false, SHIFT);
    m.step(48);
    m.button(W, true, CTRL); // the joystick does not move
    assert_eq!(m.step(64), [(2, true, 800, 200)]);
    m.button(W, false, CTRL);
    m.step(80);
    m.button(W, true, 0);
    assert_eq!(m.step(96), [(0, true, 200, 300)]);
}

#[test]
fn repeats_stay_with_the_combination_they_began_as() {
    // K5: with Ctrl let go first, Q's auto-repeat pressed the plain Q (and W the joystick) in the C++.
    let mut m = mapper(&format!(
        r#"{TAP},{{"type":"tap","key":"Ctrl+Q","x":0.4,"y":0.4}},{{"type":"tap","key":"Ctrl+W","x":0.8,"y":0.4}},{JOYSTICK_KEYS}"#
    ));
    m.button(Q, true, CTRL);
    m.step(0);
    assert!(m.button(Q, true, 0));
    assert!(m.step(16).is_empty());
    m.button(Q, false, 0);
    assert_eq!(m.step(32), [(2, false, 400, 200)]);
    m.button(W, true, CTRL);
    m.step(48);
    assert!(m.button(W, true, 0));
    assert!(m.step(64).is_empty());
}

#[test]
fn the_toggle_turns_it_off_and_lifts_everything() {
    let mut m = mapper(&format!("{TAP},{JOYSTICK_KEYS}"));
    m.button(Q, true, 0);
    m.button(W, true, 0);
    m.step(0);
    m.step(16);
    assert!(m.button(vk::F12, true, 0));
    assert!(m.button(vk::F12, true, 0)); // auto-repeat
    assert!(!m.enabled());
    assert!(m.button(vk::F12, false, 0));
    let lifted: Vec<(u8, bool)> = m.step(32).iter().map(|c| (c.0, c.1)).collect();
    assert_eq!(lifted, [(0, false), (2, false)]);
    assert!(!m.busy());
    assert!(!m.button(Q, true, 0)); // the game's while off
    m.pointer(true, Point::new(0.1, 0.1));
    assert!(m.step(48).is_empty());
    m.button(vk::F12, true, 0);
    assert!(m.enabled());
}

#[test]
fn the_camera_has_its_key_and_the_cursor_can_be_freed() {
    let mut m = mapper(&format!(
        r#"{LOOK_AT_MIDDLE},{{"type":"tap","key":"LButton","x":0.9,"y":0.9}}"#
    ));
    assert!(!m.looking());
    assert!(!m.button(vk::LBUTTON, true, 0)); // menus need clicks
    assert!(!m.button(vk::LBUTTON, false, 0));
    assert!(m.button(vk::OEM_3, true, 0));
    assert!(m.button(vk::OEM_3, true, 0)); // auto-repeat
    assert!(m.looking());
    m.button(vk::OEM_3, false, 0);
    assert!(m.button(vk::LBUTTON, true, 0));
    m.button(vk::LBUTTON, false, 0);
    assert!(!m.button(vk::LMENU, true, 0)); // Windows still sees it
    assert!(!m.looking());
    assert!(!m.button(vk::LMENU, false, 0));
    assert!(m.looking());
}

#[test]
fn a_button_let_go_after_the_camera_stopped_lifts_its_finger() {
    // K3: the finger stayed down in the C++.
    let mut m = mapper(&format!(
        r#"{LOOK_AT_MIDDLE},{{"type":"tap","key":"LButton","x":0.9,"y":0.9}}"#
    ));
    m.button(vk::OEM_3, true, 0);
    m.button(vk::OEM_3, false, 0);
    m.button(vk::LBUTTON, true, 0);
    m.step(0);
    m.button(vk::LMENU, true, 0);
    assert!(m.button(vk::LBUTTON, false, 0));
    let lifted: Vec<(u8, bool)> = m.step(16).iter().map(|c| (c.0, c.1)).collect();
    assert_eq!(lifted, [(1, false), (2, false)]);
    assert!(!m.button(vk::LBUTTON, false, 0)); // nothing held: the cursor's
}

#[test]
fn the_cameras_key_let_go_while_off_is_forgotten() {
    // K7: the next press of the camera's key did nothing in the C++.
    let mut m = mapper(LOOK_AT_MIDDLE);
    m.button(vk::OEM_3, true, 0);
    m.button(vk::F12, true, 0);
    m.button(vk::F12, false, 0);
    assert!(!m.button(vk::OEM_3, false, 0));
    m.button(vk::F12, true, 0);
    m.button(vk::F12, false, 0);
    assert!(!m.looking());
    m.button(vk::OEM_3, true, 0);
    assert!(m.looking());
}

#[test]
fn the_look_finger_drags_and_starts_again_at_its_reach() {
    let mut m = mapper(LOOK_AT_MIDDLE);
    m.motion(10, 10); // not looking: nothing
    m.button(vk::OEM_3, true, 0);
    m.motion(100, 0);
    assert_eq!(m.step(0), [(1, true, 500, 250)]); // the motion waits for the touch to begin
    assert_eq!(m.step(16), [(1, true, 600, 250)]);
    m.motion(100, 0); // the reach is 175 pixels: 75 now, 25 wait
    assert_eq!(m.step(32), [(1, true, 675, 250)]);
    assert_eq!(m.step(48), [(1, false, 675, 250), (1, true, 500, 250)]); // lifted and down in one frame
    assert!(!m.began());
    assert_eq!(m.step(64), [(1, true, 525, 250)]);
    m.motion(10_000, 0); // at most one drag's worth waits (#143)
    m.step(80);
    m.step(96);
    assert_eq!(m.step(112), [(1, true, 675, 250)]);
    m.step(128);
    assert!(m.step(144).is_empty());
    m.button(vk::OEM_3, false, 0);
    m.button(vk::OEM_3, true, 0);
    assert_eq!(m.step(160), [(1, false, 675, 250)]);
}

#[test]
fn a_look_control_at_the_edge_turns_the_other_ways() {
    // K4: the C++ lifted the finger and put it down for ever and turned no way at all.
    let mut m = mapper(r#"{"type":"look","x":0,"y":0.5}"#);
    m.button(vk::OEM_3, true, 0);
    m.step(0);
    m.motion(-50, 20);
    assert_eq!(m.step(16), [(1, true, 0, 270)]);
    for now in 2..10 {
        assert!(m.step(now * 16).is_empty());
    }
    m.motion(50, 0);
    assert_eq!(m.step(200), [(1, true, 50, 270)]);
    m.motion(-80, 0); // back to the edge, where it starts again
    assert_eq!(m.step(216), [(1, true, 0, 270)]);
    assert_eq!(m.step(232), [(1, false, 0, 270), (1, true, 0, 250)]);
    for now in 20..30 {
        assert!(m.step(now * 16).is_empty());
    }
}

const WALK: &str = r#"{"type":"joystick","x":0.2,"y":0.6,"radius":0.1,"keys":["W","A","S","D"],"walk":"RButton"}"#;

#[test]
fn the_walk_button_steers_toward_the_cursor() {
    let mut m = mapper(WALK);
    m.set_cursor(Point::new(0.75, 0.5)); // 250 pixels right of the hero
    assert!(m.button(vk::RBUTTON, true, 0));
    assert!(m.follows_cursor());
    assert_eq!(m.step(0), [(0, true, 200, 300)]);
    assert_eq!(m.step(16), [(0, true, 250, 300)]);
    m.set_cursor(Point::new(0.5, 0.1));
    assert_eq!(m.step(32), [(0, true, 200, 250)]);
    m.set_cursor(Point::new(0.5, 0.505)); // on the hero: it stands
    assert_eq!(m.step(48), [(0, true, 200, 300)]);
    m.set_cursor(Point::new(0.75, 0.5));
    assert!(m.button(vk::RBUTTON, false, 0));
    assert!(!m.follows_cursor());
    // 250 pixels are half a game height: one second at 0.5 heights a second.
    assert_eq!(m.step(100), [(0, true, 250, 300)]);
    assert!(m.step(1099).is_empty());
    assert_eq!(m.step(1100), [(0, false, 250, 300)]);
}

#[test]
fn the_keys_take_over_from_the_walk() {
    let mut m = mapper(WALK);
    m.set_cursor(Point::new(1.0, 0.5));
    m.button(vk::RBUTTON, true, 0);
    m.button(vk::RBUTTON, false, 0);
    m.step(0);
    assert_eq!(m.step(16), [(0, true, 250, 300)]);
    m.button(W, true, 0);
    assert_eq!(m.step(32), [(0, true, 200, 250)]);
    m.button(W, false, 0);
    assert_eq!(m.step(48), [(0, false, 200, 250)]);
    assert!(!m.busy());
}

const SKILL: &str = r#"{"type":"skill","key":"Q","x":0.8,"y":0.8,"radius":0.1,"range":0.4}"#;

#[test]
fn a_skill_aims_at_the_cursor_and_casts_on_release() {
    let mut m = mapper(SKILL);
    m.set_cursor(Point::new(0.6, 0.5)); // 100 pixels: half its range of 200
    m.button(Q, true, 0);
    assert_eq!(m.aiming_skill(), Some(0));
    assert!(m.follows_cursor());
    assert_eq!(m.step(0), [(2, true, 800, 400)]);
    assert_eq!(m.step(16), [(2, true, 825, 400)]); // half of its 50 pixels
    m.set_cursor(Point::new(0.5, 1.0)); // beyond its range: all the way
    assert_eq!(m.step(32), [(2, true, 800, 450)]);
    m.button(Q, false, 0);
    assert_eq!(m.aiming_skill(), None);
    assert_eq!(m.step(48), [(2, false, 800, 450)]);
    assert!(!m.busy());
}

#[test]
fn a_quick_skill_aims_before_it_lifts() {
    let mut m = mapper(SKILL);
    m.set_cursor(Point::new(1.0, 0.5));
    m.button(Q, true, 0);
    m.button(Q, false, 0);
    assert_eq!(m.step(0), [(2, true, 800, 400)]);
    assert_eq!(m.step(16), [(2, true, 850, 400)]);
    assert_eq!(m.step(32), [(2, false, 850, 400)]);
    // The cursor on the hero: nothing to move, and still down for a whole frame.
    m.set_cursor(Point::new(0.5, 0.5));
    m.button(Q, true, 0);
    m.button(Q, false, 0);
    assert_eq!(m.step(48), [(2, true, 800, 400)]);
    assert!(m.step(64).is_empty());
    assert_eq!(m.step(80), [(2, false, 800, 400)]);
}

#[test]
fn the_slant_stretches_the_depth() {
    let mut p = parse_profile(format!("{{\"controls\":[{SKILL}]}}").as_bytes()).unwrap();
    p.perspective = 0.5;
    let skill = p.controls[0].clone();
    // 50 pixels up on screen are 100 on the ground, as far as 100 to the right.
    let to = aim(&p, &skill, Point::new(0.6, 0.4), 1000.0, 500.0);
    let (dx, dy) = ((to.x - 0.8) * 1000.0, (to.y - 0.8) * 500.0);
    assert!((dx + dy).abs() < 1e-9 && dx > 0.0, "{dx} {dy}");
}

#[test]
fn the_free_cursor_clicks_and_drags() {
    let mut m = mapper(TAP);
    m.pointer(true, Point::new(0.1, 0.2));
    assert_eq!(m.step(0), [(2, true, 100, 100)]);
    m.pointer_move(Point::new(0.3, 0.2));
    assert_eq!(m.step(16), [(2, true, 300, 100)]);
    m.pointer(false, Point::new(0.3, 0.2));
    m.pointer(true, Point::new(0.5, 0.2)); // clicked again before the lift
    assert_eq!(m.step(32), [(2, false, 300, 100)]);
    assert_eq!(m.step(48), [(2, true, 500, 100)]);
    m.pointer(false, Point::new(0.5, 0.2));
    assert_eq!(m.step(64), [(2, false, 500, 100)]);
}

#[test]
fn positions_follow_the_window_on_its_display() {
    let mut m = mapper(TAP);
    m.button(Q, true, 0);
    assert!(m.frame(&Rect::new(0, 0, 0, 0), DISPLAY, 0).is_empty());
    // A window of 800x400 at 100,50 of a 2000x1000 display.
    let frame = m.frame(&Rect::new(100, 50, 900, 450), (2000, 1000), 0);
    assert_eq!(
        frame,
        [Contact {
            slot: 2,
            flags: DOWN,
            x: (260.0f64 * 65536.0 / 2000.0) as u16,
            y: (210.0f64 * 65536.0 / 1000.0) as u16,
            reserved: 0
        }]
    );
    assert_eq!((scale(-5.0, 100), scale(100.0, 100), scale(1.0, 0)), (0, u16::MAX, 0));
}
