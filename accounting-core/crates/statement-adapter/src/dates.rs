//! ISO dates (`YYYY-MM-DD`) as day numbers, for the gap between statements.

/// Days since 1970-01-01 (proleptic Gregorian), or `None` if not a date.
pub(crate) fn day_number(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// The date for a day number.
pub(crate) fn from_day_number(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The days strictly between `prior_end` and `start`, inclusive bounds, if any.
pub(crate) fn gap(prior_end: &str, start: &str) -> Option<(String, String)> {
    let first = day_number(prior_end)? + 1;
    let last = day_number(start)? - 1;
    (first <= last).then(|| (from_day_number(first), from_day_number(last)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_gap() {
        for date in [
            "1970-01-01",
            "2024-02-29",
            "2026-10-31",
            "2026-12-31",
            "2000-03-01",
        ] {
            assert_eq!(from_day_number(day_number(date).unwrap()), date);
        }
        assert_eq!(day_number("1970-01-02"), Some(1));
        assert_eq!(gap("2026-09-30", "2026-10-01"), None);
        assert_eq!(gap("2026-10-01", "2026-10-01"), None);
        assert_eq!(
            gap("2026-08-31", "2026-10-01"),
            Some(("2026-09-01".to_string(), "2026-09-30".to_string()))
        );
        assert_eq!(
            gap("2026-02-27", "2026-03-02"),
            Some(("2026-02-28".to_string(), "2026-03-01".to_string()))
        );
        assert_eq!(gap("bad", "2026-03-02"), None);
    }
}
