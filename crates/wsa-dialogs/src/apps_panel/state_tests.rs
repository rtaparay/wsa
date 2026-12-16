// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The panel without a window: rows, filter, selection, layout, hit testing, actions, screen readers.
use super::*;
use wsa_gui::access;
use wsa_gui::d2d::SharedFonts;

fn app(package: &str, label: &str, user: bool, opens: bool) -> App {
    let shortcut = if opens {
        format!(r"C:\menu\{label}.lnk").into()
    } else {
        PathBuf::new()
    };
    App {
        user,
        shortcut,
        ..App::new(package, label)
    }
}

/// Four apps: the user's two (one without a launcher entry) and Android's two.
fn loaded(known: bool) -> Loaded {
    Loaded {
        apps: vec![
            app("com.android.camera2", "Camera", false, true),
            app("org.mozilla.firefox", "Firefox", true, true),
            app("org.keyboard", "Keyboard", true, false),
            app("com.android.settings", "Settings", false, true),
        ],
        live: known,
        known,
    }
}

const SIZE: (f32, f32) = (360.0, 700.0);

fn fonts(dpi: u32) -> std::rc::Rc<Fonts> {
    SharedFonts::new(dpi).get()
}

fn state(known: bool) -> (State, std::rc::Rc<Fonts>) {
    let f = fonts(96);
    let mut state = State::default();
    state.apply(&f, loaded(known), SIZE);
    (state, f)
}

pub(in crate::apps_panel) fn rows(state: &State) -> Vec<String> {
    let row = |row: &Row| match row.kind {
        RowKind::Section(section, apps) => format!("{section:?} {apps}"),
        RowKind::App(app) => state.apps[app].label.clone(),
    };
    state.rows.iter().map(row).collect()
}

fn selected(state: &State) -> &str {
    state.selected_app().map_or("", |a| &a.label)
}

fn middle(r: RectF) -> (i32, i32) {
    let mid = |a, b| f32::midpoint(a, b) as i32;
    (mid(r.left, r.right), mid(r.top, r.bottom))
}

#[test]
fn sections_and_filter() {
    let (mut s, f) = state(true);
    assert_eq!(
        rows(&s),
        ["User 2", "Firefox", "Keyboard", "BuiltIn 2", "Camera", "Settings"]
    );
    assert_eq!(selected(&s), "Firefox", "the first app");
    let tops: Vec<f32> = s.rows.iter().map(|r| r.top).collect();
    assert_eq!(tops, [0.0, 34.0, 86.0, 138.0, 172.0, 224.0]);
    let (s2, _) = state(false);
    assert_eq!(rows(&s2)[0], "All 4");
    assert_eq!(selected(&s2), "Camera");

    // The filter looks at labels and packages, without case; an empty section goes.
    assert!(s.add_to_filter("ANDROID"));
    s.filter_changed(&f);
    assert_eq!(rows(&s), ["BuiltIn 2", "Camera", "Settings"]);
    assert_eq!(selected(&s), "Camera");
    s.filter = "nothing".into();
    s.filter_changed(&f);
    assert!(s.rows.is_empty() && s.selected.is_none());
    assert_eq!(s.empty_text(), "No app matches “nothing”.");
    assert!(!s.step(&f, 1) && !s.can(AppAction::CopyName));
}

#[test]
fn the_filter_has_a_limit_and_no_control_characters() {
    let mut s = State::default();
    assert!(!s.add_to_filter("\u{8}\r\u{7F}"));
    assert!(s.add_to_filter("a\tb"));
    assert_eq!(s.filter, "ab");
    assert!(s.add_to_filter(&"x".repeat(MAX_FILTER - 3)));
    assert!(!s.add_to_filter("👍"), "half a character does not go in");
    assert!(s.add_to_filter("yz"));
    assert_eq!(s.filter.encode_utf16().count(), MAX_FILTER);
    assert!(!s.add_to_filter("z"));
}

#[test]
fn moving_the_selection() {
    let (mut s, f) = state(true);
    let mut go = |steps, to: &str| {
        s.step(&f, steps);
        assert_eq!(selected(&s), to, "{steps}");
    };
    go(1, "Keyboard");
    go(1, "Camera"); // over the section's header
    go(-1, "Keyboard");
    go(100, "Settings");
    go(1, "Settings");
    go(-100, "Firefox");
    assert!(!s.step(&f, -1));
    s.selected = None;
    assert!(s.step(&f, -1));
    assert_eq!(selected(&s), "Settings", "up from nowhere: the last one");
    s.selected = None;
    s.step(&f, 3);
    assert_eq!(selected(&s), "Camera");
    assert!(!s.select(&f, 0, true), "a header cannot be selected");
    assert_eq!(selected(&s), "Camera");
}

