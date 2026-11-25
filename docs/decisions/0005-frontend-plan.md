# 0005 — 前端原型（阶段 0）

- 状态：进行中
- 日期：2026-11-22

## 目标

把"纸面语言"变成**可被机器检验**的东西。只做前端，**不做类型检查、不做后端、不做标准库**。

```
henosis format --check <path...>    # 不符合格式化规则时退出码 1
henosis format --write <path...>    # 就地格式化
```

## 验收标准（全部可自动判定）

1. `examples/` 下所有 `.henosis` 可被完整读取与格式化，零 panic。
2. **幂等**：`format(format(x)) == format(x)`。
3. **内容保持**：去掉所有空格与制表符后，格式化前后完全一致。
4. **corpus 常绿**：仓库内示例本身即为格式化结果；改动规则必须同步更新 corpus。

## 已定的实现选择

| 项 | 选择 |
|---|---|
| 语言 | Rust（编辑器实现语言既定） |
| 组织 | workspace + `crates/henosis`（后续可拆 syntax / fmt / cli） |
| 依赖 | 仅标准库，暂不引入第三方 |
| 格式化粒度 | **行级**：规则本身是"列对齐"，不需要完整 AST |
| 字符串处理 | 扫描时区分 `"…"`、`\`…\``、`"""` 多行块 |

## 里程碑

| 阶段 | 内容 | 状态 |
|---|---|---|
| M0 | 扫描器（引号感知）+ 三遍格式化（声明组 / 字段组 / 注释列）+ CLI + corpus 测试 | ✅ 完成（21 个文件全绿） |
| M1 | 词法器：token 化（含反引号逃逸、kebab 标识符、`?.`、范围运算符） | ✅ 完成（无损往返覆盖 21 个文件） |
| M2a | 模块与语句结构解析（块、控制流、顶层项），诊断 + `parse` 子命令，corpus 全绿 | ✅ 完成 |
| M2b | 表达式 Pratt 解析（优先级表 + 后缀链 + lambda + if/switch 表达式），接入 Decl / If / While / Switch | ✅ 完成 |
| M2c | 兜底计数、表达式语句覆盖（assert/return 前缀、by ref、when、块体 lambda） | ✅ 完成 |
| M2d | 字段 / 形参节点类型化（兜底 72 → 46） | ✅ 完成 |
| M2e | `for` 头解析（链式子句、绑定模式、区间、`for(x)` 标记） | ✅ 完成（for_opaque = 0） |
| M2f | 剩余语句形式：`with` / `expect` / `override` / `on fail` / `view` 体 / `quote` / `@path` | ✅ 完成（兜底全为 0） |
| M3a | 类型表达式结构化（泛型 / 可空 / 修饰器 / 联合） | ✅ 完成 |
| M3b | 符号收集（声明分作用域 + 重复定义检测） | ✅ 完成 |
| M3c | 名字解析（Name → 最近作用域声明）+ 正则化地板/上限断言 | ✅ 完成 |
| M3d | switch 模式结构化 + union 变体作为值 | ✅ 完成 |
| M3e | 无损 CST（trivia 挂回），format 改从树输出 | 待开始 |
| M4a | 类型检查骨架：调用实参数目（必需/总数/命名实参） | ✅ 完成 |
| M4b | 成员访问检查（字段 / 方法是否存在于目标类型） | ✅ 完成 |
| M4c | `for … with N parts` / 空槽列表 / 单语句循环体（响应 `demos/02`） | ✅ 完成 |
| M4d | `?` 传播的类型检查（`Result` 与可空值分离） | ✅ 完成 |

## M4d 结论

`?` 的双语义第一次有了实现：

| 被传播的值 | 允许的所在函数 | 否则 |
|---|---|---|
| `Result<T, E1>` | 返回 `Result<U, E2>` 且 `E1` 与 `E2` 相容 | 报错 |
| `T?` | 返回可空类型 | 报错 |

- 相容性：相等，或通过 `implements` / `extends` 关系可达，或目标是 `Error`。
- 三条单元测试分别覆盖：正常传播、`Result` 出现在非 `Result` 函数、可空值出现在 `Result` 函数。
- 未知类型一律跳过（外部函数、标准库）。

