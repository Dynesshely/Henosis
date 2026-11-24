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

/// 解析深度上限（容器嵌套层数，含顶层容器）。
///
/// 与序列化侧的 `to_json` 共用同一个上限：128 层远超 LSP 报文与常见配置的需要，
/// 又远小于线程栈能承受的递归深度，保证 `parse` 在任何输入下都不会栈溢出。
/// 恰好 128 层允许，第 129 层返回错误。
pub const MAX_DEPTH: usize = 128;

/// 解析失败的位置与原因。
///
/// `position` 是**字符下标**（Unicode 标量序号，从 0 开始），不是字节偏移；
/// 出错位置指向首个不符合 JSON 语法的字符，输入提前结束时指向 `text.chars().count()`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub position: usize,
    pub message: String,
}

impl ParseError {
    fn new(position: usize, message: impl Into<String>) -> Self {
        Self {
            position,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "位置 {}：{}", self.position, self.message)
    }
}

/// 严格解析：成功返回 `Some`；任何不合 JSON 语法的输入返回 `None`。
pub fn parse(text: &str) -> Option<Json> {
    parse_strict(text).ok()
}

/// 严格解析，失败时给出出错位置与原因。
pub fn parse_strict(text: &str) -> Result<Json, ParseError> {
    let chars: Vec<char> = text.chars().collect();
    let mut pos = 0usize;
    let value = parse_value(&chars, &mut pos, 0)?;
    skip_ws(&chars, &mut pos);
    if pos < chars.len() {
        return Err(ParseError::new(pos, "JSON 值之后还有多余内容"));
    }
    Ok(value)
}

/// JSON 空白只有这四个字符（不把 Unicode 空白当分隔符）。
fn skip_ws(chars: &[char], pos: &mut usize) {
    while let Some(&c) = chars.get(*pos) {
        if matches!(c, ' ' | '\t' | '\n' | '\r') {
            *pos += 1;
        } else {
            break;
        }
    }
}

fn parse_value(chars: &[char], pos: &mut usize, depth: usize) -> Result<Json, ParseError> {
    if depth > MAX_DEPTH {
        return Err(ParseError::new(
            *pos,
            format!("JSON 嵌套超过 {MAX_DEPTH} 层"),
        ));
    }
    skip_ws(chars, pos);
    let Some(&c) = chars.get(*pos) else {
        return Err(ParseError::new(*pos, "意外的输入结束：期望一个 JSON 值"));
    };
    match c {
        '{' => parse_object(chars, pos, depth),
        '[' => parse_array(chars, pos, depth),
        '"' => Ok(Json::Str(parse_string(chars, pos)?)),
        't' => expect_literal(chars, pos, "true", Json::Bool(true)),
        'f' => expect_literal(chars, pos, "false", Json::Bool(false)),
        'n' => expect_literal(chars, pos, "null", Json::Null),
        '-' | '0'..='9' => parse_number(chars, pos),
        other => Err(ParseError::new(*pos, format!("意外的字符 {other:?}"))),
    }
}

fn parse_object(chars: &[char], pos: &mut usize, depth: usize) -> Result<Json, ParseError> {
    *pos += 1; // '{'
    let mut items = Vec::new();
    skip_ws(chars, pos);
    if chars.get(*pos) == Some(&'}') {
        *pos += 1;
        return Ok(Json::Obj(items));
    }
    loop {
        skip_ws(chars, pos);
        match chars.get(*pos) {
            Some('"') => {}
            Some(&other) => {
                return Err(ParseError::new(
                    *pos,
                    format!("对象键必须是字符串，实际遇到 {other:?}"),
                ));
            }
            None => {
                return Err(ParseError::new(*pos, "对象未闭合：期望键或 '}'"));
            }
        }
        let key = parse_string(chars, pos)?;
        skip_ws(chars, pos);
        if chars.get(*pos) != Some(&':') {
            return Err(ParseError::new(*pos, "对象键之后缺少 ':'"));
        }
        *pos += 1;
        let value = parse_value(chars, pos, depth + 1)?;
        items.push((key, value));
        skip_ws(chars, pos);
        match chars.get(*pos) {
            Some(',') => *pos += 1,
            Some('}') => {
                *pos += 1;
                return Ok(Json::Obj(items));
            }
            Some(_) => {
                return Err(ParseError::new(
                    *pos,
                    "对象成员之间缺少 ','，或对象未以 '}' 收尾",
                ));
            }
            None => {
                return Err(ParseError::new(*pos, "对象未闭合：期望 ',' 或 '}'"));
            }
        }
    }
}

