# 0041 — `|>` 管道：左注入、限定名解析与求值契约

- 状态：**accepted（2026-12-20 owner 确认 D1–D6 推荐默认；已实现）**
- 日期：2026-12-20
- 关联：issue #9（决定与补充约束）、issue #21（实现任务）；[0004](0004-syntax-baseline.md)、[0028](0028-syntax-revision.md)、[0005](0005-frontend-plan.md)（历史优先级表）
- 说明：D1–D6 已由 owner 确认，实现见 `crates/henosis/src/pipe.rs`（共享前端糖化）；本文仍是语义的单一事实源。剩余边界见实现报告。

## 1. 提案摘要

| 项 | 提案 |
|---|---|
| 注入位置 | **data-first**：自由函数/静态函数把左侧值作为**第一个位置参数**；实例方法把左侧值作为**接收者**。不是末参数，也不做“填空”式注入 |
| 限定名 | `Owner.member` 从现有符号/标准库成员表解析：`is_static=false` 的可调用成员走接收者调用；`is_static=true` 的命名空间函数走第一参数注入；属性不是可调用目标 |
| 基本形式 | `x \|> f` → `f(x)`；`x \|> f(a, b)` → `f(x, a, b)`；`x \|> List.distinct` → `x.distinct()` |
| 连续管道 | 左结合：`a \|> f \|> g` 是 `(a \|> f) \|> g`；每个阶段只求值一次，整体严格从左到右 |
| 优先级 | **保持解析器现状**：`\|>` 是优先级 1、左结合，仅高于赋值；低于 `or` / `and` / `??` / 比较 / 算术等全部二元运算符 |
| 错误/可空 | 普通值传递；**不自动解包、不自动传播、不隐式短路**。传播仍用既有 `?`，兜底仍用 `??` / `switch` |
| 实现路径 | 在共享前端阶段把管道**糖化成普通调用 AST**；不新增 MIR 指令、不新增后端分支 |
| 状态 | D1–D6 已经 owner 确认；2026-12-20 实现落地（`pipe.rs` 共享糖化） |

## 2. 设计输入与现状（已核对）

1. **issue #9 的决定**：`|>` 曾保留为 reserved syntax 并承诺未来实现；左值必须可求值，右侧必须能接受参数，基本形式是 `<expression> |> <function>`，链式管道从左到右把每步结果传给下一步。该承诺已于 2026-12-20 由本 ADR 实现落地。
2. **issue #21 的开放项**：带已有实参的调用如何注入、`List.distinct` 这类限定名如何解析、与 `or` 等运算符的优先级、短路/错误传播与诊断行为，均要求先有 ADR。
3. **解析器现状**（`crates/henosis/src/parser.rs`）：`|>` 已是二元运算符，`lprec = rprec = 1`、左结合（`peek_binary`）；`describe_json` 的运算符表也把它列为 precedence 1。现有测试 `pipe_is_lowest` 断言 `a |> b or c` 解析成 `(|> a (or b c))`。换行后以 `|>` 开头可续接上一行表达式。
4. **实现前现状（历史）**：`check::pre_lower_errors` 的 `reserved_syntax_errors` 曾对文本为 `|>` 的 Binary 报 `E-RESERVED`；`eval` 与 `lower` 也有各自的拒绝分支。实现落地后这些分支已删除，`|>` 改由 `pipe.rs` 共享糖化；`view` 的 `E-RESERVED` 独立保留，不在本文范围。
5. **标准库调用惯例**（`crates/henosis/src/stdlib_members.rs`、`docs/stdlib/core/list.md`）：文档以接收者开头的签名为主（`xs.distinct()`、`xs.map(f)`、`xs.fold(init, f)`）。生成表带 `is_static` 标志：`List` 的当前成员全为实例成员（`false`），`Math.abs` 为静态函数（`true`），`String.trim` 为实例方法（`false`），`List.length` 是无参数列表的属性。表内当前没有同一 owner 下同名成员既标静态又标实例的冲突。
6. **函数值现状**（`eval.rs` 的 `function_value` / `reject_fn_value_args`）：`let f = add` 可得到函数值，但重载函数、`by ref` 形参不能当值，函数值也不能作为实参传递。因此**不能**把管道定义为“先把右侧求值为函数值、再调用它”——那会让重载函数无法管道化。管道必须按**调用目标**做语法改写，让既有实参决议直接看到注入后的完整实参。
7. **求值与错误模型**（0028、0004）：所有子表达式按源码文本顺序从左到右求值；`and` / `or` / `??` 保持短路；`?` 作用于 `Result` / 可空值并提前返回；没有异常通道、没有 `unwrap`。