### 同时关闭的三条设计项

- **S-10 修饰器符号 = `with`**（`:` 与类型标注冲突，`@` 已被声明位置占用）。
- **S-12 声明式形态 = `record` + `view`**，builder 链合法但非门面首选。
- **SYN-19 空槽 = 元素类型的零值**，类型不可确定时报错。

## M4c 结论

响应 `demos/02-some-candies.henosis` 引入的三个语法点：

- `for x in E with N parts`：`ForClause` 多一个 `Partition` 子节点（`with` + 分区数 + `parts`）。
- `[ , , ]`：`List` 的空槽元素记为 `Hole`；因此**列表字面量不允许尾随逗号**（逗号后面紧跟 `]` 视为一个空槽）。
- **单语句循环体**：`for` 后没有 `{` 时，循环体是其后的一条语句。

### 分区语义（已定）

`for i, x in E with N parts`：E 连续切成 N 段，`i` 为分区序号，`x` 为当前元素，余数归靠前的段；各段执行顺序不作保证（允许并行）。
P1 顺序执行（见 [0031](0031-concurrency-model.md)）：`N ≥ 1`、段按段号升序、段内保序，并行由执行器决定。

原示例 `sum[i] += arr[i]` 拿不到当前元素，因此无法得到 `[6, 15, 24]`——现已改为 `sum[i] += x`。

## M4b 结论

最小"表达式 → 类型"推导 + 成员存在性检查：

- 类型来源：声明注解、`let x = TypeName(...)` 的推断、函数返回类型。
- 类型登记表：`record` / `class` / `interface` 的字段与方法。
- 只检查"接收者类型是本模块已知类型"的 `Member`；外部类型一律跳过（避免噪音）。

### 两类必须先处理的误报

1. **显式注解要压过构造推断**：`let s: Shape = ColoredCircle(...)` 曾被推断成 `ColoredCircle`，于是 `s.side` 报错。现在有注解就不推断。
2. **模式绑定要遮蔽外层变量**：`switch shape { Square(s) => s.side }` 里的 `s` 是模式绑定，不是外层的 `s`。现在把模式里出现的名字收集起来，命中时不做类型推导。

另加一份"任何类型都合法"的成员白名单（`clone` / `to` / `format` / `length` / `isEmpty` …），避免语言内建方法被误判。

## M4a 结论

`check::check` 只做一件事：`Name(...)` 若解析到本模块的 `fn`，核对实参数目与命名实参。

- 形参的"必需/可选"由 `DefaultValue` 子节点判定——顺带修好了形参默认值此前根本没被解析的问题。
- 非 `fn` 的调用（类型构造、标准库、未知名字）一律跳过，避免噪音。
- `henosis check <file>` 输出错误并返回退出码，corpus 上零错误。

## M3d 结论

- **union 变体是一等值**：`type Action = Attack | Defend` 的成员在声明所在作用域登记为 `variant`，因此 `Attack` 可以直接当值用（对应示例里的写法）。
- **switch 模式结构化**：`Pattern` 现在带子节点（`Name` / `Literal` / `Wildcard` / `Tuple`），一个分支支持多个逗号分隔的模式。
- 统计：resolved 205 / unresolved 164（后者上升是因为模式里的名字第一次可见）。

### 踩到的坑：`x =>` 的两种含义

`Attack => { … }` 在模式位置被当成**裸 lambda**（`x => expr`），于是分支解析失败。
现在解析器带一个 `in_pattern` 标记：模式位置禁止把 `标识符 =>` 解析成 lambda。

这是本语言第一处**真正需要"解析模式"才能消解的歧义**——不是词法能解决的，也不是类型能解决的，而是语法上下文决定的。`0004` 已注明。

## M3c 结论

- `symbols::resolve` 把每个 `Name` 绑到**最近作用域内**的声明（同名多声明取最后一个，符合"后声明取代前值"）。
- 作用域父链存在 `SymbolTable.scopes`，查找沿链向外。
- 附带三项修正：`true` / `false` / `null` 归为字面量（不再当 Name）、`import` 绑定记入模块作用域、`break` / `continue` 作为语句而非表达式。
- corpus 统计：**resolved = 191，unresolved = 154**，二者作为"只准好转"的基线。
- 剩余未解析主要是标准库前奏（`print`）与 union 变体当值使用（`Attack` / `Flee`），都属已知欠账。

