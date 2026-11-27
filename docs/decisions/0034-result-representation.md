# 0034 — Result 的后端表示，与「共享事实源」的适用界限

> 状态：**提议**（2026-11-27）。这份记录不改变任何已实现行为，
> 它把 P2 / P3 期间**实测出来的三条边界**写下来，用来决定两件悬着的事：
> ① `Ty` 要不要长出 `Result` 的具体聚合；② `DateTime` / `Duration` 的方法命名走哪种形态。

## 1. 事实：同一个语言层 `Result<T, E>` 有 7 种后端聚合

C 运行时的 `Result` 家族（实测，全部带 `is_err` 与 `error`）：

| 类型 | `value` 字段 | 额外的字段 | 用途 |
|---|---|---|---|
| `hi_result` | `hi_int`（另有 `void *obj`） | — | 整数 / None / 通用 |
| `hi_fresult` | `double` | — | `Result<Number, MathError>` |
| `hi_str_result` | `const char*` | — | `Result<String, …>` |
| `hi_slist_result` | `hi_slist` | — | `Result<List<…>, …>` |
| `hi_regex_result` | `hi_regex*` | — | `Result<Regex, RegexError>` |
| `hi_json_result` | `hi_json*` | `path` / `position` / `has_position` | `Json.parse` 的树 |
| `hi_json_str_result` | `const char*`（字段名是 **`text`** 不是 `value`） | `path` / `position` / `has_position` | `Json.serialize` 的文本 |

再看时间：`hi_dt_result` 另有定义。LLVM 侧对应 `%hi_*_result`，字段布局一致。

### 1.1 这 7 种不是「一个类型的不同写法」

它们之间**字段名都不同**：`hi_json_str_result` 的载荷字段叫 `text`，其余叫 `value`；
`hi_json_*` 多三个字段。`switch Ok(t)` 要读的那个字段，在不同聚合上不是同一个名字。

所以 D4（`Ty` 用抽象类型）在 `Result` 这一项上**没法照字面执行**：
抽象成 `Result(Box<Ty>, Box<Ty>)` 之后，后端仍要回答「这是 7 种里的哪一种」，
而这个问题抽象类型答不了——它丢掉了「载荷是谁」之外的判别依据
（`Result<String, FsError>` 与 `Result<String, JsonError>` 在抽象层是同一个类型）。

### 1.2 现在的实际做法

`ir::Ty` 是 `overload::SigType` 的别名（别名而非新类型，这是 0033 早期定的：
「`SigType` 是规范，不造第二套」）。`stdlib_types::ty_of_return_text` 遇到 `Result<…>`
**返回 `Ty::Unknown`**，把判别权留给后端。

这条判据不是偷懒，是被实测逼出来的：第一版返回 `Ty::Named("Result")`，
`17-time` 立刻报「ir_to_c 尚未支持该分支模式」——`switch Ok(t)` 的载荷类型认错了。

## 2. 决定 D8 — `Ty` 不承载 `Result` 的聚合区分

**`Ty::Result(ok, err)` 保留载荷，但后端不得靠它选聚合。**

理由：聚合的选择依赖「载荷的语言层类型 + 错误类型」两维，而其中第二维
（错误类型）在 `Ty` 里被 `Box<Ty>` 表达成具名类型，看似够用——
但 `Result<String, FsError>` 与 `Result<String, JsonError>` 的错误类型不同、
聚合也不同（`hi_str_result` vs `hi_json_str_result`），而 `Result<String, FsError>`
与 `Result<String, WriteError>` 该不该同聚合，取决于后端的**运行时**有没有对应函数，
不是语言层能决定的。

一句话：**「哪个运行时函数能消费它」是后端事实，不是语言事实。**

因此：

1. `stdlib_types` 对 `Result<…>` 继续返回 `Ty::Unknown`；
2. 每个后端自己维护「文档的 `Result<Ok, Err>` → 我的聚合」的映射，并在**测试里钉住**
   （`result_aggregates_are_chosen_by_payload` 就是这样一条）；
3. 这条映射的输入是文档签名原文（共享），输出是各家聚合（不共享）——
   这正是「共享事实源」的正确切分：**共享输入，不共享表示**。

## 3. 事实：`DateTime` / `Duration` 两边是两种 API 设计

| | 文档 | 两个后端 |
|---|---|---|
| 取日期分量 | `t.part(.year)` 一个方法 + 枚举参数 | `t.year()` / `t.month()` / `t.day()` / `t.hour()` / `t.minute()` / `t.second()` / `t.weekday()` 七个方法 |
| 换算单位 | `d.to(.milliseconds)` 一个方法 + 枚举参数 | `d.toMillis()` / `d.toSeconds()` / `d.toMinutes()` / `d.toHours()` / `d.toDays()` 五个方法 |

