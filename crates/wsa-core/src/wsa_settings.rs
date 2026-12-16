// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WSA's own settings that WSA-Rust reads and changes: the package's LocalSettings (user folder
//! sharing, WSA's developer mode, the VM's memory, "Subsystem resources" with its startup tasks,
//! "Keep Android running"), and the graphics choices (OpenGL ES 3.1, Vulkan for Android apps).
//! Port of the settings part of `legacy/src/install/Package.{h,cpp}`.
use crate::config::{PACKAGE_FAMILY, SETTINGS_KEY};
use crate::text::{Message, Result};
use std::path::PathBuf;
use windows::Foundation::Collections::IPropertySet;
use windows::Foundation::{IReference, PropertyValue};
use windows::Management::Core::ApplicationDataManager;
use windows_core::{HSTRING, IInspectable, Interface};
use wsa_lang::ids::{
    IDS_CTX_FOLDER_SHARING, IDS_MI_DEV_MODE, IDS_MI_GLES31, IDS_MI_KEEP_RUNNING, IDS_MI_MEMORY, IDS_MI_VULKAN_APPS,
};
use wsa_win::com::ComApartment;
use wsa_win::handle::RegRoot;
use wsa_win::settings::Store;

const USER_FOLDER_SHARING: &str = "UserFolderSharingEnabled"; // WSA Settings' own names
const CUSTOM_SHARED_FOLDER: &str = "CustomSharedUserFolderPath";
const DEVELOPER_MODE: &str = "DeveloperModeEnabled";
const VM_MEMORY: &str = "VMMemoryAllocation";
const LIFE_CYCLE_MODE: &str = "VMLifeCycleMode";
const CONTINUOUS_TASK: &str = "ContinuousVirtualMachine";
const PARTIALLY_RUNNING_TASK: &str = "PartiallyRunningVirtualMachine";
/// The app's own value: "as-needed", "partially-running", "wsa-default".
const KEEP_RUNNING_BEFORE: &str = "KeepRunningBefore";
const WSA_CLIENT_KEY: &str = r"Software\Microsoft\WSA"; // WsaClient's own settings (HKCU)
const VULKAN_DRIVER: &str = "VulkanDriver";
const VULKAN_DRIVER_D3D12: u32 = 2;
/// Read by the release's libGLESv2.dll from [`GRAPHICS_LIBRARY_KEY`].
const GRAPHICS_BACKEND: &str = "GraphicsBackend";
/// The key libGLESv2.dll reads its backend from, under HKCU. It is compiled into the library (the
/// C++ app's settings key, `graphics/patches/angle-chromium-8037-vulkan-d3d11-interop.patch`), so the
/// choice goes there too.
const GRAPHICS_LIBRARY_KEY: &str = r"Software\KVC\WSA-Next";

/// The package's LocalSettings values (`ApplicationDataManager::CreateForPackageFamily`).
pub(crate) fn local_settings() -> windows_core::Result<IPropertySet> {
    ApplicationDataManager::CreateForPackageFamily(&HSTRING::from(PACKAGE_FAMILY))?
        .LocalSettings()?
        .Values()
}

fn lookup<T: windows_core::RuntimeType + 'static>(values: &IPropertySet, name: &str) -> Option<T> {
    let key = HSTRING::from(name);
    if !values.HasKey(&key).ok()? {
        return None;
    }
    let value: IInspectable = values.Lookup(&key).ok()?;
    value.cast::<IReference<T>>().ok()?.Value().ok()
}

fn hr_error(what: u32, e: &windows_core::Error) -> Message {
    Message::error(Message::Id(what), e.code().0 as u32)
}

fn insert(name: &str, value: windows_core::Result<IInspectable>, what: u32) -> Result<()> {
    let _com = ComApartment::mta();
    (|| -> windows_core::Result<()> {
        local_settings()?.Insert(&HSTRING::from(name), &value?)?;
        Ok(())
    })()
    .map_err(|e| hr_error(what, &e))
}

/// WSA's "Share user folders" (`UserFolderSharing`): false when WSA is not installed for this user.
#[must_use]
pub fn user_folder_sharing() -> bool {
    let _com = ComApartment::mta();
    local_settings()
        .ok()
        .and_then(|v| lookup::<bool>(&v, USER_FOLDER_SHARING))
        .unwrap_or(false)
}

/// `SetUserFolderSharing`.
pub fn set_user_folder_sharing(enabled: bool) -> Result<()> {
    insert(
        USER_FOLDER_SHARING,
        PropertyValue::CreateBoolean(enabled),
        IDS_CTX_FOLDER_SHARING,
    )
}

