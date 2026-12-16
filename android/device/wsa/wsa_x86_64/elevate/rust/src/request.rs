// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A client's request for root (`/dev/socket/wsa_elevate`, `wsa_proto::elevation::local`): reading
//! it, naming who asks, the command as Windows shows it, and the launcher's command line.
//!
//! Arguments and variables are bytes, not text: Android does not promise UTF-8.

use std::io::Read;

use wsa_proto::elevation::local;

/// The `PATH` a client without one gets: Android's default (`wsa-elevated.rc`).
const DEFAULT_PATH: &[u8] = b"/product/bin:/apex/com.android.runtime/bin:/apex/com.android.art/bin:/system_ext/bin:/system/bin:/system/xbin:/odm/bin:/vendor/bin:/vendor/xbin";

/// The shell of a request without a command, unless the client's `SHELL` names another one.
const DEFAULT_SHELL: &[u8] = b"/system/bin/sh";

/// A whole, checked request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientRequest {
    /// The client's descriptors that become 0, 1 and 2 of the command; none is negative.
    pub fds: [i32; 3],
    /// `fds[0]` is a terminal of its own to make controlling.
    pub terminal: bool,
    /// The client's working directory; never empty.
    pub cwd: Vec<u8>,
    /// The program and its arguments; empty: an interactive shell.
    pub argv: Vec<Vec<u8>>,
    /// The client's environment.
    pub env: Vec<Vec<u8>>,
}

/// Reads the rest of a request whose first field (the magic) the caller has read. `None`: the
/// request is malformed or cut short, and must be refused.
pub fn read_request(stream: &mut impl Read, magic: u32) -> Option<ClientRequest> {
    let mut header = [0u8; local::Request::SIZE];
    let (first, rest) = header.split_at_mut(4);
    first.copy_from_slice(&magic.to_le_bytes());
    stream.read_exact(rest).ok()?;
    // Magic, version and the limits of length, argc and envc.
    let header = local::Request::decode(&header).ok()?;
    if header.fds.iter().any(|&fd| fd < 0) {
        return None;
    }
    let mut strings = vec![0u8; usize::try_from(header.length).ok()?];
    stream.read_exact(&mut strings).ok()?;
    // Every string ends with its NUL: nothing may follow the last one.
    let strings = strings.strip_suffix(&[0])?;
    let mut parts: Vec<Vec<u8>> = strings.split(|&b| b == 0).map(<[u8]>::to_vec).collect();
    let argc = usize::try_from(header.argc).ok()?;
    let envc = usize::try_from(header.envc).ok()?;
    if parts.len() != 1 + argc + envc {
        return None;
    }
    let env = parts.split_off(1 + argc);
    let argv = parts.split_off(1);
    let cwd = parts
        .pop()
        .filter(|cwd| !cwd.is_empty())
        .unwrap_or_else(|| b"/".to_vec());
    Some(ClientRequest {
        fds: header.fds,
        terminal: header.terminal != 0,
        cwd,
        argv,
        env,
    })
}

/// The value of `name` in `env`; empty without one.
#[must_use]
pub fn env_value<'a>(env: &'a [Vec<u8>], name: &str) -> &'a [u8] {
    env.iter()
        .find_map(|entry| entry.strip_prefix(name.as_bytes())?.strip_prefix(b"="))
        .unwrap_or_default()
}