## 3. 语法与优先级

### 3.1 形式

```text
管道表达式 := 表达式 "|>" 管道步骤
管道步骤   := 调用目标 [ "(" [ 实参列表 ] ")" ]
调用目标   := 名字（无限定名，或由 `.` 组成的限定名/成员链）
```

- 解析器**不新增** token / NodeKind：仍用现有的 Binary(`|>`) 表示管道；右侧仍先按普通表达式解析。
- `管道步骤` 是否合法、属于哪种调用形式，由共享前端在名字解析后判定；不合法的 RHS 形态报 `E-PIPE-TARGET`（见第 7 节），不静默丢弃、不产生 `Unit`。
- 调用目标只接受现存的**可调用引用**：无限定函数/闭包绑定、标准库命名空间函数、实例方法（经类型命名空间限定）、导入别名限定的模块函数。字面量、任意二元/一元表达式、lambda 字面量、属性、下标、调用结果等都不是合法步骤目标。
- 管道右侧的 `List.distinct` 是**管道步骤中的静态成员引用**，不是一个可独立求值的值表达式；本提案不因此让 `List` 成为一等命名空间值，也不在管道之外新增 `List.distinct(xs)` 语法。

### 3.2 优先级：保持现状（提案，需 owner 确认）

`|>` 维持现有解析表（低 → 高；数字为 `parse_binary` 的优先级）：

```text
0   =  +=  -=  *=  /=  %=                 右结合
1   |>                                    左结合
2   or
3   xor
4   and
5   ??（右结合）, is / is not
6   ==  !=  <  <=  >  >=
7   ..  ...
8   |  bitor
9   ^  bitxor
10  &  bitand
11  <<  >>  bitshl  bitshr
12  +  -
13  *  /  %  mod
14  **                                    右结合
更高：一元、后缀（调用 / 下标 / 成员 / ?）
```

- `then` 仍按 0028 低于赋值/管道：`x |> f then g()` 是 `(x |> f) then g()`。`when` 是语句层语法，不在二元运算符表内。
- **左结合**：`a |> f |> g` 解析为 `(|> (|> a f) g)`。
- **直接后果**：由于 `|>` 是最低优先级二元运算符，`a |> f or b` 解析为 `a |> (f or b)`，`a |> f ?? b` 解析为 `a |> (f ?? b)`，`a |> f + 1` 解析为 `a |> (f + 1)`。按第 7 节，这些右侧都不是合法调用目标，因此报 `E-PIPE-TARGET`。要让管道结果参与 `or` / `??` / 比较 / 算术，必须写括号：`(a |> f) or b`、`(a |> f) ?? b`、`(a |> f) + 1`。
- 这是有意的保守选择：不动已经通过的解析器测试与机器可读优先级表。若 owner 更希望 `x |> f or b` 读作 `(x |> f) or b`，必须同时修改解析优先级表、`pipe_is_lowest` 测试、`describe_json` 的 precedence、0005 历史表与本文；本轮提案不假设这种改动。

## 4. 左侧注入规则（提案）

### 4.1 一条总则

把管道步骤看成“**需要被喂一个输入槽的调用**”：

- 实例方法 / 命名空间里的实例成员：输入槽是**接收者**；
- 自由函数、导入模块函数、标准库静态函数：输入槽是**第一个位置形参**；
- 管道左侧的值永远喂给这个槽；右侧显式写出的实参保持原顺序、原名、原值，不参与“找空位”。

因此：`x |> f(a, b)` 是 **`f(x, a, b)`**（不是 `f(a, b, x)`，也不是用 x 替换 a）。`x |> List.distinct` 是 **`x.distinct()`**（x 是接收者，不是 `List.distinct(x)` 的实参）。

