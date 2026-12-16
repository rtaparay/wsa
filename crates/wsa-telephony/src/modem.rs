// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The PC's modem through the Windows mobile broadband API (mbnapi, plain COM): the card, the
//! network, the signal and SMS in PDU form; and the MMS notices of Windows' SMS router
//! (`Windows.Devices.Sms`). Port of `legacy/src/telephony/Modem.{h,cpp}`. One modem: the first
//! mobile broadband interface. The state shared with the notifications is `shared`'s, the PDU work
//! is [`crate::pdu`]'s.
//!
//! Fixes against the C++ besides those two modules': an SMS whose announced length does not fit
//! mbnapi's one byte is refused (it was cut to its low byte), and a router registration whose
//! handler could not be added is removed again.
#![allow(unsafe_code)]

use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use windows::Devices::Sms::{
    SmsFilterActionType, SmsFilterRule, SmsFilterRules, SmsMessageReceivedTriggerDetails, SmsMessageRegistration,
    SmsMessageType,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::NetworkManagement::MobileBroadband::{
    IMbnInterface, IMbnInterfaceManager, IMbnRegistration, IMbnRegistrationEvents, IMbnRegistrationEvents_Impl,
    IMbnSignal, IMbnSignalEvents, IMbnSignalEvents_Impl, IMbnSms, IMbnSmsEvents, IMbnSmsEvents_Impl, IMbnSmsReadMsgPdu,
    MBN_INTERFACE_CAPS, MBN_MSG_STATUS, MBN_MSG_STATUS_DRAFT, MBN_MSG_STATUS_NEW, MBN_MSG_STATUS_OLD,
    MBN_READY_STATE_INITIALIZED, MBN_SMS_FILTER, MBN_SMS_FLAG, MBN_SMS_FLAG_ALL, MBN_SMS_FLAG_INDEX,
    MBN_SMS_FLAG_MESSAGE_STORE_FULL, MBN_SMS_FLAG_NEW, MBN_SMS_FLAG_NEW_MESSAGE, MBN_SMS_FORMAT, MBN_SMS_FORMAT_PDU,
    MbnInterfaceManager,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, CO_MTA_USAGE_COOKIE, CoCreateInstance, CoDecrementMTAUsage, CoIncrementMTAUsage, IConnectionPoint,
    IConnectionPointContainer, SAFEARRAY,
};
use windows::Win32::System::Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound};
use windows_core::{BSTR, GUID, HRESULT, HSTRING, IUnknown, Interface, Ref, implement};

use wsa_at::ModemState;
use wsa_hyperv::StopToken;
use wsa_win::com::ComApartment;

use crate::Phone;
use crate::pdu::{UtcTime, access_technology, registration, wap_push_pdus};
use crate::shared::{ModemEvents, Shared, StoredMessage, StoredStatus, Wait};

/// A guard: the network answers in seconds (`kSendTimeoutMs`).
const SEND_TIMEOUT: Duration = Duration::from_millis(120_000);
/// The SMS router registration's name (C++ `L"WSA-Next"`): the product's own.
pub const REGISTRATION_ID: &str = wsa_core::config::PRODUCT;
/// `MBN_MESSAGE_INDEX_NONE`: a message that is not in the store.
const INDEX_NONE: u32 = 0;

/// The text of a string the API returned; empty when it returned none.
fn text(value: windows_core::Result<BSTR>) -> String {
    value.map(|v| String::from_utf16_lossy(&v)).unwrap_or_default()
}

/// The elements of a SAFEARRAY of interface pointers (`ForEach`).
///
/// # Safety
/// `array` is null or a valid one-dimensional SAFEARRAY of interface pointers, not changed during
/// the call.
unsafe fn elements(array: *const SAFEARRAY) -> Vec<IUnknown> {
    if array.is_null() {
        return Vec::new();
    }
    // SAFETY: a valid array (the caller's contract); dimension 1 exists.
    let bounds = unsafe { (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1)) };
    let (Ok(low), Ok(high)) = bounds else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for i in low..=high {
        let mut item: Option<IUnknown> = None;
        // SAFETY: the element type is an interface pointer, which `Option<IUnknown>` is in memory;
        // the function stores an owned (AddRef'ed) reference there, released when it is dropped.
        let got = unsafe { SafeArrayGetElement(array, &raw const i, (&raw mut item).cast()) };
        if got.is_ok()
            && let Some(item) = item
        {
            items.push(item);
        }
    }
    items
}

