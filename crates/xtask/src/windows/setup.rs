// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The database of the Setup in English: every table Windows Installer reads, in the order the script
//! wrote them.
//!
//! - per machine, in `%ProgramFiles%\WSA`. The folder is fixed: the background host starts at logon with
//!   the highest rights and must run from a folder only administrators can change, and WSA-Rust looks for
//!   itself there;
//! - WSA-Rust's own work around it: its background host is stopped before files change and started again
//!   after an update, and removing WSA-Rust runs "WSA-Rust.exe uninstall" first, so the Windows Subsystem
//!   for Android, its disks, its registration and the host's logon task go too (as the user who removes it,
//!   with that user's full rights);
//! - major upgrades (one UpgradeCode, component IDs derived from the file names), no downgrade, an Apps &
//!   Features entry with the icon and the project's links;
//! - a product of its own next to WSA-Next, the C++ one: another UpgradeCode, folder, registry keys, file
//!   type names and logon task. Nothing here changes WSA-Next (see "WSA-Next" below).

use super::languages::{Manufacturer, Texts};
use super::wizard::{Caption, DIALOGS, MAPPINGS, Wizard};
use super::{Platform, guid};
use crate::error::{Error, Result, fail};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use wsa_win::msi::Field::{Int, Null, Stream, Text};
use wsa_win::msi::{Database, Field, OpenMode, Summary, new_guid};

/// The identity of WSA-Rust across all its versions, made for it on 2026-12-15. NEVER change it: Windows
/// finds earlier versions by it and replaces them, the component IDs are derived from it, and WSA-Rust.exe
/// finds its Setup by it (`SETUP_UPGRADE_CODE` in `crates\wsa-core\src\config.rs`, checked by `msi`).
pub const UPGRADE_CODE: &str = "{82096204-73F1-44AB-958E-4123E79C42F5}";
/// WSA-Next's (`legacy\build_msi.ps1`), only to recognise that product. Never in the Upgrade table: what
/// is listed there can be removed by RemoveExistingProducts.
pub const WSA_NEXT_UPGRADE_CODE: &str = "{8F4A9E21-6C3D-4B7A-9E12-5D8A1C3F4E90}";

/// Windows 11, as WSA-Rust.exe.
pub const NEED_WINDOWS: &str = "VersionNT64 AND (Installed OR NOT WINDOWSBUILD OR WINDOWSBUILD >= 22000)";
pub const NO_NEWER: &str = "NOT NEWERVERSIONDETECTED OR Installed";

/// What the progress page says while an action runs, and its string.
pub const ACTION_TEXTS: [(&str, &str); 3] = [
    ("StopHosts", "ActionStopHosts"),
    ("RemoveWsaRust", "ActionRemoveWsa"),
    ("RemoveWsaRustAll", "ActionRemoveWsa"),
];

