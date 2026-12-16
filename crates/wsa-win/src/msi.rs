// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Windows Installer databases (`msi.dll`), as far as `cargo xtask msi` needs them to write the Setup:
//! create or change a database with SQL, its summary information, transforms; and the text questions
//! a package in an ANSI code page raises ([`fits_code_page`], [`normalize`]).
//!
//! What `scripts/build_msi.ps1` did through the `WindowsInstaller.Installer` COM object, which sits on
//! these same functions. Nothing here installs, changes or removes a product.
#![allow(unsafe_code)]

use crate::error::{Error, Result, last_error};
use crate::handle::{HandleTraits, Unique};
use crate::wide::{from_wide, path_to_wide_z, to_wide, to_wide_z};
use std::marker::PhantomData;
use std::path::Path;
use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, FILETIME};
use windows_sys::Win32::Globalization::{
    NORM_FORM, NormalizationC, NormalizationD, NormalizeString, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte,
};
use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
    MSIDBOPEN_CREATE, MSIDBOPEN_READONLY, MSIDBOPEN_TRANSACT, MSIHANDLE, MsiCloseHandle, MsiCreateRecord,
    MsiCreateTransformSummaryInfoW, MsiDatabaseCommit, MsiDatabaseGenerateTransformW, MsiDatabaseImportW,
    MsiDatabaseOpenViewW, MsiFormatRecordW, MsiGetLastErrorRecord, MsiGetSummaryInformationW, MsiOpenDatabaseW,
    MsiRecordGetFieldCount, MsiRecordGetStringW, MsiRecordSetInteger, MsiRecordSetStreamW, MsiRecordSetStringW,
    MsiSummaryInfoPersist, MsiSummaryInfoSetPropertyW, MsiViewClose, MsiViewExecute, MsiViewFetch,
};

/// The property types of a summary information stream (`VARENUM`; `Win32_System_Variant` is not worth
/// a feature for four numbers).
const VT_I2: u32 = 2;
const VT_I4: u32 = 3;
const VT_LPSTR: u32 = 30;
const VT_FILETIME: u32 = 64;

/// `MsiCloseHandle` for [`Handle`].
#[derive(Debug)]
enum MsiTraits {}

impl HandleTraits for MsiTraits {
    type Raw = MSIHANDLE;
    const INVALID: MSIHANDLE = 0;
    unsafe fn close(raw: MSIHANDLE) {
        // SAFETY: an open handle owned by the caller (trait contract).
        unsafe { MsiCloseHandle(raw) };
    }
}

/// An open Windows Installer handle. It stays on its thread: `MsiCloseHandle` must be called by the one
/// that opened it.
#[derive(Debug)]
struct Handle(Unique<MsiTraits>, PhantomData<*const ()>);

impl Handle {
    /// Takes over what a function returned (0 is "none").
    ///
    /// # Safety
    /// `raw` is 0 or an open handle that the caller owns and does not close or use after this.
    unsafe fn adopt(raw: MSIHANDLE) -> Self {
        // SAFETY: as this function's contract.
        Self(unsafe { Unique::from_raw(raw) }, PhantomData)
    }

    fn get(&self) -> MSIHANDLE {
        self.0.get()
    }
}

/// A failed call with what Windows Installer itself says about it (its last error record names the
/// table, the column or the bad SQL; the code alone is often just 1615).
fn check(what: &str, code: u32) -> Result<()> {
    if code == ERROR_SUCCESS {
        return Ok(());
    }
    // SAFETY: no arguments; the record, if there is one, becomes ours.
    let record = unsafe { Handle::adopt(MsiGetLastErrorRecord()) };
    let detail = if record.get() == 0 {
        String::new()
    } else {
        text(|buffer, size| {
            // SAFETY: an open record; the buffer and its size are valid (`text`). 0: no installation.
            unsafe { MsiFormatRecordW(0, record.get(), buffer, size) }
        })
        .unwrap_or_default()
    };
    let context = match detail.trim() {
        "" => what.to_owned(),
        detail => format!("{what} [{detail}]"),
    };
    Err(Error::new(context, code))
}