fn stored_status(status: MBN_MSG_STATUS) -> StoredStatus {
    match status {
        MBN_MSG_STATUS_NEW => StoredStatus::Unread,
        MBN_MSG_STATUS_OLD => StoredStatus::Read,
        MBN_MSG_STATUS_DRAFT => StoredStatus::Draft,
        _ => StoredStatus::Sent,
    }
}

/// The PDU messages of a read result (`ForEachPdu`).
///
/// # Safety
/// As [`elements`].
unsafe fn pdu_messages(format: MBN_SMS_FORMAT, messages: *const SAFEARRAY) -> Vec<StoredMessage> {
    if format != MBN_SMS_FORMAT_PDU {
        return Vec::new();
    }
    // SAFETY: the caller's contract.
    let items = unsafe { elements(messages) };
    items
        .into_iter()
        .filter_map(|item| {
            let message: IMbnSmsReadMsgPdu = item.cast().ok()?;
            // SAFETY: property reads of a live interface.
            let (index, pdu, status) = unsafe { (message.Index(), message.PduData(), message.Status()) };
            let pdu = text(pdu);
            (!pdu.is_empty()).then_some(StoredMessage {
                index: index.ok()?,
                status: stored_status(status.unwrap_or(MBN_MSG_STATUS_OLD)),
                pdu,
            })
        })
        .collect()
}

fn read_request(sms: &IMbnSms, flag: MBN_SMS_FLAG, index: u32) -> windows_core::Result<u32> {
    let filter = MBN_SMS_FILTER {
        flag,
        messageIndex: index,
    };
    // SAFETY: a live interface; the filter outlives the call.
    unsafe { sms.SmsRead(&raw const filter, MBN_SMS_FORMAT_PDU) }
}

/// The modem's notifications, on COM's threads.
#[implement(IMbnSmsEvents, IMbnSignalEvents, IMbnRegistrationEvents)]
struct Sink {
    shared: Arc<Shared>,
}

impl Sink {
    fn deliver(&self, messages: Vec<StoredMessage>) {
        for message in messages {
            if message.index == INDEX_NONE {
                if matches!(message.status, StoredStatus::Unread | StoredStatus::Read) {
                    self.shared.add_unstored(&message.pdu).deliver();
                }
            } else {
                self.shared.deliver(message.index, message.status, &message.pdu);
            }
        }
    }
}

