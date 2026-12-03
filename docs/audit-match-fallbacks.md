# 审计：`match` 的 `_ =>` 兜底里可能吞掉「忘了处理」的地方

> 起因：`a2fdb15` 修的 `encode_stmt_names` 用 `_ => {}` 兜底，漏了 4 个 `Stmt` 变体，
> 导致「`Return` 里的调用点不做名字编码」→ `ir_to_llvm 未知函数 is-odd`。
> 修的时候又发现 `Value` / `Place` / `Pattern` / `ListInit` 也有同样的漏。
>
> **这不是孤例，是模式。** 本文把 `crates/henosis/src/*.rs` 里**所有**对枚举的
> `_ =>` 兜底扫了一遍，逐条判定它是不是「遗漏」，并对**会生成错码**的那几条做了实测。

审计范围：`crates/henosis/src/` 共 32 个 `.rs` 文件。
审计日期：2026-11-28。基线：`4331f3f`（工作树干净，`henosis.exe` 由同一份代码构建）。

---

## §0 结论先行

| 指标 | 数量 |
|---|---|
| `_ =>` 兜底臂总数（带注释/字符串过滤后） | **569** |
| 其中：空操作 `{}` | 75 |
| 其中：默认值 / 静默跳过（`None`、`false`、`return None`、`continue`…） | 150 |
| 其中：构造默认值（`"hi_int"`、`Value::Null`、`%hi_result`…） | 113 |
| 其中：显式报错（`Err(...)` / `panic!`）——**安全** | 102 |
| 其中：`unreachable!()`——**安全**（见 §4） | 6 |
| 其中：其他 | 123 |
| 可判定「确实有变体没被提到」的枚举 match | **213** |
| ├ 其中 `NodeKind`（63 变体，开放集合） | 80 |
| ├ 其中 `TokenKind` | 10 |
| └ 其中其余封闭枚举（`Stmt` / `Value` / `Ty` / `Vty` / `Flow` / `BinOp` / `Place` / `Json` …） | 123 |

**真正会造成错码的不是 213 处，而是其中一条狭窄的组合**：

> **「返回 `Option` / `None` 的查表函数」+「调用侧把 `None` 兜成默认值」= 静默错值。**
>
> 查表函数自己返回 `None` 是**安全**的（它只说「我不知道」）；危险的是调用侧写成
> `unwrap_or("hi_int")` / `_ => false` / `_ => 0`。§2.1 的三条实测缺陷全部是这一形状。

### 最值得立刻修的三处

| # | 位置 | 兜底 | 后果（已实测） | 为什么排第一 |
|---|---|---|---|---|
| 1 | `ir_to_c.rs:3124` `value_is_text` | `_ => false` | **静默算错**：文本比较退化成指针比较，`cat("a","b") == cat("a","b")` 打印 `false`（应为 `true`），而 LLVM 后端打印 `true` | 两个后端**结论相反**，且没有任何报错；`==` 是最常用的运算符 |
| 2 | `ir_to_c.rs:3453` `ctype` + `ir_to_c.rs:3010` `option_ctype` | `_ => "hi_int"` / `_ => "hi_opt_int"` | `fn f() -> String?` 声明成 `hi_int f()`，`f() ?? "x"` 的临时量声明成 `hi_opt_int` → C 编译报错，**报错位置离根因两跳** | 整个 `T?` 特性在 C 后端不可用；两条兜底必须一起改，否则改一条仍然报错 |
| 3 | `ir_to_c.rs:482` `closure_bound_slots` | `_ => {}`（只扫函数体顶层语句） | `if true { let f = (x) => x + 1; print(f(1)) }` 生成 `hi_int f = hi_lam_0;` → C 编译失败；LLVM 后端正常打印 `2` | 与 `a2fdb15` **完全同形**：遍历函数里用兜底把「嵌套块」整类跳过 |

三条的共同点：**C 后端错、LLVM 后端对**。这不是巧合——`ir_to_llvm` 的同类判断
（`undecided_type()`、`map_value_ty()`）都写成「查不到就报错」，而 `ir_to_c` 有三处写的是
「查不到就用默认值」。

---

## §1 方法

### 1.1 怎么扫的

不是 `grep '_ =>'`——那样会混进注释、字符串和 `Option`/`Result` 的匹配。实际扫描器做了三件事：

1. **去噪**：把注释（`//`、`/* */`）、字符串（含 raw string、char literal、生命周期标记）
   原地替换成空格，**保持字节偏移不变**（这样报出的行号仍是原文行号）。
2. **定位 `match` 与它的臂**：从 `match` 关键字向后找配对的 `{`，再在体内按顶层 `=>`
   切分臂；每个臂的 body 若是 `{...}` 就整块跳过，否则跳到顶层逗号。这样嵌套 match、
   闭包、块体都不会把臂切错。
