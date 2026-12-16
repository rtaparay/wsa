// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The command line of `0`, and of `su` when root apps call it by that name.

use std::ffi::CString;

use wsa_proto::elevation::local::{self, Reply};

/// What `0 --help` prints (on standard error; the exit code is 2).
pub const USAGE: &str = "\
usage: 0                  interactive root shell
       0 -c \"command\"     run the command through sh
       0 program [args]   run the program
Each request is confirmed on Windows with Windows Hello (WSA-Rust: Android > Root for apps).
";

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Ask for root for this command; empty: an interactive shell.
    Run(Vec<Vec<u8>>),
    /// Print this on standard output and exit with 0.
    Print(&'static str),
    /// Print this on standard error and exit with the code.
    Fail(String, i32),
}

fn usage() -> Action {
    Action::Fail(USAGE.to_owned(), 2)
}

/// Reads the command line; `args[0]` is the name the program was called by.
#[must_use]
pub fn parse(args: &[Vec<u8>]) -> Action {
    let (name, args) = args
        .split_first()
        .map_or((&[][..], args), |(name, args)| (name.as_slice(), args));
    if name.rsplit(|&b| b == b'/').next() == Some(b"su") {
        return parse_su(args);
    }
    match args.first().map(Vec::as_slice) {
        Some(b"-h" | b"--help") => usage(),
        Some(b"-c") if args.len() == 2 => Action::Run(vec![b"sh".to_vec(), b"-c".to_vec(), args[1].clone()]),
        Some(b"-c") => usage(),
        Some(b"--") => Action::Run(args[1..].to_vec()),
        _ => Action::Run(args.to_vec()),
    }
}

/// `su`'s syntax, as root apps and libraries such as libsu use it:
/// `su [options] [-] [0|root] [command [args...]]` with `-c|--command cmd`, `-s|--shell sh`,
/// `-v|--version`, `-V`; accepted and needless here: `-`, `-l`, `--login`, `-p`, `-m`,
/// `--preserve-environment`, `--mount-master`, `-mm`, `-M`, `-Z|--context ctx`.
fn parse_su(args: &[Vec<u8>]) -> Action {
    let mut shell: Option<&[u8]> = None;
    let mut run: Option<&[u8]> = None;
    let mut rest = args.iter().map(Vec::as_slice).peekable();
    while let Some(&arg) = rest.peek() {
        if !arg.starts_with(b"-") {
            break;
        }
        rest.next();
        match arg {
            b"-c" | b"--command" | b"-s" | b"--shell" | b"-Z" | b"--context" => {
                let Some(value) = rest.next() else { return usage() };
                match arg {
                    b"-c" | b"--command" => run = Some(value),
                    b"-s" | b"--shell" => shell = Some(value),
                    _ => {}
                }
            }
            // The environment is passed anyway; there is one mount namespace view to give.
            b"-"
            | b"-l"
            | b"--login"
            | b"-p"
            | b"-m"
            | b"--preserve-environment"
            | b"--mount-master"
            | b"-mm"
            | b"-M" => {}
            b"-v" | b"--version" => return Action::Print("0:WSA-Rust\n"),
            b"-V" => return Action::Print("1\n"),
            b"-h" | b"--help" => return usage(),
            b"--" => break,
            _ => match arg.strip_prefix(b"--command=") {
                Some(value) => run = Some(value),
                None => {
                    return Action::Fail(format!("su: unknown option {}\n", String::from_utf8_lossy(arg)), 2);
                }
            },
        }
    }
    // The user: there is one, root.
    match rest.next() {
        None | Some(b"0" | b"root") => {}
        Some(_) => return Action::Fail("su: only root (0)\n".to_owned(), 1),
    }
    let shell = shell.filter(|shell| !shell.is_empty());
    Action::Run(match (run, shell) {
        (Some(run), shell) => vec![shell.unwrap_or(b"sh").to_vec(), b"-c".to_vec(), run.to_vec()],
        // "su 0 command args", as AOSP's su.
        (None, _) if rest.peek().is_some() => rest.map(<[u8]>::to_vec).collect(),
        (None, Some(shell)) => vec![shell.to_vec()],
        (None, None) => Vec::new(),
    })
}

/// The request's strings (`cwd\0`, the arguments, the variables); `None` when they are too many.
#[must_use]
pub fn request_strings(cwd: &[u8], command: &[Vec<u8>], env: &[CString]) -> Option<Vec<u8>> {
    let mut strings = cwd.to_vec();
    strings.push(0);
    for arg in command {
        strings.extend_from_slice(arg);
        strings.push(0);
    }
    for variable in env {
        strings.extend_from_slice(variable.as_bytes_with_nul());
    }
    (strings.len() <= local::MAX_STRINGS as usize).then_some(strings)
}