#[rustfmt::skip]
const SCHEMA: [&str; 30] = [
    "CREATE TABLE `Property` (`Property` CHAR(72) NOT NULL, `Value` LONGCHAR NOT NULL LOCALIZABLE PRIMARY KEY `Property`)",
    "CREATE TABLE `Directory` (`Directory` CHAR(72) NOT NULL, `Directory_Parent` CHAR(72), `DefaultDir` CHAR(255) NOT NULL LOCALIZABLE PRIMARY KEY `Directory`)",
    "CREATE TABLE `Component` (`Component` CHAR(72) NOT NULL, `ComponentId` CHAR(38), `Directory_` CHAR(72) NOT NULL, `Attributes` SHORT NOT NULL, `Condition` CHAR(255), `KeyPath` CHAR(72) PRIMARY KEY `Component`)",
    "CREATE TABLE `Feature` (`Feature` CHAR(38) NOT NULL, `Feature_Parent` CHAR(38), `Title` CHAR(64) LOCALIZABLE, `Description` CHAR(255) LOCALIZABLE, `Display` SHORT, `Level` SHORT NOT NULL, `Directory_` CHAR(72), `Attributes` SHORT NOT NULL PRIMARY KEY `Feature`)",
    "CREATE TABLE `FeatureComponents` (`Feature_` CHAR(38) NOT NULL, `Component_` CHAR(72) NOT NULL PRIMARY KEY `Feature_`, `Component_`)",
    "CREATE TABLE `File` (`File` CHAR(72) NOT NULL, `Component_` CHAR(72) NOT NULL, `FileName` CHAR(255) NOT NULL LOCALIZABLE, `FileSize` LONG NOT NULL, `Version` CHAR(72), `Language` CHAR(20), `Attributes` SHORT, `Sequence` SHORT NOT NULL PRIMARY KEY `File`)",
    "CREATE TABLE `Media` (`DiskId` SHORT NOT NULL, `LastSequence` SHORT NOT NULL, `DiskPrompt` CHAR(64) LOCALIZABLE, `Cabinet` CHAR(255), `VolumeLabel` CHAR(32), `Source` CHAR(72) PRIMARY KEY `DiskId`)",
    "CREATE TABLE `Icon` (`Name` CHAR(72) NOT NULL, `Data` OBJECT NOT NULL PRIMARY KEY `Name`)",
    "CREATE TABLE `Binary` (`Name` CHAR(72) NOT NULL, `Data` OBJECT NOT NULL PRIMARY KEY `Name`)",
    "CREATE TABLE `Shortcut` (`Shortcut` CHAR(72) NOT NULL, `Directory_` CHAR(72) NOT NULL, `Name` CHAR(128) NOT NULL LOCALIZABLE, `Component_` CHAR(72) NOT NULL, `Target` CHAR(72) NOT NULL, `Arguments` CHAR(255), `Description` CHAR(255) LOCALIZABLE, `Hotkey` SHORT, `Icon_` CHAR(72), `IconIndex` SHORT, `ShowCmd` SHORT, `WkDir` CHAR(72) PRIMARY KEY `Shortcut`)",
    "CREATE TABLE `Registry` (`Registry` CHAR(72) NOT NULL, `Root` SHORT NOT NULL, `Key` CHAR(255) NOT NULL LOCALIZABLE, `Name` CHAR(255) LOCALIZABLE, `Value` LONGCHAR LOCALIZABLE, `Component_` CHAR(72) NOT NULL PRIMARY KEY `Registry`)",
    "CREATE TABLE `Upgrade` (`UpgradeCode` CHAR(38) NOT NULL, `VersionMin` CHAR(20), `VersionMax` CHAR(20), `Language` CHAR(255), `Attributes` LONG NOT NULL, `Remove` CHAR(255), `ActionProperty` CHAR(72) NOT NULL PRIMARY KEY `UpgradeCode`, `VersionMin`, `VersionMax`, `Language`, `Attributes`)",
    "CREATE TABLE `LaunchCondition` (`Condition` CHAR(255) NOT NULL, `Description` CHAR(255) NOT NULL LOCALIZABLE PRIMARY KEY `Condition`)",
    "CREATE TABLE `AppSearch` (`Property` CHAR(72) NOT NULL, `Signature_` CHAR(72) NOT NULL PRIMARY KEY `Property`, `Signature_`)",
    "CREATE TABLE `Signature` (`Signature` CHAR(72) NOT NULL, `FileName` CHAR(255) NOT NULL, `MinVersion` CHAR(20), `MaxVersion` CHAR(20), `MinSize` LONG, `MaxSize` LONG, `MinDate` LONG, `MaxDate` LONG, `Languages` CHAR(255) PRIMARY KEY `Signature`)",
    "CREATE TABLE `DrLocator` (`Signature_` CHAR(72) NOT NULL, `Parent` CHAR(72), `Path` CHAR(255), `Depth` SHORT PRIMARY KEY `Signature_`, `Parent`, `Path`)",
    "CREATE TABLE `RegLocator` (`Signature_` CHAR(72) NOT NULL, `Root` SHORT NOT NULL, `Key` CHAR(255) NOT NULL, `Name` CHAR(255), `Type` SHORT PRIMARY KEY `Signature_`)",
    "CREATE TABLE `CompLocator` (`Signature_` CHAR(72) NOT NULL, `ComponentId` CHAR(38) NOT NULL, `Type` SHORT PRIMARY KEY `Signature_`)",
    "CREATE TABLE `CustomAction` (`Action` CHAR(72) NOT NULL, `Type` SHORT NOT NULL, `Source` CHAR(72), `Target` CHAR(255) PRIMARY KEY `Action`)",
    "CREATE TABLE `ActionText` (`Action` CHAR(72) NOT NULL, `Description` CHAR(64) LOCALIZABLE, `Template` CHAR(128) LOCALIZABLE PRIMARY KEY `Action`)",
    "CREATE TABLE `InstallExecuteSequence` (`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT PRIMARY KEY `Action`)",
    "CREATE TABLE `InstallUISequence` (`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT PRIMARY KEY `Action`)",
    "CREATE TABLE `AdminExecuteSequence` (`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT PRIMARY KEY `Action`)",
    "CREATE TABLE `CheckBox` (`Property` CHAR(72) NOT NULL, `Value` CHAR(64) PRIMARY KEY `Property`)",
    "CREATE TABLE `TextStyle` (`TextStyle` CHAR(72) NOT NULL, `FaceName` CHAR(32) NOT NULL, `Size` SHORT NOT NULL, `Color` LONG, `StyleBits` SHORT PRIMARY KEY `TextStyle`)",
    "CREATE TABLE `Dialog` (`Dialog` CHAR(72) NOT NULL, `HCentering` SHORT NOT NULL, `VCentering` SHORT NOT NULL, `Width` SHORT NOT NULL, `Height` SHORT NOT NULL, `Attributes` LONG, `Title` CHAR(128) LOCALIZABLE, `Control_First` CHAR(50) NOT NULL, `Control_Default` CHAR(50), `Control_Cancel` CHAR(50) PRIMARY KEY `Dialog`)",
    "CREATE TABLE `Control` (`Dialog_` CHAR(72) NOT NULL, `Control` CHAR(50) NOT NULL, `Type` CHAR(20) NOT NULL, `X` SHORT NOT NULL, `Y` SHORT NOT NULL, `Width` SHORT NOT NULL, `Height` SHORT NOT NULL, `Attributes` LONG, `Property` CHAR(50), `Text` LONGCHAR LOCALIZABLE, `Control_Next` CHAR(50), `Help` CHAR(50) LOCALIZABLE PRIMARY KEY `Dialog_`, `Control`)",
    "CREATE TABLE `ControlEvent` (`Dialog_` CHAR(72) NOT NULL, `Control_` CHAR(50) NOT NULL, `Event` CHAR(50) NOT NULL, `Argument` CHAR(255) NOT NULL, `Condition` CHAR(255), `Ordering` SHORT PRIMARY KEY `Dialog_`, `Control_`, `Event`, `Argument`, `Condition`)",
    "CREATE TABLE `ControlCondition` (`Dialog_` CHAR(72) NOT NULL, `Control_` CHAR(50) NOT NULL, `Action` CHAR(50) NOT NULL, `Condition` CHAR(255) NOT NULL PRIMARY KEY `Dialog_`, `Control_`, `Action`, `Condition`)",
    "CREATE TABLE `EventMapping` (`Dialog_` CHAR(72) NOT NULL, `Control_` CHAR(50) NOT NULL, `Event` CHAR(50) NOT NULL, `Attribute` CHAR(50) NOT NULL PRIMARY KEY `Dialog_`, `Control_`, `Event`)",
];

