//! Calendar days. Looking up the time zone reads files, so not for the window's
//! thread.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, TimeZone};

/// The calendar day of `time` in `zone`, in days since the start of 1970.
pub fn day_of(time: SystemTime, zone: &impl TimeZone) -> i64 {
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        // Rounded down, to the second that has begun.
        Err(before) => {
            let before = before.duration();
            let whole = i64::try_from(before.as_secs()).unwrap_or(i64::MAX);
            -whole - i64::from(before.subsec_nanos() > 0)
        }
    };
    let local = DateTime::from_timestamp(seconds, 0)
        .map(|time| time.with_timezone(zone).naive_local().and_utc().timestamp());
    local.unwrap_or(seconds).div_euclid(24 * 60 * 60)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::FixedOffset;

    use super::*;

    #[test]
    fn a_day_begins_at_local_midnight() {
        let hour = 60 * 60;
        let east = FixedOffset::east_opt(2 * hour as i32).unwrap();
        let west = FixedOffset::west_opt(5 * hour as i32).unwrap();
        let at = |hours: u64| UNIX_EPOCH + Duration::from_secs(hours * hour);
        assert_eq!((day_of(at(21), &east), day_of(at(22), &east)), (0, 1));
        assert_eq!((day_of(at(28), &west), day_of(at(29), &west)), (0, 1));
        let before = UNIX_EPOCH - Duration::from_millis(1);
        assert_eq!((day_of(before, &west), day_of(before, &east)), (-1, 0));
    }
}
