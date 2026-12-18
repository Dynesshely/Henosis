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
| `hi_slist_result` | `hi_slist` | — | `Result<List<Text>, …>` |
| `hi_ilist_result` | `hi_ilist` | — | `Result<List<Integer>, …>`（2026-12-07 补） |
| `hi_vlist_result` | `hi_vlist` | — | `Result<List<Number\|Boolean>, …>`（2026-12-18 补） |
| `hi_rlist_result` | `hi_rlist` | — | `Result<List<记录>, …>`（2026-12-18 补） |
| `hi_regex_result` | `hi_regex*` | — | `Result<Regex, RegexError>` |
| `hi_json_result` | `hi_json*` | `path` / `position` / `has_position` | `Json.parse` 的树 |
| `hi_json_str_result` | `const char*`（字段名是 **`text`** 不是 `value`） | `path` / `position` / `has_position` | `Json.serialize` 的文本 |

再看时间：`hi_dt_result` 另有定义。LLVM 侧对应 `%hi_*_result`，字段布局一致。

> **2026-12-18 补注**：本文正文里的「7 种」是 2026-11-29 写作时的快照。
> 此后又补了 `hi_ilist_result`（2026-12-07）、`hi_vlist_result` 与 `hi_rlist_result`（2026-12-18），
> 以及 `hi_url_result` / `hi_dt_result` 等；**计数以 `cbackend_runtime.c` 的
> 现行定义为准**，不要从正文的历史数字反推。那张表也只是当时那一批的清单。

### 1.1 这些聚合不是「一个类型的不同写法」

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

### 6.1 第四例：兜底成默认类型在「写」与「读」两侧不一致

同一类缺陷在旧 LLVM 后端里以更隐蔽的形态出现过：

```henosis
let a = 1 < 2
print(a)
```

`emit_decl` 按**表达式类型**建槽（比较结果 = `i32`），而 `emit_expr` 的 `Name` 分支
没有 boolean 变量集合、落到兜底 `i64`。于是同一个槽**写 4 字节、读 8 字节**。

| 路径 | 输出 |
|---|---|
| C 后端 | `1`（正确） |
| LLVM `--opt=2` | `1`（**碰巧对**：常量折叠绕过了错误） |
| LLVM `--opt=0` | `4294967297`（错） |

这条比前三例更值得记，因为它同时说明三件事：

1. **兜底要在「读」「写」两侧一致地兜底**。只在一侧兜底比两侧都兜底更危险——
   两侧都兜底至少自洽，单侧兜底会产生「同一个槽两种宽度」这种谁都想不到的形态；
2. **opaque pointer 让编译器不再替你发现这类错**。`i32*` 与 `i64*` 在规范形里都只是
   `ptr`，clang 不校验 pointee，于是**能编译**；
3. **优化级别会掩盖它**。`-O2` 的常量折叠从 4 字节 alloca 推出正确值，把缺陷藏起来——
   而 `-O2` 是默认级别。**只在默认优化级别下测的验证是不完整的**。

结论与前三例一致，但多一条操作要求：**新后端的正确性验证至少要在一个非默认优化级别
下也跑一遍**。已补 `ir_to_llvm_runs_match_c_backend_without_optimization`（`-O0`）。

### 6.2 修这条缺陷时暴露的第五例：**C 后端也有同一处分裂**

修完 LLVM 侧之后才发现，C 后端一直是这个状态：

| 场景 | 解释器 | C 后端 | LLVM（已修） |
|---|---|---|---|
| `print(1 < 2)` | `true` | `true` | `true` |
| `let a = 1 < 2; print(a)` | `true` | **`1`** | `true` |

**同一份语义，在「表达式位置」与「变量位置」给出两种输出。**

这件事本身还留了一条方法论记录：我给修复任务写的说明里，**把 C 的 `1` 标成了「正确」**
（只看了 C 与 LLVM 两个后端、没查解释器）。执行者没有盲从——它去读了 `value.rs` 的
`Value::Bool(b) => write!(f, "{b}")` 与 `eval.rs` 的 print 分支，确认 `true` 才是基准，
然后把反驳报了上来。

