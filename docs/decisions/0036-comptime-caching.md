# 0036 — `comptime` 的缓存语义：键是什么、活多久、三个后端怎么放槽

> 状态：**提议**（2026-11-28）。本文不改变任何已实现行为，只做两件事：
> ① 把**解释器实测出来的语义**定成契约（解释器是唯一权威，不拿 C 与 LLVM 互相比对）；
> ② 给出解释器 / `ir_to_c` / `ir_to_llvm` 三处缓存槽的实现口径。
> 前置：[0026](0026-metaprogramming-stage-one.md)（阶段一）、[0033](0033-ir.md)（IR）。
> 相关开放问题：`SYN-24`（`docs/open-questions.md`）。

> **历史注记（2026-12-04 补注）**：本文写于 2026-11-28。文中所有 `cbackend.rs:NNNN` / `llvm.rs:NNNN`
> 行号引用已在 `fbb2e99` **失效**——两个旧 L1 直译后端整体删除（`tests/cbackend.rs` / `tests/llvm.rs`
> 同批删除），现行实现是 `lower.rs` → `ir.rs` → `ir_to_c.rs` / `ir_to_llvm.rs`。
> 凡以「照搬 `llvm.rs:8005-8036`」形式给出的**可执行指令**，下方已就地换成 2026-12-04 现查的现行位置；
> 历史判断（当时 MIR 路径没有 `Value::Comptime`）不改，只补状态。

## 0. 一句话

`comptime` 的缓存单位是**一个源码位置**，不是「一次函数调用」也不是「一次循环迭代」；
生命周期是**一次程序运行**（一个解释器实例、一次 `run` / `run_modules` / 单个 `test` 块）；
首次执行到该位置时求值一次，之后**跨循环、跨函数调用、跨递归**都复用那个值；
**缓存键不含实参、不含调用上下文**。

## 1. 实测：解释器的真实语义

### 1.1 测量条件

| 项 | 值 |
|---|---|
| 仓库 HEAD | `2c5ab31`（docs: 精确化 L1 退役边界） |
| 被测二进制 | `target/debug/henosis.exe`，2026-11-27 23:43 构建 |
| 源码新鲜度 | `eval.rs` 2026-11-27 13:43、`cbackend.rs` 22:37、`ir_to_c.rs` / `ir_to_llvm.rs` 均早于二进制 → 二进制反映 HEAD |
| 探针位置 | `target/probe/`、`target/probe-comptime/`（**已随本文删除**，源码见各节代码块） |
| 运行方式 | `henosis run`（解释器）、`henosis build --out=…`（C 直译）、`build --emit-llvm=…`（LLVM 直译）、`build + HENOSIS_LLVM_VIA_IR=1`（MIR LLVM 路径） |

### 1.2 代码里的三行事实

| 事实 | 位置 |
|---|---|
| 缓存是解释器实例上的一个字段：`comptime_cache: HashMap<usize, Value>` | `crates/henosis/src/eval.rs:182` |
| 键是 `node.start`，而 `node.start` 是 **token 下标**（不是字节偏移） | `eval.rs:1242`、`eval.rs:1259`；`Node` 由 `parser.rs:257-258` 用 `self.pos` 赋值；`eval.rs:1038` 的注释明写「start 是 token 下标」；`lower.rs:2675` 同口径 |
| 缓存从不被清空 | `eval.rs` 里 `comptime_cache` 只出现 4 次：字段、`new` 初始化、`get`、`insert` |

由此，**生命周期 = 一个 `Interp` 实例**：`run` 一个 `Interp`（`eval.rs:530`）、`run_modules` 一个 `Interp` 跨全部单元（`eval.rs:492`）、`run_tests_units` **一个 `Interp` 跨文件里全部 `test` 块**（`eval.rs:370`，每个块只重置 `scopes` / `early_return` / `out`，见 `eval.rs:396-398`）。

### 1.3 四个问题的实测答案

#### 问题 1：全局 `comptime` 与函数内 `comptime` 各执行几次？

**都是 1 次。** 循环里、函数多次调用里、递归里都一样。

```henosis
// p1-global-loop
var n = 0
for i in 0..3 {
    let v = comptime { n = n + 1 }
    print(v)
}
print(n)
```

```text
解释器: 1 / 1 / 1 / 1        （三行是循环里打印的 v，最后一行是 n）
C 直译: 1 / 1 / 1 / 1
LLVM 直译: 1 / 1 / 1 / 1
```

