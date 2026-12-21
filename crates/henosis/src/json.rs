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

/// 数字的 JSON 文本：整数形态不带小数点，其余按 f64 的 Display。
///
/// 超过 2^53（9e15）的整数值不再走整数格式化：f64 已经无法精确表示，
/// 按整数打印会悄悄改变数值。
pub fn render_number(n: f64) -> String {
    if n.fract() == 0.0 && n.is_finite() && n.abs() < 9e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

pub fn render(value: &Json) -> String {
    match value {
        Json::Null => "null".into(),
        Json::Bool(b) => b.to_string(),
        Json::Num(n) => render_number(*n),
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

/// 缩进渲染：`indent` 为每层空格数。
///
/// - `indent == 0` 与 `render` 逐字节一致（紧凑：无空格、无换行）；
/// - `indent > 0` 时容器每层换行，键值之间固定 `: `，空容器仍写作 `[]` / `{}`。
pub fn render_indented(value: &Json, indent: usize) -> String {
    if indent == 0 {
        return render(value);
    }
    let mut out = String::new();
    write_indented(value, indent, 0, &mut out);
    out
}

fn write_indented(value: &Json, indent: usize, level: usize, out: &mut String) {
    match value {
        Json::Arr(items) if !items.is_empty() => {
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                out.push_str(&" ".repeat(indent * (level + 1)));
                write_indented(item, indent, level + 1, out);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent * level));
            out.push(']');
        }
        Json::Obj(items) if !items.is_empty() => {
            out.push_str("{\n");
            for (index, (key, value)) in items.iter().enumerate() {
                out.push_str(&" ".repeat(indent * (level + 1)));
                out.push_str(&quote(key));
                out.push_str(": ");
                write_indented(value, indent, level + 1, out);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent * level));
            out.push('}');
        }
        other => out.push_str(&render(other)),
    }
}

/// 人读文本：与解释器 `Value::Display` 对同一份 JSON 的输出逐字节一致。
///
/// 这是 `print(Json 值)` 的事实源（C / LLVM 侧走 `rt_json_display`）：
/// 字符串不带引号、对象写作 `{key: value, ...}`、数组写作 `[a, b]`。
/// 要与 `Json.serialize`（真正的 JSON 文本）区分开。
pub fn display(value: &Json) -> String {
    let mut out = String::new();
    write_display(value, &mut out);
    out
}

fn write_display(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Num(n) => out.push_str(&render_number_display(*n)),
        Json::Str(s) => out.push_str(s),
        Json::Arr(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_display(item, out);
            }
            out.push(']');
        }
        Json::Obj(items) => {
            out.push('{');
            for (index, (key, item)) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                out.push_str(key);
                out.push_str(": ");
                write_display(item, out);
            }
            out.push('}');
        }
    }
}

/// 与 `Value::Display` 的 Float 分支一致：整数值补 `.0`。
fn render_number_display(n: f64) -> String {
    if n.fract() == 0.0 && n.is_finite() && n.abs() < 9e15 {
        format!("{}", n as i64)
    } else if n.fract() == 0.0 && n.is_finite() {
        format!("{n:.1}")
    } else {
        format!("{n}")
    }
}

/// 深比较：对象键顺序不参与。
pub fn equal(a: &Json, b: &Json) -> bool {
    match (a, b) {
        (Json::Null, Json::Null) => true,
        (Json::Bool(x), Json::Bool(y)) => x == y,
        (Json::Num(x), Json::Num(y)) => x == y,
        (Json::Str(x), Json::Str(y)) => x == y,
        (Json::Arr(xs), Json::Arr(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| equal(x, y))
        }
        (Json::Obj(xs), Json::Obj(ys)) => {
            if xs.len() != ys.len() {
                return false;
            }
            // 重复键在解析时原样保留，因此按键查找时用「第一次出现」，
            // 两边的重复键结构不同会被长度与逐项匹配共同拦下。
            xs.iter().all(|(key, x)| {
                ys.iter()
                    .find(|(other, _)| other == key)
                    .is_some_and(|(_, y)| equal(x, y))
            })
        }
        _ => false,
    }
}

