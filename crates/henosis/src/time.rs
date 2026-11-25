//! 日期时间的底层换算与 IANA 时区解析。
//!
//! 表示：`unixMillis`（自 1970-01-01T00:00:00Z 起的毫秒）+ `offsetMinutes`（相对 UTC 的偏移）。
//! 公历换算用 Howard Hinnant 的 days_from_civil / civil_from_days。
//! IANA 名与夏令时由 `chrono-tz` 内置的 tzdata 解析（口径见 time.md「实现说明：时区数据源」）。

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

/// 截断单位：与文档里的 `.day` / `.hour` / `.minute` / `.second` 一一对应。
///
/// 编号同样会写进 C / LLVM 产物，改值等于破坏二进制兼容。
pub const TRUNCATE_DAY: i32 = 0;
pub const TRUNCATE_HOUR: i32 = 1;
pub const TRUNCATE_MINUTE: i32 = 2;
pub const TRUNCATE_SECOND: i32 = 3;

pub fn truncate_unit_code(unit: &str) -> Option<i32> {
    match unit {
        "day" => Some(TRUNCATE_DAY),
        "hour" => Some(TRUNCATE_HOUR),
        "minute" => Some(TRUNCATE_MINUTE),
        "second" => Some(TRUNCATE_SECOND),
        _ => None,
    }
}

pub fn truncate_unit_name(code: i32) -> Option<&'static str> {
    match code {
        TRUNCATE_DAY => Some("day"),
        TRUNCATE_HOUR => Some("hour"),
        TRUNCATE_MINUTE => Some("minute"),
        TRUNCATE_SECOND => Some("second"),
        _ => None,
    }
}

/// `t.truncate(.day)` 的毫秒：按**当前偏移**落到单位边界，偏移本身不变。
///
/// 只在本地时间上取整再换回 UTC，因此 `+08:00` 的 `.day` 是当地的 00:00
/// （而不是 UTC 的 00:00）。单位非法或结果溢出返回 None。
pub fn truncate_millis(unix_millis: i64, offset_minutes: i64, unit: i32) -> Option<i64> {
    let span: i128 = match unit {
        TRUNCATE_DAY => 86_400_000,
        TRUNCATE_HOUR => 3_600_000,
        TRUNCATE_MINUTE => 60_000,
        TRUNCATE_SECOND => 1_000,
        _ => return None,
    };
    let shift = offset_minutes as i128 * 60_000;
    let local = unix_millis as i128 + shift;
    let floored = local - local.rem_euclid(span);
    let utc = floored - shift;
    i64::try_from(utc).ok()
}

/// `t.at(zone)` 的**固定偏移**形式：`UTC` / `Z` / `GMT` / `±HH:MM` / `±HHMM` / `±HH`。
///
/// 只认固定偏移；IANA 名（`Asia/Hong_Kong`）交给 `resolve_zone`。这里返回 None 是
/// 「不是固定偏移写法」的信号，调用方据此转去查 tzdata，而不是静默当成 UTC。
pub fn parse_offset_zone(text: &str) -> Option<i64> {
    let text = text.trim();
    match text {
        "UTC" | "Z" | "GMT" | "utc" | "z" | "gmt" => return Some(0),
        _ => {}
    }
    let (sign, body) = match text.as_bytes().first()? {
        b'+' => (1i64, &text[1..]),
        b'-' => (-1i64, &text[1..]),
        _ => return None,
    };
    let (hours, minutes) = match body.find(':') {
        Some(at) => (&body[..at], &body[at + 1..]),
        None => match body.len() {
            2 => (body, "0"),
            4 => (&body[..2], &body[2..]),
            _ => return None,
        },
    };
    if hours.is_empty()
        || !hours.chars().all(|c| c.is_ascii_digit())
        || !minutes.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let hours: i64 = hours.parse().ok()?;
    let minutes: i64 = minutes.parse().ok()?;
    if minutes >= 60 {
        return None;
    }
    Some(sign * (hours * 60 + minutes))
}

/// `t.at(zone)` 的解析结果：呈现偏移 + 区域名（固定偏移构造的**没有名字**）。
pub struct ZoneResolved {
    pub offset_minutes: i64,
    pub name: Option<String>,
}