3. **判定「漏了哪些变体」**：把源文件里所有 `enum` 的变体表抽出来；对一个臂里出现
   `Type::Variant` 的 match，取 `Type` 作为枚举名，与变体表求差集。**只有在差集非空时**
   才认为这个兜底「真的没提到某些变体」。
   同名枚举（`Value` 有 `ir::Value` / `value::Value` / `manifest::Value` 三份）按
   「臂里出现的变体名与该定义的命中数最多」择一。

这套扫描抓到的 `encode_*_names` 现状：`lower.rs` 的 `encode_stmt_names` /
`encode_pattern_names` / `encode_place_names` / `encode_value_names` **已无兜底臂**，
是本次审计的标杆（并且 `a2fdb15` 加的那两条注释把「为什么必须显式」写在了原地，值得保留）。

### 1.2 危险度分级（比「形态」更重要的是「角色」）

任务书给了按兜底**形态**的分级（`_ => {}` 最高）。实测下来，**角色**比形态更能预测后果，
所以本文同时标注两者：

| 角色 | 含义 | 兜底的后果 | 例 |
|---|---|---|---|
| **A 主分派** | 每个变体都要产生输出 / 递归遍历 | 漏 = 静默少做一步 | `emit_stmt`、`encode_*_names`、`scan_block_*` |
| **B 过滤器** | 只有少数变体相关，其余**故意**忽略 | 漏 = 覆盖范围偷偷变窄 | `literal_init_ty`、`is_concrete` |
| **C 查表** | 返回 `Option` / `&[]`，「我不知道」 | 本身安全；**调用侧兜底才危险** | `value_ctype`、`field_ctype`、`map_value_ty` |
| **D 开放集合** | `NodeKind`(63) / `TokenKind`(10) / 字符串 | 编译器无法强制穷举 | `match node.kind` |

| 形态 | 危险度 | 备注 |
|---|---|---|
| `_ => {}` | 最高 | 静默跳过；**但 B 类里的 `{}` 是设计**（见 §2.4） |
| `_ => None` / `_ => false` / `_ => 0` / `_ => "hi_int"` | 高 | 兜成默认值；在 C 类里只有调用侧写错才出事 |
| `_ => format!("...{x:?}")` | 中 | 可能生成非法代码，但通常很快暴露 |
| `_ => Err(...)` | 低 | 会响 |
| `_ => unreachable!()` | 低 | 会响（且 §4 逐条核过前提） |

### 1.3 怎么验的（探针规范）

本文所有「已验证」都来自**真跑**，不是读代码推断。探针放在
`target/audit-probes/`（已删），每条都用同一套四组合跑：

~~~powershell
# 新路径（默认）：MIR → ir_to_c → C
.\target\debug\henosis.exe build target\audit-probes\p.henosis --out=target\audit-probes\p.exe
# 新路径：MIR → ir_to_llvm → LLVM IR
.\target\debug\henosis.exe build target\audit-probes\p.henosis --emit-llvm=target\audit-probes\p.ll --out=target\audit-probes\pllvm.exe
# 旧路径（AST 直译）——**已失效**：`fbb2e99` 删除了 cbackend.rs / llvm.rs，
# HENOSIS_C_DIRECT / HENOSIS_LLVM_DIRECT 开关一并移除，下面两行只是当时的命令
# $env:HENOSIS_C_DIRECT=1    # 或 HENOSIS_LLVM_DIRECT=1
~~~

**为什么两个后端都要跑**：本次三条缺陷全部表现为「C 错 / LLVM 对」。
只跑一个后端时，它们分别表现为「静默错值」和「C 编译报错」，很容易被各自归因成别的问题
（这正是 `docs/engineering-notes.md` 里「报错位置 ≠ 根因位置」的又一次复发）。

---

## §2 清单

图例：
`✅ 已验证会出问题`（探针见 §5）· `✅ 已验证安全` · `⚠️ 未验证（仅代码判断）` · `🔒 unreachable 安全`
「漏掉的变体」只列**该兜底真的会接住**的那些，不是全量差集。

### §2.1 A 类主分派 + C 类查表的调用侧兜底（会生成错码，按危险度排序）

