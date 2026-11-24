//! 日期时间的底层换算（无第三方依赖）。
//!
//! 表示：`unixMillis`（自 1970-01-01T00:00:00Z 起的毫秒）+ `offsetMinutes`（相对 UTC 的偏移）。
//! 公历换算用 Howard Hinnant 的 days_from_civil / civil_from_days。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millis: u32,
    pub weekday: u32,
}

pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as i64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn parts_of_i128(unix_millis: i128, offset_minutes: i128) -> Parts {
    parts_of(unix_millis as i64, offset_minutes as i64)
}

pub fn parts_of(unix_millis: i64, offset_minutes: i64) -> Parts {
    let local = unix_millis + offset_minutes * 60_000;
    let days = local.div_euclid(86_400_000);
    let ms_of_day = local.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    Parts {
        year,
        month,
        day,
        hour: (ms_of_day / 3_600_000) as u32,
        minute: ((ms_of_day / 60_000) % 60) as u32,
        second: ((ms_of_day / 1000) % 60) as u32,
        millis: (ms_of_day % 1000) as u32,
        // 1970-01-01 是星期四
        weekday: (days + 4).rem_euclid(7) as u32,
    }
}

pub fn to_millis(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32, millis: u32, offset_minutes: i64) -> i64 {
    let days = days_from_civil(year, month, day);
    let ms_of_day = (hour as i64) * 3_600_000
        + (minute as i64) * 60_000
        + (second as i64) * 1000
        + millis as i64;
    days * 86_400_000 + ms_of_day - offset_minutes * 60_000
}

fn pad(value: i128, width: usize) -> String {
    format!("{:0width$}", value, width = width)
}

pub fn iso_string(unix_millis: i128, offset_minutes: i128) -> String {
    let p = parts_of_i128(unix_millis, offset_minutes);
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let abs = offset_minutes.abs();
    format!(
        "{}-{}-{}T{}:{}:{}.{}{}{}:{}",
        pad(p.year as i128, 4),
        pad(p.month as i128, 2),
        pad(p.day as i128, 2),
        pad(p.hour as i128, 2),
        pad(p.minute as i128, 2),
        pad(p.second as i128, 2),
        pad(p.millis as i128, 3),
        sign,
        pad(abs as i128 / 60, 2),
        pad(abs as i128 % 60, 2)
    )
}

/// `toIso(true)`：UTC（偏移 0）写作 `Z`，其余偏移与 `zzz` 完全相同。
pub fn iso_string_with_zulu(unix_millis: i128, offset_minutes: i128, zulu: bool) -> String {
    if zulu && offset_minutes == 0 {
        let regular = iso_string(unix_millis, 0);
        // 去掉结尾的 "+00:00"（6 个字符）再换成 Z。
        let cut = regular.len().saturating_sub(6);
        format!("{}Z", &regular[..cut])
    } else {
        iso_string(unix_millis, offset_minutes)
    }
}

pub fn date_string(unix_millis: i128, offset_minutes: i128) -> String {
    let p = parts_of_i128(unix_millis, offset_minutes);
    format!(
        "{}-{}-{}",
        pad(p.year as i128, 4),
        pad(p.month as i128, 2),
        pad(p.day as i128, 2)
    )
}

pub fn time_string(unix_millis: i128, offset_minutes: i128) -> String {
    let p = parts_of_i128(unix_millis, offset_minutes);
    format!(
        "{}:{}:{}",
        pad(p.hour as i128, 2),
        pad(p.minute as i128, 2),
        pad(p.second as i128, 2)
    )
}

/// 原生后端（`henosis-rt`）与代码生成之间的稳定 ABI 编号。
///
/// 这些整数会写进生成的 C / LLVM 产物，改值等于破坏二进制兼容；
/// 单位、格式化种类与字段名的唯一事实源都在本模块。
pub const DURATION_UNIT_MS: i32 = 0;
pub const DURATION_UNIT_SECOND: i32 = 1;
pub const DURATION_UNIT_MINUTE: i32 = 2;
pub const DURATION_UNIT_HOUR: i32 = 3;
pub const DURATION_UNIT_DAY: i32 = 4;

pub fn duration_unit_code(unit: &str) -> Option<i32> {
    match unit {
        "ms" => Some(DURATION_UNIT_MS),
        "s" => Some(DURATION_UNIT_SECOND),
        "m" => Some(DURATION_UNIT_MINUTE),
        "h" => Some(DURATION_UNIT_HOUR),
        "d" => Some(DURATION_UNIT_DAY),
        _ => None,
    }
}

