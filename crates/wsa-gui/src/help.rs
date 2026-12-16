// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The help listing of a dialog in a rich edit: `HelpEntry` and `FillHelp` of
//! `legacy/src/gui/Dialogs.{h,cpp}`. Terms (commands) in the accent colour, their descriptions from
//! one column on and wrapped there, a term too long for its column with its description below it.
#![allow(unsafe_code)]

use crate::d2d::Fonts;
use crate::geom::lround;
use crate::{sys, theme};
use std::cell::OnceCell;
use windows::Win32::Foundation::{COLORREF, HWND, POINTL};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::UI::Controls::RichEdit::{
    CFE_BOLD, CFE_EFFECTS, CFM_BOLD, CFM_COLOR, CFM_FACE, CFM_SIZE, CHARFORMAT2W, CHARFORMATW, EM_GETLANGOPTIONS,
    EM_SETBKGNDCOLOR, EM_SETCHARFORMAT, EM_SETLANGOPTIONS, EM_SETPARAFORMAT, EM_SETTEXTEX, EM_SETTYPOGRAPHYOPTIONS,
    IMF_AUTOFONT, PARAFORMAT, PARAFORMAT2, PFA_JUSTIFY, PFA_LEFT, PFM_ALIGNMENT, PFM_OFFSET, PFM_STARTINDENT,
    PFM_TABSTOPS, SCF_ALL, SCF_SELECTION, SETTEXTEX, ST_DEFAULT, TO_ADVANCEDTYPOGRAPHY,
};
use windows::Win32::UI::Controls::{EM_POSFROMCHAR, EM_SETMARGINS, EM_SETSEL};
use windows::Win32::UI::WindowsAndMessaging::{EC_LEFTMARGIN, EC_RIGHTMARGIN, SB_TOP, WM_VSCROLL};
use windows_core::w;

/// One row of a help listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelpEntry {
    Title(String),
    Heading(String),
    /// A line of text, in the monospace font.
    Text(String),
    /// A term (a command) with its description in a column beside it.
    Term {
        term: String,
        text: String,
    },
}

/// The listing's columns, in characters, as in the console's help.
const INDENT: usize = 2;
const COLUMN: usize = 28;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    /// Titles and headings: bold, the UI font.
    Heading,
    /// A command: the accent colour, the monospace font.
    Term,
    /// A description: the UI font, justified without gaps.
    Prose,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Span {
    start: usize,
    end: usize,
    style: Style,
}

/// A paragraph's indents, in characters.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Paragraph {
    start: usize,
    indent: usize,
    /// Of the lines after the first.
    hanging: usize,
    tab: usize,
    justify: bool,
}

/// The text with what it looks like; positions in UTF-16 units, as the rich edit counts.
#[derive(Debug, Default)]
struct Listing {
    text: String,
    at: usize,
    spans: Vec<Span>,
    paragraphs: Vec<Paragraph>,
}

impl Listing {
    fn push(&mut self, part: &str) {
        self.text.push_str(part);
        self.at += part.encode_utf16().count();
    }

    fn add(&mut self, part: &str, style: Style) {
        let start = self.at;
        self.push(part);
        let end = self.at;
        self.spans.push(Span { start, end, style });
    }

    fn paragraph(&mut self, indent: usize, hanging: usize, tab: usize, justify: bool) {
        self.paragraphs.push(Paragraph {
            start: self.at,
            indent,
            hanging,
            tab,
            justify,
        });
    }

    fn of(entries: &[HelpEntry]) -> Self {
        let mut l = Self::default();
        for entry in entries {
            match entry {
                HelpEntry::Title(text) => l.add(text, Style::Heading),
                HelpEntry::Heading(text) => {
                    l.push("\r");
                    l.add(text, Style::Heading);
                }
                HelpEntry::Text(text) => {
                    l.push("\r");
                    l.push(text);
                }
                HelpEntry::Term { term, text } => {
                    if INDENT + term.encode_utf16().count() + 2 <= COLUMN {
                        l.paragraph(INDENT, COLUMN - INDENT, COLUMN, true);
                        l.add(term, Style::Term);
                        l.push("\t");
                    } else {
                        l.paragraph(INDENT, 0, 0, false);
                        l.add(term, Style::Term);
                        l.push("\r");
                        l.paragraph(COLUMN, 0, 0, true);
                    }
                    l.add(text, Style::Prose);
                }
            }
            l.push("\r");
        }
        if l.text.ends_with('\r') {
            l.text.pop();
        }
        l
    }
}

