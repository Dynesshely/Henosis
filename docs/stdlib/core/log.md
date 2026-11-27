# log

诊断日志。`log` 写「带级别与结构化字段的事件」，`print` 写「程序结果」。

## 入口

- 自由函数 `log(message, level = .info, fields = {})` —— 无绑定上下文时用：与
  `Log.debug` / `Log.info` 走**同一条实现**（同一个阈值判定、同一批 sink、同一份格式），
  只是级别由实参给而不是由函数名给。
- `Logger` —— 由 `Log.bind(fields)` 派生，携带固定字段（模块、请求上下文）。
  派生值是**一个记录**：只有 `fields` 一个字段（`Map<String, Json>`），名字固定为
  `"Logger"`。级别不在记录里——阈值始终是全局的（`Log.setLevel`）。
- `LogEntry` —— 一条日志的形状：`at: DateTime`、`level: Log.level`、`message: String`、`fields: Map<String, Json>`、`source: String?`。
- `LogSink` —— 唯一写入接口 `emit(entry)`；控制台 / 文件 / syslog 的实现放在 `std.log`。
  core **不预置** `LogSink` 类型：写入器是**结构化**的——任何带 `emit(e: LogEntry) -> None`
  方法的类（直接声明，或 `implements` 一个只声明该方法的接口）都能交给 `Log.attach`，
  形状不对时 `Log.attach` 直接报运行时错误。
- 闭合选项集：`Log.level`（`.trace` / `.debug` / `.info` / `.warn` / `.error`），
  顺序即严重度（`trace < debug < info < warn < error`），默认阈值 `info`。
- 字段值统一用 `Json`（`Json.of` 转换），键为 lowerCamel。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `log` | `log(message: String, level: Log.level = .info, fields: Map<String, Json> = {}) -> None` | 自由函数入口，无绑定上下文时用 |
| `bind` | `Log.bind(fields: Map<String, Json>) -> Logger` | 派生带固定字段的 logger |
| `log`（Logger） | `l.log(message: String, level: Log.level = .info, fields: Map<String, Json> = {}) -> None` | 同签名；固定字段先写，调用字段可覆盖 |
| `debug` | `Log.debug(msg: String, fields: Map<String, Json> = {}) -> Integer` | 便捷入口：级别由函数名给。返回值是原生后端 `hi_log_write` 的写入结果码（当前恒为 0，不要依赖；解释器侧是 `None`，见「待定」） |
| `info` | `Log.info(msg: String, fields: Map<String, Json> = {}) -> Integer` | 同上，级别 `info` |
| `warn` | `Log.warn(msg: String, fields: Map<String, Json> = {}) -> Integer` | 同上，级别 `warn` |
| `error` | `Log.error(msg: String, fields: Map<String, Json> = {}) -> Integer` | 同上，级别 `error` |
| `setLevel` | `Log.setLevel(min: Log.level) -> None` | 设置全局最小输出级别；**未知级别是运行时错误**（见「边界」） |
| `level` | `Log.level -> Log.level` | 读取当前阈值 |
| `enabled` | `Log.enabled(l: Log.level) -> Boolean` | 该级别是否输出；用来跳过昂贵的字段构造 |
| `attach` | `Log.attach(w: LogSink) -> None` | 注册写入器，按注册顺序调用（写入器在控制台 sink **之前**收记录） |
| `fields` | `l.fields -> Map<String, Json>` | `Logger` 携带的固定字段（只读快照；调用字段不写回这里） |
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
- **未知级别不静默** —— `Log.setLevel` 的签名是 `-> None`，没有任何位置能承载失败，
  因此未知级别是**运行时错误**（带行号、退出码 1），而不是返回一个会被语句位置丢掉的
  `Err`。曾经的写法让 `Log.setLevel(.trace)` 在缺少 `trace` 档时**悄悄无效**：
  不报错、阈值仍是 `info`，用户看不到任何反馈（见 0015）。
- 不做「级别名白名单」的宽松匹配 —— `"INFO"` / `"warning"` 都算未知级别，不做大小写
  折叠或别名；闭合选项集就五个名字。
- 不遮蔽用户函数 —— 程序里自己声明了 `fn log(...)` 时，调用点解析到**用户的**声明，
  内建自由函数 `log` 让位（原生后端同理）。内建入口只在名字空着的时候生效。

## 执行顺序（一条记录的生命周期）

1. **阈值判定**：`level_index(level) >= 当前阈值` 才继续；否则整条记录在**构造之前**丢弃
   （被过滤的记录不付字段合并与 `LogEntry` 构造的代价）。