/// Text from a function that fills a buffer and says `ERROR_MORE_DATA` with the length it needs. The
/// closure gets a buffer of `*size` characters; `size` leaves without the NUL.
fn text(mut call: impl FnMut(*mut u16, *mut u32) -> u32) -> std::result::Result<String, u32> {
    let mut buffer = vec![0u16; 256];
    loop {
        let mut size = buffer.len() as u32;
        match call(buffer.as_mut_ptr(), &raw mut size) {
            ERROR_SUCCESS => return Ok(from_wide(&buffer[..(size as usize).min(buffer.len())])),
            ERROR_MORE_DATA if size as usize >= buffer.len() => buffer.resize(size as usize + 1, 0),
            code => return Err(code),
        }
    }
}

/// A value of a row.
#[derive(Debug, Clone, Copy)]
pub enum Field<'a> {
    /// A null field.
    Null,
    /// A number.
    Int(i32),
    /// Text.
    Text(&'a str),
    /// The bytes of a file.
    Stream(&'a Path),
}

/// How [`Database::open`] opens the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// Only read.
    ReadOnly,
    /// Change an existing database; nothing is written before [`Database::commit`].
    Transact,
    /// A new database in place of any file there, written by [`Database::commit`].
    Create,
}

/// An open database (an .msi). Changes not committed are lost when it is dropped.
#[derive(Debug)]
pub struct Database {
    handle: Handle,
}

impl Database {
    /// Opens or creates a database.
    pub fn open(path: &Path, mode: OpenMode) -> Result<Self> {
        let wide = path_to_wide_z(path);
        let persist = match mode {
            OpenMode::ReadOnly => MSIDBOPEN_READONLY,
            OpenMode::Transact => MSIDBOPEN_TRANSACT,
            OpenMode::Create => MSIDBOPEN_CREATE,
        };
        let mut raw = 0;
        // SAFETY: a NUL-terminated path that outlives the call; `persist` is one of the API's own constants,
        // which are numbers in a pointer's place; `raw` receives the handle.
        let code = unsafe { MsiOpenDatabaseW(wide.as_ptr(), persist, &raw mut raw) };
        check(&format!("{}: opening the database", path.display()), code)?;
        Ok(Self {
            // SAFETY: the handle just opened, owned by nobody else.
            handle: unsafe { Handle::adopt(raw) },
        })
    }