impl IMbnSmsEvents_Impl for Sink_Impl {
    fn OnSmsConfigurationChange(&self, _: Ref<IMbnSms>) -> windows_core::Result<()> {
        Ok(())
    }
    fn OnSetSmsConfigurationComplete(&self, _: Ref<IMbnSms>, _: u32, _: HRESULT) -> windows_core::Result<()> {
        Ok(())
    }
    fn OnSmsSendComplete(&self, _: Ref<IMbnSms>, request: u32, status: HRESULT) -> windows_core::Result<()> {
        self.shared.complete_send(request, status.0);
        Ok(())
    }
    fn OnSmsReadComplete(
        &self,
        _: Ref<IMbnSms>,
        format: MBN_SMS_FORMAT,
        messages: *const SAFEARRAY,
        more: VARIANT_BOOL,
        request: u32,
        status: HRESULT,
    ) -> windows_core::Result<()> {
        let messages = if status.is_ok() {
            // SAFETY: the array is COM's argument, an array of message interfaces valid for the call.
            unsafe { pdu_messages(format, messages) }
        } else {
            Vec::new()
        };
        // A store read's messages are collected; any other's are for Android.
        if let Err(messages) = self.shared.read_complete(request, status.0, more.as_bool(), messages) {
            self.deliver(messages);
        }
        Ok(())
    }
    fn OnSmsNewClass0Message(
        &self,
        _: Ref<IMbnSms>,
        format: MBN_SMS_FORMAT,
        messages: *const SAFEARRAY,
    ) -> windows_core::Result<()> {
        // SAFETY: as in OnSmsReadComplete.
        self.deliver(unsafe { pdu_messages(format, messages) });
        Ok(())
    }
    fn OnSmsDeleteComplete(&self, _: Ref<IMbnSms>, _: u32, status: HRESULT) -> windows_core::Result<()> {
        // The message stays in the store and goes to Android again in its next session.
        if status.is_err() {
            log!(
                "modem: a message Android has could not be deleted from the modem (0x{:08X})",
                status.0
            );
        }
        Ok(())
    }
    fn OnSmsStatusChange(&self, sms: Ref<IMbnSms>) -> windows_core::Result<()> {
        let Some(sms) = sms.as_ref() else { return Ok(()) };
        // SAFETY: a live interface, COM's argument.
        let Ok(info) = (unsafe { sms.GetSmsStatus() }) else {
            return Ok(());
        };
        if info.flag & MBN_SMS_FLAG_NEW_MESSAGE.0 as u32 != 0 {
            let _ = read_request(sms, MBN_SMS_FLAG_INDEX, info.messageIndex); // answered by OnSmsReadComplete
        }
        if info.flag & MBN_SMS_FLAG_MESSAGE_STORE_FULL.0 as u32 != 0 {
            log!("modem: the message store is full");
        }
        Ok(())
    }
}

impl IMbnSignalEvents_Impl for Sink_Impl {
    fn OnSignalStateChange(&self, _: Ref<IMbnSignal>) -> windows_core::Result<()> {
        self.shared.changed();
        Ok(())
    }
}

impl IMbnRegistrationEvents_Impl for Sink_Impl {
    fn OnRegisterModeAvailable(&self, _: Ref<IMbnRegistration>) -> windows_core::Result<()> {
        Ok(())
    }
    fn OnRegisterStateChange(&self, _: Ref<IMbnRegistration>) -> windows_core::Result<()> {
        self.shared.changed();
        Ok(())
    }
    fn OnPacketServiceStateChange(&self, _: Ref<IMbnRegistration>) -> windows_core::Result<()> {
        self.shared.changed();
        Ok(())
    }
    fn OnSetRegisterModeComplete(&self, _: Ref<IMbnRegistration>, _: u32, _: HRESULT) -> windows_core::Result<()> {
        Ok(())
    }
}

/// The subscriptions of [`Phone::start`]: each connection point and its cookie.
#[derive(Default)]
struct Advised {
    started: bool,
    points: Vec<(IConnectionPoint, u32)>,
}

/// Windows' SMS router registration and its event's token.
struct Router {
    registration: SmsMessageRegistration,
    token: i64,
}

struct Interfaces {
    manager: IMbnInterfaceManager,
    modem: IMbnInterface,
    registration: Option<IMbnRegistration>,
    signal: Option<IMbnSignal>,
    sms: IMbnSms,
    advised: Mutex<Advised>,
    router: Mutex<Option<Router>>,
}

// SAFETY: the interfaces belong to the multithreaded apartment (`Modem::open` makes them there, and
// `Modem` keeps that apartment alive), whose threads may all use them at the same time. `Modem`
// reaches them only through `Modem::with` and its Drop, both on a thread of that apartment.
unsafe impl Send for Interfaces {}
// SAFETY: as above.
unsafe impl Sync for Interfaces {}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Interfaces {
    fn advise(&self, sink: &IUnknown, iid: &GUID) -> Option<(IConnectionPoint, u32)> {
        let container: IConnectionPointContainer = self.manager.cast().ok()?;
        // SAFETY: live interfaces and a valid IID; the point asks the sink for its interface and
        // holds a reference to it until Unadvise.
        unsafe {
            let point = container.FindConnectionPoint(iid).ok()?;
            let cookie = point.Advise(sink).ok()?;
            Some((point, cookie))
        }
    }

