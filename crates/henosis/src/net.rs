//! 网络（std 层）：Url / Header / Request / Response / Tls / NetError 与 fetch。
//!
//! 设计口径见 docs/decisions/0030-net-api.md（D1–D7）。要点：
//! - Url 自研 RFC 3986 子集，join 按 §5.2 strict（回归用例是 §5.4 的官方表）；
//! - Header 是**有序条目列表**（保序、保重复），名字存小写、查值大小写不敏感；
//! - 4xx / 5xx 不是错误，返回 Ok(Response)；传输/协议失败才是 Err(NetError)；
//! - Net.get/post/put/delete 是 P1 的过渡别名（P2 删除，见 0030 D1）。

use crate::value::Value;
use std::io::Read;
use std::time::Duration;

// ---------------------------------------------------------------- 返回壳

fn ok(value: Value) -> Value {
    Value::Ok(Box::new(value))
}

/// NetError 记录（0030 D2）：kind / url / status / detail，e.message() 由内建分派读 detail。
pub fn net_error(kind: &str, url: &str, status: Option<i128>, detail: impl Into<String>) -> Value {
    Value::Err(Box::new(Value::Record {
        name: "NetError".to_string(),
        fields: vec![
            ("kind".to_string(), Value::Str(kind.to_string())),
            ("url".to_string(), Value::Str(url.to_string())),
            (
                "status".to_string(),
                status.map(Value::Int).unwrap_or(Value::Null),
            ),
            ("detail".to_string(), Value::Str(detail.into())),
        ],
    }))
}

fn record_field<'a>(value: &'a Value, field: &str) -> &'a Value {
    match value {
        Value::Record { fields, .. } => fields
            .iter()
            .find(|(name, _)| name == field)
            .map(|(_, value)| value)
            .unwrap_or(&Value::Null),
        _ => &Value::Null,
    }
}

fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::Str(text) => Some(text.clone()),
        _ => None,
    }
}

fn optional_text(value: &Value) -> Option<String> {
    match value {
        Value::Str(text) => Some(text.clone()),
        _ => None,
    }
}

// ------------------------------------------------------- 百分号编码（D3.5）

#[derive(Clone, Copy, PartialEq)]
enum Component {
    Scheme,
    UserInfo,
    Host,
    Path,
    Query,
    Fragment,
    /// 严格值编码（Net.urlEncode）：只保留 unreserved
    Value,
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn is_sub_delim(byte: u8) -> bool {
    matches!(
        byte,
        b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'='
    )
}

/// 分量字符集（0030 D3.5）。返回 true 表示**原样保留**。
fn allowed(component: Component, byte: u8) -> bool {
    if is_unreserved(byte) {
        return true;
    }
    match component {
        // scheme = ALPHA DIGIT "+" "-" "."
        Component::Scheme => matches!(byte, b'+' | b'-' | b'.'),
        // userinfo = unreserved + sub-delims + ":"
        Component::UserInfo => is_sub_delim(byte) || byte == b':',
        // host(reg-name) = unreserved + sub-delims（IPv6 字面量单独处理）
        Component::Host => is_sub_delim(byte),
        // path = unreserved + sub-delims + ":" "@" + "/"
        Component::Path => is_sub_delim(byte) || matches!(byte, b':' | b'@' | b'/'),
        // query = unreserved + sub-delims + ":" "@" "/" "?"；
        // 但 "+" 必须编成 %2B（0030 D3.5：否则会被表单解码当成空格）。
        // "&" "=" 是参数分隔符，整体 query 串里保留（单值编码由 Net.urlEncode 负责）。
        Component::Query => {
            (is_sub_delim(byte) && byte != b'+') || matches!(byte, b':' | b'@' | b'/' | b'?')
        }
        // fragment = unreserved + sub-delims + ":" "@" "/" "?"
        Component::Fragment => is_sub_delim(byte) || matches!(byte, b':' | b'@' | b'/' | b'?'),
        // 严格值编码：只保留 unreserved
        Component::Value => false,
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// 按分量重新编码：合法的 %XX 原样保留（十六进制统一大写），其余非法字符按 UTF-8 字节编码。
///
/// 这样空格恒为 %20、query 里的 "+" 恒为 %2B（0030 D3.5），且不会二次编码。
fn normalize(component: Component, text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                out.push('%');
                out.push(HEX[high as usize]);
                out.push(HEX[low as usize]);
                index += 3;
                continue;
            }
        }
        if byte.is_ascii() && allowed(component, byte) {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize]);
            out.push(HEX[(byte & 0x0f) as usize]);
        }
        index += 1;
    }
    out
}

const HEX: [char; 16] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'A', 'B', 'C', 'D', 'E', 'F',
];

/// Net.urlEncode：严格值编码，只保留 unreserved（0030 D3.5）。
pub fn urlencode(input: &str) -> String {
    normalize(Component::Value, input)
}

// ------------------------------------------------------------------- Url

/// RFC 3986 的 URL 值（0030 D3.1）。字段是解析后的分量，序列化时重新拼装。
#[derive(Clone, Debug, PartialEq)]
pub struct Url {
    pub scheme: String,
    pub userinfo: Option<String>,
    pub host: String,
    pub port: Option<i128>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

/// `Url` 的字段表，**按声明的顺序**——这是 C ABI 里 `rt_url_str_field` /
/// `rt_url_int_field` 的 `field` 编号的唯一来源（解释器、C、LLVM 三路共用）。
///
/// 每一项是 `(字段名, 是不是文本字段)`：文本字段走 `rt_url_str_field`
/// （`Option<Text>` 的缺席由返回值 `-1` 表示），其余走 `rt_url_int_field`
/// （`Option<Integer>` 的缺席由返回值 `0` 表示）。**没有第三种表示**：
/// 缺席绝不用空串 / 魔法值编码，见 `docs/stdlib/std/net.md` 的字段表。
pub const URL_FIELDS: &[(&str, bool)] = &[
    ("scheme", true),
    ("userinfo", true),
    ("host", true),
    ("port", false),
    ("path", true),
    ("query", true),
    ("fragment", true),
];

/// 字段名 → `URL_FIELDS` 里的下标（ABI 的 `field` 编号）。
pub fn url_field_index(name: &str) -> Option<i32> {
    URL_FIELDS
        .iter()
        .position(|(field, _)| *field == name)
        .map(|index| index as i32)
}

/// 字段名在语言层是不是 `Text?`（`userinfo` / `query` / `fragment`）。
///
/// 后端用它决定「这个字段缺席时要写成 `Value::Null` 还是空串」——两者在语言层
/// 是两种值，混用就是本文件 `to_value` 修掉的那处歧义。
pub fn url_field_is_optional(name: &str) -> bool {
    matches!(name, "userinfo" | "query" | "fragment" | "port")
}

impl Url {
    /// 是否有 authority 分量。空 host 视为「没有 authority」（g:h 这类）。
    fn has_authority(&self) -> bool {
        !self.host.is_empty() || self.userinfo.is_some() || self.port.is_some()
    }

