// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The few Windows calls of `legacy/src/app/Cli.cpp` and `legacy/src/support/HostEvents.h` that no
//! crate has: the installed memory, the GPU Android renders on, times in the user's time zone and
//! Ctrl+C. The only module of this executable with `unsafe`.
#![allow(unsafe_code)]

use std::sync::OnceLock;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
    DXGI_GPU_PREFERENCE_MINIMUM_POWER, IDXGIAdapter1, IDXGIDevice, IDXGIFactory6,
};
use windows::core::Interface;
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Globalization::{DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory;
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows_sys::core::BOOL;
use wsa_hyperv::{StopSource, StopToken};
use wsa_win::wide::from_wide_z;

/// The GPU WSA renders Android on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gpu {
    /// DXGI could not be asked.
    Unknown,
    /// No hardware GPU.
    None,
    /// The first hardware adapter in the order WSA asks for, and its driver's version
    /// (`LARGE_INTEGER` of `CheckInterfaceSupport`).
    Adapter { name: String, driver: Option<i64> },
}

/// The first hardware GPU by DXGI's preference order: minimum power, or high performance.
#[must_use]
pub fn first_gpu(minimum_power: bool) -> Gpu {
    let order = if minimum_power {
        DXGI_GPU_PREFERENCE_MINIMUM_POWER
    } else {
        DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE
    };
    // SAFETY: no preconditions; the interface is released when dropped.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory6>() }) else {
        return Gpu::Unknown;
    };
    for i in 0.. {
        // SAFETY: a live factory; an index past the last adapter is an error, which ends the loop.
        let Ok(adapter) = (unsafe { factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, order) }) else {
            break;
        };
        // SAFETY: a live adapter.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        // SAFETY: a live adapter and a static interface id.
        let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok();
        return Gpu::Adapter {
            name: from_wide_z(&desc.Description),
            driver,
        };
    }
    Gpu::None
}

/// The memory modules' size in KB (`GetPhysicallyInstalledSystemMemory`); `None` when the
/// firmware does not say.
#[must_use]
pub fn installed_memory_kb() -> Option<u64> {
    let mut kb = 0u64;
    // SAFETY: `kb` receives the size.
    (unsafe { GetPhysicallyInstalledSystemMemory(&raw mut kb) } != 0).then_some(kb)
}

/// `ms` since 1970 in local time; `None` when Windows cannot convert it.
fn local_time(ms: u64) -> Option<SYSTEMTIME> {
    let ticks = ms.wrapping_mul(10_000).wrapping_add(116_444_736_000_000_000);
    let utc = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut u = SYSTEMTIME::default();
    let mut t = SYSTEMTIME::default();
    // SAFETY: both structures are plain data that outlive the calls; a null time zone is the
    // current one.
    let converted = unsafe {
        FileTimeToSystemTime(&raw const utc, &raw mut u) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &raw const u, &raw mut t) != 0
    };
    converted.then_some(t)
}

/// `LocalTimeText(ms, false)`: `ms` since 1970 in local time, "2027-02-15 14:47"; empty when
/// Windows cannot convert it.
#[must_use]
pub fn local_time_text(ms: u64) -> String {
    local_time(ms).map_or_else(String::new, |t| {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute
        )
    })
}

/// `LocalTimeText(ms, true, with_time)`: the same in the user's short date format, for the window;
/// with the time (no seconds) or the date alone.
#[must_use]
pub fn user_time_text(ms: u64, with_time: bool) -> String {
    let Some(t) = local_time(ms) else { return String::new() };
    let (mut date, mut time) = ([0u16; 80], [0u16; 80]);
    // SAFETY: the user's locale and formats; the buffers hold the units given and Windows ends what
    // it writes with a NUL.
    unsafe {
        GetDateFormatEx(
            std::ptr::null(),
            DATE_SHORTDATE,
            &raw const t,
            std::ptr::null(),
            date.as_mut_ptr(),
            date.len() as i32,
            std::ptr::null(),
        );
        if with_time {
            GetTimeFormatEx(
                std::ptr::null(),
                TIME_NOSECONDS,
                &raw const t,
                std::ptr::null(),
                time.as_mut_ptr(),
                time.len() as i32,
            );
        }
    }
    let text = format!("{} {}", from_wide_z(&date), from_wide_z(&time));
    text.trim_end().to_owned()
}

static CTRL_C: OnceLock<StopSource> = OnceLock::new();

unsafe extern "system" fn on_console_event(_event: u32) -> BOOL {
    if let Some(stop) = CTRL_C.get() {
        stop.request_stop();
    }
    1
}

/// A stop request when the user presses Ctrl+C or closes the console. For the rest of the process:
/// a command that runs until then is its last.
#[must_use]
pub fn stop_on_ctrl_c() -> StopToken {
    let stop = CTRL_C.get_or_init(StopSource::new).token();
    // SAFETY: the handler is a function of this program and only touches a static.
    unsafe { SetConsoleCtrlHandler(Some(on_console_event), 1) };
    stop
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        // Any time zone: the shape, and a whole hour later is one hour further.
        let text = local_time_text(1_802_700_000_000);
        assert_eq!(text.len(), 16, "{text}");
        assert!(text.starts_with("2027-02-1"), "{text}");
        assert_eq!(local_time_text(i64::MAX as u64 / 10_000), "");
        // The user's format: only that there is a date, and that the time comes after it.
        let (date, both) = (
            user_time_text(1_802_700_000_000, false),
            user_time_text(1_802_700_000_000, true),
        );
        assert!(date.contains("27") && both.starts_with(&date) && both.len() > date.len());
        assert_eq!(user_time_text(i64::MAX as u64 / 10_000, true), "");
    }

    #[test]
    fn reads_only() {
        let _ = first_gpu(false);
        assert!(installed_memory_kb().is_none_or(|kb| kb > 1 << 20));
    }
}