### 4.2 无限定名与静态/模块函数

| 源 | 改写 | 说明 |
|---|---|---|
| `x \|> f` | `f(x)` | 注入第一个位置实参 |
| `x \|> f(a, b)` | `f(x, a, b)` | 左侧成为第一个位置实参；显式实参次序不变 |
| `x \|> f()` | `f(x)` | 空括号与省略括号等价；不代表零实参调用 |
| `x \|> Math.abs` / `x \|> Math.abs()` | `Math.abs(x)` | `Math.abs` 是静态函数（`is_static=true`） |
| `x \|> Math.max(0)` | `Math.max(x, 0)` | 静态函数 + 显式实参 |
| `x \|> Json.stringify` | `Json.stringify(x)` | 静态函数 |
| `x \|> someModule.normalize(2)` | `someModule.normalize(x, 2)` | `someModule` 是 `import ... as someModule` 的模块别名时，按模块函数处理 |

- 名字解析、遮蔽（本地闭包值 vs 顶层函数）、重载决议都用**改写后的普通调用**走既有规则。管道**不**先选一个函数值，因此重载函数可作为 RHS（提供足够实参时照常决议）。
- 本地绑定若装着可调用闭包/函数值（如 `let g = add`），`x |> g` 改写为 `g(x)`，走既有闭包调用路径；类型/元数检查沿用既有规则。

### 4.3 限定名：实例成员走接收者，静态函数走第一参数

`Owner.member` 用与普通成员调用相同的符号解析与 `STD_MEMBERS` 的 `is_static` 判定（成员名照常做首字母折叠），**不按左侧值的类型猜**，也不在编译器里硬编码方法名单。

| 源 | 判定 | 改写 |
|---|---|---|
| `x \|> List.distinct` 或 `x \|> List.distinct()` | `List.distinct` 是实例方法（签名有参数列表，`is_static=false`） | `x.distinct()` |
| `x \|> List.get(0)` | 实例方法 + 显式实参 | `x.get(0)` |
| `x \|> List.map(v => v * 2)` | 实例方法 + lambda 实参 | `x.map(v => v * 2)` |
| `xs \|> List.fold(0, (a, v) => a + v)` | 实例方法 + 显式实参 | `xs.fold(0, (a, v) => a + v)` |
| `s \|> String.trim` | 实例方法 | `s.trim()` |
| `x \|> Integer.abs` | 实例方法（`Integer` owner 的 `abs` 是 `false`） | `x.abs()` |
| `x \|> Math.abs` | 静态函数（`Math` owner 的 `abs` 是 `true`） | `Math.abs(x)` |
| `x \|> List.length` | **属性**（签名没有调用参数列表），不是可调用目标 | 拒绝：`E-PIPE-TARGET`；请直接写 `x.length` |
| `x \|> List.nope` | 该 owner 下无此成员 | 拒绝：`E-PIPE-TARGET` |
| `x \|> obj.method`（obj 不是模块别名/类型门面，而是普通值） | 不是合法的管道调用目标 | 拒绝：`E-PIPE-TARGET` |

- 对用户定义的类 / 接口 / `extend` 方法：若限定根是该类型名、成员是实例方法，则同样改写成 `x.method(显式实参…)`；方法查找与可见性沿用普通成员调用。语言当前没有用户自定义静态方法语法，本提案不新增。
- 对导入模块别名：根解析为 `import ... as alias` 的模块别名时，`alias.fn(显式实参…)` 改写为 `alias.fn(x, 显式实参…)`，不要求把 `x` 当接收者。
- 若同一 `Owner.member` 将来同时存在静态与实例两个候选，共享解析器必须报歧义（`E-PIPE-TARGET` 或既有歧义诊断），不得按顺序猜一个。
- 实例成员形式要求方法本身是 callable（签名带参数列表，例如 `xs.distinct()`、`xs.isEmpty()`）。属性/常量（`List.length`、`Math.Constants.Pi`）不接受参数，不能作为管道步骤。

### 4.4 实参、命名实参与默认值

