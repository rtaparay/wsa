// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The rules, the texts and the layout, without a window.
use super::fake::{Fake, Installed, Pc, RELEASE, bare_pc, manifest, wsa_pc};
use super::in_english;
use crate::commands::{install_folder, source_url_error};
use crate::ids;
use crate::layout::{
    AppsGrowth, Content, Layout, SavedPlace, at_least, button_width, content_height, smallest, taller,
};
use crate::model::{self, Install, Job, Mark, Model, Now, Row};
use std::path::Path;
use wsa_app::google_play::GooglePlay;
use wsa_core::progress::Progress;
use wsa_core::release::ReleaseState;
use wsa_core::{Level, Message};
use wsa_gui::d2d::Fonts;
use wsa_gui::geom::{RectF, RectI};
use wsa_gui::theme::ThemeMode;
use wsa_lang::ids::*;

/// What the window knows of `pc` once it has read it.
fn model_of(pc: &Pc, folder: &Path) -> Model {
    let mut m = Model::new(folder.to_owned(), pc.official);
    m.system = Some(pc.info.clone());
    m.manifest.clone_from(&pc.manifest);
    m.bluetooth.known = true;
    m.bluetooth.adapter = pc.adapter;
    m.update_plan();
    m
}

fn now(model: &Model, job: Job, refreshing: bool) -> Now<'_> {
    Now {
        model,
        job,
        refreshing,
        log_lines: 3,
    }
}

// ---------------------------------------------------------------------------------------------
// What is possible
// ---------------------------------------------------------------------------------------------

fn all_possible(commands: &[u32], now: &Now<'_>, pc: &Fake) -> Vec<u32> {
    let possible = |c: &&u32| model::can(**c, now, pc);
    commands.iter().filter(possible).copied().collect()
}

const MAIN: [u32; 9] = [
    ids::INSTALL,
    ids::CANCEL,
    ids::CHECK,
    ids::LAUNCH,
    ids::STOP_WSA,
    ids::UNINSTALL,
    ids::CHANGE_FOLDER,
    ids::SOURCE_MENU,
    ids::INSTALL_APK,
];

#[test]
fn commands_of_each_state() {
    let nowhere = Path::new(r"C:\does\not\exist");
    let pc = Fake::new(bare_pc());

    // Nothing read yet: only what needs to know nothing.
    let unread = Model::new(nowhere.to_owned(), true);
    assert!(all_possible(&MAIN, &now(&unread, Job::None, true), &pc).is_empty());

    // Nothing installed.
    let bare = model_of(&bare_pc(), nowhere);
    let idle = now(&bare, Job::None, false);
    let expected = [ids::INSTALL, ids::CHECK, ids::CHANGE_FOLDER, ids::SOURCE_MENU];
    assert_eq!(all_possible(&MAIN, &idle, &pc), expected);

    // Installed and idle: everything but Cancel.
    let installed = Installed::new(RELEASE);
    let there = wsa_pc(&installed.0);
    let pc = Fake::new(there.clone());
    let wsa = model_of(&there, &installed.0);
    let expected: Vec<u32> = MAIN.into_iter().filter(|&c| c != ids::CANCEL).collect();
    assert_eq!(all_possible(&MAIN, &now(&wsa, Job::None, false), &pc), expected);
    // Being read again: WSA can be started and stopped meanwhile.
    let expected = [ids::LAUNCH, ids::STOP_WSA, ids::INSTALL_APK];
    assert_eq!(all_possible(&MAIN, &now(&wsa, Job::None, true), &pc), expected);
    // A job: only Cancel, and not that while WSA is stopped or removed.
    assert_eq!(
        all_possible(&MAIN, &now(&wsa, Job::Cancelable, false), &pc),
        [ids::CANCEL]
    );
    for job in [Job::Stopping, Job::Removing] {
        assert!(all_possible(&MAIN, &now(&wsa, job, false), &pc).is_empty());
    }
    // A removal also keeps hands off the host's features and the apps panel.
    let others = [ids::APPS, ids::NFC, ids::BT_TOGGLE, ids::KEEP_RUNNING, ids::ABOUT];
    assert_eq!(all_possible(&others, &now(&wsa, Job::Cancelable, false), &pc), others);
    assert_eq!(
        all_possible(&others, &now(&wsa, Job::Removing, false), &pc),
        [ids::ABOUT]
    );
}