/// RFC 6901 JSON Pointer：`""` 是根，`/items/0/id` 逐段下降。
///
/// 不存在的路径返回 `None`（对应语言层的 `Json?`），不是错误。
pub fn pointer<'a>(value: &'a Json, path: &str) -> Option<&'a Json> {
    if path.is_empty() {
        return Some(value);
    }
    let rest = path.strip_prefix('/')?;
    let mut current = value;
    for raw in rest.split('/') {
        let segment = unescape_pointer(raw);
        current = match current {
            Json::Obj(items) => {
                // 重复键取第一次出现（与 equal 的查找口径一致）
                &items.iter().find(|(key, _)| *key == segment)?.1
            }
            Json::Arr(items) => {
                // RFC 6901：数组下标是「0 或非零开头的一串数字」
                if segment.is_empty()
                    || !segment.chars().all(|c| c.is_ascii_digit())
                    || (segment.len() > 1 && segment.starts_with('0'))
                {
                    return None;
                }
                let index: usize = segment.parse().ok()?;
                items.get(index)?
            }
            _ => return None,
        };
    }
    Some(current)
}

fn unescape_pointer(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    let mut chars = segment.chars();
    while let Some(c) = chars.next() {
        if c == '~' {
            match chars.next() {
                Some('0') => out.push('~'),
                Some('1') => out.push('/'),
                Some(other) => {
                    out.push('~');
                    out.push(other);
                }
                None => out.push('~'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 元素数：数组与对象按元素计，其余（标量）为 0。
pub fn length(value: &Json) -> usize {
    match value {
        Json::Arr(items) => items.len(),
        Json::Obj(items) => items.len(),
        _ => 0,
    }
}

/// `Json.of` / `Json.serialize` 的入参拒绝信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonErrorInfo {
    /// 面向用户的说明（`e.message()`）。
    pub message: String,
    /// 出错的 JSON Pointer（`e.path`）；`""` 表示根。
    pub path: String,
    /// 解析错误的字符下标（`e.position`）；形状 / 序列化错误为 `None`。
    pub position: Option<usize>,
}

impl JsonErrorInfo {
    pub fn shape(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            path: path.into(),
            position: None,
        }
    }

    pub fn parse(position: usize, message: impl Into<String>) -> Self {
        Self {
            message: format!("JSON 解析失败（位置 {position}：{}）", message.into()),
            path: String::new(),
            position: Some(position),
        }
    }
}

/// 值的 JSON 种类编号：0 不是 JSON，1..6 与文档的六个变体一一对应。
///
/// C / LLVM 的 `switch` 解构按这个编号分派（`rt_json_kind`）。
pub const KIND_NULL: i64 = 1;
pub const KIND_BOOL: i64 = 2;
pub const KIND_NUMBER: i64 = 3;
pub const KIND_STRING: i64 = 4;
pub const KIND_ARRAY: i64 = 5;
pub const KIND_OBJECT: i64 = 6;

pub fn kind(value: &Json) -> i64 {
    match value {
        Json::Null => KIND_NULL,
        Json::Bool(_) => KIND_BOOL,
        Json::Num(_) => KIND_NUMBER,
        Json::Str(_) => KIND_STRING,
        Json::Arr(_) => KIND_ARRAY,
        Json::Obj(_) => KIND_OBJECT,
    }
}

/// 运行时值 → JSON 树（`Json.of` / `Json.serialize` 的共用规则）。
///
/// 与 LSP 的 `value_to_text` 不同：record **不加** `__type` 字段，
/// 字段名即键名、顺序即声明顺序（见 docs/stdlib/core/json.md）。
pub fn from_value(value: &Value) -> Result<Json, JsonErrorInfo> {
    from_value_at(value, String::new(), 0)
}

fn from_value_at(value: &Value, path: String, depth: usize) -> Result<Json, JsonErrorInfo> {
    if depth > MAX_DEPTH {
        return Err(JsonErrorInfo::shape(
            path,
            format!("JSON 嵌套过深：超过 {MAX_DEPTH} 层"),
        ));
    }
    Ok(match value {
        Value::Null | Value::Unit => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(i) => {
            let n = *i as f64;
            if n.abs() >= 9e15 && (n as i128) != *i {
                return Err(JsonErrorInfo::shape(
                    path,
                    format!("整数 {i} 超出 JSON 数字的精确表示范围"),
                ));
            }
            Json::Num(n)
        }
        Value::Float(f) => {
            if !f.is_finite() {
                return Err(JsonErrorInfo::shape(
                    path,
                    format!("数值 {f} 不能表示为 JSON 数字"),
                ));
            }
            Json::Num(*f)
        }
        Value::Str(s) => Json::Str(s.clone()),
        Value::Variant(name) => Json::Str(name.clone()),
        Value::Ast(text) => Json::Str(text.clone()),
        Value::Json(tree) => (**tree).clone(),
        Value::JsonError(info) => Json::Str(info.message.clone()),
        Value::Cell(inner) => {
            // 快照先落地：from_value_at 是递归的，锁不能跨语句。
            let deref: Value = crate::value::lock_cell(inner).clone();
            from_value_at(&deref, path, depth + 1)?
        }
        Value::List(shared) => {
            let items: Vec<Value> = crate::value::lock_list(shared).clone();
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                out.push(from_value_at(item, push_pointer(&path, &index.to_string()), depth + 1)?);
            }
            Json::Arr(out)
        }
        Value::Map(entries) => {
            let mut out = Vec::with_capacity(entries.len());
            for (key, item) in entries {
                let name = key.to_string();
                out.push((
                    name.clone(),
                    from_value_at(item, push_pointer(&path, &name), depth + 1)?,
                ));
            }
            Json::Obj(out)
        }
        Value::Record { name: _, fields } => {
            let mut out = Vec::with_capacity(fields.len());
            for (field, item) in fields {
                out.push((
                    field.clone(),
                    from_value_at(item, push_pointer(&path, field), depth + 1)?,
                ));
            }
            Json::Obj(out)
        }
        Value::Ok(inner) => Json::Obj(vec![(
            "ok".to_string(),
            from_value_at(inner, push_pointer(&path, "ok"), depth + 1)?,
        )]),
        Value::Err(inner) => Json::Obj(vec![(
            "err".to_string(),
            from_value_at(inner, push_pointer(&path, "err"), depth + 1)?,
        )]),
        Value::Closure(_) => {
            return Err(JsonErrorInfo::shape(path, "闭包不能序列化为 JSON"));
        }
        Value::Fn(_) => return Err(JsonErrorInfo::shape(path, "函数不能序列化为 JSON")),
        // Bytes 没有 Json 变体（ADR 0044 D6）：**绝不隐式 Base64**——隐式编码会让同一个
        // 字节串在不同序列化路径下得到不同文本，调用方也无法从 JSON 反推编码。
        Value::Bytes(_) => {
            return Err(JsonErrorInfo::shape(
                path,
                "Bytes 不能序列化为 JSON：先显式编码（b.to(.hex) / b.to(.base64)）再序列化（ADR 0044 D6）",
            ))
        }
        Value::Regex(_) => {
            return Err(JsonErrorInfo::shape(path, "正则对象不能序列化为 JSON"));
        }
        Value::Iter(_) => {
            return Err(JsonErrorInfo::shape(path, "迭代器不能序列化为 JSON"));
        }
        // 元组按**数组**序列化：位置信息在 JSON 里没有别的载体，
        // 元素顺序就是元组的位置顺序（与 Python 的 tuple → JSON array 同口径）。
        Value::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                out.push(from_value_at(item, push_pointer(&path, &index.to_string()), depth + 1)?);
            }
            Json::Arr(out)
        }
    })
}