/// A file the Setup installs, in a component of its own (its key path).
#[derive(Debug)]
pub struct InstalledFile {
    pub key: String,
    pub component: String,
    pub directory: &'static str,
    pub name: String,
    pub source: PathBuf,
    pub size: u64,
    /// The version of the executable; other files have none.
    pub version: Option<String>,
}

/// What the database is written from.
#[derive(Debug)]
pub struct Contents<'a> {
    pub platform: Platform,
    /// In the order they have in the cabinet.
    pub files: &'a [InstalledFile],
    pub product_version: &'a str,
    pub texts: &'a Texts,
    pub wizard: &'a Wizard,
    pub manufacturer: &'a Manufacturer,
    pub icon: &'a Path,
    pub dialog_picture: &'a Path,
    pub banner_picture: &'a Path,
    pub cabinet: &'a Path,
}

/// An error of Windows Installer's as one of this program's.
pub fn failed(e: wsa_win::Error) -> Error {
    fail(e.to_string())
}

/// `FILETIME` ticks of a time.
pub fn file_time(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    (since.as_nanos() / 100) as u64 + 116_444_736_000_000_000
}

/// Windows Installer's name of the platform and the languages of a package (summary "Template"). Arm64
/// needs schema 500, which this package has.
pub fn template(platform: Platform, languages: &[u32]) -> String {
    let languages: Vec<String> = languages.iter().map(u32::to_string).collect();
    let platform = match platform {
        Platform::X64 => "x64",
        Platform::Arm64 => "Arm64",
    };
    format!("{platform};{}", languages.join(","))
}

struct Writer<'a>(&'a Database);

impl Writer<'_> {
    /// Adds a row: a value for every column, in the order of the schema.
    fn row(&self, table: &str, values: &[Field<'_>]) -> Result<()> {
        let (sql, columns) = insert(table)?;
        if columns != values.len() {
            return Err(fail(format!(
                "{table}: {columns} columns, {} values ({values:?}).",
                values.len()
            )));
        }
        self.0.execute(&sql, values).map_err(failed)
    }

    fn component(&self, row: &Component<'_>) -> Result<()> {
        let id = guid::of_name(UPGRADE_CODE, row.identity)?;
        let values = [
            Text(row.name),
            Text(&id),
            Text(row.directory),
            Int(row.attributes),
            row.condition,
            Text(row.key),
        ];
        self.row("Component", &values)
    }

    /// Puts a component into the one feature.
    fn feature_component(&self, component: &str) -> Result<()> {
        self.row("FeatureComponents", &[Text("MainFeature"), Text(component)])
    }

    /// A search: the property it fills, its signature and the file it looks for.
    fn search_file(&self, property: &str, signature: &str, file: &str) -> Result<()> {
        self.row("AppSearch", &[Text(property), Text(signature)])?;
        self.signature(signature, file)
    }

    fn signature(&self, signature: &str, file: &str) -> Result<()> {
        let mut values = [Null; 9];
        values[0] = Text(signature);
        values[1] = Text(file);
        self.row("Signature", &values)
    }
}

struct Component<'a> {
    name: &'a str,
    /// What its ID is derived from. Never change the one of a released version.
    identity: &'a str,
    directory: &'a str,
    attributes: i32,
    condition: Field<'a>,
    key: &'a str,
}

/// The INSERT statement of a table, and how many columns the schema gives it.
pub fn insert(table: &str) -> Result<(String, usize)> {
    let start = format!("CREATE TABLE `{table}` (");
    let columns = SCHEMA
        .iter()
        .find_map(|sql| sql.strip_prefix(&start))
        .and_then(|rest| rest.split(" PRIMARY KEY ").next())
        .ok_or_else(|| fail(format!("there is no table {table}")))?;
    let names: Vec<&str> = columns.split('`').skip(1).step_by(2).collect();
    let marks = vec!["?"; names.len()].join(",");
    let sql = format!("INSERT INTO `{table}` (`{}`) VALUES ({marks})", names.join("`,`"));
    Ok((sql, names.len()))
}

