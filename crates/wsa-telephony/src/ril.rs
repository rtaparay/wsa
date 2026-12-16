// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The telephony bridge: the PC's modem for Android's RIL in WSA (vsock port `WSRL`). Port of
//! `legacy/src/telephony/ModemBridge.{h,cpp}`. Android gets the SIM, the network and SMS; without a
//! mobile broadband modem the bridge does not run and Android shows no SIM, as a phone without one.
//!
//! A session is one loop that owns the AT state ([`wsa_at::Session`]) and every write to the RIL.
//! The socket's reader, the modem's notifications and the sending of an SMS run on other threads
//! and only leave notes for it, so there is no lock to hold across a modem or socket call.
//!
//! Fixes against the C++, which guarded the state and the socket with two separate locks:
//!
//! - Two messages arriving at once could reach the RIL in the other order than the one the AT
//!   state kept, and `AT+CNMA` then acknowledged (deleted) or refused the wrong one.
//! - The session read no input while an SMS was being sent (up to two minutes): neither the RIL's
//!   disconnection nor the host's stop ended it. Both do now.
use std::sync::mpsc;

use wsa_at::{Event, ReadTrigger, Session};
use wsa_bridges::io::{Duplex, write_all};
use wsa_hyperv::{StopSource, StopToken, serve};
use wsa_proto::telephony::RIL_PORT;
use wsa_win::com::ComApartment;

use crate::mms::run_relay;
use crate::phone::Backend;
use crate::{Modem, ModemEvents, Phone};

/// Reads of the RIL's input that may wait for the session; the reader then waits too.
const INPUT_AHEAD: usize = 4;

/// What a session's loop is told.
enum Note {
    /// Bytes from the RIL.
    Input(Vec<u8>),
    /// The RIL went away, or the host stops.
    End,
    /// An SMS for Android: the PDU and its index.
    Message(String, u32),
    /// The network or the signal changed.
    Changed,
    /// The modem took (or refused) the SMS being sent.
    SmsDone(bool),
}

/// One connection from the RIL: commands in, answers and unsolicited lines out (`RunSession`).
/// Returns when the stream ends; `stop` (the host's) also ends the sending of an SMS. The modem is
/// subscribed to for the session only.
pub fn run_session<P: Phone + ?Sized, D: Duplex + ?Sized>(phone: &P, stream: &D, stop: &StopToken) {
    let ended = StopSource::new();
    let _host_stops = {
        let ended = ended.clone();
        stop.on_stop(move || {
            ended.request_stop();
        })
    };
    let over = ended.token();
    let (notes, inbox) = mpsc::channel();

    let (message, changed) = (notes.clone(), notes.clone());
    phone.start(
        ModemEvents::new()
            .on_message(move |pdu, index| {
                log!("modem: SMS for Android ({} octets)", pdu.len() / 2);
                let _ = message.send(Note::Message(pdu.to_owned(), index));
            })
            .on_changed(move || {
                let _ = changed.send(Note::Changed);
            }),
    );

    std::thread::scope(|scope| {
        let (ahead, handled) = mpsc::sync_channel::<()>(INPUT_AHEAD);
        let input = notes.clone();
        scope.spawn(move || {
            let mut chunk = [0u8; 1024];
            while let Ok(n @ 1..) = stream.recv(&mut chunk) {
                if ahead.send(()).is_err() || input.send(Note::Input(chunk[..n].to_vec())).is_err() {
                    return;
                }
            }
            let _ = input.send(Note::End);
        });

        let mut backend = Backend { phone, stop: &over };
        let mut session = Session::new();
        while let Ok(note) = inbox.recv() {
            let events = match note {
                Note::End => break,
                Note::Input(bytes) => {
                    let _ = handled.try_recv();
                    session.feed(&bytes, &mut backend)
                }
                Note::SmsDone(sent) => session.sms_result(sent, &mut backend),
                Note::Message(pdu, index) => vec![Event::Output(session.new_message(&pdu, index, &mut backend))],
                Note::Changed => vec![Event::Output(session.changes(&backend))],
            };
            for event in events {
                match event {
                    // A failed write is the stream's end, which the reader reports.
                    Event::Output(bytes) => {
                        write_all(stream, &bytes);
                    }
                    Event::SubmitSms { pdu_hex, length } => {
                        let (done, over) = (notes.clone(), &over);
                        scope.spawn(move || {
                            let _ = done.send(Note::SmsDone(phone.send(&pdu_hex, length, over)));
                        });
                    }
                    Event::ReadReceived(trigger) => {
                        log!(
                            "modem: Android takes messages ({}) - giving it the ones waiting in the modem",
                            match trigger {
                                ReadTrigger::Cnmi => "CNMI",
                                ReadTrigger::Cimi => "CIMI",
                            }
                        );
                        phone.read_received();
                    }
                    // The order in which Android's RIL first uses each command: the name only, never
                    // values such as a dialled number.
                    Event::FirstCommand(name) => log!("modem: RIL first sent {name}"),
                    Event::Unsupported(command) => log!("modem: unsupported AT{command}"),
                }
            }
        }
        ended.request_stop(); // an SMS still waiting for the network
        drop(handled);
        stream.abort(); // a reader still waiting
    });
    phone.stop(); // no notification reaches this session after this
}