| # | 位置 | 兜底 | 覆盖枚举 / 漏掉的变体 | 危险度 | 验证 |
|---|---|---|---|---|---|
| 1 | `ir_to_c.rs:3124` `value_is_text` | `_ => false` | `ir::Value` 16 个变体：`Call` / `If` / `Match` / `Field` / `Index` / `Load(非槽)` / `Tuple` / `Closure` / `Sequence` / `Comptime` / `Quote` / `VariantValue` … | **极高**（`==` 静默错值） | ✅ 会出问题（p14b：`false` vs LLVM `true`；p20：记录文本字段比较 `false` vs `true`） |
| 2 | `ir_to_c.rs:3453` `ctype` | `_ => "hi_int"` | `Ty::Nullable` / `Ty::Generic` / `Ty::Unknown` | **高**（`T?` 全体系失效） | ✅ 会出问题（p15 / p16：`fn f() -> String?` 生成 `hi_int f()`） |
| 3 | `ir_to_c.rs:3010` `option_ctype` | `_ => "hi_opt_int"` | `Value` 除「内建调用」外全部；`??` 左侧是用户函数 / 字段 / 槽时一律 `hi_opt_int` | **高**（与 #2 串联） | ✅ 会出问题（p15 / p16：`hi_opt_int hi_t1 = maybe(1)`） |
| 4 | `ir_to_c.rs:482` `closure_bound_slots` | `_ => {}` | `Stmt` 11 变体；**实际后果是「只扫函数体顶层语句」**，`If` / `While` / `Block` / `For` / `Partition` / `Switch` 里的闭包绑定全部漏登记 | **高**（闭包落在嵌套块里 → 槽类型退化成 `hi_int`） | ✅ 会出问题（p19：`hi_int f = hi_lam_0;`；LLVM 后端打印 `2`） |
| 5 | `ir_to_c.rs:2440` `value_ctype` | `_ => "hi_int"` | `Value` 14 变体：`Index` / `List` / `Map` / `Tuple` / `Closure` / `If` / `Match` / `Quote` / `Interpolate` / `Comptime` / `Sequence` / `Load(Field)` … | 中高（打印器 / 临时量类型选错） | ⚠️ 未验证（p18 `print(xs[0])` 在更早的打印分派就 `Err` 了，走不到这里；要构造它必须让非字面量值先被接受） |
| 6 | `ir_to_c.rs:3384` `emit_place` 的 `Place::Field` 基座类型 | `_ => None` | `Place::Index` / `Field` / `Deref` 作基座时 `base_ty` 为 `None` → `name == "length"` 的 `.len` 映射**跳过** | 中（一旦可达就生成 `x.length`，C 侧没有这个字段） | ✅ 已验证**当前不可达**：`record Bag { items: List<Integer> }` 一出现就被 `记录字段 items 的类型 hi_ilist 还不能打印` 挡住（p1a/p1d/p1e 三种写法同样失败）。**记录字段能打印的那天，这条立刻变成静默错码** |
| 7 | `ir_to_c.rs:1571` `Value::Sequence` 前导 `Decl` 的类型推断 | `_ => "hi_result"` | `Value` 除 4 种字面量 / `List` / `Map` 外全部（含 `Call`） | 中（宏展开 / `?` 临时槽之外的前导声明会被写成 `hi_result`） | ⚠️ 未验证（需要 `?`/宏展开产生非字面量前导 `Decl`；`emit_stmt` 会接住但 `Mir::default()` 里没有槽名） |
| 8 | `ir_to_c.rs:2196` 打印分派 | `_ => return Err("尚未支持打印该表达式")` | `Value` 11 变体 | 无（会响） | ✅ 已验证安全（p18 即此路） |
| 9 | `ir_to_c.rs:3224` 插值分派 | `_ => Err("插值里尚未支持该表达式")` | `Value` 16 变体 | 无 | ✅ 已验证安全（p14 的插值文本路径会响） |
| 10 | `ir_to_c.rs:3442` `Ty::List(inner)` 的内层 | `_ => "hi_ilist"` | `Ty` 除 `Text` 外全部 | 低（B 类：`List<List<..>>` 表示层根本不支持） | ⚠️ 未验证（嵌套列表在下降阶段就报错） |
| 11 | `ir_to_llvm.rs:6144` `ir_type_of` | `_ => "i64"` | `Ty::Nullable` / `Named` / `Generic` / `Unknown`（`Named` 通常先被 `named_types` 截走） | 中（是 `ir_to_c::ctype` 的 LLVM 双胞胎） | ✅ 已验证**目前不会静默**：`T?` 在更早处响（p15 `不支持的类型转换 i8* -> i64`，p16 `尚未支持的值：Literal(Null)`）。**nullable 一旦落地，这条就是静默 `i64`** |
| 12 | `ir_to_llvm.rs:2762` / `2812` / `2824` `format!` / 谓词查表 | `unreachable!()` | `BinOp` 13 / 12 / 12 变体 | 低（🔒 §4） | ✅ 已验证安全（p13 覆盖 `>` / `==` / `/`；p9 覆盖 `+`） |
| 13 | `ir_to_llvm.rs:4130` `map_value_ty` / `4138` | `_ => None` | `Ty` / `Value` 大部分变体 | 低（C 类，调用侧报错） | ✅ 已验证安全（p13：`Literal(Null)` 明确报错） |
| 14 | `ir_to_llvm.rs:6182` `map_literal_value_ty` | `_ => None` | `Value` 17 变体 | 低（同上，注释已声明「宁可报错」） | ✅ 已验证安全（p3 同类：`ir_to_c 尚未支持该 Map 值形态`） |
| 15 | `ir_to_llvm.rs:6088` `scan_block_for_closures` | `_ => {}` | `Stmt` 6 变体：`Expr` / `Return` / `PropagateIfErr` / `Break` / `Continue` /… | **低**（这 6 个变体都不含 `Decl`，不可能漏登记闭包绑定） | ✅ 已验证安全（逐变体核对：`Decl` / `Assign` / `If` / `While` / `Block` / `For` / `Partition` / `Switch` 全在） |
| 16 | `ir_to_llvm.rs:6227` `scan_block_for_map_values` | `_ => {}` | `Stmt` 6 变体：`Decl` / `Assign` / `Expr` / `Return` / `PropagateIfErr` / `Break` / `Continue` | 低（漏扫不会静默印错：`map_value_ty` 查不到就报错，注释已声明） | ✅ 已验证安全（p13 的 map 打印走的是「报错」而非「印错」） |
| 17 | `ir_to_llvm.rs:6303` `result_aggregate_of_ty` | `_ => "%hi_result"` | `Ty` 除 `Text` / `Num` / `Named(DateTime·Regex·Json)` / `List<Text>` 外全部 | 中（`Result<Record, …>` 会落成通用聚合） | ⚠️ 未验证 |
| 18 | `ir.rs:826`（**测试内**） | `unreachable!()` | `Stmt` 12 变体 | 无（🔒 §4） | ✅ 已验证安全（`#[cfg(test)]`，受构造约束） |
| 19 | `ir_to_c.rs:2129` / `2153` / `2193`（打印器选择） | `_ => "hi_print_int"` | 打印器选择的三处兜底：值的 C 类型不在 {`const char*`, `hi_float`, `int`} 里就按 int 印 | 中（印错值；但不是崩溃） | ✅ 已验证**当前不静默**：`print(a.name)` / `print(q.ok)` 在更早的打印分派直接报 `插值里尚未支持该表达式` / `尚未支持打印该表达式`（p21 / p22） |
| 20 | `ir_to_c.rs:3172`（插值追加函数选择） | `_ => "hi_fmt_int"` | 段值的 C 类型不认识就按整数追加 | 中（插值里把文本印成数字，静默） | ✅ 已验证**当前不静默**（p21 / p22：插值里的字段值先被 `插值里尚未支持该表达式` 挡住） |
| 21 | `ir_to_c.rs:2501` `result_payload_ctype` / `2529` `payload_field` | `_ => "hi_int"` | `Result` 容器类型 / 模式形态不认识时载荷当 `hi_int` | 中（`switch` 分支载荷类型错） | ⚠️ 未验证（需要 `Result<记录, …>` 一类当前还降不下去的形态） |

