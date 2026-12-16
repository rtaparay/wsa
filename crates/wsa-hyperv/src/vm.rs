// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Which compute system is WSA's VM (`FindWsaVm` of `legacy/src/host/Guest.cpp`).
//!
//! The Host Compute Service lists compute system summaries:
//! `{"Id":..., "SystemType":..., "Owner":..., "State":...}`. WSA's VM has no name; its owner is
//! WSA's localized product name ("Windows Subsystem for Android™", "Podsystem Windows dla systemu
//! Android™" ...): "Android" is in every language. Hyper-V Manager's VMs are owned by "VMMS",
//! whatever their name. So WSA's VM is the first entry that
//!
//! 1. has an `Owner` containing "android" (case-insensitive),
//! 2. has `SystemType` exactly `"VirtualMachine"`,
//! 3. has no `State` or `State` exactly `"Running"`, and
//! 4. has an `Id` that is a GUID.

use serde_json::Value;
use wsa_proto::vsock::Guid;

/// The running WSA VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsaVm {
    /// The compute system's id (the `VmId` of its Hyper-V sockets).
    pub id: Guid,
    /// Its owner: WSA's localized product name.
    pub name: String,
}

/// The running WSA VM, if any (Host Compute Service; administrator). `None` also when the
/// service cannot be asked (no rights) or answers something unreadable, as in the C++.
#[must_use]
pub fn find_wsa_vm() -> Option<WsaVm> {
    let text = crate::hcs::compute_systems_json().ok()?;
    if text.is_empty() {
        return None;
    }
    pick_wsa_vm(&text)
}

/// WSA's VM in a compute system list as [`crate::compute_systems_json`] returns it (the rule in
/// the [module docs](self)).
#[must_use]
pub fn pick_wsa_vm(json: &str) -> Option<WsaVm> {
    let value: Value = serde_json::from_str(json).ok()?;
    let systems = value.as_array()?;
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    for system in systems {
        let owner = text(system, "Owner");
        let state = text(system, "State");
        if !owner.to_lowercase().contains("android") || text(system, "SystemType") != "VirtualMachine" {
            continue;
        }
        if !state.is_empty() && state != "Running" {
            continue;
        }
        let Some(id) = parse_guid(&text(system, "Id")) else {
            continue;
        };
        return Some(WsaVm { id, name: owner });
    }
    None
}

/// A GUID in the registry format without braces, `XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX` (any case),
/// as `IIDFromString` takes it inside braces.
#[must_use]
pub fn parse_guid(text: &str) -> Option<Guid> {
    let b = text.as_bytes();
    if b.len() != 36 || [8, 13, 18, 23].iter().any(|&i| b[i] != b'-') {
        return None;
    }
    let hex = |range: std::ops::Range<usize>| -> Option<u64> {
        let part = text.get(range)?;
        if !part.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u64::from_str_radix(part, 16).ok()
    };
    let data1 = u32::try_from(hex(0..8)?).ok()?;
    let data2 = u16::try_from(hex(9..13)?).ok()?;
    let data3 = u16::try_from(hex(14..18)?).ok()?;
    let mut data4 = [0u8; 8];
    for (i, byte) in data4.iter_mut().enumerate() {
        let start = if i < 2 { 19 + 2 * i } else { 24 + 2 * (i - 2) };
        *byte = u8::try_from(hex(start..start + 2)?).ok()?;
    }
    Some(Guid {
        data1,
        data2,
        data3,
        data4,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"[
        {"Id":"11111111-2222-3333-4444-555555555555","SystemType":"VirtualMachine","Name":"Ubuntu","Owner":"VMMS","State":"Running"},
        {"Id":"0d1c2b3a-aaaa-bbbb-cccc-0123456789ab","SystemType":"Container","Owner":"Android stuff","State":"Running"},
        {"Id":"99999999-8888-7777-6666-555555555555","SystemType":"VirtualMachine","Owner":"Windows Subsystem for Android™","State":"Stopped"},
        {"Id":"not-a-guid","SystemType":"VirtualMachine","Owner":"Windows Subsystem for Android™","State":"Running"},
        {"Id":"c0ffee00-1234-5678-9abc-def012345678","SystemType":"VirtualMachine","Owner":"Podsystem Windows dla systemu ANDROID™","State":"Running"},
        {"Id":"aaaaaaaa-1234-5678-9abc-def012345678","SystemType":"VirtualMachine","Owner":"Windows Subsystem for Android™","State":"Running"}
    ]"#;

    #[test]
    fn picks_the_first_running_android_vm() {
        let vm = pick_wsa_vm(LIST).unwrap();
        assert_eq!(vm.id.to_string(), "C0FFEE00-1234-5678-9ABC-DEF012345678");
        assert_eq!(vm.name, "Podsystem Windows dla systemu ANDROID™");
    }

    #[test]
    fn missing_state_counts_as_running() {
        let json = r#"[{"Id":"c0ffee00-1234-5678-9abc-def012345678","SystemType":"VirtualMachine","Owner":"Windows Subsystem for Android"}]"#;
        assert!(pick_wsa_vm(json).is_some());
    }

    #[test]
    fn nothing_found() {
        assert_eq!(pick_wsa_vm("[]"), None);
        assert_eq!(pick_wsa_vm("{}"), None);
        assert_eq!(pick_wsa_vm("not json"), None);
        assert_eq!(
            pick_wsa_vm(
                r#"[{"Owner":"VMMS","SystemType":"VirtualMachine","Id":"c0ffee00-1234-5678-9abc-def012345678"}]"#
            ),
            None
        );
        // Type must match exactly; non-string fields read as empty.
        assert_eq!(
            pick_wsa_vm(
                r#"[{"Owner":"Android","SystemType":"virtualmachine","Id":"c0ffee00-1234-5678-9abc-def012345678"}]"#
            ),
            None
        );
        assert_eq!(
            pick_wsa_vm(r#"[{"Owner":"Android","SystemType":"VirtualMachine","Id":7}]"#),
            None
        );
    }

    #[test]
    fn guid_parsing() {
        let g = parse_guid("57534e46-FACB-11e6-bd58-64006A7986D3").unwrap();
        assert_eq!(g, wsa_proto::vsock::service_guid(0x5753_4E46));
        assert_eq!(parse_guid(&g.to_string()), Some(g));
        for bad in [
            "",
            "{57534E46-FACB-11E6-BD58-64006A7986D3}",
            "57534E46-FACB-11E6-BD58-64006A7986D",
            "57534E46+FACB-11E6-BD58-64006A7986D3",
            "5753 E46-FACB-11E6-BD58-64006A7986D3",
            "+7534E46-FACB-11E6-BD58-64006A7986D3",
            "57534E46-FACB-11E6-BD58-64006A7986DZ",
        ] {
            assert_eq!(parse_guid(bad), None, "{bad}");
        }
    }

    #[test]
    fn find_wsa_vm_without_admin_or_vm_is_graceful() {
        // This machine has no WSA VM and no administrator rights: None, never a panic.
        let _ = find_wsa_vm();
    }
}