/// 拼一段 JSON Pointer（键里的 `~` / `/` 按 RFC 6901 转义）。
pub fn push_pointer(path: &str, segment: &str) -> String {
    let escaped = segment.replace('~', "~0").replace('/', "~1");
    format!("{path}/{escaped}")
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
        Value::Cell(inner) => {
            // 快照先落地：to_json 是递归的，锁不能跨语句。
            let deref: Value = crate::value::lock_cell(inner).clone();
            to_json(&deref, depth + 1)?
        }
        Value::List(shared) => {
            let items: Vec<Value> = crate::value::lock_list(shared).clone();
            Json::Arr(items.iter().map(|v| to_json(v, depth + 1)).collect::<Result<Vec<_>, _>>()?)
        }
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
        // 同 `from_value` 一侧：Bytes 必须显式编码，不做隐式 Base64（ADR 0044 D6）
        Value::Bytes(_) => return Err("Bytes 不能序列化为 JSON：先显式编码（b.to(.hex) / b.to(.base64)）（ADR 0044 D6）".into()),
        Value::Json(tree) => (**tree).clone(),
        Value::JsonError(info) => Json::Str(info.message.clone()),
        // 元组 → JSON 数组（与 from_value 那个方向同一条规则）
        Value::Tuple(items) => Json::Arr(
            items
                .iter()
                .map(|v| to_json(v, depth + 1))
                .collect::<Result<Vec<_>, _>>()?,
        ),
    })
}

