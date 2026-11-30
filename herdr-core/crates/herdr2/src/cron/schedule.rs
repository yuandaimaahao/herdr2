//! Pure-Rust schedule parsing, 5-field cron evaluation, timezone resolution,
//! and catch-up grace window calculations (zero external dependencies).

use crate::cron::types::{CronSchedule, CronScheduleKind};
use crate::rpc::RpcError;
use std::path::PathBuf;

/// Minimum grace window / tick slack in seconds (matches Hermes's 120s floor).
pub const MIN_GRACE_SECS: u64 = 120;
/// Maximum automatic catch-up grace window in seconds (2 hours).
pub const MAX_GRACE_SECS: u64 = 7200;
/// Grace window for missed one-shot jobs (2 minutes).
pub const ONESHOT_GRACE_SECS: u64 = 120;
/// Maximum explicit per-job `--grace-minutes` value (24 hours).
pub const MAX_GRACE_MINUTES: u32 = 1440;

// --- Civil Calendar Math (Howard Hinnant's proleptic Gregorian algorithms) ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CivilDateTime {
    pub year: i32,
    pub month: u8,  // 1..=12
    pub day: u8,    // 1..=31
    pub hour: u8,   // 0..=23
    pub minute: u8, // 0..=59
    pub second: u8, // 0..=59
}

impl CivilDateTime {
    /// Day of week: 0 = Sunday, 1 = Monday, ..., 6 = Saturday.
    pub fn weekday(self) -> u8 {
        let days = days_from_civil(self.year, self.month, self.day);
        // 1970-01-01 was Thursday (4).
        (days + 4).rem_euclid(7) as u8
    }

    pub fn to_unix_secs_assuming_utc(self) -> i64 {
        let days = days_from_civil(self.year, self.month, self.day);
        days * 86_400 + (self.hour as i64) * 3600 + (self.minute as i64) * 60 + (self.second as i64)
    }
}

pub fn days_from_civil(y: i32, m: u8, d: u8) -> i64 {
    let y = (y as i64) - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let m = m as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + (d as i64) - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = mp + if mp < 10 { 3 } else { -9 }; // [1, 12]
    let year = y + if m <= 2 { 1 } else { 0 };
    (year as i32, m as u8, d as u8)
}

pub fn civil_from_unix_secs(secs: i64) -> CivilDateTime {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = (rem / 3600) as u8;
    let minute = ((rem % 3600) / 60) as u8;
    let second = (rem % 60) as u8;
    CivilDateTime { year, month, day, hour, minute, second }
}

pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

// --- Timezone Resolution (Local, Fixed Offset, TZif IANA zone) ---------------

#[derive(Clone, Debug)]
pub enum TimeZone {
    Local,
    Fixed(i32),
    Tzif { transitions: Vec<(i64, i32)>, default_offset: i32 },
}

impl TimeZone {
    /// Resolve an optional timezone name into a `TimeZone`. Rejects malformed or unknown zones.
    pub fn parse(spec: Option<&str>) -> Result<Self, RpcError> {
        let Some(raw) = spec.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(Self::Local);
        };
        if raw.eq_ignore_ascii_case("local") {
            return Ok(Self::Local);
        }
        if raw.eq_ignore_ascii_case("utc") || raw.eq_ignore_ascii_case("gmt") || raw.eq_ignore_ascii_case("z") {
            return Ok(Self::Fixed(0));
        }
        if let Some(secs) = parse_offset_secs(raw) {
            return Ok(Self::Fixed(secs));
        }
        if let Some(tz) = load_tzif(raw) {
            return Ok(tz);
        }
        Err(RpcError::invalid_params(format!(
            "unknown timezone {raw:?}: use 'local', 'UTC', an offset like '+08:00', or an IANA zone like 'Asia/Shanghai'"
        )))
    }

    /// UTC offset in seconds at the given Unix timestamp (east positive).
    pub fn offset_at(&self, epoch_secs: i64) -> i32 {
        match self {
            Self::Local => crate::platform::local_utc_offset_secs(epoch_secs),
            Self::Fixed(secs) => *secs,
            Self::Tzif { transitions, default_offset } => {
                if transitions.is_empty() {
                    return *default_offset;
                }
                match transitions.binary_search_by_key(&epoch_secs, |(t, _)| *t) {
                    Ok(idx) => transitions[idx].1,
                    Err(0) => *default_offset,
                    Err(idx) => transitions[idx - 1].1,
                }
            }
        }
    }

    /// Convert a wall-clock `CivilDateTime` in this zone to a UTC Unix timestamp,
    /// picking the earliest instant strictly after `after_epoch_secs` (handles DST fall-back).
    pub fn wall_to_utc_after(&self, wall: CivilDateTime, after_epoch_secs: i64) -> Option<i64> {
        let wall_secs = wall.to_unix_secs_assuming_utc();
        // Probe offsets around wall_secs to capture both folds during DST transitions.
        let mut candidates = Vec::with_capacity(4);
        for delta in [-7200i64, 0, 7200] {
            let off = self.offset_at(wall_secs - delta);
            let utc = wall_secs - (off as i64);
            // Verify this UTC instant maps back to the same wall clock (skips nonexistent spring-forward gap).
            if self.offset_at(utc) == off && !candidates.contains(&utc) {
                candidates.push(utc);
            }
        }
        candidates.sort_unstable();
        if let Some(hit) = candidates.into_iter().find(|&u| u > after_epoch_secs) {
            return Some(hit);
        }
        // If wall falls inside a spring-forward gap, project using the offset right after the gap.
        let fallback_off = self.offset_at(wall_secs + 3600);
        let projected = wall_secs - (fallback_off as i64);
        (projected > after_epoch_secs).then_some(projected)
    }

    /// Convert a wall-clock `CivilDateTime` to UTC Unix seconds (earliest fold if ambiguous).
    pub fn wall_to_utc(&self, wall: CivilDateTime) -> i64 {
        let wall_secs = wall.to_unix_secs_assuming_utc();
        let off = self.offset_at(wall_secs);
        let utc = wall_secs - (off as i64);
        let off2 = self.offset_at(utc);
        wall_secs - (off2 as i64)
    }
}

