use fm_engine::DateText;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Globalization::{
    DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx};
use windows::core::PCWSTR;

/// Dates in the short format and time zone set in Windows.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalDates;

impl DateText for LocalDates {
    fn date(&self, modified: i64) -> String {
        if modified <= 0 {
            return String::new();
        }
        local_date(modified).unwrap_or_default()
    }
}

fn local_date(modified: i64) -> Option<String> {
    let filetime = FILETIME {
        dwLowDateTime: modified as u32,
        dwHighDateTime: (modified >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: Every pointer is to a live local; the output is a plain struct.
    unsafe { FileTimeToSystemTime(&filetime, &mut utc) }.ok()?;
    // SAFETY: As above; no time zone given means the current one.
    unsafe { SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local) }.ok()?;

    let mut date = [0; 80];
    // SAFETY: The buffer is valid for its length and null names mean the user's defaults.
    let date_len = unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            DATE_SHORTDATE,
            Some(&local),
            PCWSTR::null(),
            Some(&mut date),
            PCWSTR::null(),
        )
    };
    let mut time = [0; 80];
    // SAFETY: As for the date.
    let time_len = unsafe {
        GetTimeFormatEx(
            PCWSTR::null(),
            TIME_NOSECONDS,
            Some(&local),
            PCWSTR::null(),
            Some(&mut time),
        )
    };
    Some(format!(
        "{} {}",
        text(&date, date_len)?,
        text(&time, time_len)?
    ))
}

/// What a formatting function wrote, given the length it returned with the final null.
fn text(buffer: &[u16], len: i32) -> Option<String> {
    let len = usize::try_from(len).ok()?.checked_sub(1)?;
    Some(String::from_utf16_lossy(buffer.get(..len)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_shows_its_year_and_an_unknown_one_nothing() {
        // 2026-06-15 12:00 UTC, the same year in every time zone.
        let noon = 134_259_984_000_000_000;
        assert!(
            LocalDates.date(noon).contains("26"),
            "{}",
            LocalDates.date(noon)
        );
        assert_eq!(LocalDates.date(0), "");
        assert_eq!(LocalDates.date(-1), "");
    }
}