教训：**「哪个后端的行为是正确的」不能由两个后端互相比对得出**。三个执行体里
解释器是语义基准；只拿两个原生后端对齐，会把它们共同的错误当成正确。

### 6.3 修完之后仍在的三条（都记在这里，避免下次重新发现）

布尔打印这条线修了三轮（LLVM 槽宽 → C 打印分派 → LLVM 赋值与值位置插值），
每轮修完都能再找出一层。剩下这三条**不是「还没修」，是设计层面的债**：

1. **循环内换类型三路仍不一致。** `var flag = 0; while … { flag = i < 2 }` 第二轮起
   C 与 LLVM 都输出 `1`，解释器是 `true`。两个原生后端共用「类型按名字静态记账、
   不区分循环轮次」这个局限——槽的类型在 alloca 时定死，而语义随赋值变化。
   要修得让类型信息进控制流（SSA 或每轮重新判定），成本远高于收益。
2. **两个直译后端不支持「函数引用顶层变量」。**

   ```henosis
   var g = 7
   fn show() { print(g) }
   show()
   ```

   解释器输出 `7`、`ir_to_llvm` 走 MIR 也输出 `7`，但 `cbackend` 与 `llvm` 的直译路径
   **编译失败**。根因是 `lower.rs` 算出的 `GlobalVar.referenced_by_function` 只在
   MIR 里存在，直译后端拿不到。

   **这条是抽 IR 的正面证据**：同一份源码，走 MIR 的路径对、直译的路径错——
   这正是 0033 想消灭的那类不一致。
3. **`[true, false]` 在 C 后端是 `[1, 0]`。** `hi_ilist` 的元素类型没有布尔表示，
   需要一个新的列表类型。刻意接受的技术债，已在头文件注释里写明。

### 6.4 第六例：同一处缺陷，崩溃与**静默错误**两种表现

「函数引用顶层变量」这条修完后，还有一族相关的（`globalshared` 报上、root 复核）：

```henosis
var g = 7
interface Showable {
    fn show() -> Integer
}
class C implements Showable {
    value: Integer = 0
}
extend C {
    fn show() -> Integer => g
}
let s: Showable = C()
print(s.show())
```

| 路径 | 结果 |
|---|---|
| 解释器 | `7`（正确） |
| C 后端 | **`0`** |

**注意这不是崩溃，是静默错误**：C 编译通过、程序正常退出、打印 `0`。
相比之下「函数方法引用顶层变量、`static` 声明排在使用之后」那条会 `use of undeclared
identifier` 编译失败——**至少它响了**。

> **状态：已修**（`976f409`）。而且真因比「发射顺序」更深：`cbackend::collect` 用
> `self.records.get(name)` 判断 extend 目标，**目标是类时整条 extend 被静默丢掉**——
> 方法根本不存在，于是 `implements` 的接口默认方法（`return 0;` 的兜底分支）顶包，
> 印出 0。这是「兜底成默认值造成静默错误」在同一条链上的第三层表现：
> 不是算错了，是**方法没了、兜底顶上来**。

这条值得单独记，因为它把 0034 §6 整节的论点推到一个更硬的结论：

> 兜底成默认值（这里是「初始化为 0」）在**没有校验环节**的地方是双重伤害——
> 它既掩盖了「这是未定义行为」，又给出一个看起来合理的结果。

而「函数体引用顶层变量」这件事本身，是**下降阶段算得出、直译阶段算不出**的典型。
`lower.rs` 的 `GlobalVar.referenced_by_function` 一直是对的，`ir_to_c` / `ir_to_llvm`
一直是对的——只有两个直译后端各抄了一份统计、都漏了「调用实参也包在 `Param` 里」
这一个细节。**同一逻辑抄两份，两份一起错，而且 19 个既有用例都没触发它。**

### 6.5 第七例：`switch` 的模式相等是一条**没有文档**的语义