    /// 序列化回 URL 文本（各分量按 D3.5 的字符集重新编码）。
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&normalize(Component::Scheme, &self.scheme));
        out.push(':');
        if self.has_authority() {
            out.push_str("//");
            if let Some(userinfo) = &self.userinfo {
                out.push_str(&normalize(Component::UserInfo, userinfo));
                out.push('@');
            }
            let host = self.host.to_ascii_lowercase();
            if host.starts_with('[') && host.ends_with(']') {
                // IPv6 字面量：方括号与 ":" 原样保留
                out.push_str(&host);
            } else {
                out.push_str(&normalize(Component::Host, &host));
            }
            if let Some(port) = self.port {
                out.push(':');
                out.push_str(&port.to_string());
            }
        }
        out.push_str(&normalize(Component::Path, &self.path));
        if let Some(query) = &self.query {
            out.push('?');
            out.push_str(&normalize(Component::Query, query));
        }
        if let Some(fragment) = &self.fragment {
            out.push('#');
            out.push_str(&normalize(Component::Fragment, fragment));
        }
        out
    }

    fn to_value(&self) -> Value {
        Value::Record {
            name: "Url".to_string(),
            fields: vec![
                ("scheme".to_string(), Value::Str(self.scheme.clone())),
                (
                    "userinfo".to_string(),
                    self.userinfo.clone().map(Value::Str).unwrap_or(Value::Null),
                ),
                ("host".to_string(), Value::Str(self.host.clone())),
                (
                    "port".to_string(),
                    self.port.map(Value::Int).unwrap_or(Value::Null),
                ),
                ("path".to_string(), Value::Str(self.path.clone())),
                // `query` / `fragment` 的语言层类型是 `Text?`（docs/stdlib/std/net.md）。
                //
                // 以前这两行写成 `Value::Str(unwrap_or_default())`，于是 **None 与
                // Some("") 编码成同一个值**：`Url.parse("http://a.com/x")` 与
                // `http://a.com/x?` 因此无法区分，`u.query == null` 恒为 false、
                // `u.query ?? "NONE"` 恒取到空串。同一条 `to_value` 里 `userinfo` /
                // `port` 用的就是 `Value::Null`——这两行是遗漏，不是设计。
                (
                    "query".to_string(),
                    self.query.clone().map(Value::Str).unwrap_or(Value::Null),
                ),
                (
                    "fragment".to_string(),
                    self.fragment.clone().map(Value::Str).unwrap_or(Value::Null),
                ),
            ],
        }
    }

    fn from_value(value: &Value) -> Option<Url> {
        if !matches!(value, Value::Record { name, .. } if name == "Url") {
            return None;
        }
        Some(Url {
            scheme: text_of(record_field(value, "scheme"))?,
            userinfo: optional_text(record_field(value, "userinfo")),
            host: text_of(record_field(value, "host"))?,
            port: match record_field(value, "port") {
                Value::Int(port) => Some(*port),
                _ => None,
            },
            path: text_of(record_field(value, "path"))?,
            query: optional_text(record_field(value, "query")),
            fragment: optional_text(record_field(value, "fragment")),
        })
    }

    /// 同名 query 参数取第一个；缺席是 None，出现但无值是 Some("")（0030 D3.4）。
    pub fn query_first(&self, name: &str) -> Option<String> {
        let query = self.query.as_ref()?;
        for pair in query.split('&') {
            let (key, value) = match pair.split_once('=') {
                Some((key, value)) => (key, value),
                None => (pair, ""),
            };
            if decode_form(key) == name {
                return Some(decode_form(value));
            }
        }
        None
    }

    /// 同名 query 参数的全部值，按线上顺序（0030 D3.4）。
    pub fn query_all(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let Some(query) = self.query.as_ref() else {
            return out;
        };
        for pair in query.split('&') {
            let (key, value) = match pair.split_once('=') {
                Some((key, value)) => (key, value),
                None => (pair, ""),
            };
            if decode_form(key) == name {
                out.push(decode_form(value));
            }
        }
        out
    }
}

/// application/x-www-form-urlencoded 解码：+ 当空格，%XX 解码，非法 %ZZ 原样保留。
fn decode_form(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'+' {
            out.push(b' ');
            index += 1;
            continue;
        }
        if byte == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(byte);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// RFC 3986 §5.2.4 的 remove_dot_segments。
pub fn remove_dot_segments(path: &str) -> String {
    let mut input = path.to_string();
    let mut output = String::new();
    while !input.is_empty() {
        if input.starts_with("../") {
            input.drain(..3);
        } else if input.starts_with("./") {
            input.drain(..2);
        } else if input.starts_with("/./") {
            input.replace_range(..3, "/");
        } else if input == "/." {
            input = "/".to_string();
        } else if input.starts_with("/../") {
            input.replace_range(..4, "/");
            remove_last_segment(&mut output);
        } else if input == "/.." {
            input = "/".to_string();
            remove_last_segment(&mut output);
        } else if input == "." || input == ".." {
            input.clear();
        } else {
            let start = usize::from(input.starts_with('/'));
            let end = input[start..]
                .find('/')
                .map(|index| index + start)
                .unwrap_or(input.len());
            output.push_str(&input[..end]);
            input.drain(..end);
        }
    }
    output
}

fn remove_last_segment(output: &mut String) {
    match output.rfind('/') {
        Some(index) => output.truncate(index),
        None => output.clear(),
    }
}
/// RFC 3986 的引用（可能是相对引用）：scheme / authority 都可能缺席。
struct Reference {
    scheme: Option<String>,
    userinfo: Option<String>,
    host: Option<String>,
    port: Option<i128>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

fn parse_port(raw: &str) -> Result<Option<i128>, String> {
    if raw.is_empty() {
        return Ok(None);
    }
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("端口不是数字：{raw}"));
    }
    match raw.parse::<i128>() {
        Ok(port) if (0..=65535).contains(&port) => Ok(Some(port)),
        _ => Err(format!("端口超出范围：{raw}")),
    }
}

/// 拆 authority 为 userinfo / host / port（RFC 3986 §3.2）。
fn split_authority(authority: &str) -> Result<(Option<String>, String, Option<i128>), String> {
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(index) => (Some(authority[..index].to_string()), &authority[index + 1..]),
        None => (None, authority),
    };
    if hostport.starts_with('[') {
        let Some(close) = hostport.find(']') else {
            return Err(format!("IPv6 字面量缺少右方括号：{hostport}"));
        };
        let host = hostport[..=close].to_string();
        let rest = &hostport[close + 1..];
        let port = if rest.is_empty() {
            None
        } else if let Some(raw) = rest.strip_prefix(':') {
            parse_port(raw)?
        } else {
            return Err(format!("authority 形状不认识：{authority}"));
        };
        return Ok((userinfo, host, port));
    }
    let (host, port) = match hostport.rfind(':') {
        Some(index) => {
            let raw = &hostport[index + 1..];
            (hostport[..index].to_string(), parse_port(raw)?)
        }
        None => (hostport.to_string(), None),
    };
    Ok((userinfo, host, port))
}

/// 拆任意引用（不要求绝对）。
fn split_reference(input: &str) -> Result<Reference, String> {
    let mut rest = input;
    let fragment = match rest.find('#') {
        Some(index) => {
            let fragment = rest[index + 1..].to_string();
            rest = &rest[..index];
            Some(fragment)
        }
        None => None,
    };
    let query = match rest.find('?') {
        Some(index) => {
            let query = rest[index + 1..].to_string();
            rest = &rest[..index];
            Some(query)
        }
        None => None,
    };
    // scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." ) ":"，且第一个冒号之前不能有斜杠
    let mut scheme = None;
    if let Some(colon) = rest.find(':') {
        let candidate = &rest[..colon];
        let mut bytes = candidate.bytes();
        let valid = bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic())
            && bytes
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
            && !candidate.contains('/');
        if valid {
            scheme = Some(candidate.to_string());
            rest = &rest[colon + 1..];
        }
    }
    let (userinfo, host, port, path) = if let Some(after) = rest.strip_prefix("//") {
        let (authority, path) = match after.find('/') {
            Some(index) => (&after[..index], &after[index..]),
            None => (after, ""),
        };
        let (userinfo, host, port) = split_authority(authority)?;
        (userinfo, Some(host), port, path.to_string())
    } else {
        (None, None, None, rest.to_string())
    };
    Ok(Reference {
        scheme,
        userinfo,
        host,
        port,
        path,
        query,
        fragment,
    })
}

