# 0019 — LLVM 后端

- 状态：第一版落地
- 日期：2026-11-23

## 路线选择：直接生成 LLVM IR 文本

两条路：

| 方案 | 依赖 | 说明 |
|---|---|---|
| `inkwell`（LLVM 的 Rust 绑定） | 需要系统装 LLVM + libLLVM | 开发时能拿到类型检查与 IRBuilder |
| **直接拼 LLVM IR 文本** | 只需 clang（C 后端已要求） | 零新增依赖 |

选后者。理由：

1. C 后端已经把 clang 变成硬依赖，IR 文本走同一条工具链，**不引入第二个前置条件**。
2. IR 文本是纯字符串，调试时直接看 `.ll` 文件，比 IRBuilder 的黑盒更容易定位。
3. `inkwell` 绑定特定 LLVM 版本，跨平台矩阵会立刻变复杂。

代价：类型与 SSA 的正确性全靠自己保证，编译器不做检查——只能靠 `clang` 验证 IR 合法性。

## 关键设计：alloca + load/store，不手写 phi

每个变量分配一个 `alloca`，读写都走 `load` / `store`。这样**完全不需要构造 phi 节点**，控制流可以自由生成，剩下的交给 LLVM 的 mem2reg 优化遍。

这是教科书做法，也是最不容易写错的做法：手写 phi 需要跟踪每个分支的前驱与值，一旦有分支漏了就是不可复现的错误结果。

## 运行时：复用 C 后端的 runtime

打印语义必须与解释器逐字节一致。与其在 IR 里重新实现格式化，不如**直接链接同一份 `cbackend_runtime.c`**：

```
clang prog.ll cbackend_runtime.c -o prog
```

这样 `hi_print_int` / `hi_print_float` / `hi_print_str` 的行为**在构造上就相同**，不存在"两套格式化逻辑各自演化"的风险。

## 覆盖范围（第一版）

与 C 后端对齐：字面量、变量、算术、比较、逻辑、if/while、区间 for、函数递归、print、字符串插值。

不支持的构造直接报错，不生成非法 IR。

## 第一版结果

| 项 | 结果 |
|---|---|
| 可编译用例 | 20 / 26（hello、fib、sum、countdown、enumerate、records、switch、classes、result、interfaces、fill、alias、**lambdas**） |
| 输出一致性 | **20 / 20 逐字节一致** |
| 生成的 IR | 每用例约 60–80 行 `.ll` |

覆盖范围：字面量、变量、算术、比较、逻辑、if/while、区间 for、函数递归、print、switch + union 变体、record、整数列表、字符串插值、Result、class、interface 默认方法、extend。两个测试守住这条线：`llvm_output_matches_interpreter` 与 `llvm_coverage_baseline`。

## 踩到的三个坑

1. **`static` 运行时不导出符号**。C 后端的 `hi_print_int` 等是 `static`，LLVM 路线用 `declare` 引用时链接失败。去掉 `static` 后两条路线共用同一份运行时。
2. **`br` 的条件必须是 `i1`**。比较运算在 IR 里天然产出 `i1`，但 `zext` 成 `i32` 后不能直接当条件用，需要 `icmp ne i32 %v, 0` 转回去。
3. **整数与浮点的指令不同**：`add`/`sub`/`mul`/`sdiv`/`srem` 对应 `fadd`/`fsub`/`fmul`/`fdiv`/`frem`。混用会让 clang 报 `invalid operand type`。

4. **变体不能直接用全局常量名**。`%0` 这种写法在 IR 里无效（`%` 是寄存器前缀）。改用立即数后简单可靠。
5. **调用必须按真实签名传参**。早期一律按 `i64` 调用，遇到返回 `i8*` 的函数就错。修法是先登记所有函数签名，再生成调用。

6. **record 用指针传递而不是传值**。`%Point` 整体拷贝代价高且容易与 `alloca` 的地址计算冲突；改成 `%Point*` 后 GEP 直接可用，打印函数也只需落一次栈。

7. **变量必须有类型集合**。一开始只有 `str_vars`，其余一律按 `i64` 读，浮点变量 `radius` 就被读成整数，`area()` 算出 `6.68e+37`。补上 `float_vars` 才正确。
8. **方法调用的分支必须在 `callee.kind != Name` 的检查之前**。否则 `c.area()` 先被"只支持按名调用"拦下。

Windows 换行同样要在 `main` 里调 `hi_init()`，与 C 后端一致。

## 补齐：与 C 后端对齐的四项（2026-11-24）

为了让 `examples/scenarios/algorithms/02-primes.henosis` 三路跑通，LLVM 侧补齐：

### 1. 标识符编码：与 C 同一套

`crates/henosis/src/names.rs` 的 `encode_ident`：`_` → `__`、`-` → `_`。
编码在解析后对整棵语法树做一次，因此 `.ll` 里的 `@get_primes` 与 C 里的 `get_primes`
是同一个名字，两边产物可以直接对照（`tests/native_parity.rs` 有断言）。

### 2. 入口签名

用户写 `main()` → `define i32 @main()`，用户 main 的函数体**内联**进入口；
`fn main() -> Integer` 时把返回值 `trunc` 成 i32 作退出码（入口里所有 `ret i64`
都会统一改写成 `ret i32`，与 C 的口径相同；解释器忽略这个返回值）。

### 3. 顶层变量 = 模块级 internal global

被函数体引用的顶层 `let`/`var` 从入口函数的栈槽提升成

```llvm
@g_primes.slot = internal global %hi_ilist zeroinitializer
```