/// `t.at(zone)`：接受 IANA 名与固定偏移两种形态（见 time.md 函数表）。
///
/// - 固定偏移（`"UTC"` / `"+08:00"` / `"+0800"` / `"+09"`）直接用给定位移，**没有名字**；
/// - IANA 名（`"Asia/Hong_Kong"`）按 tzdata 在 `unix_millis` **这个瞬时**求偏移（含夏令时），
///   瞬时本身不变，只换呈现；
/// - 认不出的名字返回带候选的报错（拼写错误是主要诱因）。
pub fn resolve_zone(zone: &str, unix_millis: i64) -> Result<ZoneResolved, String> {
    let text = zone.trim();
    if text.is_empty() {
        return Err(
            "at 的时区名不能为空（例：\"Asia/Hong_Kong\" / \"+08:00\" / \"UTC\"）".to_string(),
        );
    }
    if let Some(offset_minutes) = parse_offset_zone(text) {
        return Ok(ZoneResolved {
            offset_minutes,
            name: None,
        });
    }
    match chrono_tz::Tz::from_str(text) {
        Ok(zone) => {
            let Some(offset_minutes) = offset_minutes_at(zone, unix_millis) else {
                return Err(format!("at: 瞬时 {unix_millis} 超出时区可表示范围"));
            };
            Ok(ZoneResolved {
                offset_minutes,
                name: Some(zone.name().to_string()),
            })
        }
        Err(_) => Err(unknown_zone_message(text)),
    }
}

/// tzdata 在**该 UTC 瞬时**的偏移（分钟）。
///
/// 夏令时切换点由 tzdata 决定：这里只问「此刻这个区域偏移多少」，不自己写规则。
fn offset_minutes_at(zone: chrono_tz::Tz, unix_millis: i64) -> Option<i64> {
    use chrono::{Offset as _, TimeZone as _};
    let utc = chrono::DateTime::from_timestamp_millis(unix_millis)?.naive_utc();
    let offset = zone.offset_from_utc_datetime(&utc).fix();
    Some(offset.local_minus_utc() as i64 / 60)
}

/// `t.zone` 的偏移文本：**固定偏移构造的 DateTime 没有名字**。
///
/// 返回 `"UTC"`（偏移 0）或 `"±HH:MM"`，不编造一个假区域名。
pub fn zone_text(offset_minutes: i64) -> String {
    if offset_minutes == 0 {
        return "UTC".to_string();
    }
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let abs = offset_minutes.abs();
    format!("{sign}{:02}:{:02}", abs / 60, abs % 60)
}

/// 认不出的时区名：报错并给出最接近的候选（拼写错误是主要诱因）。
pub fn unknown_zone_message(zone: &str) -> String {
    let candidates = zone_candidates(zone);
    if candidates.is_empty() {
        return format!(
            "未知时区 {zone}：tzdata 里没有这个名字（固定偏移写成 \"+08:00\" / \"UTC\"）"
        );
    }
    let list = candidates
        .iter()
        .map(|name| format!("\"{name}\""))
        .collect::<Vec<_>>()
        .join(" / ");
    format!("未知时区 {zone}：最接近的候选是 {list}（固定偏移写成 \"+08:00\" / \"UTC\"）")
}

/// 原生后端（C / LLVM）只支持固定偏移：IANA 名在这里必须**明确报错**，
/// 不能静默当成 UTC（口径见 time.md「原生后端边界」）。
pub fn native_iana_unsupported_message(zone: &str) -> String {
    format!(
        "at({zone:?}) 需要 IANA 时区数据库：C / LLVM 后端只支持固定偏移（如 \"+08:00\" / \"UTC\"），\
         请用解释器运行，或先把偏移算成固定写法（见 time.md「原生后端边界」）"
    )
}

/// 原生后端遇到非固定偏移时的报错文案（C / LLVM 共用一份）：
/// 认不出的名字与解释器**逐字节一致**，能认出的 IANA 名则明确说明后端边界。
pub fn native_zone_error_message(zone: &str) -> String {
    let text = zone.trim();
    match chrono_tz::Tz::from_str(text) {
        Ok(_) => native_iana_unsupported_message(text),
        Err(_) => unknown_zone_message(text),
    }
}