## M3b 结论

`symbols::collect(root)` 收集声明并分配作用域，**不做名字解析、不做类型检查**。

- 作用域：模块 → 类型体（`type-body`）→ 函数体，逐层新建。
- 名字来源：解析阶段把声明名写进 `Node.text`（`Fn` / `Class` / `Record` / `Interface` / `TypeAlias` / `View` / `Macro` / `Decl` / `Field` / `Param`）。
- **只有函数与类型查重**：变量允许重复声明（语言规定后声明取代前值）。
- `henosis symbols <file>` 输出符号表并把重复定义报为错误（退出码 1）。

## M3a 结论

类型注解从"原文区间"变成结构：

```
Type            text = 基础名（List / db.Row / Integer），children = 类型实参
TypeNullable    children = [内层类型]        —— 对应 Integer?
DecoratedType   children = [类型, Decorator…] —— 对应 int with 32b, unsigned
UnionType       children = [成员类型…]        —— 对应 type Action = A | B | C
Decorator       text = 修饰器名
```

接线位置：字段类型、形参类型、`fn` 返回类型、`let|var|const` 的类型注解、`type` 别名。

### 踩到的坑

解析字段类型时漏了消费冒号，`parse_type` 看到 `:` 直接失败并走了原文回退，结果是 `Type` 节点的文本变成 `:   Integer` 这种带冒号的形式。**兜底路径掩盖了错误**——计数器只统计表达式回退，不统计"类型解析失败后回退"，所以三项依然全 0。需要给类型解析也加一个失败计数。

## M2f 结论

三项计数全部归零（`decl_fallback` / `exprstmt_fallback` / `for_opaque`），corpus 基线收紧为 **0**——任何语句退回不透明区间都会让测试失败。

新增语句形式：

| 形式 | 节点 |
|---|---|
| `with expr { ... }` | `With` |
| `expect error { ... }` | `Expect` |
| `override fn ...` | `Fn`（`text = "override"`） |
| `... on fail (e) => { ... }` | `OnFail` |
| `view X(...) { heading … column … }` | `View` + `ViewItem`（可嵌套） |
| `quote { ... }` | `Quote` |
| `@std/core/io` | `ModulePath` |

## M2e 结论

- `for` 解析为 `For` + 若干 `ForClause`（`Pattern` + 迭代表达式）+ 体 `Block`。
- `for(i) => stmt` 解析为 `ForMarker`（`text` 为目标层变量名，子节点为被移动的语句）。
- **兜底次数：72 → 46（M2d）→ 9（M2e）**。`for_opaque` 全库为 0。

### 三处关键修复

1. **表达式循环吃掉尾随换行**：`expr` 每轮 `skip_newlines()` 后再找运算符，导致表达式一结束就把换行吞掉，`at_stmt_end` 永远不成立——几乎所有 `print(...)` 都在悄悄回退。改为"跳过换行后仍无运算符就回滚位置"。
2. **多行链式续接**：同样的回滚机制让 `.filter(...)` / `|> ...` 开头的行可以接到上一行，而不必单独立语句。
3. **类型前置函数的误判**：`on fail (e) => { ... }` 被当成 `Type Name(...)` 的声明，把事务的收尾块解析成了 Map。现在用"首字母大写"区分类型与普通标识符（与命名规范一致），并要求后接 `{` 或 `=>`。

### 剩余 9 处兜底

`view` 体（`heading` / `column`）、`with { }`、`expect error { }`、`override fn`、`on fail`、`quote { }`。这些不是表达式，需要各自的语句形式或宏语法。

## M2d 结论

