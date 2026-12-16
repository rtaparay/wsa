// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The argument parser: `IsHelp`, `Args` and `Parse` of `legacy/src/app/Cli.cpp`.
//!
//! Options are matched case-insensitively in the CRT's "C" locale, where `towlower` lowers only
//! `A`-`Z`: [`lower`] does the same (`to_ascii_lowercase`). The command is kept lowered, the
//! positional arguments as typed.

/// `Lower`: `towlower` of every character in the "C" locale (ASCII letters only).
#[must_use]
pub fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// `IsHelp`: the first argument asks for the help (`help --help -help -h -? /? /h /help`, any case).
#[must_use]
pub fn is_help(arg: &str) -> bool {
    const HELP: [&str; 8] = ["help", "--help", "-help", "-h", "-?", "/?", "/h", "/help"];
    HELP.contains(&lower(arg).as_str())
}

/// The parsed command line (`struct Args`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Args {
    /// Help was asked for: a dash or slash alias anywhere, or the word `help` in the command's
    /// place (legacy bug L7: the C++ looked only at `argv[1]`; fixed in both on 2026-12-13).
    pub help: bool,
    /// The command, lowered; empty when none was given.
    pub command: String,
    /// The other words, as typed.
    pub positional: Vec<String>,
    /// `--source <s>`.
    pub source: String,
    /// `--dir <folder>`.
    pub dir: String,
    /// `usb`: `--list`, `--status`, `--detach`, `--attach`, `--switch-driver` or `--restore-driver`
    /// (lowered).
    pub usb_op: String,
    /// `usb --attach | --switch-driver | --restore-driver <id>`.
    pub usb_id: String,
    /// `--yes` / `-y`.
    pub yes: bool,
    /// `--files-only`.
    pub files_only: bool,
    /// `--keep-downloads`.
    pub keep_downloads: bool,
    /// `--no-progress`.
    pub no_progress: bool,
    /// `--all`.
    pub all: bool,
    /// `--list-vms` (bluetooth).
    pub list_vms: bool,
    /// `--check` (hello).
    pub hello_check: bool,
    /// `--test` (hello).
    pub hello_test: bool,
    /// `--from-setup` (uninstall, from Windows Installer).
    pub from_setup: bool,
    /// `--older` (install).
    pub older: bool,
    /// `--list-readers` (nfc).
    pub nfc_list: bool,
}