- 注入只发生一次，位置在**第一个位置形参**；显式实参里的命名实参保持原位、原名。
- 例：`fn f(a: Integer, b: Integer) -> Integer` 时，`5 |> f(b: 1)` 改写为 `f(5, b: 1)`，合法并绑定 `a=5, b=1`。
- 若显式实参已经用名字绑定了第一个形参（如 `5 |> f(a: 1)`），注入的第一个位置实参与该命名实参冲突；按现有 `check::align_args` 报重复绑定（`E-ARITY`，文案为“形参 … 被赋值了两次”），**不得**静默覆盖，也不得跳到下一个未绑定形参。
- 默认值、可选参数、重载、命名实参的合法性与匹配，全部由改写后的普通调用及既有检查器决定；不引入“管道专用实参匹配”。
- 实例方法形式下，显式实参就是方法的普通实参（`x |> List.sorted(by: cmp)` → `x.sorted(by: cmp)`），不再额外注入到参数表。

## 5. 求值、错误/可空、短路与嵌套

### 5.1 求值一次、严格从左到右

改写后的表达式就是普通调用；按 0028 的全局求值顺序：

- `L |> f(A, B)` → `f(L, A, B)`：先求 `L` 一次，再从左到右求 `A`、`B`，然后调用 `f` 一次。
- 实例形式 `L |> Owner.m(A, B)` → `L.m(A, B)`：先求接收者 `L` 一次，再从左到右求 `A`、`B`，然后分派 `m`。
- 连续管道：前一阶段调用完成后才求下一阶段的显式实参；阶段结果只算一次并直接传给下一阶段，**不**因为管道而重复求值或额外复制（值语义/共享句柄沿用普通传参）。
- 调用目标的解析不产生运行时副作用；`L` 中的副作用与显式实参的副作用顺序，与等价的普通调用写法完全一致。

### 5.2 错误与可空：没有隐式传播

- 管道只是传值。`Result<T, E>` 或 `T?` 作为左侧值时原样传给右侧；右侧首形参（或接收者）必须按普通类型规则接受它。
- **不自动**把 `Result` 解包成 `T`、**不自动**把 `Err` 短路、**不自动**在 `null` 时跳过后续步骤。若右侧函数要 `Integer` 而左侧是 `Integer?`，按普通调用的类型错误处理。
- 需要错误/空值短路时显式用既有 `?`：`(x |> f)?` 在 `f` 返回 `Err`/`null` 后从外层函数提前返回（三路支持）。
- **`x? |> f` 由共享前端明确拒绝（`E-PIPE-TARGET`）**：C / LLVM 目前只支持语句级 `?`，实参位 / 表达式位 `?` 会在 codegen 才失败。正确写法是先展开再管道：`let v = x?` 然后 `v |> f`。`x |> f?` 同样不是合法调用目标形态。
- 需要兜底时显式用 `??` / `switch`，并按第 3.2 节加括号：`(xs |> List.get(0)) ?? 0`。
- 步骤内部发生的运行时错误/`?` 提前返回，与等价普通调用完全相同地中止后续步骤；没有管道专属错误通道。

### 5.3 短路

- 管道本身**不短路**：每个被求值到的阶段都会被调用；左侧或某个显式实参的求值失败/提前返回时，后续步骤自然不再执行。
- 既有短路语义不变：`and` / `or` / `??` 的右操作数未求值时仍然跳过；写在显式实参里的短路表达式照常只求值必要部分。

### 5.4 嵌套与分组

- 管道是表达式，可出现在任何表达式的操作数位置；改写对整棵树递归进行。
- 嵌套在显式实参里：`x |> f(y |> g)` → `f(x, g(y))`；求值顺序是先 `x`，再（求 `y`、调用 `g`），最后调用 `f`。
- 嵌套在 lambda 实参里：`xs |> List.map(v => v |> twice)` → `xs.map(v => twice(v))`。
- 分组由括号决定：`x |> f |> g` 等价于 `(x |> f) |> g`；`x |> f(g)` 是 `f(x, g)` 形状的调用，不是两步管道。
- 管道**不做**隐式提升：不会对 `List` 自动逐元素调用，也不会对 `Result`/可空自动 map；需要时显式用 `.map(...)` 或 lambda。

## 6. 实现后的最小可执行示例（目标，不是现状）