#[test]
fn commands_that_depend_on_the_pc() {
    let installed = Installed::new(RELEASE);
    let there = wsa_pc(&installed.0);
    let pc = Fake::new(there.clone());
    let mut m = model_of(&there, &installed.0);
    let can = |m: &Model, c| model::can(c, &now(m, Job::None, false), &pc);

    // 15 GB for Windows: it keeps 4.
    assert!(can(&m, ids::MEMORY_8) && !can(&m, ids::MEMORY_12) && !can(&m, ids::MEMORY_16));
    assert!(!can(&m, ids::COPY_ADB) && !can(&m, ids::DISCARD_PREVIOUS));
    pc.change(|pc| (pc.developer_mode, pc.previous) = (true, 1));
    assert!(can(&m, ids::COPY_ADB) && can(&m, ids::DISCARD_PREVIOUS));
    assert!(can(&m, ids::REGISTER) && can(&m, ids::REFRESH_GOOGLE_PLAY));

    // Root: its modes and su only while it is on, KernelSU-Next only with a release that has it.
    let root = [ids::ELEVATION_SU, ids::ELEVATION_MAGISK, ids::ELEVATION_KERNELSU];
    assert!(root.iter().all(|&c| !can(&m, c)));
    let store = pc.settings();
    store.write_dword("Elevation", 1).unwrap();
    assert_eq!(root.map(|c| can(&m, c)), [true, true, false]);
    m.system.as_mut().unwrap().kernelsu = Some(wsa_manifest::KernelSuRelease {
        tag: "v3.4.2".into(),
        version: 33355,
    });
    store.write_dword("ElevationMagisk", 1).unwrap();
    assert_eq!(root.map(|c| can(&m, c)), [false, true, true]);

    // A build that is not the official one has no background host.
    m.official = false;
    let hosted = [
        ids::BT_START,
        ids::NFC,
        ids::ELEVATION,
        ids::REGISTER,
        ids::UPDATE_CHECK,
    ];
    assert!(hosted.iter().all(|&c| !can(&m, c)));
    assert!(can(&m, ids::LAUNCH) && can(&m, ids::DEVELOPER_MODE));

    // A variant without Google's apps, an app too old for the release, an old Windows.
    m.official = true;
    m.manifest = Some(manifest(RELEASE, "Plain"));
    assert!(!can(&m, ids::REGISTER));
    m.manifest.as_mut().unwrap().app.as_mut().unwrap().minimum = Some("99.0".into());
    assert!(!can(&m, ids::INSTALL));
    assert_eq!(m.status().0, Level::Warning);
    m.system.as_mut().unwrap().build = 19045;
    assert_eq!(m.status().0, Level::Error);
}

#[test]
fn checked_items() {
    let pc = Fake::new(bare_pc());
    let m = model_of(&bare_pc(), Path::new(""));
    let checked = |c| model::checked(c, &m, &pc, ThemeMode::Dark);
    assert_eq!(checked(ids::SOURCE_GITHUB), Some(true));
    assert_eq!(
        (checked(ids::THEME_DARK), checked(ids::THEME_AUTO)),
        (Some(true), Some(false))
    );
    assert_eq!(checked(ids::MEMORY_DEFAULT), Some(true));
    assert_eq!(
        (checked(ids::TRAY), checked(ids::UPDATE_CHECK)),
        (Some(true), Some(true))
    );
    assert_eq!(checked(ids::HELLO_REMEMBER_OFF), Some(true));
    assert_eq!(checked(ids::ABOUT), None);
    let store = pc.settings();
    store.write("Source", "mirror").unwrap();
    store.write_dword("HelloRemember", u32::MAX).unwrap();
    store.write_dword("ElevationSu", 1).unwrap();
    pc.change(|pc| pc.memory = 8 << 30);
    assert_eq!(
        (checked(ids::SOURCE_GITHUB), checked(ids::SOURCE_MIRROR)),
        (Some(false), Some(true))
    );
    assert_eq!(checked(ids::HELLO_REMEMBER_LOCK), Some(true));
    assert_eq!(
        (checked(ids::MEMORY_8), checked(ids::MEMORY_DEFAULT)),
        (Some(true), Some(false))
    );
    assert_eq!(checked(ids::ELEVATION_SU), Some(true));
    store.write_dword("ElevationMagisk", 1).unwrap();
    assert_eq!(checked(ids::ELEVATION_SU), Some(false), "Magisk brings its own su");
}