- `record` / `class` / `interface` 的体走独立解析：字段 → `Field`（`text` 为字段名，子节点 `Type` + 可选的默认值表达式）；方法仍按语句解析。
- `fn` 的形参列表解析为 `Param`（`text` 为形参名，子节点 `Type`）。
- 表达式语句兜底从 **72 降到 46**，基线已收紧到 46。
- **注意**：`for` 语句整体仍是不透明区间，且**不计入** `exprstmt_fallback`——计数器只覆盖走到表达式语句分支的路径。要衡量 `for` 的覆盖，需要在 For 节点上另立指标。

## M2c 结论

- **兜底必须计数**：`Stats { decl_fallback, exprstmt_fallback }`。`decl_fallback` 在 corpus 上必须为 0；`exprstmt_fallback` 有基线（当前 72），只准降不准升。
- 表达式语句现在先按表达式解析，只有"恰好吃到语句结尾"才接受，否则回退。
- 补齐了 `assert` / `return` 前缀、`by ref` 后缀、`when` 最低优先级二元、以及 `(x: T) -> T { ... }` 块体 lambda。
- **已知剩余兜底来源**：`record` / `class` 体内的字段声明（`id: Integer`）、`with ... { }`、`expect error { }`、`view` 体内的 `column ... -> ...`。前两项是 M2d 的主要目标。

## M2b 结论

优先级（低 → 高）：`|>` → `or` → `and` → `??` → 比较（含 `is` / `is not`）→ 范围 `..` / `...` → `+ -` → `* / % mod` → `**`（右结合）→ 一元 → 后缀。

- 后缀链：`?`、`.name`、`?.name`、`(args)`、`[index]`。
- lambda 三种形态（`x =>`、`(a, b) =>`、`(a: T) -> R =>`）按"括号后是否跟 `=>` / `->`"识别。
- `if ... then ... else` 与 `switch x { pattern => body }` 作为表达式。
- 解析失败时回滚并退化为不透明区间，保证 corpus 不因新语法失败。

### 踩到的坑

`expr` 的主循环里写成 `let (...) = self.peek_binary()?;`——`?` 在"没有更多运算符"时会把**整个表达式**判为失败并丢弃已解析的左值。正确写法是 `let Some(..) = ... else { break };`。这条在单元测试接上之前没有任何外部表现，只是所有 `let` 都悄悄回退成不透明区间。

## M2a 结论

- 已能识别：`import` / `type` / `let|var|const` / `fn|function|class|record|interface|extend|macro|comptime|test|snapshot|decoration-set|view|transaction` / `for|while|if|switch`，以及"无关键字函数"（`main() { }`）。
- 诊断覆盖：块未闭合、多余 `}`、括号未闭合、解析无法推进。
- **块头必须跟踪括号深度**：`test "..." for [ ... ] { ... }` 的 `{` 在方括号之后，先生成过一版"在第一个 `{` 处开块"的实现，直接把列表元素切成独立语句。
- 表达式目前是不透明区间（保留 span，不建树）；`=>`、`when`、链式续行（`.foo` / `|>`）已按 0004 处理。

## M1 结论

- 词法器是**无损**的：21 个示例的 token 原文拼接等于源文件（`lex_roundtrip`）。
- 已覆盖：kebab 标识符与减号的粘着（`x-1` 一个 token、`x - 1` 三个）、反引号整体取词、`?`/`?.`、`..`/`...`、`**`、`|>`、`=>`、`->` 的最长匹配、数字分隔符与 `32b` 单位后缀、多行 `"""` 字符串。
- **尚未处理**：字符串插值 `{expr}` 目前整体属于一个 `Str` token；M2 若需要按片段建树，要拆成 `StrStart / StrText / StrExpr / StrEnd`。
| M3 | 诊断输出（含 span） | 待开始 |

## 不在本阶段

- 类型检查、名字解析、延迟消歧节点的求解
- 标准库设计、绑定生成器
- LLVM 后端、模块 ABI、包管理

## 环境

构建需要用 `scripts/cargo.ps1`（本机 VS 安装不完整，rustc 选中的 MSVC 工具集缺 `msvcrt.lib`），详见 `docs/dev-environment.md`。

## 风险

- 行级格式化的规则来自 `0004`，若规则本身不自洽，实现会立刻暴露（这是好事）。
- 多行字符串与嵌套注释会让行级扫描复杂化；先按 `"""` 简单状态机处理，遇到反例再改。