#[cfg(test)]
mod stdlib_tests {
    use super::*;

    #[test]
    fn pointer_follows_rfc6901() {
        let doc = parse(r#"{"items":[{"id":1},{"id":2}],"a/b":{"~x":true}}"#).unwrap();
        assert!(pointer(&doc, "").is_some());
        assert_eq!(pointer(&doc, "/items/1/id"), Some(&Json::Num(2.0)));
        assert_eq!(pointer(&doc, "/a~1b/~0x"), Some(&Json::Bool(true)));
        assert!(pointer(&doc, "/items/2").is_none());
        assert!(pointer(&doc, "/items/01").is_none(), "不允许前导零下标");
        assert!(pointer(&doc, "items").is_none(), "必须以 / 开头");
        assert!(pointer(&doc, "/missing").is_none());
    }

    #[test]
    fn equal_ignores_object_key_order() {
        let a = parse(r#"{"a":1,"b":[true,null]}"#).unwrap();
        let b = parse(r#"{"b":[true,null],"a":1}"#).unwrap();
        assert!(equal(&a, &b));
        let c = parse(r#"{"a":1,"b":[true,false]}"#).unwrap();
        assert!(!equal(&a, &c));
        assert!(!equal(&a, &Json::Null));
    }

    #[test]
    fn length_counts_containers_only() {
        assert_eq!(length(&parse("[1,2,3]").unwrap()), 3);
        assert_eq!(length(&parse(r#"{"a":1,"b":2}"#).unwrap()), 2);
        assert_eq!(length(&parse("\"abcd\"").unwrap()), 0);
        assert_eq!(length(&Json::Null), 0);
    }

    #[test]
    fn indented_render_is_stable() {
        let value = parse(r#"{"a":[1,2],"b":{},"c":[]}"#).unwrap();
        let pretty = render_indented(&value, 2);
        assert_eq!(
            pretty,
            "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": {},\n  \"c\": []\n}"
        );
        // indent: 0 与紧凑渲染逐字节一致
        assert_eq!(render_indented(&value, 0), render(&value));
    }

    #[test]
    fn display_matches_value_display() {
        let value = parse(r#"{"name":"ada","age":36,"tags":["x"]}"#).unwrap();
        assert_eq!(display(&value), "{name: ada, age: 36, tags: [x]}");
    }

    #[test]
    fn from_value_maps_records_without_type_tag() {
        let value = Value::Record {
            name: "Order".into(),
            fields: vec![
                ("id".into(), Value::Str("A-1".into())),
                ("total".into(), Value::Float(12.5)),
            ],
        };
        let tree = from_value(&value).unwrap();
        assert_eq!(render(&tree), r#"{"id":"A-1","total":12.5}"#);
        // 闭包不可序列化，错误带路径
        assert!(from_value(&Value::Closure(0)).is_err());
    }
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
