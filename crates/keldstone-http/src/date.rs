//! Allocation-free IMF-fixdate formatting for the Date response field.

use std::cell::Cell;
use std::time::{SystemTime, UNIX_EPOCH};

const WEEKDAYS: [&[u8; 3]; 7] = [b"Sun", b"Mon", b"Tue", b"Wed", b"Thu", b"Fri", b"Sat"];
const MONTHS: [&[u8; 3]; 12] = [
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
];

/// Format `SystemTime` as an IMF-fixdate, for example
/// `Sun, 06 Nov 1994 08:49:37 GMT`.
///
/// Formatting is cached per worker thread at one-second granularity. The
/// common keep-alive response path therefore reuses the previous formatted
/// date instead of recomputing calendar fields for every response.
pub(crate) fn format_http_date(time: SystemTime) -> [u8; 29] {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);

    thread_local! {
        static CACHE: Cell<(u64, [u8; 29])> = const { Cell::new((u64::MAX, [0; 29])) };
    }

    CACHE.with(|cache| {
        let cached = cache.get();
        if cached.0 == seconds {
            return cached.1;
        }
        let formatted = format_unix_seconds(seconds);
        cache.set((seconds, formatted));
        formatted
    })
}

pub(crate) fn format_unix_seconds(seconds: u64) -> [u8; 29] {
    let days = seconds / 86_400;
    let seconds_of_day = seconds % 86_400;
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;

    // 1970-01-01 was a Thursday, with Sunday at index 0.
    let weekday = ((days + 4) % 7) as usize;
    let (year, month, day) = civil_from_days(days as i64);

    let mut out = [0u8; 29];
    out[0..3].copy_from_slice(WEEKDAYS[weekday]);
    out[3..5].copy_from_slice(b", ");
    write_two(&mut out[5..7], day);
    out[7] = b' ';
    out[8..11].copy_from_slice(MONTHS[(month as usize).saturating_sub(1)]);
    out[11] = b' ';
    write_four(&mut out[12..16], year.clamp(0, 9999) as u32);
    out[16] = b' ';
    write_two(&mut out[17..19], hour as u32);
    out[19] = b':';
    write_two(&mut out[20..22], minute as u32);
    out[22] = b':';
    write_two(&mut out[23..25], second as u32);
    out[25..29].copy_from_slice(b" GMT");
    out
}

fn write_two(out: &mut [u8], value: u32) {
    out[0] = b'0' + (value / 10 % 10) as u8;
    out[1] = b'0' + (value % 10) as u8;
}

fn write_four(out: &mut [u8], value: u32) {
    out[0] = b'0' + (value / 1000 % 10) as u8;
    out[1] = b'0' + (value / 100 % 10) as u8;
    out[2] = b'0' + (value / 10 % 10) as u8;
    out[3] = b'0' + (value % 10) as u8;
}

/// Convert days since 1970-01-01 into a proleptic Gregorian (year, month, day).
///
/// This is the civil-from-days algorithm from Howard Hinnant's date algorithms.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };

    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::{civil_from_days, format_unix_seconds};

    #[test]
    fn epoch_and_rfc_example_dates() {
        assert_eq!(&format_unix_seconds(0), b"Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(
            &format_unix_seconds(784_111_777),
            b"Sun, 06 Nov 1994 08:49:37 GMT"
        );
    }

    #[test]
    fn leap_days_are_formatted_correctly() {
        assert_eq!(
            &format_unix_seconds(1_709_164_800),
            b"Thu, 29 Feb 2024 00:00:00 GMT"
        );
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }
}