#[test]
fn the_selection_is_scrolled_into_view() {
    let f = fonts(96);
    let mut s = State::default();
    let apps = (0..50)
        .map(|i| app(&format!("org.app{i}"), &format!("App {i}"), true, true))
        .collect();
    let many = Loaded {
        apps,
        live: true,
        known: true,
    };
    s.apply(&f, many, SIZE);
    assert_eq!(s.scroll.offset, 0.0);
    s.step(&f, 100);
    let row = s.rows[s.selected.unwrap()];
    let (top, list) = (s.row_top(&row), s.parts.list);
    assert!(top >= list.top && top + row.height <= list.bottom + 0.01);
    s.step(&f, -100);
    assert_eq!(s.scroll.offset, 0.0, "the section's header comes along");
}

#[test]
fn what_is_under_the_mouse() {
    let (mut s, f) = state(true);
    let p = s.parts;
    for (r, hit) in [
        (p.refresh, Hit::Refresh),
        (p.close, Hit::Close),
        (p.search, Hit::Search),
        (p.drop, Hit::Drop),
    ] {
        assert_eq!(s.hit_test(&f, middle(r)), hit);
    }
    assert_eq!(s.hit_test(&f, (20, 20)), Hit::None);
    let on = |s: &State, row: usize, slot| {
        let r = s.rows[row];
        s.hit_test(&f, middle(s.action_rect(&f, s.row_top(&r), r.height, slot)))
    };
    let top = p.list.top as i32;
    assert_eq!(s.hit_test(&f, (100, top + 5)), Hit::None, "a section's header");
    assert_eq!(s.hit_test(&f, (100, top + 40)), Hit::Row(1));
    assert_eq!(on(&s, 1, Slot::Launch), Hit::Launch(1));
    assert_eq!(on(&s, 1, Slot::Uninstall), Hit::Uninstall(1));
    assert_eq!(on(&s, 1, Slot::More), Hit::More(1));
    // Without a launcher entry nothing opens; Android's own cannot be uninstalled.
    assert_eq!(on(&s, 2, Slot::Launch), Hit::Row(2));
    assert_eq!(on(&s, 4, Slot::Uninstall), Hit::Row(4));
    // No buttons while something is done with the app.
    s.apps[1].busy = "Uninstalling…".into();
    assert_eq!(on(&s, 1, Slot::More), Hit::Row(1));
    // Nothing under the list's end, where rows may go on.
    assert_eq!(s.hit_test(&f, (100, p.list.bottom as i32 + 2)), Hit::None);
    assert_eq!(Hit::More(3).row(), Some(3));
    assert_eq!(Hit::Drop.row(), None);
}

#[test]
fn what_can_be_done() {
    use AppAction::{ClearData, CopyName, ForLaunch, Launch, Refresh, Shortcut, Store, Uninstall};
    const ALL: [AppAction; 8] = [
        Launch, Uninstall, ClearData, Store, Shortcut, CopyName, ForLaunch, Refresh,
    ];
    let can = |s: &State| ALL.into_iter().filter(|&a| s.can(a)).collect::<Vec<_>>();
    assert_eq!(can(&State::default()), [Refresh], "nothing selected");
    let (mut s, f) = state(true);
    assert_eq!(can(&s), ALL);
    s.step(&f, 1); // no launcher entry
    assert_eq!(can(&s), [Uninstall, ClearData, Store, CopyName, Refresh]);
    s.step(&f, 1); // Android's own
    assert_eq!(
        can(&s),
        [Launch, ClearData, Store, Shortcut, CopyName, ForLaunch, Refresh]
    );
    // One uninstallation at a time.
    (s.managing, s.loading) = (true, true);
    assert_eq!(can(&s), [Launch, Store, Shortcut, CopyName, ForLaunch]);
    s.managing = false;
    s.apps[0].busy = "Clearing the data…".into();
    assert_eq!(can(&s), [Store, Shortcut, CopyName, ForLaunch]);
}

#[test]
fn reading_again_keeps_what_the_user_sees() {
    let (mut s, f) = state(true);
    s.step(&f, 2);
    assert_eq!(selected(&s), "Camera");
    s.apps[1].busy = "Uninstalling…".into();
    // Another order, one app more, the split lost.
    let mut again = loaded(false);
    again.apps.insert(0, app("org.a", "Aardvark", true, true));
    s.apply(&f, again, SIZE);
    assert_eq!(selected(&s), "Camera");
    assert_eq!(s.apps[2].busy, "Uninstalling…");
    assert!(s.note().starts_with("Android does not answer"));
    // The app selected is gone.
    let mut fewer = loaded(true);
    fewer.apps.remove(0);
    s.apply(&f, fewer, SIZE);
    assert_eq!(selected(&s), "Firefox");
    assert_eq!(s.note(), "");
}