实现落地时新增 `examples/runnable/66-pipeline.henosis` 与同名 `.out`；内容至少覆盖基本注入、连续管道、命名空间实例成员与显式实参：

```henosis
// intent: 管道 `|>`：第一参数 / 接收者注入、链式与命名空间成员
// shows: x |> f、x |> f(a)、x |> List.distinct、链式
fn add(a: Integer, b: Integer) -> Integer => a + b
fn twice(x: Integer) -> Integer => x * 2

print(5 |> add(2))
print(5 |> twice |> add(1))
print([3, 1, 3, 2] |> List.distinct)
print([1, 2, 3] |> List.map(x => x * 2))
```

预期 `.out`：

```text
7
11
[3, 1, 2]
[2, 4, 6]
```

实现后：以上文件已落地为 `examples/runnable/66-pipeline.henosis` 与 `.out`，由 `tests/runnable.rs` 自动扫描并列入 `tests/ir_path_parity.rs` / `tests/ir_to_llvm_coverage.rs` 的 `COVERED`；三路输出逐字节一致。

## 7. 拒绝的歧义（验收必须覆盖）

约定：RHS 形态/目标不合法用新诊断码 **`E-PIPE-TARGET`**（共享检查器产出，LSP/lint 经同一来源显示）；注入后普通调用的实参数量/类型/命名错误**复用既有诊断**（`E-ARITY`、未知形参名的 `E-PARAM-NAME`、类型不匹配等），不另造一套。

| 输入 | 结果 | 原因 / 正确写法 |
|---|---|---|
| `x \|> 1`、`x \|> (f or g)`、`x \|> (y => y + 1)` | `E-PIPE-TARGET` | RHS 不是调用目标；本提案不把任意表达式/lambda 字面量当管道步骤 |
| `x \|> f + 1`、`x \|> f or g`、`x \|> f ?? d` | `E-PIPE-TARGET` | `\|>` 是最低优先级：解析成 `x \|> (f + 1)` 等，右侧是二元表达式；写 `(x \|> f) + 1` 等 |
| `x \|> List.length` | `E-PIPE-TARGET` | `List.length` 是属性，不是接受参数的调用目标；写 `x.length` |
| `x \|> seed` / `x \|> seed()`，其中 `fn seed() -> Integer` | `E-ARITY`（改写为 `seed(x)` 后） | 右侧必须能接受注入的参数；不能借管道调用零参函数并丢弃左侧 |
| `fn f(a: Integer) -> Integer`，写 `x \|> f(a)` | `E-ARITY`（改写为 `f(x, a)` 后） | 注入是追加第一个实参，不是替换已写的 `a`；单参函数写 `x \|> f` |
| `fn add(a: Integer, b: Integer) -> Integer`，写 `5 \|> add(a: 1)` | 既有实参重复绑定诊断（`E-ARITY`，文案同“形参 a 被赋值了两次”） | 位置注入占用 `a`，又用 `a:` 绑定同一形参；不得静默覆盖 |
| `x \|> List.distinct(1)` | `E-ARITY`（改写为 `x.distinct(1)` 后） | 实例方法的显式实参按方法实参处理；不是给注入再找一个第二形参 |
| `x \|> List.nope` | `E-PIPE-TARGET` | 限定成员不存在；不猜测/不改名重试 |
| `x \|> f?` | `E-PIPE-TARGET` | `?` 是后缀，不是调用目标的一部分；写 `(x \|> f)?` |
| `x? \|> f` | `E-PIPE-TARGET` | C / LLVM 只支持语句级 `?`；先写 `let v = x?` 再 `v \|> f`，不要把 `?` 放在管道 LHS |
| `x \|> Math?.abs` / `x \|> List?.distinct` | `E-PIPE-TARGET` | 管道步骤只接受由 `.` 组成的限定名；`?.` 是可选的成员访问，不能静默丢掉语义 |
| `x \|> List.distinct`，其中 `x` 静态类型不是 `List` | 既有成员/类型检查错误 | 改写为 `x.distinct()` 后由普通 receiver 检查报出 |

补充边界：

- 没有“零参函数忽略左侧值”的用法。右侧不能接受一个参数（无可用形参槽）就是错误。
- 不提供占位符/部分应用/多接收者注入；`x |> f(a, b)` 只把 `x` 放到第一位置。
- 不新增管道专用的转换/拆包规则；没有自动 `Result` / `Option` / `List` 语义。