pub fn duration_unit_name(code: i32) -> Option<&'static str> {
    match code {
        DURATION_UNIT_MS => Some("ms"),
        DURATION_UNIT_SECOND => Some("s"),
        DURATION_UNIT_MINUTE => Some("m"),
        DURATION_UNIT_HOUR => Some("h"),
        DURATION_UNIT_DAY => Some("d"),
        _ => None,
    }
}

/// `Time.duration(unit, amount)` 的毫秒数；未知单位返回 None。
pub fn duration_millis(unit: &str, amount: i64) -> Option<i64> {
    let factor = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    Some(amount * factor)
}

pub fn duration_millis_by_code(code: i32, amount: i64) -> Option<i64> {
    duration_unit_name(code).and_then(|unit| duration_millis(unit, amount))
}

/// `Time.Constants.Iso8601` 的 pattern 原文：与 `toIso()` 的输出形状一致。
///
/// 记号是自定义的 `{…}` 形式（见 docs/stdlib/core/time.md 的占位符表），
/// 与 `iso_string` 的逐字节输出对齐：`2026-11-23T01:30:05.250+08:00`。
pub const ISO_8601_PATTERN: &str = "yyyy-MM-ddTHH:mm:ss.fffzzz";

/// `Time.Constants.Iso8601Z` 的 pattern 原文：UTC 写作 `Z`（记号 `XXX`）。
///
/// 非 UTC 偏移与 `zzz` 相同（`+08:00`）；只有偏移为 0 时结尾从 `+00:00` 变成 `Z`。
pub const ISO_8601_Z_PATTERN: &str = "yyyy-MM-ddTHH:mm:ss.fffXXX";

/// `Time.Constants.IsoDate` 的 pattern 原文：与 `toDate()` 一致（`YYYY-MM-DD`）。
pub const ISO_DATE_PATTERN: &str = "yyyy-MM-dd";

/// `Time.Constants` 只读命名空间的常量值。
///
/// 三个后端（解释器 / C / LLVM）都从这里取同一个字符串，避免各写一份字面量。
pub fn time_constant(path: &str) -> Option<&'static str> {
    match path {
        "Time.Constants.Iso8601" => Some(ISO_8601_PATTERN),
        "Time.Constants.Iso8601Z" => Some(ISO_8601_Z_PATTERN),
        "Time.Constants.IsoDate" => Some(ISO_DATE_PATTERN),
        _ => None,
    }
}

pub const FORMAT_ISO: i32 = 0;
pub const FORMAT_DATE: i32 = 1;
pub const FORMAT_TIME: i32 = 2;
/// `toIso(zulu: true)` 的格式化种类：UTC 写 `Z`。
pub const FORMAT_ISO_Z: i32 = 3;

pub fn format_by_code(unix_millis: i64, offset_minutes: i64, kind: i32) -> Option<String> {
    Some(match kind {
        FORMAT_ISO => iso_string(unix_millis as i128, offset_minutes as i128),
        FORMAT_ISO_Z => {
            iso_string_with_zulu(unix_millis as i128, offset_minutes as i128, true)
        }
        FORMAT_DATE => date_string(unix_millis as i128, offset_minutes as i128),
        FORMAT_TIME => time_string(unix_millis as i128, offset_minutes as i128),
        _ => return None,
    })
}

pub const PART_YEAR: i32 = 0;
pub const PART_MONTH: i32 = 1;
pub const PART_DAY: i32 = 2;
pub const PART_HOUR: i32 = 3;
pub const PART_MINUTE: i32 = 4;
pub const PART_SECOND: i32 = 5;
pub const PART_WEEKDAY: i32 = 6;

pub fn part_by_code(unix_millis: i64, offset_minutes: i64, part: i32) -> Option<i64> {
    let p = parts_of(unix_millis, offset_minutes);
    Some(match part {
        PART_YEAR => p.year,
        PART_MONTH => p.month as i64,
        PART_DAY => p.day as i64,
        PART_HOUR => p.hour as i64,
        PART_MINUTE => p.minute as i64,
        PART_SECOND => p.second as i64,
        PART_WEEKDAY => p.weekday as i64,
        _ => return None,
    })
}

pub fn now_millis() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(_) => 0,
    }
}