### §2.2 检查器（`check.rs`）：漏报，不会生成错码

`check.rs` 有 44 个兜底臂、28 处命中枚举。它们的后果**全部是「少报一条诊断」**，
不是「生成错码」——因为真正生成代码的是 `ir_to_*`，检查器只是闸门。按危险度：

| 位置 | 兜底 | 覆盖枚举 · 漏掉的变体 | 判定 |
|---|---|---|---|
| `check.rs:2292`（`?` 传播） | `_ => {}` | `(pattern, value)` 元组 | ✅ 安全（不是枚举分派） |
| `check.rs:494` / `507`（`?` 传播的返回类型） | `_ => {}` / `_ => Err` | `Ty`：非 `Result` / 非 `Nullable` / 非 `Unknown` 之外无检查需求 | ✅ 安全（`Result` / `Nullable` / `Unknown` 都已显式；余下类型的 `?` 语义就是「不合法以外无约束」） |
| `check.rs:873` `is_concrete` | `_ => true` | `Vty` 标量 6 个 | ✅ 安全（标量天然 concrete） |
| `check.rs:1309`（`??` 的返回类型） | `_ => right` | `Vty` 11 变体：左侧**非可空**时应取左，实际取右 | ⚠️ 低危（只影响推断精度：`let x = 5 ?? "s"` 推断成 `Text`） |
| `check.rs:337` `infer_bindings` | `_ => None` | `Vty` 11 变体（只要 `Named`） | ✅ 安全（B 类过滤器，注释已写明） |
| `check.rs:1452` / `1475` / `1486` / `1582` / `1793` / `1909` / `1911` / `1935` / `1946` | `_ => None` / `_ => Vty::Unknown` | `Vty` 多数变体 | ⚠️ 低危（内建签名推导「推不出就不推」，会导致**漏报**而非误报） |
| `check.rs:100` / `242` / `1161` / `2101` / `2217` / `2420` | `_ => {}` | `NodeKind` | ⚠️ 低危（D 类开放集合：检查器只覆盖已知语法；新增语法若忘同步**不会报错**——这正是 AGENTS.md「语法变更必须同步 Linter」那条规则的执行风险） |

### §2.3 解释器（`eval.rs`）：只在 comptime / `test` 路径可达

`eval.rs` 有 132 个兜底臂（全仓最多），因为它是「内建方法逐个实现 + 类型检查逐个断言」的
大分派。命中封闭枚举的 47 处，按后果分：