```henosis
// p2-fn-calls：同一节点被调用 3 次
var runs = 0
fn f() -> Integer {
    let v = comptime { runs = runs + 1 }
    v
}
print(f())
print(f())
print(f())
print(runs)
```

```text
解释器: 1 / 1 / 1 / 1
C 直译: 1 / 1 / 1 / 1
```

```henosis
// p6-recursion：递归 5 层
var runs = 0
fn fact(n: Integer) -> Integer {
    let marker = comptime { runs = runs + 1 }
    if n <= 1 { 1 } else { n * fact(n - 1) }
}
print(fact(5))
print(runs)
```

```text
解释器: 120 / 1
C 直译: 120 / 1
LLVM 直译: 120 / 1
```

**结论**：缓存不是「每次进入外层函数就重来」，是**整个进程内的这一次运行**。

#### 问题 2：有副作用的 `comptime { runs = runs + 1 }`，`runs` 最终是几？

**1。** 见上面 p1 / p2 / p6 的最后一列。块内副作用只发生一次，与 0026 的表述一致；
`comptime` 不是常量折叠（值不是编译期字面量），它是一个**带副作用的、只执行一次的缓存槽**。

#### 问题 3：同一个 `comptime` 表达式出现在两个位置，会不会共享缓存？

**不会——只要两个位置是两处源码书写。** 但如果「两个位置」来自**同一次宏展开的复制**，
解释器**会**共享（见 1.4-c，三路不一致）。

```henosis
// p3-two-sites
var runs = 0
let a = comptime { runs = runs + 1 }
let b = comptime { runs = runs + 1 }
print(a)
print(b)
print(runs)
```

```text
解释器: 1 / 2 / 2
C 直译: 1 / 2 / 2
LLVM 直译: 1 / 2 / 2
```

```henosis
// p4-same-text：三处**文本完全相同**的 comptime
var runs = 0
let a = comptime { runs = runs + 1 }
let b = comptime { runs = runs + 1 }
let c = comptime { runs = runs + 1 }
print(runs)
```

```text
解释器: 3        C 直译: 3
```

**结论**：键是**位置**，不是文本。文本相同不算同一个。

#### 问题 4：`comptime` 里引用外部变量，取定义时的值还是执行时的值？

**取「首次执行到该节点那一刻」的值，并就此冻结。** 既不是定义时，也不是启动时。

```henosis
// p5-external-value
var x = 1
fn f() -> Integer {
    comptime { x }
}
print(f())          // x 此刻是 1 → 1
x = 2
print(f())          // 命中缓存 → 仍是 1
print(comptime { x })   // 另一处位置，此刻首次执行 → 2
```

```text
解释器: 1 / 1 / 2
```

（在 C 直译上这三行是 `0 / 0 / 2`，原因不是缓存，是 1.4-c 的「块尾丢值」缺陷；
把同一段改成 `let v = comptime { x }` 再 `v`，C 直译就是 `1 / 1 / 2`，见 p12。）

**求值是惰性的**，不是启动时批量求值：

```henosis
// p7-lazy：g() 调用之前 comptime 一次都没跑
var runs = 0
fn g() -> Integer {
    comptime { runs = runs + 1 }
}
print(runs)   // 0
print(g())    // 1（首次执行）
print(g())    // 1（命中）
print(runs)   // 1
```

```text
解释器: 0 / 1 / 1 / 1
```

#### 追加一条（本文最容易被忽略的）：实参不在键里

```henosis
// p8-capture-arg
fn h(x: Integer) -> Integer {
    comptime { x * 10 }
}
print(h(1))
print(h(2))
print(h(3))
```

```text
解释器: 10 / 10 / 10
```

**同一个节点在不同实参下共享首个值。** 这不是 bug 的偶然表现，是「键 = 位置」的必然推论。

### 1.4 由此暴露的三个缺陷（都实测过）

#### (a) 跨模块键碰撞：键是**各自的** token 下标，没有单元标识

`run_modules` 把一个 `Interp` 复用于全部单元（`eval.rs:492-502`），而依赖模块的节点
带着**它自己** token 流的 `start`。两个文件的 `comptime` 落在同一个 token 下标时，它们共用一个缓存项。

实测（`target/probe-comptime/collide/`，入口 28 号 token、依赖模块 26 号 token 起，用空行把两边都调到 28）：