fn normalized_reference(
    scheme: &Option<String>,
    userinfo: &Option<String>,
    host: &Option<String>,
    port: Option<i128>,
    path: &str,
    query: &Option<String>,
    fragment: &Option<String>,
) -> Url {
    Url {
        scheme: scheme.clone().unwrap_or_default().to_ascii_lowercase(),
        userinfo: userinfo
            .as_ref()
            .map(|text| normalize(Component::UserInfo, text)),
        // D3.2：host 规范化为小写（IPv6 字面量同样小写十六进制）
        host: host.clone().unwrap_or_default().to_ascii_lowercase(),
        port,
        path: normalize(Component::Path, path),
        query: query.as_ref().map(|text| normalize(Component::Query, text)),
        fragment: fragment
            .as_ref()
            .map(|text| normalize(Component::Fragment, text)),
    }
}

/// Url.parse：只接受绝对 URI（0030 D3.2），失败一律 Err(.protocol)，不抛。
pub fn parse(input: &str) -> Result<Url, String> {
    if input.is_empty() {
        return Err("URL 为空".to_string());
    }
    let reference = split_reference(input)?;
    let Some(scheme) = reference.scheme.clone() else {
        return Err(format!("缺少 scheme，不是绝对 URI：{input}"));
    };
    let mut url = normalized_reference(
        &Some(scheme),
        &reference.userinfo,
        &reference.host,
        reference.port,
        &reference.path,
        &reference.query,
        &reference.fragment,
    );
    // D3.2：空路径对 http(s) 规范化为 "/"
    if url.path.is_empty() && matches!(url.scheme.as_str(), "http" | "https") {
        url.path = "/".to_string();
    }
    Ok(url)
}

/// RFC 3986 §5.2（strict）+ §5.4 的官方用例表（见本文件的单元测试）。
pub fn join(base: &Url, reference: &str) -> Result<Url, String> {
    let r = split_reference(reference)?;
    let mut target = Url {
        scheme: base.scheme.clone(),
        userinfo: None,
        host: String::new(),
        port: None,
        path: String::new(),
        query: None,
        fragment: r
            .fragment
            .as_ref()
            .map(|text| normalize(Component::Fragment, text)),
    };
    if let Some(scheme) = &r.scheme {
        target.scheme = scheme.to_ascii_lowercase();
        target.userinfo = r
            .userinfo
            .as_ref()
            .map(|text| normalize(Component::UserInfo, text));
        target.host = r.host.clone().unwrap_or_default();
        target.port = r.port;
        target.path = normalize(Component::Path, &remove_dot_segments(&r.path));
        target.query = r.query.as_ref().map(|text| normalize(Component::Query, text));
    } else if r.host.is_some() {
        target.userinfo = r
            .userinfo
            .as_ref()
            .map(|text| normalize(Component::UserInfo, text));
        target.host = r.host.clone().unwrap_or_default();
        target.port = r.port;
        target.path = normalize(Component::Path, &remove_dot_segments(&r.path));
        target.query = r.query.as_ref().map(|text| normalize(Component::Query, text));
    } else {
        if r.path.is_empty() {
            target.path = base.path.clone();
            target.query = match &r.query {
                Some(text) => Some(normalize(Component::Query, text)),
                None => base.query.clone(),
            };
        } else if r.path.starts_with('/') {
            target.path = normalize(Component::Path, &remove_dot_segments(&r.path));
            target.query = r.query.as_ref().map(|text| normalize(Component::Query, text));
        } else {
            let merged = merge_paths(base, &r.path);
            target.path = normalize(Component::Path, &remove_dot_segments(&merged));
            target.query = r.query.as_ref().map(|text| normalize(Component::Query, text));
        }
        target.userinfo = base.userinfo.clone();
        target.host = base.host.clone();
        target.port = base.port;
    }
    Ok(target)
}

/// RFC 3986 §5.2.3 的 merge。路径拼接在**编码前**做（原始分量）。
fn merge_paths(base: &Url, path: &str) -> String {
    if base.has_authority() && base.path.is_empty() {
        return format!("/{path}");
    }
    match base.path.rfind('/') {
        Some(index) => format!("{}{}", &base.path[..=index], path),
        None => path.to_string(),
    }
}
// --------------------------------------------------------------- Header

fn header_entry_value(name: &str, value: &str) -> Value {
    Value::Record {
        name: "HeaderEntry".to_string(),
        fields: vec![
            ("name".to_string(), Value::Str(name.to_string())),
            ("value".to_string(), Value::Str(value.to_string())),
        ],
    }
}

pub fn header_value(entries: Vec<(String, String)>) -> Value {
    Value::Record {
        name: "Header".to_string(),
        fields: vec![(
            "entries".to_string(),
            Value::list(
                entries
                    .iter()
                    .map(|(name, value)| header_entry_value(name, value))
                    .collect(),
            ),
        )],
    }
}

/// 读取 Header 的条目；兼容旧的 Map（过渡别名用）。缺省 / null 视为空集。
pub fn header_entries(value: &Value) -> Option<Vec<(String, String)>> {
    match value {
        Value::Null | Value::Unit => Some(Vec::new()),
        Value::Map(entries) => Some(
            entries
                .iter()
                .filter_map(|(key, value)| Some((text_of(key)?, text_of(value)?)))
                .collect(),
        ),
        Value::Record { name, fields } if name == "Header" => {
            let entries = fields
                .iter()
                .find(|(field, _)| field == "entries")
                .map(|(_, value)| value)?;
            match entries {
                Value::Null | Value::Unit => Some(Vec::new()),
                Value::List(shared) => {
                    // 快照先落地：闭包里要读每条记录，锁不能跨语句。
                    let entries: Vec<Value> = crate::value::lock_list(shared).clone();
                    Some(
                        entries
                            .iter()
                            .filter_map(|entry| {
                                Some((
                                    text_of(record_field(entry, "name"))?,
                                    text_of(record_field(entry, "value"))?,
                                ))
                            })
                            .collect(),
                    )
                }
                _ => None,
            }
        }
        _ => None,
    }
}

pub fn header_length(value: &Value) -> Option<i128> {
    header_entries(value).map(|entries| entries.len() as i128)
}

// ------------------------------------------------------------ 构造器

pub fn constructor_fields(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "Url" => Some(&[
            "scheme", "userinfo", "host", "port", "path", "query", "fragment",
        ]),
        "HeaderEntry" => Some(&["name", "value"]),
        "Header" => Some(&["entries"]),
        "Request" => Some(&[
            "url",
            "method",
            "headers",
            "body",
            "bodyBytes",
            "timeout",
            "tls",
            "followRedirects",
        ]),
        "Response" => Some(&["status", "headers", "url", "body", "bodyBytes"]),
        "Tls" => Some(&["verify", "roots", "serverName"]),
        "NetError" => Some(&["kind", "url", "status", "detail"]),
        _ => None,
    }
}

