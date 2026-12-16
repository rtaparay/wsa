// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The `modem` command (`ModemCheck` of `legacy/src/app/Cli.cpp`): the messages in the modem's
//! store and the PC's modem as Android's RIL sees it, the answers to its first questions. For
//! diagnostics: neither the card's and the device's numbers nor a sender or a text is shown.
use std::sync::mpsc;
use std::time::Duration;

use wsa_at::AtModem;
use wsa_hyperv::StopToken;
use wsa_win::com::ComApartment;

use crate::pdu::describe;
use crate::phone::Backend;
use crate::{Modem, ModemEvents, Phone, StoredMessage};

/// What the command prints on a PC without a modem (its exit code is then "unavailable").
pub const NO_MODEM: &str = "Modem  none (no mobile broadband modem on this PC): Android shows no SIM";

/// The RIL's first questions, as the command asks them.
pub const QUESTIONS: [&str; 9] = [
    "AT+CPIN?",
    "AT+COPS=3,0;+COPS?;+COPS=3,2;+COPS?",
    "AT+CREG=2",
    "AT+CREG?",
    "AT+CSQ",
    "AT+CSCA?",
    "AT+CRSM=192,28589,0,0,15",
    "AT+CRSM=176,28589,0,0,4",
    "ATD123;",
];

const STORE_TIMEOUT: Duration = Duration::from_millis(15_000);

/// The line of one stored message.
#[must_use]
pub fn message_line(message: &StoredMessage) -> String {
    let info = describe(&message.pdu);
    format!(
        "  #{:<3} {:<7} {:<19}  {:>3} octets  {}",
        message.index,
        message.status.label(),
        if info.time.is_empty() { "-" } else { &info.time },
        message.pdu.len() / 2,
        info.kind
    )
}

/// The command's lines for `phone`, each given to `line` as it is known.
pub fn check_phone<P: Phone + ?Sized>(phone: &P, line: &mut dyn FnMut(&str)) {
    // The message store, as the bridge sees it when Android connects (no sender, no text).
    phone.start(ModemEvents::new());
    if let Some(stored) = phone.read_store(false, STORE_TIMEOUT) {
        line(&format!("Messages in the modem  {}", stored.len()));
        for message in &stored {
            line(&message_line(message));
        }
    } else {
        line("Messages in the modem  no answer from the message store");
    }
    phone.stop();
    let mut at = AtModem::new();
    let mut backend = Backend {
        phone,
        stop: &StopToken::never(),
    };
    for question in QUESTIONS {
        let answer = at.command(question, &mut backend).lines.join(" | ");
        line(&format!("{question:<40} {answer}"));
    }
}

/// The whole command on this PC's modem: gives each line to `line`; false without a modem (the
/// command then ends with its "unavailable" code). Works from any thread: the modem is used on one
/// of its own, in the multithreaded apartment it needs.
pub fn check(line: &mut dyn FnMut(&str)) -> bool {
    let (send, lines) = mpsc::channel::<String>();
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let _com = ComApartment::mta();
            let mut emit = |text: &str| {
                let _ = send.send(text.to_owned());
            };
            match Modem::open() {
                Some(modem) => {
                    check_phone(&modem, &mut emit);
                    true
                }
                None => {
                    emit(NO_MODEM);
                    false
                }
            }
        });
        for text in lines {
            line(&text);
        }
        worker.join().unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StoredStatus;
    use crate::ril::fake::FakePhone;

    fn lines(phone: &FakePhone) -> Vec<String> {
        let mut out = Vec::new();
        check_phone(phone, &mut |line| out.push(line.to_owned()));
        out
    }

    #[test]
    fn the_modem_command_lines() {
        let phone = FakePhone::default();
        phone.store(12, StoredStatus::Unread, "00040B918406214365F700006221319050700002C834");
        phone.store(3, StoredStatus::Sent, "0001000B918406214365F70000");
        let out = lines(&phone);
        assert_eq!(out[0], "Messages in the modem  2");
        assert_eq!(out[1], "  #3   sent    -                     13 octets  ");
        assert_eq!(out[2], "  #12  unread  2026-12-13 09:05:07   22 octets  text");
        assert_eq!(out[3], "AT+CPIN?                                 +CPIN: READY | OK");
        assert_eq!(
            out[4],
            "AT+COPS=3,0;+COPS?;+COPS=3,2;+COPS?      +COPS: 0,0,\"Play\",7 | +COPS: 0,2,\"26006\",7 | OK"
        );
        assert_eq!(out[5], "AT+CREG=2                                OK");
        assert_eq!(
            out[6],
            "AT+CREG?                                 +CREG: 2,1,\"0001\",\"00000001\",7 | OK"
        );
        assert_eq!(
            out[8],
            "AT+CSCA?                                 +CSCA: \"+48790998250\",145 | OK"
        );
        assert_eq!(out[11], "ATD123;                                  +CME ERROR: 4");
        assert_eq!(out.len(), 12);
        assert!(!phone.listening(), "the command ends its subscription");
    }

    #[test]
    fn a_store_without_an_answer() {
        let phone = FakePhone::default();
        phone.mute_store();
        assert_eq!(
            lines(&phone)[0],
            "Messages in the modem  no answer from the message store"
        );
    }
}