/// 候选区域名：先看「省略前缀的写法」是否命中（`"Hong_Kong"` → `"Asia/Hong_Kong"`），
/// 再按编辑距离排序，最多给三个。
fn zone_candidates(input: &str) -> Vec<&'static str> {
    let needle = input.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let budget = (needle.len() / 3).max(2);
    let mut scored: Vec<(usize, &'static str)> = chrono_tz::TZ_VARIANTS
        .iter()
        .filter_map(|zone| {
            let name = zone.name();
            let lower = name.to_ascii_lowercase();
            let distance = if lower == needle {
                0
            } else if lower.ends_with(&needle) {
                1
            } else {
                levenshtein(&needle, &lower)
            };
            (distance <= budget).then_some((distance, name))
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    // 只保留与最佳候选同一量级的名字：差一个字母的给两三个，差太远的干脆不给
    let best = scored.first().map(|(distance, _)| *distance).unwrap_or(0);
    let limit = (best + 1).max(2);
    scored
        .into_iter()
        .filter(|(distance, _)| *distance <= limit)
        .take(3)
        .map(|(_, name)| name)
        .collect()
}

/// 只用于候选提示的编辑距离（插入 / 删除 / 替换各计 1）。
fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            current[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut prev, &mut current);
    }
    prev[b.len()]
}

/// `t.unix`：自 epoch 的**整秒**，向负无穷取整（与 `fromUnix` 往返一致）。
pub fn unix_seconds(unix_millis: i64) -> i64 {
    unix_millis.div_euclid(1_000)
}

/// `Duration.of(days:hours:minutes:seconds:)` 的毫秒数；溢出返回 None。
///
/// 各字段可正可负（负数表示反向），彼此相加；这是**精确**时长，不含日历规则。
pub fn duration_of(
    days: i64,
    hours: i64,
    minutes: i64,
    seconds: i64,
) -> Option<i64> {
    let total = (days as i128) * 86_400_000
        + (hours as i128) * 3_600_000
        + (minutes as i128) * 60_000
        + (seconds as i128) * 1_000;
    i64::try_from(total).ok()
}

/// `d.to(.milliseconds) / .seconds / .minutes / .hours / .days` 的选项名 → 单位编号。
///
/// 选项用**全称**（与文档一致），而 `Time.duration` 用短名（`ms`/`s`/…）；
/// 两套拼写都落到同一批 `DURATION_UNIT_*`，换算与截断因此只有一份实现。
pub fn duration_option_code(label: &str) -> Option<i32> {
    match label {
        "milliseconds" => Some(DURATION_UNIT_MS),
        "seconds" => Some(DURATION_UNIT_SECOND),
        "minutes" => Some(DURATION_UNIT_MINUTE),
        "hours" => Some(DURATION_UNIT_HOUR),
        "days" => Some(DURATION_UNIT_DAY),
        _ => None,
    }
}

/// 把毫秒换算成整数单位，**向零截断**（`36h → 1 天`，`-5s → -5000 ms`）。
pub fn duration_to_unit(millis: i64, unit: i32) -> Option<i64> {
    let factor: i64 = match unit {
        DURATION_UNIT_MS => 1,
        DURATION_UNIT_SECOND => 1_000,
        DURATION_UNIT_MINUTE => 60_000,
        DURATION_UNIT_HOUR => 3_600_000,
        DURATION_UNIT_DAY => 86_400_000,
        _ => return None,
    };
    // 先拆商与余数再拼回：Rust 的 / 对整数本来就是向零截断，
    // 但 i64::MIN 直接相除会溢出，这里用 i128 兜住边界。
    let value = (millis as i128) / (factor as i128);
    i64::try_from(value).ok()
}

/// `Duration.seconds(n)` 的毫秒数；溢出返回 None（与 `fromUnix` 同一口径）。
pub fn duration_from_seconds(seconds: i64) -> Option<i64> {
    i64::try_from((seconds as i128) * 1_000).ok()
}