/// Writes the English package to `msi`.
pub fn write(msi: &Path, c: &Contents<'_>) -> Result<()> {
    let db = Database::open(msi, OpenMode::Create).map_err(failed)?;
    for sql in SCHEMA {
        db.execute(sql, &[]).map_err(failed)?;
    }
    let w = Writer(&db);
    product(&w, c)?;
    files(&w, c)?;
    shortcuts_and_file_types(&w, c)?;
    searches(&w, c)?;
    actions(&w, c)?;
    sequences(&w)?;
    wizard(&w, c)?;

    // The cabinet and the summary
    let cabinet = [Text("data.cab"), Stream(c.cabinet)];
    db.execute("INSERT INTO `_Streams` (`Name`, `Data`) VALUES (?, ?)", &cabinet)
        .map_err(failed)?;
    let now = Summary::Time(file_time(SystemTime::now()));
    let package_code = new_guid().map_err(failed)?;
    let template = template(c.platform, &[1033]);
    db.set_summary(&[
        (1, Summary::Short(1252)),
        (2, Summary::Text("Installation Database")),
        (3, Summary::Text("WSA-Rust")),
        (4, Summary::Text(&c.manufacturer.plain)),
        (
            5,
            Summary::Text("Installer, WSA-Rust, Windows Subsystem for Android, Android 15"),
        ),
        (
            6,
            Summary::Text(
                "WSA-Rust: Android 15 for the Windows Subsystem for Android. https://github.com/rtaparay/wsa",
            ),
        ),
        (7, Summary::Text(&template)),
        (9, Summary::Text(&package_code)),
        (12, now),
        (13, now),
        (14, Summary::Int(500)),
        (15, Summary::Int(2)),
        // The program that made the package: the name every Setup of WSA-Rust has had.
        (18, Summary::Text("WSA-Rust build_msi.ps1 (Windows Installer COM)")),
        (19, Summary::Int(2)),
    ])
    .map_err(failed)?;
    db.commit().map_err(failed)
}

/// Writes the languages the package has into its summary.
pub fn set_languages(msi: &Path, platform: Platform, languages: &[u32]) -> Result<()> {
    let db = Database::open(msi, OpenMode::Transact).map_err(failed)?;
    let template = template(platform, languages);
    db.set_summary(&[(7, Summary::Text(&template))]).map_err(failed)?;
    db.commit().map_err(failed)
}

fn product(w: &Writer<'_>, c: &Contents<'_>) -> Result<()> {
    // The publisher is the one WSA-Rust.exe names (resources\app.rc).
    let product_code = new_guid().map_err(failed)?;
    for (name, value) in [
        ("ProductCode", product_code.as_str()),
        ("ProductName", "WSA-Rust"),
        ("ProductVersion", c.product_version),
        ("Manufacturer", &c.manufacturer.plain),
        ("ProductLanguage", "1033"),
        ("UpgradeCode", UPGRADE_CODE),
        ("ALLUSERS", "1"),
        ("ARPPRODUCTICON", "WsaRustIcon.ico"),
        ("ARPURLINFOABOUT", "https://wsa.factueco.com/wsa"),
        ("ARPHELPLINK", "https://github.com/rtaparay/wsa/issues"),
        ("ARPURLUPDATEINFO", "https://github.com/rtaparay/wsa/releases"),
        ("ARPCOMMENTS", c.texts.english("ShortcutDesc")?),
        ("ARPNOMODIFY", "1"),
        ("REINSTALLMODE", "amus"),
        ("DESKTOPSHORTCUT", "1"),
        ("LAUNCHAPP", "1"),
        ("DefaultUIFont", "FontNormal"),
        ("ErrorDialog", "ErrorDlg"),
        // (Windows Installer searches once, in the wizard, and hands these to the elevated part. None of them
        // is ever a path that runs: StopHosts and RemoveWsaRust name the program themselves.)
        (
            "SecureCustomProperties",
            "OLDERVERSIONBEINGUPGRADED;NEWERVERSIONDETECTED;DESKTOPSHORTCUT;REMOVEDATA;EXISTINGEXE;\
             EXISTINGDESKTOPSHORTCUT;WSANEXTEXE;WINDOWSBUILD",
        ),
        // The host is stopped by its own event (StopHosts); no Restart Manager dialogs.
        ("MSIRESTARTMANAGERCONTROL", "Disable"),
    ] {
        w.row("Property", &[Text(name), Text(value)])?;
    }

    // Same or older versions are replaced (512: VersionMax inclusive); a newer one stops setup (2: detect
    // only).
    let (code, version) = (Text(UPGRADE_CODE), Text(c.product_version));
    let (older, newer) = (Text("OLDERVERSIONBEINGUPGRADED"), Text("NEWERVERSIONDETECTED"));
    w.row("Upgrade", &[code, Null, version, Null, Int(512), Null, older])?;
    w.row("Upgrade", &[code, version, Null, Null, Int(2), Null, newer])?;
    w.row(
        "LaunchCondition",
        &[Text(NEED_WINDOWS), Text(c.texts.english("Need64")?)],
    )?;
    w.row(
        "LaunchCondition",
        &[Text(NO_NEWER), Text(c.texts.english("NewerInstalled")?)],
    )?;

    // Folders: %ProgramFiles%\WSA\language, the Start menu, the desktop. AppFolder is a private property
    // (lower case letters in its name), so that no command line can move the folder.
    for (directory, parent, name) in [
        ("TARGETDIR", Null, "SourceDir"),
        ("ProgramFiles64Folder", Text("TARGETDIR"), "."),
        ("AppFolder", Text("ProgramFiles64Folder"), "WSA"),
        ("LanguageFolder", Text("AppFolder"), "language"),
        ("ProgramMenuFolder", Text("TARGETDIR"), "."),
        ("DesktopFolder", Text("TARGETDIR"), "."),
    ] {
        w.row("Directory", &[Text(directory), parent, Text(name)])?;
    }
    let (name, title) = (Text("MainFeature"), Text("WSA-Rust"));
    let description = Text(c.texts.english("ShortcutDesc")?);
    w.row(
        "Feature",
        &[name, Null, title, description, Int(0), Int(1), Null, Int(0)],
    )
}