fn parse_array(chars: &[char], pos: &mut usize, depth: usize) -> Result<Json, ParseError> {
    *pos += 1; // '['
    let mut items = Vec::new();
    skip_ws(chars, pos);
    if chars.get(*pos) == Some(&']') {
        *pos += 1;
        return Ok(Json::Arr(items));
    }
    loop {
        items.push(parse_value(chars, pos, depth + 1)?);
        skip_ws(chars, pos);
        match chars.get(*pos) {
            Some(',') => *pos += 1,
            Some(']') => {
                *pos += 1;
                return Ok(Json::Arr(items));
            }
            Some(_) => {
                return Err(ParseError::new(
                    *pos,
                    "数组元素之间缺少 ','，或数组未以 ']' 收尾",
                ));
            }
            None => {
                return Err(ParseError::new(*pos, "数组未闭合：期望 ',' 或 ']'"));
            }
        }
    }
}

/// 解析字符串字面量，调用时 `chars[*pos]` 必须是起始引号。
fn parse_string(chars: &[char], pos: &mut usize) -> Result<String, ParseError> {
    debug_assert_eq!(chars.get(*pos), Some(&'"'));
    *pos += 1;
    let mut out = String::new();
    loop {
        let Some(&c) = chars.get(*pos) else {
            return Err(ParseError::new(*pos, "字符串未闭合：缺少结束引号"));
        };
        match c {
            '"' => {
                *pos += 1;
                return Ok(out);
            }
            '\\' => {
                let escape_pos = *pos;
                *pos += 1;
                let Some(&esc) = chars.get(*pos) else {
                    return Err(ParseError::new(*pos, "字符串未闭合：转义序列不完整"));
                };
                *pos += 1;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000c}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let code = parse_hex4(chars, pos)?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // 高代理：与紧随其后的 \uXXXX 低代理拼成一个码点。
                            let save = *pos;
                            if chars.get(*pos) == Some(&'\\') && chars.get(*pos + 1) == Some(&'u')
                            {
                                *pos += 2;
                                let low = parse_hex4(chars, pos)?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined =
                                        0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                    out.push(char::from_u32(combined).unwrap_or('\u{fffd}'));
                                } else {
                                    // 后面不是合法低代理：高代理单独按替换字符处理，
                                    // 并把已读的 "\u" 回退，交给下一轮当独立转义解析。
                                    *pos = save;
                                    out.push('\u{fffd}');
                                }
                            } else {
                                out.push('\u{fffd}');
                            }
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            // 孤立的低代理没有可配的高位，按替换字符处理。
                            out.push('\u{fffd}');
                        } else {
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                    }
                    other => {
                        return Err(ParseError::new(
                            escape_pos,
                            format!("非法转义字符 '\\{other}'"),
                        ));
                    }
                }
            }
            c if (c as u32) < 0x20 => {
                return Err(ParseError::new(
                    *pos,
                    format!("字符串中出现未转义的控制字符 {c:?}"),
                ));
            }
            c => {
                *pos += 1;
                out.push(c);
            }
        }
    }
}

