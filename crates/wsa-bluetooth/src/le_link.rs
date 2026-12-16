// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The worker of one LE link: the thread, queue and lifetime of `LeLink::Impl`
//! (`legacy/src/bluetooth/LeLink.cpp`: `Connect`, `Run`, `OnSessionClosed`, `Shutdown`) around
//! `wsa_bt_stack`'s [`LeLinkCore`]. The device itself is `platform::LeConnection`.
//!
//! Requests are handled in order (ATT allows one outstanding request). The C++ handed values the
//! device sent to Android from the WinRT thread they came on; here they pass through the worker,
//! so they keep their order and follow the answer to the write that enabled them.

use std::sync::Arc;

use wsa_bt_stack::gatt::GattDatabase;
use wsa_bt_stack::le_link::{LeLinkCore, LinkAddresses};
use wsa_bt_stack::{ConnectResult, Transport};
use wsa_core::hooks::log;
use wsa_hyperv::StopToken;

use crate::mailbox::Mailbox;
use crate::platform::{LeConnection, LeEvents};
use crate::session::{LinkId, Shared, SystemRng};

/// "Connection timeout": why a link ended on the device's side.
const CONNECTION_TIMEOUT: u8 = 0x08;

/// Work for the link's thread.
pub(crate) enum LeItem {
    /// An L2CAP frame from Android.
    Frame(u16, Vec<u8>),
    /// Android has encrypted the link.
    Encrypted,
    /// A value the device sent, by its value handle.
    Value(u16, Vec<u8>),
}

/// Connects to the device, reports the outcome and serves the link until the controller closes it.
pub(crate) fn run(
    shared: &Arc<Shared>,
    link: LinkId,
    addresses: LinkAddresses,
    mailbox: &Arc<Mailbox<LeItem>>,
    stop: &StopToken,
) {
    let peer = addresses.peer;
    let events = LeEvents {
        value: {
            let mailbox = Arc::clone(mailbox);
            Arc::new(move |(handle, value)| {
                mailbox.push(LeItem::Value(handle, value));
            })
        },
        closed: {
            let shared = Arc::downgrade(shared);
            Arc::new(move |()| {
                if let Some(shared) = shared.upgrade() {
                    shared.with_link(link, |c| {
                        log(&format!("gatt {peer:012X}: the device disconnected"));
                        c.on_link_closed(link.handle, CONNECTION_TIMEOUT);
                    });
                }
            })
        },
    };
    let LeConnection { services, mut device } = match shared.platform.connect_le(&addresses, events, stop) {
        Ok(connection) => connection,
        Err(status) => return shared.connect_failed(link, Transport::Le, status),
    };
    let database = GattDatabase::from_snapshot(services);
    log(&format!(
        "gatt {peer:012X}: {} services, {} characteristics, {} attributes",
        database.services.len(),
        database.characteristic_count(),
        database.attributes.len()
    ));
    let mut core = LeLinkCore::new(addresses, database);
    shared.with_link(link, |c| {
        c.on_le_connect_result(link.handle, ConnectResult::Connected);
    });
    while let Some(item) = mailbox.pop() {
        match item {
            LeItem::Frame(cid, payload) => core.on_frame(cid, &payload, &mut *device, &mut SystemRng),
            LeItem::Encrypted => core.on_encrypted(&mut *device, &mut SystemRng),
            LeItem::Value(handle, value) => core.on_value_changed(handle, &value, &mut *device),
        }
        let output = core.take_output();
        if !output.is_empty() {
            shared.with_link(link, |c| {
                for (cid, payload) in &output {
                    c.send_l2cap(Transport::Le, link.handle, *cid, payload);
                }
            });
        }
    }
    core.close(&mut *device);
}
