//! 进程与环境（std 层）。

use crate::value::Value;

fn err(message: impl Into<String>) -> Value {
    Value::Err(Box::new(Value::Str(message.into())))
}

/// 取字符串实参。
fn text(value: &Value) -> Option<String> {
    match value {
        Value::Str(s) => Some(s.clone()),
        _ => None,
    }
}

/// Process.args() -> List<String>
pub fn args() -> Value {
    Value::list(
        std::env::args()
            .skip(1)
            .map(Value::Str)
            .collect(),
    )
}

/// Process.get(name) -> String?
pub fn get(name: &Value) -> Value {
    let Some(name) = text(name) else {
        return Value::Null;
    };
    match std::env::var(&name) {
        Ok(value) => Value::Str(value),
        Err(_) => Value::Null,
    }
}

/// Process.set(name, value) -> None
pub fn set(name: &Value, value: &Value) -> Value {
    let (Some(name), Some(value)) = (text(name), text(value)) else {
        return err("Process.set 需要两个字符串");
    };
    // SAFETY: 单线程解释器，且这是唯一写环境变量的入口
    unsafe {
        std::env::set_var(&name, &value);
    }
    Value::Unit
}

/// Process.environment() -> Map<String, String>
pub fn environment() -> Value {
    Value::Map(
        std::env::vars()
            .map(|(k, v)| (Value::Str(k), Value::Str(v)))
            .collect(),
    )
}

/// Process.exit(code) -> None
pub fn exit(code: &Value) -> Value {
    let code = match code {
        Value::Int(v) => *v as i32,
        _ => 0,
    };
    // 交给解释器处理：用特殊标记表示"请求退出"
    Value::Record {
        name: "__exit".to_string(),
        fields: vec![("code".to_string(), Value::Int(code as i128))],
    }
}

/// Process.run(program, args) -> Result<{ code, stdout, stderr }, String>
pub fn run(program: &Value, arguments: &Value) -> Value {
    let Some(program) = text(program) else {
        return err("Process.run 需要程序名");
    };
    let mut args: Vec<String> = Vec::new();
    if let Some(items) = arguments.as_list() {
        for item in items.iter() {
            match item {
                Value::Str(s) => args.push(s.clone()),
                other => args.push(other.to_string()),
            }
        }
    }
    match std::process::Command::new(&program).args(&args).output() {
        Ok(output) => Value::Ok(Box::new(Value::Record {
            name: "ProcessOutput".to_string(),
            fields: vec![
                (
                    "code".to_string(),
                    Value::Int(output.status.code().unwrap_or(-1) as i128),
                ),
                (
                    "stdout".to_string(),
                    Value::Str(String::from_utf8_lossy(&output.stdout).to_string()),
                ),
                (
                    "stderr".to_string(),
                    Value::Str(String::from_utf8_lossy(&output.stderr).to_string()),
                ),
            ],
        })),
        Err(e) => err(format!("启动失败 {program}: {e}")),
    }
}

/// Process.platform() -> String
pub fn platform() -> Value {
    Value::Str(std::env::consts::OS.to_string())
}

/// Process.architecture() -> String
pub fn architecture() -> Value {
    Value::Str(std::env::consts::ARCH.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_roundtrip() {
        let name = Value::Str("HENOSIS_TEST_VAR".into());
        set(&name, &Value::Str("42".into()));
        assert_eq!(get(&name), Value::Str("42".into()));
    }

    #[test]
    fn missing_variable_is_null() {
        assert_eq!(get(&Value::Str("HENOSIS_NO_SUCH_VAR".into())), Value::Null);
    }

    #[test]
    fn platform_is_known() {
        match platform() {
            Value::Str(os) => assert!(!os.is_empty()),
            other => panic!("意外结果: {other:?}"),
        }
    }
}