pub fn normalize_timezone(raw: Option<&str>) -> Result<Option<String>, RpcError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s.eq_ignore_ascii_case("local") {
        return Ok(None);
    }
    TimeZone::parse(Some(s))?;
    Ok(Some(s.to_string()))
}

fn parse_offset_secs(raw: &str) -> Option<i32> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let sign = match bytes[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let rest = &raw[1..];
    let (h, m) = if let Some((hs, ms)) = rest.split_once(':') {
        (hs.parse::<i32>().ok()?, ms.parse::<i32>().ok()?)
    } else if rest.len() == 4 {
        (rest[..2].parse::<i32>().ok()?, rest[2..].parse::<i32>().ok()?)
    } else if rest.len() <= 2 {
        (rest.parse::<i32>().ok()?, 0)
    } else {
        return None;
    };
    if !(0..=14).contains(&h) || !(0..=59).contains(&m) || (h == 14 && m > 0) {
        return None;
    }
    Some(sign * (h * 3600 + m * 60))
}

fn load_tzif(zone: &str) -> Option<TimeZone> {
    if zone.contains("..") || zone.starts_with('/') || zone.contains('\\') {
        return None;
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("TZDIR").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(dir));
    }
    roots.push(PathBuf::from("/usr/share/zoneinfo"));
    roots.push(PathBuf::from("/usr/lib/zoneinfo"));
    roots.push(PathBuf::from("/etc/zoneinfo"));
    for root in roots {
        let path = root.join(zone);
        if let Ok(data) = std::fs::read(&path)
            && let Some(tz) = parse_tzif(&data)
        {
            return Some(tz);
        }
    }
    None
}

/// Minimal TZif (RFC 8536) parser reading v2/v3 64-bit transitions (falling back to v1 32-bit).
fn parse_tzif(data: &[u8]) -> Option<TimeZone> {
    if data.len() < 44 || &data[0..4] != b"TZif" {
        return None;
    }
    let version = data[4];
    let read_u32 = |off: usize| -> Option<usize> {
        let b: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(b) as usize)
    };
    let isut = read_u32(20)?;
    let isstd = read_u32(24)?;
    let leap = read_u32(28)?;
    let timecnt = read_u32(32)?;
    let typecnt = read_u32(36)?;
    let charcnt = read_u32(40)?;

    if version >= b'2' {
        // Skip v1 body to reach v2/v3 header with 64-bit transition timestamps.
        let v1_len = timecnt
            .checked_mul(5)?
            .checked_add(typecnt.checked_mul(6)?)?
            .checked_add(charcnt)?
            .checked_add(leap.checked_mul(8)?)?
            .checked_add(isstd)?
            .checked_add(isut)?;
        let h2 = 44usize.checked_add(v1_len)?;
        if data.get(h2..h2 + 4) == Some(b"TZif") {
            return parse_tzif_block(data, h2, true);
        }
    }
    parse_tzif_block(data, 0, false)
}

fn parse_tzif_block(data: &[u8], base: usize, is_64: bool) -> Option<TimeZone> {
    let read_u32 = |off: usize| -> Option<usize> {
        let b: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(b) as usize)
    };
    let timecnt = read_u32(base + 32)?;
    let typecnt = read_u32(base + 36)?;
    if typecnt == 0 {
        return None;
    }
    let mut pos = base + 44;
    let mut times = Vec::with_capacity(timecnt);
    let stride = if is_64 { 8 } else { 4 };
    for _ in 0..timecnt {
        let slice = data.get(pos..pos + stride)?;
        let t = if is_64 {
            i64::from_be_bytes(slice.try_into().ok()?)
        } else {
            i32::from_be_bytes(slice.try_into().ok()?) as i64
        };
        times.push(t);
        pos += stride;
    }
    let type_indices = data.get(pos..pos + timecnt)?;
    pos += timecnt;
    let mut offsets = Vec::with_capacity(typecnt);
    for _ in 0..typecnt {
        let slice = data.get(pos..pos + 6)?;
        let gmtoff = i32::from_be_bytes(slice[0..4].try_into().ok()?);
        offsets.push(gmtoff);
        pos += 6;
    }
    let default_offset = *offsets.first()?;
    let mut transitions = Vec::with_capacity(timecnt);
    for (t, &ti) in times.into_iter().zip(type_indices.iter()) {
        let off = *offsets.get(ti as usize)?;
        transitions.push((t, off));
    }
    Some(TimeZone::Tzif { transitions, default_offset })
}