/// `Parse`: `argv` without the program name. `Err` holds the message the C++ prints before the
/// help (`"--dir needs a value"`, `"unknown option --x"`, `"USB takes one operation"`).
pub fn parse(argv: &[String]) -> Result<Args, String> {
    let mut args = Args::default();
    let mut i = 0;
    while i < argv.len() {
        let word = &argv[i];
        let name = lower(word);
        // `value`: the next word, or the error naming the option as typed.
        let value = |i: &mut usize| -> Result<String, String> {
            if *i + 1 >= argv.len() {
                return Err(format!("{word} needs a value"));
            }
            *i += 1;
            Ok(argv[*i].clone())
        };
        if is_help(&name) && (name.starts_with('-') || name.starts_with('/') || args.command.is_empty()) {
            args.help = true;
            i += 1;
            continue;
        }
        match name.as_str() {
            "--source" => args.source = value(&mut i)?,
            "--dir" => args.dir = value(&mut i)?,
            "--yes" | "-y" => args.yes = true,
            "--files-only" => args.files_only = true,
            "--keep-downloads" => args.keep_downloads = true,
            "--older" => args.older = true,
            "--no-progress" => args.no_progress = true,
            "--all" => args.all = true,
            "--from-setup" => args.from_setup = true,
            "--list-vms" => args.list_vms = true,
            "--list-readers" => args.nfc_list = true,
            "--list" | "--status" | "--detach" | "--attach" | "--switch-driver" | "--restore-driver"
                if args.command == "usb" =>
            {
                if !args.usb_op.is_empty() {
                    return Err("USB takes one operation".to_owned());
                }
                if matches!(name.as_str(), "--attach" | "--switch-driver" | "--restore-driver") {
                    args.usb_id = value(&mut i)?;
                }
                args.usb_op = name.clone();
            }
            "--check" => args.hello_check = true,
            "--test" => args.hello_test = true,
            // Only in the command's place (legacy bug L7: after a command it replaced it, and
            // `uninstall --yes --version` printed the version and did nothing else).
            "--version" if args.command.is_empty() => args.command = "version".to_owned(),
            _ if name.starts_with('-') => return Err(format!("unknown option {word}")),
            _ if args.command.is_empty() => args.command = name,
            _ => args.positional.push(word.clone()),
        }
        i += 1;
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(words: &[&str]) -> Result<Args, String> {
        parse(&words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn help_aliases() {
        for alias in [
            "help", "--help", "-help", "-h", "-?", "/?", "/h", "/help", "HELP", "/H", "-Help", "--HELP",
        ] {
            assert!(is_help(alias), "{alias}");
        }
        for other in ["", "h", "?", "--h", "/-?", "helpme", "-hh"] {
            assert!(!is_help(other), "{other}");
        }
    }

    #[test]
    fn lower_is_ascii_only_like_towlower_in_the_c_locale() {
        assert_eq!(lower("STATUS"), "status");
        assert_eq!(lower("ÉTAT"), "État");
        assert_eq!(lower("İ"), "İ");
    }

    #[test]
    fn command_is_lowered_positionals_are_not() {
        let a = p(&["Install-APK", "C:\\Apps\\Game.APK"]).unwrap();
        assert_eq!(a.command, "install-apk");
        assert_eq!(a.positional, ["C:\\Apps\\Game.APK"]);
    }

    #[test]
    fn global_options_anywhere() {
        let a = p(&[
            "--SOURCE",
            "Mirror",
            "install",
            "--dir",
            "D:\\WSA",
            "-Y",
            "--files-only",
            "--keep-downloads",
            "--older",
            "--no-progress",
        ])
        .unwrap();
        assert_eq!(a.command, "install");
        assert_eq!(a.source, "Mirror");
        assert_eq!(a.dir, "D:\\WSA");
        assert!(a.yes && a.files_only && a.keep_downloads && a.older && a.no_progress);
        assert!(a.positional.is_empty());
    }

    #[test]
    fn value_options_take_the_next_word_even_if_it_looks_like_an_option() {
        let a = p(&["check", "--source", "--yes"]).unwrap();
        assert_eq!(a.source, "--yes");
        assert!(!a.yes);
    }

    #[test]
    fn missing_value_names_the_option_as_typed() {
        assert_eq!(p(&["install", "--Dir"]).unwrap_err(), "--Dir needs a value");
        assert_eq!(p(&["--source"]).unwrap_err(), "--source needs a value");
        assert_eq!(p(&["usb", "--attach"]).unwrap_err(), "--attach needs a value");
    }

    #[test]
    fn unknown_options() {
        assert_eq!(
            p(&["status", "--Frobnicate"]).unwrap_err(),
            "unknown option --Frobnicate"
        );
        assert_eq!(p(&["-x"]).unwrap_err(), "unknown option -x");
        // A lone dash is an option too.
        assert_eq!(p(&["apk-info", "-"]).unwrap_err(), "unknown option -");
        // USB operations exist only after the usb command.
        assert_eq!(p(&["--list", "usb"]).unwrap_err(), "unknown option --list");
        assert_eq!(p(&["status", "--detach"]).unwrap_err(), "unknown option --detach");
    }

    #[test]
    fn usb_operations() {
        let a = p(&["usb", "--LIST", "--all"]).unwrap();
        assert_eq!((a.usb_op.as_str(), a.all), ("--list", true));
        let a = p(&["usb", "--attach", "Bus-1"]).unwrap();
        assert_eq!((a.usb_op.as_str(), a.usb_id.as_str()), ("--attach", "Bus-1"));
        let a = p(&["usb", "--switch-driver", "x"]).unwrap();
        assert_eq!(a.usb_op, "--switch-driver");
        assert_eq!(
            p(&["usb", "--list", "--status"]).unwrap_err(),
            "USB takes one operation"
        );
        assert_eq!(
            p(&["usb", "--detach", "--attach", "1"]).unwrap_err(),
            "USB takes one operation"
        );
    }

    #[test]
    fn version_option_only_in_the_command_place() {
        assert_eq!(p(&["--version"]).unwrap().command, "version");
        // After a command it is an unknown option, no longer a silent replacement (L7).
        assert_eq!(p(&["status", "--version"]).unwrap_err(), "unknown option --version");
        assert_eq!(
            p(&["uninstall", "--yes", "--version"]).unwrap_err(),
            "unknown option --version"
        );
        // Before a command, --version is the command: the next word is a positional argument.
        let a = p(&["--version", "status"]).unwrap();
        assert_eq!(a.command, "version");
        assert_eq!(a.positional, ["status"]);
    }

    #[test]
    fn help_anywhere() {
        for words in [
            &["--yes", "help"][..],
            &["--yes", "--help"],
            &["install", "-h"],
            &["uninstall", "/?"],
        ] {
            assert!(p(words).unwrap().help, "{words:?}");
        }
        // The word "help" after a command is a positional argument (a file named help).
        let a = p(&["share", "help"]).unwrap();
        assert!(!a.help);
        assert_eq!(a.positional, ["help"]);
    }

    #[test]
    fn flags() {
        let a = p(&[
            "hello",
            "--check",
            "--test",
            "--list-vms",
            "--list-readers",
            "--from-setup",
            "--all",
        ])
        .unwrap();
        assert!(a.hello_check && a.hello_test && a.list_vms && a.nfc_list && a.from_setup && a.all);
    }

    #[test]
    fn no_command() {
        let a = p(&["--yes"]).unwrap();
        assert_eq!(a.command, "");
        assert!(a.yes);
        assert_eq!(p(&[]).unwrap(), Args::default());
    }
}