fn files(w: &Writer<'_>, c: &Contents<'_>) -> Result<()> {
    let mut sequence = 0;
    for f in c.files {
        sequence += 1;
        w.component(&Component {
            name: &f.component,
            identity: &format!("file:{}", f.name),
            directory: f.directory,
            attributes: 256, // 64-bit
            condition: Null,
            key: &f.key,
        })?;
        w.feature_component(&f.component)?;
        let size =
            i32::try_from(f.size).map_err(|_| fail(format!("{}: too large for a Setup.", f.source.display())))?;
        w.row(
            "File",
            &[
                Text(&f.key),
                Text(&f.component),
                Text(&f.name),
                Int(size),
                f.version.as_deref().map_or(Null, Text),
                f.version.as_ref().map_or(Null, |_| Text("1033")),
                Int(512), // vital
                Int(sequence),
            ],
        )?;
    }
    w.row("Media", &[Int(1), Int(sequence), Null, Text("#data.cab"), Null, Null])
}

fn shortcuts_and_file_types(w: &Writer<'_>, c: &Contents<'_>) -> Result<()> {
    let description = Text(c.texts.english("ShortcutDesc")?);
    // Shortcuts, each in a component of its own with a registry value as key path (per machine; 260: 64-bit,
    // registry key path). The desktop one only when chosen on the "Ready" page.
    let components = [
        Component {
            name: "CompStartMenu",
            identity: "shortcut:startmenu",
            directory: "ProgramMenuFolder",
            attributes: 260,
            condition: Null,
            key: "RegStartMenu",
        },
        Component {
            name: "CompDesktop",
            identity: "shortcut:desktop",
            directory: "DesktopFolder",
            attributes: 260,
            condition: Text("DESKTOPSHORTCUT = \"1\""),
            key: "RegDesktop",
        },
    ];
    for component in &components {
        w.component(component)?;
    }
    for component in &components {
        w.feature_component(component.name)?;
    }
    for (key, name, component) in [
        ("RegStartMenu", "StartMenuShortcut", "CompStartMenu"),
        ("RegDesktop", "DesktopShortcut", "CompDesktop"),
    ] {
        let folder = Text("Software\\KVC\\WSA Setup");
        w.row(
            "Registry",
            &[Text(key), Int(-1), folder, Text(name), Text("1"), Text(component)],
        )?;
    }

    // Android apps open with WSA-Rust: a double click on an .apk, .apks, .apkm (split APKs) or .xapk file
    // runs "WSA-Rust.exe open-apk <file>" (a confirmation, then the background host installs it without
    // developer mode or adb). Listed in Default apps through the Capabilities key and in "Open with"; per
    // machine (2: HKLM). The extensions' own default value and content type are not written: WSA-Next writes
    // the same two values, and removing WSA-Rust would delete WSA-Next's. Without a default, Windows asks
    // once which app opens these files.
    const PROG_ID: &str = "WSA-Rust.AndroidApp";
    const CAPABILITIES: &str = "Software\\KVC\\WSA\\Capabilities";
    w.component(&Component {
        name: "CompFileTypes",
        identity: "filetypes:android-apps",
        directory: "AppFolder",
        attributes: 260,
        condition: Null,
        key: "RegAppProgId",
    })?;
    w.feature_component("CompFileTypes")?;
    let value = |row: &str, key: &str, name: Field<'_>, value: Field<'_>| {
        w.row(
            "Registry",
            &[Text(row), Int(2), Text(key), name, value, Text("CompFileTypes")],
        )
    };
    let class = format!("Software\\Classes\\{PROG_ID}");
    value("RegAppProgId", &class, Null, Text("Android app"))?;
    let icon = Text("\"[#WsaRustExe]\",1");
    value("RegAppIcon", &format!("{class}\\DefaultIcon"), Null, icon)?;
    let open = Text("\"[#WsaRustExe]\" open-apk \"%1\"");
    value("RegAppOpen", &format!("{class}\\shell\\open\\command"), Null, open)?;
    value("RegAppName", CAPABILITIES, Text("ApplicationName"), Text("WSA-Rust"))?;
    value("RegAppDesc", CAPABILITIES, Text("ApplicationDescription"), description)?;
    let registered = "Software\\RegisteredApplications";
    value("RegAppRegistered", registered, Text("WSA-Rust"), Text(CAPABILITIES))?;
    let associations = format!("{CAPABILITIES}\\FileAssociations");
    for extension in ["apk", "apks", "apkm", "xapk"] {
        let with = format!("Software\\Classes\\.{extension}\\OpenWithProgids");
        value(
            &format!("RegExtWith_{extension}"),
            &with,
            Text(PROG_ID),
            Text("WSA-Rust"),
        )?;
        let dotted = format!(".{extension}");
        value(
            &format!("RegExtCap_{extension}"),
            &associations,
            Text(&dotted),
            Text(PROG_ID),
        )?;
    }

    for (shortcut, directory, component) in [
        ("StartMenuShortcut", "ProgramMenuFolder", "CompStartMenu"),
        ("DesktopShortcut", "DesktopFolder", "CompDesktop"),
    ] {
        w.row(
            "Shortcut",
            &[
                Text(shortcut),
                Text(directory),
                Text("WSA-Rust"),
                Text(component),
                Text("[#WsaRustExe]"),
                Null,
                description,
                Null,
                Text("WsaRustIcon.ico"),
                Int(0),
                Int(1),
                Text("AppFolder"),
            ],
        )?;
    }
    w.row("Icon", &[Text("WsaRustIcon.ico"), Stream(c.icon)])?;
    w.row("Binary", &[Text("DialogBmp"), Stream(c.dialog_picture)])?;
    w.row("Binary", &[Text("BannerBmp"), Stream(c.banner_picture)])
}

