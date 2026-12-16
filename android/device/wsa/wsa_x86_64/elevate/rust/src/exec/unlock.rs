// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `--lock`: Android's start with a screen lock (vsock port `WSLK`, `wsa_proto::lock`, #172).
//!
//! Until the user's PIN, password or pattern is entered after a start, Android keeps the user
//! locked and starts no app that is not direct-boot aware - Microsoft's SystemApp among them,
//! without which WSA shows no Android window at all. So the credential is asked for on Windows.

use std::io::{Read, Write};
use std::sync::{Mutex, PoisonError};

use wsa_proto::lock::{self, GuestMessage};

use super::{System, OUTPUT_LIMIT};
use crate::sys;
use crate::text;

/// vold: user 0 is unlocked.
const CE_AVAILABLE: &str = "sys.user.0.ce_available";

fn unlocked(system: &dyn System) -> bool {
    system.property(CE_AVAILABLE) == "true"
}

/// The connection's writing side: the watcher's states and the answers share it.
struct Answers<W>(Mutex<W>);

impl<W: Write> Answers<W> {
    fn send(&self, message: GuestMessage) {
        let (bytes, used) = message.encode();
        let mut to = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = to.write_all(&bytes[..used]);
    }
}

/// At the end of the boot: locked (and how) or not; later the unlock, however it came.
fn watch(system: &dyn System, answers: &Answers<impl Write>) {
    let _ = system.wait_for_property("sys.boot_completed", "1", None);
    let mut locked = false;
    if !unlocked(system) {
        // The kind is read without checking any credential, so it spends no attempt.
        let mut dump = Vec::new();
        system.run(&[b"/system/bin/dumpsys", b"lock_settings"], &mut dump, 1 << 20);
        // A user without a credential is unlocked by Android itself, just now or in a moment.
        if let Some(kind) = text::credential_kind(&dump) {
            if !unlocked(system) {
                answers.send(GuestMessage::Locked(kind));
                locked = true;
            }
        }
        let _ = system.wait_for_property(CE_AVAILABLE, "true", None);
    }
    answers.send(GuestMessage::Unlocked);
    if !locked {
        return;
    }
    // SystemApp is not direct-boot aware: it starts only now, and WsaClient, which ends a session
    // without its heartbeat, is told when the heartbeat comes again.
    system.wait_for_system_app();
    answers.send(GuestMessage::Booted);
}

/// Checks the credential as Android's lock screen does; a right one unlocks the user ([`watch`]
/// then reports it). The command's message repeats a wrong credential: it never leaves here.
fn verify(system: &dyn System, credential: &[u8]) -> GuestMessage {
    if unlocked(system) {
        return GuestMessage::Verified;
    }
    let mut output = Vec::with_capacity(4096);
    let args: [&[u8]; 7] = [
        b"/system/bin/cmd",
        b"lock_settings",
        b"verify",
        b"--old",
        credential,
        b"--user",
        b"0",
    ];
    let code = system.run(&args, &mut output, OUTPUT_LIMIT);
    let answer = text::verification(code, &output);
    sys::wipe(&mut output);
    answer
}

/// Reads one request of the host and answers it; the exit code once the connection ends (0: the
/// host or WSA ended it) or a request is malformed (1).
fn next_request(from: &mut impl Read, system: &dyn System, answers: &Answers<impl Write>) -> Result<(), i32> {
    let mut request = [0u8; 1];
    from.read_exact(&mut request).map_err(|_| 0)?;
    let mut length = [0u8; 2];
    if request[0] != lock::VERIFY || from.read_exact(&mut length).is_err() {
        return Err(1);
    }
    let length = usize::from(u16::from_le_bytes(length));
    let mut credential = [0u8; lock::MAX_CREDENTIAL];
    let credential = match credential.get_mut(..length) {
        None | Some([]) => return Err(1),
        Some(credential) => credential,
    };
    let read = from.read_exact(credential);
    // A credential with a NUL cannot be an argument of a command: it did not run, so Error.
    let answer = read.map(|()| verify(system, credential));
    sys::wipe(credential);
    answers.send(answer.map_err(|_| 0)?);
    Ok(())
}

