// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The cards: `PaintReleaseCard`, `PaintSystemCard`, `PaintComponentsCard` and `Paint` of
//! `legacy/src/gui/MainWindowLayout.cpp`. Only reads what it is given.
use crate::ids::RADIUS;
use crate::layout::{self, Layout};
use crate::model::{self, Mark, Model, Row};
use wsa_apk::format_bytes;
use wsa_core::Level;
use wsa_gui::d2d::{Align, Canvas, Font};
use wsa_gui::geom::{Color, RectF};
use wsa_gui::theme::{self, Palette};
use wsa_gui::{icon, text};
use wsa_lang::ids::*;

/// How far the bar goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bar {
    /// A part of it, 0..1.
    At(f32),
    /// How far the job is is not known: a piece slides along it; where it is now, 0..1.
    Sliding(f32),
}

/// What is painted.
#[derive(Debug)]
pub struct Scene<'a> {
    pub model: &'a Model,
    pub rows: &'a [Row],
    pub layout: &'a Layout,
    pub status: (Level, &'a str),
    pub bar: Bar,
    /// The last job failed (true) or succeeded; `None`: one runs, or there was none.
    pub failed: Option<bool>,
}

fn card(c: &mut Canvas<'_>, r: RectF) {
    let (p, radius) = (theme::palette(), c.fonts().f(RADIUS));
    c.fill(r, p.card, radius);
    c.stroke(r, p.card_stroke, radius, 1.0);
}

fn level_color(p: &Palette, level: Level) -> Color {
    match level {
        Level::Error => p.critical,
        Level::Warning => p.caution,
        Level::Success => p.success,
        Level::Info => p.text2,
    }
}

/// Everything but the menu bar and the child windows.
pub fn cards(c: &mut Canvas<'_>, s: &Scene<'_>) {
    release_card(c, s);
    system_card(c, s);
    components_card(c, s);
    if let Some(log) = s.layout.log_card {
        card(c, log);
    }
}

fn release_card(c: &mut Canvas<'_>, s: &Scene<'_>) {
    let (f, p, l, m) = (c.fonts(), theme::palette(), s.layout, s.model);
    card(c, l.release_card);

    // The title with a green Android mark, the installed release at its right.
    let dot = f.f(5.0);
    let middle = f32::midpoint(l.title.top, l.title.bottom);
    c.circle((l.title.left + dot, middle), dot, p.accent_text);
    let title = RectF {
        left: l.title.left + 3.0 * dot,
        ..l.title
    };
    let name = text::get(IDS_CARD_RELEASE);
    c.text(&name, title, Font::Title, p.text, Align::Left);
    // Beside the title, never over it.
    let installed = RectF {
        left: (title.left + c.width(&name, Font::Title) + f.f(12.0)).min(title.right),
        ..title
    };
    let color = if m.state.version.is_empty() { p.text3 } else { p.success };
    c.text(&m.installed_text(), installed, Font::Caption, color, Align::Right);
    let meta = RectF {
        left: title.left,
        ..l.meta
    };
    let problem = m.manifest.is_none() && m.manifest_error.is_some();
    let color = if problem { p.caution } else { p.text2 };
    c.text(&m.release_text(), meta, Font::Caption, color, Align::Left);

    let rows = [
        (l.row_source, IDS_LABEL_SOURCE, None), // the rest of it is a button
        (l.row_folder, IDS_LABEL_FOLDER, Some(m.folder.display().to_string())),
        (l.row_download, IDS_LABEL_DOWNLOAD, Some(m.summary_text())),
    ];
    for (row, label, value) in rows {
        let split = row.left + l.label_width;
        let label_at = RectF { right: split, ..row };
        c.text(&text::get(label), label_at, Font::Label, p.text3, Align::Left);
        if let Some(value) = value {
            let value_at = RectF { left: split, ..row };
            c.text(&value, value_at, Font::Body, p.text, Align::Left);
        }
    }

    progress(c, s);
    let color = level_color(&p, s.status.0);
    c.text(s.status.1, l.status, Font::Caption, color, Align::Left);
}

/// The track, and on it how far the job is or a piece that slides.
fn progress(c: &mut Canvas<'_>, s: &Scene<'_>) {
    let (p, t) = (theme::palette(), s.layout.progress);
    let radius = t.height() / 2.0;
    c.fill(t, p.track, radius);
    let fill = match s.failed {
        Some(true) => p.critical,
        Some(false) => p.success,
        None => p.accent_text,
    };
    match s.bar {
        Bar::Sliding(phase) => {
            let segment = t.width() * 0.28;
            let x = t.left - segment + (t.width() + segment) * phase;
            let piece = RectF::new(x, t.top, x + segment, t.bottom).intersect(&t);
            if !piece.is_empty() {
                c.fill(piece, fill, radius);
            }
        }
        Bar::At(part) if part > 0.001 => {
            let right = t.left + t.width() * part.min(1.0);
            c.fill(RectF { right, ..t }, fill, radius);
        }
        Bar::At(_) => {}
    }
}

