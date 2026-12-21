//! 进程与环境（std 层）。

use crate::value::Value;
use std::sync::RwLock;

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

/// 进程级程序参数槽：`None` = 没有嵌入方设定，`Process.args()` 回退到宿主进程 argv。
///
/// 为什么是进程级、不是线程局部量：解释器的分区循环（`with N parts`）会把段循环放到
/// 线程池里执行，段线程里的用户代码同样可能调用 `Process.args()`；线程局部量在那些
/// 线程上是空的。槽由 [`crate::api`] 在运行期间设定、运行结束恢复，CLI 从不设置它，
/// 因此 `henosis run` 的参数来源与以前逐字节相同。
static PROGRAM_ARGS: RwLock<Option<Vec<String>>> = RwLock::new(None);

/// 当前设定的嵌入参数（`None` = 未设定，读宿主 argv）。
///
/// 给 [`crate::api`] 的守卫式安装/恢复用：它需要先存下旧值，运行结束后写回去。
pub fn program_args() -> Option<Vec<String>> {
    PROGRAM_ARGS
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// 设定 / 清除进程级参数槽；`None` 表示恢复「读宿主 argv」的行为。
///
/// 只给嵌入方用（[`crate::api::RunOptions::args`] 在 `api::run` / `api::run_modules`
/// 的运行期间设定，结束即恢复）。CLI 不调用它，所以命令行行为不变。
///
/// 并发提醒：这是**进程级**状态，同一时刻只应有一次带参数的运行；两个线程用不同参数
/// 同时跑会互相覆盖（解释器的段线程也必须看到同一份参数，所以不能改成线程局部量）。
pub fn set_program_args(args: Option<Vec<String>>) {
    let mut slot = PROGRAM_ARGS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = args;
}

/// Process.args() -> List<String>
///
/// 优先读进程级参数槽（嵌入方设定）；未设定时回退到宿主进程 argv（CLI 口径）。
pub fn args() -> Value {
    if let Some(overridden) = program_args() {
        return Value::list(overridden.into_iter().map(Value::Str).collect());
    }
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