| 位置 | 兜底 | 覆盖枚举 · 漏掉的变体 | 判定 |
|---|---|---|---|
| `eval.rs:1457`（`switch` 语句的臂结果） | `_ => Ok(Value::Unit)` | `Flow::Break` / `Flow::Continue` | ⚠️ **中危，未验证**：`break` 在 `switch` 臂里会**静默丢掉**而不是跳出外层循环。但 `comptime` 的前导语句不接受 `Decl`（p5 实测：`comptime 的前导语句里出现了意外形态`），构造不出「循环里有变量 + switch 里 break」的 comptime 程序；普通路径的 `switch` 走 `ir_to_*`，不经过这里（p9 实测 `101` 正确） |
| `eval.rs:2035`（表达式位置 `if`） | `_ => Value::Unit` | `Flow::Break` / `Continue` | ⚠️ 同上（同一形状，同样难构造） |
| `eval.rs:1620`（`while` 体结果） | `_ => {}` | `Flow::Value` / `Continue` | ✅ 安全（`Value` 与 `Continue` 在 `while` 里的正确语义都是「继续下一轮」） |
| `eval.rs:2971` / `2979` / `3796` / `3822` / `3928` / `4382` | `_ => 0` | 时间值的字段读取 | ⚠️ 中危未验证：字段名不匹配时**静默当 0**（时间计算错值）。这些分支的 `Value::Record` 由内建自己构造，字段名固定 |
| `eval.rs:3212` / `3218` / `4972` / `4928` 等 | `_ => None` | `Value` 17-20 变体 | ✅ 安全（C 类查表；调用侧 `?` / `ok_or` 报错） |
| `eval.rs:3257`…`3288` / `3468` / `3980` / `4473`…`4501` | `_ => return Err(...)` | `Value` | ✅ 安全（会响） |
| `eval.rs:2104` | `_ => Value::Int(0)` | `Value` 19 变体 | ⚠️ 低危未验证（索引 / 位置取默认 0，需要构造错位类型才触发） |

### §2.4 已验证安全的过滤器（B 类）——不用再查第二遍

这一组看起来像「漏了」，实测/逐变体核对后确认**是设计**：

| 位置 | 兜底 | 为什么安全 |
|---|---|---|
| `lower.rs:2717`（槽类型第二遍） | `_ => continue` | 只有 `Decl` / `Assign(Place::Slot)` 带初值；其余变体没有「初值」这个概念 |
| `lower.rs:2762` `declared_container_ty` | `_ => None` | 只认 `Map` / `List`；`None` = 「不登记」而不是「登记成默认」 |
| `lower.rs:2774` `fully_known` | `_ => true` | 只把 `Unknown` 判假、容器递归；`Named` / `Generic` 无内层，判真正确 |
| `lower.rs:2834` `literal_init_ty` | `_ => None` | 注释即契约：`None` = 「形态里没有信息」，调用侧保留注解 |
| `lower.rs:3620` / `3706` / `4211` | `_ => None` | **`#[cfg(test)]` 里的断言辅助**，不参与产物生成 |
| `value.rs:54` / `62` / `107` / `115` | `_ => None` | 运行时值的访问器（`as_list` / `as_json` / `truthy`）：`None` 是「不是这个类型」的正确答案 |
| `json.rs:19` / `26` / `33` / `602` / `634` | `_ => None` | 同上（`as_int` / `as_num` / `as_str` / 字段读取） |
| `json.rs:44` `as_arr` | `_ => &[]` | ⚠️ **这一条不是 `None` 而是空切片**：调用方无法区分「空数组」与「不是数组」。目前调用点都先 `as_num`/`is_obj` 判过；若将来有人直接 `as_arr()` 取 Obj，会静默得到空表。**建议改成 `Option<&[Json]>`** |
| `net.rs:42` / `49` / `56` / `254` / `646` / `649` / `900`… `1169`（19 处） | `_ => None` / `_ => Err(...)` | 请求字段解析：类型不对一律走「报错 / 用默认值 + 报错」，p3 实测同类问题会明确报错 |
| `time.rs:715` / `722` / `732` | `_ => None` | 时间字段读取，调用侧 `?` |
| `log.rs:91` / `117` / `140` / `147` / `157` | `_ => Vec::new()` / `Value::Null` / `String::new()` | 日志字段可选，缺省即空 |
| `process.rs:13` / `63` / `fs.rs:17` | `_ => None` / `_ => 0` | 进程 / 文件结果的取值器 |

### §2.5 旧路径（`cbackend.rs` / `llvm.rs`）：先诊断，不修

> **状态（2026-12-04 补注）：本节已整节失效。** `cbackend.rs` 与 `llvm.rs` 已在 `fbb2e99`
> **整体删除**（连同 `tests/cbackend.rs` / `tests/llvm.rs`），下面所有 `cbackend.rs:NNNN` /
> `llvm.rs:NNNN` 行号指向的都是**不存在的文件**，只作为当时诊断过程的记录。
> 现行替代物：`ir_to_c.rs` / `ir_to_llvm.rs`；同类兜底审计请看 §2.1（那两张表才是现役的），
> 判据测试是 `tests/ir_path_parity.rs` / `tests/ir_to_llvm_coverage.rs` / `tests/native_parity.rs`。
> **不要按本节的行号去改任何东西——那些文件已经没了。**