/// The folder WSA shares: the one chosen in WSA Settings, else the user's profile (`SharedUserFolder`).
#[must_use]
pub fn shared_user_folder() -> PathBuf {
    let _com = ComApartment::mta();
    if let Some(custom) = local_settings()
        .ok()
        .and_then(|v| lookup::<HSTRING>(&v, CUSTOM_SHARED_FOLDER))
        && !custom.is_empty()
    {
        return PathBuf::from(custom.to_string_lossy());
    }
    crate::sys::known_folder(&crate::sys::FOLDERID_Profile, 0).unwrap_or_default()
}

/// WSA's "Developer mode" (`Install::DeveloperMode`): adb reaches Android at [`ADB_ADDRESS`].
#[must_use]
pub fn developer_mode() -> bool {
    let _com = ComApartment::mta();
    local_settings()
        .ok()
        .and_then(|v| lookup::<bool>(&v, DEVELOPER_MODE))
        .unwrap_or(false)
}

/// Where adb reaches Android with WSA's developer mode on.
pub const ADB_ADDRESS: &str = "127.0.0.1:58526";

/// `Install::SetDeveloperMode`: read by WSA when Android starts.
pub fn set_developer_mode(enabled: bool) -> Result<()> {
    insert(DEVELOPER_MODE, PropertyValue::CreateBoolean(enabled), IDS_MI_DEV_MODE)
}

/// The VM's memory in bytes, 0 for WSA's own default (`VmMemory`).
#[must_use]
pub fn vm_memory() -> u64 {
    let _com = ComApartment::mta();
    local_settings()
        .ok()
        .and_then(|v| lookup::<u64>(&v, VM_MEMORY))
        .unwrap_or(0)
}

/// `SetVmMemory`: 0 removes the value (WSA's default).
pub fn set_vm_memory(bytes: u64) -> Result<()> {
    if bytes != 0 {
        return insert(VM_MEMORY, PropertyValue::CreateUInt64(bytes), IDS_MI_MEMORY);
    }
    let _com = ComApartment::mta();
    local_settings()
        .and_then(|v| v.Remove(&HSTRING::from(VM_MEMORY)))
        .map_err(|e| hr_error(IDS_MI_MEMORY, &e))
}

/// WSA's "Subsystem resources" (`SubsystemResources`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubsystemResources {
    AsNeeded,
    PartiallyRunning,
    Continuous,
}

/// WsaClient's `VMLifeCycleMode`: 0 Continuous, 1 As needed, 2 Partially running; anything else
/// is a value WsaClient would not know either.
#[must_use]
pub fn resources_of_mode(mode: i32) -> Option<SubsystemResources> {
    match mode {
        0 => Some(SubsystemResources::Continuous),
        1 => Some(SubsystemResources::AsNeeded),
        2 => Some(SubsystemResources::PartiallyRunning),
        _ => None,
    }
}

/// The `VMLifeCycleMode` value of `resources` (`LifeCycleValue`).
#[must_use]
pub fn mode_of_resources(resources: SubsystemResources) -> i32 {
    match resources {
        SubsystemResources::Continuous => 0,
        SubsystemResources::PartiallyRunning => 2,
        SubsystemResources::AsNeeded => 1,
    }
}

fn life_cycle_mode() -> Option<SubsystemResources> {
    let _com = ComApartment::mta();
    let values = local_settings().ok()?;
    let key = HSTRING::from(LIFE_CYCLE_MODE);
    if !values.HasKey(&key).ok()? {
        return None;
    }
    // unbox_value_or<int32_t>(..., -1): a value of another type reads as -1.
    let mode = lookup::<i32>(&values, LIFE_CYCLE_MODE).unwrap_or(-1);
    resources_of_mode(mode)
}

/// The key in which Windows keeps a startup task's state.
fn startup_task_key(task: &str) -> String {
    format!(
        r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData\{PACKAGE_FAMILY}\{task}"
    )
}

fn set_startup_task(task: &str, enabled: bool) -> std::result::Result<(), u32> {
    let store = Store::new(RegRoot::CurrentUser, &startup_task_key(task));
    store
        .write_dword("State", if enabled { 2 } else { 0 })
        .map_err(|e| e.code())?;
    if enabled {
        store.write_dword("UserEnabledStartupOnce", 1).map_err(|e| e.code())?;
    }
    Ok(())
}

