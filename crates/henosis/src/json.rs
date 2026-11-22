//! 最小 JSON 实现：只为 LSP 的 JSON-RPC 服务，不追求通用性。

use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_num(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_usize(&self) -> Option<usize> {
        self.as_num().map(|n| n.max(0.0) as usize)
    }

    pub fn as_arr(&self) -> &[Json] {
        match self {
            Json::Arr(items) => items,
            _ => &[],
        }
    }

    pub fn str_at(&self, index: usize) -> Option<&str> {
        self.as_arr().get(index).and_then(|v| v.as_str())
    }
}

pub fn parse(text: &str) -> Option<Json> {
    let bytes: Vec<char> = text.chars().collect();
    let mut pos = 0usize;
    let value = parse_value(&bytes, &mut pos)?;
    skip_ws(&bytes, &mut pos);
    Some(value)
}

fn skip_ws(bytes: &[char], pos: &mut usize) {
    while *pos < bytes.len() && bytes[*pos].is_whitespace() {
        *pos += 1;
    }
}

fn parse_value(bytes: &[char], pos: &mut usize) -> Option<Json> {
    skip_ws(bytes, pos);
    let c = *bytes.get(*pos)?;
    match c {
        '{' => {
            *pos += 1;
            let mut items = Vec::new();
            loop {
                skip_ws(bytes, pos);
                if *bytes.get(*pos)? == '}' {
                    *pos += 1;
                    break;
                }
                if *bytes.get(*pos)? == ',' {
                    *pos += 1;
                    continue;
                }
                let key = match parse_value(bytes, pos)? {
                    Json::Str(s) => s,
                    _ => return None,
                };
                skip_ws(bytes, pos);
                if *bytes.get(*pos)? != ':' {
                    return None;
                }
                *pos += 1;
                let value = parse_value(bytes, pos)?;
                items.push((key, value));
            }
            Some(Json::Obj(items))
        }
        '[' => {
            *pos += 1;
            let mut items = Vec::new();
            loop {
                skip_ws(bytes, pos);
                if *bytes.get(*pos)? == ']' {
                    *pos += 1;
                    break;
                }
                if *bytes.get(*pos)? == ',' {
                    *pos += 1;
                    continue;
                }
                items.push(parse_value(bytes, pos)?);
            }
            Some(Json::Arr(items))
        }
        '"' => {
            *pos += 1;
            let mut out = String::new();
            while let Some(&c) = bytes.get(*pos) {
                *pos += 1;
                match c {
                    '"' => break,
                    '\\' => {
                        let esc = *bytes.get(*pos)?;
                        *pos += 1;
                        match esc {
                            'n' => out.push('\n'),
                            't' => out.push('\t'),
                            'r' => out.push('\r'),
                            'u' => {
                                let mut code = 0u32;
                                for _ in 0..4 {
                                    let h = *bytes.get(*pos)?;
                                    *pos += 1;
                                    code = code * 16 + h.to_digit(16)?;
                                }
                                out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                            }
                            other => out.push(other),
                        }
                    }
                    c => out.push(c),
                }
            }
            Some(Json::Str(out))
        }
        't' => {
            *pos += 4;
            Some(Json::Bool(true))
        }
        'f' => {
            *pos += 5;
            Some(Json::Bool(false))
        }
        'n' => {
            *pos += 4;
            Some(Json::Null)
        }
        c if c == '-' || c.is_ascii_digit() => {
            let start = *pos;
            while let Some(&c) = bytes.get(*pos) {
                if c.is_ascii_digit() || c == '-' || c == '+' || c == '.' || c == 'e' || c == 'E' {
                    *pos += 1;
                } else {
                    break;
                }
            }
            let text: String = bytes[start..*pos].iter().collect();
            text.parse::<f64>().ok().map(Json::Num)
        }
        _ => None,
    }
}

pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn render(value: &Json) -> String {
    match value {
        Json::Null => "null".into(),
        Json::Bool(b) => b.to_string(),
        Json::Num(n) => {
            if n.fract() == 0.0 {
                format!("{}", *n as i64)
            } else {
                format!("{n}")
            }
        }
        Json::Str(s) => quote(s),
        Json::Arr(items) => {
            let inner: Vec<String> = items.iter().map(render).collect();
            format!("[{}]", inner.join(","))
        }
        Json::Obj(items) => {
            let inner: Vec<String> = items
                .iter()
                .map(|(k, v)| format!("{}:{}", quote(k), render(v)))
                .collect();
            format!("{{{}}}", inner.join(","))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_object() {
        let text = r#"{"a":1,"b":[true,null,"x"],"c":{"d":2.5}}"#;
        let value = parse(text).unwrap();
        assert_eq!(value.get("a").and_then(|v| v.as_usize()), Some(1));
        assert_eq!(value.get("b").map(|v| v.as_arr().len()), Some(3));
        let rendered = render(&value);
        assert_eq!(parse(&rendered).unwrap(), value);
    }

    #[test]
    fn escapes_roundtrip() {
        let value = Json::Str("line\nquote\"done".into());
        let rendered = render(&value);
        assert_eq!(parse(&rendered).unwrap(), value);
    }
}