| 结论 | 依据 |
|---|---|
| 两个 `emit_stmt` **本身没有兜底臂** | 扫描 + 逐行核对：`cbackend.rs:2448-2560`、`llvm.rs:5511-5623` 区间内 `_ =>` 数量为 **0**；`llvm.rs::emit_value`、`emit_place_read`、`emit_place_address` 同样是 0 |
| 旧路径的 137 处兜底里，`{}` / `None` 几乎全是**登记表 / 取节点**的查询 | 抽查 `cbackend.rs:1146`（结果形态登记）、`llvm.rs:3493`（内建返回类型查表）、`llvm.rs:4394`（类型登记，注释「整数是默认情形」）、`llvm.rs:5054`（结果槽分类）——都是「不认识就不登记」，不生成代码 |
| 旧路径的分派靠 `node.kind`（`NodeKind` 63 变体） | 所以它**不可能**用穷举 match 保证覆盖率；它的问题是「新语法没被接住」，表现为 `Err`/无输出，而不是类型映射兜底 |
| 真正的同类风险 | 旧路径里若有 `_ => format!("hi_int")` 一类的默认值，就与 §2.1 的 #2 同形。抽查 `cbackend.rs:3900`（`subject_ty.as_str()` 12 臂 + `_`）、`cbackend.rs:6534`、`cbackend.rs:6708` 均为**字符串键查表**，默认值是「别的类型名」，暂未见生成非法代码 |

**建议**：旧路径既然要删，就不要按本文表格逐条修；只需在删除前确认「旧路径的默认值不会
掩盖新路径的缺陷」——目前 `native_parity` 是双开关跑的，这一点已有保障。

### §2.6 编辑器侧（`completion.rs` / `lsp.rs` / `semantic.rs` / `fmt.rs` / `parser.rs`）

共 80 + 10 处 `NodeKind` / `TokenKind` 兜底，形态几乎全是 `_ => {}` / `_ => None`。
它们的后果是**功能缺失（少了高亮 / 补全 / 诊断）而非错码**，且 `NodeKind` 是开放集合，
无法用穷举强制。风险点只有一个：

> **新增语法时，这 90 处的兜底会让「忘同步」变得完全无声。** AGENTS.md 把「语法变更必须
> 同步 LSP/补全/Linter/Formatter」写成硬规则，恰恰是因为没有任何编译期机制能兜住它。

---

## §3 修复建议（按性价比排序）

### P0：三条已实测的错码

1. **`value_is_text`（`ir_to_c.rs:3124`）**：`_ => false` 改成从**类型**判断，而不是从值形态。
   现在它只认 `Literal(Text)` / `Interpolate` / `Load(Slot)`；`Call` / `Field` / `If` / `Index`
   全部落到 `false`。最小修法：加 `Value::Call{callee: Function{name}} => function_return(name) == "const char*"`、
   `Value::Field(place) => field_ctype(place) == "const char*"`，并对剩余变体返回
   `Err` 或回退到 `value_ctype(...) == "const char*"`。
   **验收**：p14b / p20 在 C 路径上必须与 LLVM 路径同结果（`true`）。

2. **`ctype`（`ir_to_c.rs:3453`）+ `option_ctype`（`3010`）**：把 `Ty::Nullable(inner)` 映射到
   `hi_opt_int` / `hi_opt_str`（运行时已有这两种聚合，见 `cbackend_runtime.c:1067` / `1525`），
   并把 `option_ctype` 改成走同一个类型映射（`ctype(ty)`）而不是「内建名白名单 + `hi_opt_int`」。
   **注意**：这两条必须一起改——只改 `ctype`，`??` 的临时量仍然声明成 `hi_opt_int`，
   p16 报的仍是同一个 C 错误。
   **验收**：p15 / p16 在 C 路径上通过并输出 `hi` / `7`。

3. **`closure_bound_slots`（`ir_to_c.rs:482`)**：改成与 `ir_to_llvm::scan_block_for_closures`
   同形的**递归**版本（`If` / `While` / `Block` / `For` / `Partition` / `Switch` 进入子块），
   并把 `_ => {}` 换成显式列出「这 4 个变体不含 Decl」。
   **验收**：p19 在 C 路径上打印 `2`。

### P1：把「查表 + 调用侧兜底」这条管子堵上

把下列调用侧兜底改成**报错**，而不是默认值（每一处都在 §2.1 有行号）：

- `value_ctype` 的 `_ => "hi_int"`（2440）——它的兄弟 `field_ctype` 已经返回 `Option`，说明
  「不知道」是可表达的；兜成 `hi_int` 只是把问题推到 C 编译器。
- `infer_value_ctype` 的 `_ => None`（3111）**是对的**，但它有两个兄弟写了默认值
  （`option_ctype`、`ctype`），这种不对称本身就是信号：**同一个文件里，同一类函数有的返回
  `Option`、有的返回默认值，那么默认值那几个就是漏洞。**