    fn unadvise(&self) {
        // No lock across the calls: an event may be running.
        let points = std::mem::take(&mut *lock(&self.advised)).points;
        for (point, cookie) in points {
            // SAFETY: the cookie is this point's, used once.
            let _ = unsafe { point.Unadvise(cookie) };
        }
    }

    fn state(&self) -> ModemState {
        let mut s = ModemState::default();
        // SAFETY: calls on live interfaces; the structure outlives its call, and the strings put in
        // it belong to the caller, which frees each once (into_inner, then the drop).
        unsafe {
            s.sim_ready = self.modem.GetReadyState() == Ok(MBN_READY_STATE_INITIALIZED);
            let mut caps = MBN_INTERFACE_CAPS::default();
            if self.modem.GetInterfaceCapability(&raw mut caps).is_ok() {
                s.imei = String::from_utf16_lossy(&caps.deviceID);
                for owned in [
                    caps.customDataClass,
                    caps.customBandClass,
                    caps.deviceID,
                    caps.manufacturer,
                    caps.model,
                    caps.firmwareInfo,
                ] {
                    drop(ManuallyDrop::into_inner(owned));
                }
            }
            if s.sim_ready
                && let Ok(subscriber) = self.modem.GetSubscriberInformation()
            {
                s.imsi = text(subscriber.SubscriberID());
                s.iccid = text(subscriber.SimIccID());
            }
            if let Some(network) = &self.registration {
                if let Ok(state) = network.GetRegisterState() {
                    s.registration = registration(state.0);
                }
                s.operator_id = text(network.GetProviderID());
                s.operator_name = text(network.GetProviderName());
                if let Ok(class) = network.GetCurrentDataClass() {
                    s.access_technology = access_technology(class);
                }
            }
            if let Some(signal) = &self.signal
                && let Ok(strength @ 0..=31) = signal.GetSignalStrength()
            {
                s.rssi = strength as i32;
            }
            if let Ok(configuration) = self.sms.GetSmsConfiguration() {
                s.smsc = text(configuration.ServiceCenterAddress());
            }
        }
        s
    }
}

/// The PC's modem: its first mobile broadband interface. Usable from any thread that is in the
/// multithreaded apartment or in none; on a single-threaded apartment's thread it answers as a
/// modem that is off.
pub struct Modem {
    interfaces: ManuallyDrop<Interfaces>,
    shared: Arc<Shared>,
    mta: MtaUsage,
}

impl std::fmt::Debug for Modem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Modem").finish_non_exhaustive()
    }
}

/// Keeps the process's multithreaded apartment alive between the threads that use the modem.
struct MtaUsage(CO_MTA_USAGE_COOKIE);

// SAFETY: an opaque value that only Drop passes back to CoDecrementMTAUsage, on any thread.
unsafe impl Send for MtaUsage {}
// SAFETY: as above; nothing reads it through a shared reference.
unsafe impl Sync for MtaUsage {}

impl MtaUsage {
    fn new() -> Option<Self> {
        // SAFETY: no preconditions; given back once, in Drop.
        unsafe { CoIncrementMTAUsage() }.ok().map(Self)
    }
}

impl Drop for MtaUsage {
    fn drop(&mut self) {
        // SAFETY: the cookie of this object's own CoIncrementMTAUsage, given back once.
        let _ = unsafe { CoDecrementMTAUsage(self.0) };
    }
}

/// This thread in the multithreaded apartment while the guard lives; `None` on a single-threaded
/// apartment's thread.
fn multithreaded() -> Option<ComApartment> {
    let com = ComApartment::mta();
    com.initialized_here().then_some(com)
}

