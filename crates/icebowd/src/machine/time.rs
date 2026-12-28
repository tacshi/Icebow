//! Calendar time as the host reads and writes it: RFC 3339 timestamps, in UTC, without a time
//! zone database. Agents' usage limits, their past sessions and the host's own log all use it.

/// This computer's clock, in Unix milliseconds.
pub(crate) fn now_ms() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// Formats Unix seconds as an RFC 3339 UTC timestamp, as host diagnostics are stamped.
pub(crate) fn utc_timestamp(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil_from_days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Parses an RFC 3339 / ISO 8601 UTC or offset timestamp into Unix milliseconds.
pub(crate) fn parse_rfc3339_ms(input: &str) -> Option<u64> {
    let s = input.trim();
    if s.len() < 20 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let minute: i64 = s.get(14..16)?.parse().ok()?;
    let second: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let rest = s.get(19..)?;
    let (frac_ms, tz) = if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_end = after_dot.find(|c: char| !c.is_ascii_digit()).unwrap_or(after_dot.len());
        let digits = &after_dot[..digits_end];
        let mut ms: u64 = 0;
        let mut scale = 100;
        for ch in digits.chars().take(3) {
            ms += (ch as u64 - '0' as u64) * scale;
            scale /= 10;
        }
        (ms as i64, &after_dot[digits_end..])
    } else {
        (0_i64, rest)
    };

    let offset_secs: i64 = if tz == "Z" || tz == "z" {
        0
    } else if tz.len() >= 6 && (tz.starts_with('+') || tz.starts_with('-')) {
        let sign = if tz.starts_with('+') { 1 } else { -1 };
        let off_h: i64 = tz.get(1..3)?.parse().ok()?;
        let off_m: i64 = tz.get(4..6)?.parse().ok()?;
        sign * (off_h * 3600 + off_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs;
    let total_ms = secs.checked_mul(1000)?.checked_add(frac_ms)?;
    u64::try_from(total_ms).ok()
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_timestamp_formats_known_instants() {
        assert_eq!(utc_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_timestamp(1_709_251_199), "2024-02-29T23:59:59Z");
        assert_eq!(utc_timestamp(1_709_251_200), "2024-03-01T00:00:00Z");
        assert_eq!(utc_timestamp(1_796_329_978), "2026-12-03T20:32:58Z");
    }

    #[test]
    fn parses_utc_and_offset_timestamps_to_unix_milliseconds() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(parse_rfc3339_ms("2026-04-11T07:00:00.528743+00:00"), Some(1_775_890_800_528));
        assert_eq!(parse_rfc3339_ms("not a time"), None);
    }

    #[test]
    fn formatting_and_parsing_agree() {
        for secs in [0, 1_709_251_199, 1_796_329_978] {
            assert_eq!(parse_rfc3339_ms(&utc_timestamp(secs)), Some(secs * 1000));
        }
    }
}