/// `Duration.parse`：ISO-8601 duration 的子集（PnW、PnDTnHnMnS）。
///
/// 只认「周」或「天 + 时分秒」两种形状，不认年 / 月（日历跨度没有精确毫秒数，
/// 见 time.md「待定」）。返回毫秒，或错误文案（与 `parse_iso` 同一口吻）。
pub fn parse_iso_duration(text: &str) -> Result<i64, String> {
    let raw = text.trim();
    let invalid = || format!("无法解析时长: {text}");
    let body = raw.strip_prefix('P').ok_or_else(invalid)?;
    if body.is_empty() {
        return Err(invalid());
    }
    // PnW：只表示周，不能再带 T 段
    if let Some(weeks) = body.strip_suffix('W') {
        let amount: i128 = weeks.parse().map_err(|_| invalid())?;
        return i64::try_from(amount * 7 * 86_400_000).map_err(|_| invalid());
    }
    let (date_part, time_part) = match body.find('T') {
        Some(at) => (&body[..at], Some(&body[at + 1..])),
        None => (body, None),
    };
    let mut total: i128 = 0;
    // 日期段只有 D：PnD
    if !date_part.is_empty() {
        let days = date_part.strip_suffix('D').ok_or_else(invalid)?;
        let amount: i128 = days.parse().map_err(|_| invalid())?;
        total += amount * 86_400_000;
    }
    let mut saw_any = !date_part.is_empty();
    if let Some(time_part) = time_part {
        if time_part.is_empty() {
            return Err(invalid());
        }
        // 时分秒顺序固定、各出现至多一次；秒允许小数（最多毫秒精度）
        let mut rest = time_part;
        if let Some(at) = rest.find('H') {
            let amount: i128 = rest[..at].parse().map_err(|_| invalid())?;
            total += amount * 3_600_000;
            rest = &rest[at + 1..];
            saw_any = true;
        }
        if let Some(at) = rest.find('M') {
            let amount: i128 = rest[..at].parse().map_err(|_| invalid())?;
            total += amount * 60_000;
            rest = &rest[at + 1..];
            saw_any = true;
        }
        if let Some(at) = rest.find('S') {
            total += parse_seconds_millis(&rest[..at])?;
            rest = &rest[at + 1..];
            saw_any = true;
        }
        if !rest.is_empty() {
            return Err(invalid());
        }
    }
    if !saw_any {
        return Err(invalid());
    }
    i64::try_from(total).map_err(|_| invalid())
}

/// 秒段到毫秒：整数秒或至多 3 位小数（超出部分按毫秒截断）。
fn parse_seconds_millis(text: &str) -> Result<i128, String> {
    let invalid = || "无法解析时长".to_string();
    if text.is_empty() {
        return Ok(0);
    }
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    let seconds: i128 = if whole.is_empty() {
        0
    } else {
        whole.parse().map_err(|_| invalid())?
    };
    let millis = match fraction {
        None => 0,
        Some(fraction) => {
            if fraction.is_empty() || !fraction.chars().all(|c| c.is_ascii_digit()) {
                return Err(invalid());
            }
            let digits: String = fraction.chars().take(3).collect();
            let padded = format!("{digits:0<3}");
            padded.parse::<i128>().map_err(|_| invalid())?
        }
    };
    Ok(seconds * 1_000 + millis)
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
use std::str::FromStr;

pub fn datetime_value(unix_millis: i64, offset_minutes: i64) -> Value {
    datetime_value_with_zone(unix_millis, offset_minutes, None)
}

/// 带区域名的 DateTime：多一个 `zoneName` 字段（`t.zone` 回名字的唯一来源）。
///
/// 固定偏移构造的 DateTime **不加**这个字段——它没有名字，`t.zone` 回偏移文本。
pub fn datetime_value_with_zone(
    unix_millis: i64,
    offset_minutes: i64,
    zone: Option<String>,
) -> Value {
    let mut fields = vec![
        ("unixMillis".to_string(), Value::Int(unix_millis as i128)),
        ("offsetMinutes".to_string(), Value::Int(offset_minutes as i128)),
    ];
    if let Some(name) = zone {
        fields.push(("zoneName".to_string(), Value::Str(name)));
    }
    Value::Record {
        name: "DateTime".to_string(),
        fields,
    }
}

/// DateTime 身上记录的区域名；固定偏移构造的没有名字。
pub fn zone_name_of(value: &Value) -> Option<&str> {
    let Value::Record { name, .. } = value else {
        return None;
    };
    if name != "DateTime" {
        return None;
    }
    match record_field(value, "zoneName")? {
        Value::Str(text) => Some(text.as_str()),
        _ => None,
    }
}

fn record_int(value: &Value, field: &str) -> Option<i64> {
    match record_field(value, field)? {
        Value::Int(amount) => i64::try_from(*amount).ok(),
        _ => None,
    }
}

fn record_field<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    match value {
        Value::Record { fields, .. } => fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value),
        _ => None,
    }
}