/// 内建记录构造：缺字段为 null（0030 D5.1：缺省语义放在 fetch 入口）。
pub fn construct(name: &str, fields: &[(String, Value)]) -> Value {
    let names = constructor_fields(name).unwrap_or(&[]);
    let mut out = Vec::with_capacity(names.len());
    for field in names {
        let value = fields
            .iter()
            .find(|(given, _)| given == field)
            .map(|(_, value)| value.clone())
            .unwrap_or(Value::Null);
        out.push(((*field).to_string(), value));
    }
    if name == "Header" {
        // 空 Header() 是合法值：entries 归一成空列表，不是 null（0030 D4.2）
        if let Some((_, value)) = out.iter_mut().find(|(field, _)| field == "entries") {
            if matches!(value, Value::Null | Value::Unit) {
                *value = Value::list(Vec::new());
            }
        }
    }
    Value::Record {
        name: name.to_string(),
        fields: out,
    }
}

// ---------------------------------------------------------- 静态 / 实例分派

/// 静态方法：返回 None 表示「不是 net 的静态方法」，交给别的分派。
pub fn static_method(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    if !matches!(
        name,
        "Url.parse"
            | "Url.join"
            | "fetch"
            | "Net.fetch"
            | "net.fetch"
            | "Net.get"
            | "Net.post"
            | "Net.put"
            | "Net.delete"
            | "Net.urlEncode"
    ) {
        return None;
    }
    Some(dispatch_static(name, args))
}

fn dispatch_static(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "Url.parse" => {
            let Some(text) = args.first().and_then(text_of) else {
                return Err("Url.parse 需要字符串".to_string());
            };
            match parse(&text) {
                Ok(url) => Ok(ok(url.to_value())),
                Err(detail) => Ok(net_error("protocol", &text, None, detail)),
            }
        }
        "Url.join" => {
            let Some(base) = args.first() else {
                return Err("Url.join 需要 base 与 ref".to_string());
            };
            let Some(base) = Url::from_value(base) else {
                return Ok(net_error(
                    "protocol",
                    "",
                    None,
                    "Url.join 的第一个实参必须是 Url",
                ));
            };
            let Some(reference) = args.get(1).and_then(text_of) else {
                return Err("Url.join 的第二个实参必须是 String".to_string());
            };
            match join(&base, &reference) {
                Ok(url) => Ok(ok(url.to_value())),
                Err(detail) => Ok(net_error("protocol", &base.to_text(), None, detail)),
            }
        }
        "fetch" | "Net.fetch" | "net.fetch" => {
            let Some(request) = args.first() else {
                return Ok(net_error("protocol", "", None, "fetch 需要 Request"));
            };
            Ok(fetch(request))
        }
        "Net.get" => Ok(legacy("get", args)),
        "Net.post" => Ok(legacy("post", args)),
        "Net.put" => Ok(legacy("put", args)),
        "Net.delete" => Ok(legacy("delete", args)),
        "Net.urlEncode" => Ok(Value::Str(urlencode(
            &args.first().and_then(text_of).unwrap_or_default(),
        ))),
        _ => unreachable!("静态名已在 static_method 里过滤"),
    }
}

/// 实例方法：只认 net 的记录类型，其余返回 None。
pub fn method(receiver: &Value, name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    let Value::Record {
        name: type_name, ..
    } = receiver
    else {
        return None;
    };
    match type_name.as_str() {
        "Url" => {
            let url = Url::from_value(receiver)?;
            match name {
                "query" => {
                    let Some(wanted) = args.first().and_then(text_of) else {
                        return Some(Err("query 需要参数名".to_string()));
                    };
                    Some(Ok(url
                        .query_first(&wanted)
                        .map(Value::Str)
                        .unwrap_or(Value::Null)))
                }
                "queryAll" => {
                    let Some(wanted) = args.first().and_then(text_of) else {
                        return Some(Err("queryAll 需要参数名".to_string()));
                    };
                    Some(Ok(Value::list(
                        url.query_all(&wanted)
                            .into_iter()
                            .map(Value::Str)
                            .collect(),
                    )))
                }
                "join" => {
                    let Some(reference) = args.first().and_then(text_of) else {
                        return Some(Err("join 需要相对引用字符串".to_string()));
                    };
                    Some(Ok(match join(&url, &reference) {
                        Ok(joined) => ok(joined.to_value()),
                        Err(detail) => net_error("protocol", &url.to_text(), None, detail),
                    }))
                }
                _ => None,
            }
        }
        "Header" => {
            let entries = header_entries(receiver)?;
            let wanted = || -> Result<String, String> {
                args.first()
                    .and_then(text_of)
                    .map(|text| text.to_ascii_lowercase())
                    .ok_or_else(|| format!("{name} 需要头名"))
            };
            match name {
                "get" => {
                    let wanted = match wanted() {
                        Ok(value) => value,
                        Err(message) => return Some(Err(message)),
                    };
                    Some(Ok(entries
                        .iter()
                        .find(|(entry, _)| entry.to_ascii_lowercase() == wanted)
                        .map(|(_, value)| Value::Str(value.clone()))
                        .unwrap_or(Value::Null)))
                }
                "getAll" => {
                    let wanted = match wanted() {
                        Ok(value) => value,
                        Err(message) => return Some(Err(message)),
                    };
                    Some(Ok(Value::list(
                        entries
                            .iter()
                            .filter(|(entry, _)| entry.to_ascii_lowercase() == wanted)
                            .map(|(_, value)| Value::Str(value.clone()))
                            .collect(),
                    )))
                }
                "with" => {
                    let (Some(header), Some(value)) = (
                        args.first().and_then(text_of),
                        args.get(1).and_then(text_of),
                    ) else {
                        return Some(Err("with 需要头名与值".to_string()));
                    };
                    let mut out = entries;
                    out.push((header.to_ascii_lowercase(), value));
                    Some(Ok(header_value(out)))
                }
                "set" => {
                    let (Some(header), Some(value)) = (
                        args.first().and_then(text_of),
                        args.get(1).and_then(text_of),
                    ) else {
                        return Some(Err("set 需要头名与值".to_string()));
                    };
                    let wanted = header.to_ascii_lowercase();
                    let mut out: Vec<(String, String)> = Vec::new();
                    let mut replaced = false;
                    for (entry_name, entry_value) in entries {
                        if entry_name.to_ascii_lowercase() == wanted {
                            if !replaced {
                                out.push((wanted.clone(), value.clone()));
                                replaced = true;
                            }
                        } else {
                            out.push((entry_name, entry_value));
                        }
                    }
                    if !replaced {
                        out.push((wanted, value));
                    }
                    Some(Ok(header_value(out)))
                }
                _ => None,
            }
        }
        "Response" => match name {
            "text" => Some(Ok(response_text(receiver))),
            "bytes" => {
                let bytes = match record_field(receiver, "bodyBytes") {
                    Value::List(shared) => crate::value::lock_list(&shared).clone(),
                    _ => Vec::new(),
                };
                Some(Ok(ok(Value::list(bytes))))
            }
            _ => None,
        },
        "NetError" => match name {
            "message" => Some(Ok(Value::Str(
                text_of(record_field(receiver, "detail")).unwrap_or_default(),
            ))),
            _ => None,
        },
        _ => None,
    }
}