/// Format an epoch millisecond timestamp in RFC 3339 / ISO-8601 using `tz`.
pub fn format_iso_ms(ms: u64, tz: &TimeZone) -> String {
    let epoch_secs = (ms / 1000) as i64;
    let offset = tz.offset_at(epoch_secs);
    let local = civil_from_unix_secs(epoch_secs + (offset as i64));
    let tz_str = if offset == 0 {
        "Z".to_string()
    } else {
        let sign = if offset >= 0 { '+' } else { '-' };
        let abs = offset.unsigned_abs();
        format!("{sign}{:02}:{:02}", abs / 3600, (abs % 3600) / 60)
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{tz_str}",
        local.year, local.month, local.day, local.hour, local.minute, local.second
    )
}

// --- Schedule Parser (Hermes-compatible + seconds convenience) ---------------

/// Parse a duration string into seconds: `"30s"` -> 30, `"30m"` -> 1800, `"2h"` -> 7200,
/// `"1d"` -> 86400, bare `"hour"` -> 3600.
pub fn parse_duration_secs(raw: &str) -> Result<u64, RpcError> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(RpcError::invalid_params("duration cannot be empty"));
    }
    let split_idx = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (num_part, unit_part) = s.split_at(split_idx);
    let unit = unit_part.trim();
    if unit.is_empty() {
        return Err(RpcError::invalid_params(format!(
            "invalid duration {raw:?}: include a unit like '30s', '30m', '2h', or '1d'"
        )));
    }
    let mult: u64 = match unit {
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86_400,
        _ => {
            return Err(RpcError::invalid_params(format!(
                "invalid duration {raw:?}: use '30s', '30m', '2h', '1d', or bare unit like 'hour'"
            )));
        }
    };
    let val: u64 = if num_part.is_empty() {
        1
    } else {
        num_part.parse::<u64>().map_err(|_| RpcError::invalid_params(format!("invalid duration number in {raw:?}")))?
    };
    if val == 0 {
        return Err(RpcError::invalid_params(format!("duration must be greater than zero: {raw:?}")));
    }
    val.checked_mul(mult).ok_or_else(|| RpcError::invalid_params(format!("duration overflow: {raw:?}")))
}

fn format_interval_display(secs: u64) -> String {
    if secs.is_multiple_of(86_400) {
        format!("every {}d", secs / 86_400)
    } else if secs.is_multiple_of(3600) {
        format!("every {}h", secs / 3600)
    } else if secs.is_multiple_of(60) {
        format!("every {}m", secs / 60)
    } else {
        format!("every {secs}s")
    }
}

fn weekday_to_cron(tok: &str) -> Option<&'static str> {
    match tok {
        "sunday" | "sun" => Some("0"),
        "monday" | "mon" => Some("1"),
        "tuesday" | "tue" | "tues" => Some("2"),
        "wednesday" | "wed" | "weds" => Some("3"),
        "thursday" | "thu" | "thur" | "thurs" => Some("4"),
        "friday" | "fri" => Some("5"),
        "saturday" | "sat" => Some("6"),
        _ => None,
    }
}

fn dayspec_to_cron(tok: &str) -> Option<&'static str> {
    match tok {
        "day" | "daily" | "everyday" => Some("*"),
        "weekday" | "weekdays" => Some("1-5"),
        "weekend" | "weekends" => Some("0,6"),
        _ => None,
    }
}