// ---------------------------------------------------------------------------------------------
// What the cards and the status line say
// ---------------------------------------------------------------------------------------------

#[test]
fn the_plan_decides_button_and_status() {
    let _one = in_english();
    let installed = Installed::new(RELEASE);
    let there = wsa_pc(&installed.0);
    let mut m = model_of(&there, &installed.0);
    assert!(m.package_is_ours && m.has_package());
    assert_eq!(m.install(), Install::Repair);
    assert_eq!(
        m.status(),
        (Level::Success, format!("{RELEASE} is installed and up to date."))
    );
    assert_eq!(m.summary_text(), "nothing to download");
    assert!(m.components().all(|(_, state)| state == IDS_COMP_INSTALLED));

    m.manifest = Some(manifest("15.0.20270101.1", "Google Play"));
    m.update_plan();
    assert_eq!(m.install(), Install::Update);
    assert_eq!(m.status().0, Level::Info);
    assert!(m.components().all(|(_, state)| state == IDS_COMP_UPDATE));

    m.manifest = Some(manifest("15.0.20250101.1", "Google Play"));
    m.update_plan();
    assert_eq!(m.install(), Install::GoBack);
    let (level, text) = m.status();
    assert_eq!(level, Level::Success);
    assert!(text.contains(RELEASE) && text.contains("15.0.20250101.1"), "{text}");

    m.folder = r"C:\does\not\exist".into();
    m.update_plan();
    assert_eq!(m.install(), Install::New);
    assert!(m.status().1.starts_with("Ready to install 15.0.20250101.1"));
    assert!(!m.package_is_ours);
    assert_eq!(m.components().count(), 9);
    assert!(m.components().all(|(_, state)| state == IDS_COMP_NEW));

    m.manifest = None;
    m.manifest_error = Some(Message::from("no network"));
    m.update_plan();
    assert_eq!(m.status().0, Level::Error);
    assert_eq!(m.release_text(), "no network");
    assert_eq!((m.summary_text().as_str(), m.components().count()), ("\u{2014}", 0));
}

fn row_of(rows: &[Row], label: u32) -> &Row {
    rows.iter().find(|r| r.label == label).unwrap()
}

