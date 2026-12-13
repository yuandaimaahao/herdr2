use std::time::{SystemTime, UNIX_EPOCH};

/// Current UTC timestamp formatted as RFC 3339 / ISO-8601 (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn now_iso() -> String {
    let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format_ms_iso(dur.as_millis() as u64)
}

/// Current local wall-clock time formatted for AI routing context
/// (`YYYY-MM-DDTHH:MM:SS+HH:MM (Weekday)`), so time-window notes such as
/// "2:00 PM - 6:00 PM" can be evaluated accurately in the user's local timezone.
pub fn now_local_time_context() -> String {
    const WDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    #[cfg(unix)]
    {
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { !libc::localtime_r(&secs, &mut tm).is_null() } {
            let year = tm.tm_year + 1900;
            let mon = tm.tm_mon + 1;
            let day = tm.tm_mday;
            let hour = tm.tm_hour;
            let min = tm.tm_min;
            let sec = tm.tm_sec;
            let wday = WDAYS.get(tm.tm_wday as usize).copied().unwrap_or("?");
            let off_secs = tm.tm_gmtoff as i64;
            let sign = if off_secs < 0 { '-' } else { '+' };
            let abs_min = off_secs.unsigned_abs() / 60;
            let oh = abs_min / 60;
            let om = abs_min % 60;
            return format!("{year:04}-{mon:02}-{day:02}T{hour:02}:{min:02}:{sec:02}{sign}{oh:02}:{om:02} ({wday})");
        }
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTimeWin {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetLocalTime(lp: *mut SystemTimeWin);
        }
        let mut st = SystemTimeWin::default();
        unsafe { GetLocalTime(&mut st) };
        let wday = WDAYS.get(st.day_of_week as usize).copied().unwrap_or("?");
        let local_as_utc_iso = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
            st.year, st.month, st.day, st.hour, st.minute, st.second
        );
        let utc_secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
        if let Some(local_ms) = parse_iso_ms(&local_as_utc_iso) {
            let diff_min = ((local_ms as i64 / 1000) - utc_secs + 30).div_euclid(60);
            let sign = if diff_min < 0 { '-' } else { '+' };
            let abs_min = diff_min.unsigned_abs();
            let oh = abs_min / 60;
            let om = abs_min % 60;
            return format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{sign}{oh:02}:{om:02} ({wday})",
                st.year, st.month, st.day, st.hour, st.minute, st.second
            );
        }
        return format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02} ({wday})",
            st.year, st.month, st.day, st.hour, st.minute, st.second
        );
    }
    #[cfg(not(windows))]
    now_iso()
}

/// Formats epoch milliseconds into ISO-8601 UTC string.
pub fn format_ms_iso(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let millis = ms % 1000;
    let days = secs.div_euclid(86_400);
    let sec_of_day = secs.rem_euclid(86_400);
    let hour = sec_of_day / 3600;
    let min = (sec_of_day % 3600) / 60;
    let sec = sec_of_day % 60;

    // Howard Hinnant civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

/// Parses ISO-8601 `YYYY-MM-DDTHH:MM:SS[.sss](Z|+HH:MM|-HH:MM)` timestamp into UTC epoch milliseconds.
pub fn parse_iso_ms(iso: &str) -> Option<u64> {
    let trimmed = iso.trim();
    let (date, time_and_tz) = trimmed.split_once('T').or_else(|| trimmed.split_once('t'))?;
    let (time, tz_offset_secs) =
        if let Some(t) = time_and_tz.strip_suffix('Z').or_else(|| time_and_tz.strip_suffix('z')) {
            (t, 0_i64)
        } else if let Some(pos) = time_and_tz.rfind(['+', '-']) {
            let (t, off_str) = time_and_tz.split_at(pos);
            let sign = if off_str.starts_with('-') { -1_i64 } else { 1_i64 };
            let digits: String = off_str[1..].chars().filter(|c| c.is_ascii_digit()).collect();
            let (hh, mm) = match digits.len() {
                2 => (digits.parse::<i64>().ok()?, 0_i64),
                4 => (digits[..2].parse::<i64>().ok()?, digits[2..4].parse::<i64>().ok()?),
                _ => return None,
            };
            (t, sign * (hh * 3600 + mm * 60))
        } else {
            return None;
        };
    let mut dp = date.split('-');
    let year: i64 = dp.next()?.parse().ok()?;
    let month: u64 = dp.next()?.parse().ok()?;
    let day: u64 = dp.next()?.parse().ok()?;
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut tp = hms.split(':');
    let hour: u64 = tp.next()?.parse().ok()?;
    let min: u64 = tp.next()?.parse().ok()?;
    let sec: u64 = tp.next()?.parse().ok()?;
    let millis_str = format!("{frac:0<3}");
    let millis: u64 = millis_str.get(..3)?.parse().ok()?;

    // days_from_civil
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    let total_secs = days * 86_400 + (hour * 3600 + min * 60 + sec) as i64 - tz_offset_secs;
    (total_secs >= 0).then_some(total_secs as u64 * 1000 + millis)
}