fn parse_clock_time(raw: &str) -> Option<(u8, u8)> {
    let t: String = raw.trim().to_ascii_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if t.is_empty() {
        return None;
    }
    if t == "noon" || t == "midday" {
        return Some((12, 0));
    }
    if t == "midnight" {
        return Some((0, 0));
    }
    let (body, meridiem) = if let Some(b) = t.strip_suffix("am") {
        (b, Some(false))
    } else if let Some(b) = t.strip_suffix("pm") {
        (b, Some(true))
    } else {
        (t.as_str(), None)
    };
    let (h_str, m_str) = match body.split_once(':') {
        Some((h, m)) if m.len() == 2 => (h, m),
        Some(_) => return None,
        None => (body, "00"),
    };
    if h_str.is_empty() || h_str.len() > 2 || !h_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !m_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut hour: u8 = h_str.parse().ok()?;
    let minute: u8 = m_str.parse().ok()?;
    if let Some(is_pm) = meridiem {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = (hour % 12) + if is_pm { 12 } else { 0 };
    }
    if hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

/// Convert `<when> [at] <time>` (e.g. `"monday 9am"`, `"weekdays at 09:30"`,
/// `"monday, wednesday at 14:00"`) into a canonical 5-field cron expression.
fn natural_every_to_cron(rest: &str) -> Option<String> {
    let cleaned = rest.to_ascii_lowercase().replace(',', " ");
    let tokens: Vec<&str> = cleaned.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }
    let (dow, idx) = if let Some(d) = dayspec_to_cron(tokens[0]) {
        (d.to_string(), 1usize)
    } else {
        let mut days: Vec<&str> = Vec::new();
        let mut idx = tokens.len();
        for (i, &tok) in tokens.iter().enumerate() {
            if tok == "and" {
                continue;
            }
            if let Some(mapped) = weekday_to_cron(tok) {
                if !days.contains(&mapped) {
                    days.push(mapped);
                }
            } else {
                idx = i;
                break;
            }
        }
        if days.is_empty() {
            return None;
        }
        (days.join(","), idx)
    };
    let mut time_tokens = &tokens[idx..];
    if time_tokens.first() == Some(&"at") {
        time_tokens = &time_tokens[1..];
    }
    if time_tokens.is_empty() {
        return None;
    }
    let (hour, minute) = parse_clock_time(&time_tokens.join(" "))?;
    Some(format!("{minute} {hour} * * {dow}"))
}

/// Parse an ISO-8601 timestamp (`2026-12-01T09:00:00Z`, `2026-12-01T09:00:00+08:00`,
/// `2026-12-01T09:00:00`, or `2026-12-01 09:00`) into epoch milliseconds.
pub fn parse_iso_timestamp_ms(raw: &str, tz: &TimeZone) -> Result<u64, RpcError> {
    let s = raw.trim();
    let sep = s.find(['T', 't', ' ']).ok_or_else(|| RpcError::invalid_params(format!("invalid timestamp {raw:?}")))?;
    let date_part = &s[..sep];
    let rest = &s[sep + 1..];

    let date_nums: Vec<&str> = date_part.split('-').collect();
    if date_nums.len() != 3 {
        return Err(RpcError::invalid_params(format!("invalid date in timestamp {raw:?}")));
    }
    let year: i32 = date_nums[0].parse().map_err(|_| RpcError::invalid_params(format!("invalid year in {raw:?}")))?;
    let month: u8 = date_nums[1].parse().map_err(|_| RpcError::invalid_params(format!("invalid month in {raw:?}")))?;
    let day: u8 = date_nums[2].parse().map_err(|_| RpcError::invalid_params(format!("invalid day in {raw:?}")))?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return Err(RpcError::invalid_params(format!("out-of-range calendar date in {raw:?}")));
    }

    // Split optional trailing timezone (`Z`, `+HH:MM`, `-HH:MM`).
    let (time_frac, explicit_offset): (&str, Option<i32>) = if let Some(t) = rest.strip_suffix(['Z', 'z']) {
        (t, Some(0))
    } else if let Some(pos) = rest.rfind(['+', '-']) {
        let off_str = &rest[pos..];
        let off = parse_offset_secs(off_str)
            .ok_or_else(|| RpcError::invalid_params(format!("invalid timezone offset in {raw:?}")))?;
        (&rest[..pos], Some(off))
    } else {
        (rest, None)
    };

    let (time_part, frac_ms): (&str, u64) = match time_frac.split_once('.') {
        Some((t, f)) => {
            let digits: String = f.chars().take(3).collect();
            let padded = format!("{digits:0<3}");
            let ms =
                padded.parse::<u64>().map_err(|_| RpcError::invalid_params(format!("invalid fraction in {raw:?}")))?;
            (t, ms)
        }
        None => (time_frac, 0),
    };

    let t_nums: Vec<&str> = time_part.split(':').collect();
    if t_nums.len() < 2 || t_nums.len() > 3 {
        return Err(RpcError::invalid_params(format!("invalid time in timestamp {raw:?}")));
    }
    let hour: u8 = t_nums[0].parse().map_err(|_| RpcError::invalid_params(format!("invalid hour in {raw:?}")))?;
    let minute: u8 = t_nums[1].parse().map_err(|_| RpcError::invalid_params(format!("invalid minute in {raw:?}")))?;
    let second: u8 = if t_nums.len() == 3 {
        t_nums[2].parse().map_err(|_| RpcError::invalid_params(format!("invalid second in {raw:?}")))?
    } else {
        0
    };
    if hour > 23 || minute > 59 || second > 59 {
        return Err(RpcError::invalid_params(format!("out-of-range time in {raw:?}")));
    }

    let civil = CivilDateTime { year, month, day, hour, minute, second };
    let utc_secs = match explicit_offset {
        Some(off) => civil.to_unix_secs_assuming_utc() - (off as i64),
        None => tz.wall_to_utc(civil),
    };
    if utc_secs < 0 {
        return Err(RpcError::invalid_params(format!("timestamp before Unix epoch: {raw:?}")));
    }
    Ok((utc_secs as u64) * 1000 + frac_ms)
}