## 8. 实现形态：共享糖化，不在后端重写语义

```text
L |> f(A, B)              ==>  f(L, A, B)                 // 自由/静态/模块函数
L |> Owner.m(A, B)        ==>  L.m(A, B)                 // Owner.m 是实例可调用成员
L |> Owner.m             ==>  L.m()                      // 实例成员，省略空括号
L |> f                   ==>  f(L)                       // 自由函数，省略空括号
```

1. **一个共享前端阶段**（建议新 `pipe.rs`，具体命名不限）：在符号收集/模块链接之后、`check`/`lower`/`eval` 消费 AST 之前，对整棵树递归处理 `Binary("|>")`，用上述规则产生普通 `Call` 节点（实例形式构造接收者 Member + Call；函数形式把 LHS 节点封成第一个位置 `Param`）。解析器保持现状（仍把 RHS 解析为普通表达式），由该阶段判定调用目标并产出 `E-PIPE-TARGET`；在 `check` 与 `lower`/`eval` 之间只保留**这一份**判定，不在解释器和后端各写一遍。
2. **解析信息来自共享事实源**：`STD_MEMBERS` 的 `is_static` 与签名（区分方法/属性）、符号表中的函数/闭包绑定/类与接口方法、模块解析结果中的导入别名；成员名与函数名沿用首字母折叠规则。不得在管道代码里另抄静态成员表。
3. **诊断 span**：合成 AST 的 `start`/`end` 必须落在原 token 范围上（注入实参复用 LHS 的 span，方法接收者复用 LHS span，调用覆盖整条管道或 RHS），不得产生零宽错误；`check` 与 LSP 因此能正确下划线。
4. **解释器与 MIR**：`eval` 的 `|>` 拒绝分支与 `lower` 的 `|>` 拒绝分支在糖化接入后删除；解释器对改写后 AST 走普通调用路径，`lower` 也只见到普通 `Call`。MIR / C / LLVM 不新增 `BinOp`、指令或特殊分支，三路一致性由共同 AST 形状保证。
5. **`E-RESERVED`**：仅移除 `reserved_syntax_errors` 中 Binary `|>` 的命中及对应 `RESERVED_PIPE_MESSAGE` 使用；`view` 的 `CheckCode::ReservedSyntax` / `E-RESERVED` 必须原样保留。实现未全绿前不得提前删。
6. **宏/元编程**：若宏展开会产出带 `|>` 的 AST，展开后的管道必须再经过同一糖化路径（或在宏展开后的统一规范化阶段运行一次）；不能出现“手写管道能用、宏生成管道落到未知运算符”。
7. **不改变 `fmt` 的输入**：Formatter 必须基于原始解析树工作，输出的仍是 `|>` 源文本，绝不输出糖化后的普通调用。

## 9. LSP / completion / lint / formatter 同步（AGENTS.md 硬要求）

