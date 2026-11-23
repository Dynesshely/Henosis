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

## 验收

与 C 后端同一条真理标准：**编译产物的输出与解释器逐字节一致**。

`henosis build --emit-llvm` 生成 `.ll`，再由 clang 编译成可执行文件。

## 性能：实测数据（0025）

`-O0` 与 `-O2` 的对照见 [0025](0025-optimization-evidence.md)。摘要：

- `-O2` 对算术循环有决定性作用（约 40 倍），这是默认 `-O2` 的依据；
- 递归只有 1.5–2.2 倍——代码生成不做尾调用优化与内联；
- **同为 `-O2`，LLVM 相对 C 没有可测的性能优势**（差距在启动噪声内）。

所以「优化路线」应理解为**优化天花板**，不是当前已兑现的加速。