/// Parse any supported schedule string (interval, one-shot delay, natural daily/weekly,
/// 5-field cron or `@alias`, or ISO-8601 timestamp).
pub fn parse_schedule(raw: &str, now_ms: u64, tz: &TimeZone) -> Result<CronSchedule, RpcError> {
    let original = raw.trim();
    if original.is_empty() {
        return Err(RpcError::invalid_params("schedule cannot be empty"));
    }
    let lower = original.to_ascii_lowercase();

    // Standard cron macro aliases.
    if let Some(expr) = match lower.as_str() {
        "@hourly" => Some("0 * * * *"),
        "@daily" | "@midnight" => Some("0 0 * * *"),
        "@weekly" => Some("0 0 * * 0"),
        "@monthly" => Some("0 0 1 * *"),
        "@yearly" | "@annually" => Some("0 0 1 1 *"),
        _ => None,
    } {
        CronExpr::parse(expr)?;
        return Ok(CronSchedule {
            kind: CronScheduleKind::Cron,
            display: original.to_string(),
            expr: Some(expr.to_string()),
            every_secs: None,
            run_at_ms: None,
            run_at: None,
        });
    }

    // Natural day/time phrase ("every monday 9am", "weekdays at 9am") or "every <duration>".
    let is_every = lower.starts_with("every ");
    let rest = if is_every { original[6..].trim() } else { original };
    if let Some(expr) = natural_every_to_cron(rest) {
        CronExpr::parse(&expr)?;
        return Ok(CronSchedule {
            kind: CronScheduleKind::Cron,
            display: original.to_string(),
            expr: Some(expr),
            every_secs: None,
            run_at_ms: None,
            run_at: None,
        });
    }
    if is_every {
        let secs = parse_duration_secs(rest)?;
        return Ok(CronSchedule {
            kind: CronScheduleKind::Interval,
            display: format_interval_display(secs),
            expr: None,
            every_secs: Some(secs),
            run_at_ms: None,
            run_at: None,
        });
    }

    // Standard 5-field cron expression.
    let parts: Vec<&str> = original.split_whitespace().collect();
    if parts.len() == 5 && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_alphanumeric() || b"*-/, ".contains(&b))) {
        CronExpr::parse(original)?;
        return Ok(CronSchedule {
            kind: CronScheduleKind::Cron,
            display: original.to_string(),
            expr: Some(original.to_string()),
            every_secs: None,
            run_at_ms: None,
            run_at: None,
        });
    }

    // ISO-8601 one-shot timestamp.
    if original.len() >= 10 && original.as_bytes()[4] == b'-' && original.as_bytes()[7] == b'-' {
        let run_at_ms = parse_iso_timestamp_ms(original, tz)?;
        let run_at = format_iso_ms(run_at_ms, tz);
        return Ok(CronSchedule {
            kind: CronScheduleKind::Once,
            display: format!("once at {}", &run_at[..16].replace('T', " ")),
            expr: None,
            every_secs: None,
            run_at_ms: Some(run_at_ms),
            run_at: Some(run_at),
        });
    }

    // Explicit one-shot delay: "in 30m", "in 2h", "in 10s".
    if let Some(delay) = lower.strip_prefix("in ") {
        let secs = parse_duration_secs(delay.trim())?;
        let run_at_ms = now_ms.saturating_add(secs.saturating_mul(1000));
        let run_at = format_iso_ms(run_at_ms, tz);
        return Ok(CronSchedule {
            kind: CronScheduleKind::Once,
            display: format!("once in {}", delay.trim()),
            expr: None,
            every_secs: None,
            run_at_ms: Some(run_at_ms),
            run_at: Some(run_at),
        });
    }

    // Bare duration: "30m", "2h", "1d", "15s" -> recurring interval (matches Hermes).
    if let Ok(secs) = parse_duration_secs(original) {
        return Ok(CronSchedule {
            kind: CronScheduleKind::Interval,
            display: format_interval_display(secs),
            expr: None,
            every_secs: Some(secs),
            run_at_ms: None,
            run_at: None,
        });
    }

    Err(RpcError::invalid_params(format!(
        "invalid schedule {original:?}: use interval ('30m', 'every 2h'), one-shot ('in 30m', '2026-12-01T09:00:00'), \
         weekly/daily ('every monday 9am', 'weekdays at 9am'), or 5-field cron ('0 9 * * *')"
    )))
}

// --- 5-Field Cron Expression Evaluator ---------------------------------------

#[derive(Clone, Debug)]
struct CronField {
    mask: u64,
    wildcard: bool,
}