/// Serves Android's RIL, and its MMS exchanges ([`crate::mms`]), until `stop`; returns at once when
/// this PC has no modem (`RunBridge`). Blocks: the background host gives it a thread of its own.
pub fn run(stop: &StopToken) {
    let _com = ComApartment::mta();
    let Some(modem) = Modem::open() else {
        log!("modem: no mobile broadband modem on this PC - Android shows no SIM");
        return;
    };
    let s = modem.state();
    log!(
        "modem: {} - SIM {}, network {} ({}), signal {}",
        if s.imei.is_empty() { "no IMEI" } else { "ready" },
        if s.sim_ready { "ready" } else { "not ready" },
        if s.operator_name.is_empty() {
            "none"
        } else {
            &s.operator_name
        },
        s.operator_id,
        s.rssi
    );
    // MMS notices: Windows' SMS router takes them out of the modem's store; it hands them over.
    modem.receive_routed_notices();
    std::thread::scope(|scope| {
        // MMS: Android's exchanges go through an APN this modem opens for them. Ends with `stop`,
        // like the RIL's.
        scope.spawn(|| run_relay(stop));
        serve(
            RIL_PORT,
            "Android RIL",
            |socket, session| run_session(&modem, socket, session),
            stop,
        );
    });
}

#[cfg(test)]
pub(crate) mod fake {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use wsa_at::ModemState;
    use wsa_hyperv::StopToken;

    use crate::shared::{Shared, Wait};
    use crate::{ModemEvents, Phone, StoredMessage, StoredStatus};

    /// A modem in memory, on the real one's shared state.
    pub(crate) struct FakePhone {
        pub(crate) state: Mutex<ModemState>,
        store: Mutex<Vec<StoredMessage>>,
        pub(crate) shared: Arc<Shared>,
        pub(crate) sent: Mutex<Vec<(String, u32)>>,
        pub(crate) released: Mutex<Vec<u32>>,
        /// The answer to an SMS; `None`: the network never answers.
        pub(crate) answer: Mutex<Option<i32>>,
        muted: Mutex<bool>,
        listening: Mutex<bool>,
    }

    impl Default for FakePhone {
        fn default() -> Self {
            Self {
                state: Mutex::new(ModemState {
                    sim_ready: true,
                    imei: "490154203237518".into(),
                    iccid: "8948010000000000001".into(),
                    imsi: "260061234567890".into(),
                    registration: 1,
                    operator_id: "26006".into(),
                    operator_name: "Play".into(),
                    access_technology: 7,
                    rssi: 20,
                    smsc: "+48790998250".into(),
                }),
                store: Mutex::default(),
                shared: Arc::default(),
                sent: Mutex::default(),
                released: Mutex::default(),
                answer: Mutex::new(Some(0)),
                muted: Mutex::default(),
                listening: Mutex::default(),
            }
        }
    }

    impl FakePhone {
        pub(crate) fn store(&self, index: u32, status: StoredStatus, pdu: &str) {
            let mut store = self.store.lock().unwrap();
            store.push(StoredMessage {
                index,
                status,
                pdu: pdu.into(),
            });
            store.sort_by_key(|m| m.index);
        }
        pub(crate) fn stored(&self) -> Vec<u32> {
            self.store.lock().unwrap().iter().map(|m| m.index).collect()
        }
        /// The network delivers a message now.
        pub(crate) fn arrive(&self, index: u32, pdu: &str) {
            self.store(index, StoredStatus::Unread, pdu);
            self.shared.deliver(index, StoredStatus::Unread, pdu);
        }
        pub(crate) fn mute_store(&self) {
            *self.muted.lock().unwrap() = true;
        }
        pub(crate) fn listening(&self) -> bool {
            *self.listening.lock().unwrap()
        }
    }