/// A program name as the client's shell would find it: absolute, relative to `cwd`, or on its
/// `PATH`, where `executable` tells what can be run.
#[must_use]
pub fn resolve(program: &[u8], env: &[Vec<u8>], cwd: &[u8], executable: &dyn Fn(&[u8]) -> bool) -> Vec<u8> {
    if program.starts_with(b"/") {
        return program.to_vec();
    }
    if program.contains(&b'/') {
        return [cwd, b"/", program].concat();
    }
    let mut path = env_value(env, "PATH");
    if path.is_empty() {
        path = DEFAULT_PATH;
    }
    path.split(|&b| b == b':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| [dir, b"/", program].concat())
        .find(|candidate| executable(candidate))
        .unwrap_or_else(|| [b"/system/bin/", program].concat())
}

/// The launcher's arguments for a granted request, its name first:
/// `<pidfd> <fd0> <fd1> <fd2> <terminal> <cwd> <program> args...`; the pidfd is always 3.
#[must_use]
pub fn launcher_args(request: &ClientRequest, executable: &dyn Fn(&[u8]) -> bool) -> Vec<Vec<u8>> {
    let mut program = request.argv.clone();
    if program.is_empty() {
        let shell = env_value(&request.env, "SHELL");
        program.push(if shell.starts_with(b"/") && executable(shell) {
            shell.to_vec()
        } else {
            DEFAULT_SHELL.to_vec()
        });
    }
    program[0] = resolve(&program[0], &request.env, &request.cwd, executable);
    let mut args = vec![b"wsa-elevate-exec".to_vec(), b"3".to_vec()];
    args.extend(request.fds.iter().map(|fd| fd.to_string().into_bytes()));
    args.push(if request.terminal { b"1".to_vec() } else { b"0".to_vec() });
    args.push(request.cwd.clone());
    args.extend(program);
    args
}

/// The launcher's command line, read back by the launcher itself.
#[derive(Debug, PartialEq, Eq)]
pub struct Launch<'a> {
    /// The inherited descriptor that refers to the client process.
    pub pidfd: i32,
    /// The client's descriptors to take as 0, 1 and 2.
    pub fds: [i32; 3],
    /// Make descriptor 0 the controlling terminal.
    pub terminal: bool,
    /// The working directory.
    pub cwd: &'a [u8],
    /// The program (its path, also its `argv[0]`) and its arguments; never empty.
    pub program: &'a [Vec<u8>],
}

/// Reads the launcher's command line (with its own name first); `None` when it is not one.
#[must_use]
pub fn parse_launch(args: &[Vec<u8>]) -> Option<Launch<'_>> {
    let descriptor = |arg: &[u8]| -> Option<i32> {
        let value: i32 = std::str::from_utf8(arg).ok()?.parse().ok()?;
        (0..=1 << 20).contains(&value).then_some(value)
    };
    match args {
        [_, pidfd, fd0, fd1, fd2, terminal, cwd, program @ ..] if !program.is_empty() => Some(Launch {
            pidfd: descriptor(pidfd)?,
            fds: [descriptor(fd0)?, descriptor(fd1)?, descriptor(fd2)?],
            terminal: terminal == b"1",
            cwd,
            program,
        }),
        _ => None,
    }
}

/// The command as the user will read it on Windows; empty for an interactive shell.
#[must_use]
pub fn shown(argv: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for arg in argv {
        if !out.is_empty() {
            out.push(b' ');
        }
        if !arg.is_empty() && !arg.iter().any(|b| b" \t\"'\\$`".contains(b)) {
            out.extend_from_slice(arg);
            continue;
        }
        out.push(b'\'');
        for &b in arg {
            match b {
                b'\'' => out.extend_from_slice(b"'\\''"),
                _ => out.push(b),
            }
        }
        out.push(b'\'');
    }
    out
}

/// The packages of an app uid ("com.termux"; several, with commas, for a shared uid) from the text
/// of `/data/system/packages.list`; empty when it names none.
#[must_use]
pub fn packages(uid: u32, list: &[u8]) -> Vec<u8> {
    match uid {
        0 => return b"root".to_vec(),
        2000 => return b"shell".to_vec(),
        _ => {}
    }
    let app_id = uid % 100_000;
    let mut found = Vec::new();
    for line in list.split(|&b| b == b'\n') {
        let mut fields = line.split(u8::is_ascii_whitespace).filter(|field| !field.is_empty());
        let (Some(name), Some(id)) = (fields.next(), fields.next()) else {
            continue;
        };
        let id: Option<u32> = std::str::from_utf8(id).ok().and_then(|id| id.parse().ok());
        if id != Some(app_id) {
            continue;
        }
        if !found.is_empty() {
            found.push(b',');
        }
        found.extend_from_slice(name);
    }
    found
}

/// Whether `packages` of a client is the registration app and nothing else (a shared uid names
/// several packages, and is refused).
#[must_use]
pub fn is_registration_app(packages: &[u8]) -> bool {
    packages == local::REGISTRATION_PACKAGE.as_bytes()
}

