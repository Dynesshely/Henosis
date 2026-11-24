//! 时间 pattern 的唯一实现：CLDR / LDML（TR35）日期字段符号，与 .NET 自定义格式串一致。
//!
//! 事实源是 `docs/stdlib/core/time.md` 的「占位符」表。三个后端（解释器 / C / LLVM）
//! 都调 `format_pattern`，C / LLVM 经 `henosis-rt` 的 `rt_time_format_pattern`
//! 回到这里 —— 记号映射只有一份，`toIso()` / `toIso(true)` / `toDate()` 的逐字节
//! 结果因此由同一段代码保证（见 `tests/stdlib_contract.rs` 的 `string_format_time_patterns`）。
//!
//! 支持的记号（与文档逐条对应）：
//!
//! | 记号 | 含义 | 例子 |
//! |---|---|---|
//! | `yyyy` | 四位年 | `2026` |
//! | `MM` | 两位月 | `11` |
//! | `dd` | 两位日 | `23` |
//! | `HH` | 两位时（24 小时制） | `01` |
//! | `mm` | 两位分 | `30` |
//! | `ss` | 两位秒 | `05` |
//! | `fff` | 三位毫秒 | `250` |
//! | `zzz` | 偏移 `±HH:MM`（UTC 写 `+00:00`） | `+08:00` |
//! | `XXX` | 偏移 `±HH:MM`，UTC 写 `Z` | `Z` |
//!
//! 其余字符按字面照抄（.NET 的自定义格式串也是这个规则：认不出的符号当作普通字符），
//! 因此 `yyyy-MM-ddTHH:mm:ss` 里的 `T` 不需要转义。

use crate::time;

/// 把 pattern 应用到「瞬时 + 偏移」上；pattern 里的记号见模块文档。
///
/// 只报一种错误：缓冲区或内部状态异常（当前实现不会失败，签名保留 Result
/// 是为了让 C / LLVM 侧的错误路径与 `toIso` 一致地 fail-fast）。
pub fn format_pattern(unix_millis: i64, offset_minutes: i64, pattern: &str) -> Result<String, String> {
    let parts = time::parts_of(unix_millis, offset_minutes);
    let mut out = String::with_capacity(pattern.len() + 8);
    let chars: Vec<char> = pattern.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        let run = chars[index..].iter().take_while(|c| **c == ch).count();
        let token = match token_kind(ch, run) {
            Some(token) => token,
            None => {
                // 认不出的字符（含长度不匹配的重复）按字面照抄
                for _ in 0..run {
                    out.push(ch);
                }
                index += run;
                continue;
            }
        };
        token.render(&mut out, &parts, offset_minutes);
        index += run;
    }
    Ok(out)
}

/// 一条已识别的记号。
struct Token {
    kind: TokenKind,
}

enum TokenKind {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Millis,
    /// `zzz`：UTC 写 `+00:00`
    Offset,
    /// `XXX`：UTC 写 `Z`
    OffsetZulu,
}

/// 按「字符 + 该字符连续出现的次数」认出记号；不认识返回 None。
fn token_kind(ch: char, run: usize) -> Option<Token> {
    let kind = match (ch, run) {
        ('y', 4) => TokenKind::Year,
        ('M', 2) => TokenKind::Month,
        ('d', 2) => TokenKind::Day,
        ('H', 2) => TokenKind::Hour,
        ('m', 2) => TokenKind::Minute,
        ('s', 2) => TokenKind::Second,
        ('f', 3) => TokenKind::Millis,
        ('z', 3) => TokenKind::Offset,
        ('X', 3) => TokenKind::OffsetZulu,
        _ => return None,
    };
    Some(Token { kind })
}

impl Token {
    fn render(&self, out: &mut String, parts: &time::Parts, offset_minutes: i64) {
        match self.kind {
            TokenKind::Year => out.push_str(&format!("{:04}", parts.year)),
            TokenKind::Month => out.push_str(&format!("{:02}", parts.month)),
            TokenKind::Day => out.push_str(&format!("{:02}", parts.day)),
            TokenKind::Hour => out.push_str(&format!("{:02}", parts.hour)),
            TokenKind::Minute => out.push_str(&format!("{:02}", parts.minute)),
            TokenKind::Second => out.push_str(&format!("{:02}", parts.second)),
            TokenKind::Millis => out.push_str(&format!("{:03}", parts.millis)),
            TokenKind::Offset => out.push_str(&offset_text(offset_minutes)),
            TokenKind::OffsetZulu => {
                if offset_minutes == 0 {
                    out.push('Z');
                } else {
                    out.push_str(&offset_text(offset_minutes));
                }
            }
        }
    }
}

/// `±HH:MM`；UTC 就是 `+00:00`（`XXX` 的 Z 由调用方决定）。
fn offset_text(offset_minutes: i64) -> String {
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let abs = offset_minutes.abs();
    format!("{sign}{:02}:{:02}", abs / 60, abs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp() -> i64 {
        time::to_millis(2026, 11, 23, 1, 30, 5, 250, 480)
    }

    #[test]
    fn constants_match_the_iso_helpers_byte_for_byte() {
        let millis = stamp();
        assert_eq!(
            format_pattern(millis, 480, time::ISO_8601_PATTERN).unwrap(),
            time::iso_string(millis as i128, 480)
        );
        assert_eq!(
            format_pattern(millis, 480, time::ISO_8601_Z_PATTERN).unwrap(),
            time::iso_string_with_zulu(millis as i128, 480, true)
        );
        assert_eq!(
            format_pattern(millis, 480, time::ISO_DATE_PATTERN).unwrap(),
            time::date_string(millis as i128, 480)
        );
    }

    #[test]
    fn zulu_pattern_only_rewrites_utc() {
        let utc = time::to_millis(2026, 11, 22, 17, 30, 5, 0, 0);
        assert_eq!(
            format_pattern(utc, 0, time::ISO_8601_Z_PATTERN).unwrap(),
            "2026-11-22T17:30:05.000Z"
        );
        assert_eq!(
            format_pattern(utc, 0, time::ISO_8601_PATTERN).unwrap(),
            "2026-11-22T17:30:05.000+00:00"
        );
    }

    #[test]
    fn unknown_characters_are_literal() {
        assert_eq!(
            format_pattern(stamp(), 480, "T").unwrap(),
            "T"
        );
        assert_eq!(
            format_pattern(stamp(), 480, "'literal' yyyy").unwrap(),
            "'literal' 2026"
        );
    }
}