/// r.text() -> Result<String, NetError>：严格 UTF-8，不再做有损替换（0030 D5.2）。
fn response_text(receiver: &Value) -> Value {
    let bytes: Vec<u8> = match record_field(receiver, "bodyBytes") {
        Value::List(shared) => {
            // 快照先落地：闭包里要遍历，锁不能跨语句。
            let items: Vec<Value> = crate::value::lock_list(&shared).clone();
            items
                .iter()
                .filter_map(|item| match item {
                    Value::Int(byte) if (0..=255).contains(byte) => Some(*byte as u8),
                    _ => None,
                })
                .collect()
        }
        _ => Vec::new(),
    };
    let url_text = Url::from_value(record_field(receiver, "url"))
        .map(|url| url.to_text())
        .unwrap_or_default();
    let status = match record_field(receiver, "status") {
        Value::Int(status) => Some(*status),
        _ => None,
    };
    match String::from_utf8(bytes) {
        Ok(text) => ok(Value::Str(text)),
        Err(error) => net_error(
            "protocol",
            &url_text,
            status,
            format!(
                "响应体不是合法 UTF-8（从第 {} 字节起），原始字节请用 r.bytes()（0030 D5.2）",
                error.utf8_error().valid_up_to()
            ),
        ),
    }
}
// ---------------------------------------------------------------- fetch

#[derive(Clone, Copy, PartialEq)]
enum Method {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    fn parse(text: &str) -> Option<Method> {
        match text
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str()
        {
            "get" => Some(Method::Get),
            "head" => Some(Method::Head),
            "post" => Some(Method::Post),
            "put" => Some(Method::Put),
            "patch" => Some(Method::Patch),
            "delete" => Some(Method::Delete),
            _ => None,
        }
    }

    fn http(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Head => "HEAD",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

/// RFC 7230 token（头名校验）：非法名在发送时由 fetch 报 Err(.protocol)（0030 D4.2）。
fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^'
                        | b'_' | b'|' | b'~'
                )
        })
}

fn request_url_text(value: &Value) -> Result<String, String> {
    match value {
        Value::Record { name, .. } if name == "Url" => match Url::from_value(value) {
            Some(url) => Ok(url.to_text()),
            None => Err("Request.url 不是合法的 Url".to_string()),
        },
        Value::Str(text) => match parse(text) {
            Ok(url) => Ok(url.to_text()),
            Err(detail) => Err(detail),
        },
        Value::Null | Value::Unit => Err("Request.url 不能为空（0030 D5.1）".to_string()),
        _ => Err("Request.url 必须是 Url（先用 Url.parse 解析）".to_string()),
    }
}

fn request_timeout(value: &Value) -> Result<Duration, String> {
    match value {
        Value::Null | Value::Unit => Ok(Duration::from_secs(30)),
        Value::Record { name, .. } if name == "Duration" => match record_field(value, "millis") {
            Value::Int(millis) if *millis > 0 => Ok(Duration::from_millis(
                u64::try_from(*millis).unwrap_or(u64::MAX),
            )),
            _ => Err("Request.timeout 必须是正 Duration".to_string()),
        },
        _ => Err("Request.timeout 必须是 Duration".to_string()),
    }
}

/// Tls：P1 只支持 .system（0030 D6）。其余显式写就明确拒绝，绝不静默降级。
fn tls_verify(value: &Value) -> Result<String, String> {
    match value {
        Value::Null | Value::Unit => Ok("system".to_string()),
        Value::Record { name, .. } if name == "Tls" => match record_field(value, "verify") {
            Value::Null | Value::Unit => Ok("system".to_string()),
            Value::Str(text) => Ok(text.trim_start_matches('.').to_ascii_lowercase()),
            _ => Err("Tls.verify 必须是 net.verify 选项（.system）".to_string()),
        },
        _ => Err("Request.tls 必须是 Tls".to_string()),
    }
}

fn follow_redirects(value: &Value) -> Result<bool, String> {
    match value {
        Value::Null | Value::Unit => Ok(true),
        Value::Bool(value) => Ok(*value),
        _ => Err("Request.followRedirects 必须是 Boolean".to_string()),
    }
}

fn transport_error(url: &str, transport: ureq::Transport) -> Value {
    let message = transport.message().unwrap_or_default().to_string();
    let kind = match transport.kind() {
        ureq::ErrorKind::Dns => "dns",
        ureq::ErrorKind::ConnectionFailed => {
            if message.contains("tls connection") {
                "tls"
            } else {
                "connect"
            }
        }
        ureq::ErrorKind::Io => {
            let timed_out = std::error::Error::source(&transport)
                .and_then(|source| source.downcast_ref::<std::io::Error>())
                .is_some_and(|error| {
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    )
                })
                || message.contains("timed out")
                || message.contains("timeout");
            if timed_out { "timeout" } else { "protocol" }
        }
        _ => "protocol",
    };
    net_error(kind, url, None, transport.to_string())
}

fn request_field(fields: &[(String, Value)], field: &str) -> Value {
    fields
        .iter()
        .find(|(key, _)| key == field)
        .map(|(_, value)| value.clone())
        .unwrap_or(Value::Null)
}

