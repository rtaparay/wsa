// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Start with Windows: the logon task "WSA-Rust" of the current user, which starts the host with
//! the highest privileges (`AutostartEnabled`, `SetAutostart` and the session 0 part of `Start` in
//! `legacy/src/host/Host.cpp`). The official WSA-Next's tasks ("WSA-Next", "WSA-Next Bluetooth")
//! are never touched.
//!
//! Faults of the C++ fixed here: a task the user disabled in the Task Scheduler counted as on (the
//! window showed the switch on and an update registered it enabled again); without a user name the
//! task would have started at every user's logon.
#![allow(unsafe_code)]

use crate::control::{BACKGROUND_ARGUMENTS, executable};
use crate::names::AUTOSTART_TASK;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows_core::BSTR;
use windows_sys::Win32::Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible};
use wsa_core::config::PRODUCT;
use wsa_core::{Message, Result};
use wsa_lang::ids::IDS_CTX_BT_TASK;
use wsa_win::com::ComApartment;
use wsa_win::error::{hresult_from_win32, last_error};
use wsa_win::wide::from_wide;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_NONE_MAPPED: u32 = 1332;

fn failed(code: u32) -> Message {
    Message::error(Message::Id(IDS_CTX_BT_TASK), code)
}

fn connect() -> windows_core::Result<ITaskService> {
    let empty = VARIANT::default();
    // SAFETY: COM is usable on this thread (every caller holds a ComApartment); the empty
    // VARIANTs mean this computer and this user.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        service.Connect(&empty, &empty, &empty, &empty)?;
        Ok(service)
    }
}

/// Runs `work` on the Task Scheduler's root folder, with COM on this thread.
fn with_root<T>(work: impl FnOnce(&ITaskFolder) -> windows_core::Result<T>) -> windows_core::Result<T> {
    let _com = ComApartment::mta();
    // The interfaces are released before COM (declared after the apartment, dropped first).
    let service = connect()?;
    // SAFETY: a connected service.
    let root = unsafe { service.GetFolder(&BSTR::from(r"\")) }?;
    work(&root)
}

/// The host starts with Windows: its logon task exists and is enabled.
#[must_use]
pub fn enabled() -> bool {
    with_root(|root| {
        // SAFETY: live interfaces on this thread.
        unsafe { root.GetTask(&BSTR::from(AUTOSTART_TASK))?.Enabled() }
    })
    .is_ok_and(|enabled| enabled.as_bool())
}

/// Registers the logon task for the current user, or removes it.
pub fn set(enable: bool) -> Result<()> {
    if !enable {
        // SAFETY: a live interface on this thread.
        let removed = with_root(|root| unsafe { root.DeleteTask(&BSTR::from(AUTOSTART_TASK), 0) });
        return match removed {
            Err(e) if e.code().0 != hresult_from_win32(ERROR_FILE_NOT_FOUND) => Err(failed(e.code().0 as u32)),
            _ => Ok(()),
        };
    }
    let user = current_user().map_err(failed)?;
    let xml = definition(&user, &executable().to_string_lossy());
    with_root(|root| {
        let empty = VARIANT::default();
        // SAFETY: a live interface on this thread; the strings and VARIANTs outlive the call.
        unsafe {
            root.RegisterTask(
                &BSTR::from(AUTOSTART_TASK),
                &BSTR::from(xml.as_str()),
                TASK_CREATE_OR_UPDATE.0,
                &empty,
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &empty,
            )
        }
        .map(|_| ())
    })
    .map_err(|e| failed(e.code().0 as u32))
}

/// Starts the logon task now; nothing happens without one.
pub(crate) fn run() -> Result<()> {
    with_root(|root| {
        // SAFETY: live interfaces on this thread; no parameters.
        unsafe {
            if let Ok(task) = root.GetTask(&BSTR::from(AUTOSTART_TASK)) {
                let _ = task.Run(&VARIANT::default());
            }
        }
        Ok(())
    })
    .map_err(|e| failed(e.code().0 as u32))
}

/// `DOMAIN\user` of this process.
fn current_user() -> std::result::Result<String, u32> {
    let mut size = 0u32;
    // SAFETY: a size query: no buffer, `size` receives the length with the NUL.
    unsafe { GetUserNameExW(NameSamCompatible, std::ptr::null_mut(), &raw mut size) };
    let mut name = vec![0u16; size as usize + 1];
    size = name.len() as u32;
    // SAFETY: the buffer holds `size` units.
    if unsafe { GetUserNameExW(NameSamCompatible, name.as_mut_ptr(), &raw mut size) } == 0 {
        return Err(last_error());
    }
    name.truncate(size as usize); // without the NUL
    if name.is_empty() {
        return Err(ERROR_NONE_MAPPED);
    }
    Ok(from_wide(&name))
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// The task: at the user's logon, elevated, without limits of time or battery.
fn definition(user: &str, exe: &str) -> String {
    let (user, exe) = (xml_escape(user), xml_escape(exe));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Gives Android in {PRODUCT} this PC's Bluetooth adapter and Windows Hello.</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>"{exe}"</Command><Arguments>{BACKGROUND_ARGUMENTS}</Arguments></Exec></Actions>
</Task>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_xml() {
        assert_eq!(xml_escape(r#"A&B\<c> "d""#), r"A&amp;B\&lt;c&gt; &quot;d&quot;");
    }

    #[test]
    fn the_user_has_a_domain() {
        let user = current_user().unwrap();
        assert!(user.contains('\\') && !user.contains('\0'), "{user}");
    }

    /// The Task Scheduler reads the definition; nothing is registered.
    #[test]
    fn the_definition_is_valid() {
        let _com = ComApartment::mta();
        let service = connect().unwrap();
        let xml = definition(&current_user().unwrap(), r"C:\Program Files\R&D\WSA-Rust.exe");
        // SAFETY: live interfaces on this thread; the action's strings are read from a definition
        // that only exists in memory.
        unsafe {
            let task = service.NewTask(0).unwrap();
            task.SetXmlText(&BSTR::from(xml.as_str())).unwrap();
            let mut read = BSTR::new();
            task.XmlText(&raw mut read).unwrap();
            let read = from_wide(&read);
            assert!(read.contains(r#""C:\Program Files\R&amp;D\WSA-Rust.exe""#), "{read}");
            assert!(read.contains("<RunLevel>HighestAvailable</RunLevel>"));
            assert!(read.contains("host --background"));
        }
    }

    #[test]
    #[ignore = "registers and removes the real logon task WSA-Rust"]
    fn registers_and_removes_the_task() {
        set(true).unwrap();
        assert!(enabled());
        set(false).unwrap();
        assert!(!enabled());
        set(false).unwrap();
    }
}