fn parse_hex4(chars: &[char], pos: &mut usize) -> Result<u32, ParseError> {
    let mut code = 0u32;
    for _ in 0..4 {
        let Some(&h) = chars.get(*pos) else {
            return Err(ParseError::new(
                *pos,
                "\\u 转义缺少 4 位十六进制数字",
            ));
        };
        let Some(digit) = h.to_digit(16) else {
            return Err(ParseError::new(
                *pos,
                format!("\\u 转义中出现非十六进制字符 {h:?}"),
            ));
        };
        code = code * 16 + digit;
        *pos += 1;
    }
    Ok(code)
}

/// 字面量必须逐字符匹配，不允许 `truthy` 这类前缀被当成 `true`。
fn expect_literal(
    chars: &[char],
    pos: &mut usize,
    word: &str,
    value: Json,
) -> Result<Json, ParseError> {
    for expected in word.chars() {
        match chars.get(*pos) {
            Some(&actual) if actual == expected => *pos += 1,
            Some(&actual) => {
                return Err(ParseError::new(
                    *pos,
                    format!("期望字面量 {word:?}，实际遇到 {actual:?}"),
                ));
            }
            None => {
                return Err(ParseError::new(
                    *pos,
                    format!("期望字面量 {word:?}，输入提前结束"),
                ));
            }
        }
    }
    Ok(value)
}