```henosis
// main.henosis
using probe.dep
import probe.dep as dep show helper
let e = comptime { 111 }
print(e)
print(helper())
```

```henosis
// probe/dep.henosis
namespace probe.dep

fn helper() -> Integer {
    let v = comptime { 222 }
    v
}
```

```text
两处 token 下标不同（28 vs 26）: 111 / 222   ← 正确
两处 token 下标相同（28 vs 28）: 111 / 111   ← 依赖模块的 comptime 拿到入口的缓存值，**静默错值**
```

这不是理论风险：下标是**每个文件各自从 0 数**的小整数，两个文件的 comptime 撞号极其容易。

#### (b) 跨 `test` 块泄漏

```henosis
// p9-tests
fn f(x: Integer) -> Integer {
    comptime { x }
}

test "first"  { assert f(1) == 1 }
test "second" { assert f(2) == 2 }
```

```text
PASS p9-tests.henosis / first
FAIL p9-tests.henosis / second —— 第 10 行: 断言失败
1 passed, 1 failed
```

第二个测试拿到的是第一个测试里的值。**测试结果依赖执行顺序**，这是测试隔离问题，
不是 `comptime` 语义想要的（`scopes` / `out` 都按块重置了，缓存没重置）。

#### (c) 三路不一致（原生后端与解释器不同）

| 探针 | 解释器 | C 直译 | LLVM 直译 | 说明 |
|---|---|---|---|---|
| p10：宏体里的 `comptime`，宏被展开两次 | `1 / 1 / 1` | `1 / 2 / 2` | 同 C | 解释器按**定义处**节点缓存（两次展开共享）；原生后端每次展开各得一个 static 槽 |
| p5/p8：`fn f() -> Integer { comptime { … } }`（comptime 就在块尾） | 返回块值 | `0` | `0` | C 生成 `return 0;`：`comptime` 作为块尾时被当**语句**发出（`cbackend.rs:2654-2658`——**该文件已随 `fbb2e99` 删除，行号失效**），值丢了 |
| p13：不可达分支里的 `comptime { print(1) }` | 正常输出 `0`，exit 0（惰性，没执行到就不检查） | 生成期报错 | 生成期报错 | 解释器运行期拒、原生后端生成期拒——0026 已声明这条差异 |

p10 的源码：

```henosis
var runs = 0
macro bump() {
    let v = comptime { runs = runs + 1 }
    v
}
print($$bump()$$)
print($$bump()$$)
print(runs)
```

**这三条都要按「解释器是基准」来裁**（见 §2 D8），但修复责任分层：L1 直译正在退役（见 `docs/long-term-plan.md`），
只在 MIR 路径上做对，L1 的两处（宏副本、块尾丢值）登记为已知差异。

### 1.5 当前五条路径的真实状态（纠正两处流传说法）

实测 `examples/runnable/27-metaprogramming.henosis`：

| 路径 | 命令 | 结果 |
|---|---|---|
| 解释器 | `henosis run` | ✅ `a + b / 12 / 1 / 1 / 1 / 1` |
| C 直译（`cbackend`，默认 `build`） | `henosis build` | ✅ 同上，与 `.out` 逐字节一致 |
| LLVM 直译（`llvm`，默认 `--emit-llvm`） | `henosis build --emit-llvm` | ✅ 同上 |
| `ir_to_c` | 仅供测试（CLI 未接线） | 有 `Value::Comptime` 分支（`ir_to_c.rs:1101-1144`） |
| `ir_to_llvm`（`HENOSIS_LLVM_VIA_IR=1`） | `henosis build` | ❌ **卡住**：先报 `Quote`（`27` 第 1 行），`Quote` 补上后会报 `Comptime` |

```text
$ henosis build target/probe-comptime/ct-basic.henosis --out=… （ct-basic = "let t = comptime { 3 * 4 }\nprint(t)"）
C 直译:   已生成 …ct-c.exe         → 运行输出 12
LLVM 直译: 已生成 …ct-ll.exe        → 运行输出 12
MIR 路径: LLVM 代码生成失败（MIR 路径）: ir_to_llvm 尚未支持的值：Comptime { cache_id: 1, prelude: [], value: Binary { …
```

两处需要更正的说法：