#[test]
fn rows_of_this_pc() {
    let _one = in_english();
    let installed = Installed::new(RELEASE);
    let unread = Model::new(installed.0.clone(), true);
    assert_eq!(unread.rows().len(), 5);
    assert!(unread.rows().iter().all(|r| r.mark == Mark::Wait));

    let mut m = model_of(&bare_pc(), &installed.0);
    let rows = m.rows();
    let marks: Vec<Mark> = rows.iter().map(|r| r.mark).collect();
    assert_eq!(marks, [Mark::Ok, Mark::Todo, Mark::Todo, Mark::Todo, Mark::Todo]);
    assert_eq!(rows[0].value, "Windows 11 Pro 25H2 (26200.7171)");
    assert!(rows[0].note.is_empty() && !rows[1].note.is_empty());

    // With WSA there is Google Play; Bluetooth on, connected, starting with Windows.
    m.system = Some(wsa_pc(&installed.0).info);
    m.update_plan();
    m.bluetooth.running = true;
    let rows = m.rows();
    assert_eq!(rows.len(), 6);
    assert_eq!(row_of(&rows, IDS_SYS_PACKAGE).mark, Mark::Ok);
    assert_eq!(row_of(&rows, IDS_SYS_BLUETOOTH).mark, Mark::Wait);
    (m.bluetooth.connected, m.bluetooth.autostart) = (true, true);
    let bluetooth = row_of(&m.rows(), IDS_SYS_BLUETOOTH).clone();
    assert_eq!(
        (bluetooth.mark, bluetooth.note.as_str()),
        (Mark::Ok, "starts with Windows")
    );
    m.release = ReleaseState::Modified;
    assert_eq!(row_of(&m.rows(), IDS_SYS_BLUETOOTH).mark, Mark::Wait);

    // Google Play.
    let google = |m: &Model| row_of(&m.rows(), IDS_SYS_GOOGLE).clone();
    assert_eq!(google(&m).mark, Mark::Todo);
    m.google = GooglePlay::Allowed(0);
    assert_eq!(google(&m).mark, Mark::Ok);
    m.google = GooglePlay::Allowed(wsa_app::google_play::unix_ms_now() + 3_600_000);
    assert_eq!(google(&m).mark, Mark::Todo, "an hour left");
    m.google = GooglePlay::Refused;
    assert_eq!(google(&m).value, "not allowed by Google");
    m.google_waiting = true;
    assert_eq!(google(&m).value, "waiting for Android...");

    // A WSA from elsewhere is replaced; the processor's virtualization; x64 on ARM64.
    m.folder = r"C:\somewhere\else".into();
    m.update_plan();
    assert!(!row_of(&m.rows(), IDS_SYS_PACKAGE).note.is_empty());
    let s = m.system.as_mut().unwrap();
    (s.virtualization_off, s.x64_on_arm64) = (true, true);
    let rows = m.rows();
    assert_eq!((rows.len(), rows[1].mark), (7, Mark::Bad));
    assert_eq!(row_of(&rows, IDS_SYS_VMP).mark, Mark::Alert);
}

#[test]
fn progress_as_text() {
    let _one = in_english();
    let mut p = Progress {
        phase: Message::from("Downloading system.vhdx"),
        ..Progress::default()
    };
    assert_eq!(model::progress_text(&p), "Downloading system.vhdx\u{2026}");
    p = Progress {
        permille: 405,
        step: 2,
        steps: 9,
        done: 100 << 20,
        total: 400 << 20,
        speed: 10 << 20,
        eta: 30.0,
        ..p
    };
    let text = model::progress_text(&p);
    assert!(
        text.starts_with("40%  \u{B7}  2/9  Downloading system.vhdx  \u{B7}  100"),
        "{text}"
    );
    assert!(text.contains("/s  \u{B7}  ") && text.ends_with("left"), "{text}");
}

#[test]
fn small_rules() {
    let _one = in_english();
    for good in ["https://x.org/m.json", "http://localhost/m.json", "http://127.0.0.1/a"] {
        assert_eq!(source_url_error(good), None, "{good}");
    }
    for bad in [
        "",
        "https://",
        "http://x.org/m.json",
        "http://localhost.evil.org/",
        "C:\\m.json",
    ] {
        assert!(source_url_error(bad).is_some(), "{bad}");
    }
    // A folder with other things gets one of ours in it.
    let installed = Installed::new(RELEASE);
    assert_eq!(install_folder(&installed.0), installed.0);
    let empty = installed.0.join("empty");
    std::fs::create_dir(&empty).unwrap();
    assert_eq!(install_folder(&empty), empty);
    std::fs::write(empty.join("x"), b"x").unwrap();
    assert_eq!(install_folder(&empty), empty.join("WSA"));
    assert_eq!(model::component_name("userdata"), "userdata");
    assert_eq!(model::component_name("kernel"), "Linux kernel");
}

// ---------------------------------------------------------------------------------------------
// The layout
// ---------------------------------------------------------------------------------------------