上面六例都是「兜底成默认值」。第七例换个形态：**语义本身没写下来**，于是三个执行体
各按自己熟悉的语言习惯把它实现了。

2026-11-29，`switch` 的模式常量查出三处不一致（表中是**修之前**的状态）：

| 程序 | 解释器 | C 后端 | LLVM |
|---|---|---|---|
| `let b = true; switch b { true => "yes" false => "no" }` | `yes` | 构建失败（`true` 未声明） | **`no`** |
| `let x = 2.0; switch x { 2 => "two" _ => "no" }` | `no` | **`two`** | 拒绝生成（不支持浮点主语） |
| `let a = Attack; switch a { Attack => "atk" Defend => "def" }`（`Defend` 只在模式里） | `atk` | 构建失败（`Defend` 未声明） | `atk` |

根因不是三处各写错一次，而是**这条语言层语义没有事实源**：`lower` 把模式统一降成一段
文本（`Pattern::Constant(String)`），「这是布尔 / 整数 / 浮点 / 文本 / union 变体名」
这层信息只剩文字，两个后端各自猜——C 把文本原样拼进表达式（`b == true` 在 C 产物里
`true` 没有声明），LLVM 只认整数、**其余一律当 union 变体编号**（`true` → 0，而布尔
在槽里是 1，于是 `true` 比较 0 不中、`false` 比较 1 命中，静默走错分支）。

#### 语义（本轮定下，这里作为唯一事实源）

> **`switch` 的模式相等与二元 `==` / `!=` 都是「按类型严格相等」**：解释器比的是
> `Value` 枚举本身——`Value::Int(2) ≠ Value::Float(2.0)`、
> `Value::Bool(true) ≠ Value::Int(1)`、`Value::Str("2") ≠ Value::Int(2)`、
> `Value::Variant("Attack") ≠ Value::Int(0)`。跨族**恒不相等 / 恒不命中**，
> 不借用目标语言的隐式提升（C 的 usual arithmetic conversions、LLVM 侧的
> `sitofp` 提升都不算数）。

依据三条：

1. 解释器 `eval.rs::match_pattern` 的 `Literal` 分支是 `literal == *value`（值相等）；
   二元运算符更直接：`eval.rs::eval_binary` 的 `"=="` / `"!="` 就是
   `Value::Bool(lhs == rhs)`——**`Value` 派生的 `PartialEq`**，比的是枚举变体本身
   与其中的载荷，因此「整数 2」与「浮点数 2.0」是两种不同的值，`==` 为 `false`；
   `!=` 是同一个派生的取反，不存在第二套规则；
2. `docs/stdlib/core/number.md` 只承诺「整数字面量**参与算术**时按需提升成 `Number`」，
   没有承诺比较时提升；
3. `scripts/three-way.ps1` 开头写明「**解释器是语义基准**」。

两处判决点（都只有一份实现）：

- `switch` 的模式常量：`ir_to_c::scalar_match`（跨族 → `Never`，union 变体名只在
  union 主语上按枚举编号比）；
- `==` / `!=` 的操作数：`ir_to_c::EqFamily` + `strict_equality`（跨族 → 结果是常量，
  同族交回后端自己的 `icmp` / `fcmp` / `strcmp`）。

配套两条操作结论：

1. **判决点只能有一个。** 模式常量的分类（`classify_pattern_text`）与「命中什么」
   （`scalar_match`）都放在 `ir_to_c` 的共享表区；两个已有判决点
   `ir_to_c::match_condition` / `ir_to_llvm::emit_switch_test` 只负责把结论翻成
   `icmp` / `fcmp` / `strcmp`。主语种类也从**值语义**取（C 的 `slot_kinds`、
   LLVM 的 `value_kinds`），不看槽宽——`var c = false; c = 5` 之后模式比较按整数比。