    impl Phone for FakePhone {
        fn state(&self) -> ModemState {
            self.state.lock().unwrap().clone()
        }
        fn send(&self, pdu_hex: &str, length: u32, stop: &StopToken) -> bool {
            let request = self.shared.register_send(|| Ok::<_, ()>(1)).unwrap();
            self.sent.lock().unwrap().push((pdu_hex.into(), length));
            if let Some(status) = *self.answer.lock().unwrap() {
                self.shared.complete_send(request, status);
            }
            self.shared.wait_send(request, Duration::from_secs(60), stop) == Wait::Done(0)
        }
        fn start(&self, events: ModemEvents) {
            *self.listening.lock().unwrap() = true;
            self.shared.start(events);
        }
        fn stop(&self) {
            self.shared.stop();
            *self.listening.lock().unwrap() = false;
        }
        fn read_received(&self) {
            let messages = self.store.lock().unwrap().clone();
            for m in messages {
                self.shared.deliver(m.index, m.status, &m.pdu);
            }
            self.shared.take_due_routed().deliver();
        }
        fn delete(&self, index: u32) {
            if !self.shared.delete_routed(index) {
                self.store.lock().unwrap().retain(|m| m.index != index);
                self.shared.forget_delivered(index);
            }
        }
        fn release(&self, index: u32) {
            self.released.lock().unwrap().push(index);
            self.shared.release(index);
        }
        fn read_store(&self, unread_only: bool, _: Duration) -> Option<Vec<StoredMessage>> {
            if *self.muted.lock().unwrap() || !self.listening() {
                return None;
            }
            let store = self.store.lock().unwrap().clone();
            Some(
                store
                    .into_iter()
                    .filter(|m| !unread_only || m.status == StoredStatus::Unread)
                    .collect(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use super::fake::FakePhone;
    use super::*;
    use crate::StoredStatus;

    /// SMS-DELIVER PDUs with an empty service centre part, 22 and 23 octets.
    const ONE: &str = "00040B918406214365F700006221319050700002C834";
    const TWO: &str = "00040B918406214365F700006221319050700003C83401";

    struct Ril {
        stream: TcpStream,
        session: Option<JoinHandle<()>>,
        stop: StopSource,
    }

    impl Ril {
        fn connect(phone: &Arc<FakePhone>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let (far, _) = listener.accept().unwrap();
            let stop = StopSource::new();
            let (phone, token) = (Arc::clone(phone), stop.token());
            let session = std::thread::spawn(move || {
                let socket = Arc::new(far);
                let on_stop = Arc::clone(&socket);
                // What wsa_hyperv::serve does when the host stops.
                let _cancel = token.on_stop(move || on_stop.abort());
                run_session(&*phone, &*socket, &token);
            });
            Self {
                stream,
                session: Some(session),
                stop,
            }
        }
        fn write(&mut self, text: &str) {
            self.stream.write_all(text.as_bytes()).unwrap();
        }
        fn expect(&mut self, text: &str) {
            let mut buffer = vec![0u8; text.len()];
            self.stream.read_exact(&mut buffer).unwrap();
            assert_eq!(String::from_utf8_lossy(&buffer), text);
        }
        fn ask(&mut self, command: &str, answer: &str) {
            self.write(&format!("{command}\r"));
            self.expect(answer);
        }
        fn end(&mut self) -> Duration {
            let started = Instant::now();
            self.session.take().unwrap().join().unwrap();
            started.elapsed()
        }
    }

    fn until(what: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !what() {
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn answers_commands_and_reports_changes() {
        let phone = Arc::new(FakePhone::default());
        let mut ril = Ril::connect(&phone);
        ril.ask("AT+CPIN?", "\r\n+CPIN: READY\r\n\r\nOK\r\n");
        ril.ask("AT+CREG=2", "\r\nOK\r\n");
        ril.ask("AT+FOO", "\r\n+CME ERROR: 4\r\n");
        phone.state.lock().unwrap().registration = 5;
        phone.shared.changed();
        ril.expect("\r\n+CREG: 5,\"0001\",\"00000001\",7\r\n\r\n+CSQ: 20,");
        ril.stream.shutdown(std::net::Shutdown::Both).unwrap();
        ril.end();
        assert!(!phone.listening());
    }

    #[test]
    fn sends_an_sms_and_keeps_the_input_that_follows() {
        let phone = Arc::new(FakePhone::default());
        let mut ril = Ril::connect(&phone);
        ril.ask("AT+CMGS=14", "\r\n> ");
        ril.write("0001000B918406214365F70000AA\x1AAT+CNUM\r");
        ril.expect("\r\n+CMGS: 0\r\n\r\nOK\r\n\r\nOK\r\n");
        assert_eq!(
            *phone.sent.lock().unwrap(),
            [("0001000B918406214365F70000AA".to_owned(), 14)]
        );
        *phone.answer.lock().unwrap() = Some(-1);
        ril.ask("AT+CMGS=14", "\r\n> ");
        ril.write("0001\x1A");
        ril.expect("\r\n+CMS ERROR: 500\r\n");
        ril.ask("AT+CMGS=14", "\r\n> ");
        ril.write("0001\x1B"); // cancelled
        ril.expect("\r\nOK\r\n");
        assert_eq!(phone.sent.lock().unwrap().len(), 2);
    }

    #[test]
    fn waiting_messages_are_given_and_acknowledged_in_order() {
        let phone = Arc::new(FakePhone::default());
        phone.store(1, StoredStatus::Read, ONE);
        phone.store(2, StoredStatus::Unread, TWO);
        phone.store(3, StoredStatus::Draft, ONE);
        phone.shared.add_routed(|_| vec![ONE.into()]).2.deliver();
        let mut ril = Ril::connect(&phone);
        ril.ask("AT+CNMI=1,2,2,1,1", "\r\nOK\r\n");
        ril.expect(&format!("\r\n+CMT: ,21\r\n\r\n{ONE}\r\n"));
        ril.expect(&format!("\r\n+CMT: ,22\r\n\r\n{TWO}\r\n"));
        ril.expect(&format!("\r\n+CMT: ,21\r\n\r\n{ONE}\r\n")); // the kept MMS notice
        ril.ask("AT+CNMA=1", "\r\nOK\r\n"); // taken: deleted
        ril.ask("AT+CNMA=2", "\r\nOK\r\n"); // refused: kept
        ril.ask("AT+CNMA=1", "\r\nOK\r\n");
        assert_eq!(phone.stored(), [2, 3]);
        assert_eq!(*phone.released.lock().unwrap(), [2]);
        // The refused one comes again with the next read; a new one at once.
        ril.ask("AT+CIMI", "\r\n260061234567890\r\n\r\nOK\r\n");
        ril.expect(&format!("\r\n+CMT: ,22\r\n\r\n{TWO}\r\n"));
        phone.arrive(7, ONE);
        ril.expect(&format!("\r\n+CMT: ,21\r\n\r\n{ONE}\r\n"));
    }

    #[test]
    fn messages_arriving_together_are_acknowledged_as_sent() {
        let phone = Arc::new(FakePhone::default());
        let mut ril = Ril::connect(&phone);
        ril.ask("AT", "\r\nOK\r\n");
        std::thread::scope(|s| {
            for index in 1..=8u32 {
                let phone = &phone;
                s.spawn(move || phone.arrive(index, &format!("00040B918406214365F7000062213190507000{index:02X}")));
            }
        });
        for left in (0..8).rev() {
            let mut buffer = [0u8; 13 + 2 + 40 + 2];
            ril.stream.read_exact(&mut buffer).unwrap();
            let text = String::from_utf8_lossy(&buffer).into_owned();
            let index = u32::from_str_radix(&text[text.len() - 4..text.len() - 2], 16).unwrap();
            // The messages are in the RIL's hands in this order: so must the acknowledgements be.
            assert!(text.starts_with("\r\n+CMT: ,19\r\n"), "{text:?}");
            phone.released.lock().unwrap().push(index);
            let _ = left;
        }
        let order = std::mem::take(&mut *phone.released.lock().unwrap());
        for _ in &order {
            ril.ask("AT+CNMA=2", "\r\nOK\r\n");
        }
        assert_eq!(*phone.released.lock().unwrap(), order);
    }

    #[test]
    fn the_end_of_the_ril_or_the_host_ends_an_sms_in_flight() {
        for host_stops in [false, true] {
            let phone = Arc::new(FakePhone::default());
            *phone.answer.lock().unwrap() = None; // no answer from the network
            let mut ril = Ril::connect(&phone);
            ril.ask("AT+CMGS=14", "\r\n> ");
            ril.write("0001\x1A");
            until(|| phone.sent.lock().unwrap().len() == 1);
            if host_stops {
                ril.stop.request_stop();
            } else {
                ril.stream.shutdown(std::net::Shutdown::Both).unwrap();
            }
            assert!(ril.end() < Duration::from_secs(10));
            assert!(!phone.listening());
        }
    }

    #[test]
    fn a_flooding_ril_does_not_grow_the_session() {
        let phone = Arc::new(FakePhone::default());
        let mut ril = Ril::connect(&phone);
        ril.write(&"x".repeat(1 << 20));
        ril.write("\r");
        ril.ask("AT", "\r\nOK\r\n");
    }
}
