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
4. **缺席用 `T?` 与 `??`**；空值判定只能用 `is` / `is not`。
5. **链式优先**：返回自身或容器的操作应可链式；会破坏链的（如失败）用 `Result` 显式表达。
6. **命名**：类型 PascalCase、方法 camelCase、常量 SCREAMING_SNAKE、修饰器 kebab-case。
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

| 模块 | 层 | 状态 |
|---|---|---|
| [integer](core/integer.md) | core | 已设计（范例） |
| [text](core/text.md) | core | 已设计（范例） |
| [list](core/list.md) | core | 已设计 |
| [map](core/map.md) | core | 已设计 |
| [iter](core/iter.md) | core | 已设计 |
| [math](core/math.md) | core | 已设计 |
| [time](core/time.md) | core | 已设计 |
| [regex](core/regex.md) | core | 已设计 |
| [json](core/json.md) | core | 已设计 |
| [log](core/log.md) | core | 已设计 |
| [fs](std/fs.md) | std | 已设计 |
| [net](std/net.md) | std | 已设计 |
| [process](std/process.md) | std | 已设计 |
| [test](std/test.md) | std | 已设计 |