impl CronField {
    fn matches(&self, val: u8) -> bool {
        (self.mask & (1u64 << val)) != 0
    }
}

#[derive(Clone, Debug)]
pub struct CronExpr {
    minute: CronField, // 0..=59
    hour: CronField,   // 0..=23
    dom: CronField,    // 1..=31
    month: CronField,  // 1..=12
    dow: CronField,    // 0..=6 (0 = Sun)
}

impl CronExpr {
    pub fn parse(expr: &str) -> Result<Self, RpcError> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(RpcError::invalid_params(format!(
                "cron expression {expr:?} must have 5 fields (minute hour day-of-month month day-of-week)"
            )));
        }
        Ok(Self {
            minute: parse_cron_field(parts[0], 0, 59, FieldKind::Plain)?,
            hour: parse_cron_field(parts[1], 0, 23, FieldKind::Plain)?,
            dom: parse_cron_field(parts[2], 1, 31, FieldKind::Plain)?,
            month: parse_cron_field(parts[3], 1, 12, FieldKind::Month)?,
            dow: parse_cron_field(parts[4], 0, 6, FieldKind::Dow)?,
        })
    }

    fn matches_day(&self, year: i32, month: u8, day: u8) -> bool {
        let dow = CivilDateTime { year, month, day, hour: 0, minute: 0, second: 0 }.weekday();
        let dom_ok = self.dom.matches(day);
        let dow_ok = self.dow.matches(dow);
        // POSIX cron semantics: when both dom and dow are restricted, either matching fires.
        if !self.dom.wildcard && !self.dow.wildcard { dom_ok || dow_ok } else { dom_ok && dow_ok }
    }

    /// Find the earliest UTC epoch millisecond strictly after `after_ms` matching this cron in `tz`.
    pub fn next_after_ms(&self, after_ms: u64, tz: &TimeZone) -> Option<u64> {
        let after_secs = (after_ms / 1000) as i64;
        // Start from the next whole minute in the target zone's wall clock.
        let start_offset = tz.offset_at(after_secs);
        let mut cur = civil_from_unix_secs(((after_secs + start_offset as i64) / 60 + 1) * 60);
        let max_year = cur.year + 8;

        while cur.year <= max_year {
            if !self.month.matches(cur.month) {
                cur.month += 1;
                if cur.month > 12 {
                    cur.month = 1;
                    cur.year += 1;
                }
                cur.day = 1;
                cur.hour = 0;
                cur.minute = 0;
                cur.second = 0;
                continue;
            }
            let dim = days_in_month(cur.year, cur.month);
            if cur.day > dim || !self.matches_day(cur.year, cur.month, cur.day) {
                cur.day += 1;
                if cur.day > dim {
                    cur.day = 1;
                    cur.month += 1;
                    if cur.month > 12 {
                        cur.month = 1;
                        cur.year += 1;
                    }
                }
                cur.hour = 0;
                cur.minute = 0;
                cur.second = 0;
                continue;
            }
            if !self.hour.matches(cur.hour) {
                cur.hour += 1;
                if cur.hour > 23 {
                    cur.hour = 0;
                    cur.day += 1;
                }
                cur.minute = 0;
                cur.second = 0;
                continue;
            }
            if !self.minute.matches(cur.minute) {
                cur.minute += 1;
                if cur.minute > 59 {
                    cur.minute = 0;
                    cur.hour += 1;
                    if cur.hour > 23 {
                        cur.hour = 0;
                        cur.day += 1;
                    }
                }
                cur.second = 0;
                continue;
            }
            if let Some(utc_secs) = tz.wall_to_utc_after(cur, after_secs)
                && utc_secs >= 0
            {
                return Some((utc_secs as u64) * 1000);
            }
            // DST fall-back guard: if the resolved instant wasn't strictly after `after_secs`, advance 1 min.
            cur.minute += 1;
            if cur.minute > 59 {
                cur.minute = 0;
                cur.hour += 1;
                if cur.hour > 23 {
                    cur.hour = 0;
                    cur.day += 1;
                }
            }
        }
        None
    }
}

#[derive(Clone, Copy)]
enum FieldKind {
    Plain,
    Month,
    Dow,
}

fn parse_cron_value(raw: &str, min: u8, max: u8, kind: FieldKind) -> Result<u8, RpcError> {
    let s = raw.trim().to_ascii_uppercase();
    let v = match kind {
        FieldKind::Month => match s.as_str() {
            "JAN" => Some(1),
            "FEB" => Some(2),
            "MAR" => Some(3),
            "APR" => Some(4),
            "MAY" => Some(5),
            "JUN" => Some(6),
            "JUL" => Some(7),
            "AUG" => Some(8),
            "SEP" => Some(9),
            "OCT" => Some(10),
            "NOV" => Some(11),
            "DEC" => Some(12),
            _ => s.parse::<u8>().ok(),
        },
        FieldKind::Dow => match s.as_str() {
            "SUN" => Some(0),
            "MON" => Some(1),
            "TUE" => Some(2),
            "WED" => Some(3),
            "THU" => Some(4),
            "FRI" => Some(5),
            "SAT" => Some(6),
            _ => s.parse::<u8>().ok().map(|n| if n == 7 { 0 } else { n }),
        },
        FieldKind::Plain => s.parse::<u8>().ok(),
    }
    .ok_or_else(|| RpcError::invalid_params(format!("invalid cron field value {raw:?}")))?;
    if v < min || v > max {
        return Err(RpcError::invalid_params(format!("cron value {raw:?} out of range {min}..={max}")));
    }
    Ok(v)
}

