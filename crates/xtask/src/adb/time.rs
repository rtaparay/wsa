// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The local time, as the dated folders and `play-apps.json` write it.

use crate::error::{Result, fail};
use std::time::{SystemTime, UNIX_EPOCH};

/// A moment and how far the local clock is from UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    /// Seconds since 1970, UTC.
    pub seconds: i64,
    /// What is left, in units of 100 ns (the precision .NET prints).
    pub ticks: u32,
    pub offset_minutes: i32,
}

impl LocalTime {
    pub fn now() -> Result<Self> {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| fail("the clock is set before 1970"))?;
        Ok(Self {
            seconds: since.as_secs() as i64,
            ticks: since.subsec_nanos() / 100,
            offset_minutes: offset()?,
        })
    }

    /// Year, month, day, hour, minute, second on the local clock.
    fn fields(&self) -> (i64, i64, i64, i64, i64, i64) {
        let local = self.seconds + i64::from(self.offset_minutes) * 60;
        let (days, second) = (local.div_euclid(86_400), local.rem_euclid(86_400));
        // Days to a date, counting years from March so that the leap day comes last.
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let day_of_era = z.rem_euclid(146_097);
        let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * shifted + 2) / 5 + 1;
        let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        (year, month, day, second / 3600, second / 60 % 60, second % 60)
    }

    /// `yyyyMMdd-HHmmss`
    pub fn stamp(&self) -> String {
        let (year, month, day, hour, minute, second) = self.fields();
        format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
    }

    /// `yyyyMMdd-HHmm`
    pub fn short_stamp(&self) -> String {
        let mut stamp = self.stamp();
        stamp.truncate(13);
        stamp
    }

    /// ISO 8601 with the offset, as .NET's round-trip format "o".
    pub fn iso(&self) -> String {
        let (year, month, day, hour, minute, second) = self.fields();
        let sign = if self.offset_minutes < 0 { '-' } else { '+' };
        let offset = self.offset_minutes.abs();
        format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:07}{sign}{:02}:{:02}",
            self.ticks,
            offset / 60,
            offset % 60
        )
    }
}

/// Minutes the local clock is ahead of UTC. The standard library does not know it; Windows tells it
/// over WMI ("20261215101530.123000-300").
#[cfg(windows)]
fn offset() -> Result<i32> {
    let ask = || -> wsa_win::Result<String> {
        let service = wsa_win::wmi::Service::connect(r"ROOT\CIMV2")?;
        let systems = service.query("SELECT LocalDateTime FROM Win32_OperatingSystem")?;
        Ok(systems
            .first()
            .map(|s| s.get_string("LocalDateTime"))
            .unwrap_or_default())
    };
    let text = ask().map_err(|e| fail(format!("the local time: {e}")))?;
    text.get(21..)
        .and_then(|minutes| minutes.parse().ok())
        .ok_or_else(|| fail(format!("the local time is not understood: {text}")))
}

/// Minutes the local clock is ahead of UTC, as `date` says ("+0530").
#[cfg(not(windows))]
fn offset() -> Result<i32> {
    let text = crate::tools::Tools::default().run("date", &["+%z"])?;
    let number: i32 = text
        .trim()
        .parse()
        .map_err(|_| fail(format!("the local time is not understood: {text}")))?;
    Ok(number / 100 * 60 + number % 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_dates() {
        let time = |seconds, ticks, offset_minutes| LocalTime {
            seconds,
            ticks,
            offset_minutes,
        };
        let t = time(1_797_351_369, 1_775_237, -300);
        assert_eq!(t.iso(), "2026-12-15T11:16:09.1775237-05:00");
        assert_eq!(t.stamp(), "20261215-111609");
        assert_eq!(t.short_stamp(), "20261215-1116");
        assert_eq!(time(951_782_400, 0, 0).iso(), "2000-02-29T00:00:00.0000000+00:00");
        assert_eq!(time(951_868_799, 5, 330).iso(), "2000-03-01T05:29:59.0000005+05:30");
        assert_eq!(time(0, 0, -1).stamp(), "19691231-235900");
    }

    #[test]
    fn asks_the_system() {
        let now = LocalTime::now().unwrap();
        assert!(now.offset_minutes.abs() <= 14 * 60, "{now:?}");
    }
}