/// Serves the host's connection until it ends. The connection stays open until the host or WSA
/// ends it: a closed one would be connected again at once.
pub fn serve(from: &mut impl Read, to: impl Write + Send, system: &dyn System) -> i32 {
    let answers = Answers(Mutex::new(to));
    std::thread::scope(|threads| {
        let watcher = std::thread::Builder::new().spawn_scoped(threads, || watch(system, &answers));
        // Without the watcher the host would never hear of an unlock: it connects again.
        let code = if watcher.is_err() {
            1
        } else {
            serve_requests(from, system, &answers)
        };
        // The watcher may wait for a property forever: the process ends without it.
        sys::exit_now(code)
    })
}

fn serve_requests(from: &mut impl Read, system: &dyn System, answers: &Answers<impl Write>) -> i32 {
    loop {
        if let Err(code) = next_request(from, system, answers) {
            return code;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::tests::Fake;
    use wsa_proto::lock::CredentialKind;

    fn messages(mut bytes: &[u8]) -> Vec<GuestMessage> {
        let mut found = Vec::new();
        while !bytes.is_empty() {
            let (message, used) = GuestMessage::decode(bytes).unwrap();
            found.push(message);
            bytes = &bytes[used..];
        }
        found
    }

    fn ask(requests: &[u8], system: &Fake) -> (i32, Vec<GuestMessage>) {
        let answers = Answers(Mutex::new(Vec::new()));
        let code = serve_requests(&mut &requests[..], system, &answers);
        (code, messages(&answers.0.into_inner().unwrap()))
    }

    fn request(credential: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 300];
        let n = lock::encode_verify(credential, &mut out).unwrap();
        out.truncate(n);
        out
    }

    #[test]
    fn checks_credentials() {
        let fake = Fake::on_run(|args, output| {
            if args[4] == "1234" {
                output.extend(b"Lock credential verified successfully\n");
                return 0;
            }
            output.extend(b"Old password '9' didn't match");
            255
        });
        let stream = [request(b"9"), request(b"1234")].concat();
        assert_eq!(
            ask(&stream, &fake),
            (0, vec![GuestMessage::Wrong, GuestMessage::Verified])
        );
        assert_eq!(
            fake.commands()[1],
            "/system/bin/cmd lock_settings verify --old 1234 --user 0"
        );
    }

    #[test]
    fn refuses_malformed_requests() {
        let fake = Fake::default();
        let mut long = vec![lock::VERIFY, 1, 1]; // 257 bytes
        long.extend([b'1'; 257]);
        for bad in [
            &b"X"[..],
            &[lock::VERIFY],
            &[lock::VERIFY, 4],
            &[lock::VERIFY, 0, 0],
            &long,
        ] {
            assert_eq!(ask(bad, &fake), (1, vec![]), "{bad:?}");
        }
        let whole = request(b"1234");
        assert_eq!(ask(&whole[..5], &fake), (0, vec![])); // cut short: never checked
        assert!(fake.commands().is_empty());
    }

    #[test]
    fn random_requests_never_panic() {
        let fake = Fake::default();
        let mut random = crate::request::tests::Random::new(4);
        for _ in 0..5_000 {
            let mut bytes = random.bytes(20);
            if let Some(first) = bytes.first_mut() {
                *first = lock::VERIFY;
            }
            let _ = ask(&bytes, &fake);
        }
    }

    #[test]
    fn tells_the_host_of_a_locked_start() {
        let fake = Fake::on_run(|_, output| {
            output.extend(b"User 0\n CredentialType: PIN\n");
            0
        });
        let answers = Answers(Mutex::new(Vec::new()));
        watch(&fake, &answers); // its property waits return at once
        let expected = [
            GuestMessage::Locked(CredentialKind::Pin),
            GuestMessage::Unlocked,
            GuestMessage::Booted,
        ];
        assert_eq!(messages(&answers.0.into_inner().unwrap()), expected);
    }

    #[test]
    fn tells_the_host_of_an_unlocked_start() {
        let fake = Fake {
            properties: vec![(CE_AVAILABLE.to_owned(), "true".to_owned())],
            ..Fake::default()
        };
        let answers = Answers(Mutex::new(Vec::new()));
        watch(&fake, &answers);
        assert_eq!(messages(&answers.0.into_inner().unwrap()), [GuestMessage::Unlocked]);
        assert_eq!(verify(&fake, b"x"), GuestMessage::Verified);
        assert!(fake.commands().is_empty());
    }
}