这不是「同一件事的两种表示」，是**两种 API 设计**。前者参数可校验、
`switch` 能穷尽；后者补全友好、不需要构造枚举值。各有各的道理。

### 3.1 这个分歧挡住了什么

`stdlib_types` 无法为 `cbackend::method_return` 提供 `hi_datetime` 上的 `year` ——
文档里根本没有 `year` 这个词。于是那 12 条手写条目（7 个分量 + 5 个单位换算）
**不能删**，只能一直留在后端代码里。

## 4. 决定 D9 — 保留两种形态，但**让文档同时记录两者**

不选边。理由是选边等于改语言语法或用例代码，而这两种形态都已在真实代码里被使用
（`examples/runnable/17-time.henosis` 用的是后端的七个方法）。

具体做法：`docs/stdlib/std/time.md` 在 `t.part(.year)` 之外，为七个便捷方法各写一行，
标注为「等价于 `part` 的便捷形态」。这样：

- 共享事实源能覆盖它们，12 条手写条目可以删；
- 两种调用形态都合法，用户按场景选；
- 文档成为**唯一**的权威清单，而不是后端手写表。

**风险**：文档会同时列出两种做法，可能让新用户困惑「我该用哪个」。
缓解：在 `time.md` 的便捷方法段落写明「两者等价，`part` 便于 `switch`，
便捷方法便于链式调用」。

## 5. 「共享事实源」的适用界限（这一轮最重要的产出）

三轮实践下来，可以给出一条判断标准。

**能共享的**：

| 类别 | 例子 | 为什么能 |
|---|---|---|
| 「文档说什么」 | 签名原文、返回类型文本 | 与后端无关 |
| 签名如何解析 | `->` 之后是返回类型、`Result<A, B>` 按顶层逗号切 | 纯文本规则 |
| 「哪些成员存在」 | `Fs` 有 14 个成员 | 语言层事实 |

**不能共享的**：

| 类别 | 例子 | 为什么不能 |
|---|---|---|
| 类型的具体表示 | `hi_ilist` vs `%hi_ilist` vs WASM 的 `(offset, len)` | D4，且各家 ABI 独立演进 |
| `Result` 的聚合选择 | 7 种聚合按载荷与运行时能力选 | 「哪个运行时函数能消费它」是后端事实 |
| 表达式类型推断的**策略** | 名字查哪些集合、成员怎么解析 | 依赖各后端的符号表结构 |

一句话：**共享的是「语言层的事实」，不共享的是「后端如何兑现它」。**

## 6. 这条界限解释了三个已发生的 bug

1. **`Fs.` 的 14 个成员静默丢失**：`std/fs` 的门面是 `[File, Fs]`，生成器把模块级
   函数归给 `facades[0]` 也就是 `File`。**断言与被断言的东西来自同一处错误解析，
   所以它们一致地错。** 共享事实源的价值不在于「少写一份」，而在于**强制核对**——
   一旦有人去查权威来源，会发现来源本身缺了一半。
2. **`List.sum` 的 `Number`**：文档写 `-> Number`（「可能是整数也可能是浮点」），
   后端按元素类型返回。共享表若把它翻成 `hi_float`，整数列表的 `sum` 会用浮点打印器。
   **语言层的类型不足以决定后端的表示**，这是 D8 的一个实例。
3. **LLVM 翻译层兜底返回 `"i64"`**：`i64` 是个看起来确定的值，调用方无法区分
   「已知是整数」与「不知道」，`21-iter` 因此挂掉。**「说不清」必须表达成 `None`，
   不能表达成某个默认类型**——这条对 `Ty::Unknown` 同样成立。

## 7. 不做什么

- **不**为 `Result` 造第 8 种聚合去统一字段名。那会动运行时 ABI，
  而 `hi_json_str_result` 的 `text` / `path` / `position` 是给 `e.path` 用的，
  合并要改 7 个打印器与全部消费点；
- **不**把 `Ty` 从 `SigType` 别名改成独立的富类型。0033 早期定的「`SigType` 是规范、
  不造第二套」仍然成立，理由是重载决议与类型推断必须看同一套类型；
- **不**在 P3 之前改 `DateTime` / `Duration` 的调用形态。D9 的做法（文档补一行）
  能解掉手写表，成本远低于改语法。