/// 解析 ISO-8601 的日期与可选时间：YYYY-MM-DD[THH:MM[:SS[.fff]]][Z|+HH:MM]。
pub fn parse_iso(text: &str) -> Option<(i64, i64)> {
    let text = text.trim();
    if text.len() < 10 {
        return None;
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: u32 = text.get(5..7)?.parse().ok()?;
    let day: u32 = text.get(8..10)?.parse().ok()?;
    let mut hour = 0u32;
    let mut minute = 0u32;
    let mut second = 0u32;
    let mut millis = 0u32;
    let mut offset = 0i64;
    if text.len() > 10 {
        let rest = text.get(11..)?;
        let (clock, zone) = match rest.find(|c| c == '+' || c == '-' || c == 'Z') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, ""),
        };
        let mut clock_parts = clock.split(':');
        hour = clock_parts.next()?.parse().ok()?;
        minute = clock_parts.next().unwrap_or("0").parse().ok()?;
        if let Some(rest_seconds) = clock_parts.next() {
            let (sec, frac) = match rest_seconds.find('.') {
                Some(index) => (&rest_seconds[..index], Some(&rest_seconds[index + 1..])),
                None => (rest_seconds, None),
            };
            second = sec.parse().ok()?;
            if let Some(frac) = frac {
                let digits: String = frac.chars().take(3).collect();
                let padded = format!("{:0<3}", digits);
                millis = padded.parse().ok()?;
            }
        }
        if zone.starts_with('+') || zone.starts_with('-') {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let body = &zone[1..];
            let mut zone_parts = body.split(':');
            let zh: i64 = zone_parts.next()?.parse().ok()?;
            let zm: i64 = zone_parts.next().unwrap_or("0").parse().ok()?;
            offset = sign * (zh * 60 + zm);
        }
    }
    Some((to_millis(year, month, day, hour, minute, second, millis, offset), offset))
}

use crate::value::Value;

pub fn datetime_value(unix_millis: i64, offset_minutes: i64) -> Value {
    Value::Record {
        name: "DateTime".to_string(),
        fields: vec![
            ("unixMillis".to_string(), Value::Int(unix_millis as i128)),
            ("offsetMinutes".to_string(), Value::Int(offset_minutes as i128)),
        ],
    }
}

pub fn duration_value(millis: i64) -> Value {
    Value::Record {
        name: "Duration".to_string(),
        fields: vec![("millis".to_string(), Value::Int(millis as i128))],
    }
}

pub fn now_value(offset_minutes: i64) -> Value {
    datetime_value(now_millis(), offset_minutes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_roundtrip() {
        for days in [-10_000i64, -1, 0, 1, 19_000, 20_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
    }

    #[test]
    fn epoch_is_thursday() {
        let p = parts_of(0, 0);
        assert_eq!((p.year, p.month, p.day), (1970, 1, 1));
        assert_eq!(p.weekday, 4);
    }

    #[test]
    fn iso_roundtrip() {
        let millis = to_millis(2026, 11, 23, 1, 30, 5, 250, 480);
        assert_eq!(iso_string(millis as i128, 480), "2026-11-23T01:30:05.250+08:00");
        let (back, offset) = parse_iso("2026-11-23T01:30:05.250+08:00").unwrap();
        assert_eq!(back, millis);
        assert_eq!(offset, 480);
    }

    #[test]
    fn iso_zulu_only_affects_utc() {
        let utc = to_millis(2026, 11, 23, 1, 30, 5, 250, 0);
        assert_eq!(
            iso_string_with_zulu(utc as i128, 0, false),
            "2026-11-23T01:30:05.250+00:00"
        );
        assert_eq!(
            iso_string_with_zulu(utc as i128, 0, true),
            "2026-11-23T01:30:05.250Z"
        );
        // 非 UTC 偏移两种写法相同
        let local = to_millis(2026, 11, 23, 1, 30, 5, 250, 480);
        assert_eq!(
            iso_string_with_zulu(local as i128, 480, true),
            "2026-11-23T01:30:05.250+08:00"
        );
        assert_eq!(format_by_code(utc, 0, FORMAT_ISO_Z).as_deref(), Some("2026-11-23T01:30:05.250Z"));
        assert_eq!(
            time_constant("Time.Constants.Iso8601Z"),
            Some(ISO_8601_Z_PATTERN)
        );
        assert_eq!(ISO_8601_Z_PATTERN, "yyyy-MM-ddTHH:mm:ss.fffXXX");
    }

    #[test]
    fn parses_date_only() {
        let (millis, offset) = parse_iso("2026-11-23").unwrap();
        assert_eq!(offset, 0);
        assert_eq!(iso_string(millis as i128, 0), "2026-11-23T00:00:00.000+00:00");
    }
}