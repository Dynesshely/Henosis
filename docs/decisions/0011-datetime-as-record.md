# 0011 — DateTime 是 record

- 状态：已落地
- 日期：2026-11-23

## 决定

`DateTime` 与 `Duration` 都是**普通 `record`**，不是内建值类型。

```
DateTime { unixMillis: Integer, offsetMinutes: Integer }
Duration { millis: Integer }
```

## 为什么不用内建值

1. **可被用户代码读写**。`record` 的字段可以取、可以构造、可以序列化；内建值只能通过方法访问，一旦缺少某个方法就成了黑洞。
2. **JSON 可以直接往返**（见 0010 的值映射），无需为时间单独开一条序列化规则。
3. **实现简单**：解释器里不需要新增 `Value` 变体，也不需要为每个操作写 `match` 分支；方法按名字挂在记录上即可。

## 代价

- 类型检查无法区分 `DateTime` 与任意 `record`——两个字段同名的记录会被当成 `DateTime`。这是当前检查器能力（只看字段名）的限制，将来接入完整类型系统后消失。
- 方法查找按记录名分派（`DateTime` / `Duration`），因此**用户不能定义同名记录**，否则会与本库方法冲突。这一条写进 `open-questions`。

## 方法

| DateTime | Duration |
|---|---|
| `toIso()` `toDate()` `toTime()` | `toMillis()` `toSeconds()` |
| `year()` `month()` `day()` `hour()` `minute()` `second()` `weekday()` | `toMinutes()` `toHours()` `toDays()` |
| `unixMillis()` `add(Duration)` `until(DateTime)` `inZone(minutes)` | `isNegative()` |

## 自由函数

| 函数 | 说明 |
|---|---|
| `Time.now(offsetMinutes)` | 当前时间 |
| `Time.parse(text)` | ISO-8601 → `Result<DateTime, String>` |
| `Time.fromMillis(ms, offset)` | 从纪元毫秒构造 |
| `Time.duration(unit, amount)` | `ms` / `s` / `m` / `h` / `d` |

## 时不带时区规则

**不读系统时区**。`offsetMinutes` 是记录的一部分，`Time.now()` 默认给 0（UTC），要本地时区就显式传偏移。

理由：隐式读环境会让同一段程序在不同机器上产生不同输出，这与"可机器验证"的设计原则冲突。