/// 严格按 `-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?` 解析，超出 f64 范围返回错误。
fn parse_number(chars: &[char], pos: &mut usize) -> Result<Json, ParseError> {
    let start = *pos;
    if chars.get(*pos) == Some(&'-') {
        *pos += 1;
    }
    match chars.get(*pos) {
        Some('0') => {
            *pos += 1;
            if matches!(chars.get(*pos), Some(c) if c.is_ascii_digit()) {
                return Err(ParseError::new(*pos, "数字不接受前导零"));
            }
        }
        Some(c) if c.is_ascii_digit() => {
            while matches!(chars.get(*pos), Some(c) if c.is_ascii_digit()) {
                *pos += 1;
            }
        }
        _ => return Err(ParseError::new(*pos, "数字缺少整数部分")),
    }
    if chars.get(*pos) == Some(&'.') {
        *pos += 1;
        if !matches!(chars.get(*pos), Some(c) if c.is_ascii_digit()) {
            return Err(ParseError::new(*pos, "小数点之后缺少数字"));
        }
        while matches!(chars.get(*pos), Some(c) if c.is_ascii_digit()) {
            *pos += 1;
        }
    }
    if matches!(chars.get(*pos), Some('e' | 'E')) {
        *pos += 1;
        if matches!(chars.get(*pos), Some('+' | '-')) {
            *pos += 1;
        }
        if !matches!(chars.get(*pos), Some(c) if c.is_ascii_digit()) {
            return Err(ParseError::new(*pos, "指数部分缺少数字"));
        }
        while matches!(chars.get(*pos), Some(c) if c.is_ascii_digit()) {
            *pos += 1;
        }
    }
    let text: String = chars[start..*pos].iter().collect();
    match text.parse::<f64>() {
        Ok(n) if n.is_finite() => Ok(Json::Num(n)),
        Ok(_) => Err(ParseError::new(
            start,
            format!("数字 {text} 超出 f64 表示范围"),
        )),
        Err(_) => Err(ParseError::new(start, format!("数字 {text} 无法解析"))),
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

/// 严格模式与深度限制的反例/回归测试。
#[cfg(test)]
mod strict_tests {
    use super::*;

    #[test]
    fn rejects_invalid_literals() {
        for bad in ["not json", "truthy", "falsy", "nul", "tru", "fals", "t", "f", "n"] {
            assert!(parse(bad).is_none(), "应拒绝 {bad:?}");
        }
        assert_eq!(parse("true"), Some(Json::Bool(true)));
        assert_eq!(parse("false"), Some(Json::Bool(false)));
        assert_eq!(parse("null"), Some(Json::Null));
        assert_eq!(parse(" true \n"), Some(Json::Bool(true)));
    }

    #[test]
    fn rejects_trailing_content() {
        for bad in [r#"{"a":1} x"#, "123abc", "true false", "[] []", "null,"] {
            assert!(parse(bad).is_none(), "应拒绝尾随内容 {bad:?}");
        }
        // 合法的尾随空白仍然允许。
        assert!(parse("{\"a\":1}   \n\t\r").is_some());
        assert!(parse("  [1,2] ").is_some());
    }

    #[test]
    fn rejects_unclosed_strings() {
        for bad in [
            "\"abc",
            r#"{"a":"b}"#,
            "\"abc\\",
            "\"\\u12",
            "\"\u{1}",
        ] {
            assert!(parse(bad).is_none(), "应拒绝未闭合或非法字符串 {bad:?}");
        }
        assert_eq!(parse(r#""abc""#), Some(Json::Str("abc".into())));
    }

    #[test]
    fn rejects_bad_numbers() {
        for bad in [
            "01", "00", "-01", "--1", "+1", "1.", ".5", "1e", "1e+", "1e999", "-1e999",
            "0x10", "1.2.3", "-", "1e1e1", "1..2",
        ] {
            assert!(parse(bad).is_none(), "应拒绝非法数字 {bad:?}");
        }
        for good in [
            "0",
            "-0",
            "1",
            "-1",
            "12",
            "1.5",
            "-0.25",
            "1e3",
            "1E+3",
            "1e-3",
            "123456789012345678901234567890",
        ] {
            assert!(parse(good).is_some(), "应接受合法数字 {good:?}");
        }
    }

    #[test]
    fn enforces_depth_limit() {
        let at_limit = format!("{}0{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(parse(&at_limit).is_some(), "{MAX_DEPTH} 层应当允许");
        let too_deep = format!(
            "{}0{}",
            "[".repeat(MAX_DEPTH + 1),
            "]".repeat(MAX_DEPTH + 1)
        );
        assert!(parse(&too_deep).is_none(), "超过 {MAX_DEPTH} 层应当拒绝");
        // 对象嵌套同样受限。
        let deep_object = format!(
            "{}0{}",
            "{\"a\":".repeat(MAX_DEPTH + 1),
            "}".repeat(MAX_DEPTH + 1)
        );
        assert!(parse(&deep_object).is_none(), "对象嵌套超限应当拒绝");
    }

    #[test]
    fn surrogate_pairs_decode_to_one_char() {
        let value = parse(r#""\uD83D\uDE00""#).unwrap();
        assert_eq!(value, Json::Str("😀".into()));
    }

    #[test]
    fn error_message_reports_real_position() {
        // "not json" 的长度是 8，但真正的出错下标是 1（'o' 与 null 的 'u' 不符）。
        let err = value_from_text("not json").unwrap_err();
        assert!(err.contains("位置 1"), "错误文案应指出位置 1：{err}");
        assert!(!err.contains("位置 8"), "不应再报输入长度：{err}");

        let err = parse_strict(r#"{"a":1} x"#).unwrap_err();
        assert_eq!(err.position, 8, "尾随内容的出错下标：{err}");
        let err = parse_strict("\"abc").unwrap_err();
        assert_eq!(err.position, 4, "未闭合字符串的出错下标：{err}");
    }

    #[test]
    fn legal_inputs_parse_as_before() {
        let cases = [
            "123",
            "-0.5",
            "1e3",
            "[]",
            "{}",
            "[1,2]",
            r#"{"a":1}"#,
            r#""a\nb""#,
            "[[[[1]]]]",
            r#"{"a":{"b":[true,false,null]}}"#,
        ];
        for text in cases {
            let value = parse(text).unwrap_or_else(|| panic!("合法输入被拒绝：{text}"));
            let rendered = render(&value);
            assert_eq!(
                parse(&rendered).unwrap(),
                value,
                "合法输入往返后不一致：{text}"
            );
        }
        assert_eq!(parse("123"), Some(Json::Num(123.0)));
        assert_eq!(parse("[1,2]").map(|v| v.as_arr().len()), Some(2));
        assert_eq!(
            parse(r#"{"a":1}"#).and_then(|v| v.get("a").and_then(|n| n.as_usize())),
            Some(1)
        );
    }
}

use crate::value::Value;

/// JSON 文本 → 运行时值。
pub fn value_from_text(text: &str) -> Result<Value, String> {
    match parse_strict(text) {
        Ok(json) => Ok(to_value(&json)),
        Err(error) => Err(format!("JSON 解析失败（{error}）")),
    }
}

fn to_value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Num(n) => {
            if n.fract() == 0.0 && n.is_finite() && n.abs() < 9e15 {
                Value::Int(*n as i128)
            } else {
                Value::Float(*n)
            }
        }
        Json::Str(s) => Value::Str(s.clone()),
        Json::Arr(items) => Value::list(items.iter().map(to_value).collect()),
        Json::Obj(items) => Value::Map(
            items
                .iter()
                .map(|(k, v)| (Value::Str(k.clone()), to_value(v)))
                .collect(),
        ),
    }
}

/// 运行时值 → JSON 文本。
pub fn value_to_text(value: &Value) -> Result<String, String> {
    Ok(render(&to_json(value, 0)?))
}

fn to_json(value: &Value, depth: usize) -> Result<Json, String> {
    // 与解析侧共用同一个上限，避免"能写出去却读不回来"。
    if depth > MAX_DEPTH {
        return Err(format!("JSON 嵌套过深：超过 {MAX_DEPTH} 层"));
    }
    Ok(match value {
        Value::Null | Value::Unit => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(i) => Json::Num(*i as f64),
        Value::Float(f) => Json::Num(*f),
        Value::Str(s) => Json::Str(s.clone()),
        Value::Variant(name) => Json::Str(name.clone()),
        // 语法片段没有结构化表示，按文本序列化（见 0026）
        Value::Ast(text) => Json::Str(text.clone()),
        // 共享单元没有结构化表示，按内部值序列化
        Value::Cell(inner) => to_json(&inner.borrow(), depth + 1)?,
        Value::List(shared) => Json::Arr(
            shared
                .borrow()
                .iter()
                .map(|v| to_json(v, depth + 1))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Value::Map(entries) => Json::Obj(
            entries
                .iter()
                .map(|(k, v)| Ok((k.to_string(), to_json(v, depth + 1)?)))
                .collect::<Result<Vec<_>, String>>()?,
        ),
        Value::Record { name, fields } => {
            let mut items = vec![("__type".to_string(), Json::Str(name.clone()))];
            for (field, value) in fields {
                items.push((field.clone(), to_json(value, depth + 1)?));
            }
            Json::Obj(items)
        }
        Value::Ok(inner) => Json::Obj(vec![("ok".to_string(), to_json(inner, depth + 1)?)]),
        Value::Err(inner) => Json::Obj(vec![("err".to_string(), to_json(inner, depth + 1)?)]),
        Value::Closure(_) => return Err("闭包不能序列化为 JSON".into()),
        Value::Fn(_) => return Err("函数不能序列化为 JSON".into()),
        Value::Regex(_) => return Err("正则对象不能序列化为 JSON".into()),
        Value::Iter(_) => return Err("迭代器不能序列化为 JSON".into()),
    })
}

#[cfg(test)]
mod value_tests {
    use super::*;

    #[test]
    fn value_roundtrip() {
        let text = r#"{"name":"ada","age":36,"tags":["x","y"],"ok":true}"#;
        let value = value_from_text(text).unwrap();
        let back = value_to_text(&value).unwrap();
        assert_eq!(parse(&back).unwrap(), parse(text).unwrap());
    }

    #[test]
    fn integers_stay_integers() {
        let value = value_from_text("42").unwrap();
        assert_eq!(value, Value::Int(42));
    }
}