/// 区域名在该瞬时的偏移；名字不在了（tzdata 改动 / 别名失效）时返回 None。
pub fn offset_at_zone(zone: &str, unix_millis: i64) -> Option<i64> {
    chrono_tz::Tz::from_str(zone)
        .ok()
        .and_then(|tz| offset_minutes_at(tz, unix_millis))
}

/// 把一个 DateTime 整体搬到 `new_unix_millis`。
///
/// 带区域名的按 tzdata 在**新瞬时**重新求偏移（跨夏令时不会留下过期偏移）；
/// 固定偏移的保持不变（`add` / `truncate` 的既有语义）。
pub fn datetime_shifted(value: &Value, new_unix_millis: i64) -> Value {
    let offset = record_int(value, "offsetMinutes").unwrap_or(0);
    match zone_name_of(value) {
        Some(zone) => {
            let resolved = offset_at_zone(zone, new_unix_millis).unwrap_or(offset);
            datetime_value_with_zone(new_unix_millis, resolved, Some(zone.to_string()))
        }
        None => datetime_value(new_unix_millis, offset),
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
    fn truncate_keeps_the_offset() {
        let millis = to_millis(2026, 11, 23, 1, 30, 5, 250, 480);
        let day = truncate_millis(millis, 480, TRUNCATE_DAY).unwrap();
        assert_eq!(iso_string(day as i128, 480), "2026-11-23T00:00:00.000+08:00");
        let hour = truncate_millis(millis, 480, TRUNCATE_HOUR).unwrap();
        assert_eq!(iso_string(hour as i128, 480), "2026-11-23T01:00:00.000+08:00");
        let minute = truncate_millis(millis, 480, TRUNCATE_MINUTE).unwrap();
        assert_eq!(iso_string(minute as i128, 480), "2026-11-23T01:30:00.000+08:00");
        let second = truncate_millis(millis, 480, TRUNCATE_SECOND).unwrap();
        assert_eq!(iso_string(second as i128, 480), "2026-11-23T01:30:05.000+08:00");
        // UTC 与本地时间同一天：+08:00 的 01:30 在 UTC 还是 11-22
        assert_eq!(iso_string(day as i128, 0), "2026-11-22T16:00:00.000+00:00");
    }

    #[test]
    fn unix_seconds_round_trip() {
        let millis = to_millis(2026, 11, 23, 1, 30, 5, 250, 480);
        assert_eq!(unix_seconds(millis), 1_795_368_605);
        // 负时间向负无穷取整：-1.5s 是 -2s
        assert_eq!(unix_seconds(-1_500), -2);
        assert_eq!(unix_seconds(-1_000), -1);
    }

    #[test]
    fn duration_of_and_unit_conversion() {
        assert_eq!(duration_of(1, 2, 3, 4), Some(93_784_000));
        assert_eq!(duration_of(-1, 0, 0, 0), Some(-86_400_000));
        assert_eq!(duration_to_unit(93_784_000, DURATION_UNIT_DAY), Some(1));
        assert_eq!(duration_to_unit(-5_000, DURATION_UNIT_MS), Some(-5_000));
        // 向零截断：-36h 是 -1 天（不是 -2）
        let negative = duration_of(0, -36, 0, 0).unwrap();
        assert_eq!(duration_to_unit(negative, DURATION_UNIT_DAY), Some(-1));
    }

    #[test]
    fn parses_iso8601_durations() {
        assert_eq!(parse_iso_duration("P1DT2H"), Ok(93_600_000));
        assert_eq!(parse_iso_duration("P3W"), Ok(1_814_400_000));
        assert_eq!(parse_iso_duration("PT1M30S"), Ok(90_000));
        assert_eq!(parse_iso_duration("PT1.5S"), Ok(1_500));
        for invalid in ["", "P", "PT", "P1Y", "P1M", "not a duration", "1DT"] {
            assert!(parse_iso_duration(invalid).is_err(), "{invalid} 不该被接受");
        }
    }

    #[test]
    fn fixed_offset_zones_only() {
        assert_eq!(parse_offset_zone("UTC"), Some(0));
        assert_eq!(parse_offset_zone("+08:00"), Some(480));
        assert_eq!(parse_offset_zone("+0800"), Some(480));
        assert_eq!(parse_offset_zone("-05:30"), Some(-330));
        assert_eq!(parse_offset_zone("+09"), Some(540));
        // parse_offset_zone 只认固定偏移；IANA 名交给 resolve_zone（chrono-tz tzdata）
        assert_eq!(parse_offset_zone("Asia/Hong_Kong"), None);
    }

    #[test]
    fn iana_zones_follow_tzdata() {
        let instant = to_millis(2026, 11, 22, 17, 30, 5, 0, 0);
        let hong_kong = resolve_zone("Asia/Hong_Kong", instant).unwrap();
        assert_eq!(hong_kong.offset_minutes, 480);
        assert_eq!(hong_kong.name.as_deref(), Some("Asia/Hong_Kong"));
        let new_york = resolve_zone("America/New_York", instant).unwrap();
        assert_eq!(new_york.offset_minutes, -300);
        assert_eq!(new_york.name.as_deref(), Some("America/New_York"));
        // 固定偏移随时区名解析仍是固定偏移：没有名字
        let utc = resolve_zone("UTC", instant).unwrap();
        assert_eq!((utc.offset_minutes, utc.name.as_deref()), (0, None));
        let offset = resolve_zone("+08:00", instant).unwrap();
        assert_eq!((offset.offset_minutes, offset.name.as_deref()), (480, None));
    }

    #[test]
    fn new_york_dst_switches() {
        // 2026-03-08 07:00Z 美东从 EST(-05:00) 切到 EDT(-04:00)
        let before = to_millis(2026, 3, 8, 6, 59, 0, 0, 0);
        let after = to_millis(2026, 3, 8, 7, 0, 0, 0, 0);
        assert_eq!(offset_at_zone("America/New_York", before), Some(-300));
        assert_eq!(offset_at_zone("America/New_York", after), Some(-240));
        // 2026-11-01 06:00Z 回切：EDT(-04:00) → EST(-05:00)
        let before = to_millis(2026, 11, 1, 5, 59, 0, 0, 0);
        let after = to_millis(2026, 11, 1, 6, 0, 0, 0, 0);
        assert_eq!(offset_at_zone("America/New_York", before), Some(-240));
        assert_eq!(offset_at_zone("America/New_York", after), Some(-300));
        // 呈现跟着偏移变化，瞬时不变
        assert_eq!(iso_string(after as i128, -300), "2026-11-01T01:00:00.000-05:00");
        assert_eq!(iso_string(after as i128, -240), "2026-11-01T02:00:00.000-04:00");
    }

    #[test]
    fn zone_text_is_the_offset_not_a_fake_name() {
        assert_eq!(zone_text(0), "UTC");
        assert_eq!(zone_text(480), "+08:00");
        assert_eq!(zone_text(-330), "-05:30");
        assert_eq!(zone_text(540), "+09:00");
    }

    #[test]
    fn unknown_zone_suggests_candidates() {
        let typo = unknown_zone_message("Asia/Hong_Kongg");
        assert!(typo.contains("Asia/Hong_Kong"), "{typo}");
        // 省略前缀的写法也给得出候选
        let omitted = unknown_zone_message("New_York");
        assert!(omitted.contains("America/New_York"), "{omitted}");
        assert!(resolve_zone("Nowhere/Atlantis", 0).is_err());
    }

    #[test]
    fn shifted_named_datetime_refreshes_the_offset() {
        let winter = to_millis(2026, 3, 7, 17, 0, 0, 0, 0); // 纽约 12:00 EST
        let named = datetime_value_with_zone(winter, -300, Some("America/New_York".to_string()));
        let next_day = datetime_shifted(&named, winter + 86_400_000);
        assert_eq!(record_int(&next_day, "offsetMinutes"), Some(-240));
        assert_eq!(zone_name_of(&next_day), Some("America/New_York"));
        assert_eq!(
            iso_string((winter + 86_400_000) as i128, -240),
            "2026-03-08T13:00:00.000-04:00"
        );
        // 固定偏移构造的不重新求值
        let fixed = datetime_value(winter, 480);
        assert_eq!(
            record_int(&datetime_shifted(&fixed, winter + 1), "offsetMinutes"),
            Some(480)
        );
    }

    #[test]
    fn parses_date_only() {
        let (millis, offset) = parse_iso("2026-11-23").unwrap();
        assert_eq!(offset, 0);
        assert_eq!(iso_string(millis as i128, 0), "2026-11-23T00:00:00.000+00:00");
    }
}