2. **合并字段**：固定字段（`Logger` 的）先写，调用字段按同名覆盖；
   未绑定的 `log` / `Log.<level>` 只有调用字段。
3. **sink**：`Log.attach` 注册的写入器按注册顺序逐个收到 `LogEntry`（`at` / `level` /
   `message` / `fields` / `source`），写入器自己决定去哪（通常是它自己的 `print`）。
4. **控制台 sink**：最后写一行到**标准错误**，格式 `[级别] 消息 key=value ...`。

`LogEntry.at` 当前取 UTC 的当前时刻（`DateTime.now()` 同源，毫秒精度、偏移 0），
`source` 恒为 `null`（编译器尚未注入文件行号，见「待定」）。

## 原生后端边界（C / LLVM）

解释器是**唯一**支持 `Logger` 派生与 `LogSink` 回调的后端；两个原生产物只实现
「级别 + 阈值 + 结构化字段 + 标准错误」这一层。界限来自值表示，不是省事：

| 能力 | 解释器 | C / LLVM |
|---|---|---|
| `Log.debug/info/warn/error(msg[, fields])` | ✅ | ✅ 与解释器逐字节一致（stderr） |
| 自由函数 `log(msg, level, fields)` | ✅ | ✅ **级别必须是字面量**（`.info` / `"info"`）；变量级别编译期报错 |
| `Log.setLevel(.level)` / `Log.level` / `Log.enabled(l)` | ✅ | ✅ `trace` / `debug` / `info` / `warn` / `error` 五档 |
| `Log.bind(fields)` → `Logger` | ✅ | ❌ 编译期明确报错 |
| `Log.attach(sink)`（含 `implements` 的接口实现） | ✅ 运行期动态派发 | ❌ 编译期明确报错 |
| `LogEntry.format()` | ✅ | ❌（记录没有跨后端表示） |
| `Log.setLevel` 未知级别 | ✅ 运行时错误，退出码 1 | ✅ 运行时错误，退出码 1（同一份文案） |

字段值的渲染规则三路一致：文本原样、数值 / 布尔取文本形态、`Json` 值按**人读文本**
（`Json.of("checkout")` 渲染成 `checkout`，与解释器 `Value::Json` 的 `Display` 逐字节相同）。
字面量表本身的类型限制照旧：同一个表里的值必须同类（见 `map.md`「原生后端边界」），
所以 `{"module": Json.of(...), "n": 7}` 这类混合值在原生后端是**编译错误**。

原生侧的报错是**编译错误**（不是静默降级），文案三处统一（`cbackend::unsupported_log_api`）：

> `C 后端不支持 Log.bind：Logger 是解释器里的派生记录（固定字段 + log 方法），
> 原生后端没有对应的记录表示。请用解释器运行，或改用 Log.debug/info/warn/error 与自由函数 log`

> `LLVM 后端不支持 Log.attach：LogSink 是运行期动态派发（接口实现的回调），原生后端没有动态派发。请用解释器运行，或改用 ...`

**不允许**「解释器能跑、后端报错但没说明」：这两条 API 在原生侧会在**实参求值之前**
就撞上这条文案，不会先落到「未知的静态方法」或「无法确定映射字面量的值类型」这种
看起来像别的功能缺失的错误上。

## 待定

- 编译期裁剪：`--release` 是否删掉 `.debug` / `.trace`；当前只做运行期阈值判断。
- `fields` 只收 `Json`：是否允许 `Map<String, String>` 之类的窄化重载（当前不提供，保持一条写法）。
- 默认机读格式是否就是 JSON Lines（一行一条 `Json.serialize(entry)`）。
- **`Log.<level>` 的返回类型三路不齐**：两个原生后端把它当表达式（`hi_log_write` 返 `hi_int` /
  `i64`），解释器把它当语句（返回 `None`）。函数表按后端写 `-> Integer`（共享表是给后端选类型用的），
  因此 `let n: Integer = Log.debug("x")` 在解释器里会拿到 `None`。要么让解释器也返回 0，
  要么把原生侧改成 `None`，定下来之前**不要依赖这个返回值**。
- 采样与限流归 core 还是归 sink。
- `source`（文件与行号）由编译器注入还是运行期取栈；取栈是平台相关的，倾向编译期。
- 是否提供 `log scope "..." { }` 块语法：需要新语法，标 `open:`。
- 层级归属：README 的三层表把「日志」列在 `std`，模块索引却把本页放在 `core/`。本文按 core 写门面（无平台依赖），写入实现归 `std.log`；最终归哪一层不改变接口。