1. **「`comptime { 3 * 4 }` 在 C 与 LLVM 直译都失败」在当前 HEAD 上不可复现。**
   裸语句形式 `comptime { 3 * 4 }` 与值形式 `let t = comptime { 3 * 4 }` 在 C 直译 / LLVM 直译上都能生成并跑出 `12`。
   唯一失败的是 **MIR 的 LLVM 路径**（`ir_to_llvm`）。若按 0026/0016/0019 的实现记录看，L1 两个原生后端
   从 2026-11-24 起就支持 `comptime`；`docs/long-term-plan.md:63-67` 的能力矩阵写
   「`comptime` | 有 | 无 | 无 | 无」与实测不符（那一列应是「L1 两条路径都有，MIR 路径都没有」）。
2. **「27-metaprogramming 卡在 Quote」只在 MIR 路径成立**，且 Comptime 是同一文件里紧随其后的第二个缺口。

## 2. 裁决

D1–D8 是契约；任何后端与它不一致就是该后端的问题，不以「C 与 LLVM 都这样」为由改语义。

### D1 缓存单位 = 源码位置（一个 `comptime` 节点）

同一节点被重复执行（循环体、函数多次调用、递归）共享一个缓存项。
**宏展开复制出的多个副本视为同一节点**（解释器就是这样：两次展开的节点带着宏体定义处的
`start`，因此共用一项）。**两处源码书写即使文本相同也不共享**（p3/p4）。

### D2 生命周期 = 一次程序运行

准确边界 = **一个解释器实例 / 一次 `run` 或 `run_modules`**；
对 `henosis test`，**一个 `test` 块算一次运行**（D7）。

跨进程不共享（每次运行重新求值）——这与 0026「同一次运行内只求值一次」一致。

### D3 求值时机 = 首次执行到该节点（惰性）

不是启动时批量求值（p7），也不是「下降到 IR 时求值」。
推论：**不可达的 `comptime` 根本不求值**，块内错误（如 IO）在解释器上也不会报（p13）。
原生后端在生成期静态拒绝 IO 属于「更早报错」，是**允许的收紧**（错误更早、文案同句），
但**不允许**在生成期把可达性判断错成另一种语义。

### D4 缓存键不含实参、不含调用上下文

同一节点在不同实参 / 不同局部环境下共享**首个**值（p8）。这是 D1 的必然推论，不是缺陷。
但它是**用户可见的陷阱**，因此：
- 文档（0026 与本文）必须写清；
- 建议 `lint` 增加一条：`comptime` 块引用**形参**或**外层可变变量**时给出警告
  （当前 `lint.rs` 没有任何 `comptime` 规则）。**本文只提议，不实现。**

### D5 副作用只发生一次

`comptime { runs = runs + 1 }` 无论写在循环里、函数里、递归里，`runs` 只加 1（p1/p2/p6）。
这条与 0026 一致，且与「不是常量折叠」配套：值可以依赖运行时状态，但只取第一次。

### D6 缓存键必须带**单元标识**

解释器现在的键是裸 token 下标，跨单元会撞（1.4-a）。契约层面把键定义为
**(单元, 位置)**；实现层面用一个下降期分配的 `u32 cache_id` 表达（见 §3.4）。

### D7 `test` 块之间必须隔离

`run_tests_units` 每块重置 `scopes` / `early_return` / `out`，必须**同样重置 `comptime_cache`**
（1.4-b）。这是解释器的缺陷，不是语义选择。

### D8 三路一致以解释器为准；分层修

| 不一致 | 处置 |
|---|---|
| 宏展开副本不共享（1.4-c 第 1 行） | **MIR 路径必须按 D1 做对**（`cache_id` 按源码位置去重）。L1 直译不修——它退役时这条一起消失；在退役前登记为已知差异 |
| 块尾丢值（1.4-c 第 2 行） | L1 缺陷，不修；MIR 路径从构造上不会踩（`Value::Comptime` 是一个值，块尾就是普通值位置）。**但 MIR 路径要用例钉住它**：`fn f() -> Integer { comptime { 40 + 2 } }` 必须得 42 |
| 死分支 IO（1.4-c 第 3 行） | 保持现状（生成期拒）。文档写明这是「更早报错」，不是语义差异 |

### 对 0026 两处表述的更正

1. 「结果按位置**缓存**，同一个 `comptime` 块只求值一次」——保留，本文把它精确成 D1/D2。
2. 「对外表现为**程序启动时**求值一次」——应改为「**首次执行到它时**求值一次」。
   对顶层代码两者等价，对「只在某个函数里、可能永不被调用」的 `comptime` 不等价（p7）。