impl Modem {
    /// The first mobile broadband interface of this PC; `None` without one, or without SMS (a modem
    /// that gives Android nothing to use).
    #[must_use]
    pub fn open() -> Option<Self> {
        let _com = multithreaded()?;
        let mta = MtaUsage::new()?;
        // SAFETY: documented calls; every interface is made in, and stays in, the multithreaded
        // apartment this thread is in. The array belongs to the caller and is destroyed once, after
        // its elements were referenced.
        let (manager, found) = unsafe {
            let manager: IMbnInterfaceManager = CoCreateInstance(&MbnInterfaceManager, None, CLSCTX_ALL).ok()?;
            let array = manager.GetInterfaces().ok()?;
            let found = elements(array);
            if !array.is_null() {
                let _ = SafeArrayDestroy(array);
            }
            (manager, found)
        };
        let modem: IMbnInterface = found.iter().find_map(|item| item.cast().ok())?;
        let interfaces = Interfaces {
            registration: modem.cast().ok(),
            signal: modem.cast().ok(),
            sms: modem.cast().ok()?,
            advised: Mutex::default(),
            router: Mutex::default(),
            manager,
            modem,
        };
        Some(Self {
            interfaces: ManuallyDrop::new(interfaces),
            shared: Arc::default(),
            mta,
        })
    }

    /// Runs `f` on the interfaces, in their apartment; `None` on a single-threaded apartment's
    /// thread.
    fn with<R>(&self, f: impl FnOnce(&Interfaces) -> R) -> Option<R> {
        let _com = multithreaded()?;
        Some(f(&self.interfaces))
    }

    /// MMS notices (WAP push) from Windows' SMS router, which takes them out of the modem's store
    /// as they arrive: kept for Android as SMS-DELIVER PDUs (`message` events, indexes the store
    /// never uses) until it acknowledges them; kept in memory only. For the bridge, once.
    pub fn receive_routed_notices(&self) {
        if let Some(Err(e)) = self.with(|m| self.register_router(m)) {
            log!(
                "modem: Windows' SMS router gives no MMS notices (0x{:08X}): only those read from the modem first \
                 reach Android",
                e.code().0
            );
        }
    }

    fn register_router(&self, m: &Interfaces) -> windows_core::Result<()> {
        // A registration outlives the process that made it: an earlier host's is replaced.
        for old in SmsMessageRegistration::AllRegistrations()? {
            if old.Id()? == REGISTRATION_ID {
                old.Unregister()?;
            }
        }
        // Peek: the router goes on as before for everyone else.
        let rules = SmsFilterRules::CreateFilterRules(SmsFilterActionType::Peek)?;
        rules
            .Rules()?
            .Append(&SmsFilterRule::CreateFilterRule(SmsMessageType::Wap)?)?;
        let registration = SmsMessageRegistration::Register(&HSTRING::from(REGISTRATION_ID), &rules)?;
        let shared = Arc::clone(&self.shared);
        let handler =
            TypedEventHandler::<SmsMessageRegistration, SmsMessageReceivedTriggerDetails>::new(move |_, details| {
                if let Some(details) = details.as_ref()
                    && let Err(e) = on_routed(&shared, details)
                {
                    log!(
                        "modem: an MMS notice from Windows' SMS router could not be read (0x{:08X})",
                        e.code().0
                    );
                }
                Ok(())
            });
        match registration.MessageReceived(&handler) {
            Ok(token) => {
                *lock(&m.router) = Some(Router { registration, token });
                Ok(())
            }
            Err(e) => {
                let _ = registration.Unregister(); // nobody listens to it
                Err(e)
            }
        }
    }

    fn stop_in(&self, m: &Interfaces) {
        m.unadvise();
        self.shared.stop();
    }
}

/// An MMS notice from Windows' SMS router: kept as PDUs for Android until it acknowledges them,
/// given at once to a session that runs (`OnRouted`).
fn on_routed(shared: &Shared, details: &SmsMessageReceivedTriggerDetails) -> windows_core::Result<()> {
    if details.MessageType()? != SmsMessageType::Wap {
        return Ok(());
    }
    let wap = details.WapMessage()?;
    let buffer = wap.BinaryBody()?;
    let mut body = vec![0u8; buffer.Length()? as usize];
    if !body.is_empty() {
        DataReader::FromBuffer(&buffer)?.ReadBytes(&mut body)?;
    }
    let time = UtcTime::from_file_time(wap.Timestamp()?.universal_time).unwrap_or_else(UtcTime::now);
    let from = wap.From()?.to_string_lossy();
    let content_type = wap.ContentType()?.to_string_lossy();
    let (parts, listening, due) =
        shared.add_routed(|reference| wap_push_pdus(&from, &time, &content_type, &body, reference));
    log!(
        "modem: an MMS notice from Windows' SMS router ({} octets, {parts} part{}){}",
        body.len(),
        if parts == 1 { "" } else { "s" },
        if listening { "" } else { " - kept until Android starts" }
    );
    due.deliver();
    Ok(())
}