fn searches(w: &Writer<'_>, c: &Contents<'_>) -> Result<()> {
    let folder = |signature: &str, path: &str| w.row("DrLocator", &[Text(signature), Null, Text(path), Int(0)]);
    // The WSA-Rust.exe already installed, if any (earlier version or a copy written by WSA-Rust itself).
    w.search_file("EXISTINGEXE", "ExistingExe", "WSA-Rust.exe")?;
    folder("ExistingExe", "[ProgramFiles64Folder]WSA")?;
    // Whether the desktop shortcut is still there; on an upgrade, a deleted shortcut stays deleted (#128).
    w.search_file("EXISTINGDESKTOPSHORTCUT", "ExistingDesktopShortcut", "WSA-Rust.lnk")?;
    folder("ExistingDesktopShortcut", "[DesktopFolder]")?;
    // --- WSA-Next ---
    // The C++ product can be installed next to this one, but both run Microsoft's one Windows Subsystem for
    // Android package, so only one of them works at a time. Found by the component of its WSA-Next.exe
    // (derived from its UpgradeCode: its Setup, any version, any folder) or by the file in its own folder (a
    // portable copy that installed itself). Not through the Upgrade table, where FindRelatedProducts does not
    // look when a product is repaired or removed.
    // Then:
    //   * the welcome page says so, and Next stays: installing WSA-Rust changes nothing of WSA-Next - only
    //     "Install" inside WSA-Rust registers another Android. A LaunchCondition would be worse: it would
    //     also stop WSA-Rust's own updates (/passive) and its repair on a PC with both;
    //   * removing WSA-Rust runs "WSA-Rust.exe uninstall" as always: it takes only an Android it installed
    //     itself (its own state file, wsa-rust.json) and leaves WSA-Next's alone. With nothing of its own
    //     registered it ends before its logon task, so RemoveHostTask takes that.
    w.row("AppSearch", &[Text("WSANEXTEXE"), Text("WsaNextSetup")])?;
    w.row("AppSearch", &[Text("WSANEXTEXE"), Text("WsaNextFile")])?;
    w.signature("WsaNextSetup", "WSA-Next.exe")?;
    w.signature("WsaNextFile", "WSA-Next.exe")?;
    let component = guid::of_name(WSA_NEXT_UPGRADE_CODE, "file:WSA-Next.exe")?;
    w.row("CompLocator", &[Text("WsaNextSetup"), Text(&component), Int(1)])?; // 1: its key file
    folder("WsaNextFile", "[ProgramFiles64Folder]WSA-Next")?;

    // Root 2 = HKLM, type 2 + 16 = the raw value from the 64-bit view.
    let registry = |property: &str, signature: &str, key: &str, name: &str| {
        w.row("AppSearch", &[Text(property), Text(signature)])?;
        w.row("RegLocator", &[Text(signature), Int(2), Text(key), Text(name), Int(18)])
    };
    // Windows' build number: WSA needs Windows 11, and VersionNT64 is also true on Windows 10.
    let windows = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    registry("WINDOWSBUILD", "WindowsBuild", windows, "CurrentBuildNumber")?;
    // The PC's own processor (#183): the system's PROCESSOR_ARCHITECTURE stays "ARM64" on Windows on ARM,
    // also for x64 programs it emulates. The x64 package warns there, on the welcome page, that x64 Android
    // cannot start, and still installs if the user goes on (to debug the x64 build, for example).
    if c.platform == Platform::X64 {
        let environment = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment";
        registry("NATIVEARCH", "NativeArch", environment, "PROCESSOR_ARCHITECTURE")?;
    }
    Ok(())
}

