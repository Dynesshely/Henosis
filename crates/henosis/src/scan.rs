//! 引号感知的扫描工具。
//!
//! 格式化规则只需要在"引号之外"定位少量记号（` = `、` => `、`//`），
//! 因此这里不做完整分词，只做足够可靠的顶层扫描。

/// 返回 `token` 在 `s` 中第一次出现且位于引号/反引号之外的**字节**位置。
pub fn find_top(s: &str, token: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let needle = token.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = quote {
            if c == b'\\' {
                let next = bytes.get(i + 1).copied().unwrap_or(b' ');
                i += 1 + utf8_len(next);
                continue;
            }
            if c == q {
                quote = None;
            }
            i += utf8_len(c);
            continue;
        }
        if c == b'"' || c == b'`' {
            quote = Some(c);
            i += 1;
            continue;
        }
        if i + needle.len() <= bytes.len() && &bytes[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += utf8_len(c);
    }
    None
}

/// UTF-8 首字节对应的字符长度。
pub fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

/// 是否以独立注释开头（`//` 之前只有空白）。
pub fn is_comment_line(line: &str) -> bool {
    line.trim_start().starts_with("//")
}