| 组件 | 必须同步的内容 |
|---|---|
| `parser.rs` / `lexer.rs` / `semantic.rs` | 不新增 token；`\|>` 仍是 operator、优先级 1、左结合；高亮 operator 与续行不变。新增左结合 AST 测试；`describe_json` 优先级若不变则无需改。 |
| `lsp.rs` | 诊断来自 `check`，管道合法时不再有 `E-RESERVED`，非法步骤显示 `E-PIPE-TARGET`（范围为 RHS 调用目标/步骤）；`view` 仍报 `E-RESERVED`。语义高亮：`\|>` 仍是 operator；RHS 的函数/类型/成员分类与普通调用一致。hover 在整条管道上给最终结果类型，在 RHS 名字上给目标签名/定义；跳转定义指向 RHS 被调函数/方法声明；签名帮助按注入后的实参显示（裸函数名与 `Owner.method` 标准库成员都覆盖：实例方法不平移、静态函数注入值占第一槽）。大纲/折叠无需为管道新增结构。 |
| `completion.rs` | 在 `\|>` 之后进入“调用目标”补全上下文：只列可用调用目标（自由函数、当前作用域可调用闭包绑定、导入模块别名、标准库类型/门面），`.` 之后沿 `STD_MEMBERS`/符号表过滤，排除属性/常量与不可调用成员；不得把任意值变量或字段当管道步骤候选。现有 `at_expression_start` 已把 `\|>` 当作表达式起点，需补管道专属过滤测试。 |
| `lint.rs` | 不复制 `check` 的 `E-PIPE-TARGET`/实参诊断，统一由 `check::check` 汇入；符号“已使用”分析必须遍历 RHS 调用目标，避免把只在管道右侧出现的函数/绑定误报为未使用。新增**警告**（非错误）`pipe/empty-parens`：`x \|> f()` / `x \|> List.distinct()` 的空括号可省略（提示改写为 `x \|> f` / `x \|> List.distinct`）；合法示例 lint 0 个 Error。 |
| `fmt.rs` | 现有 `\|>` 两侧空格与续行缩进规则继续生效并补测试：`x\|>f` 归一为 `x \|> f`；多行 `\|>` 续行保持用户换行、缩进形状和幂等；**不**增删括号、不拆/并管道链、不把 `\|>` 改写成普通调用。`format --check` 对新示例 0 违规。 |
| 文档 | 实现前 README / 0004 / 0005 / tour / 架构 / stdlib 数学与文本页里的“保留、尚未实现”标记不得删。实现落地后再更新这些标记与 `docs/roadmap.md` 的“剩余缺口”、示例计数，并保留本 ADR 为设计事实源。 |

## 10. 验收测试与完成门槛（实现轮）

### 10.1 定向自动化测试

1. **解析**：保留 `parser::tests::pipe_is_lowest`；新增 `a |> f |> g` → `(|> (|> a f) g)` 的左结合测试；如改动优先级，必须同时改对应测试与 `describe_json`。
2. **check 正例**：`fn add(a: Integer, b: Integer) -> Integer => a + b` 下 `5 |> add(2)`、`5 |> add(b: 2)` 类型正确；`[3,1,3,2] |> List.distinct`、`... |> List.get(0)`、`... |> List.map(x => x * 2)` 类型正确；`s |> String.trim`、`x |> Math.abs` 类型正确；`x |> List.distinct` 在 `x: List<Integer>` 时结果 `List<Integer>`。
3. **check 负例**：第 7 节逐条覆盖：`E-PIPE-TARGET` 对字面量/二元表达式/lambda/属性/未知限定成员/`f?`/`x?` LHS/`?.` 限定名；`E-ARITY` 对零参函数、单参函数带已有实参（注入后变多参）、闭包绑定元数、标准库回调缺参（`List.map()` / `filter()` / `fold(0)`）；命名实参冲突；类型不匹配；`view` 仍报 `E-RESERVED`，合法管道无 `E-RESERVED`。
4. **求值顺序与一次求值**：用打印副作用的函数写三路对拍，例如 `print(5 |> step |> add(arg()))`，断言输出严格为先 `step`、再 `arg`、最后结果（且各一次）；左侧为带打印表达式时只打印一次；嵌套 `x |> f(y |> g)` 断言 `x` 后求 `y`/`g`。
5. **闭包 / 函数值**：当 `let g = add` 或本地接收参数的闭包绑定时，`x |> g`、`x |> g(2)` 可用；重载函数 `x |> add(2)` 走普通重载决议；函数值不能作实参的既有约束不变。
6. **错误 / 可空**：证明管道不会把 `Result`/`T?` 自动解包；`(x |> f)?` 预期提前返回且三路支持；`x? |> f` 由前端报 `E-PIPE-TARGET`（C / LLVM 的表达式位 `?` 是既有限制，不在本批扩后端）；`(xs |> List.get(0)) ?? 0` 正确兜底；无隐式跳过。
7. **工具链**：completion 新增 `|>` 后 / `List.` 后候选断言（无属性）；LSP 诊断无 `E-RESERVED`、hover 结果类型、跳转与 semantic token 测试；lint 合法示例 0 error、空括号 warning、无未使用误报、`view` 仍 Error；fmt 空格/续行/幂等/不改写测试。

### 10.2 端到端三路与语料

