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

/// Format a `CronSchedule` into its canonical machine-readable expression string.
pub fn canonical_schedule_str(schedule: &CronSchedule) -> String {
    match schedule.kind {
        CronScheduleKind::Cron => schedule.expr.clone().unwrap_or_else(|| schedule.display.clone()),
        CronScheduleKind::Interval => {
            schedule.every_secs.map(format_interval_display).unwrap_or_else(|| schedule.display.clone())
        }
        CronScheduleKind::Once => schedule.run_at.clone().unwrap_or_else(|| schedule.display.clone()),
        CronScheduleKind::Manual => "manual".to_string(),
    }
}

/// Normalize full-width digits/punctuation and trim whitespace for natural language parsing.
fn normalize_nl_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        match ch {
            '０'..='９' => out.push((b'0' + (ch as u32 - '０' as u32) as u8) as char),
            '：' => out.push(':'),
            '，' | '、' => out.push(','),
            '～' | '—' | '–' => out.push('-'),
            '　' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

/// Parse an ASCII integer or small Chinese integer (`0..=99`, e.g. `"15"`, `"两"`, `"十二"`, `"三十五"`).
fn parse_small_num(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse::<u64>().ok();
    }
    let digit = |c: char| -> Option<u64> {
        match c {
            '零' | '〇' => Some(0),
            '一' => Some(1),
            '二' | '两' | '俩' => Some(2),
            '三' => Some(3),
            '四' => Some(4),
            '五' => Some(5),
            '六' => Some(6),
            '七' => Some(7),
            '八' => Some(8),
            '九' => Some(9),
            _ => None,
        }
    };
    let chars: Vec<char> = s.chars().collect();
    if chars.len() == 1 {
        return if chars[0] == '十' { Some(10) } else { digit(chars[0]) };
    }
    if let Some(pos) = chars.iter().position(|&c| c == '十') {
        let tens = if pos == 0 {
            1
        } else if pos == 1 {
            digit(chars[0])?
        } else {
            return None;
        };
        let ones = if pos + 1 == chars.len() {
            0
        } else if pos + 2 == chars.len() {
            digit(chars[pos + 1])?
        } else {
            return None;
        };
        return Some(tens * 10 + ones);
    }
    // Two-digit positional form like "二零" -> 20
    if chars.len() == 2 {
        return Some(digit(chars[0])? * 10 + digit(chars[1])?);
    }
    None
}