    /// Opens a view of `sql` and runs it with `values` for its `?` marks.
    fn run(&self, sql: &str, values: &[Field<'_>]) -> Result<Handle> {
        let wide = to_wide_z(sql);
        let mut raw = 0;
        // SAFETY: an open database, a NUL-terminated query, a place for the handle.
        let code = unsafe { MsiDatabaseOpenViewW(self.handle.get(), wide.as_ptr(), &raw mut raw) };
        check(sql, code)?;
        // SAFETY: the view just opened, owned by nobody else.
        let view = unsafe { Handle::adopt(raw) };
        // SAFETY: a plain call; 0 (out of memory) is handled below.
        let record = unsafe {
            Handle::adopt(if values.is_empty() {
                0
            } else {
                MsiCreateRecord(values.len() as u32)
            })
        };
        if !values.is_empty() && record.get() == 0 {
            return Err(Error::last("MsiCreateRecord"));
        }
        for (field, value) in (1u32..).zip(values) {
            let code = match value {
                Field::Null => ERROR_SUCCESS, // a new record's fields are null
                // SAFETY: an open record with at least `field` fields.
                Field::Int(number) => unsafe { MsiRecordSetInteger(record.get(), field, *number) },
                Field::Text(text) => {
                    let text = to_wide_z(text);
                    // SAFETY: as above; the NUL-terminated text is copied.
                    unsafe { MsiRecordSetStringW(record.get(), field, text.as_ptr()) }
                }
                Field::Stream(path) => {
                    let path = path_to_wide_z(path);
                    // SAFETY: as above; the file's contents are read into the record.
                    unsafe { MsiRecordSetStreamW(record.get(), field, path.as_ptr()) }
                }
            };
            check(&format!("{sql}: value {field} ({value:?})"), code)?;
        }
        // SAFETY: an open view, and a record with the values or 0 when the query has no marks.
        let code = unsafe { MsiViewExecute(view.get(), record.get()) };
        check(&format!("{sql} {values:?}"), code)?;
        Ok(view)
    }

    /// Runs a statement that returns no rows; `values` fill its `?` marks.
    pub fn execute(&self, sql: &str, values: &[Field<'_>]) -> Result<()> {
        let view = self.run(sql, values)?;
        // SAFETY: an open view; closing it releases its cursor before the handle goes.
        check(sql, unsafe { MsiViewClose(view.get()) })
    }

    /// The rows of a SELECT, every field as text (a null one is empty; streams are not for this).
    pub fn rows(&self, sql: &str) -> Result<Vec<Vec<String>>> {
        let view = self.run(sql, &[])?;
        let mut rows = Vec::new();
        loop {
            let mut raw = 0;
            // SAFETY: an executed view and a place for the record.
            let code = unsafe { MsiViewFetch(view.get(), &raw mut raw) };
            if code == ERROR_NO_MORE_ITEMS {
                return Ok(rows);
            }
            check(sql, code)?;
            // SAFETY: the record just fetched, owned by nobody else.
            let record = unsafe { Handle::adopt(raw) };
            // SAFETY: an open record.
            let fields = unsafe { MsiRecordGetFieldCount(record.get()) };
            let row = (1..=fields).map(|field| {
                text(|buffer, size| {
                    // SAFETY: an open record; the buffer and its size are valid (`text`).
                    unsafe { MsiRecordGetStringW(record.get(), field, buffer, size) }
                })
                .map_err(|code| Error::new(sql, code))
            });
            rows.push(row.collect::<Result<_>>()?);
        }
    }

    /// Imports an `.idt` text archive table (`_ForceCodepage` sets the database's code page this way).
    pub fn import(&self, folder: &Path, file: &str) -> Result<()> {
        let (folder, name) = (path_to_wide_z(folder), to_wide_z(file));
        // SAFETY: an open database and two NUL-terminated strings that outlive the call.
        let code = unsafe { MsiDatabaseImportW(self.handle.get(), folder.as_ptr(), name.as_ptr()) };
        check(&format!("importing {file}"), code)
    }

    /// Writes the changes to the file.
    pub fn commit(&self) -> Result<()> {
        // SAFETY: an open database.
        check("committing the database", unsafe {
            MsiDatabaseCommit(self.handle.get())
        })
    }

    /// Writes to `transform` what turns `reference` into this database, with its summary information (no
    /// validation and no suppressed errors).
    pub fn write_transform(&self, reference: &Database, transform: &Path) -> Result<()> {
        let path = path_to_wide_z(transform);
        // SAFETY: two open databases and a NUL-terminated path; the last two are reserved, 0.
        let code =
            unsafe { MsiDatabaseGenerateTransformW(self.handle.get(), reference.handle.get(), path.as_ptr(), 0, 0) };
        check(&format!("{}: generating the transform", transform.display()), code)?;
        // SAFETY: as above.
        let code =
            unsafe { MsiCreateTransformSummaryInfoW(self.handle.get(), reference.handle.get(), path.as_ptr(), 0, 0) };
        check(&format!("{}: the transform's summary", transform.display()), code)
    }

    /// Sets properties of the summary information (it is in the file after [`Self::commit`]).
    pub fn set_summary(&self, properties: &[(u32, Summary<'_>)]) -> Result<()> {
        let mut raw = 0;
        // SAFETY: an open database, no path, the number of properties that may change, a place for the handle.
        let code = unsafe {
            MsiGetSummaryInformationW(
                self.handle.get(),
                std::ptr::null(),
                properties.len() as u32,
                &raw mut raw,
            )
        };
        check("opening the summary information", code)?;
        // SAFETY: the handle just opened, owned by nobody else.
        let summary = unsafe { Handle::adopt(raw) };
        for (id, value) in properties {
            let (mut kind, mut number, mut time, mut text) = (VT_I4, 0, FILETIME::default(), None);
            match *value {
                Summary::Short(n) => (kind, number) = (VT_I2, i32::from(n)),
                Summary::Int(n) => number = n,
                Summary::Text(t) => (kind, text) = (VT_LPSTR, Some(to_wide_z(t))),
                Summary::Time(ticks) => {
                    kind = VT_FILETIME;
                    time.dwLowDateTime = ticks as u32;
                    time.dwHighDateTime = (ticks >> 32) as u32;
                }
            }
            let wide = text.as_ref().map_or(std::ptr::null(), Vec::as_ptr);
            // SAFETY: an open summary; `time` and the NUL-terminated text outlive the call, which reads the one
            // of the three that `kind` names.
            let code = unsafe { MsiSummaryInfoSetPropertyW(summary.get(), *id, kind, number, &raw mut time, wide) };
            check(&format!("summary property {id}"), code)?;
        }
        // SAFETY: an open summary.
        check("writing the summary information", unsafe {
            MsiSummaryInfoPersist(summary.get())
        })
    }
}

/// A value of the summary information.
#[derive(Debug, Clone, Copy)]
pub enum Summary<'a> {
    /// A 16-bit number (the code page).
    Short(i16),
    /// A 32-bit number.
    Int(i32),
    /// Text.
    Text(&'a str),
    /// A time in 100-nanosecond steps since 1601 (`FILETIME`).
    Time(u64),
}

/// A new random GUID, as Windows Installer writes them: `{0A1B...}`, in capitals.
pub fn new_guid() -> Result<String> {
    let guid = windows_core::GUID::new().map_err(|e| Error::from_windows("UuidCreate", &e))?;
    let [a, b, rest @ ..] = guid.data4;
    let rest: String = rest.iter().map(|byte| format!("{byte:02X}")).collect();
    Ok(format!(
        "{{{:08X}-{:04X}-{:04X}-{a:02X}{b:02X}-{rest}}}",
        guid.data1, guid.data2, guid.data3
    ))
}

/// A time in 100-nanosecond steps since 1601 (`FILETIME`) as this PC's clock shows it: zip files keep
/// local times.
pub fn local_file_time(ticks: u64) -> Result<u64> {
    let utc = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut local = FILETIME::default();
    // SAFETY: two FILETIMEs that outlive the call.
    if unsafe { FileTimeToLocalFileTime(&raw const utc, &raw mut local) } == 0 {
        return Err(Error::last("FileTimeToLocalFileTime"));
    }
    Ok(u64::from(local.dwHighDateTime) << 32 | u64::from(local.dwLowDateTime))
}

/// Whether an ANSI code page can hold `text` exactly: no letter replaced by "?" or by one that looks
/// like it.
#[must_use]
pub fn fits_code_page(text: &str, code_page: u32) -> bool {
    let wide = to_wide(text);
    if wide.is_empty() {
        return true;
    }
    let mut replaced = 0;
    // SAFETY: a buffer of `wide.len()` characters; without an output buffer the call only converts and
    // counts; `replaced` outlives it.
    let size = unsafe {
        WideCharToMultiByte(
            code_page,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            &raw mut replaced,
        )
    };
    size != 0 && replaced == 0
}

/// How [`normalize`] writes letters with marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Composed where Unicode has the letter (NFC).
    Composed,
    /// A base letter and its marks (NFD).
    Decomposed,
}

/// The text in a Unicode normalization form (`NormalizeString`).
pub fn normalize(text: &str, form: Form) -> Result<String> {
    let wide = to_wide(text);
    if wide.is_empty() {
        return Ok(String::new());
    }
    let form: NORM_FORM = match form {
        Form::Composed => NormalizationC,
        Form::Decomposed => NormalizationD,
    };
    let call = |out: *mut u16, room: i32| {
        // SAFETY: the source is `wide.len()` characters; `out` is null with no room (asks for an estimate) or a
        // buffer of `room` characters.
        unsafe { NormalizeString(form, wide.as_ptr(), wide.len() as i32, out, room) }
    };
    let mut room = call(std::ptr::null_mut(), 0);
    // The first answer is an estimate; a call that finds it short answers with a better one, negated.
    for _ in 0..10 {
        if room <= 0 {
            break;
        }
        let mut out = vec![0u16; room as usize];
        let written = call(out.as_mut_ptr(), room);
        if written > 0 {
            return Ok(from_wide(&out[..written as usize]));
        }
        room = -written;
    }
    Err(Error::new("NormalizeString", last_error()))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(std::path::PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("wsa-win-msi-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const TABLE: &str = "CREATE TABLE `T` (`K` CHAR(72) NOT NULL, `N` LONG, `V` LONGCHAR LOCALIZABLE PRIMARY KEY `K`)";

    #[test]
    fn rows_survive_the_commit_and_a_rollback_does_not() {
        let folder = Folder::new("rows");
        let path = folder.0.join("t.msi");
        let long = "ł".repeat(1000);
        {
            let db = Database::open(&path, OpenMode::Create).unwrap();
            db.execute(TABLE, &[]).unwrap();
            let insert = "INSERT INTO `T` (`K`, `N`, `V`) VALUES (?, ?, ?)";
            db.execute(insert, &[Field::Text("a"), Field::Int(-7), Field::Text("text")])
                .unwrap();
            db.execute(insert, &[Field::Text("b"), Field::Null, Field::Null])
                .unwrap();
            db.set_summary(&[
                (1, Summary::Short(1252)),
                (2, Summary::Text("title")),
                (14, Summary::Int(500)),
            ])
            .unwrap();
            db.commit().unwrap();
        }
        {
            let db = Database::open(&path, OpenMode::Transact).unwrap();
            db.execute("UPDATE `T` SET `V` = ?", &[Field::Text(&long)]).unwrap();
            assert_eq!(db.rows("SELECT `V` FROM `T`").unwrap()[0], [long.as_str()]);
        }
        let db = Database::open(&path, OpenMode::ReadOnly).unwrap();
        let rows = db.rows("SELECT `K`, `N`, `V` FROM `T` ORDER BY `K`").unwrap();
        assert_eq!(rows, [["a", "-7", "text"], ["b", "", ""]]);
    }

    #[test]
    fn errors_name_the_problem() {
        let folder = Folder::new("errors");
        let db = Database::open(&folder.0.join("t.msi"), OpenMode::Create).unwrap();
        let e = db
            .execute("INSERT INTO `Missing` (`A`) VALUES (?)", &[Field::Int(1)])
            .unwrap_err();
        assert!(e.context().contains("Missing"), "{e}");
        assert!(Database::open(&folder.0.join("none.msi"), OpenMode::ReadOnly).is_err());
    }

    #[test]
    fn code_pages_refuse_what_they_lack() {
        assert!(fits_code_page("Zakończ", 1250));
        assert!(!fits_code_page("ł", 1252)); // best fit would write "l"
        assert!(fits_code_page("日本語", 932));
        assert!(!fits_code_page("한", 932));
        assert!(fits_code_page("", 1252));
    }

    #[test]
    fn normalization_composes_and_takes_apart() {
        assert_eq!(normalize("ặ", Form::Decomposed).unwrap(), "a\u{323}\u{306}");
        assert_eq!(normalize("a\u{323}\u{306}", Form::Composed).unwrap(), "ặ");
        assert_eq!(normalize("", Form::Composed).unwrap(), "");
        let long = "ế".repeat(500);
        assert_eq!(
            normalize(&normalize(&long, Form::Decomposed).unwrap(), Form::Composed).unwrap(),
            long
        );
    }

    #[test]
    fn guids_are_new_and_well_formed() {
        let (a, b) = (new_guid().unwrap(), new_guid().unwrap());
        assert_ne!(a, b);
        let dashes: Vec<usize> = a.match_indices('-').map(|(at, _)| at).collect();
        assert_eq!((a.len(), dashes), (38, vec![9, 14, 19, 24]));
        assert_eq!(a, a.to_ascii_uppercase());
    }

    #[test]
    fn local_time_is_a_time_zone_away() {
        let ticks = 134_000_000_000_000_000;
        let away = local_file_time(ticks).unwrap().abs_diff(ticks);
        assert!(
            away <= 14 * 3600 * 10_000_000 && away.is_multiple_of(900 * 10_000_000),
            "{away}"
        );
    }
}
