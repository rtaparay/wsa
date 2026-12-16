// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Command/response pairs of `legacy/src/telephony/AtModem.cpp` and `SimCard.cpp`, the framing of
//! `ModemBridge.cpp`, malformed and overlong input.

use wsa_at::session::{MAX_LINE, MAX_PDU, PROMPT};
use wsa_at::{AtModem, Event, ModemBackend, ModemState, ReadTrigger, Session, SimCard};

#[derive(Debug, Default)]
struct FakeModem {
    state: ModemState,
    sent: Vec<(String, u32)>,
    accept: bool,
    deleted: Vec<u32>,
    released: Vec<u32>,
    state_calls: std::cell::Cell<u32>,
}

impl ModemBackend for FakeModem {
    fn state(&self) -> ModemState {
        self.state_calls.set(self.state_calls.get() + 1);
        self.state.clone()
    }
    fn send(&mut self, pdu_hex: &str, length: u32) -> bool {
        self.sent.push((pdu_hex.to_owned(), length));
        self.accept
    }
    fn delete(&mut self, index: u32) {
        self.deleted.push(index);
    }
    fn release(&mut self, index: u32) {
        self.released.push(index);
    }
}

fn play() -> FakeModem {
    FakeModem {
        state: ModemState {
            sim_ready: true,
            imei: "356938035643809".into(),
            iccid: "8948061234567890123".into(),
            imsi: "260060123456789".into(),
            registration: 1,
            operator_id: "26006".into(),
            operator_name: "Play".into(),
            access_technology: 7,
            rssi: 20,
            smsc: "+48790998250".into(),
        },
        accept: true,
        ..FakeModem::default()
    }
}

fn ask(at: &mut AtModem, modem: &mut FakeModem, line: &str) -> Vec<String> {
    at.command(line, modem).lines
}

fn s(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|l| (*l).to_owned()).collect()
}

const CSQ_20: &str = "+CSQ: 20,99,-1,-1,-1,-1,-1,20,100,2147483647,2147483647,2147483647,2147483647,2147483647,20,99,2147483647,2147483647,2147483647,2147483647,2147483647,2147483647";

#[test]
fn basic_and_accepted_settings() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(ask(&mut at, &mut m, "AT"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "at"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "ATE0Q0V1"), s(&["OK"]));
    for setting in [
        "ATS0=0",
        "ATH",
        "AT+CMEE=1",
        "AT+CCWA=1",
        "AT+CMOD=0",
        "AT+CMUT=0",
        "AT+CSSN=0,1",
        "AT+COLP=0",
        "AT+CSCS=\"HEX\"",
        "AT+CUSD=1",
        "AT+CGEREP=1,0",
        "AT+CMGF=0",
        "AT+CNMI=1,2,2,1",
        "AT+CSMS=1",
        "AT+CSCB=1",
        "AT%CPI=3",
        "AT%CSTAT=1",
        "AT%CTZV=1",
        "AT%CPHS=1",
        "AT+CLIR=0",
        "AT+CGQREQ=1",
        "AT+CGQMIN=1",
        "AT+WSOS=0",
        "AT+CSCA=\"+1\",145",
    ] {
        assert_eq!(ask(&mut at, &mut m, setting), s(&["OK"]), "{setting}");
    }
    assert_eq!(m.state_calls.get(), 0, "settings never ask the modem");
    assert_eq!(ask(&mut at, &mut m, "AT+CMGF=1"), s(&["+CME ERROR: 4"]));
}

#[test]
fn noise_gets_no_reply() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(at.command("", &mut m), wsa_at::Reply::default());
    assert_eq!(at.command("A", &mut m).lines, Vec::<String>::new());
    assert_eq!(at.command("hello", &mut m).lines, Vec::<String>::new());
    assert_eq!(at.command("\u{1}AT", &mut m).lines, Vec::<String>::new());
}