impl Phone for Modem {
    fn state(&self) -> ModemState {
        self.with(Interfaces::state).unwrap_or_default()
    }

    fn send(&self, pdu_hex: &str, length: u32, stop: &StopToken) -> bool {
        let Ok(size) = u8::try_from(length) else {
            log!("modem: an SMS of {length} octets is not one a modem can send");
            return false;
        };
        let pdu = HSTRING::from(pdu_hex);
        let sent = self.with(|m| {
            // SAFETY: a live interface; the text (with its NUL) outlives the call.
            self.shared.register_send(|| unsafe { m.sms.SmsSendPdu(&pdu, size) })
        });
        let request = match sent {
            Some(Ok(request)) => request,
            Some(Err(e)) => {
                log!("modem: sending an SMS failed at once (0x{:08X})", e.code().0);
                return false;
            }
            None => return false,
        };
        match self.shared.wait_send(request, SEND_TIMEOUT, stop) {
            Wait::Done(status) if status >= 0 => true,
            Wait::Done(status) => {
                log!("modem: the SMS was not sent (0x{status:08X})");
                false
            }
            Wait::TimedOut => {
                log!("modem: no answer to an SMS within {} s", SEND_TIMEOUT.as_secs());
                false
            }
            Wait::Stopped => {
                log!("modem: Android's session ended before the modem answered an SMS");
                false
            }
        }
    }

    fn start(&self, events: ModemEvents) {
        self.with(|m| {
            self.stop_in(m); // a session that was not stopped
            self.shared.start(events);
            let sink: IUnknown = Sink {
                shared: Arc::clone(&self.shared),
            }
            .into();
            let points = [IMbnSmsEvents::IID, IMbnSignalEvents::IID, IMbnRegistrationEvents::IID]
                .iter()
                .filter_map(|iid| m.advise(&sink, iid))
                .collect();
            *lock(&m.advised) = Advised { started: true, points };
        });
    }

    fn stop(&self) {
        if self.with(|m| self.stop_in(m)).is_none() {
            self.shared.stop();
        }
    }

    fn read_received(&self) {
        // Every received message, read or not: Windows marks a message read as it arrives when no
        // session takes it (seen: a message that came while the host was off was "read" right
        // away). The bridge deletes what Android acknowledges, so what stays in the store is not in
        // Android. Answered by OnSmsReadComplete.
        if let Some(Err(e)) = self.with(|m| read_request(&m.sms, MBN_SMS_FLAG_ALL, 0)) {
            log!("modem: reading the message store failed at once (0x{:08X})", e.code().0);
        }
        // And the MMS notices Windows' SMS router handed over meanwhile.
        self.shared.take_due_routed().deliver();
    }

    fn delete(&self, index: u32) {
        if self.shared.delete_routed(index) {
            return; // kept in memory, not in the store: Android has it
        }
        self.with(|m| {
            let filter = MBN_SMS_FILTER {
                flag: MBN_SMS_FLAG_INDEX,
                messageIndex: index,
            };
            // SAFETY: a live interface; the filter outlives the call.
            let _ = unsafe { m.sms.SmsDelete(&raw const filter) };
        });
        self.shared.forget_delivered(index);
    }

    fn release(&self, index: u32) {
        self.shared.release(index);
    }