fn system_card(c: &mut Canvas<'_>, s: &Scene<'_>) {
    let (f, p, l) = (c.fonts(), theme::palette(), s.layout);
    card(c, l.system_card);
    let heading = layout::heading(f, l.system_card);
    c.text(&text::get(IDS_CARD_SYSTEM), heading, Font::Strong, p.text, Align::Left);

    // A row: its mark, label and value; the note (what the installation will change) right of the
    // label. On a screen too low for all of them they end at the card's edge.
    c.push_clip(l.system_card);
    for (i, row) in s.rows.iter().enumerate() {
        let r = l.system_row(f, i);
        let (glyph, color) = match row.mark {
            Mark::Ok => (icon::STATUS_OK, p.success),
            Mark::Todo => (icon::INFO, p.caution),
            Mark::Bad => (icon::STATUS_ERROR, p.critical),
            Mark::Alert => (icon::STATUS_WARN, p.critical),
            Mark::Wait => (icon::REFRESH, p.text3),
        };
        let left = r.left + f.f(22.0);
        let mark = RectF::new(r.left, r.top + f.f(2.0), left, r.top + f.f(20.0));
        c.text(&glyph.to_string(), mark, Font::IconSmall, color, Align::Left);
        let label = text::get(row.label);
        let first = RectF::new(left, r.top, r.right, r.top + f.f(18.0));
        c.text(&label, first, Font::Label, p.text3, Align::Left);
        let button = match l.register {
            Some(_) if row.label == IDS_SYS_GOOGLE => l.register_width + f.f(8.0),
            _ => 0.0,
        };
        if !row.note.is_empty() {
            let note = RectF {
                left: (left + c.width(&label, Font::Label) + f.f(12.0)).min(first.right),
                ..first
            };
            c.text(&row.note, note, Font::Caption, p.caution, Align::Right);
        }
        let second = RectF::new(left, r.top + f.f(18.0), r.right - button, r.bottom - f.f(4.0));
        let color = match row.mark {
            Mark::Bad | Mark::Alert => p.critical,
            Mark::Ok | Mark::Todo | Mark::Wait => p.text,
        };
        c.text(&row.value, second, Font::Body, color, Align::Left);
    }
    c.pop_clip();
}

fn components_card(c: &mut Canvas<'_>, s: &Scene<'_>) {
    let (f, p, l) = (c.fonts(), theme::palette(), s.layout);
    let area = l.components_card;
    card(c, area);
    let heading = layout::heading(f, area);
    let title = text::get(IDS_CARD_COMPONENTS);
    c.text(&title, heading, Font::Strong, p.text, Align::Left);
    let first = l.component_row(f, 0);
    if s.model.manifest.is_none() {
        let rest = RectF {
            bottom: layout::inner(f, area).bottom,
            ..first
        };
        c.paragraph(&text::get(IDS_COMPONENTS_EMPTY), rest, Font::Caption, p.text3);
        return;
    }
    c.push_clip(RectF::new(area.left, first.top, area.right, area.bottom - f.f(6.0)));
    // The states' pills share one width, wide enough for the longest state in this language.
    let states = [IDS_COMP_INSTALLED, IDS_COMP_UPDATE, IDS_COMP_NEW];
    let widths = states.map(|id| c.width(&text::get(id), Font::Caption) + f.f(16.0));
    let badge = widths.into_iter().fold(f.f(78.0), f32::max);
    for (i, (component, state)) in s.model.components().enumerate() {
        let r = l.component_row(f, i);
        let color = match state {
            IDS_COMP_INSTALLED => p.success,
            IDS_COMP_UPDATE => p.accent_text,
            _ => p.text2,
        };
        let pill_h = f.f(18.0);
        let top = f32::midpoint(r.top, r.bottom) - pill_h / 2.0;
        let pill = RectF::new(r.right - badge, top, r.right, top + pill_h);
        let size = RectF::new(pill.left - f.f(70.0), r.top, pill.left - f.f(8.0), r.bottom);
        let name_at = RectF::new(r.left, r.top, size.left - f.f(8.0), r.bottom);
        let name = model::component_name(&component.id);
        c.text(&name, name_at, Font::Body, p.text, Align::Left);
        let bytes = format_bytes(component.packed_size);
        c.text(&bytes, size, Font::Caption, p.text3, Align::Right);
        c.fill(pill, color.with_alpha(0.14), pill_h / 2.0);
        c.text(&text::get(state), pill, Font::Caption, color, Align::Center);
    }
    c.pop_clip();
}
