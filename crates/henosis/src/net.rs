//! 网络（std 层）：只有 HTTP 客户端，失败一律 Result。
//!
//! 设计取舍见 docs/decisions/0013-network.md。

use crate::value::Value;
use std::time::Duration;

fn err(message: impl Into<String>) -> Value {
    Value::Err(Box::new(Value::Str(message.into())))
}

fn ok(value: Value) -> Value {
    Value::Ok(Box::new(value))
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::Str(s) => Some(s.clone()),
        _ => None,
    }
}

/// 响应对象：status / headers / body。
fn response_value(status: i128, headers: Vec<(Value, Value)>, body: String) -> Value {
    Value::Record {
        name: "HttpResponse".to_string(),
        fields: vec![
            ("status".to_string(), Value::Int(status)),
            ("headers".to_string(), Value::Map(headers)),
            ("body".to_string(), Value::Str(body)),
        ],
    }
}

fn header_map(response: &ureq::Response) -> Vec<(Value, Value)> {
    response
        .headers_names()
        .into_iter()
        .filter_map(|name| {
            response
                .header(&name)
                .map(|value| (Value::Str(name.to_lowercase()), Value::Str(value.to_string())))
        })
        .collect()
}

/// Net.get(url, headers) -> Result<HttpResponse, String>
pub fn get(url: &Value, headers: &Value) -> Value {
    request("GET", url, headers, &Value::Unit)
}

/// Net.post(url, headers, body) -> Result<HttpResponse, String>
pub fn post(url: &Value, headers: &Value, body: &Value) -> Value {
    request("POST", url, headers, body)
}

/// Net.put / Net.delete
pub fn put(url: &Value, headers: &Value, body: &Value) -> Value {
    request("PUT", url, headers, body)
}

pub fn delete(url: &Value, headers: &Value) -> Value {
    request("DELETE", url, headers, &Value::Unit)
}

fn request(method: &str, url: &Value, headers: &Value, body: &Value) -> Value {
    let Some(url) = text(url) else {
        return err("Net 需要 URL 字符串");
    };
    let mut agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .build();
    let _ = &mut agent;

    let mut request = agent.request(method, &url);
    if let Value::Map(entries) = headers {
        for (key, value) in entries {
            if let (Value::Str(k), Value::Str(v)) = (key, value) {
                request = request.set(k, v);
            }
        }
    }
    if let Value::Str(payload) = body {
        request = request.set("Content-Type", "application/json");
        match request.send_string(payload) {
            Ok(response) => {
                let status = response.status() as i128;
                let headers = header_map(&response);
                match response.into_string() {
                    Ok(text) => ok(response_value(status, headers, text)),
                    Err(e) => err(format!("读取响应失败: {e}")),
                }
            }
            Err(ureq::Error::Status(code, response)) => {
                let headers = header_map(&response);
                let text = response.into_string().unwrap_or_default();
                ok(response_value(code as i128, headers, text))
            }
            Err(e) => err(format!("请求失败 {url}: {e}")),
        }
    } else {
        match request.call() {
            Ok(response) => {
                let status = response.status() as i128;
                let headers = header_map(&response);
                match response.into_string() {
                    Ok(text) => ok(response_value(status, headers, text)),
                    Err(e) => err(format!("读取响应失败: {e}")),
                }
            }
            Err(ureq::Error::Status(code, response)) => {
                let headers = header_map(&response);
                let text = response.into_string().unwrap_or_default();
                ok(response_value(code as i128, headers, text))
            }
            Err(e) => err(format!("请求失败 {url}: {e}")),
        }
    }
}

/// Net.urlEncode(text) -> String
pub fn url_encode(value: &Value) -> Value {
    match text(value) {
        Some(text) => Value::Str(urlencode(&text)),
        None => Value::Str(String::new()),
    }
}

fn urlencode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push_str("%20"),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urlencode_escapes_reserved() {
        assert_eq!(urlencode("a b&c"), "a%20b%26c");
        assert_eq!(urlencode("keep-_.~"), "keep-_.~");
    }

    #[test]
    fn invalid_url_is_err() {
        let result = get(&Value::Str("not a url".into()), &Value::Unit);
        assert!(matches!(result, Value::Err(_)));
    }
}