## 3. 三个后端怎么放缓存槽

### 3.0 三条路径共用的形状

每个 `cache_id` 一对槽：

```text
(done: bool, value: T)          # done = 是否已求值过
```

求值点展开成：

```text
if !done:
    <块内前导语句>            # 副作用在这里，只执行一次
    value = <块的值>
    done = true
读 value
```

要点：**槽必须是「整个运行只有一份」的存储**——C 里是 `static`（文件作用域），LLVM 里是
模块级 `global`，解释器里是解释器实例上的 map。**不能是栈上的局部槽**，否则跨调用就没了。

### 3.1 解释器（`eval.rs`）

现状可用，需要三处小改：

| 改什么 | 怎么改 |
|---|---|
| 键加单元标识（D6） | `comptime_cache: HashMap<(u16 /*单元*/, usize /*token 下标*/), Value>`。单元下标在 `prepare` 时按 `units` 顺序分配；`fns` 里的克隆节点必须带着单元下标（最小改法：`prepare` 时把每个单元的节点整体重编号，或在 `Node` 上加 `unit: u16`） |
| `test` 块隔离（D7） | `run_tests_units` 里跟着 `interp.out.clear()` 加一句 `interp.comptime_cache.clear()` |
| 惰性已有 | 不用改（D3 已经是现状） |

**不建议**把解释器改成「按 `cache_id` 缓存」的中间形态又不动多单元问题——那只是把碰撞搬个地方。

### 3.2 `ir_to_llvm`（当前缺失的那条）

形状可以直接照搬 L1 已经跑通的那份实现（原文写的是 `llvm.rs:8005-8036`，**该文件已随 `fbb2e99` 删除、行号失效**；
照搬请直接读现行对应物，行号 2026-12-04 现查：LLVM 侧 `ir_to_llvm.rs:4042-4099` 的 `emit_comptime`，
其调用点是 `emit_value` 的 `Value::Comptime` 分支 `ir_to_llvm.rs:3856-3865`；C 侧 `ir_to_c.rs:3056-3101`
的 `Value::Comptime` 分支），那是我方已有的正确实现，不是「跟 C 对齐」：

```llvm
; 每个 cache_id 一对 internal global，类型由块值的类型决定
@hi_ctdone.N = internal global i1 0
@hi_ctval.N  = internal global T <zeroinit>

  %done = load i1, i1* @hi_ctdone.N
  br i1 %done, label %ct.hit.N, label %ct.miss.N
ct.miss.N:
  <prelude 的语句>            ; 副作用只在这里发生
  %v = <块的值>
  store T %v, T* @hi_ctval.N
  store i1 true, i1* @hi_ctdone.N
  br label %ct.hit.N
ct.hit.N:
  %r = load T, T* @hi_ctval.N   ; 这就是 comptime 表达式的值
```

在 `ir_to_llvm` 里落地需要：

1. `emit_value` 加一条 `Value::Comptime { cache_id, prelude, value, .. }` 分支（现在落到
   `ir_to_llvm.rs:1201` 的 `尚未支持的值`）。`prelude` 用 `emit_stmt` 顺序发出（与
   `Value::Sequence` 同口径，见 `ir_to_llvm.rs:1185-1190`）。
2. **槽类型**取 `emit_value(value)` 返回的 `ty`——不需要在 MIR 里存类型，也不需要碰
   `Ty`。代价是值表达式会先被生成一次到 miss 块里（本来就要生成）。
3. **globals 必须在最终拼装之前追加**。`ir_to_llvm` 的 `self.globals: Vec<String>` 在
   `emit_module_globals()`（`ir_to_llvm.rs:209`）之后仍可追加，最终在 `ir_to_llvm.rs:3096`
   统一写出——所以「函数体里发现新槽 → 追加到 `self.globals`」这条路是通的，与
   `string_constant` / 字符串常量池同构。
4. `cache_id` 的名字直接用它自己的编号（`hi_ctdone_{id}` / `hi_ctval_{id}`），**不要**再用
   `comptime_seq` 那种「第几个遇到的」计数（见 §3.4）。
5. 前置依赖：`Quote` 也要有（`27` 先卡在这），两者都上 `27-metaprogramming` 才能进 `COVERED`。

### 3.3 `ir_to_c`（已有实现，三处要修）

现状：`ir_to_c.rs:1101-1144` 生成

