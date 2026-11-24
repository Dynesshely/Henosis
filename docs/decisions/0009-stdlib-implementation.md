# 0009 — 标准库落地（第一批）

- 状态：进行中
- 日期：2026-11-23

## 原则

标准库 API 面已在 docs/stdlib 定稿（15 个模块）。落地顺序按"示例出现频率"排，不按模块表顺序排。

## 已落地

| 模块 | 能力 | 备注 |
|---|---|---|
| list | map / filter / fold / sorted / distinct / join / sum / product / min / max / mean / get / slice / concat / contains | 立即求值 |
| text | count / to / trim / split / replace / startsWith / endsWith / contains / indexOf / grapheme / slice / padStart / padEnd | grapheme 仍是 char 近似 |
| integer | Integer.parse / tryParse、Number.parse / tryParse | 返回 Result / 可空 |
| iter | `iter` / `map` / `filter` / `take` / `takeWhile` / `drop` / `chunk` / `to(.list)` / `Iter.repeat` | 惰性，见 0017 |
| map | 字面量、get / keys / values / contains / isEmpty / .length | 键按相等比较 |
| math | Math.abs / sign / min / max / clamp / floor / ceil / round / trunc / sqrt / pow / isqrt / gcd / lcm / factorial / binomial / powMod / isPrime / primes、常量 Math.Constants.Pi / .E | 纯函数，无上下文；三元到三路（解释器 / C / LLVM）逐字节一致，见 tests/math_api.rs |
| number | `Number` 的实例方法 abs / floor / ceil / round / trunc / sqrt，与 Math.* 同名同义 | 与 integer 的实例方法一样是静态形式的等价写法 |

## 调用形态

两种都支持，且指向同一实现：

- `value.method(...)`：接收者是值
- `Type.method(...)`：接收者是类型名（如 `Integer.parse`）

## 尚未落地

- `time` / `regex` / `json` / `log` / `fs` / `net` / `process` / `test`：需要平台能力或更复杂值模型。
- 任意精度整数：`Integer` 仍是 `i128`（后端是 `i64`），`Math.factorial` / `binomial` / `lcm` / `pow` 超出范围时报错而不是继续算；把 `Integer` 换成大整数仍未排期。
- 集合的不可变语义：`List` 目前是值语义的 Vec，写时复制尚未强制。