/// Which startup task goes off first and which is then set (on or off): a failure in between
/// leaves "As needed", never both on (`SetStartupTasks`).
#[must_use]
pub fn startup_task_steps(resources: SubsystemResources) -> [(&'static str, bool); 2] {
    let continuous = resources == SubsystemResources::Continuous;
    let partially = resources == SubsystemResources::PartiallyRunning;
    [
        (
            if continuous {
                PARTIALLY_RUNNING_TASK
            } else {
                CONTINUOUS_TASK
            },
            false,
        ),
        (
            if continuous {
                CONTINUOUS_TASK
            } else {
                PARTIALLY_RUNNING_TASK
            },
            continuous || partially,
        ),
    ]
}

fn set_startup_tasks(resources: SubsystemResources) -> Result<()> {
    for (task, enabled) in startup_task_steps(resources) {
        set_startup_task(task, enabled).map_err(|code| Message::error(Message::Id(IDS_MI_KEEP_RUNNING), code))?;
    }
    Ok(())
}

fn reset_subsystem_resources() -> Result<()> {
    {
        let _com = ComApartment::mta();
        (|| -> windows_core::Result<()> {
            let values = local_settings()?;
            let key = HSTRING::from(LIFE_CYCLE_MODE);
            if values.HasKey(&key)? {
                values.Remove(&key)?;
            }
            Ok(())
        })()
        .map_err(|e| hr_error(IDS_MI_KEEP_RUNNING, &e))?;
    }
    set_startup_tasks(SubsystemResources::AsNeeded)
}

/// `WsaSubsystemResources`: missing, WsaClient's default, which is never Continuous.
#[must_use]
pub fn wsa_subsystem_resources() -> SubsystemResources {
    life_cycle_mode().unwrap_or(SubsystemResources::AsNeeded)
}

/// `SetWsaSubsystemResources`: the value WsaClient goes by first, then its startup tasks.
pub fn set_wsa_subsystem_resources(resources: SubsystemResources) -> Result<()> {
    insert(
        LIFE_CYCLE_MODE,
        PropertyValue::CreateInt32(mode_of_resources(resources)),
        IDS_MI_KEEP_RUNNING,
    )?;
    set_startup_tasks(resources)
}

/// "Keep Android running in the background" (`KeepAndroidRunning`).
#[must_use]
pub fn keep_android_running() -> bool {
    life_cycle_mode() == Some(SubsystemResources::Continuous)
}

/// What turning "Keep Android running" off puts back (the value remembered when it was turned on).
#[must_use]
pub fn resources_before(remembered: &str) -> Option<SubsystemResources> {
    match remembered {
        "partially-running" => Some(SubsystemResources::PartiallyRunning),
        "as-needed" => Some(SubsystemResources::AsNeeded),
        _ => None, // WsaClient's default
    }
}

/// The value remembered when "Keep Android running" replaces `mode`.
#[must_use]
pub fn remembered_value(mode: Option<SubsystemResources>) -> &'static str {
    match mode {
        None => "wsa-default",
        Some(SubsystemResources::PartiallyRunning) => "partially-running",
        Some(_) => "as-needed",
    }
}

/// `SetKeepAndroidRunning`.
pub fn set_keep_android_running(enabled: bool) -> Result<()> {
    let mode = life_cycle_mode();
    let continuous = mode == Some(SubsystemResources::Continuous);
    let settings = Store::user();
    if enabled {
        if continuous {
            return Ok(());
        }
        let _ = settings.write(KEEP_RUNNING_BEFORE, remembered_value(mode));
        return set_wsa_subsystem_resources(SubsystemResources::Continuous);
    }
    if !continuous {
        return Ok(());
    }
    match resources_before(&settings.read(KEEP_RUNNING_BEFORE, "")) {
        Some(resources) => set_wsa_subsystem_resources(resources),
        None => reset_subsystem_resources(),
    }
}

/// OpenGL ES 3.1 for Android (`Gles31`): `GraphicsBackend` = "vulkan" (any case).
#[must_use]
pub fn gles31() -> bool {
    Store::user().read(GRAPHICS_BACKEND, "").eq_ignore_ascii_case("vulkan")
}

/// `SetGles31`: "vulkan" or "d3d11".
pub fn set_gles31(enabled: bool) -> Result<()> {
    write_backend(
        &Store::new(RegRoot::CurrentUser, SETTINGS_KEY),
        &Store::new(RegRoot::CurrentUser, GRAPHICS_LIBRARY_KEY),
        enabled,
    )
    .map_err(|e| Message::error(Message::Id(IDS_MI_GLES31), e.code()))
}

