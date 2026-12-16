// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Fakes and helpers shared by the integration tests: a backend that records what the
//! controller asks for, a deterministic random source and event decoding.
#![allow(dead_code)]

use std::cell::Cell;

use wsa_bt_stack::Controller;
use wsa_bt_stack::backend::{Backend, ClassicBackend, Clock, LeBackend, SecurityCommand};
use wsa_bt_stack::crypto::{Rng, RngUnavailable};
use wsa_bt_stack::hci::{Event, PacketType};
use wsa_bt_stack::le_link::LinkAddresses;
use wsa_bt_stack::log::Logger;

pub const ADAPTER: u64 = 0x0011_2233_4455;

/// One request of the controller to the platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    StartScan(bool),
    StopScan,
    LeConnect(u16, LinkAddresses),
    LeFrame(u16, u16, Vec<u8>),
    LeEncrypted(u16),
    StartInquiry,
    StopInquiry,
    ClassicConnect(u16, u64),
    ClassicFrame(u16, u16, Vec<u8>),
    Security(u16, SecurityCommand),
    RequestName(u64),
    CloseLink(u16),
}

/// Counts up from a seed: predictable "random" bytes; `fail` makes it unavailable.
#[derive(Debug, Default)]
pub struct CountingRng {
    pub next: u8,
    pub fail: bool,
}

impl Rng for CountingRng {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), RngUnavailable> {
        if self.fail {
            return Err(RngUnavailable);
        }
        for b in out {
            *b = self.next;
            self.next = self.next.wrapping_add(1);
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct FakeBackend {
    pub calls: Vec<Call>,
    pub now: Cell<u64>,
    pub rng: CountingRng,
    pub audio: Vec<u64>,
    pub log: Vec<String>,
}

impl FakeBackend {
    pub fn take_calls(&mut self) -> Vec<Call> {
        core::mem::take(&mut self.calls)
    }
}

impl LeBackend for FakeBackend {
    fn start_scan(&mut self, active: bool) {
        self.calls.push(Call::StartScan(active));
    }
    fn stop_scan(&mut self) {
        self.calls.push(Call::StopScan);
    }
    fn le_connect(&mut self, handle: u16, addresses: LinkAddresses) {
        self.calls.push(Call::LeConnect(handle, addresses));
    }
    fn le_frame(&mut self, handle: u16, cid: u16, payload: Vec<u8>) {
        self.calls.push(Call::LeFrame(handle, cid, payload));
    }
    fn le_encrypted(&mut self, handle: u16) {
        self.calls.push(Call::LeEncrypted(handle));
    }
}

impl ClassicBackend for FakeBackend {
    fn start_inquiry(&mut self) {
        self.calls.push(Call::StartInquiry);
    }
    fn stop_inquiry(&mut self) {
        self.calls.push(Call::StopInquiry);
    }
    fn classic_connect(&mut self, handle: u16, address: u64) {
        self.calls.push(Call::ClassicConnect(handle, address));
    }
    fn classic_frame(&mut self, handle: u16, cid: u16, payload: Vec<u8>) {
        self.calls.push(Call::ClassicFrame(handle, cid, payload));
    }
    fn classic_security(&mut self, handle: u16, command: SecurityCommand) {
        self.calls.push(Call::Security(handle, command));
    }
    fn request_name(&mut self, address: u64) {
        self.calls.push(Call::RequestName(address));
    }
    fn connected_audio_devices(&self) -> Vec<u64> {
        self.audio.clone()
    }
}

impl Clock for FakeBackend {
    fn now_ms(&self) -> u64 {
        self.now.get()
    }
}

impl Rng for FakeBackend {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), RngUnavailable> {
        self.rng.fill(out)
    }
}

impl Logger for FakeBackend {
    fn log(&mut self, line: &str) {
        self.log.push(line.to_owned());
    }
}

impl Backend for FakeBackend {
    fn close_link(&mut self, handle: u16) {
        self.calls.push(Call::CloseLink(handle));
    }
}

pub fn controller() -> Controller<FakeBackend> {
    Controller::new(FakeBackend::default(), ADAPTER)
}

/// A command packet (opcode, length, parameters).
pub fn command(opcode: u16, params: &[u8]) -> Vec<u8> {
    wsa_bt_stack::hci::Command::encode(opcode, params).unwrap()
}

/// The events queued so far as (code, parameters); panics on ACL data.
pub fn events(c: &mut Controller<FakeBackend>) -> Vec<(u8, Vec<u8>)> {
    c.take_output()
        .into_iter()
        .map(|(kind, packet)| {
            assert_eq!(kind, PacketType::Event, "expected only events");
            let e = Event::parse(&packet).expect("well-formed event");
            (e.code, e.params.to_vec())
        })
        .collect()
}

/// Sends a command and returns the events it produced.
pub fn run(c: &mut Controller<FakeBackend>, opcode: u16, params: &[u8]) -> Vec<(u8, Vec<u8>)> {
    c.on_command(&command(opcode, params));
    events(c)
}

/// Sends a command that must produce exactly one successful Command Complete; returns its return
/// parameters after the status.
pub fn complete(c: &mut Controller<FakeBackend>, opcode: u16, params: &[u8]) -> Vec<u8> {
    let events = run(c, opcode, params);
    assert_eq!(events.len(), 1, "one event for 0x{opcode:04X}: {events:02X?}");
    let (code, p) = &events[0];
    assert_eq!(*code, 0x0E, "Command Complete for 0x{opcode:04X}");
    assert_eq!(p[0], 1);
    assert_eq!(u16::from_le_bytes([p[1], p[2]]), opcode);
    assert_eq!(p[3], 0x00, "status of 0x{opcode:04X}");
    p[4..].to_vec()
}

/// The Command Complete parameters (num, opcode, status, ...) of an event list's first event.
pub fn command_complete(opcode: u16, status: u8, rest: &[u8]) -> (u8, Vec<u8>) {
    let mut p = vec![1];
    p.extend_from_slice(&opcode.to_le_bytes());
    p.push(status);
    p.extend_from_slice(rest);
    (0x0E, p)
}

pub fn command_status(opcode: u16, status: u8) -> (u8, Vec<u8>) {
    let mut p = vec![status, 1];
    p.extend_from_slice(&opcode.to_le_bytes());
    (0x0F, p)
}

pub fn le(v: u64, n: usize) -> Vec<u8> {
    v.to_le_bytes()[..n].to_vec()
}
