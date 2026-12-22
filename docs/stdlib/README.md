# 标准库设计

这是这个项目真正的主战场：**标准库即语言本体**。

## 三层

| 层 | 内容 | 变更代价 |
|---|---|---|
| `core` | 无平台依赖：数值、文本、容器、迭代、时间、正则、JSON、数学、日志接口（输出目的地由 `std` 提供） | 随语言版本 |
| `std` | 平台相关：文件、网络、进程、测试、日志 | 随 SDK |
| `extra` | 图形、数据库、压缩、音视频…… 随 SDK 捆绑，但版本可独立升级 | 随 SDK 补丁 |

本目录目前只设计 `core` 与 `std`。`extra` 等 `core` 稳定后再排。

## 门面原则（强约束）

1. **一个功能一种写法**。同一件事不允许两条 API。底层实现可替换，API 面不行。
2. **闭合选项集用前导点隐式成员**：`s.to(.upper)`、`n.count(.inByte)`，而不是 `toUpper()`。
3. **错误用 `Result<T, Error>`**，错误类型继承 `Error`；**不提供 `unwrap`**，取出只能用 `switch`。
   载荷取值统一写 `e.message()`，结果类型是 `Text`：内建错误目前把原因直接存成文本
   （所以 `message()` 是恒等取值），用户 `class ... implements Error` 的 `message()` 走普通方法分派。
4. **缺席用 `T?` 与 `??`**；空值判定只能用 `is` / `is not`。
5. **链式优先**：返回自身或容器的操作应可链式；会破坏链的（如失败）用 `Result` 显式表达。
6. **命名**：类型 PascalCase、方法 camelCase（首字母折叠后同一标识符，见 0004）、修饰器 kebab-case。
   **常量一律放在类型下的只读二级命名空间 `Type.Constants` 里，且用 PascalCase**：
   `Math.Constants.Pi`、`Integer.Constants.Max`、`Json.Constants.Null`、`Time.Constants.Iso8601`。
   不再使用 SCREAMING_SNAKE，也不再允许 `Type.SOME_CONST` 这种直接挂在类型下的写法。
7. **不发明语法**。文档里出现的语法必须在 `docs/decisions/0004-syntax-baseline.md` 里；需要新语法就标 `open:`。

## 模块文档模板

```markdown
# <模块名>

一句话职责。

## 入口

主要类型 / 自由函数 / 常量。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|

## 示例

## 边界（不做什么）

## 待定
```

## 模块索引

15 个模块都有**可用的实现与文档**，但**不是每个成员都已落地**：`fs` 的部分成员、
`net` / `process` / `test` 仍标 🟡，边界写在各自文档的「当前实现」「待定」小节
（设计沿革见 [0009](../decisions/0009-stdlib-implementation.md) 与后续 ADR）。
下表「实现」列是当前状态的单一事实源。

> **写示例时不要 `import`。** 花括号点名某个 `@std/*` 模块成员的写法只会被解析，
> 运行期不产生任何绑定（`ir.rs` 把 `ImportBinding` 归为 `DeclOnly`），调 `read(...)` 会报「未定义的函数」。
> `Fs` / `Net` / `Process` / `Url` / `Json` 这些**内建门面名本来就在作用域里**，直接 `Fs.read(...)`。
> 本目录下的示例都是在 `henosis.exe run` 里实跑过的；改示例就要重跑。

| 模块 | 层 | 实现 |
|---|---|---|
| [integer](core/integer.md) | core | ✅ `Integer.parse` / `tryParse` |
| [text](core/text.md) | core | ✅ 14 个方法 |
| [list](core/list.md) | core | ✅ 17 个方法 + `.length` |
| [map](core/map.md) | core | ✅ 字面量与 6 个方法 |
| [iter](core/iter.md) | core | ✅ 惰性步骤链，见 0017 |
| [number](core/number.md) | core | ✅ 浮点实例方法 `abs` / `floor` / `ceil` / `round` / `trunc` / `sqrt` |
| [math](core/math.md) | core | ✅ 常量 `Math.Constants.Pi` / `.E`，静态函数与整数数论算法 |
| [time](core/time.md) | core | ✅ record 形态，见 0011 |
| [regex](core/regex.md) | core | ✅ 绑定 `regex` crate，见 0010 |
| [json](core/json.md) | core | ✅ 自研，见 0010 |
| [log](core/log.md) | core | ✅ 四级 + 结构化字段，见 0015 |
| [fs](std/fs.md) | std | ✅ 16 个可调用成员（`read` / `write` / `append` / `readBytes` / `writeBytes` / `exists` / `isFile` / `isDirectory` / `remove` / `mkdir` / `list` / `join` / `basename` / `dirname` / `extension` / `currentDirectory`）；`walk` / `stat` / `move` / `removeAll` / `open` 与 `Path` 类型未实现（见该文「当前实现」） |
| [net](std/net.md) | std | 🟡 **解释器已可用**：`fetch(Request)` / `Net.get` / `Url.parse` / `Url.join` / `Url.query` / `Header.*` / `Response.text` 都实测跑通；缺 `resolve` / `Response.stream` / `.pinned` TLS（P2/P3），两个原生后端在编译期明确报错（见 [0030](../decisions/0030-net-api.md) D8） |
| [process](std/process.md) | std | 🟡 `get` / `platform` / `architecture` 三路一致；`Process.run(program, args)` / `set` / `environment` / `args` / `exit` 仅解释器。`Command` 记录、`spawn` / `kill` / `cwd` / `chdir` / `env.*` 仍是设计（见该文「当前实现」与「待定」） |
| [test](std/test.md) | std | 🟡 `test` / `assert` / `property` / `snapshot` / `assertNear` / `test … for`（参数化）/ `expect error` 可用；`fail` / `builtIn.modules.replaced` 未实现（见该文「当前实现」，设计见 0018） |