#[test]
fn calls_are_not_supported() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(ask(&mut at, &mut m, "ATD+48123456789;"), s(&["+CME ERROR: 4"]));
    assert_eq!(ask(&mut at, &mut m, "atd1"), s(&["+CME ERROR: 4"]));
    assert_eq!(ask(&mut at, &mut m, "ATA"), s(&["+CME ERROR: 4"]));
    // "ATA..." with more is not answer: it goes to the command table.
    let reply = at.command("AT+CHLD=1", &mut m);
    assert_eq!(reply.lines, s(&["+CME ERROR: 4"]));
    assert_eq!(reply.unsupported.as_deref(), Some("+CHLD=1"));
}

#[test]
fn radio() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(ask(&mut at, &mut m, "AT+CFUN?"), s(&["+CFUN: 1", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CFUN=0"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CFUN?"), s(&["+CFUN: 0", "OK"]));
    assert_eq!(
        ask(&mut at, &mut m, "AT+COPS?"),
        s(&["+COPS: 0", "OK"]),
        "radio off: no operator"
    );
    assert_eq!(ask(&mut at, &mut m, "AT+CFUN=4"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CFUN?"), s(&["+CFUN: 1", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CFUN="), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CFUN?"), s(&["+CFUN: 0", "OK"]));
}

#[test]
fn sim_identity() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(ask(&mut at, &mut m, "AT+CPIN?"), s(&["+CPIN: READY", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CIMI"), s(&["260060123456789", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CICCID"), s(&["8948061234567890123", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CGSN"), s(&["356938035643809", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CLCK=\"SC\",2"), s(&["+CLCK: 0", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CLCK=\"FD\",2,\"\",7"), s(&["+CLCK: 0", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CLCK=\"SC\",1,\"1234\""), s(&["+CME ERROR: 4"]));

    m.state.sim_ready = false;
    assert_eq!(ask(&mut at, &mut m, "AT+CPIN?"), s(&["+CME ERROR: 10"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CIMI"), s(&["+CME ERROR: 10"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CICCID"), s(&["+CME ERROR: 10"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CRSM=176,12258,0,0,10"), s(&["+CME ERROR: 10"]));
    assert_eq!(
        ask(&mut at, &mut m, "AT+CGSN"),
        s(&["356938035643809", "OK"]),
        "IMEI without a SIM"
    );
}

#[test]
fn crsm_through_the_modem() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(
        ask(&mut at, &mut m, "AT+CRSM=176,12258,0,0,10"),
        s(&["+CRSM: 144,0,988460214365870921F3", "OK"])
    );
    assert_eq!(
        ask(&mut at, &mut m, "AT+CRSM=176,28589,0,0,4"),
        s(&["+CRSM: 144,0,00000002", "OK"])
    );
    assert_eq!(ask(&mut at, &mut m, "AT+CRSM=176,12258"), s(&["+CME ERROR: 4"]));
    assert_eq!(
        ask(&mut at, &mut m, "AT+CRSM=242,0,0,0,0"),
        s(&["+CRSM: 106,130", "OK"])
    );
    // The card is made from the first state that needed it: a later ICCID does not change it.
    m.state.iccid = "1111".into();
    assert_eq!(
        ask(&mut at, &mut m, "AT+CRSM=176,12258,0,0,10"),
        s(&["+CRSM: 144,0,988460214365870921F3", "OK"])
    );
}

#[test]
fn sim_files() {
    let sim = SimCard::new("8948061234567890123", 2);
    assert_eq!(sim.command(176, 0x2FE2, 0, 0, 10), "+CRSM: 144,0,988460214365870921F3");
    assert_eq!(
        SimCard::new("1234", 3).command(176, 0x2FE2, 0, 0, 2),
        "+CRSM: 144,0,2143"
    );
    assert_eq!(
        SimCard::new("1234", 3).command(176, 0x6FAD, 0, 0, 4),
        "+CRSM: 144,0,00000003"
    );
    assert_eq!(
        SimCard::new("1234", 7).command(176, 0x6FAD, 0, 0, 4),
        "+CRSM: 144,0,00000002"
    );
    assert_eq!(
        sim.command(192, 0x2FE2, 0, 0, 15),
        "+CRSM: 144,0,62178202412183022FE28A01058B032F06038002000A880110"
    );
    assert_eq!(
        sim.command(192, 0x6F3B, 0, 0, 15),
        "+CRSM: 144,0,621982054221001C0A83026F3B8A01058B036F0605800201188800"
    );
    assert_eq!(sim.command(176, 0x2F05, 0, 0, 4), "+CRSM: 144,0,FFFFFFFF");
    assert_eq!(
        sim.command(176, 0x6F7B, 0, 0, 30),
        "+CRSM: 144,0,FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF"
    );
    // EF_DIR records: CSIM, USIM, then unused, then no record.
    assert!(
        sim.command(178, 0x2F00, 1, 4, 48)
            .ends_with("50044353494DFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF")
    );
    assert!(
        sim.command(178, 0x2F00, 2, 4, 48)
            .ends_with("50045553494DFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF")
    );
    assert_eq!(
        sim.command(178, 0x2F00, 3, 4, 48),
        format!("+CRSM: 144,0,{}", "F".repeat(96))
    );
    assert_eq!(sim.command(178, 0x2F00, 5, 4, 48), "+CRSM: 106,131");
    assert_eq!(sim.command(178, 0x2F00, 0, 4, 48), "+CRSM: 106,131");
    assert_eq!(
        sim.command(178, 0x6F40, 1, 4, 28),
        format!("+CRSM: 144,0,{}", "F".repeat(56))
    );
    assert_eq!(sim.command(178, 0x6F40, 2, 4, 28), "+CRSM: 106,131");
    assert_eq!(
        sim.command(178, 0x6F3B, 10, 4, 28),
        format!("+CRSM: 144,0,{}", "F".repeat(56))
    );
    assert_eq!(sim.command(178, 0x6FC9, 1, 4, 5), "+CRSM: 144,0,0000000000");
    // Wrong structure, unknown file, writes.
    assert_eq!(sim.command(176, 0x6F40, 0, 0, 28), "+CRSM: 106,130");
    assert_eq!(sim.command(178, 0x2FE2, 1, 4, 10), "+CRSM: 106,130");
    assert_eq!(sim.command(176, 0x6F07, 0, 0, 9), "+CRSM: 106,130");
    assert_eq!(sim.command(214, 0x6F7B, 0, 0, 12), "+CRSM: 144,0");
    assert_eq!(sim.command(220, 0x6F40, 1, 4, 28), "+CRSM: 144,0");
    assert_eq!(sim.command(242, 0x6F40, 1, 4, 28), "+CRSM: 106,130");
}

#[test]
fn operator() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(ask(&mut at, &mut m, "AT+COPS?"), s(&["+COPS: 0,0,\"Play\",7", "OK"]));
    assert_eq!(
        ask(&mut at, &mut m, "AT+COPS=3,0;+COPS?;+COPS=3,1;+COPS?;+COPS=3,2;+COPS?"),
        s(&[
            "+COPS: 0,0,\"Play\",7",
            "+COPS: 0,1,\"Play\",7",
            "+COPS: 0,2,\"26006\",7",
            "OK"
        ])
    );
    assert_eq!(
        ask(&mut at, &mut m, "AT+COPS=?"),
        s(&["+COPS: (2,\"Play\",\"Play\",\"26006\",7)", "OK"])
    );
    assert_eq!(ask(&mut at, &mut m, "AT+COPS=0"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+COPS=3"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+COPS=1,2,\"26006\""), s(&["+CME ERROR: 4"]));
    m.state.registration = 5;
    assert_eq!(ask(&mut at, &mut m, "AT+COPS?"), s(&["+COPS: 0,2,\"26006\",7", "OK"]));
    m.state.registration = 2;
    assert_eq!(ask(&mut at, &mut m, "AT+COPS?"), s(&["+COPS: 0", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+COPS=?"), s(&["+COPS: ", "OK"]));
}

#[test]
fn registration_queries() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(ask(&mut at, &mut m, "AT+CREG?"), s(&["+CREG: 0,1", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CREG=2"), s(&["OK"]));
    assert_eq!(
        ask(&mut at, &mut m, "AT+CREG?"),
        s(&["+CREG: 2,1,\"0001\",\"00000001\",7", "OK"])
    );
    assert_eq!(ask(&mut at, &mut m, "AT+CGREG=1;+CGREG?"), s(&["+CGREG: 1,1", "OK"]));
    assert_eq!(
        ask(&mut at, &mut m, "AT+CEREG=2;+CEREG?"),
        s(&["+CEREG: 2,1,\"0001\",\"00000001\",7", "OK"])
    );
    m.state.registration = 3;
    assert_eq!(ask(&mut at, &mut m, "AT+CREG?"), s(&["+CREG: 2,3", "OK"]));
    assert_eq!(
        ask(&mut at, &mut m, "AT+CREG"),
        s(&["+CME ERROR: 4"]),
        "\"+CREG\" alone is neither +CREG= nor +CREG?"
    );
}

#[test]
fn signal() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(ask(&mut at, &mut m, "AT+CSQ"), s(&[CSQ_20, "OK"]));
    m.state.rssi = 99;
    let unknown = ask(&mut at, &mut m, "AT+CSQ")[0].clone();
    assert!(
        unknown.starts_with("+CSQ: 99,99,-1,-1,-1,-1,-1,99,2147483647,"),
        "{unknown}"
    );
    m.state.rssi = 0;
    assert!(ask(&mut at, &mut m, "AT+CSQ")[0].starts_with("+CSQ: 0,99,-1,-1,-1,-1,-1,0,140,"));
    m.state.rssi = 31;
    assert!(ask(&mut at, &mut m, "AT+CSQ")[0].starts_with("+CSQ: 31,99,-1,-1,-1,-1,-1,31,78,"));
    assert_eq!(wsa_at::at::signal_strength(&m.state).split(',').count(), 22);
}

#[test]
fn service_centre() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(
        ask(&mut at, &mut m, "AT+CSCA?"),
        s(&["+CSCA: \"+48790998250\",145", "OK"])
    );
    m.state.smsc = "48790998250".into();
    assert_eq!(
        ask(&mut at, &mut m, "AT+CSCA?"),
        s(&["+CSCA: \"48790998250\",129", "OK"])
    );
    m.state.smsc.clear();
    assert_eq!(ask(&mut at, &mut m, "AT+CSCA?"), s(&["+CMS ERROR: 330"]));
}

#[test]
fn fixed_answers() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(ask(&mut at, &mut m, "AT+CMUT?"), s(&["+CMUT: 0", "OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CLCC"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CGACT?"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CGDCONT?"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CNUM"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CUSATD?"), s(&["+CUSATD: 0,0", "OK"]));
    for unsupported in [
        "AT+CGDCONT=1,\"IP\",\"internet\"",
        "AT+CGACT=1,1",
        "AT+CCHO=\"A000\"",
        "AT^MODE?",
        "AT+CMGL=4",
    ] {
        assert_eq!(
            ask(&mut at, &mut m, unsupported),
            s(&["+CME ERROR: 4"]),
            "{unsupported}"
        );
    }
}

#[test]
fn chains_stop_at_the_first_error() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(
        ask(&mut at, &mut m, "AT+CFUN?;+CGACT=1;+CMUT?"),
        s(&["+CFUN: 1", "+CME ERROR: 4"])
    );
    assert_eq!(
        ask(&mut at, &mut m, "AT+CFUN?;"),
        s(&["+CFUN: 1", "OK"]),
        "an empty last command is plain AT"
    );
    assert_eq!(ask(&mut at, &mut m, "AT;;"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CMUT?;ATD1"), s(&["+CMUT: 0", "+CME ERROR: 4"]));
}

#[test]
fn unsupported_is_logged_cut_to_40_bytes() {
    let (mut at, mut m) = (AtModem::new(), play());
    let long = format!("AT+XYZ={}", "1".repeat(100));
    let reply = at.command(&long, &mut m);
    assert_eq!(reply.unsupported.as_deref().map(str::len), Some(40));
}

#[test]
fn sms_send() {
    let (mut at, mut m) = (AtModem::new(), play());
    let prompt = at.command("AT+CMGS=23", &mut m);
    assert!(prompt.sms_prompt);
    assert!(prompt.lines.is_empty());
    let pdu = "0001000B918406925805F8\r\n0000 0AE8329BFD4697D9EC37";
    assert_eq!(at.sms_pdu(pdu, &mut m).lines, s(&["+CMGS: 0", "OK"]));
    assert_eq!(
        m.sent,
        vec![("0001000B918406925805F80000 0AE8329BFD4697D9EC37".replace(' ', ""), 23)]
    );
    assert_eq!(at.sms_pdu("00", &mut m).lines, s(&["+CMGS: 1", "OK"]));
    m.accept = false;
    assert_eq!(at.sms_pdu("00", &mut m).lines, s(&["+CMS ERROR: 500"]));
    m.accept = true;
    let before = m.sent.len();
    assert_eq!(at.sms_pdu(" \t\r\n", &mut m).lines, s(&["+CMS ERROR: 500"]));
    assert_eq!(m.sent.len(), before, "nothing to send");
    // The reference wraps at 256.
    for _ in 0..254 {
        at.sms_pdu("00", &mut m);
    }
    assert_eq!(at.sms_pdu("00", &mut m).lines[0], "+CMGS: 0");
    // A negative length wraps as the C++ cast does.
    at.command("AT+CMGS=-1", &mut m);
    assert_eq!(at.prepare_sms("00").unwrap().length, u32::MAX);
    at.command("at+cmgs=", &mut m);
    assert_eq!(at.prepare_sms("00").unwrap().length, 0);
}

#[test]
fn incoming_messages_and_acknowledgements() {
    let (mut at, mut m) = (AtModem::new(), play());
    // SMSC part of 7 octets after its length octet, TPDU of 4.
    let pdu = "07914487099982F0040B91";
    assert_eq!(at.new_message(pdu, 3, &mut m), s(&["+CMT: ,3", pdu]));
    assert_eq!(at.new_message("0004AABBCC", 4, &mut m), s(&["+CMT: ,4", "0004AABBCC"]));
    assert_eq!(at.unacknowledged(), vec![3, 4]);
    assert_eq!(ask(&mut at, &mut m, "AT+CNMA=1"), s(&["OK"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CNMA=2"), s(&["OK"]));
    assert_eq!(
        ask(&mut at, &mut m, "AT+CNMA"),
        s(&["OK"]),
        "nothing waiting: no change"
    );
    assert_eq!(m.deleted, vec![3]);
    assert_eq!(m.released, vec![4]);
    // Too short: released at once, nothing for the RIL.
    assert!(at.new_message("0700", 9, &mut m).is_empty());
    assert!(at.new_message("", 10, &mut m).is_empty());
    assert!(at.new_message("FF00", 11, &mut m).is_empty());
    assert!(at.new_message("é", 12, &mut m).is_empty());
    assert_eq!(m.released, vec![4, 9, 10, 11, 12]);
    // A first octet that is not hex counts as 0.
    assert_eq!(at.new_message("ZZ0102", 13, &mut m), s(&["+CMT: ,2", "ZZ0102"]));
    assert_eq!(ask(&mut at, &mut m, "AT+CNMA=0"), s(&["OK"]));
    assert_eq!(m.deleted, vec![3, 13]);
}

#[test]
fn unsolicited_changes() {
    let (mut at, mut m) = (AtModem::new(), play());
    assert_eq!(
        at.changes(&m),
        s(&[CSQ_20]),
        "<n> 0: no registration lines; the first signal is news"
    );
    assert!(at.changes(&m).is_empty());
    ask(&mut at, &mut m, "AT+CREG=2;+CGREG=1;+CEREG=2");
    m.state.access_technology = 2;
    assert_eq!(at.changes(&m), s(&["+CREG: 1,\"0001\",\"00000001\",2", "+CGREG: 1"]));
    m.state.registration = 2;
    m.state.rssi = 99;
    let lines = at.changes(&m);
    assert_eq!(lines[..2], s(&["+CREG: 2", "+CGREG: 2"]));
    assert!(lines[2].starts_with("+CSQ: 99,"));
    assert!(at.changes(&m).is_empty());
}

// ---- Session framing ----

fn outputs(events: &[Event]) -> Vec<u8> {
    let mut out = Vec::new();
    for event in events {
        if let Event::Output(bytes) = event {
            out.extend_from_slice(bytes);
        }
    }
    out
}

#[test]
fn session_lines_and_terminators() {
    let mut session = Session::new();
    let mut m = play();
    let events = session.feed(b"AT\r\nAT+CMUT?\rAT+CFUN?\n\r\n\n", &mut m);
    assert_eq!(
        outputs(&events),
        b"\r\nOK\r\n\r\n+CMUT: 0\r\n\r\nOK\r\n\r\n+CFUN: 1\r\n\r\nOK\r\n"
    );
    let names: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let Event::FirstCommand(n) = e {
                Some(n.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(names, ["AT", "AT+CMUT", "AT+CFUN"]);
    // Split across reads; a repeated command is not "first" again.
    assert!(session.feed(b"AT+CM", &mut m).is_empty());
    let events = session.feed(b"UT?\r", &mut m);
    assert_eq!(events, vec![Event::Output(b"\r\n+CMUT: 0\r\n\r\nOK\r\n".to_vec())]);
    // Noise gives nothing.
    assert!(outputs(&session.feed(b"garbage\r\n", &mut m)).is_empty());
    assert_eq!(wsa_at::session::command_name("ATD+4812345;"), "ATD");
    assert_eq!(wsa_at::session::command_name("AT+CNMI=1,2"), "AT+CNMI");
    assert_eq!(wsa_at::session::command_name("AT+ABCDEFGHIJKLMNOP"), "AT+ABCDEFGHIJKLM");
    assert_eq!(wsa_at::session::command_name("xyz"), "xyz");
}

#[test]
fn session_sms_flow() {
    let mut session = Session::new();
    let mut m = play();
    let events = session.feed(b"AT+CMGS=4\r", &mut m);
    assert_eq!(outputs(&events), PROMPT);
    // The PDU, Ctrl-Z, and a command behind it in the same read: it waits for the result.
    let events = session.feed(b"00 01020304\x1aAT+CMUT?\r", &mut m);
    assert_eq!(
        events,
        vec![Event::SubmitSms {
            pdu_hex: "0001020304".into(),
            length: 4
        }]
    );
    assert!(session.sending());
    assert!(session.feed(b"AT\r", &mut m).is_empty());
    let events = session.sms_result(true, &mut m);
    assert_eq!(
        outputs(&events),
        b"\r\n+CMGS: 0\r\n\r\nOK\r\n\r\n+CMUT: 0\r\n\r\nOK\r\n\r\nOK\r\n"
    );
    assert!(session.sms_result(true, &mut m).is_empty(), "no SMS pending");
    // Refused.
    session.feed(b"AT+CMGS=1\r00\x1a", &mut m);
    assert_eq!(outputs(&session.sms_result(false, &mut m)), b"\r\n+CMS ERROR: 500\r\n");
    // Cancelled with Esc.
    let events = session.feed(b"AT+CMGS=1\r0011\x1bAT\r", &mut m);
    assert_eq!(outputs(&events), b"\r\n> \r\nOK\r\n\r\nOK\r\n");
    // Empty PDU: an error without the modem.
    let events = session.feed(b"AT+CMGS=1\r \r\n\x1a", &mut m);
    assert_eq!(outputs(&events), b"\r\n> \r\n+CMS ERROR: 500\r\n");
    assert!(m.sent.iter().all(|(pdu, _)| !pdu.is_empty()));
}

#[test]
fn session_read_triggers() {
    let mut session = Session::new();
    let mut m = play();
    let events = session.feed(b"AT+CNMI=1,2,2,1\rAT+CIMI\rat+cimi\r", &mut m);
    let triggers: Vec<_> = events
        .iter()
        .filter_map(|e| if let Event::ReadReceived(t) = e { Some(*t) } else { None })
        .collect();
    assert_eq!(
        triggers,
        [ReadTrigger::Cnmi, ReadTrigger::Cimi],
        "the C++ test is case-sensitive"
    );
}

#[test]
fn session_incoming_and_changes() {
    let mut session = Session::new();
    let mut m = play();
    assert_eq!(
        session.new_message("0004AABBCC", 1, &mut m),
        b"\r\n+CMT: ,4\r\n\r\n0004AABBCC\r\n"
    );
    assert!(session.new_message("00", 2, &mut m).is_empty());
    assert_eq!(session.changes(&m), format!("\r\n{CSQ_20}\r\n").into_bytes());
    assert!(session.changes(&m).is_empty());
}

#[test]
fn session_overlong_lines() {
    let mut session = Session::new();
    let mut m = play();
    // An overlong AT line in pieces: dropped, answered once its end comes.
    let mut long = b"AT+CRSM=".to_vec();
    long.extend(std::iter::repeat_n(b'1', MAX_LINE + 10));
    assert!(session.feed(&long, &mut m).is_empty());
    assert!(session.feed(&[b'2'; 100], &mut m).is_empty());
    let events = session.feed(b"\rAT\r", &mut m);
    assert_eq!(outputs(&events), b"\r\n+CME ERROR: 4\r\n\r\nOK\r\n");
    // Overlong noise: no answer.
    let noise = vec![b'x'; MAX_LINE * 2];
    assert!(session.feed(&noise, &mut m).is_empty());
    assert_eq!(outputs(&session.feed(b"\nAT\n", &mut m)), b"\r\nOK\r\n");
    // An overlong line within one read.
    let mut whole = b"AT".to_vec();
    whole.extend(std::iter::repeat_n(b'E', MAX_LINE));
    whole.push(b'\n');
    assert_eq!(outputs(&session.feed(&whole, &mut m)), b"\r\n+CME ERROR: 4\r\n");
    // Exactly MAX_LINE is taken.
    let mut fits = b"ATE".to_vec();
    fits.extend(std::iter::repeat_n(b'0', MAX_LINE - 3));
    fits.push(b'\r');
    assert_eq!(outputs(&session.feed(&fits, &mut m)), b"\r\nOK\r\n");
}

#[test]
fn session_overlong_pdu() {
    let mut session = Session::new();
    let mut m = play();
    session.feed(b"AT+CMGS=10\r", &mut m);
    assert!(session.feed(&vec![b'0'; MAX_PDU + 1], &mut m).is_empty());
    assert!(session.feed(&[b'0'; 10], &mut m).is_empty());
    let events = session.feed(b"\x1aAT\r", &mut m);
    assert_eq!(outputs(&events), b"\r\n+CMS ERROR: 500\r\n\r\nOK\r\n");
    assert!(m.sent.is_empty());
}

#[test]
fn session_binary_and_invalid_utf8() {
    let mut session = Session::new();
    let mut m = play();
    let events = session.feed(b"AT+CMUT?\xff\xfe\r\0\0AT\r", &mut m);
    // "+CMUT?" is a prefix match, so trailing bytes do not matter; NULs make a noise line.
    assert_eq!(outputs(&events), b"\r\n+CMUT: 0\r\n\r\nOK\r\n");
    let events = session.feed(b"AT+\xff\r", &mut m);
    assert_eq!(outputs(&events), b"\r\n+CME ERROR: 4\r\n");
}