/// Why a request was refused, for standard error.
#[must_use]
pub fn refusal(reply: u8) -> &'static str {
    match Reply::try_from(reply) {
        Ok(Reply::Denied) => "denied on Windows",
        Ok(Reply::Unavailable) => "root for Android apps is off (WSA-Rust on Windows: Android > Root for apps)",
        Ok(Reply::Busy) => "another request is waiting for Windows Hello",
        Ok(Reply::NoHello) => "Windows Hello is not set up on Windows",
        Ok(Reply::Invalid) => "invalid request",
        _ => "failed",
    }
}

/// The exit code for a wait status: the command's own, or 128 and the signal that ended it.
#[must_use]
pub const fn exit_code(status: i32) -> i32 {
    let signal = status & 0x7F;
    if signal == 0 {
        (status >> 8) & 0xFF
    } else if signal != 0x7F {
        128 + signal
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Action {
        parse(&args.iter().map(|a| a.as_bytes().to_vec()).collect::<Vec<_>>())
    }

    fn run(args: &[&str]) -> Action {
        Action::Run(args.iter().map(|a| a.as_bytes().to_vec()).collect())
    }

    fn code(action: Action) -> i32 {
        match action {
            Action::Fail(_, code) => code,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn zero() {
        assert_eq!(p(&["0"]), run(&[]));
        assert_eq!(p(&["/system_ext/bin/0", "id", "-c"]), run(&["id", "-c"]));
        assert_eq!(p(&["0", "-c", "id; ls"]), run(&["sh", "-c", "id; ls"]));
        assert_eq!(p(&["0", "--", "-c"]), run(&["-c"]));
        assert_eq!(code(p(&["0", "-c"])), 2);
        assert_eq!(code(p(&["0", "-c", "a", "b"])), 2);
        assert_eq!(code(p(&["0", "--help"])), 2);
        assert_eq!(parse(&[]), run(&[]));
    }

    #[test]
    fn su() {
        assert_eq!(p(&["su"]), run(&[]));
        assert_eq!(p(&["/dev/wsa/bin/su", "-c", "id"]), run(&["sh", "-c", "id"]));
        assert_eq!(p(&["su", "--command=id", "-"]), run(&["sh", "-c", "id"]));
        assert_eq!(
            p(&["su", "--mount-master", "-s", "/bin/zsh", "-c", "id", "root"]),
            run(&["/bin/zsh", "-c", "id"])
        );
        assert_eq!(p(&["su", "-s", "/bin/zsh"]), run(&["/bin/zsh"]));
        assert_eq!(p(&["su", "-s", ""]), run(&[]));
        assert_eq!(p(&["su", "-c", ""]), run(&["sh", "-c", ""]));
        assert_eq!(p(&["su", "0", "id", "-u"]), run(&["id", "-u"]));
        assert_eq!(p(&["su", "-l", "--", "root", "ls"]), run(&["ls"]));
        assert_eq!(p(&["su", "-Z", "u:r:su:s0"]), run(&[]));
        assert_eq!(p(&["su", "-v"]), Action::Print("0:WSA-Rust\n"));
        assert_eq!(p(&["su", "-V"]), Action::Print("1\n"));
        assert_eq!(code(p(&["su", "-c"])), 2);
        assert_eq!(code(p(&["su", "-x"])), 2);
        assert_eq!(code(p(&["su", "2000"])), 1);
        assert_eq!(code(p(&["su", "shell", "id"])), 1);
        assert_eq!(code(p(&["su", ""])), 1);
    }

    #[test]
    fn strings_have_a_limit() {
        let env = [CString::new("A=1").unwrap()];
        assert_eq!(request_strings(b"/", &[b"id".to_vec()], &env).unwrap(), b"/\0id\0A=1\0");
        let most = local::MAX_STRINGS as usize;
        assert!(request_strings(&vec![b'x'; most - 1], &[], &[]).is_some());
        assert!(request_strings(&vec![b'x'; most], &[], &[]).is_none());
    }

    #[test]
    fn exit_codes() {
        assert_eq!(exit_code(0), 0);
        assert_eq!(exit_code(127 << 8), 127);
        assert_eq!(exit_code(9), 137);
        assert_eq!(exit_code(11 | 0x80), 139); // with a core dump
        assert_eq!(exit_code(0x137F), 1); // stopped: never an end
    }

    #[test]
    fn refusals() {
        assert_eq!(refusal(b'D'), "denied on Windows");
        assert_eq!(refusal(b'?'), "failed");
        assert_eq!(refusal(b'X'), "failed");
    }
}
