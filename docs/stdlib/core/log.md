# log

诊断日志。`log` 写「带级别与结构化字段的事件」，`print` 写「程序结果」。

## 入口

- 自由函数 `log(message, level = .info, fields = {})` —— 落到当前 `Logger`。
- `Logger` —— 由 `Log.bind(fields)` 派生，携带固定字段（模块、请求上下文）。
- `LogEntry` —— 一条日志的形状：`at: DateTime`、`level: Log.level`、`message: String`、`fields: Map<String, Json>`、`source: String?`。
- `LogSink` —— 唯一写入接口 `emit(entry)`；控制台 / 文件 / syslog 的实现放在 `std.log`。
- 闭合选项集：`Log.level`（`.trace` / `.debug` / `.info` / `.warn` / `.error`）。
- 字段值统一用 `Json`（`Json.of` 转换），键为 lowerCamel。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `log` | `log(message: String, level: Log.level = .info, fields: Map<String, Json> = {}) -> None` | 自由函数入口，无绑定上下文时用 |
| `bind` | `Log.bind(fields: Map<String, Json>) -> Logger` | 派生带固定字段的 logger |
| `log`（Logger） | `l.log(message: String, level: Log.level = .info, fields: Map<String, Json> = {}) -> None` | 同签名；固定字段先写，调用字段可覆盖 |
| `setLevel` | `Log.setLevel(min: Log.level) -> None` | 设置全局最小输出级别 |
| `level` | `Log.level -> Log.level` | 读取当前阈值 |
| `enabled` | `Log.enabled(l: Log.level) -> Boolean` | 该级别是否输出；用来跳过昂贵的字段构造 |
| `attach` | `Log.attach(w: LogSink) -> None` | 注册写入器，按注册顺序调用 |
| `emit` | `w.emit(e: LogEntry) -> None` | `LogSink` 的唯一方法 |
| `format` | `e.format() -> String` | 人读单行 `level=info msg=... k=v`；机读用 `Json.serialize(e)` |

## 示例

```henosis
let checkout = Log.bind({ "module": "checkout", "order": Json.of("A-1") })

Log.setLevel(.info)

let receipt = switch charge(amount) {
    Ok(r) => {
        checkout.log("paid", fields: { "amount": Json.of(amount) })
        r
    }
    Err(e) => {
        checkout.log("charge failed", level: .error, fields: { "reason": Json.of(e.message()) })
        retryLater()
    }
}

if Log.enabled(.debug) {
    checkout.log("payload", level: .debug, fields: { "bytes": Json.of(payload.length) })
}
```

## 边界（不做什么）

- 不做输出目的地 —— 控制台 / 文件 / syslog / 网络都由 `std.log` 实现 `LogSink`；core 只定接口、级别与格式，所以本模块无平台依赖。
- 不做 `print` 的替代 —— `print` 是程序输出（面向使用者、参与结果比对），`log` 是诊断流（带级别、可过滤、面向运维）。console sink 写标准错误，不写标准输出。
- 不做指标与追踪 —— 计数器、直方图、span 归 metrics / tracing（`extra`）；日志不兼职。
- 不做轮转、保留与异步队列 —— 那些是 sink 的实现细节（文件大小、背压）；core 同步 `emit`，不持文件状态。
- 不做脱敏 —— 敏感字段由调用方决定；模块不做启发式过滤，误删比漏写更难排查。
- 不做断言与失败收集 —— `test` 有自己的失败通道，避免出现两条「谁算失败」的口径。

## 待定

- 编译期裁剪：`--release` 是否删掉 `.debug` / `.trace`；当前只做运行期阈值判断。
- `fields` 只收 `Json`：是否允许 `Map<String, String>` 之类的窄化重载（当前不提供，保持一条写法）。
- 默认机读格式是否就是 JSON Lines（一行一条 `Json.serialize(entry)`）。
- 采样与限流归 core 还是归 sink。
- `source`（文件与行号）由编译器注入还是运行期取栈；取栈是平台相关的，倾向编译期。
- 是否提供 `log scope "..." { }` 块语法：需要新语法，标 `open:`。
- 层级归属：README 的三层表把「日志」列在 `std`，模块索引却把本页放在 `core/`。本文按 core 写门面（无平台依赖），写入实现归 `std.log`；最终归哪一层不改变接口。