```c
({ static int hi_ctdone_N = 0; static hi_int hi_ctval_N;
   if (!hi_ctdone_N) { <prelude> hi_ctval_N = (<值>); hi_ctdone_N = 1; }
   hi_ctval_N; })
```

| 问题 | 后果 | 修法 |
|---|---|---|
| **已修（2026-12-04）**：值槽类型曾**写死 `hi_int`**（`static hi_int {slot}`），而旁边就有 `infer_value_ctype` | `let s = comptime { "hi" }` 会生成 `static hi_int hi_ctval_1; … hi_ctval_1 = ("hi")` —— 非法 C（编译期报错，不是静默错值）。L1 用的是真实类型 `static {ty}`（`cbackend.rs:5154`——**该文件已随 `fbb2e99` 删除**，这个行号只剩历史记录；现行实现曾长期写死 `hi_int`，**已于 2026-12-04 修复**：槽类型改由 `Generator::comptime_slot_ctype` 按值的真实 C 类型定型（取 `print_ctype`，与打印分派、`emit_list` 的产物同源）。修复前 `comptime { 1.5 + 1.7 }` 在 C 侧印 `3.0`（静默错值；`1.5+2.5` 因为截断后再按浮点打印仍是 4.0 而假绿），文本则编不过），所以 L1 的 Text comptime 正常（p11 实测 `hi`） | 已完成：用 `print_ctype`（或等价的发射形态类型）替代硬编码 |
| 槽是**语句表达式里的 `static`**，在 C 里是「每个出现位置一个对象」 | 宏展开出的两个副本各得一个槽 → 与 D1 不一致（同 L1 的 1.4-c 第 1 行） | 要符合 D1，槽必须提到**文件作用域** `static`（`ir_to_c` 已有 `hoisted` 列表，`ir_to_c.rs:256-260`，且在函数之前发出） |
| **与「两条 C 路径逐字节相同」的承诺冲突** | `tests/ir_path_parity.rs` 要求 `ir_to_c` 产物与旧 `cbackend` 一致；旧路径用的是函数内 `static` + 两个空格等历史形状 | 二选一，**必须显式裁决**：本文建议 MIR 路径按 D1 走（文件作用域槽），把 L1 退役当作这条 parity 承诺的终点；过渡期的 parity 测试承诺收窄为「`COVERED` 里列出的用例」，并在测试头注里写明这条不一致 |

### 3.4 `cache_id` 的分配规则（下降期，三条路径共用）

现在 `lower.rs` 用**自增计数**：

```rust
self.comptime_seq += 1;                       // lower.rs:1587
cache_id: self.comptime_seq,                  // lower.rs:1589
```

这让 `ir.rs:191-201` 那句注释「同一个 comptime 节点每次下降都得到同一个 id」**不成立**：
同一节点被下降两次（宏展开）得到两个 id；换一次下降顺序 / 多单元分别下降，编号也不同。

**规则（D1 的实现化）**：

```text
cache_id 由「(单元, 源码位置)」查出，查不到才分配新号并登记：
    comptime_ids: HashMap<(UnitId, usize /*origin.span.start*/), u32>
```

- 依据 `origin.span` 而不是「遇到顺序」，于是**宏展开的副本天然共享同一个 id**（宏体节点的
  span 不变，与解释器 `node.start` 的行为一致）；
- 多单元下降时 `UnitId` 保证不撞（D6 在 IR 层的同一件事）；
- 编号一旦分配在**整个程序内唯一**，C / LLVM 的槽名就是 `hi_ctdone_{id}` / `hi_ctval_{id}`。

### 3.5 验收判据

1. 解释器：`p3`（1/2/2）、`p4`（3）、`p8`（10/10/10）、`p7`（0/1/1/1）、`p10`（1/1/1）保持；
   `collide` 场景（1.4-a）不再错值；`p9`（1.4-b）两个测试都 PASS。
2. `ir_to_llvm`：`27-metaprogramming` 进 `COVERED`，且与 C 后端输出一致（含 `-O0`）；
   另加两条针对性用例：
   `fn f() -> Integer { comptime { 40 + 2 } }` → 42（块尾，钉住 L1 的 1.4-c 第 2 行）；
   `macro + comptime` 的 p10 → 1/1/1（钉住 D1 的宏副本共享）。
3. `ir_to_c`：Text / Number / Boolean / 记录 / 列表值的 `comptime` 都能编译且三路一致（槽类型按值定型，2026-12-04）。