/// The library's copy first: the app never shows a choice the library did not get. Off writes
/// nothing where there was nothing (Direct3D 11 is the library's default).
fn write_backend(own: &Store, library: &Store, enabled: bool) -> wsa_win::Result<()> {
    let backend = if enabled { "vulkan" } else { "d3d11" };
    if enabled || library.exists(GRAPHICS_BACKEND) {
        library.write(GRAPHICS_BACKEND, backend)?;
    }
    own.write(GRAPHICS_BACKEND, backend)
}

/// Vulkan for Android apps (`VulkanForApps`): WsaClient's `VulkanDriver` is D3D12 (2).
#[must_use]
pub fn vulkan_for_apps() -> bool {
    crate::reg::dword_value(RegRoot::CurrentUser, WSA_CLIENT_KEY, VULKAN_DRIVER) == Some(VULKAN_DRIVER_D3D12)
}

/// `SetVulkanForApps`: off removes WSA's choice (already absent counts as done).
pub fn set_vulkan_for_apps(enabled: bool) -> Result<()> {
    let status = if enabled {
        Store::new(RegRoot::CurrentUser, WSA_CLIENT_KEY)
            .write_dword(VULKAN_DRIVER, VULKAN_DRIVER_D3D12)
            .map_or_else(|e| e.code(), |()| 0)
    } else {
        match crate::reg::delete_key_value(RegRoot::CurrentUser, WSA_CLIENT_KEY, VULKAN_DRIVER) {
            2 => 0, // ERROR_FILE_NOT_FOUND: already WSA's default
            status => status,
        }
    };
    if status != 0 {
        return Err(Message::error(Message::Id(IDS_MI_VULKAN_APPS), status));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_graphics_library_gets_the_backend() {
        let key = format!(r"Software\KVC\WSA-Rust-test-gles-{}", std::process::id());
        let own = Store::new(RegRoot::CurrentUser, &format!(r"{key}\own"));
        let library = Store::new(RegRoot::CurrentUser, &format!(r"{key}\library"));
        write_backend(&own, &library, false).unwrap();
        assert_eq!(own.read(GRAPHICS_BACKEND, ""), "d3d11");
        assert!(!library.exists(GRAPHICS_BACKEND));
        for (enabled, backend) in [(true, "vulkan"), (false, "d3d11")] {
            write_backend(&own, &library, enabled).unwrap();
            assert_eq!(own.read(GRAPHICS_BACKEND, ""), backend);
            assert_eq!(library.read(GRAPHICS_BACKEND, ""), backend);
        }
        own.remove_key();
        library.remove_key();
        Store::new(RegRoot::CurrentUser, &key).remove_key();
    }

    #[test]
    fn life_cycle_values() {
        for r in [
            SubsystemResources::AsNeeded,
            SubsystemResources::PartiallyRunning,
            SubsystemResources::Continuous,
        ] {
            assert_eq!(resources_of_mode(mode_of_resources(r)), Some(r));
        }
        assert_eq!(resources_of_mode(-1), None);
        assert_eq!(resources_of_mode(3), None);
    }

    #[test]
    fn startup_tasks_never_both_on() {
        assert_eq!(
            startup_task_steps(SubsystemResources::Continuous),
            [(PARTIALLY_RUNNING_TASK, false), (CONTINUOUS_TASK, true)]
        );
        assert_eq!(
            startup_task_steps(SubsystemResources::PartiallyRunning),
            [(CONTINUOUS_TASK, false), (PARTIALLY_RUNNING_TASK, true)]
        );
        assert_eq!(
            startup_task_steps(SubsystemResources::AsNeeded),
            [(CONTINUOUS_TASK, false), (PARTIALLY_RUNNING_TASK, false)]
        );
    }

    #[test]
    fn keep_running_remembers_what_it_replaced() {
        assert_eq!(remembered_value(None), "wsa-default");
        assert_eq!(
            remembered_value(Some(SubsystemResources::PartiallyRunning)),
            "partially-running"
        );
        assert_eq!(remembered_value(Some(SubsystemResources::AsNeeded)), "as-needed");
        assert_eq!(
            resources_before("partially-running"),
            Some(SubsystemResources::PartiallyRunning)
        );
        assert_eq!(resources_before("as-needed"), Some(SubsystemResources::AsNeeded));
        assert_eq!(resources_before("wsa-default"), None);
        assert_eq!(resources_before(""), None);
    }
}