/// fetch(request) -> Result<Response, NetError>（0030 D1 / D5 / D7）。
pub fn fetch(request: &Value) -> Value {
    let Value::Record { name, fields } = request else {
        return net_error("protocol", "", None, "fetch 需要 Request 记录");
    };
    if name != "Request" {
        return net_error(
            "protocol",
            "",
            None,
            format!("fetch 需要 Request，得到 {name}"),
        );
    }
    let url_text = match request_url_text(&request_field(fields, "url")) {
        Ok(text) => text,
        Err(detail) => return net_error("protocol", "", None, detail),
    };
    let method = match request_field(fields, "method") {
        Value::Null | Value::Unit => Method::Get,
        Value::Str(text) => match Method::parse(&text) {
            Some(method) => method,
            None => {
                return net_error(
                    "protocol",
                    &url_text,
                    None,
                    format!(
                        "不认识的方法 .{text}（只有 get / head / post / put / patch / delete）"
                    ),
                )
            }
        },
        _ => {
            return net_error(
                "protocol",
                &url_text,
                None,
                "Request.method 必须是 net.method 选项（.get / .post 等）",
            )
        }
    };
    let headers = match header_entries(&request_field(fields, "headers")) {
        Some(entries) => entries,
        None => {
            return net_error(
                "protocol",
                &url_text,
                None,
                "Request.headers 必须是 Header（Header() 或 h.with(...)）",
            )
        }
    };
    for (header, _) in &headers {
        if !is_token(header) {
            return net_error(
                "protocol",
                &url_text,
                None,
                format!("非法头名 {header:?}：必须是 RFC 7230 token（0030 D4.2）"),
            );
        }
    }
    let body = match request_field(fields, "body") {
        Value::Null | Value::Unit => String::new(),
        Value::Str(text) => text,
        Value::List(_) => {
            return net_error(
                "protocol",
                &url_text,
                None,
                "Request.body 必须是 String；List<Byte> 请放进 bodyBytes（P1 尚不支持二进制请求体，见 0030 D5.3）",
            )
        }
        _ => {
            return net_error("protocol", &url_text, None, "Request.body 必须是 String");
        }
    };
    let body_bytes_present = match request_field(fields, "bodyBytes") {
        Value::Null | Value::Unit => false,
        Value::List(shared) => !crate::value::lock_list(&shared).is_empty(),
        _ => {
            return net_error(
                "protocol",
                &url_text,
                None,
                "Request.bodyBytes 必须是 List<Byte>?",
            )
        }
    };
    if body_bytes_present {
        // 修掉「List<Byte> 被静默丢弃」：P1 明确拒绝，不再装作发出去（0030 D5.3）
        return net_error(
            "protocol",
            &url_text,
            None,
            "P1 不支持 List<Byte> 请求体：旧实现会静默丢弃并以空体发出，现在明确返回 Err(.protocol)（见 0030 D5.3 / net.md）",
        );
    }
    let timeout = match request_timeout(&request_field(fields, "timeout")) {
        Ok(timeout) => timeout,
        Err(detail) => return net_error("protocol", &url_text, None, detail),
    };
    let verify = match tls_verify(&request_field(fields, "tls")) {
        Ok(verify) => verify,
        Err(detail) => return net_error("protocol", &url_text, None, detail),
    };
    if verify != "system" {
        // D6：安全默认是硬约束。P1 只实现 .system；其余显式写就明确拒绝，不静默降级。
        return net_error(
            "protocol",
            &url_text,
            None,
            format!(
                "Tls.verify .{verify} 在 P1 未实现：只提供 .system（内置根、校验主机名）。关闭校验需要直接构造 rustls 配置，按 0030 D6 / P3 落地"
            ),
        );
    }
    let follow = match follow_redirects(&request_field(fields, "followRedirects")) {
        Ok(follow) => follow,
        Err(detail) => return net_error("protocol", &url_text, None, detail),
    };

    let agent = ureq::AgentBuilder::new()
        .timeout(timeout)
        .redirects(if follow { 5 } else { 0 })
        .redirect_auth_headers(ureq::RedirectAuthHeaders::Never)
        // D7：不读系统代理环境变量（本机代理会劫持 127.0.0.1 的请求）
        .try_proxy_from_env(false)
        .build();
    let mut outgoing = agent.request(method.http(), &url_text);
    let mut has_content_type = false;
    for (header, value) in &headers {
        if header.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        outgoing = outgoing.set(header, value);
    }
    // 修掉「POST 强制 application/json」：调用方的 Content-Type 优先，缺省才补 text/plain
    if !body.is_empty() && !has_content_type {
        outgoing = outgoing.set("Content-Type", "text/plain; charset=utf-8");
    }
    let result = if body.is_empty() {
        outgoing.call()
    } else {
        outgoing.send_string(&body)
    };
    let response = match result {
        Ok(response) => response,
        // 4xx / 5xx 不是错误（0030 D1）：仍然返回 Ok(Response)
        Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(transport)) => return transport_error(&url_text, transport),
    };

    let status = response.status() as i128;
    let final_url = response.get_url().to_string();
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for header in response.headers_names() {
        let index = *seen.get(&header).unwrap_or(&0);
        if let Some(value) = response.all(&header).get(index) {
            entries.push((header.clone(), value.to_string()));
        }
        seen.insert(header, index + 1);
    }
    let mut bytes: Vec<u8> = Vec::new();
    if let Err(error) = response.into_reader().read_to_end(&mut bytes) {
        return net_error(
            "protocol",
            &url_text,
            Some(status),
            format!("读取响应体失败：{error}"),
        );
    }
    // 修掉「非 UTF-8 有损解码」：body 只在严格解码成功时填，否则空串；原字节进 bodyBytes
    let body_text = String::from_utf8(bytes.clone()).unwrap_or_default();
    let url_value = parse(&final_url)
        .map(|url| url.to_value())
        .unwrap_or(Value::Null);
    ok(Value::Record {
        name: "Response".to_string(),
        fields: vec![
            ("status".to_string(), Value::Int(status)),
            ("headers".to_string(), header_value(entries)),
            ("url".to_string(), url_value),
            ("body".to_string(), Value::Str(body_text)),
            (
                "bodyBytes".to_string(),
                Value::list(
                    bytes
                        .into_iter()
                        .map(|byte| Value::Int(byte as i128))
                        .collect(),
                ),
            ),
        ],
    })
}

// ---------------------------------------------------------- 过渡别名（P2 删除）

/// Net.get/post/put/delete：保留形态，内部转成 fetch(Request(...))（0030 D1）。
fn legacy(method: &str, args: &[Value]) -> Value {
    let url = args.first().cloned().unwrap_or(Value::Null);
    let headers = args.get(1).cloned().unwrap_or(Value::Null);
    let (body, body_bytes) = match (method, args.get(2)) {
        ("post" | "put", Some(Value::Str(text))) => (Value::Str(text.clone()), Value::Null),
        ("post" | "put", Some(Value::List(_))) => (Value::Null, args[2].clone()),
        ("post" | "put", Some(other)) => (other.clone(), Value::Null),
        _ => (Value::Null, Value::Null),
    };
    let request = construct(
        "Request",
        &[
            ("url".to_string(), url),
            ("method".to_string(), Value::Str(method.to_string())),
            ("headers".to_string(), headers),
            ("body".to_string(), body),
            ("bodyBytes".to_string(), body_bytes),
        ],
    );
    fetch(&request)
}
// ------------------------------------------------ 原生后端边界（0030 D8：fetch 族的 C 级）

/// net 的**调用**入口只在解释器实现：原生后端没有 HTTP/TLS 运行时（0030 D8 的 C 级）。
///
/// 注意：`Url` / `Header` / `NetError` 与 `Request` / `Response` / `Tls` 的
/// **构造与字段读法**已是 P2 三路承诺（#27 Option B），不在这里的拒绝范围内。
pub fn is_native_unsupported_api(qualified: &str) -> bool {
    matches!(qualified, "fetch" | "resolve" | "stream")
}