入口函数里对它的 `load`/`store` 直接把槽名换成全局符号；每个函数体开头重建变量表时，
按 `global_regs` 把类型登记装回去（否则 `primes[i]` 会被当成 i64 读）。

### 4. 下标读 / 写与同名局部变量

- 下标**读**：`%hi_ilist` / `%hi_slist` / `%hi_rlist` 三种列表，都是
  `getelementptr 结构体, i32 0, i32 1` 取元素指针再 `load`；下标表达式先统一
  `sext`/`sitofp` 成 i64。**不做越界检查** —— 与 C 后端的 `xs.items[i]` 完全同一口径。
- 下标**写**：值按元素类型转换（`i32` 的 `true` 先 `sext` 成 `i64`，字符串列表要 `i8*`），
  复合赋值（`xs[i] += v`）同样按元素类型发指令。
- 同名局部变量：槽名走 `slot_name`，同一函数里第二次声明 `i` 得到 `%i.slot.1`，
  不再有 `multiple definition of local value named 'i.slot'`。

### 附带修的三处

- `break` / `continue`：原来静默丢掉；现在按循环栈发 `br label %…`。为了 IR 合法，
  循环的「自增块」单独起一个 `*_cont` 标签，且**每个基本块都以终结指令收尾**
  （两个标签相邻时会补 `br`，函数末尾留下空块时补 `unreachable`）。
- 表达式 `if`：结果槽 + 两个分支各自 `store` 后汇合（不写 phi）。
- `not x`：操作数可能是 i64（列表元素），先 `icmp ne` 归一成 i1 再取反，
  不再无条件发 `xor i32`。

## 验收

与 C 后端同一条真理标准：**编译产物的输出与解释器逐字节一致**。

`henosis build --emit-llvm` 生成 `.ll`，再由 clang 编译成可执行文件。

## 性能：实测数据（0025）

`-O0` 与 `-O2` 的对照见 [0025](0025-optimization-evidence.md)。摘要：

- `-O2` 对算术循环有决定性作用（约 40 倍），这是默认 `-O2` 的依据；
- 递归只有 1.5–2.2 倍——代码生成不做尾调用优化与内联；
- **同为 `-O2`，LLVM 相对 C 没有可测的性能优势**（差距在启动噪声内）。

所以「优化路线」应理解为**优化天花板**，不是当前已兑现的加速。

## 元编程的落地形状（2026-11-24 补齐）

`quote` 与 `comptime` 现在两个后端都支持（规则统一在 `meta.rs`）：

- `quote { ... }`：字符串常量池 + 一次 GEP，返回 `i8*`；
- `comptime { ... }`：模块级 `@hi_ct_done.N = internal global i1` + `@hi_ct_val.N = internal global T`，`load done → br → miss 分支求值并 store → hit 分支 load`；
- 块内 IO 在**生成期**静态拒绝。

`comptime` 刻意不做常量折叠：它保留副作用、只是「只算一次」，这样与解释器的 `comptime_cache` 口径一致。

## `return` 的落地形状（2026-11-24 补齐）

与 C 后端同一套语义，产物换成 IR 指令：

- 语句位置的 `return <expr>` → `ret <ty> <value>`，非 void 返回类型按声明映射
  （`Integer → i64`、`Number → double`、`Text → i8*`、`record → %Record` 值、
  `List<T> → %hi_ilist / %hi_slist / %hi_rlist`）；类型不一致时先 `widen`
  （与尾表达式同一条路径）；
- 裸 `return` → void 函数是 `ret void`，非 void 函数是 `ret <ty> <零值>`；
- 生成后置 `terminated`：后续指令由 `line()` 先补一个死块标签，**每个基本块都以
  终结指令收尾**（与 `break` / `continue` 共用这套机制，不再重复踩「终结指令后
  还有指令」的坑）；
- 出现在 `if` / `for` / `while` 体内时跳出整个函数：`emit_if` / 循环骨架在
  已经终结的分支后仍会发 `br`，这些 `br` 由 `line()` 归到新建的死块里，IR 合法；
- `return` 之后同一层的语句不可达，按普通语句生成（死块里可以有任何指令，只要
  以终结指令收尾）；
- 表达式位置的 `return` 在解释器里是恒等，IR 侧同样只是值（`emit_unary` 恒等）；
- `comptime` 块内的 `return`：块值 = 操作数，且只支持作为块的最后一条语句
  （块中间提前返回明确报错；宏体的块值同口径，两者共用 `emit_block_value`）；
- 入口函数里用户 main 的 `return` 经 `rewrite_returns` 统一截断成 `ret i32`
  作进程退出码，与 C 后端同口径。

顺带修好一处既有缺陷：尾位置的 `switch` 原来自己再实现了一遍骨架，`_ => 20` 的默认分支
标签记了却从没跳过去，比较链末尾直接落成零值。现在与语句位置共用 `emit_switch_with`
（C 后端本来就是共用），默认分支与分支体里的 `return` 都能正确落地。

已知缺口（与 C 后端同口径或明确报错）：

- 函数外的**顶层 `return`**：`emit_main` 里按 `ret void` 生成，再被
  `rewrite_returns` 改成 `ret i32 0`（进程立即退出）；与解释器（把返回值当输出）、
  C（明确报错）三路尚未对齐，见 roadmap 缺口表；
- **非 void 函数的裸 `return`**：解释器返回 Unit，LLVM 补该类型零值；
- `comptime` / 宏体块中间（非末位）的 `return`：明确报错。