/// Parse a duration string into seconds: `"30s"` -> 30, `"30m"` -> 1800, `"2h"` -> 7200,
/// `"1d"` -> 86400, bare `"hour"` -> 3600, `"half hour"` -> 1800, or Chinese `"5分钟"`, `"半小时"`, `"两小时"`.
pub fn parse_duration_secs(raw: &str) -> Result<u64, RpcError> {
    let norm = normalize_nl_text(raw);
    let s = norm.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(RpcError::invalid_params("duration cannot be empty"));
    }
    if matches!(
        s.as_str(),
        "half hour" | "half an hour" | "0.5h" | "0.5hr" | "0.5 hour" | "0.5 hours" | "半小时" | "半个小时"
    ) {
        return Ok(1800);
    }
    if matches!(s.as_str(), "quarter hour" | "a quarter hour" | "一刻钟") {
        return Ok(900);
    }
    if let Some(secs) = parse_zh_duration_secs(&s) {
        return Ok(secs);
    }
    let trimmed = s.strip_prefix("an ").or_else(|| s.strip_prefix("a ")).unwrap_or(&s).trim();
    let split_idx = trimmed.find(|c: char| !c.is_ascii_digit()).unwrap_or(trimmed.len());
    let (num_part, unit_part) = trimmed.split_at(split_idx);
    let unit = unit_part.trim();
    if unit.is_empty() {
        return Err(RpcError::invalid_params(format!(
            "invalid duration {raw:?}: include a unit like '30s', '30m', '2h', '1d', or '30分钟'"
        )));
    }
    let mult: u64 = match unit {
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86_400,
        _ => {
            return Err(RpcError::invalid_params(format!(
                "invalid duration {raw:?}: use '30s', '30m', '2h', '1d', '30分钟', or bare unit like 'hour'"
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

fn parse_zh_duration_secs(raw: &str) -> Option<u64> {
    let s: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if s.is_empty() {
        return None;
    }
    if matches!(s.as_str(), "半小时" | "半个小时") {
        return Some(1800);
    }
    if s == "一刻钟" {
        return Some(900);
    }
    let units: &[(&str, u64)] = &[
        ("秒钟", 1),
        ("秒", 1),
        ("分钟", 60),
        ("分", 60),
        ("个小时", 3600),
        ("小时", 3600),
        ("时", 3600),
        ("天", 86_400),
        ("日", 86_400),
    ];
    for &(suffix, mult) in units {
        if let Some(prefix) = s.strip_suffix(suffix) {
            let clean_prefix = prefix.trim_end_matches('个');
            let val = if clean_prefix.is_empty() {
                1
            } else if clean_prefix == "半" && mult == 3600 {
                return Some(1800);
            } else {
                parse_small_num(clean_prefix)?
            };
            if val == 0 {
                return None;
            }
            return val.checked_mul(mult);
        }
    }
    None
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

fn weekday_to_num(tok: &str) -> Option<u8> {
    match tok {
        "sunday" | "sun" | "sundays" => Some(0),
        "monday" | "mon" | "mondays" => Some(1),
        "tuesday" | "tue" | "tues" | "tuesdays" => Some(2),
        "wednesday" | "wed" | "weds" | "wednesdays" => Some(3),
        "thursday" | "thu" | "thur" | "thurs" | "thursdays" => Some(4),
        "friday" | "fri" | "fridays" => Some(5),
        "saturday" | "sat" | "saturdays" => Some(6),
        _ => None,
    }
}

fn weekday_to_cron(tok: &str) -> Option<&'static str> {
    match weekday_to_num(tok)? {
        0 => Some("0"),
        1 => Some("1"),
        2 => Some("2"),
        3 => Some("3"),
        4 => Some("4"),
        5 => Some("5"),
        6 => Some("6"),
        _ => None,
    }
}

fn zh_weekday_char_to_num(ch: char) -> Option<u8> {
    match ch {
        '日' | '天' | '7' | '0' => Some(0),
        '一' | '1' => Some(1),
        '二' | '2' => Some(2),
        '三' | '3' => Some(3),
        '四' | '4' => Some(4),
        '五' | '5' => Some(5),
        '六' | '6' => Some(6),
        _ => None,
    }
}

fn dayspec_to_cron(tok: &str) -> Option<&'static str> {
    match tok {
        "day" | "daily" | "everyday" | "morning" | "afternoon" | "evening" | "night" => Some("*"),
        "weekday" | "weekdays" | "workday" | "workdays" => Some("1-5"),
        "weekend" | "weekends" => Some("0,6"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DayPeriod {
    None,
    EarlyMorning, // 凌晨
    Morning,      // 早上 / 上午 / morning
    Noon,         // 中午
    Afternoon,    // 下午 / afternoon
    Evening,      // 晚上 / 傍晚 / 今晚 / evening / night
}

impl DayPeriod {
    fn adjust_hour(self, hour: u8) -> Option<u8> {
        match self {
            Self::None => (hour <= 23).then_some(hour),
            Self::EarlyMorning => {
                if hour == 12 {
                    Some(0)
                } else if hour <= 11 {
                    Some(hour)
                } else {
                    None
                }
            }
            Self::Morning => (hour <= 12).then_some(hour),
            Self::Noon => match hour {
                11..=13 => Some(hour),
                1..=2 => Some(hour + 12),
                _ => None,
            },
            Self::Afternoon => match hour {
                1..=11 => Some(hour + 12),
                12..=18 => Some(hour),
                _ => None,
            },
            Self::Evening => match hour {
                1..=11 => Some(hour + 12),
                12 => Some(0),
                13..=23 => Some(hour),
                _ => None,
            },
        }
    }
}

fn parse_clock_time_with_period(raw: &str, default_period: DayPeriod) -> Option<(u8, u8)> {
    let norm = normalize_nl_text(raw);
    let trimmed = norm.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Try Chinese clock phrases first (e.g. "早上9点半", "下午3点15分", "晚上8点", "中午12点", "09:30").
    if let Some(t) = parse_zh_clock_time(trimmed, default_period) {
        return Some(t);
    }

    let t: String = trimmed.to_ascii_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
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
    } else if default_period != DayPeriod::None {
        hour = default_period.adjust_hour(hour)?;
    }
    if hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

fn parse_clock_time(raw: &str) -> Option<(u8, u8)> {
    parse_clock_time_with_period(raw, DayPeriod::None)
}

fn strip_zh_period(raw: &str) -> (DayPeriod, &str) {
    let s = raw.trim();
    let prefixes: &[(&str, DayPeriod)] = &[
        ("凌晨", DayPeriod::EarlyMorning),
        ("清晨", DayPeriod::Morning),
        ("早晨", DayPeriod::Morning),
        ("早上", DayPeriod::Morning),
        ("上午", DayPeriod::Morning),
        ("早", DayPeriod::Morning),
        ("中午", DayPeriod::Noon),
        ("午后", DayPeriod::Afternoon),
        ("下午", DayPeriod::Afternoon),
        ("傍晚", DayPeriod::Evening),
        ("晚上", DayPeriod::Evening),
        ("夜间", DayPeriod::Evening),
        ("夜里", DayPeriod::Evening),
        ("晚", DayPeriod::Evening),
    ];
    for &(pfx, period) in prefixes {
        if let Some(rest) = s.strip_prefix(pfx) {
            return (period, rest.trim());
        }
    }
    (DayPeriod::None, s)
}

fn parse_zh_clock_time(raw: &str, default_period: DayPeriod) -> Option<(u8, u8)> {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }
    if matches!(compact.as_str(), "午夜" | "半夜" | "零点" | "凌晨零点") {
        return Some((0, 0));
    }
    if matches!(compact.as_str(), "正午" | "中午" | "中午12点" | "中午十二点") {
        return Some((12, 0));
    }
    let (found_period, rest) = strip_zh_period(&compact);
    let period = if found_period != DayPeriod::None { found_period } else { default_period };
    if rest.is_empty() {
        return None;
    }
    // Format: `<period> HH:MM` (e.g. `早上09:30`, `下午3:30`)
    if let Some((h_s, m_s)) = rest.split_once(':') {
        let h_raw = parse_small_num(h_s)?;
        if m_s.len() != 2 || !m_s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let m: u8 = m_s.parse().ok()?;
        let h = period.adjust_hour(u8::try_from(h_raw).ok()?)?;
        return (h <= 23 && m <= 59).then_some((h, m));
    }
    // Format: `<hour>点[半|一刻|三刻|<min>分|整|<min>]` or `<hour>时...`
    let sep = rest.find('点').or_else(|| rest.find('时'))?;
    let sep_len = rest[sep..].chars().next()?.len_utf8();
    let h_part = &rest[..sep];
    let m_part = &rest[sep + sep_len..];
    let h_raw = parse_small_num(h_part)?;
    let minute: u8 = match m_part {
        "" | "整" | "钟" => 0,
        "半" => 30,
        "一刻" => 15,
        "三刻" => 45,
        other => {
            let clean = other.trim_end_matches('钟').trim_end_matches('分');
            let m_val = parse_small_num(clean)?;
            u8::try_from(m_val).ok()?
        }
    };
    let hour = period.adjust_hour(u8::try_from(h_raw).ok()?)?;
    (hour <= 23 && minute <= 59).then_some((hour, minute))
}

fn parse_ordinal_dom(tok: &str) -> Option<u8> {
    let clean = tok
        .trim()
        .trim_end_matches("st")
        .trim_end_matches("nd")
        .trim_end_matches("rd")
        .trim_end_matches("th")
        .trim_end_matches('号')
        .trim_end_matches('日');
    let n = parse_small_num(clean)?;
    let d = u8::try_from(n).ok()?;
    (1..=31).contains(&d).then_some(d)
}

fn format_times_to_cron(times: &[(u8, u8)], dom: &str, dow: &str) -> Option<String> {
    if times.is_empty() {
        return None;
    }
    let first_min = times[0].1;
    if !times.iter().all(|&(_, m)| m == first_min) {
        return None;
    }
    let mut hours: Vec<u8> = Vec::new();
    for &(h, _) in times {
        if !hours.contains(&h) {
            hours.push(h);
        }
    }
    hours.sort_unstable();
    let hour_str = hours.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    Some(format!("{first_min} {hour_str} {dom} * {dow}"))
}

/// Parse one or more clock times (e.g. `"9am and 6pm"`, `"9:00, 14:00, 18:00"`, `"早晚9点"`, `"早上9点和晚上6点"`).
fn parse_clock_time_list(raw: &str, default_period: DayPeriod) -> Option<Vec<(u8, u8)>> {
    let norm = normalize_nl_text(raw);
    let s = norm.trim();
    if s.is_empty() {
        return None;
    }
    // Special Chinese shorthand: "早晚9点" / "早晚8点半" -> 09:00 & 21:00
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(rest) = compact.strip_prefix("早晚")
        && let Some((h, m)) = parse_zh_clock_time(rest, DayPeriod::Morning)
        && h <= 11
    {
        return Some(vec![(h, m), (h + 12, m)]);
    }

    // Try single clock time first.
    if let Some(one) = parse_clock_time_with_period(s, default_period) {
        return Some(vec![one]);
    }

    // Split on English "and" / "," or Chinese "和" / "及" / "与" / ",".
    let replaced = s.replace(" and ", ",").replace(" AND ", ",").replace(['和', '及', '与'], ",");
    let parts: Vec<&str> = replaced.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        out.push(parse_clock_time_with_period(part, default_period)?);
    }
    Some(out)
}

/// Convert `<when> [at] <time(s)>` (e.g. `"monday 9am"`, `"weekdays at 09:30"`,
/// `"mon-fri at 9am"`, `"every morning at 8:30"`, `"daily at 9am and 6pm"`,
/// `"monthly on the 15th at 10:00"`) into a canonical 5-field cron expression.
fn natural_every_to_cron(rest: &str) -> Option<String> {
    let cleaned = normalize_nl_text(rest).to_ascii_lowercase().replace(',', " , ");
    let raw_tokens: Vec<&str> = cleaned.split_whitespace().collect();
    if raw_tokens.is_empty() {
        return None;
    }

    // Monthly English forms:
    // "month on the 1st at 9am", "monthly on 15 at 10:30", "1st of every month at 9am", "1st of month at 9am"
    if let Some(expr) = parse_en_monthly_to_cron(&raw_tokens) {
        return Some(expr);
    }

    // Strip pure punctuation separators for weekday scanning while retaining time tokens.
    let tokens: Vec<&str> = raw_tokens.iter().copied().filter(|&t| t != ",").collect();
    if tokens.is_empty() {
        return None;
    }

    let mut default_period = DayPeriod::None;
    let (dow, idx) = if let Some((a, b)) = tokens[0].split_once('-')
        && let (Some(d1), Some(d2)) = (weekday_to_num(a), weekday_to_num(b))
        && d1 <= d2
    {
        (format!("{d1}-{d2}"), 1usize)
    } else if tokens.len() >= 3
        && matches!(tokens[1], "to" | "through" | "thru" | "-")
        && let (Some(d1), Some(d2)) = (weekday_to_num(tokens[0]), weekday_to_num(tokens[2]))
        && d1 <= d2
    {
        (format!("{d1}-{d2}"), 3usize)
    } else if let Some(d) = dayspec_to_cron(tokens[0]) {
        default_period = match tokens[0] {
            "morning" => DayPeriod::Morning,
            "afternoon" => DayPeriod::Afternoon,
            "evening" | "night" => DayPeriod::Evening,
            _ => DayPeriod::None,
        };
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

    // Preserve commas in the remaining time portion so `"weekdays at 9:00, 14:00"` works.
    let mut rem_idx = 0usize;
    let mut seen_non_comma = 0usize;
    while rem_idx < raw_tokens.len() && seen_non_comma < idx {
        if raw_tokens[rem_idx] != "," {
            seen_non_comma += 1;
        }
        rem_idx += 1;
    }
    let mut time_tokens = &raw_tokens[rem_idx..];
    while matches!(time_tokens.first(), Some(&",") | Some(&"at") | Some(&"on")) {
        time_tokens = &time_tokens[1..];
    }
    if time_tokens.is_empty() {
        return None;
    }

    // Time-window interval: `weekdays 9am-6pm every 2h` / `weekdays 9:00 to 18:00 every 30m`
    if let Some(expr) = parse_en_time_window_cron(&dow, time_tokens) {
        return Some(expr);
    }

    let time_str = time_tokens.join(" ");
    let times = parse_clock_time_list(&time_str, default_period)?;
    format_times_to_cron(&times, "*", &dow)
}

fn parse_en_monthly_to_cron(tokens: &[&str]) -> Option<String> {
    let clean: Vec<&str> = tokens.iter().copied().filter(|&t| t != ",").collect();
    if clean.len() < 3 {
        return None;
    }
    // Pattern A: `month|monthly [on] [the] [day] <dom> [at] <time>`
    if matches!(clean[0], "month" | "monthly") {
        let mut i = 1usize;
        while i < clean.len() && matches!(clean[i], "on" | "the" | "day") {
            i += 1;
        }
        let dom = parse_ordinal_dom(*clean.get(i)?)?;
        i += 1;
        if clean.get(i) == Some(&"at") {
            i += 1;
        }
        let time_str = clean.get(i..)?.join(" ");
        let times = parse_clock_time_list(&time_str, DayPeriod::None)?;
        return format_times_to_cron(&times, &dom.to_string(), "*");
    }
    // Pattern B: `<dom> of [every] month [at] <time>`
    if let Some(dom) = parse_ordinal_dom(clean[0])
        && clean.get(1) == Some(&"of")
    {
        let mut i = 2usize;
        if clean.get(i) == Some(&"every") || clean.get(i) == Some(&"each") {
            i += 1;
        }
        if clean.get(i) != Some(&"month") {
            return None;
        }
        i += 1;
        if clean.get(i) == Some(&"at") {
            i += 1;
        }
        let time_str = clean.get(i..)?.join(" ");
        let times = parse_clock_time_list(&time_str, DayPeriod::None)?;
        return format_times_to_cron(&times, &dom.to_string(), "*");
    }
    None
}

fn parse_en_time_window_cron(dow: &str, tokens: &[&str]) -> Option<String> {
    let every_pos = tokens.iter().position(|&t| t == "every")?;
    let window_tokens = &tokens[..every_pos];
    let dur_tokens = &tokens[every_pos + 1..];
    if window_tokens.is_empty() || dur_tokens.is_empty() {
        return None;
    }
    let window_joined = window_tokens.join(" ");
    let window_trimmed = window_joined.strip_prefix("from ").unwrap_or(&window_joined).trim();
    let (start_s, end_s) = window_trimmed.split_once(" to ").or_else(|| window_trimmed.split_once('-'))?;
    let (h1, m1) = parse_clock_time(start_s)?;
    let (h2, m2) = parse_clock_time(end_s)?;
    if m1 != 0 || m2 != 0 || h1 >= h2 {
        return None;
    }
    let step_secs = parse_duration_secs(&dur_tokens.join(" ")).ok()?;
    build_window_step_cron(dow, h1, h2, step_secs)
}

fn build_window_step_cron(dow: &str, h1: u8, h2: u8, step_secs: u64) -> Option<String> {
    if h1 >= h2 || h2 > 23 {
        return None;
    }
    if step_secs >= 3600 && step_secs.is_multiple_of(3600) {
        let step_h = step_secs / 3600;
        if step_h == 1 {
            return Some(format!("0 {h1}-{h2} * * {dow}"));
        }
        if step_h <= 12 {
            return Some(format!("0 {h1}-{h2}/{step_h} * * {dow}"));
        }
    } else if step_secs >= 60 && step_secs.is_multiple_of(60) {
        let step_m = step_secs / 60;
        if step_m < 60 && 60u64.is_multiple_of(step_m) {
            return Some(format!("*/{step_m} {h1}-{h2} * * {dow}"));
        }
    }
    None
}

fn strip_zh_trailing_action(s: &str) -> &str {
    let mut cur = s.trim();
    for suffix in ["执行一次", "运行一次", "触发一次", "提醒一次", "提醒我", "执行", "运行", "触发", "一次"]
    {
        if let Some(stripped) = cur.strip_suffix(suffix) {
            let trimmed = stripped.trim();
            if !trimmed.is_empty() {
                cur = trimmed;
            }
        }
    }
    cur
}

/// Parse Chinese day-of-week specifier prefix, returning `(cron_dow, rest)`.
fn parse_zh_day_prefix(raw: &str) -> Option<(String, &str)> {
    let s = raw.trim();
    for &(pfx, dow) in &[
        ("每个工作日", "1-5"),
        ("每工作日", "1-5"),
        ("工作日", "1-5"),
        ("每个周末", "0,6"),
        ("每周末", "0,6"),
        ("周末", "0,6"),
        ("周六日", "0,6"),
        ("周六和周日", "0,6"),
        ("每天", "*"),
        ("每日", "*"),
        ("每晚", "*"),
        ("每早", "*"),
    ] {
        if let Some(rest) = s.strip_prefix(pfx) {
            // Preserve implicit period for "每晚" / "每早" by keeping a synthetic prefix handled by caller.
            if pfx == "每晚" || pfx == "每早" {
                return None;
            }
            return Some((dow.to_string(), rest.trim()));
        }
    }

    // Weekday range or list starting with optional `每` + `周|星期|礼拜`.
    let body = s.strip_prefix('每').unwrap_or(s).trim();
    let after_wk =
        body.strip_prefix("星期").or_else(|| body.strip_prefix("礼拜")).or_else(|| body.strip_prefix('周'))?;

    let mut chars = after_wk.char_indices().peekable();
    let first_ch = chars.next()?.1;
    let first_day = zh_weekday_char_to_num(first_ch)?;
    let mut consumed = first_ch.len_utf8();

    // Check range: `周一到周五`, `周一至周五`, `周一-周五`
    let after_first = &after_wk[consumed..];
    let after_first_trim = after_first.trim_start();
    let lead_ws = after_first.len() - after_first_trim.len();
    for sep in ["到", "至", "-"] {
        if let Some(rhs) = after_first_trim.strip_prefix(sep) {
            let rhs_trim = rhs.trim_start();
            let rhs_clean = rhs_trim
                .strip_prefix("星期")
                .or_else(|| rhs_trim.strip_prefix("礼拜"))
                .or_else(|| rhs_trim.strip_prefix('周'))
                .unwrap_or(rhs_trim);
            if let Some(end_ch) = rhs_clean.chars().next()
                && let Some(end_day) = zh_weekday_char_to_num(end_ch)
            {
                let end_offset = (rhs_clean.as_ptr() as usize - after_wk.as_ptr() as usize) + end_ch.len_utf8();
                let dow = if first_day <= end_day {
                    format!("{first_day}-{end_day}")
                } else if end_day == 0 {
                    format!("{first_day}-6,0")
                } else {
                    return None;
                };
                return Some((dow, after_wk[end_offset..].trim()));
            }
        }
    }

    // Check list: `周一,三,五`, `周一和周三`, `周一 周三 周五`
    let mut days = vec![first_day];
    let mut pos = consumed + lead_ws;
    loop {
        let slice = &after_wk[pos..];
        let trimmed = slice.trim_start();
        let ws = slice.len() - trimmed.len();
        let after_sep = trimmed
            .strip_prefix(',')
            .or_else(|| trimmed.strip_prefix('和'))
            .or_else(|| trimmed.strip_prefix('与'))
            .or_else(|| trimmed.strip_prefix('及'));
        let (candidate, had_sep) = match after_sep {
            Some(r) => (r.trim_start(), true),
            None if ws > 0 => (trimmed, false),
            None => break,
        };
        let (after_wk2, has_wk_pfx) = if let Some(r) = candidate.strip_prefix("星期") {
            (r, true)
        } else if let Some(r) = candidate.strip_prefix("礼拜") {
            (r, true)
        } else if let Some(r) = candidate.strip_prefix('周') {
            (r, true)
        } else {
            (candidate, false)
        };
        if !had_sep && !has_wk_pfx {
            break;
        }
        let Some(ch) = after_wk2.chars().next() else {
            break;
        };
        let Some(d) = zh_weekday_char_to_num(ch) else {
            break;
        };
        // Avoid consuming a bare clock digit like "周一 9点" (9 isn't a weekday, but "周一 5点" could be!).
        let next_after = &after_wk2[ch.len_utf8()..];
        if ch.is_ascii_digit() && !has_wk_pfx {
            break;
        }
        if !has_wk_pfx && (next_after.starts_with('点') || next_after.starts_with('时') || next_after.starts_with(':'))
        {
            break;
        }
        if !days.contains(&d) {
            days.push(d);
        }
        pos = (after_wk2.as_ptr() as usize - after_wk.as_ptr() as usize) + ch.len_utf8();
        consumed = pos;
    }

    let dow = days.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    Some((dow, after_wk[consumed..].trim()))
}

/// Parse Chinese time-window step interval like `9点到18点 每2小时` or `9:00-18:00每30分钟`.
fn parse_zh_time_window_cron(dow: &str, raw: &str) -> Option<String> {
    let s = raw.trim();
    let every_pos = s.find("每隔").or_else(|| s.find('每'))?;
    let window_part = s[..every_pos].trim();
    let step_raw = s[every_pos..].strip_prefix("每隔").or_else(|| s[every_pos..].strip_prefix('每'))?.trim();
    if window_part.is_empty() || step_raw.is_empty() {
        return None;
    }
    let window_clean = window_part.strip_prefix('从').unwrap_or(window_part).trim();
    let (s1, s2) = window_clean
        .split_once('到')
        .or_else(|| window_clean.split_once('至'))
        .or_else(|| window_clean.split_once('-'))?;
    let (h1, m1) = parse_clock_time(s1)?;
    let (h2, m2) = parse_clock_time(s2)?;
    if m1 != 0 || m2 != 0 || h1 >= h2 {
        return None;
    }
    let step_secs = parse_duration_secs(step_raw).ok()?;
    build_window_step_cron(dow, h1, h2, step_secs)
}

fn parse_zh_natural_schedule(original: &str, now_ms: u64, tz: &TimeZone) -> Option<CronSchedule> {
    let norm = normalize_nl_text(original);
    let cleaned = strip_zh_trailing_action(&norm);
    if cleaned.is_empty() {
        return None;
    }

    // 1) Chinese relative one-shot delay: "10分钟后", "半小时后", "2小时之后"
    for suffix in ["之后", "以后", "后"] {
        if let Some(dur) = cleaned.strip_suffix(suffix)
            && !dur.trim().is_empty()
            && let Ok(secs) = parse_duration_secs(dur)
        {
            let run_at_ms = now_ms.saturating_add(secs.saturating_mul(1000));
            let run_at = format_iso_ms(run_at_ms, tz);
            return Some(CronSchedule {
                kind: CronScheduleKind::Once,
                display: original.to_string(),
                expr: None,
                every_secs: None,
                run_at_ms: Some(run_at_ms),
                run_at: Some(run_at),
            });
        }
    }

    // 2) Chinese calendar one-shot: "今天下午6点", "今晚8点", "明天早上9点", "后天 10:30"
    let cal_prefixes: &[(&str, i64, DayPeriod)] = &[
        ("今天", 0, DayPeriod::None),
        ("今日", 0, DayPeriod::None),
        ("今晚", 0, DayPeriod::Evening),
        ("明天", 1, DayPeriod::None),
        ("明日", 1, DayPeriod::None),
        ("明早", 1, DayPeriod::Morning),
        ("明晚", 1, DayPeriod::Evening),
        ("后天", 2, DayPeriod::None),
    ];
    for &(pfx, day_off, def_period) in cal_prefixes {
        if let Some(rest) = cleaned.strip_prefix(pfx) {
            let (hour, minute) = parse_clock_time_with_period(rest.trim(), def_period)?;
            let run_at_ms = resolve_relative_day_time_ms(now_ms, tz, day_off, hour, minute)?;
            let run_at = format_iso_ms(run_at_ms, tz);
            return Some(CronSchedule {
                kind: CronScheduleKind::Once,
                display: original.to_string(),
                expr: None,
                every_secs: None,
                run_at_ms: Some(run_at_ms),
                run_at: Some(run_at),
            });
        }
    }

    // 3) Chinese monthly: "每月1号 9点", "每个月15日早上10:30"
    if let Some(rest) = cleaned.strip_prefix("每个月").or_else(|| cleaned.strip_prefix("每月")) {
        let rest = rest.trim();
        if let Some(sep_idx) = rest.find('号').or_else(|| rest.find('日')) {
            let dom_part = &rest[..sep_idx];
            let sep_len = rest[sep_idx..].chars().next()?.len_utf8();
            let time_part = rest[sep_idx + sep_len..].trim();
            if let Some(dom) = parse_ordinal_dom(dom_part)
                && let Some(times) = parse_clock_time_list(time_part, DayPeriod::None)
                && let Some(expr) = format_times_to_cron(&times, &dom.to_string(), "*")
                && CronExpr::parse(&expr).is_ok()
            {
                return Some(CronSchedule {
                    kind: CronScheduleKind::Cron,
                    display: original.to_string(),
                    expr: Some(expr),
                    every_secs: None,
                    run_at_ms: None,
                    run_at: None,
                });
            }
        }
    }

    // 4) Shorthand "每晚8点" / "每早9点"
    for &(pfx, period) in &[("每晚", DayPeriod::Evening), ("每早", DayPeriod::Morning)] {
        if let Some(rest) = cleaned.strip_prefix(pfx)
            && let Some(times) = parse_clock_time_list(rest.trim(), period)
            && let Some(expr) = format_times_to_cron(&times, "*", "*")
            && CronExpr::parse(&expr).is_ok()
        {
            return Some(CronSchedule {
                kind: CronScheduleKind::Cron,
                display: original.to_string(),
                expr: Some(expr),
                every_secs: None,
                run_at_ms: None,
                run_at: None,
            });
        }
    }

    // 5) Chinese recurring day prefix + time-window OR clock time(s)
    if let Some((dow, rest)) = parse_zh_day_prefix(cleaned)
        && !rest.is_empty()
    {
        if let Some(expr) = parse_zh_time_window_cron(&dow, rest)
            && CronExpr::parse(&expr).is_ok()
        {
            return Some(CronSchedule {
                kind: CronScheduleKind::Cron,
                display: original.to_string(),
                expr: Some(expr),
                every_secs: None,
                run_at_ms: None,
                run_at: None,
            });
        }
        if let Some(times) = parse_clock_time_list(rest, DayPeriod::None)
            && let Some(expr) = format_times_to_cron(&times, "*", &dow)
            && CronExpr::parse(&expr).is_ok()
        {
            return Some(CronSchedule {
                kind: CronScheduleKind::Cron,
                display: original.to_string(),
                expr: Some(expr),
                every_secs: None,
                run_at_ms: None,
                run_at: None,
            });
        }
    }

    // 6) Bare Chinese time-window interval: "9点到18点每2小时"
    if let Some(expr) = parse_zh_time_window_cron("*", cleaned)
        && CronExpr::parse(&expr).is_ok()
    {
        return Some(CronSchedule {
            kind: CronScheduleKind::Cron,
            display: original.to_string(),
            expr: Some(expr),
            every_secs: None,
            run_at_ms: None,
            run_at: None,
        });
    }

    // 7) Chinese interval: "每5分钟", "每隔30分钟", "每半小时", "每小时", "每2小时", "每天"
    if let Some(dur) = cleaned.strip_prefix("每隔").or_else(|| cleaned.strip_prefix('每'))
        && !dur.trim().is_empty()
        && let Ok(secs) = parse_duration_secs(dur.trim())
    {
        return Some(CronSchedule {
            kind: CronScheduleKind::Interval,
            display: original.to_string(),
            expr: None,
            every_secs: Some(secs),
            run_at_ms: None,
            run_at: None,
        });
    }

    None
}

fn resolve_relative_day_time_ms(now_ms: u64, tz: &TimeZone, day_offset: i64, hour: u8, minute: u8) -> Option<u64> {
    let now_secs = (now_ms / 1000) as i64;
    let off = tz.offset_at(now_secs);
    let local_now = civil_from_unix_secs(now_secs + off as i64);
    let target_days = days_from_civil(local_now.year, local_now.month, local_now.day) + day_offset;
    let (year, month, day) = civil_from_days(target_days);
    let wall = CivilDateTime { year, month, day, hour, minute, second: 0 };
    let utc_secs = tz.wall_to_utc(wall);
    (utc_secs >= 0).then_some((utc_secs as u64) * 1000)
}

fn parse_en_relative_day_once(original: &str, lower: &str, now_ms: u64, tz: &TimeZone) -> Option<CronSchedule> {
    let prefixes: &[(&str, i64, DayPeriod)] =
        &[("today ", 0, DayPeriod::None), ("tonight ", 0, DayPeriod::Evening), ("tomorrow ", 1, DayPeriod::None)];
    for &(pfx, day_off, period) in prefixes {
        if let Some(rest) = lower.strip_prefix(pfx) {
            let clean = rest.trim().strip_prefix("at ").unwrap_or(rest.trim()).trim();
            let (hour, minute) = parse_clock_time_with_period(clean, period)?;
            let run_at_ms = resolve_relative_day_time_ms(now_ms, tz, day_off, hour, minute)?;
            let run_at = format_iso_ms(run_at_ms, tz);
            return Some(CronSchedule {
                kind: CronScheduleKind::Once,
                display: original.to_string(),
                expr: None,
                every_secs: None,
                run_at_ms: Some(run_at_ms),
                run_at: Some(run_at),
            });
        }
    }
    None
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

/// Parse any supported schedule string (manual-only, interval, one-shot delay, Chinese/English natural language,
/// 5-field cron or `@alias`, or ISO-8601 timestamp).
pub fn parse_schedule(raw: &str, now_ms: u64, tz: &TimeZone) -> Result<CronSchedule, RpcError> {
    let original = raw.trim();
    if original.is_empty() {
        return Err(RpcError::invalid_params("schedule cannot be empty"));
    }
    let lower = original.to_ascii_lowercase();
    let compact_lower: String = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    let compact_zh: String = original.chars().filter(|c| !c.is_whitespace()).collect();

    // Manual-only trigger (no automatic execution time).
    if matches!(
        compact_lower.as_str(),
        "manual"
            | "manually"
            | "manual only"
            | "manual-only"
            | "manual_only"
            | "on-demand"
            | "on demand"
            | "ondemand"
            | "none"
    ) || matches!(
        compact_zh.as_str(),
        "手动"
            | "手动执行"
            | "仅手动"
            | "仅手动执行"
            | "手动触发"
            | "仅手动触发"
            | "按需"
            | "按需执行"
            | "不定时"
            | "无定时"
    ) {
        return Ok(CronSchedule {
            kind: CronScheduleKind::Manual,
            display: original.to_string(),
            expr: None,
            every_secs: None,
            run_at_ms: None,
            run_at: None,
        });
    }

    // Standard cron macro aliases & single-word cadence aliases.
    if let Some(expr) = match lower.as_str() {
        "@hourly" | "hourly" => Some("0 * * * *"),
        "@daily" | "@midnight" | "daily" => Some("0 0 * * *"),
        "@weekly" | "weekly" => Some("0 0 * * 0"),
        "@monthly" | "monthly" => Some("0 0 1 * *"),
        "@yearly" | "@annually" | "yearly" | "annually" => Some("0 0 1 1 *"),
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

    // Re-parse our own formatted `"once at YYYY-MM-DD HH:MM"` display string cleanly.
    if let Some(ts) = lower.strip_prefix("once at ") {
        let run_at_ms = parse_iso_timestamp_ms(ts.trim(), tz)?;
        let run_at = format_iso_ms(run_at_ms, tz);
        let disp_len = if run_at.get(17..19) == Some("00") { 16 } else { 19 };
        return Ok(CronSchedule {
            kind: CronScheduleKind::Once,
            display: format!("once at {}", &run_at[..disp_len.min(run_at.len())].replace('T', " ")),
            expr: None,
            every_secs: None,
            run_at_ms: Some(run_at_ms),
            run_at: Some(run_at),
        });
    }
    if let Some(delay) = lower.strip_prefix("once in ") {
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

    // Chinese natural language schedules ("每天早上9点", "工作日 9:30", "每30分钟", "10分钟后", "明天上午10点", ...).
    if let Some(zh_sched) = parse_zh_natural_schedule(original, now_ms, tz) {
        return Ok(zh_sched);
    }

    // English relative one-shot calendar day + clock ("tomorrow at 9am", "today at 18:00", "tonight 9pm").
    if let Some(once_sched) = parse_en_relative_day_once(original, &lower, now_ms, tz) {
        return Ok(once_sched);
    }

    // Natural day/time phrase ("every monday 9am", "weekdays at 9am", "mon-fri 9am-6pm every 2h") or "every <duration>".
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
        let disp_len = if run_at.get(17..19) == Some("00") { 16 } else { 19 };
        return Ok(CronSchedule {
            kind: CronScheduleKind::Once,
            display: format!("once at {}", &run_at[..disp_len.min(run_at.len())].replace('T', " ")),
            expr: None,
            every_secs: None,
            run_at_ms: Some(run_at_ms),
            run_at: Some(run_at),
        });
    }

    // Explicit one-shot delay: "in 30m", "in 2h", "in 10s", "in half an hour".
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
        "invalid schedule {original:?}: use 'manual'/'手动执行', natural language ('每天早上9点', '工作日 9:30', '每30分钟', '10分钟后', \
         'weekdays at 9am', 'every 2h', 'tomorrow at 9am'), 5-field cron ('0 9 * * *'), or ISO-8601 ('2026-12-01T09:00:00')"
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
        CronScheduleKind::Manual => None,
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
        CronScheduleKind::Once | CronScheduleKind::Manual => None,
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
    if matches!(schedule.kind, CronScheduleKind::Once | CronScheduleKind::Manual) {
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

    #[test]
    fn parses_chinese_and_extended_english_natural_language_schedules() {
        let tz = TimeZone::Fixed(8 * 3600); // UTC+8
        // 2026-12-01 11:00:00+08:00 (Tuesday)
        let now_ms = parse_iso_timestamp_ms("2026-12-01T11:00:00+08:00", &tz).unwrap();

        // Chinese intervals
        let z1 = parse_schedule("每5分钟", now_ms, &tz).unwrap();
        assert_eq!(z1.kind, CronScheduleKind::Interval);
        assert_eq!(z1.every_secs, Some(300));
        assert_eq!(z1.display, "每5分钟");

        let z2 = parse_schedule("每隔半小时", now_ms, &tz).unwrap();
        assert_eq!(z2.kind, CronScheduleKind::Interval);
        assert_eq!(z2.every_secs, Some(1800));

        let z3 = parse_schedule("每两小时", now_ms, &tz).unwrap();
        assert_eq!(z3.kind, CronScheduleKind::Interval);
        assert_eq!(z3.every_secs, Some(7200));

        // Chinese relative one-shot
        let z4 = parse_schedule("10分钟后", now_ms, &tz).unwrap();
        assert_eq!(z4.kind, CronScheduleKind::Once);
        assert_eq!(z4.run_at_ms, Some(now_ms + 600_000));

        let z5 = parse_schedule("半小时后", now_ms, &tz).unwrap();
        assert_eq!(z5.kind, CronScheduleKind::Once);
        assert_eq!(z5.run_at_ms, Some(now_ms + 1_800_000));

        // Chinese calendar one-shot
        let z6 = parse_schedule("明天早上9点半", now_ms, &tz).unwrap();
        assert_eq!(z6.kind, CronScheduleKind::Once);
        assert_eq!(z6.run_at.as_deref(), Some("2026-12-02T09:30:00+08:00"));

        let z7 = parse_schedule("今晚8点", now_ms, &tz).unwrap();
        assert_eq!(z7.kind, CronScheduleKind::Once);
        assert_eq!(z7.run_at.as_deref(), Some("2026-12-01T20:00:00+08:00"));

        // Chinese daily / weekday / weekend / weekly / monthly
        let z8 = parse_schedule("每天早上9点", now_ms, &tz).unwrap();
        assert_eq!(z8.expr.as_deref(), Some("0 9 * * *"));

        let z9 = parse_schedule("每个工作日 9:30", now_ms, &tz).unwrap();
        assert_eq!(z9.expr.as_deref(), Some("30 9 * * 1-5"));

        let z10 = parse_schedule("周一到周五 下午3点15分", now_ms, &tz).unwrap();
        assert_eq!(z10.expr.as_deref(), Some("15 15 * * 1-5"));

        let z11 = parse_schedule("每周一、三、五 14:00", now_ms, &tz).unwrap();
        assert_eq!(z11.expr.as_deref(), Some("0 14 * * 1,3,5"));

        let z12 = parse_schedule("每天早晚9点执行", now_ms, &tz).unwrap();
        assert_eq!(z12.expr.as_deref(), Some("0 9,21 * * *"));

        let z13 = parse_schedule("每月15号上午10点半", now_ms, &tz).unwrap();
        assert_eq!(z13.expr.as_deref(), Some("30 10 15 * *"));

        let z14 = parse_schedule("工作日 9点到18点每2小时", now_ms, &tz).unwrap();
        assert_eq!(z14.expr.as_deref(), Some("0 9-18/2 * * 1-5"));

        let z15 = parse_schedule("工作日 9:00-18:00 每30分钟", now_ms, &tz).unwrap();
        assert_eq!(z15.expr.as_deref(), Some("*/30 9-18 * * 1-5"));

        // Extended English natural language
        let e1 = parse_schedule("mon-fri at 9am", now_ms, &tz).unwrap();
        assert_eq!(e1.expr.as_deref(), Some("0 9 * * 1-5"));

        let e2 = parse_schedule("every day at 9am and 6pm", now_ms, &tz).unwrap();
        assert_eq!(e2.expr.as_deref(), Some("0 9,18 * * *"));

        let e3 = parse_schedule("weekdays 9am-6pm every 2h", now_ms, &tz).unwrap();
        assert_eq!(e3.expr.as_deref(), Some("0 9-18/2 * * 1-5"));

        let e4 = parse_schedule("monthly on the 1st at 9am", now_ms, &tz).unwrap();
        assert_eq!(e4.expr.as_deref(), Some("0 9 1 * *"));

        let e5 = parse_schedule("tomorrow at 9:30am", now_ms, &tz).unwrap();
        assert_eq!(e5.kind, CronScheduleKind::Once);
        assert_eq!(e5.run_at.as_deref(), Some("2026-12-02T09:30:00+08:00"));

        let e6 = parse_schedule("in half an hour", now_ms, &tz).unwrap();
        assert_eq!(e6.kind, CronScheduleKind::Once);
        assert_eq!(e6.run_at_ms, Some(now_ms + 1_800_000));

        let e7 = parse_schedule("once at 2026-12-02 09:00", now_ms, &tz).unwrap();
        assert_eq!(e7.kind, CronScheduleKind::Once);
        assert_eq!(e7.run_at.as_deref(), Some("2026-12-02T09:00:00+08:00"));
    }

    #[test]
    fn parses_manual_only_schedules_without_next_run_time() {
        let tz = TimeZone::Fixed(8 * 3600);
        let now_ms = 1_764_480_000_000;
        for raw in ["manual", "Manual Only", "on-demand", "手动", "手动执行", "仅手动执行", "按需执行", "不定时"]
        {
            let s = parse_schedule(raw, now_ms, &tz).unwrap();
            assert_eq!(s.kind, CronScheduleKind::Manual, "raw={raw}");
            assert!(s.is_manual());
            assert!(!s.is_recurring());
            assert_eq!(canonical_schedule_str(&s), "manual");
            assert_eq!(compute_next_run_ms(&s, now_ms, &tz), None);
            assert_eq!(schedule_cadence_secs(&s, now_ms, &tz), None);
        }
    }
}