/// C / LLVM 共用的边界文案（只在 net.rs 写一份，两个后端都调它）。
///
/// 只用于 `fetch` / `resolve` / `stream`：构造器与字段读法不在 0030 的 C 级。
pub fn native_unsupported(backend: &str, api: &str) -> String {
    format!(
        "{backend}不支持 {api}：网络调用只在解释器实现（P1），原生后端没有 HTTP/TLS 运行时；\
         请用解释器运行（henosis run），或把这段逻辑留在解释器侧，见 docs/decisions/0030-net-api.md（0030 D8）"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::sync::mpsc::Receiver;

    // ------------------------------------------------ RFC 3986 §5.4 官方用例表

    /// §5.4 全表：§5.4.1 normal（23 条）+ §5.4.2 abnormal（19 条，含 strict 的 http:g）。
    const RFC3986_SECTION_5_4: &[(&str, &str)] = &[
        // 5.4.1 Normal Examples
        ("g:h", "g:h"),
        ("g", "http://a/b/c/g"),
        ("./g", "http://a/b/c/g"),
        ("g/", "http://a/b/c/g/"),
        ("/g", "http://a/g"),
        ("//g", "http://g"),
        ("?y", "http://a/b/c/d;p?y"),
        ("g?y", "http://a/b/c/g?y"),
        ("#s", "http://a/b/c/d;p?q#s"),
        ("g#s", "http://a/b/c/g#s"),
        ("g?y#s", "http://a/b/c/g?y#s"),
        (";x", "http://a/b/c/;x"),
        ("g;x", "http://a/b/c/g;x"),
        ("g;x?y#s", "http://a/b/c/g;x?y#s"),
        ("", "http://a/b/c/d;p?q"),
        (".", "http://a/b/c/"),
        ("./", "http://a/b/c/"),
        ("..", "http://a/b/"),
        ("../", "http://a/b/"),
        ("../g", "http://a/b/g"),
        ("../..", "http://a/"),
        ("../../", "http://a/"),
        ("../../g", "http://a/g"),
        // 5.4.2 Abnormal Examples
        ("../../../g", "http://a/g"),
        ("../../../../g", "http://a/g"),
        ("/./g", "http://a/g"),
        ("/../g", "http://a/g"),
        ("g.", "http://a/b/c/g."),
        (".g", "http://a/b/c/.g"),
        ("g..", "http://a/b/c/g.."),
        ("..g", "http://a/b/c/..g"),
        ("./../g", "http://a/b/g"),
        ("./g/.", "http://a/b/c/g/"),
        ("g/./h", "http://a/b/c/g/h"),
        ("g/../h", "http://a/b/c/h"),
        ("g;x=1/./y", "http://a/b/c/g;x=1/y"),
        ("g;x=1/../y", "http://a/b/c/y"),
        ("g?y/./x", "http://a/b/c/g?y/./x"),
        ("g?y/../x", "http://a/b/c/g?y/../x"),
        ("g#s/./x", "http://a/b/c/g#s/./x"),
        ("g#s/../x", "http://a/b/c/g#s/../x"),
        // strict：不把 http:g 合并成 http://a/b/c/g（0030 D3.3）
        ("http:g", "http:g"),
    ];

    #[test]
    fn rfc3986_section_5_4_official_table() {
        let base = parse("http://a/b/c/d;p?q").expect("base 应能解析");
        let mut failures = Vec::new();
        for (reference, expected) in RFC3986_SECTION_5_4 {
            match join(&base, reference) {
                Ok(url) => {
                    if url.to_text() != *expected {
                        failures.push(format!(
                            "ref {:?}: 期望 {:?}，实际 {:?}",
                            reference,
                            expected,
                            url.to_text()
                        ));
                    }
                }
                Err(detail) => failures.push(format!("ref {reference:?}: join 失败 {detail}")),
            }
        }
        assert!(
            failures.is_empty(),
            "RFC 3986 §5.4 用例表有 {} 条不符：\n{}",
            failures.len(),
            failures.join("\n")
        );
        assert_eq!(RFC3986_SECTION_5_4.len(), 42, "§5.4 官方用例共 42 条");
    }

    // --------------------------------------------------------------- Url

    #[test]
    fn parse_rejects_relative_and_empty() {
        assert!(parse("relative/ref").is_err());
        assert!(parse("").is_err());
        assert!(parse("//host/path").is_err());
        match parse("https://Example.COM/Items?A=1#F").unwrap() {
            url => {
                assert_eq!(url.scheme, "https");
                assert_eq!(url.host, "example.com");
                assert_eq!(url.path, "/Items");
                assert_eq!(url.query.as_deref(), Some("A=1"));
                assert_eq!(url.fragment.as_deref(), Some("F"));
                assert_eq!(url.to_text(), "https://example.com/Items?A=1#F");
            }
        }
        // D3.2：空路径对 http(s) 规范化为 "/"
        assert_eq!(parse("http://a").unwrap().to_text(), "http://a/");
        // 端口、userinfo、IPv6
        assert_eq!(
            parse("http://user:pw@h:8080/x").unwrap().to_text(),
            "http://user:pw@h:8080/x"
        );
        assert_eq!(parse("http://[::1]:9/x").unwrap().to_text(), "http://[::1]:9/x");
        // http:g 这类没有 authority 的绝对 URI 也能表达（strict join 的结果）
        assert_eq!(parse("http:g").unwrap().to_text(), "http:g");
    }

    #[test]
    fn percent_encoding_per_component() {
        // 空格一律 %20；query 的 "+" 编成 %2B（0030 D3.5）
        let url = parse("http://a/b c?q=a+b&r=x y").unwrap();
        assert_eq!(url.path, "/b%20c");
        assert_eq!(url.query.as_deref(), Some("q=a%2Bb&r=x%20y"));
        assert_eq!(url.to_text(), "http://a/b%20c?q=a%2Bb&r=x%20y");
        // 已经是 %XX 的不二次编码，十六进制统一大写
        assert_eq!(
            parse("http://a/%7euser?q=%2f").unwrap().to_text(),
            "http://a/%7Euser?q=%2F"
        );
        // 严格值编码：只保留 unreserved
        assert_eq!(urlencode("a b&c"), "a%20b%26c");
        assert_eq!(urlencode("keep-_.~"), "keep-_.~");
        assert_eq!(urlencode("a+b"), "a%2Bb");
    }

    #[test]
    fn query_absent_vs_empty_and_duplicates() {
        let url = parse("https://example.com/items?page=2&page=9&empty=&flag&q=a+b%20c").unwrap();
        assert_eq!(url.query_first("page").as_deref(), Some("2"));
        assert_eq!(url.query_all("page"), vec!["2".to_string(), "9".to_string()]);
        // 缺席是 None；出现但无值是 Some("")
        assert_eq!(url.query_first("missing"), None);
        assert_eq!(url.query_first("empty").as_deref(), Some(""));
        assert_eq!(url.query_first("flag").as_deref(), Some(""));
        // 表单解码：+ 当空格、%XX 解码
        // 0030 D3.5：解析时 query 里的 "+" 规范化为 %2B（字面加号，不再当空格）
        assert_eq!(url.query_first("q").as_deref(), Some("a+b c"));
        // queryAll 缺席是空列表
        assert!(url.query_all("missing").is_empty());
        // join 结果也可以查询（契约程序用的形状）
        let joined = join(&url, "/healthz?probe=1").unwrap();
        assert_eq!(joined.to_text(), "https://example.com/healthz?probe=1");
        assert_eq!(joined.query_first("probe").as_deref(), Some("1"));
    }

    // ------------------------------------------------------------ Header

    fn call_header(header: &Value, name: &str, args: &[Value]) -> Value {
        method(header, name, args).expect("是 Header 的方法").expect("调用成功")
    }

    #[test]
    fn header_is_ordered_and_case_insensitive() {
        let empty = construct("Header", &[]);
        assert_eq!(call_header(&empty, "get", &[Value::Str("Set-Cookie".into())]), Value::Null);

        let header = call_header(&empty, "with", &[Value::Str("Set-Cookie".into()), Value::Str("a=1".into())]);
        let header = call_header(&header, "with", &[Value::Str("set-cookie".into()), Value::Str("b=2".into())]);
        let header = call_header(&header, "with", &[Value::Str("Content-Type".into()), Value::Str("text/plain".into())]);

        // 名字存小写，查值大小写不敏感
        assert_eq!(
            call_header(&header, "get", &[Value::Str("Content-Type".into())]),
            Value::Str("text/plain".into())
        );
        assert_eq!(
            call_header(&header, "get", &[Value::Str("content-type".into())]),
            Value::Str("text/plain".into())
        );
        // 重复头：get 取第一条、getAll 取全部且保序（Set-Cookie 必须用它）
        assert_eq!(
            call_header(&header, "get", &[Value::Str("SET-COOKIE".into())]),
            Value::Str("a=1".into())
        );
        let all = call_header(&header, "getAll", &[Value::Str("set-cookie".into())]);
        match all {
            Value::List(shared) => {
                let items: Vec<Value> = crate::value::lock_list(&shared).clone();
                assert_eq!(items.len(), 2);
                assert_eq!(items[0], Value::Str("a=1".into()));
                assert_eq!(items[1], Value::Str("b=2".into()));
            }
            other => panic!("getAll 应返回列表：{other:?}"),
        }
        // entries 保序（0030 D4.1）
        let entries = header_entries(&header).unwrap();
        assert_eq!(entries[0].0, "set-cookie");
        assert_eq!(entries[1].0, "set-cookie");
        assert_eq!(entries[2].0, "content-type");

        // set 覆盖全部同名条目（只留一条）
        let replaced = call_header(&header, "set", &[Value::Str("Set-Cookie".into()), Value::Str("c=3".into())]);
        let entries = header_entries(&replaced).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], ("set-cookie".to_string(), "c=3".to_string()));
        assert_eq!(entries[1].0, "content-type");
    }

    // -------------------------------------------------------------- fetch

    /// 一次性本地回显服务：抓到原始请求字节，再回写固定响应（只绑 127.0.0.1）。
    fn spawn_server(response: &'static [u8]) -> (u16, Receiver<Vec<u8>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定 127.0.0.1 失败");
        let port = listener.local_addr().expect("读取端口失败").port();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut header_end: Option<usize> = None;
                loop {
                    let read = match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => read,
                    };
                    buffer.extend_from_slice(&chunk[..read]);
                    if header_end.is_none() {
                        header_end = buffer
                            .windows(4)
                            .position(|window| window == b"\r\n\r\n")
                            .map(|index| index + 4);
                    }
                    if let Some(end) = header_end {
                        let head = String::from_utf8_lossy(&buffer[..end]).to_ascii_lowercase();
                        let length = head
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if buffer.len() >= end + length {
                            break;
                        }
                    }
                }
                let _ = sender.send(buffer);
                let _ = stream.write_all(response);
                let _ = stream.flush();
            }
        });
        (port, receiver)
    }

    fn request_value(url: &str, method: &str, headers: Value, body: &str, body_bytes: Value) -> Value {
        construct(
            "Request",
            &[
                ("url".to_string(), Value::Str(url.to_string())),
                ("method".to_string(), Value::Str(method.to_string())),
                ("headers".to_string(), headers),
                ("body".to_string(), Value::Str(body.to_string())),
                ("bodyBytes".to_string(), body_bytes),
            ],
        )
    }

    fn response_of(result: Value) -> Value {
        match result {
            Value::Ok(inner) => *inner,
            other => panic!("期望 Ok(Response)，实际 {other}"),
        }
    }

    fn error_of(result: Value) -> Value {
        match result {
            Value::Err(inner) => *inner,
            other => panic!("期望 Err(NetError)，实际 {other}"),
        }
    }

    fn kind_of(error: &Value) -> String {
        text_of(record_field(error, "kind")).unwrap_or_default()
    }

    #[test]
    fn fetch_ok_when_4xx() {
        // 4xx / 5xx 不是错误：Ok(Response) + status（0030 D1）
        let (port, _captured) = spawn_server(
            b"HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 7\r\nConnection: close\r\n\r\nmissing",
        );
        let response = response_of(fetch(&request_value(
            &format!("http://127.0.0.1:{port}/404"),
            "get",
            construct("Header", &[]),
            "",
            Value::Null,
        )));
        assert_eq!(record_field(&response, "status"), &Value::Int(404));
        assert_eq!(record_field(&response, "body"), &Value::Str("missing".into()));
    }

    #[test]
    fn fetch_duplicate_set_cookie() {
        // 两条同名 Set-Cookie 都必须能取到（0030 D4.2 / P1 验收 3）
        let (port, _captured) = spawn_server(
            b"HTTP/1.1 200 OK\r\nSet-Cookie: a=1; Path=/\r\nSet-Cookie: b=2; Path=/\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        );
        let response = response_of(fetch(&request_value(
            &format!("http://127.0.0.1:{port}/cookies"),
            "get",
            construct("Header", &[]),
            "",
            Value::Null,
        )));
        let headers = record_field(&response, "headers").clone();
        assert_eq!(
            call_header(&headers, "get", &[Value::Str("Set-Cookie".into())]),
            Value::Str("a=1; Path=/".into())
        );
        let all = call_header(&headers, "getAll", &[Value::Str("set-cookie".into())]);
        match all {
            Value::List(shared) => {
                let items: Vec<Value> = crate::value::lock_list(&shared).clone();
                assert_eq!(items.len(), 2);
                assert_ne!(items[0], items[1]);
            }
            other => panic!("getAll 应返回列表：{other:?}"),
        }
    }

    #[test]
    fn fetch_non_utf8_body_is_not_replaced() {
        // 修掉「非 UTF-8 响应有损解码」：body 空串、text() Err、bytes() 原样
        let (port, _captured) = spawn_server(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 4\r\nConnection: close\r\n\r\n\xff\xfe\x00A",
        );
        let response = response_of(fetch(&request_value(
            &format!("http://127.0.0.1:{port}/binary"),
            "get",
            construct("Header", &[]),
            "",
            Value::Null,
        )));
        assert_eq!(record_field(&response, "body"), &Value::Str(String::new()));
        let text = method(&response, "text", &[]).unwrap().unwrap();
        assert_eq!(kind_of(&error_of(text)), "protocol");
        let bytes = method(&response, "bytes", &[]).unwrap().unwrap();
        match response_of(bytes) {
            Value::List(shared) => {
                let items: Vec<Value> = crate::value::lock_list(&shared).clone();
                let raw: Vec<i128> = items
                    .iter()
                    .map(|item| match item {
                        Value::Int(byte) => *byte,
                        other => panic!("bodyBytes 应全是整数：{other:?}"),
                    })
                    .collect();
                assert_eq!(raw, vec![0xff, 0xfe, 0x00, 0x41]);
            }
            other => panic!("bytes() 应返回列表：{other:?}"),
        }
    }

    #[test]
    fn fetch_respects_caller_content_type() {
        // 修掉「POST 强制 application/json」：调用方的 Content-Type 优先
        let (port, captured) = spawn_server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let headers = construct("Header", &[]);
        let headers = call_header(&headers, "with", &[Value::Str("Content-Type".into()), Value::Str("text/plain".into())]);
        let _ = response_of(fetch(&request_value(
            &format!("http://127.0.0.1:{port}/echo"),
            "post",
            headers,
            "hello",
            Value::Null,
        )));
        let raw = String::from_utf8_lossy(&captured.recv().expect("服务端应收到请求")).to_string();
        assert!(
            raw.to_ascii_lowercase()
                .contains("content-type: text/plain"),
            "调用方指定的 Content-Type 必须原样发出，实际请求：\n{raw}"
        );
        assert!(raw.ends_with("hello"), "请求体必须发出，实际请求：\n{raw}");
    }

    #[test]
    fn fetch_defaults_content_type_for_text_body() {
        // 没给 Content-Type 且有文本体：补 text/plain，不补 application/json
        let (port, captured) = spawn_server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let _ = response_of(fetch(&request_value(
            &format!("http://127.0.0.1:{port}/echo"),
            "post",
            construct("Header", &[]),
            "plain",
            Value::Null,
        )));
        let raw = String::from_utf8_lossy(&captured.recv().expect("服务端应收到请求")).to_string();
        assert!(
            raw.to_ascii_lowercase()
                .contains("content-type: text/plain; charset=utf-8"),
            "缺省 Content-Type 应是 text/plain，实际请求：\n{raw}"
        );
    }

    #[test]
    fn fetch_rejects_list_byte_body() {
        // 修掉「List<Byte> 请求体被静默丢弃」：明确 Err(.protocol)（0030 D5.3）
        let request = request_value(
            "http://127.0.0.1:1/never",
            "post",
            construct("Header", &[]),
            "",
            Value::list(vec![Value::Int(65), Value::Int(66)]),
        );
        let error = error_of(fetch(&request));
        assert_eq!(kind_of(&error), "protocol");
        let detail = text_of(record_field(&error, "detail")).unwrap_or_default();
        assert!(detail.contains("List<Byte>"), "detail 应说明原因：{detail}");
    }

    #[test]
    fn error_message_maps_to_detail() {
        let error = net_error("dns", "http://x/", None, "解析失败");
        let message = method(&error_value(&error), "message", &[]).unwrap().unwrap();
        assert_eq!(message, Value::Str("解析失败".into()));
    }

    fn error_value(error: &Value) -> Value {
        match error {
            Value::Err(inner) => (**inner).clone(),
            other => other.clone(),
        }
    }
}
