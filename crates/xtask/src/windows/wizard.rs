// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The setup wizard: its dialogs, their controls and what the controls do. 370 x 270 units; the welcome
//! and finish pages use the full picture, the others the banner.

use super::Platform;

const V: i32 = 1; // visible
const E: i32 = 2; // enabled
const SUNKEN: i32 = 4;
const TRANSPARENT: i32 = 0x1_0000;
const NO_PREFIX: i32 = 0x2_0000;
const SHIELD: i32 = 0x80_0000;
const PROGRESS95: i32 = 0x1_0000;
/// Visible text on a picture.
const LABEL: i32 = V | E | TRANSPARENT | NO_PREFIX;
/// Text shown by a condition.
const HIDDEN_LABEL: i32 = E | TRANSPARENT | NO_PREFIX;

/// What a control shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caption {
    Empty,
    /// The style in front (`{\FontTitle}`) and the string in `msi-strings.json`.
    Key(&'static str, &'static str),
    /// The same in every language.
    Literal(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Control {
    pub dialog: &'static str,
    pub name: &'static str,
    pub kind: &'static str,
    /// X, Y, width, height.
    pub place: [i32; 4],
    pub attributes: i32,
    pub property: Option<&'static str>,
    pub caption: Caption,
    pub next: Option<&'static str>,
}

impl Control {
    /// The property the control shows and changes.
    fn property(&mut self, name: &'static str) -> &mut Self {
        self.property = Some(name);
        self
    }

    /// The control the Tab key goes to.
    fn next(&mut self, name: &'static str) -> &mut Self {
        self.next = Some(name);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dialog {
    pub name: &'static str,
    pub width: i32,
    pub height: i32,
    pub attributes: i32,
    pub first: &'static str,
    pub default: Option<&'static str>,
    pub cancel: Option<&'static str>,
}

const fn dialog(
    name: &'static str,
    [width, height, attributes]: [i32; 3],
    first: &'static str,
    default: &'static str,
    cancel: &'static str,
) -> Dialog {
    Dialog {
        name,
        width,
        height,
        attributes,
        first,
        default: Some(default),
        cancel: Some(cancel),
    }
}

pub const DIALOGS: [Dialog; 10] = [
    dialog("WelcomeDlg", [370, 270, 3], "Next", "Next", "Cancel"),
    dialog("LicenseDlg", [370, 270, 3], "LicenseText", "Next", "Cancel"),
    dialog("ReadyDlg", [370, 270, 3], "Install", "Install", "Cancel"),
    dialog("ProgressDlg", [370, 270, 1], "Cancel", "Cancel", "Cancel"),
    dialog("ExitDlg", [370, 270, 3], "Finish", "Finish", "Finish"),
    dialog("UserExitDlg", [370, 270, 3], "Finish", "Finish", "Finish"),
    dialog("FatalErrorDlg", [370, 270, 3], "Finish", "Finish", "Finish"),
    dialog("MaintenanceDlg", [370, 270, 3], "Repair", "Repair", "Cancel"),
    dialog("CancelDlg", [260, 85, 3], "No", "No", "No"),
    // 65536: the error dialog; ErrorText comes first (ICE20)
    Dialog {
        name: "ErrorDlg",
        width: 270,
        height: 105,
        attributes: 65539,
        first: "ErrorText",
        default: None,
        cancel: None,
    },
];

/// Dialog, control, event, argument, condition, order.
pub type Event = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    i32,
);

/// The rows of the wizard, in the order they are written.
#[derive(Debug, Default)]
pub struct Wizard {
    pub controls: Vec<Control>,
    pub events: Vec<Event>,
    /// Dialog, control, action, condition.
    pub conditions: Vec<[&'static str; 4]>,
}

/// Dialog, control, event, attribute: the progress page follows the installation.
pub const MAPPINGS: [[&str; 4]; 2] = [
    ["ProgressDlg", "ActionText", "ActionText", "Text"],
    ["ProgressDlg", "ProgressBar", "SetProgress", "Progress"],
];

impl Wizard {
    fn control(
        &mut self,
        dialog: &'static str,
        name: &'static str,
        kind: &'static str,
        place: [i32; 4],
        attributes: i32,
        caption: Caption,
    ) -> &mut Control {
        self.controls.push(Control {
            dialog,
            name,
            kind,
            place,
            attributes,
            property: None,
            caption,
            next: None,
        });
        self.controls.last_mut().expect("just added")
    }

    fn event(
        &mut self,
        dialog: &'static str,
        control: &'static str,
        event: &'static str,
        argument: &'static str,
        condition: &'static str,
        order: i32,
    ) {
        self.events.push((dialog, control, event, argument, condition, order));
    }

    fn condition(&mut self, dialog: &'static str, control: &'static str, action: &'static str, when: &'static str) {
        self.conditions.push([dialog, control, action, when]);
    }

    fn banner(&mut self, dialog: &'static str, title: Option<&'static str>, description: &'static str) {
        let picture = Caption::Literal("BannerBmp".to_owned());
        self.control(dialog, "BannerBitmap", "Bitmap", [0, 0, 370, 44], V, picture);
        self.control(dialog, "BannerLine", "Line", [0, 44, 370, 0], V, Caption::Empty);
        if let Some(title) = title {
            let title = Caption::Key("{\\FontTitle}", title);
            self.control(dialog, "Title", "Text", [15, 8, 290, 15], LABEL, title);
        }
        let description = Caption::Key("", description);
        self.control(dialog, "Description", "Text", [25, 24, 280, 16], LABEL, description);
    }

    fn bottom(&mut self, dialog: &'static str) {
        self.control(dialog, "BottomLine", "Line", [0, 234, 370, 0], V, Caption::Empty);
    }

    /// The wizard of a package; `license` is the RTF its license page shows.
    pub fn new(platform: Platform, license: String) -> Self {
        use Caption::{Empty, Key, Literal};
        let mut wizard = Self::default();
        let w = &mut wizard;

        // Welcome
        w.control(
            "WelcomeDlg",
            "Bitmap",
            "Bitmap",
            [0, 0, 370, 234],
            V,
            Literal("DialogBmp".to_owned()),
        );
        w.control(
            "WelcomeDlg",
            "Title",
            "Text",
            [135, 20, 220, 40],
            LABEL,
            Key("{\\FontHero}", "WelcomeTitle"),
        );
        w.control(
            "WelcomeDlg",
            "Description",
            "Text",
            [135, 70, 220, 140],
            LABEL,
            Key("", "WelcomeText"),
        );
        // Two warnings take the description's place, Next stays: the x64 package on an ARM64 PC, and WSA-Next on
        // this PC (see "WSA-Next" above). NATIVEARCH is empty in the ARM64 package.
        w.control(
            "WelcomeDlg",
            "WsaNextNote",
            "Text",
            [135, 70, 220, 155],
            HIDDEN_LABEL,
            Key("", "OfficialWelcome"),
        );
        w.condition(
            "WelcomeDlg",
            "WsaNextNote",
            "Show",
            "WSANEXTEXE AND NOT NATIVEARCH=\"ARM64\"",
        );
        w.condition(
            "WelcomeDlg",
            "Description",
            "Hide",
            "WSANEXTEXE OR NATIVEARCH=\"ARM64\"",
        );
        if platform == Platform::X64 {
            w.control(
                "WelcomeDlg",
                "Arm64Note",
                "Text",
                [135, 70, 220, 155],
                HIDDEN_LABEL,
                Key("", "Arm64Welcome"),
            );
            w.condition("WelcomeDlg", "Arm64Note", "Show", "NATIVEARCH=\"ARM64\"");
        }
        w.bottom("WelcomeDlg");
        w.control(
            "WelcomeDlg",
            "Back",
            "PushButton",
            [180, 243, 56, 17],
            V,
            Key("", "Back"),
        );
        w.control(
            "WelcomeDlg",
            "Next",
            "PushButton",
            [236, 243, 56, 17],
            V | E,
            Key("", "Next"),
        )
        .next("Cancel");
        w.control(
            "WelcomeDlg",
            "Cancel",
            "PushButton",
            [304, 243, 56, 17],
            V | E,
            Key("", "Cancel"),
        )
        .next("Next");
        w.event("WelcomeDlg", "Next", "NewDialog", "LicenseDlg", "1", 1);
        w.event("WelcomeDlg", "Cancel", "SpawnDialog", "CancelDlg", "1", 1);

        // License
        w.banner("LicenseDlg", Some("LicenseTitle"), "LicenseDesc");
        w.control(
            "LicenseDlg",
            "LicenseText",
            "ScrollableText",
            [20, 52, 330, 150],
            V | E | SUNKEN,
            Literal(license),
        )
        .next("Accept");
        w.control(
            "LicenseDlg",
            "Accept",
            "CheckBox",
            [20, 208, 330, 15],
            V | E,
            Key("", "LicenseAccept"),
        )
        .property("LicenseAccepted")
        .next("Back");
        w.bottom("LicenseDlg");
        w.control(
            "LicenseDlg",
            "Back",
            "PushButton",
            [180, 243, 56, 17],
            V | E,
            Key("", "Back"),
        )
        .next("Next");
        w.control(
            "LicenseDlg",
            "Next",
            "PushButton",
            [236, 243, 56, 17],
            V | E,
            Key("", "Next"),
        )
        .next("Cancel");
        w.control(
            "LicenseDlg",
            "Cancel",
            "PushButton",
            [304, 243, 56, 17],
            V | E,
            Key("", "Cancel"),
        )
        .next("LicenseText");
        w.event("LicenseDlg", "Back", "NewDialog", "WelcomeDlg", "1", 1);
        w.event(
            "LicenseDlg",
            "Next",
            "NewDialog",
            "ReadyDlg",
            "LicenseAccepted = \"1\"",
            1,
        );
        w.event("LicenseDlg", "Cancel", "SpawnDialog", "CancelDlg", "1", 1);
        w.condition("LicenseDlg", "Next", "Disable", "LicenseAccepted <> \"1\"");
        w.condition("LicenseDlg", "Next", "Enable", "LicenseAccepted = \"1\"");

        // Ready
        w.banner("ReadyDlg", Some("ReadyTitle"), "ReadyDesc");
        w.control(
            "ReadyDlg",
            "Text",
            "Text",
            [25, 58, 320, 70],
            V | E | NO_PREFIX,
            Key("", "ReadyText"),
        );
        w.control(
            "ReadyDlg",
            "Desktop",
            "CheckBox",
            [25, 140, 320, 15],
            V | E,
            Key("", "DesktopShortcut"),
        )
        .property("DESKTOPSHORTCUT")
        .next("Back");
        w.bottom("ReadyDlg");
        w.control(
            "ReadyDlg",
            "Back",
            "PushButton",
            [180, 243, 56, 17],
            V | E,
            Key("", "Back"),
        )
        .next("Install");
        w.control(
            "ReadyDlg",
            "Install",
            "PushButton",
            [236, 243, 56, 17],
            V | E | SHIELD,
            Key("", "Install"),
        )
        .next("Cancel");
        w.control(
            "ReadyDlg",
            "Cancel",
            "PushButton",
            [304, 243, 56, 17],
            V | E,
            Key("", "Cancel"),
        )
        .next("Desktop");
        w.event("ReadyDlg", "Back", "NewDialog", "LicenseDlg", "1", 1);
        w.event("ReadyDlg", "Install", "EndDialog", "Return", "1", 1);
        w.event("ReadyDlg", "Cancel", "SpawnDialog", "CancelDlg", "1", 1);

        // Progress (modeless): the title for install, repair or removal
        w.banner("ProgressDlg", None, "ProgressText");
        w.control(
            "ProgressDlg",
            "TitleInstall",
            "Text",
            [15, 8, 290, 15],
            HIDDEN_LABEL,
            Key("{\\FontTitle}", "ProgressInstall"),
        );
        w.control(
            "ProgressDlg",
            "TitleRepair",
            "Text",
            [15, 8, 290, 15],
            HIDDEN_LABEL,
            Key("{\\FontTitle}", "ProgressRepair"),
        );
        w.control(
            "ProgressDlg",
            "TitleRemove",
            "Text",
            [15, 8, 290, 15],
            HIDDEN_LABEL,
            Key("{\\FontTitle}", "ProgressRemove"),
        );
        w.control(
            "ProgressDlg",
            "StatusLabel",
            "Text",
            [25, 68, 60, 10],
            V | E | NO_PREFIX,
            Key("", "StatusLabel"),
        );
        w.control(
            "ProgressDlg",
            "ActionText",
            "Text",
            [85, 68, 265, 10],
            V | E | NO_PREFIX,
            Empty,
        );
        w.control(
            "ProgressDlg",
            "ProgressBar",
            "ProgressBar",
            [25, 84, 325, 12],
            V | PROGRESS95,
            Literal("Progress".to_owned()),
        );
        w.bottom("ProgressDlg");
        w.control(
            "ProgressDlg",
            "Back",
            "PushButton",
            [180, 243, 56, 17],
            V,
            Key("", "Back"),
        );
        w.control(
            "ProgressDlg",
            "Next",
            "PushButton",
            [236, 243, 56, 17],
            V,
            Key("", "Next"),
        );
        w.control(
            "ProgressDlg",
            "Cancel",
            "PushButton",
            [304, 243, 56, 17],
            V | E,
            Key("", "Cancel"),
        );
        w.event("ProgressDlg", "Cancel", "SpawnDialog", "CancelDlg", "1", 1);
        w.condition("ProgressDlg", "TitleInstall", "Show", "NOT Installed");
        w.condition(
            "ProgressDlg",
            "TitleRepair",
            "Show",
            "Installed AND NOT REMOVE~=\"ALL\"",
        );
        w.condition("ProgressDlg", "TitleRemove", "Show", "REMOVE~=\"ALL\"");

        // Finish, interrupted, failed: the full picture; "start WSA-Rust" sits next to the buttons
        for d in ["ExitDlg", "UserExitDlg", "FatalErrorDlg"] {
            w.control(
                d,
                "Bitmap",
                "Bitmap",
                [0, 0, 370, 234],
                V,
                Literal("DialogBmp".to_owned()),
            );
            w.bottom(d);
            w.control(d, "Back", "PushButton", [180, 243, 56, 17], V, Key("", "Back"));
            w.control(d, "Cancel", "PushButton", [304, 243, 56, 17], V, Key("", "Cancel"));
        }
        w.control(
            "ExitDlg",
            "TitleInstall",
            "Text",
            [135, 20, 220, 40],
            HIDDEN_LABEL,
            Key("{\\FontHero}", "ExitInstall"),
        );
        w.control(
            "ExitDlg",
            "TitleRepair",
            "Text",
            [135, 20, 220, 40],
            HIDDEN_LABEL,
            Key("{\\FontHero}", "ExitRepair"),
        );
        w.control(
            "ExitDlg",
            "TitleRemove",
            "Text",
            [135, 20, 220, 40],
            HIDDEN_LABEL,
            Key("{\\FontHero}", "ExitRemove"),
        );
        w.control(
            "ExitDlg",
            "Description",
            "Text",
            [135, 70, 220, 100],
            HIDDEN_LABEL,
            Key("", "ExitText"),
        );
        w.control(
            "ExitDlg",
            "Launch",
            "CheckBox",
            [12, 244, 160, 15],
            E,
            Key("", "LaunchApp"),
        )
        .property("LAUNCHAPP")
        .next("Finish");
        w.control(
            "ExitDlg",
            "Finish",
            "PushButton",
            [236, 243, 56, 17],
            V | E,
            Key("", "Finish"),
        )
        .next("Launch");
        w.condition("ExitDlg", "TitleInstall", "Show", "NOT Installed");
        w.condition("ExitDlg", "TitleRepair", "Show", "Installed AND NOT REMOVE~=\"ALL\"");
        w.condition("ExitDlg", "TitleRemove", "Show", "REMOVE~=\"ALL\"");
        w.condition("ExitDlg", "Description", "Show", "NOT Installed");
        w.condition("ExitDlg", "Launch", "Show", "NOT Installed");
        w.event(
            "ExitDlg",
            "Finish",
            "DoAction",
            "LaunchApp",
            "LAUNCHAPP = \"1\" AND NOT Installed",
            1,
        );
        w.event("ExitDlg", "Finish", "EndDialog", "Return", "1", 2);
        w.control(
            "UserExitDlg",
            "Title",
            "Text",
            [135, 20, 220, 40],
            LABEL,
            Key("{\\FontHero}", "UserExitTitle"),
        );
        w.control(
            "UserExitDlg",
            "Description",
            "Text",
            [135, 70, 220, 100],
            LABEL,
            Key("", "UserExitText"),
        );
        w.control(
            "UserExitDlg",
            "Finish",
            "PushButton",
            [236, 243, 56, 17],
            V | E,
            Key("", "Finish"),
        );
        w.event("UserExitDlg", "Finish", "EndDialog", "Exit", "1", 1);
        w.control(
            "FatalErrorDlg",
            "Title",
            "Text",
            [135, 20, 220, 40],
            LABEL,
            Key("{\\FontHero}", "FatalTitle"),
        );
        w.control(
            "FatalErrorDlg",
            "Description",
            "Text",
            [135, 70, 220, 100],
            LABEL,
            Key("", "FatalText"),
        );
        w.control(
            "FatalErrorDlg",
            "Finish",
            "PushButton",
            [236, 243, 56, 17],
            V | E,
            Key("", "Finish"),
        );
        w.event("FatalErrorDlg", "Finish", "EndDialog", "Exit", "1", 1);

        // Maintenance: repair, or remove (optionally with the Android apps and their data)
        w.banner("MaintenanceDlg", Some("MaintTitle"), "MaintDesc");
        w.control(
            "MaintenanceDlg",
            "Repair",
            "PushButton",
            [25, 62, 80, 17],
            V | E | SHIELD,
            Key("", "Repair"),
        )
        .next("Remove");
        w.control(
            "MaintenanceDlg",
            "RepairText",
            "Text",
            [115, 62, 235, 30],
            V | E | NO_PREFIX,
            Key("", "RepairText"),
        );
        w.control(
            "MaintenanceDlg",
            "Remove",
            "PushButton",
            [25, 108, 80, 17],
            V | E | SHIELD,
            Key("", "Remove"),
        )
        .next("RemoveData");
        w.control(
            "MaintenanceDlg",
            "RemoveText",
            "Text",
            [115, 108, 235, 40],
            V | E | NO_PREFIX,
            Key("", "RemoveText"),
        );
        w.control(
            "MaintenanceDlg",
            "RemoveData",
            "CheckBox",
            [115, 152, 235, 15],
            V | E,
            Key("", "RemoveData"),
        )
        .property("REMOVEDATA")
        .next("Cancel");
        w.bottom("MaintenanceDlg");
        w.control(
            "MaintenanceDlg",
            "Back",
            "PushButton",
            [180, 243, 56, 17],
            V,
            Key("", "Back"),
        );
        w.control(
            "MaintenanceDlg",
            "Cancel",
            "PushButton",
            [304, 243, 56, 17],
            V | E,
            Key("", "Cancel"),
        )
        .next("Repair");
        w.event("MaintenanceDlg", "Repair", "ReinstallMode", "amus", "1", 1); // a: every file, also a changed .lng (it has no version)
        w.event("MaintenanceDlg", "Repair", "Reinstall", "ALL", "1", 2);
        w.event("MaintenanceDlg", "Repair", "EndDialog", "Return", "1", 3);
        w.event("MaintenanceDlg", "Remove", "Remove", "ALL", "1", 1);
        w.event("MaintenanceDlg", "Remove", "EndDialog", "Return", "1", 2);
        w.event("MaintenanceDlg", "Cancel", "SpawnDialog", "CancelDlg", "1", 1);

        // Cancel confirmation
        w.control(
            "CancelDlg",
            "Text",
            "Text",
            [20, 15, 220, 30],
            V | E | NO_PREFIX,
            Key("", "CancelText"),
        );
        w.control(
            "CancelDlg",
            "Yes",
            "PushButton",
            [72, 57, 56, 17],
            V | E,
            Key("", "Yes"),
        )
        .next("No");
        w.control("CancelDlg", "No", "PushButton", [132, 57, 56, 17], V | E, Key("", "No"))
            .next("Yes");
        w.event("CancelDlg", "Yes", "EndDialog", "Exit", "1", 1);
        w.event("CancelDlg", "No", "EndDialog", "Return", "1", 1);

        // Windows Installer's error messages (ErrorDialog): the text and the buttons it asks for
        w.control(
            "ErrorDlg",
            "ErrorText",
            "Text",
            [20, 10, 230, 60],
            V | E | NO_PREFIX,
            Empty,
        );
        for (button, key, answer) in [
            ("A", "Abort", "ErrorAbort"),
            ("C", "Cancel", "ErrorCancel"),
            ("I", "Ignore", "ErrorIgnore"),
            ("N", "No", "ErrorNo"),
            ("O", "OK", "ErrorOk"),
            ("R", "Retry", "ErrorRetry"),
            ("Y", "Yes", "ErrorYes"),
        ] {
            w.control("ErrorDlg", button, "PushButton", [100, 80, 56, 17], V | E, Key("", key));
            w.event("ErrorDlg", button, "EndDialog", answer, "1", 1);
        }
        wizard
    }
}