- 新增 `examples/runnable/66-pipeline.henosis` + `.out`（第 6 节），`tests/runnable.rs` 自动扫描到；把 `66-pipeline.henosis` 同时加入 `tests/ir_path_parity.rs` 与 `tests/ir_to_llvm_coverage.rs` 的 `COVERED` 列表（两处都不自动收新文件）；`tests/lower_coverage.rs` 的语料扫描应自然覆盖，`tests/native_parity.rs` 可加一条含副作用/嵌套的三路内联用例。
- 定向命令（受本机限流约定：`-j 4` 且 `--test-threads=4`，长任务后台跑）：
  - `pwsh -NoProfile -File scripts/cargo.ps1 test -j 4 --test runnable -- --test-threads=4`
  - `pwsh -NoProfile -File scripts/cargo.ps1 test -j 4 --test ir_path_parity -- --test-threads=4`
  - `pwsh -NoProfile -File scripts/cargo.ps1 test -j 4 --test ir_to_llvm_coverage -- --test-threads=4`
  - `pwsh -NoProfile -File scripts/cargo.ps1 test -j 4 --lib parser::tests::pipe -- --test-threads=4`（及新增的 check / eval / completion / fmt 单元测试过滤名）
- 收尾（实现轮）：`henosis format --check examples` 0 违规；`henosis lint examples/runnable` 0 Error，除既有的 3 条 Warning 外无新增 Warning/Error；三路输出逐字节一致。

### 10.3 完成门槛

- [x] owner 确认/修订第 11 节的提案点，ADR 状态改为 accepted。
- [x] 共享糖化落地（`pipe.rs`），check / eval / lower 都只消费同一份改写结果；无 backend 特殊处理。
- [x] 第 10.1 / 10.2 定向测试通过；`66-pipeline` / `PIPE_THREE_WAY` 三路（解释器 / C / LLVM）逐字节一致。**例外**：表达式位 / 实参位 `?` 是后端既有限制，管道 LHS `?` 因此由前端 `E-PIPE-TARGET` 拒绝，不纳入三路语料。
- [x] LSP / completion / lint / fmt 按第 9 节同步（诊断 / hover / definition / inlayHint / 签名帮助的注入计数 / completion 过滤 / lint warning / fmt 测试）。
- [x] 示例与 `.out` 存在、进入两处 COVERED 列表、roadmap 更新且不再宣称 reserved。
- [x] 只有此时才移除 `|>` 的 `E-RESERVED`；`view` 保持。
- [x] 未全部满足前保持本 ADR 为 proposed，不得删 `E-RESERVED`（已于满足后改名 accepted）。

## 11. owner 拍板的提案点（2026-12-20 已确认 D1–D6 推荐默认）

以下提案均已由 owner 于 2026-12-20 确认采用推荐默认值（D1–D6）；保留在此作为决策记录：

1. **注入槽**：采用 data-first（自由/静态函数第一个位置参数、实例方法接收者）。备选是末参数/部分应用；本提案不采用。
2. **限定名的双重解析**：实例成员走接收者（`x |> List.distinct` = `x.distinct()`），静态/模块函数走第一参数（`x |> Math.abs` = `Math.abs(x)`）；属性拒绝。需要一个所有者确认这是否符合“右侧必须能接受参数”的边界。
3. **优先级**：为最小改动保持现状（`|>` 最低、左结合）；因此 `a |> f or b` 等必须写 `(a |> f) or b`。若希望管道比 `or` / `??` / 比较更紧，必须明确要求改解析表（会改现有测试）。
4. **错误/可空**：不自动传播/解包，只有显式 `?`；管道本身不短路。确认不引入任何自动 `Result`/可空语义。
5. **RHS 范围**：只接受现存调用目标，不接受 lambda 字面量/任意表达式/属性；空括号 `f()` 与省略括号等价；不在管道外新增 `List.distinct(xs)` 调用语法。
6. **lint 风格警告**：建议新增 `pipe/empty-parens`（只警告无错）；若不需要，可删该 warning，但 lint 仍须正确汇总 check 的 Error 且不误报未使用。

以上任一被 owner 否决/改写时，先更新本 ADR 再实现；状态与 roadmap 的“尚未实现”保持一致。