fn content(f: &Fonts) -> Content {
    let texts = ["Cancel", "Launch", "Reinstall", "Change", "Bluetooth", "Support"].map(String::from);
    Content {
        components: 9,
        rows: 6,
        google_row: Some(5),
        update: true,
        apps_open: false,
        log: false,
        bar_end: f.f(400.0),
        button_width: button_width(f, &texts),
        label_width: f.f(80.0),
        register_width: f.f(100.0),
    }
}

fn overlap(a: RectF, b: RectF) -> bool {
    !a.intersect(&b).is_empty()
}

/// Every content at every DPI: in its window's smallest size and in a large one, nothing overlaps or
/// leaves its card.
#[test]
fn everything_has_its_place() {
    for dpi in [96, 144, 192] {
        let f = Fonts::new(dpi);
        for bits in 0..8 {
            let c = Content {
                update: bits & 1 != 0,
                apps_open: bits & 2 != 0,
                log: bits & 4 != 0,
                ..content(&f)
            };
            let (w, h) = smallest(&f, &c);
            for size in [(w, h), (w + 1000, h + 500)] {
                check(&f, size, &c);
            }
        }
    }
}

fn check(f: &Fonts, size: (i32, i32), c: &Content) {
    let l = Layout::of(f, size, c);
    let why = format!("{} DPI, {size:?}, {c:?}", f.dpi());
    let window = RectF::new(0.0, 0.0, size.0 as f32, size.1 as f32);
    let inside = |r: RectF, outer: RectF| {
        r.left >= outer.left - 0.5
            && r.top >= outer.top - 0.5
            && r.right <= outer.right + 0.5
            && r.bottom <= outer.bottom + 0.5
    };

    // The line of the menu bar.
    let mut line = vec![
        RectF::new(0.0, l.support.top, c.bar_end, l.support.bottom),
        l.apps_button,
        l.support,
    ];
    if c.update {
        line.push(l.update);
    }
    // The cards.
    let mut cards = vec![l.release_card, l.system_card, l.components_card, l.expander];
    cards.extend(l.log_card);
    if c.apps_open {
        cards.push(l.apps.to_f());
        line.push(l.apps.to_f());
        assert!(l.apps.width() > 0 && l.apps.height() > 0, "{why}");
    } else {
        assert_eq!(l.apps, RectI::default());
    }
    let release = [
        l.title,
        l.meta,
        l.source,
        l.row_folder,
        l.change,
        l.row_download,
        l.bluetooth,
        l.progress,
        l.status,
        l.cancel,
        l.launch,
        l.install,
    ];
    for group in [&line[..], &cards[..], &release[..]] {
        for (i, a) in group.iter().enumerate() {
            assert!(!a.is_empty() && inside(*a, window), "{i} {a:?}: {why}");
            for b in &group[i + 1..] {
                assert!(!overlap(*a, *b), "{a:?} on {b:?}: {why}");
            }
        }
    }
    assert!(release.iter().all(|r| inside(*r, l.release_card)), "{why}");
    // The right-hand columns stand below each other.
    assert_eq!(
        [l.support.right, l.change.right, l.install.right],
        [l.bluetooth.right; 3]
    );
    assert_eq!(l.update.left, l.launch.left);

    // Every row is whole on its card.
    let last_row = l.system_row(f, c.rows - 1);
    assert!(inside(last_row, l.system_card), "{last_row:?}: {why}");
    let last_component = l.component_row(f, c.components - 1);
    assert!(inside(last_component, l.components_card), "{why}");
    let register = l.register.unwrap();
    assert!(inside(register, last_row), "{why}");
    if c.log {
        assert!(l.log.height() >= f.f(90.0), "{:?}: {why}", l.log);
    }
}