/// Custom actions. Type bits: 34 an exe with a working folder, 51 set a property; +64 ignore the exit code,
/// +192 do not wait, +1024 deferred (in the script), +512 commit (after success), +2048 as LocalSystem.
/// Impersonated actions get the user's limited token when Setup was started without elevation, so
/// WSA-Rust's own work runs as LocalSystem (`crates\wsa-cli\src\setup.rs`). What runs as LocalSystem is
/// named through AppFolder and System64Folder, which only Windows Installer sets: never through a public
/// property such as EXISTINGEXE, which the (not elevated) caller can.
fn actions(w: &Writer<'_>, c: &Contents<'_>) -> Result<()> {
    const AS_SYSTEM: i32 = 34 + 64 + 1024 + 2048;
    for (action, kind, source, target) in [
        ("SetArpInstallLocation", 51, "ARPINSTALLLOCATION", "[AppFolder]"),
        // Clear DESKTOPSHORTCUT ({} sets it empty in Type 51, unchecking the box and skipping CompDesktop).
        ("ClearDesktopShortcut", 51, "DESKTOPSHORTCUT", "{}"),
        // The background host of every signed-in user holds WSA-Rust.exe open: it stops first. (In an update
        // the earlier version's removal does it, and has removed the program by the time this Setup could.)
        (
            "StopHosts",
            AS_SYSTEM,
            "AppFolder",
            "\"[AppFolder]WSA-Rust.exe\" msi stop-hosts",
        ),
        // Removing Setup removes WSA-Rust: the WSA package, its disks and the host's logon task go, as the
        // user who removes Setup (that user's full token, no second UAC prompt). WSA-Rust.exe and its language
        // files stay for Windows Installer to remove.
        (
            "RemoveWsaRust",
            AS_SYSTEM,
            "AppFolder",
            "\"[AppFolder]WSA-Rust.exe\" msi uninstall [UserSID]",
        ),
        (
            "RemoveWsaRustAll",
            AS_SYSTEM,
            "AppFolder",
            "\"[AppFolder]WSA-Rust.exe\" msi uninstall [UserSID] --all",
        ),
        // With WSA-Next on the PC the two above may find no Android of WSA-Rust's own and end early (see
        // "WSA-Next"): the logon task goes here.
        (
            "RemoveHostTask",
            AS_SYSTEM,
            "AppFolder",
            "\"[System64Folder]schtasks.exe\" /Delete /F /TN \"WSA-Rust\"",
        ),
        // After an install, repair or update: the host's logon task (made by WSA-Rust) starts it again.
        (
            "StartHost",
            AS_SYSTEM + 512,
            "AppFolder",
            "\"[System64Folder]schtasks.exe\" /Run /TN \"WSA-Rust\"",
        ),
        ("LaunchApp", 34 + 192, "AppFolder", "\"[AppFolder]WSA-Rust.exe\""),
    ] {
        w.row("CustomAction", &[Text(action), Int(kind), Text(source), Text(target)])?;
    }
    for (action, key) in ACTION_TEXTS {
        w.row("ActionText", &[Text(action), Text(c.texts.english(key)?), Null])?;
    }
    Ok(())
}

fn sequences(w: &Writer<'_>) -> Result<()> {
    const REMOVING: &str = "REMOVE~=\"ALL\" AND NOT UPGRADINGPRODUCTCODE AND EXISTINGEXE";
    let keep_data = format!("{REMOVING} AND NOT REMOVEDATA");
    let all = format!("{REMOVING} AND REMOVEDATA");
    let with_next = format!("{REMOVING} AND WSANEXTEXE");
    // The searches come before LaunchConditions, which needs their answers (a newer version, Windows' build).
    for (action, condition, sequence) in [
        ("FindRelatedProducts", "", 25),
        ("AppSearch", "", 50),
        ("LaunchConditions", "", 100),
        (
            "ClearDesktopShortcut",
            "OLDERVERSIONBEINGUPGRADED AND NOT EXISTINGDESKTOPSHORTCUT AND UILevel < 4",
            410,
        ),
        ("CostInitialize", "", 800),
        ("FileCost", "", 900),
        ("CostFinalize", "", 1000),
        ("SetArpInstallLocation", "", 1010),
        ("InstallValidate", "", 1400),
        ("InstallInitialize", "", 1500),
        ("RemoveExistingProducts", "", 1505),
        ("StopHosts", "EXISTINGEXE AND NOT OLDERVERSIONBEINGUPGRADED", 1510),
        ("RemoveWsaRust", &keep_data, 1520),
        ("RemoveWsaRustAll", &all, 1521),
        ("RemoveHostTask", &with_next, 1522),
        ("ProcessComponents", "", 1600),
        ("UnpublishFeatures", "", 1800),
        ("RemoveRegistryValues", "", 2600),
        ("RemoveShortcuts", "", 3200),
        ("RemoveFiles", "", 3500),
        ("RemoveFolders", "", 3600),
        ("CreateFolders", "", 3700),
        ("InstallFiles", "", 4000),
        ("CreateShortcuts", "", 4500),
        ("WriteRegistryValues", "", 5000),
        ("RegisterUser", "", 6000),
        ("RegisterProduct", "", 6100),
        ("PublishFeatures", "", 6300),
        ("PublishProduct", "", 6400),
        ("StartHost", "NOT REMOVE~=\"ALL\"", 6590),
        ("InstallFinalize", "", 6600),
    ] {
        step(w, "InstallExecuteSequence", action, condition, sequence)?;
    }
    // An administrative installation (msiexec /a): only unpacks the files.
    for (action, sequence) in [
        ("CostInitialize", 800),
        ("FileCost", 900),
        ("CostFinalize", 1000),
        ("InstallValidate", 1400),
        ("InstallInitialize", 1500),
        ("InstallAdminPackage", 3900),
        ("InstallFiles", 4000),
        ("InstallFinalize", 6600),
    ] {
        step(w, "AdminExecuteSequence", action, "", sequence)?;
    }
    for (action, condition, sequence) in [
        ("FindRelatedProducts", "", 25),
        ("AppSearch", "", 50),
        ("LaunchConditions", "", 100),
        (
            "ClearDesktopShortcut",
            "OLDERVERSIONBEINGUPGRADED AND NOT EXISTINGDESKTOPSHORTCUT",
            410,
        ),
        ("CostInitialize", "", 800),
        ("FileCost", "", 900),
        ("CostFinalize", "", 1000),
        ("MaintenanceDlg", "Installed AND NOT RESUME AND NOT Preselected", 1250),
        ("WelcomeDlg", "NOT Installed", 1260),
        ("ProgressDlg", "", 1280),
        ("ExecuteAction", "", 1300),
        ("ExitDlg", "", -1),
        ("UserExitDlg", "", -2),
        ("FatalErrorDlg", "", -3),
    ] {
        step(w, "InstallUISequence", action, condition, sequence)?;
    }
    Ok(())
}