fn parse_cron_field(field: &str, min: u8, max: u8, kind: FieldKind) -> Result<CronField, RpcError> {
    let wildcard = field == "*";
    let mut mask = 0u64;
    for part in field.split(',') {
        let (range_part, step) = match part.split_once('/') {
            Some((r, s)) => {
                let step = s
                    .parse::<u8>()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| RpcError::invalid_params(format!("invalid cron step in {field:?}")))?;
                (r, step)
            }
            None => (part, 1),
        };
        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let s = parse_cron_value(a, min, max, kind)?;
            // In day-of-week, allow MON-SUN (1-7) by normalizing 7 only after range check if needed.
            let e = if matches!(kind, FieldKind::Dow) && b.trim() == "7" {
                7
            } else {
                parse_cron_value(b, min, max, kind)?
            };
            if s > e {
                return Err(RpcError::invalid_params(format!("inverted cron range in {field:?}")));
            }
            (s, e)
        } else {
            let v = parse_cron_value(range_part, min, max, kind)?;
            // `5/15` means starting at 5 every 15 until max.
            let end = if part.contains('/') { max } else { v };
            (v, end)
        };
        let mut cur = start;
        while cur <= end {
            let bit = if matches!(kind, FieldKind::Dow) && cur == 7 { 0 } else { cur };
            mask |= 1u64 << bit;
            cur = cur.saturating_add(step);
        }
    }
    if mask == 0 {
        return Err(RpcError::invalid_params(format!("empty cron field {field:?}")));
    }
    Ok(CronField { mask, wildcard })
}

// --- Next Run & Grace Window Computation -------------------------------------

/// Compute the next fire instant (epoch ms) for `schedule` after `base_ms`.
pub fn compute_next_run_ms(schedule: &CronSchedule, base_ms: u64, tz: &TimeZone) -> Option<u64> {
    match schedule.kind {
        CronScheduleKind::Once => {
            schedule.run_at_ms.filter(|&t| t.saturating_add(ONESHOT_GRACE_SECS * 1000) >= base_ms)
        }
        CronScheduleKind::Interval => {
            let every = schedule.every_secs?;
            if every == 0 {
                return None;
            }
            Some(base_ms.saturating_add(every.saturating_mul(1000)))
        }
        CronScheduleKind::Cron => {
            let expr = CronExpr::parse(schedule.expr.as_deref()?).ok()?;
            expr.next_after_ms(base_ms, tz)
        }
    }
}

/// Approximate cadence of a recurring schedule in seconds (for grace window calculation).
pub fn schedule_cadence_secs(schedule: &CronSchedule, now_ms: u64, tz: &TimeZone) -> Option<u64> {
    match schedule.kind {
        CronScheduleKind::Once => None,
        CronScheduleKind::Interval => schedule.every_secs.filter(|&s| s > 0),
        CronScheduleKind::Cron => {
            let expr = CronExpr::parse(schedule.expr.as_deref()?).ok()?;
            let first = expr.next_after_ms(now_ms, tz)?;
            let second = expr.next_after_ms(first, tz)?;
            let gap = second.saturating_sub(first) / 1000;
            (gap > 0).then_some(gap)
        }
    }
}