- `ir_type_of` 的 `_ => "i64"`（`ir_to_llvm.rs:6144`）：在 nullable 落地前改成 `unreachable`
  更安全——现在它掩盖了 `Ty::Nullable` 未被表示的事实。

建议加一条**可执行的护栏**：在 `ir_to_c` / `ir_to_llvm` 里禁止 `_ => "hi_*"` 形态的字符串默认值
（可以用 `grep -n '_ => "hi_' src/ir_to_c.rs` 当 CI 检查，目前 **12 处**，其中 6 处是打印器 / 插值器选择、3 处是类型映射、1 处是前导 `Decl`、2 处是 `Result` 载荷）。

### P2：A 类分派全面改穷举

`encode_*_names`（`lower.rs:2449-2649`）现在是标杆。同一层里还剩 4 个 A 类没穷举：

| 位置 | 建议 |
|---|---|
| `ir_to_llvm.rs:6088` / `6227` | 已经是「全变体正确」的兜底，补上显式 `Stmt::Expr(_) \| Stmt::Return{..} \| … => {}`，让下次新增变体时编译器报警 |
| `ir_to_c.rs:482` | 见 P0-3 |
| `eval.rs:1457` / `2035` | `Flow::Break \| Flow::Continue` 要么显式处理（真跳转），要么 `unreachable!` 并在 `comptime` 入口拒绝 `break`；现在的 `_ => Ok(Value::Unit)` 是「静默当没发生」 |

**通用做法**：对封闭枚举，**删掉 `_ =>` 让编译器报错**，`cargo check` 会一次性列出所有
未处理变体——`a2fdb15` 就是这么找齐 4 个 `Stmt` 变体的。对 `NodeKind` 这类开放集合做不到，
退而求其次：把 `_ => {}` 换成 `_ => Err(unsupported(node))`（`lower.rs:381` / `1987` /
`3237` 已经是这个写法，应作为其余 80 处的模板）。

### P3：编辑器侧（`NodeKind` / `TokenKind`）

不建议逐条改。建议在 `parser.rs::NodeKind` 上加一条**测试**：遍历 `NodeKind` 的全部 63 个
变体名（`as_str()` 的返回集合），断言 `completion.rs` / `lint.rs` / `semantic.rs` 里
`is_expression_kind` 一类的「集合函数」要么收它、要么显式拒绝。这是把「忘同步」变成红灯的
唯一办法。

---

## §4 `unreachable!()` / 已验证安全清单（避免下次重查）

全仓 6 处 `unreachable!()`（**2026-12-04 补注：其中 `llvm.rs:10320` 那一处已随文件删除，现存 5 处；
计数口径是当时的 HEAD**）：

| 位置 | 上下文 | 为什么安全 |
|---|---|---|
| `ir_to_llvm.rs:2762` | `BinOp::Add..Mod` 臂内部再 `match op` | 外层 `match op` 的臂就是 `Add \| Sub \| Mul \| Div \| Mod`，进入这里时 `op` 只可能是这 5 个；`Mod` 已显式，兜底不可达 |
| `ir_to_llvm.rs:2812` | 比较臂内部 `match op` 取整数谓词 | 外层臂是 `Eq \| Ne \| Lt \| Le \| Gt \| Ge`，6 个全显式子臂 |
| `ir_to_llvm.rs:2824` | 同一臂内取浮点谓词 | 同上 |
| `ir_to_llvm.rs:2768` | `format!("f{symbol}")`（**不是** `unreachable`，但同族） | 只在 `is_float` 且 `op != Mod` 时取，浮点指令名恒为 `f + symbol` |
| `ir.rs:826` | `#[cfg(test)]` 里 `match stmt` 断言 `Partition` 的绑定 | 测试自己构造的是 `Stmt::Partition` |
| ~~`llvm.rs:10320`~~ / `net.rs:775` | 旧路径 / URL 解析的「已判过」分支 | 前置 `if` 已排除其余情形。**`llvm.rs` 已随 `fbb2e99` 删除**，该行只剩历史记录；`net.rs:775` 仍有效 |

**一条经验**：`unreachable!()` 在**同一函数的紧邻外层 `match` 已限制变体集合**时是安全的；
一旦中间隔了一次函数调用或一次 `let` 赋值，就不再安全（本次 6 处全部属于前者）。

---

## §5 实测记录（探针与输出）

探针源码在 `target/audit-probes/*.henosis`（审计完已删）。逐条：