/// An action of a sequence; no condition is "".
fn step(w: &Writer<'_>, table: &str, action: &str, condition: &str, sequence: i32) -> Result<()> {
    let condition = if condition.is_empty() { Null } else { Text(condition) };
    w.row(table, &[Text(action), condition, Int(sequence)])
}

fn wizard(w: &Writer<'_>, c: &Contents<'_>) -> Result<()> {
    let optional = |name: Option<&'static str>| name.map_or(Null, Text);
    let title = Text(c.texts.english("SetupTitle")?);
    for d in &DIALOGS {
        w.row(
            "Dialog",
            &[
                Text(d.name),
                Int(50),
                Int(50),
                Int(d.width),
                Int(d.height),
                Int(d.attributes),
                title,
                Text(d.first),
                optional(d.default),
                optional(d.cancel),
            ],
        )?;
    }
    for control in &c.wizard.controls {
        let text = match &control.caption {
            Caption::Empty => None,
            Caption::Key(prefix, key) => Some(format!("{prefix}{}", c.texts.english(key)?)),
            Caption::Literal(text) => Some(text.clone()),
        };
        let [x, y, width, height] = control.place.map(Int);
        w.row(
            "Control",
            &[
                Text(control.dialog),
                Text(control.name),
                Text(control.kind),
                x,
                y,
                width,
                height,
                Int(control.attributes),
                optional(control.property),
                text.as_deref().map_or(Null, Text),
                optional(control.next),
                Null,
            ],
        )?;
    }
    for &(dialog, control, event, argument, condition, order) in &c.wizard.events {
        let [dialog, control, event, argument, condition] = [dialog, control, event, argument, condition].map(Text);
        w.row(
            "ControlEvent",
            &[dialog, control, event, argument, condition, Int(order)],
        )?;
    }
    for condition in &c.wizard.conditions {
        w.row("ControlCondition", &condition.map(Text))?;
    }
    for mapping in MAPPINGS {
        w.row("EventMapping", &mapping.map(Text))?;
    }
    for property in ["LicenseAccepted", "DESKTOPSHORTCUT", "LAUNCHAPP", "REMOVEDATA"] {
        w.row("CheckBox", &[Text(property), Text("1")])?;
    }
    for (style, size, bits) in [("FontNormal", 9, 0), ("FontTitle", 9, 1), ("FontHero", 13, 1)] {
        w.row(
            "TextStyle",
            &[Text(style), Text("Segoe UI"), Int(size), Null, Int(bits)],
        )?;
    }
    Ok(())
}

/// LICENSE.md as the RTF the license page shows (paragraphs; non-ASCII as \uN escapes), its first
/// paragraph in bold.
pub fn license_rtf(markdown: &str) -> String {
    let text = markdown.trim_start_matches('\u{FEFF}').replace("\r\n", "\n");
    let mut paragraphs = text
        .split("\n\n")
        .map(|p| escape_rtf(p.replace('\n', " ").trim()))
        .filter(|p| !p.is_empty());
    let title = paragraphs.next().unwrap_or_default();
    let rest: Vec<String> = paragraphs.collect();
    format!(
        "{{\\rtf1\\ansi\\ansicpg1252\\deff0{{\\fonttbl{{\\f0\\fswiss\\fcharset0 Segoe UI;}}}}\\viewkind4\\uc1\
         \\pard\\sa120\\f0\\fs18 \\b {title}\\b0\\par {}\\par}}",
        rest.join("\\par ")
    )
}

fn escape_rtf(text: &str) -> String {
    let mut out = String::new();
    for unit in text.encode_utf16() {
        match u8::try_from(unit) {
            Ok(c @ (b'\\' | b'{' | b'}')) => out.extend(['\\', char::from(c)]),
            Ok(c) if c < 0x80 => out.push(char::from(c)),
            _ => out.push_str(&format!("\\u{unit}?")),
        }
    }
    out
}