/// How late (in seconds) a scheduled slot may be and still fire as on-time/within-grace
/// rather than triggering catch-up/skip logic. Mirrors Hermes's grace window semantics.
pub fn compute_grace_secs(schedule: &CronSchedule, grace_minutes: Option<u32>, now_ms: u64, tz: &TimeZone) -> u64 {
    if schedule.kind == CronScheduleKind::Once {
        return ONESHOT_GRACE_SECS;
    }
    if let Some(mins) = grace_minutes {
        return (mins as u64).saturating_mul(60).max(MIN_GRACE_SECS);
    }
    let Some(period) = schedule_cadence_secs(schedule, now_ms, tz) else {
        return MIN_GRACE_SECS;
    };
    (period / 2).clamp(MIN_GRACE_SECS, MAX_GRACE_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_calendar_roundtrips_known_dates_and_weekdays() {
        // 2026-11-30 is Monday (1); 1970-01-01 is Thursday (4); 2024-02-29 is Thursday (4).
        let epoch = civil_from_unix_secs(0);
        assert_eq!((epoch.year, epoch.month, epoch.day, epoch.weekday()), (1970, 1, 1, 4));
        let leap = CivilDateTime { year: 2024, month: 2, day: 29, hour: 12, minute: 30, second: 0 };
        assert_eq!(leap.weekday(), 4);
        assert_eq!(civil_from_unix_secs(leap.to_unix_secs_assuming_utc()), leap);
        let nov30 = CivilDateTime { year: 2026, month: 11, day: 30, hour: 9, minute: 0, second: 0 };
        assert_eq!(nov30.weekday(), 1);
    }

    #[test]
    fn parses_hermes_schedule_grammar() {
        let tz = TimeZone::Fixed(8 * 3600);
        let now_ms = 1_764_480_000_000; // 2025-11-30T05:20:00Z

        let s1 = parse_schedule("30m", now_ms, &tz).unwrap();
        assert_eq!(s1.kind, CronScheduleKind::Interval);
        assert_eq!(s1.every_secs, Some(1800));

        let s2 = parse_schedule("every 2h", now_ms, &tz).unwrap();
        assert_eq!(s2.kind, CronScheduleKind::Interval);
        assert_eq!(s2.every_secs, Some(7200));

        let s3 = parse_schedule("in 15m", now_ms, &tz).unwrap();
        assert_eq!(s3.kind, CronScheduleKind::Once);
        assert_eq!(s3.run_at_ms, Some(now_ms + 900_000));

        let s4 = parse_schedule("every monday 9am", now_ms, &tz).unwrap();
        assert_eq!(s4.kind, CronScheduleKind::Cron);
        assert_eq!(s4.expr.as_deref(), Some("0 9 * * 1"));

        let s5 = parse_schedule("weekdays at 14:30", now_ms, &tz).unwrap();
        assert_eq!(s5.kind, CronScheduleKind::Cron);
        assert_eq!(s5.expr.as_deref(), Some("30 14 * * 1-5"));

        let s6 = parse_schedule("*/15 9-17 * * MON-FRI", now_ms, &tz).unwrap();
        assert_eq!(s6.kind, CronScheduleKind::Cron);

        let s7 = parse_schedule("2026-12-01T09:00:00+08:00", now_ms, &tz).unwrap();
        assert_eq!(s7.kind, CronScheduleKind::Once);
        assert_eq!(s7.run_at.as_deref(), Some("2026-12-01T09:00:00+08:00"));

        let s8 = parse_schedule("@daily", now_ms, &tz).unwrap();
        assert_eq!(s8.expr.as_deref(), Some("0 0 * * *"));

        assert!(parse_schedule("not a schedule", now_ms, &tz).is_err());
    }

    #[test]
    fn cron_next_occurrence_respects_timezone_and_weekdays() {
        let tz = TimeZone::Fixed(8 * 3600); // UTC+8
        // 2026-11-30 08:30:00+08:00 (Monday) -> next `0 9 * * 1-5` is 09:00:00+08:00 same day.
        let base_ms = parse_iso_timestamp_ms("2026-11-30T08:30:00+08:00", &tz).unwrap();
        let sched = parse_schedule("0 9 * * 1-5", base_ms, &tz).unwrap();
        let next = compute_next_run_ms(&sched, base_ms, &tz).unwrap();
        assert_eq!(format_iso_ms(next, &tz), "2026-11-30T09:00:00+08:00");

        // At 09:00:00+08:00 on Friday 2026-12-04 -> next weekday 9am is Monday 2026-12-07.
        let fri_ms = parse_iso_timestamp_ms("2026-12-04T09:00:00+08:00", &tz).unwrap();
        let next_mon = compute_next_run_ms(&sched, fri_ms, &tz).unwrap();
        assert_eq!(format_iso_ms(next_mon, &tz), "2026-12-07T09:00:00+08:00");
    }

    #[test]
    fn grace_window_clamps_to_hermes_bounds() {
        let tz = TimeZone::Fixed(0);
        let now_ms = 1_764_480_000_000;
        let fast = parse_schedule("1m", now_ms, &tz).unwrap();
        assert_eq!(compute_grace_secs(&fast, None, now_ms, &tz), 120);
        let hourly = parse_schedule("1h", now_ms, &tz).unwrap();
        assert_eq!(compute_grace_secs(&hourly, None, now_ms, &tz), 1800);
        let daily = parse_schedule("0 9 * * *", now_ms, &tz).unwrap();
        assert_eq!(compute_grace_secs(&daily, None, now_ms, &tz), 7200);
        assert_eq!(compute_grace_secs(&daily, Some(10), now_ms, &tz), 600);
        assert_eq!(compute_grace_secs(&daily, Some(0), now_ms, &tz), 120);
    }

    #[test]
    fn rejects_invalid_timezones_and_accepts_offsets() {
        assert!(TimeZone::parse(Some("UTC")).is_ok());
        assert!(TimeZone::parse(Some("+08:00")).is_ok());
        assert!(TimeZone::parse(Some("-05:30")).is_ok());
        assert!(TimeZone::parse(Some("Mars/Olympus_Mons")).is_err());
    }
}