## 4. 为什么两个原生后端至今没有它（是难度问题还是优先级问题）

**先纠正前提**：说「两个原生后端都不支持」**不准确**。

- **L1 的两个原生后端（`cbackend` / `llvm`）早就实现了**：函数内 `static done/value`、
  模块级 `@hi_ct_done.N` + `@hi_ct_val.N`，`27-metaprogramming` 三路输出逐字节一致（§1.5 实测）。
  0026/0016/0019 都已记录，并被 `comptime_caches_in_a_static_slot` / `comptime_caches_in_globals` 两条测试守着
  （`cbackend.rs:8426`、`llvm.rs:12235`）。**（2026-12-04 补注：两个文件已随 `fbb2e99` 删除，
  这两条测试名今天在 `crates/henosis/tests/` 里也已搜不到；行号与测试名都只剩历史记录。）**
- **真正缺的是 MIR 路径**：`ir_to_llvm` 没有 `Value::Comptime` 分支（`ir_to_llvm.rs:1201`）**（2026-12-04 补注：该分支其后已落地，现行实现是 `ir_to_llvm.rs:4042-4099` 的 `emit_comptime`；本节写的是当时的缺失状态，结论「是优先级问题不是难度问题」不变）**；
  `ir_to_c` 有，但槽类型曾写死 `hi_int`（**2026-12-04 已修**，见 §4 表格与 `comptime_slot_ctype`）。

**结论：是优先级 + 覆盖率顺序问题，不是难度问题。** 证据：

1. `docs/long-term-plan.md:108` 把 `Value::Comptime` 明确列进 `ir_to_llvm` 剩余 9 项缺口，成本标注是
   **「中——静态缓存槽 + 首次求值标志」**，与 `Callee::Closure`（标注「高」）并列对比；
   实施顺序写的是「L1 收敛在前，L2 补能力缺口在后」（同文件 97-110、128-138）。
2. 现成形状就在仓库里：L1 的 `llvm.rs:8005-8036`（**已随 `fbb2e99` 删除；现行同类实现是
   `ir_to_llvm.rs:4042-4099` 的 `emit_comptime`**）已经把这套 IR 写好了，MIR 路径缺的只是
   「在 `emit_value` 里加一个分支 + 把 globals 追加进 `self.globals`」，没有任何新概念。
3. 它长期没被排上，是因为 `ir_to_llvm` 的扩张策略是**按 `examples/runnable` 用例逐个收**：
   `27-metaprogramming` 卡在 `Quote`（更大的缺口、且需要先定「quote 产物在 MIR 里是什么」），
   `Comptime` 排在同一个用例里、被 `Quote` 挡住，于是两项一起挂着。用例没过 → 缺口不显现 →
   一直不排期。`docs/long-term-plan.md:69` 那句「用例层面看不见的债」正是这个机制的自述。

一句话：**不是做不到，是没人先走到那一格。** 缓存槽的语义与形状都已经在仓库里有一份能跑的参考实现。

## 5. 明确不做 / 未决

| 项 | 状态 |
|---|---|
| 真正的两阶段执行（编译期真正先跑、运行期只读常量） | 不做，仍是 `META-02`（0026 §阶段模型） |
| `comptime` 与并发 / 线程的交互（0031 的分区循环里写 `comptime`） | 未定；当前全部实现都是单线程顺序求值，缓存槽无锁。若将来有真正的并行执行体，槽需要原子 done 或「先算后跑」 |
| 缓存槽的**可重入**（comptime 块里再写 comptime） | 未实测。解释器是递归求值、会照常工作；`done` 在内层完成前仍为 false，不会读到半成品。列为待补用例 |
| 惰性 vs 启动期求值 | 按 D3 保持惰性；若将来要「启动时算完」，那是 `META-02` 的范畴，改的是整条语义，不是这里的槽 |
| `lint` 对「`comptime` 引用形参 / 外层可变变量」的警告 | 建议（D4），未实现 |

## 6. 本文的验收

- 每条裁决都能指到 §1 的一条实测输出或 §1.2 的一行代码；
- 「缓存跨函数调用是否共享」= 共享（D1/D2）；「副作用执行几次」= 一次（D5）；
- 「为什么两个原生后端至今没实现它」= §4（L1 有、MIR 缺；优先级与用例顺序问题）；
- 本文不新增平行事实源：语义仍归 0026，IR 形状归 0033，本文只补「缓存键与槽」这一段。