/// The x64 build on an ARM64 PC: one row more, and the button stays with Google Play's.
#[test]
fn a_seventh_row() {
    let f = Fonts::new(96);
    let six = content(&f);
    let seven = Content {
        components: 1,
        rows: 7,
        google_row: Some(6),
        ..six
    };
    let six = Content { components: 1, ..six };
    assert_eq!(content_height(&seven, false) - content_height(&six, false), 40.0);
    check(&f, smallest(&f, &seven), &seven);
    // A screen too low for the row: no button over the card's edge.
    let (w, h) = smallest(&f, &seven);
    assert_eq!(Layout::of(&f, (w, h - 30), &seven).register, None);
    let none = Content {
        google_row: None,
        ..seven
    };
    assert_eq!(Layout::of(&f, (w, h), &none).register, None);
}

#[test]
fn the_window_grows_for_the_apps_panel() {
    for dpi in [96, 144, 192] {
        let f = Fonts::new(dpi);
        let work = RectI::new(0, 0, f.s(1920), f.s(1040));
        let window = RectI::new(f.s(100), f.s(100), f.s(836), f.s(900));
        let frame = 16;
        let growth = AppsGrowth::open(&f, window, frame, work);
        assert!(growth.with.inside(&work));
        assert_eq!((growth.before, growth.with.left), (window, window.left));
        // The cards keep their width: what the window grew by is what the panel takes.
        let c = Content {
            apps_open: true,
            ..content(&f)
        };
        let client = (growth.with.width() - frame, f.s(760));
        assert!((Layout::of(&f, client, &c).apps_width - growth.width()).abs() <= 1);
        // Untouched it goes back; resized, it loses what the panel takes.
        assert_eq!(growth.close(growth.with, 1), window);
        let resized = RectI {
            right: growth.with.right + 50,
            ..growth.with
        };
        assert_eq!(growth.close(resized, 300).width(), resized.width() - 300);
        // At the right edge of the screen it grows to the left.
        let right = window.offset(work.right - window.right, 0);
        let growth = AppsGrowth::open(&f, right, frame, work);
        assert_eq!(growth.with.right, work.right);
        assert_eq!(growth.close(growth.with, 1), right);
        // No room at all.
        let whole = RectI { bottom: 900, ..work };
        let growth = AppsGrowth::open(&f, whole, frame, work);
        assert_eq!((growth.width(), growth.close(whole, 300)), (0, whole));
    }
}

#[test]
fn saved_places() {
    let work = RectI::new(0, 0, 1920, 1040);
    let place = SavedPlace {
        window: RectI::new(10, 20, 730, 800),
        screen: Some(work),
    };
    assert_eq!(place.to_string(), "10 20 720 780 0 0 1920 1040");
    assert_eq!(SavedPlace::parse(&place.to_string()), Some(place));
    assert_eq!(place.restore(work), place.window);
    // Another screen, partly off it, or older settings: the size, centred.
    let small = RectI::new(0, 0, 1280, 680);
    assert_eq!(place.restore(small), RectI::new(280, 0, 1000, 680));
    let older = SavedPlace::parse("10 20 720 780").unwrap();
    assert_eq!(older.restore(work), RectI::new(600, 130, 1320, 910));
    let off = SavedPlace::parse("-10 20 720 780 0 0 1920 1040").unwrap();
    assert_eq!(off.restore(work), RectI::new(600, 130, 1320, 910));
    for bad in ["", "1 2 3", "10 20 100 780", "a b c d", "2147483647 0 720 780"] {
        assert_eq!(SavedPlace::parse(bad), None, "{bad}");
    }
}

#[test]
fn sizes_stay_on_the_screen() {
    let work = RectI::new(0, 0, 1920, 1040);
    let window = RectI::new(100, 100, 820, 800);
    assert_eq!(taller(window, 180, work), RectI::new(100, 100, 820, 980));
    assert_eq!(taller(window, 300, work), RectI::new(100, 40, 820, 1040));
    assert_eq!(taller(window, 900, work), RectI::new(100, 0, 820, 1040));
    assert_eq!(at_least(window, (700, 600), work), window);
    assert_eq!(at_least(window, (900, 600), work), RectI::new(100, 100, 1000, 800));
    let right = RectI::new(1200, 100, 1920, 800);
    assert_eq!(at_least(right, (900, 1000), work), RectI::new(1020, 40, 1920, 1040));
}