/// Whether a process is root in the elevated domain already, from what the kernel says of it
/// (`SO_PEERCRED`, `SO_PEERSEC`): it gains nothing, so Windows is not asked again.
#[must_use]
pub fn is_elevated(uid: u32, context: Option<&[u8]>) -> bool {
    uid == 0 && context.is_some_and(|context| context.starts_with(b"u:r:su:"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// xorshift64*: random bytes for the robustness tests, the same at every run.
    pub(crate) struct Random(u64);

    impl Random {
        pub(crate) fn new(seed: u64) -> Self {
            Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
        }

        pub(crate) fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 8
        }

        pub(crate) fn bytes(&mut self, max: u64) -> Vec<u8> {
            let n = self.next() % (max + 1);
            (0..n).map(|_| self.next() as u8).collect()
        }
    }

    fn v(text: &[&str]) -> Vec<Vec<u8>> {
        text.iter().map(|t| t.as_bytes().to_vec()).collect()
    }

    fn encode(cwd: &str, argv: &[&str], env: &[&str], change: impl Fn(&mut local::Request)) -> Vec<u8> {
        let mut strings = Vec::new();
        for s in std::iter::once(&cwd).chain(argv).chain(env) {
            strings.extend(s.bytes());
            strings.push(0);
        }
        let mut header = local::Request {
            argc: argv.len() as u32,
            envc: env.len() as u32,
            length: strings.len() as u32,
            ..Default::default()
        };
        change(&mut header);
        [header.encode().as_slice(), &strings].concat()
    }

    fn read(bytes: &[u8]) -> Option<ClientRequest> {
        let mut r = bytes;
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic).ok()?;
        read_request(&mut r, u32::from_le_bytes(magic))
    }

    #[test]
    fn reads_a_request() {
        let r = read(&encode("/sdcard", &["sh", "-c", "id"], &["A=1", "B="], |h| {
            h.terminal = 1
        }))
        .unwrap();
        assert_eq!(r.fds, [0, 1, 2]);
        assert!(r.terminal);
        assert_eq!(
            (r.cwd, r.argv, r.env),
            (b"/sdcard".to_vec(), v(&["sh", "-c", "id"]), v(&["A=1", "B="]))
        );
        let r = read(&encode("", &[], &[], |_| {})).unwrap();
        assert_eq!((r.cwd, r.argv.len(), r.env.len()), (b"/".to_vec(), 0, 0));
        assert_eq!(read(&encode("/", &["", ""], &[""], |_| {})).unwrap().argv, v(&["", ""]));
    }

    #[test]
    fn refuses_every_malformed_request() {
        let good = |change: &dyn Fn(&mut local::Request)| read(&encode("/", &["id"], &["A=1"], change));
        assert!(good(&|_| {}).is_some());
        assert!(good(&|h| h.magic ^= 1).is_none());
        assert!(good(&|h| h.version = 2).is_none());
        assert!(good(&|h| h.fds[1] = -1).is_none());
        assert!(good(&|h| h.argc = 2).is_none());
        assert!(good(&|h| h.argc = 0).is_none());
        assert!(good(&|h| h.envc = u32::MAX).is_none());
        assert!(good(&|h| h.argc = local::MAX_COUNT + 1).is_none());
        assert!(good(&|h| h.length = local::MAX_STRINGS + 1).is_none());
        assert!(good(&|h| h.length += 1).is_none()); // one byte never comes
        assert!(good(&|h| h.length -= 1).is_none()); // the last string has no NUL
        assert!(good(&|h| h.length = 0).is_none());
        let whole = encode("/", &["id"], &["A=1"], |_| {});
        for n in 0..whole.len() {
            assert!(read(&whole[..n]).is_none(), "{n} bytes");
        }
    }

    #[test]
    fn random_requests_never_panic() {
        let mut random = Random::new(2);
        for _ in 0..20_000 {
            let mut bytes = random.bytes(80);
            if bytes.len() > 36 {
                let length = (bytes.len() - 36) as u32;
                bytes[..4].copy_from_slice(&local::REQUEST_MAGIC.to_le_bytes());
                bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
                for i in (11..28).step_by(4) {
                    bytes[i] &= 0x7F;
                }
                bytes[24..28].copy_from_slice(&(random.next() as u32 % 4).to_le_bytes());
                bytes[28..32].copy_from_slice(&(random.next() as u32 % 4).to_le_bytes());
                bytes[32..36].copy_from_slice(&length.to_le_bytes());
                for b in &mut bytes[36..] {
                    *b &= 3;
                }
            }
            if let Some(request) = read(&bytes) {
                let args = launcher_args(&request, &|_| false);
                let launch = parse_launch(&args);
                // Descriptors above 2^20 do not exist (fs.nr_open); the launcher refuses them.
                assert_eq!(launch.is_some(), request.fds.iter().all(|&fd| fd <= 1 << 20));
                let _ = shown(&request.argv);
            }
        }
    }

    #[test]
    fn resolves_as_a_shell() {
        let env = v(&["XPATH=/no", "PATH=/a::/b", "PATH=/c"]);
        let on_b = |p: &[u8]| p == b"/b/id" || p == b"/c/id";
        assert_eq!(resolve(b"id", &env, b"/", &on_b), b"/b/id");
        assert_eq!(resolve(b"/x/id", &env, b"/", &on_b), b"/x/id");
        assert_eq!(resolve(b"./id", &env, b"/w", &on_b), b"/w/./id");
        assert_eq!(resolve(b"nothing", &env, b"/", &on_b), b"/system/bin/nothing");
        let system = |p: &[u8]| p == b"/system_ext/bin/0";
        assert_eq!(resolve(b"0", &[], b"/", &system), b"/system_ext/bin/0");
        assert_eq!(resolve(b"0", &v(&["PATH="]), b"/", &system), b"/system_ext/bin/0");
    }

    #[test]
    fn builds_the_launcher_line() {
        let mut request = ClientRequest {
            fds: [5, 5, 2],
            terminal: true,
            cwd: b"/data".to_vec(),
            argv: v(&["id", "-u"]),
            env: v(&["PATH=/bin", "SHELL=/bin/zsh"]),
        };
        let all = |_: &[u8]| true;
        let line = v(&["wsa-elevate-exec", "3", "5", "5", "2", "1", "/data", "/bin/id", "-u"]);
        let args = launcher_args(&request, &all);
        assert_eq!(args, line);
        let launch = parse_launch(&args).unwrap();
        assert_eq!((launch.pidfd, launch.fds, launch.terminal), (3, [5, 5, 2], true));
        assert_eq!(
            (launch.cwd, launch.program),
            (b"/data".as_slice(), v(&["/bin/id", "-u"]).as_slice())
        );
        // An interactive shell: the client's SHELL when it can be run, else Android's.
        request.argv.clear();
        assert_eq!(launcher_args(&request, &all)[7], b"/bin/zsh");
        assert_eq!(launcher_args(&request, &|_| false)[7], b"/system/bin/sh");
        request.env = v(&["SHELL=zsh"]);
        assert_eq!(launcher_args(&request, &all)[7], b"/system/bin/sh");
    }

    #[test]
    fn refuses_a_bad_launcher_line() {
        let good = ["x", "3", "0", "1", "2", "0", "/", "/bin/id"];
        assert!(parse_launch(&v(&good)).is_some());
        assert!(parse_launch(&v(&good[..7])).is_none());
        for (at, bad) in [
            (1, "-1"),
            (2, "a"),
            (3, ""),
            (4, "1048577"),
            (1, "99999999999"),
            (2, "1 "),
        ] {
            let mut line = good;
            line[at] = bad;
            assert!(parse_launch(&v(&line)).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn shows_the_command_quoted() {
        assert_eq!(shown(&v(&["id", "-u"])), b"id -u");
        assert_eq!(shown(&v(&["sh", "-c", "echo 'a' $b"])), br"sh -c 'echo '\''a'\'' $b'");
        assert_eq!(shown(&v(&["a", ""])), b"a ''");
        assert_eq!(shown(&[]), b"");
    }

    #[test]
    fn names_the_packages_of_a_uid() {
        let list = b"com.termux 10123 1 /data/user/0/com.termux default:targetSdkVersion=28 none\n\
                     org.wsanext.registration 10200 0 /x\nbroken\nshared.a 10300 0\nshared.b 10300 0\n\
                     bad 10123x 0\n org.wsanext.registration 10300 0";
        assert_eq!(packages(10_123, list), b"com.termux");
        assert_eq!(packages(1_010_123, list), b"com.termux"); // another Android user
        assert_eq!(packages(10_300, list), b"shared.a,shared.b,org.wsanext.registration");
        assert_eq!(packages(10_999, list), b"");
        assert_eq!(packages(0, list), b"root");
        assert_eq!(packages(2000, list), b"shell");
        // Only the registration app alone may have the device ID.
        assert!(is_registration_app(&packages(10_200, list)));
        assert!(!is_registration_app(&packages(10_300, list)));
        assert!(!is_registration_app(&packages(10_999, list)));
        assert!(!is_registration_app(&packages(0, list)));
    }

    #[test]
    fn only_root_in_the_elevated_domain_is_not_asked_again() {
        assert!(is_elevated(0, Some(b"u:r:su:s0\0")));
        assert!(!is_elevated(10_123, Some(b"u:r:su:s0")));
        assert!(!is_elevated(0, Some(b"u:r:surfaceflinger:s0")));
        assert!(!is_elevated(0, Some(b"u:r:shell:s0")));
        assert!(!is_elevated(0, Some(b"u:r:su")));
        assert!(!is_elevated(0, Some(b"")));
        assert!(!is_elevated(0, None));
    }
}