#[test]
fn labels_fall_back_to_the_package() {
    assert_eq!(App::new("org.x", " \n").label, "org.x");
    assert_eq!(App::new("org.x", "X\nY").label, "X Y");
}

#[test]
fn screen_readers_find_everything() {
    let (mut s, f) = state(true);
    let mut all = Vec::new();
    s.elements(&f, &mut all);
    let of = |parent: i32| {
        let children = all.iter().filter(|e| e.parent == parent);
        children.map(|e| (e.role, e.name.as_str())).collect::<Vec<_>>()
    };
    let drop = "Drop Android apps here (.apk, .apks, .apkm, .xapk) or click to choose them";
    assert_eq!(
        of(0),
        [
            (Role::Heading, "Android apps (4)"),
            (Role::Button, "Read the list again"),
            (Role::Button, text::get(IDS_CLOSE).as_str()),
            (Role::Edit, "Type to search"),
            (Role::List, "Android apps"),
            (Role::Button, drop),
        ]
    );
    assert_eq!(
        of(ACC_LIST),
        [
            (Role::Group, "Installed by you (2)"),
            (Role::Group, "Came with Android (2)")
        ]
    );
    let mut ids: Vec<i32> = all.iter().map(|e| e.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), all.len(), "ids are unique");
    let item = |label: &str| all.iter().find(|e| e.name == label).unwrap();
    let keyboard = item("Keyboard");
    assert_eq!((keyboard.position, keyboard.count), (2, 2));
    assert_eq!(keyboard.help, "org.keyboard");
    assert!(!keyboard.invoke && !keyboard.selected);
    let more = text::get(IDS_ACC_MORE);
    let buttons = |label: &str| of(item(label).id).into_iter().map(|(_, name)| name).collect::<Vec<_>>();
    assert_eq!(buttons("Keyboard"), ["Uninstall…", &more]);
    assert_eq!(buttons("Camera"), ["Open", &more]);
    assert_eq!(buttons("Firefox"), ["Open", "Uninstall…", &more]);
    assert_eq!(access::selection(&all, ACC_LIST)[0].name, "Firefox");
    assert_eq!(s.selected_id(), Some(item("Firefox").id));
    assert_eq!(s.row_of_element(item("Camera").id + 3), Some((4, 3)));
    assert_eq!(s.row_of_element(ACC_LIST), None);

    // The same app keeps its id when the list is read again, also under a filter.
    let (camera, keyboard) = (item("Camera").id, keyboard.id);
    s.filter = "cam".into();
    s.filter_changed(&f);
    assert_eq!(s.selected_id(), Some(camera));
    assert_eq!(s.row_of_element(keyboard), None, "filtered out");
    s.filter = "?".into();
    s.filter_changed(&f);
    all.clear();
    s.elements(&f, &mut all);
    let empty = all.iter().find(|e| e.parent == ACC_LIST).unwrap();
    assert_eq!(empty.name, "No app matches “?”.");
    assert_eq!(access::find(&all, ACC_SEARCH).unwrap().value, "?");
}

#[test]
fn the_layout_fits_at_every_size() {
    for dpi in [96, 144, 192] {
        let f = fonts(dpi);
        for (width, height) in [(360.0, 700.0), (300.0, 420.0), (300.0, 60.0)] {
            let mut s = State::default();
            let (width, height) = (f.f(width), f.f(height));
            s.apply(&f, loaded(false), (width, height));
            let p = s.parts;
            assert!(p.refresh.right < p.close.left && p.close.right < width);
            assert!(p.note.top > p.search.bottom && p.note.height() > 0.0);
            assert!(p.list.top > p.note.bottom && p.list.height() >= 0.0);
            if height > f.f(300.0) {
                assert!(p.list.bottom < p.drop.top && p.drop.bottom < height);
            }
            assert_eq!(s.scroll.view, p.list.height());
            assert!(s.scroll.offset <= s.scroll.max());
        }
    }
}

#[test]
fn packages_in_one_slot_stay_apart() {
    let f = fonts(96);
    let mut s = State::default();
    let twice = || app("org.same", "Same", true, true);
    let apps = Loaded {
        apps: vec![twice(), twice()],
        live: true,
        known: true,
    };
    s.apply(&f, apps, SIZE);
    let mut all = Vec::new();
    s.elements(&f, &mut all);
    let items = all.iter().filter(|e| e.role == Role::ListItem);
    let ids: Vec<i32> = items.map(|e| e.id).collect();
    assert_eq!(ids[1], ids[0] + 4);
}