    fn read_store(&self, unread_only: bool, timeout: Duration) -> Option<Vec<StoredMessage>> {
        let flag = if unread_only {
            MBN_SMS_FLAG_NEW
        } else {
            MBN_SMS_FLAG_ALL
        };
        let request = self.with(|m| {
            // The answer comes through the notifications: start first.
            let started = lock(&m.advised).started;
            started.then(|| self.shared.register_read(|| read_request(&m.sms, flag, 0)))
        })??;
        let request = match request {
            Ok(request) => request,
            Err(e) => {
                log!("modem: reading the message store failed at once (0x{:08X})", e.code().0);
                return None;
            }
        };
        match self.shared.wait_read(request, timeout) {
            Wait::Done(Ok(messages)) => Some(messages),
            Wait::Done(Err(status)) => {
                log!("modem: reading the message store failed (0x{status:08X})");
                None
            }
            Wait::TimedOut | Wait::Stopped => {
                log!("modem: the message store did not answer within {} s", timeout.as_secs());
                None
            }
        }
    }
}

impl Drop for Modem {
    fn drop(&mut self) {
        // SAFETY: taken once, here; nothing uses the field afterwards.
        let interfaces = unsafe { ManuallyDrop::take(&mut self.interfaces) };
        let end = move || {
            interfaces.unadvise();
            if let Some(router) = lock(&interfaces.router).take() {
                let _ = router.registration.RemoveMessageReceived(router.token);
                let _ = router.registration.Unregister();
            }
            drop(interfaces);
        };
        // The interfaces are released in their apartment, which `mta` keeps until after this.
        if let Some(_com) = multithreaded() {
            end();
        } else {
            std::thread::scope(|s| {
                s.spawn(move || {
                    let _com = ComApartment::mta();
                    end();
                });
            });
        }
        self.shared.stop();
        let _ = &self.mta;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses() {
        assert_eq!(stored_status(MBN_MSG_STATUS_NEW), StoredStatus::Unread);
        assert_eq!(stored_status(MBN_MSG_STATUS_OLD), StoredStatus::Read);
        assert_eq!(stored_status(MBN_MSG_STATUS_DRAFT), StoredStatus::Draft);
        assert_eq!(stored_status(MBN_MSG_STATUS(3)), StoredStatus::Sent);
        assert_eq!(stored_status(MBN_MSG_STATUS(9)), StoredStatus::Sent);
    }

    #[test]
    fn the_sink_answers_for_its_three_interfaces_and_notifies() {
        let shared = Arc::new(Shared::default());
        let changes = Arc::new(Mutex::new(0));
        let count = Arc::clone(&changes);
        shared.start(ModemEvents::new().on_changed(move || *count.lock().unwrap() += 1));
        let sink: IUnknown = Sink {
            shared: Arc::clone(&shared),
        }
        .into();
        let sms: IMbnSmsEvents = sink.cast().unwrap();
        let signal: IMbnSignalEvents = sink.cast().unwrap();
        let network: IMbnRegistrationEvents = sink.cast().unwrap();
        let request = shared.register_send(|| Ok::<_, ()>(5)).unwrap();
        let read = shared.register_read(|| Ok::<_, ()>(6)).unwrap();
        let none = std::ptr::null();
        // SAFETY: our own sink, given null interfaces and arrays, which it accepts.
        unsafe {
            signal.OnSignalStateChange(None).unwrap();
            network.OnRegisterStateChange(None).unwrap();
            network.OnPacketServiceStateChange(None).unwrap();
            network.OnRegisterModeAvailable(None).unwrap();
            sms.OnSmsStatusChange(None).unwrap();
            sms.OnSmsSendComplete(None, 5, HRESULT(-3)).unwrap();
            sms.OnSmsReadComplete(None, MBN_SMS_FORMAT_PDU, none, VARIANT_BOOL(0), 6, HRESULT(0))
                .unwrap();
            sms.OnSmsNewClass0Message(None, MBN_SMS_FORMAT_PDU, none).unwrap();
        }
        assert_eq!(*changes.lock().unwrap(), 3);
        let never = StopToken::never();
        assert_eq!(
            shared.wait_send(request, Duration::from_secs(1), &never),
            Wait::Done(-3)
        );
        assert_eq!(shared.wait_read(read, Duration::from_secs(1)), Wait::Done(Ok(vec![])));
    }

    #[test]
    #[ignore = "opens this PC's real modem and reads its state and message store"]
    fn real_modem_report() {
        crate::report::check(&mut |line| println!("{line}"));
    }
}