2. **后端不许比基准更严格。** 第一版对「union 变体名落在 Boolean / Number 主语上」
   返回 `Err`（理由是「说不清就 `Err`」），结果 `run` 印 `other`、`build` 报错——
   又是一次「同一语言两种行为」。§6 的「说不清就 `None`」管的是**实现方的无知**，
   不是**语言层的裁定**：解释器已经裁定「不命中」，后端照做（`scalar_match` 因此是
   总函数，不返回 `Result`）。

#### 同一语义的两处实现缺口（同日已修，记下根因与判据）

两处都是**不报错、能跑、答案错**：

| 程序 | 解释器 | 修之前 C / LLVM |
|---|---|---|
| `let a = 2.0; let b = 2; print(a == b)` | `false` | 都是 `true` |
| `type Action = Attack \| Defend; let n = 0; print(switch n { Attack => "atk" _ => "other" })` | `other` | 都是 `atk` |

1. **`==` / `!=` 落成了原生比较。** 两个后端都是「两个操作数各发一次求值，再拼
   原生比较」：C 的 `==` 让整数操作数按 usual arithmetic conversions 提升成
   `double`，LLVM 侧先 `promote` 到 `double` 再 `fcmp`。判决收到 `ir_to_c::EqFamily`
   + `strict_equality`（两个后端共用），跨族直接落常量 `0` / `1`——但两个操作数
   **仍要求值**（`f() == 2.0` 里的调用有副作用，C 侧写成逗号表达式）。
   族别从**值语义**取（C 的 `slot_kinds`、LLVM 的 `value_kinds`）：`var c = false;
   `c = 5` 之后 `c == 5` 必须仍为 `true`。
2. **`switch` 的整数主语分不出 union。** 根因是**两个后端里 union 与整数同形**
   （`hi_int` / `i64`），`Attack` 被编成枚举 0，`switch 0` 就命中了。判它必须把
   MIR 的类型接进判决点，三件事缺一不可：
   - `lower` 把 union 变体的初值推断成 `Ty::Named("Action")`（否则 `let a = Attack`
     仍是 `Unknown`）。为此 `parser::parse_type_alias` 把别名记进 `UnionType.text`
     ——`lsp::type_alias_name` 早就在读那个字段，只是它一直是 `None`；
   - MIR 的类型要覆盖**形参**与**模块级变量**（`Mir::all_slot_types`）。只查
     `Mir::slot_types` 会把 `fn describe(action: Action)` 判成整数主语，
     `08-switch` / `47-switch-patterns` 当场变空输出；
   - `ScalarSubject` 新增 `Union`：`hi_int` 只说明「整数族」，是不是 union 要看
     MIR。`Integer` 主语上的变体名因此落到 `Never`（以前落到 `Variant`，即按编号比）。

**仍然存在的同类缺口**（本轮未动，记在这里避免重新发现）：

- `switch <Text> { <变体名> => … }`：文本主语上的裸名字模式走 `strcmp`（那是给
  `.get` 一类 DotName 模式用的），于是 `switch "Attack" { Attack => … }` 在 C 侧命中，
  而解释器说「不命中」（`Value::Str ≠ Value::Variant`）。要修得先把「模式文本是
  字面量还是裸名字」这层信息带进 MIR（`Pattern::Constant` 现在两者同形）；
- `==` 的族别只覆盖 `Boolean / Integer / Number / Union / Text`。记录、列表、
  可空、结果聚合仍按后端原生比较（记录 / 列表在语言层是**结构相等**，C 里连比较
  运算符都没有）——那是下一个独立缺口。

## 7. 不做什么

- **不**为 `Result` 造第 8 种聚合去统一字段名。那会动运行时 ABI，
  而 `hi_json_str_result` 的 `text` / `path` / `position` 是给 `e.path` 用的，
  合并要改 7 个打印器与全部消费点；
- **不**把 `Ty` 从 `SigType` 别名改成独立的富类型。0033 早期定的「`SigType` 是规范、
  不造第二套」仍然成立，理由是重载决议与类型推断必须看同一套类型；
- **不**在 P3 之前改 `DateTime` / `Duration` 的调用形态。D9 的做法（文档补一行）
  能解掉手写表，成本远低于改语法。