/// Msftedit's rich edit (`MSFTEDIT_CLASS`), loaded from System32 the first time a listing needs it.
pub(crate) fn load_rich_edit() -> bool {
    thread_local!(static LOADED: OnceCell<bool> = const { OnceCell::new() });
    LOADED.with(|loaded| {
        // SAFETY: a system library, from System32 only; it stays loaded.
        *loaded
            .get_or_init(|| unsafe { LoadLibraryExW(w!("Msftedit.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_ok())
    })
}

/// The rich edit being filled.
struct RichEdit(HWND);

impl RichEdit {
    fn send(&self, message: u32, wparam: usize, lparam: isize) -> isize {
        // SAFETY: the callers below pass plain values, or pointers to the structure the message
        // documents, alive across the call, to a rich edit of this thread.
        unsafe { sys::send(self.0, message, wparam, lparam) }
    }

    fn set_text(&self, text: &str) {
        let plain = SETTEXTEX {
            flags: ST_DEFAULT,
            codepage: 1200, // UTF-16
        };
        let wide = wsa_win::wide::to_wide_z(text);
        self.send(EM_SETTEXTEX, (&raw const plain) as usize, wide.as_ptr() as isize);
    }

    fn select(&self, start: usize, end: isize) {
        self.send(EM_SETSEL, start, end);
    }

    /// The x of a character.
    fn left(&self, index: isize) -> f64 {
        let mut p = POINTL::default();
        self.send(EM_POSFROMCHAR, (&raw mut p) as usize, index);
        p.x.into()
    }

    /// Indents in twips, for the selected paragraphs.
    fn set_paragraph(&self, indent: i32, hanging: i32, tab: i32, justify: bool) {
        let mut format = PARAFORMAT2 {
            Base: PARAFORMAT {
                cbSize: size_of::<PARAFORMAT2>() as u32,
                dwMask: PFM_STARTINDENT | PFM_OFFSET | PFM_TABSTOPS | PFM_ALIGNMENT,
                dxStartIndent: indent,
                dxOffset: hanging,
                wAlignment: if justify { PFA_JUSTIFY } else { PFA_LEFT },
                ..Default::default()
            },
            ..Default::default()
        };
        if tab > 0 {
            format.Base.cTabCount = 1;
            format.Base.rgxTabs[0] = tab as u32;
        }
        self.send(EM_SETPARAFORMAT, 0, (&raw const format) as isize);
    }
}

/// Fills a rich edit with the listing in its current font (again after a DPI change or under another
/// theme).
pub(crate) fn fill(edit: HWND, fonts: &Fonts, entries: &[HelpEntry]) {
    let e = RichEdit(edit);
    let p = theme::palette();
    e.send(EM_SETBKGNDCOLOR, 0, theme::gdi_opaque(p.control) as isize);
    let options = e.send(EM_GETLANGOPTIONS, 0, 0) & !(IMF_AUTOFONT as isize);
    e.send(EM_SETLANGOPTIONS, 0, options);
    let margins = crate::win::make_long(fonts.s(2) as u32, fonts.s(12) as u32) as isize;
    e.send(EM_SETMARGINS, (EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize, margins);
    // Justified paragraphs need the rich edit's advanced typography.
    let typography = TO_ADVANCEDTYPOGRAPHY as usize;
    e.send(EM_SETTYPOGRAPHYOPTIONS, typography, typography as isize);

    // Indents are twips, the font is pixels: measure both in the control itself, ten characters and
    // then the same line indented by an inch, so the columns match the characters exactly.
    e.set_text("0000000000");
    let (x0, x9) = (e.left(0), e.left(9));
    let cell = (x9 - x0) / 9.0;
    e.select(0, 0);
    e.set_paragraph(1440, 0, 0, false);
    let mut inch = e.left(0) - x0;
    if inch <= 0.0 {
        inch = fonts.dpi().into();
    }
    let twips = |chars: usize| (chars as f64 * cell * 1440.0 / inch).round() as i32;

    let listing = Listing::of(entries);
    e.set_text(&listing.text);
    e.select(0, -1);
    e.set_paragraph(0, 0, 0, false); // nothing left over from the measuring
    let body = COLORREF(theme::gdi_opaque(p.text));
    let accent = COLORREF(theme::gdi_opaque(p.accent_text));
    let mut format = CHARFORMAT2W {
        Base: CHARFORMATW {
            cbSize: size_of::<CHARFORMAT2W>() as u32,
            dwMask: CFM_COLOR | CFM_BOLD,
            crTextColor: body,
            // The UI font at the dialog's 13 px, in the twips the rich edit measures in.
            yHeight: lround(fonts.f(13.0) * 1440.0 / inch as f32),
            ..Default::default()
        },
        ..Default::default()
    };
    let family = fonts.ui_family().encode_utf16().take(31);
    for (unit, to) in family.zip(&mut format.Base.szFaceName) {
        *to = unit;
    }
    e.send(EM_SETCHARFORMAT, SCF_ALL as usize, (&raw const format) as isize);
    for span in &listing.spans {
        let monospace = span.style == Style::Term;
        format.Base.dwMask = if monospace {
            CFM_COLOR | CFM_BOLD
        } else {
            CFM_COLOR | CFM_BOLD | CFM_FACE | CFM_SIZE
        };
        format.Base.crTextColor = if monospace { accent } else { body };
        format.Base.dwEffects = if span.style == Style::Heading {
            CFE_BOLD
        } else {
            CFE_EFFECTS(0)
        };
        e.select(span.start, span.end as isize);
        e.send(EM_SETCHARFORMAT, SCF_SELECTION as usize, (&raw const format) as isize);
    }
    for q in &listing.paragraphs {
        e.select(q.start, q.start as isize);
        let hanging = twips(q.indent + q.hanging) - twips(q.indent);
        e.set_paragraph(twips(q.indent), hanging, twips(q.tab), q.justify);
    }
    e.select(0, 0);
    e.send(WM_VSCROLL, SB_TOP.0 as usize, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(term: &str, text: &str) -> HelpEntry {
        HelpEntry::Term {
            term: term.into(),
            text: text.into(),
        }
    }

    #[test]
    fn the_listing_lays_out_its_columns() {
        let l = Listing::of(&[
            HelpEntry::Title("WSA-Rust".into()),
            HelpEntry::Heading("Commands".into()),
            term("install", "Installs"),
            term("a-command-too-long-for-its-column", "Below"),
            HelpEntry::Text("End".into()),
        ]);
        assert_eq!(
            l.text,
            "WSA-Rust\r\rCommands\rinstall\tInstalls\ra-command-too-long-for-its-column\rBelow\r\rEnd"
        );
        assert_eq!(l.paragraphs.len(), 3);
        assert_eq!(
            (l.paragraphs[0].indent, l.paragraphs[0].hanging, l.paragraphs[0].tab),
            (2, 26, 28)
        );
        assert_eq!((l.paragraphs[2].indent, l.paragraphs[2].justify), (28, true));
        let units: Vec<u16> = l.text.encode_utf16().collect();
        let of = |s: &Span| String::from_utf16_lossy(&units[s.start..s.end]);
        let texts: Vec<String> = l.spans.iter().map(of).collect();
        assert_eq!(texts[2..4], ["install".to_owned(), "Installs".to_owned()]);
    }

    #[test]
    fn positions_count_utf_16() {
        let l = Listing::of(&[term("𝄞", "ł"), term("x", "y")]);
        assert_eq!(
            l.spans[0],
            Span {
                start: 0,
                end: 2,
                style: Style::Term
            }
        );
        assert_eq!(
            l.spans[1],
            Span {
                start: 3,
                end: 4,
                style: Style::Prose
            }
        );
        assert_eq!(l.paragraphs[1].start, 5);
    }
}
