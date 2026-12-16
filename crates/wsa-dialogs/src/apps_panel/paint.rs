// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Drawing the panel: `AppsPanel::Paint` and `PaintRow`.
use super::state::{CORNER, Hit, ICON, PAD, Row, RowKind, Section, Slot, State};
use wsa_gui::button::draw_list_selection;
use wsa_gui::d2d::{Align, Canvas, Font};
use wsa_gui::geom::RectF;
use wsa_gui::theme::{base, palette};
use wsa_gui::{icon, text};
use wsa_lang::ids::{IDS_APPS_DROP, IDS_APPS_SEARCH, IDS_APPS_TITLE};

pub(super) fn draw(c: &mut Canvas<'_>, s: &State, whole: RectF) {
    let (f, p) = (c.fonts(), palette());
    // A card like the main window's: its colour over the window's background (Mica shows through).
    c.clear(base());
    c.fill(whole, p.card, f.f(CORNER));
    c.stroke(whole, p.card_stroke, f.f(CORNER), 1.0);
    header(c, s);
    search_field(c, s);
    if s.parts.note.height() > 0.0 {
        c.paragraph(&s.note(), s.parts.note, Font::Caption, p.text3);
    }

    let list = s.parts.list;
    c.push_clip(list);
    if s.rows.is_empty() {
        let r = RectF::new(
            list.left + f.f(PAD),
            list.top,
            list.right - f.f(PAD),
            list.top + f.f(60.0),
        );
        c.text(&s.empty_text(), r, Font::Caption, p.text3, Align::Center);
    }
    for (i, r) in s.rows.iter().enumerate() {
        let top = s.row_top(r);
        if top + r.height >= list.top && top <= list.bottom {
            row(c, s, i, r, top);
        }
    }
    c.pop_clip();
    s.scroll.draw(c, s.list_rect());
    drop_area(c, s);
}

/// Title and count, refresh and close.
fn header(c: &mut Canvas<'_>, s: &State) {
    let (f, p, parts) = (c.fonts(), palette(), s.parts);
    let title = text::get(IDS_APPS_TITLE);
    let r = RectF::new(
        f.f(PAD),
        parts.header.top + f.f(4.0),
        parts.refresh.left - f.f(8.0),
        parts.header.bottom,
    );
    c.text(&title, r, Font::Title, p.text, Align::Left);
    if s.loaded {
        let left = r.left + c.width(&title, Font::Title) + f.f(10.0);
        let count = RectF::new(left, r.top + f.f(3.0), r.right, r.bottom);
        let apps = s.apps.len().to_string();
        c.text(&apps, count, Font::Caption, p.text3, Align::Left);
    }
    for (r, hit, glyph) in [
        (parts.refresh, Hit::Refresh, icon::REFRESH),
        (parts.close, Hit::Close, icon::CLOSE),
    ] {
        if s.hot == hit {
            c.fill(r, p.control_hot, f.f(4.0));
        }
        let reading = hit == Hit::Refresh && s.loading; // green while reading
        c.icon(glyph, r, Font::Icon, if reading { p.accent_text } else { p.text2 });
    }
}

/// Typing anywhere in the panel filters.
fn search_field(c: &mut Canvas<'_>, s: &State) {
    let (f, p, r) = (c.fonts(), palette(), s.parts.search);
    let fill = if s.hot == Hit::Search { p.control_hot } else { p.control };
    c.fill(r, fill, f.f(4.0));
    c.stroke(r, p.control_stroke, f.f(4.0), 1.0);
    let line = RectF::new(
        r.left + f.f(1.0),
        r.bottom - f.f(if s.focused { 2.0 } else { 1.0 }),
        r.right - f.f(1.0),
        r.bottom,
    );
    c.fill(line, if s.focused { p.accent } else { p.input_stroke }, 0.0);
    let glass = RectF::new(r.left + f.f(10.0), r.top, r.left + f.f(28.0), r.bottom);
    c.icon(icon::SEARCH, glass, Font::IconSmall, p.text3);

    let mut field = RectF::new(r.left + f.f(34.0), r.top, r.right - f.f(10.0), r.bottom);
    let mut width = 0.0;
    if s.filter.is_empty() {
        c.text(&text::get(IDS_APPS_SEARCH), field, Font::Body, p.text3, Align::Left);
    } else {
        // A filter longer than the field shows its end, where typing goes on.
        width = c.width(&s.filter, Font::Body);
        c.push_clip(field);
        field.left -= (width + f.f(2.0) - field.width()).max(0.0);
        c.text(&s.filter, field, Font::Body, p.text, Align::Left);
        c.pop_clip();
    }
    if s.focused {
        // Beside the placeholder, not on its first letter.
        let gap = if s.filter.is_empty() { -1.0 } else { 1.0 };
        let x = (field.left + width + f.f(gap)).min(field.right);
        let mid = f32::midpoint(r.top, r.bottom);
        c.line((x, mid - f.f(8.0)), (x, mid + f.f(8.0)), p.text, f.f(1.0));
    }
}