| 探针 | 程序要点 | C 路径（`ir_to_c`） | LLVM 路径（`ir_to_llvm`） |
|---|---|---|---|
| **p14b** | `fn cat(a,b)->String { "{a}{b}" }`；`cat("a","b") == cat("a","b")` | 生成 `int same = (cat("a","b") == cat("a","b"));` → **打印 `false`** | 打印 `true` |
| **p14b(3)** | 同上，再比 `cat("a","b") == "ab"` | **`false`** | `true` |
| **p20** | `record P{name:String}`，两次 `mk("x")` 造出两个记录，比 `a.name == b.name` | **`false`** | `true` |
| p16 | `fn maybe(g:Boolean) -> Integer?`；`maybe(true) ?? 0` | C 编译失败：`initializing 'hi_opt_int' with an expression of incompatible type 'hi_int'` | LLVM 报 `尚未支持的值：Literal(Null)`（响） |
| p15 | `fn maybe(g:Boolean) -> String?` | C 编译失败：`return "hi"` 到 `hi_int` 返回值 / `hi_opt_int` 初始化 | LLVM 报 `不支持的类型转换：i8* -> i64`（响） |
| **p19** | `if true { let f = (x:Integer) => x + 1; print(f(1)) }` | 生成 `hi_int f = hi_lam_0;` → **C 编译失败** | 打印 `2` |
| p9 | `while` 里 `switch i { 2 => break }`，累加 | 打印 `101`（正确） | — |
| p6 | `is-even` / `is-odd` 互递归（`a2fdb15` 的原案） | 打印 `true` | 打印 `true` |
| p1a/p1d/p1e | `record Bag { items: List<Integer> }` 的 `b.items.length` / `b.items[1]` | 全部报 `记录字段 items 的类型 hi_ilist 还不能打印`（与 `.length` 无关） | — |
| p3 | `print({ "a": make(1) })`（Map 值不是字面量） | 报 `ir_to_c 尚未支持该 Map 值形态`（响） | — |
| p18 | `print(xs[0])`（`List<Text>`） | 报 `ir_to_c 尚未支持打印该表达式`（响） | — |
| p5 | `comptime { let total = 0 … }` | 报 `comptime 的前导语句里出现了意外形态` | — |
| p13 | 混合：`while`+`switch`+比较+`Map` 打印 | 通过并输出 | 报 `尚未支持的值：Literal(Null)` |
| p21 | `record P{name:String}`；`print("{a.name}")` / `print(a.name)` | 报 `插值里尚未支持该表达式`（响） | — |
| p22 | `record Q{ok:Boolean}`；`print(q.ok)` / `print("{q.ok}")` | 报 `插值里尚未支持该表达式`（响） | — |

**p14b / p20 / p19 是本文三条 P0 的直接证据**，也都说明「只跑一个后端」会误判：
C 路径上是「C 编译失败 / 静默错值」，LLVM 路径上是「正确结果」。

---

## §6 已知未覆盖

1. **`Stmt` / `Value` 之外的枚举**：`NodeKind`（80 处）只做了抽样阅读，没有逐条构造探针。
   它需要 63 个语法构造各写一个程序，成本高于收益——结论已收敛为「D 类开放集合，
   用显式 `Err` 兜底而不是靠穷举」。
2. **`_ if ...` 守卫形式的兜底**（如 `lower.rs:1293` `_ if Self::is_expression_kind(node)`）
   未被单独统计；这类兜底后面紧跟一个非守卫的 `_`，语义上是「守卫失败就落到下一条」，
   与本文讨论的「吞掉变体」不是同一问题。
3. **`other => ...` 形式的 catch-all**（不是 `_`）：例如 `ir_to_c.rs:1582`
   `other => self.emit_stmt(other, &Mir::default())?`、`1594` / `cst.rs` 若干处。
   它们**与 `_ =>` 同源同险**，但本文的扫描口径只取 `_`。建议下一轮把
   `grep -nE '^\s+[a-z_]+ => ' src/*.rs` 也纳入（数量约 40 处）。
4. **`eval.rs` 的 132 处兜底**只审了命中封闭枚举的 47 处；其余是字符串键 / `Option` 匹配，
   按 §1.2 的 B/C 类处理。
5. **旧路径（`cbackend.rs` / `llvm.rs`）**按要求只做诊断，未逐条构造探针（其 `emit_*` 主分派无兜底臂，
   风险集中在「其他 137 处」的查询/登记，且该路径即将删除）。
   **（2026-12-04 补注：两个文件已随 `fbb2e99` 删除，这条「未做」的遗留项也就不需要再补了。）**

---

## 附：重跑本次扫描

~~~powershell
# 1. 兜底臂总量与形态分布
Select-String -Path crates\henosis\src\*.rs -Pattern '^\s+_\s*(\|.*)?=>' |
  Group-Object { ($_.Line -split '=>')[1].Trim() } | Sort-Object Count -Descending | Select -First 20

# 2. 危险形态：默认值兜底（P1 的护栏）
Select-String -Path crates\henosis\src\ir_to_c.rs -Pattern '_ => "hi_'      # 12 处
Select-String -Path crates\henosis\src\ir_to_llvm.rs -Pattern '_ => "i64"'   # 1 处

# 3. 探针（用后即删）
.\target\debug\henosis.exe build target\audit-probes\p14b.henosis --out=target\audit-probes\p14b.exe
~~~

（本文 §1.1 的枚举差集扫描是一次性的 TypeScript 脚本，未入库；如需长期化，建议做成
`crates/henosis/tests/match_fallbacks.rs`，白名单 + 计数基线——与
`docs/engineering-notes.md` 第二节「兜底必须配计数」同一条方法论。）