fn row(c: &mut Canvas<'_>, s: &State, index: usize, row: &Row, y: f32) {
    let (f, p) = (c.fonts(), palette());
    let width = s.parts.list.right;
    if let RowKind::Section(section, apps) = row.kind {
        let color = match section {
            Section::User => p.accent_text,
            Section::BuiltIn => p.bluetooth,
            Section::All => p.text2,
        };
        let name = section.title();
        let r = RectF::new(f.f(PAD), y + f.f(12.0), width - f.f(PAD), y + row.height);
        c.text(&name, r, Font::Label, color, Align::Left);
        let count = RectF {
            left: r.left + c.width(&name, Font::Label) + f.f(8.0),
            ..r
        };
        c.text(&apps.to_string(), count, Font::Caption, p.text3, Align::Left);
        return;
    }
    let Some(app) = s.app_at(index) else { return };
    let selected = s.selected == Some(index);
    let hot = s.hot.row() == Some(index);
    let idle = app.busy.is_empty();
    let r = RectF::new(f.f(6.0), y + f.f(2.0), width - f.f(12.0), y + row.height - f.f(2.0));
    let accent = if !s.known {
        p.text2
    } else if app.user {
        p.accent_text
    } else {
        p.bluetooth
    };
    draw_list_selection(c, r, selected, s.focused, hot, accent);

    let px = f.s(ICON) as f32;
    let left = f.f(18.0).round();
    let top = (y + row.height / 2.0 - px / 2.0).round();
    let picture = RectF::new(left, top, left + px, top + px);
    if !c.bitmap(&app.icon, app.icon_px, picture, if idle { 1.0 } else { 0.45 }) {
        c.fill(picture, p.control, f.f(6.0));
        c.icon(icon::ALL_APPS, picture, Font::Icon, p.text3);
    }

    let actions = (hot || selected) && idle;
    let right = if actions {
        s.action_rect(f, y, row.height, Slot::Launch).left - f.f(4.0)
    } else {
        r.right - f.f(8.0)
    };
    let line = |top: f32, bottom: f32| RectF::new(f.f(62.0), y + f.f(top), right, y + f.f(bottom));
    let label = if idle { p.text } else { p.text_disabled };
    c.text(&app.label, line(7.0, 27.0), Font::Body, label, Align::Left);
    let (below, color) = if idle {
        (&app.package, p.text3)
    } else {
        (&app.busy, p.accent_text)
    };
    c.text(below, line(27.0, 45.0), Font::Caption, color, Align::Left);
    if !actions {
        return;
    }
    for (slot, hit, glyph, shown, hot_color) in [
        (Slot::Launch, Hit::Launch(index), icon::PLAY, app.opens(), p.accent_text),
        (
            Slot::Uninstall,
            Hit::Uninstall(index),
            icon::DELETE,
            app.user,
            p.critical,
        ),
        (Slot::More, Hit::More(index), icon::MORE, true, p.text),
    ] {
        if !shown {
            continue;
        }
        let r = s.action_rect(f, y, row.height, slot);
        let under = s.hot == hit;
        if under {
            c.fill(r, p.control_hot, f.f(4.0));
        }
        c.icon(glyph, r, Font::Icon, if under { hot_color } else { p.text2 });
    }
}

/// Android apps dropped anywhere on the panel install; a click opens the file dialog.
fn drop_area(c: &mut Canvas<'_>, s: &State) {
    let (f, p, r) = (c.fonts(), palette(), s.parts.drop);
    let hot = s.hot == Hit::Drop;
    if hot {
        c.fill(r, p.hover, f.f(6.0));
    }
    let dashes = if hot { p.accent_text } else { p.text3 };
    c.stroke_dashed(r.inset(0.5, 0.5), dashes, f.f(6.0), f.f(1.0));
    let glyph = RectF::new(r.left + f.f(12.0), r.top, r.left + f.f(42.0), r.bottom);
    c.icon(icon::UPLOAD, glyph, Font::Icon, p.accent_text);
    let text = text::get(IDS_APPS_DROP);
    let left = r.left + f.f(50.0);
    let width = r.right - f.f(12.0) - left;
    let height = c.paragraph_height(&text, width, Font::Caption);
    let top = (r.top + r.bottom - height) / 2.0;
    let place = RectF::new(left, top, left + width, top + height + f.f(2.0));
    c.paragraph(&text, place, Font::Caption, if hot { p.text } else { p.text2 });
}
