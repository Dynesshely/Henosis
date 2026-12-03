# 交接：`Cell` 的原生后端支持

> **历史文档，已失效（2026-12-03 标注）。**
>
> 本文写于 2026-11-23，记录的是**旧 L1 直译后端**（AST → C / AST → LLVM）的施工笔记。
> 2026-11-28 的 `fbb2e99`（-20229 行）把这两个后端整体退役，现在两个原生后端都走
> `AST → MIR → C` / `AST → MIR → LLVM`（见 [0033](decisions/0033-ir.md)）。
>
> **文中已不存在的路径**（glob 确认，下面这些路径在仓库里都已经没有了）：
>
> - `crates/henosis/src/cbackend.rs` —— 已删除；其运行时前缀由 `src/runtime.rs` 承接
> - `crates/henosis/src/llvm.rs` —— 已删除
> - `crates/henosis/tests/cbackend.rs` / `crates/henosis/tests/llvm.rs` —— 已删除
> - `expr_ctype` / `expr_type_of` / `Backend` 结构体 / `emit_decl` / `emit_expr` 等符号随文件一起消失
> - 命令 `henosis build … --llvm --out …` —— 该写法已不存在，现在是
>   `henosis build … --emit-llvm[=<路径>]`（开关，不给值用默认命名）
>
> 保留本文是为了记住「半成品不要留在树里」这条结论与那两条真实缺陷；
> `Cell` 本身今天是可用的，回归用例是 `examples/runnable/29-cells.henosis` + `.out`，
> 由 `tests/ir_path_parity.rs` 与 `tests/ir_to_llvm_coverage.rs` 的覆盖清单各自收录。
> 文中其余描述（`cargo test` 的 268 库测试、`--llvm` 的用法）同样是当时快照，不要照抄。

日期：2026-11-23　状态：**已完成**（2026-11-23，提交 `4a219fe`；三路输出逐字节一致）

## 目标

让 `Cell` 在 C 与 LLVM 后端上可用，且输出与解释器**逐字节一致**。

语义见 [`0028`](decisions/0028-syntax-revision.md)：

```henosis
let i = Cell(0)
i.value                // 只读当前值
i.advance(.after)      // 取旧值再推进（i++）
i.advance(.before)     // 先推进再取值（++i）
i.advance(.after, 2)   // 步长 2
i.jump(10)             // 直接设定
```

## 当前状态（已验证）

```
解释器     ✅ 可用（268 个库测试里有 Cell 的用例）
C 后端     ❌ 编译失败: C 后端未知函数 Cell
LLVM 后端  ❌ 代码生成失败: LLVM 后端未知函数 Cell
```

两处都是**明确报错**，不是静默错误。这是可接受的中间态，但不要长期停在这里。

## C 后端：五处改动（四处已定位，一处要挪位置）

以下改动我写过并编译过，只有第 5 处插错了作用域，整批已回滚。重新应用即可。

### 1. 字段（已验证位置正确）

```rust
// Backend 结构体里，紧跟在 maps 之后
/// 变量名 → 是共享单元（hi_cell*）
cells: HashSet<String>,

// 构造函数里
cells: HashSet::new(),
```

### 2. 声明分支（已验证位置正确）

插在 `if ty == "hi_slist" {` **之前**：

```rust
if ty == "hi_cell*" {
    self.cells.insert(name.clone());
    self.line(format!("hi_cell *{name} = {value};"));
    return Ok(());
}
```

### 3. 类型推导（已定位）

`expr_ctype` 里，插在 `NodeKind::Call => {` **之前**：

```rust
NodeKind::Call
    if node.children.first().and_then(|c| c.text.as_deref()) == Some("Cell") =>
{
    "hi_cell*".to_string()
}
NodeKind::Member
    if node.text.as_deref().map(|t| t.ends_with(".value")).unwrap_or(false) =>
{
    "hi_int".to_string()
}
```

### 4. 方法分派（已验证位置正确）

插在 `if receiver_ty == "hi_map" {` **之前**：`advance` 取 `DotName` 的标签决定调
`hi_cell_after` 还是 `hi_cell_before`；`jump` 调 `hi_cell_jump`。

### 5. `.value` 成员读取 —— **这一处要挪位置**

写错过一次：插在 `if field == "length"` 之前，那里 `base` 还没定义，报
`cannot find value base in this scope`。

```rust
if field == "value" && self.cells.contains(&base) {
    return Ok(format!("(*{base}).value"));
}
```

**正确位置**：`base` 已经被赋值的那个作用域里——在 `Member` 分支中找到
`let base = ...` 之后，与 `field == "length"` 的判断并列。

### 运行时（`cbackend_runtime.c` 末尾追加）

```c
typedef struct { hi_int value; } hi_cell;
hi_cell *hi_cell_new(hi_int v);          // malloc + 初始化
hi_int   hi_cell_after(hi_cell *c, hi_int step);   // 返回旧值，然后推进
hi_int   hi_cell_before(hi_cell *c, hi_int step);  // 先推进，返回新值
hi_int   hi_cell_jump(hi_cell *c, hi_int v);       // 设定并返回
```

## LLVM 后端

同构，但要先加类型与声明：

```llvm
%hi_cell = type { i64 }
declare i64* @hi_cell_new(i64)
declare i64 @hi_cell_after(i64*, i64)
declare i64 @hi_cell_before(i64*, i64)
declare i64 @hi_cell_jump(i64*, i64)
```

`.value` 读取 = `getelementptr %hi_cell, %hi_cell* %c, i32 0, i32 0` + `load i64`。
变量声明时同样要在 `cells` 集合里登记（与 C 侧一致），否则 `Name` 读取会把指针当整数。

## 施工顺序（建议）

1. C 后端五处 + 运行时 → 编译 → 用下面的对拍程序验证；
2. 通过后提交，再动 LLVM；
3. 两边都过之后，把 `Cell` 用例加进 `examples/runnable/`（带 `.out`），覆盖率基线 +1。

对拍程序（三路跑，输出必须一致）：

```henosis
let i = Cell(0)
print(i.advance(.after))    // 0
print(i.value)              // 1
print(i.advance(.before))   // 2
print(i.advance(.after, 2)) // 2
print(i.value)              // 4
i.jump(10)
print(i.value)              // 10
```

## 顺带未做：LLVM 的 `xor`

LLVM 侧 `xor` 没有实现（会报「不支持运算符 xor」）。原因是**布尔在 IR 里的表示没定**：
比较返回 `i32`，但打印路径没把它当布尔，于是 `true xor false` 会打印 `1` 而不是 `true`。

要做的话：先在 `expr_ctype` 的对应位置把 `xor` 标成布尔（与 `==` / `and` / `or` 同类），
再让打印走布尔的路径。C 侧已经是对的，可以照着抄。

## 验收

- 对拍程序三路输出一致；
- `cargo test` 全绿（当前基线 268 库 + 16 corpus + runnable + 两后端）；
- `henosis format --check examples` 退出 0；
- `henosis lint examples/runnable` 零诊断。

## 一条提醒

**不要把半成品留在树里。** 这次尝试失败后我选择整批回滚而不是留个「大概能用」的补丁，
因为后端的错误是静默的——它不会让你看见红字，只会让程序输出不对的数字。
---

## 完成后记（2026-11-23）

两个后端都已支持 `Cell`，提交为 `4a219fe`。

### 与本文的偏差（实施时发现）

1. **方法分派比文档更靠前**：必须放在「通用实参求值」之前——`.after` 是 `DotName`，先走参数循环会报「不支持表达式 DotName」。
   仍然满足文档要求的「在 `hi_map` 分派之前」。
2. **文档漏了 `expr_ctype` 的 Name → `hi_cell*`**：不加则 `i.advance(...)` 的接收者被当成 `hi_int`，分派根本走不到。
3. **`.value` 的类型判断收紧**为「接收者确实在 `cells` 里」，避免和其它 record 的同名 `value` 字段冲突。
4. **顺带修了一个既有 bug**：C 后端把字面量 `false` 先当浮点（因为含 `e`），导致 `print(true)` 输出 `1.0`。三路对拍时暴露，`true`/`false` 判断已提到浮点判断之前。
5. **LLVM 覆盖率基线也 +1**（文档只提了 C 侧）。

### 验证（可复现）

```powershell
.\target\debug\henosis.exe run  examples\runnable\29-cells.henosis
.\target\debug\henosis.exe build examples\runnable\29-cells.henosis --out target\c.exe            ; target\c.exe
# ⚠️ 下面这行是历史写法（`--llvm` 已不存在）；今天应写 --emit-llvm[=<路径>]
.\target\debug\henosis.exe build examples\runnable\29-cells.henosis --emit-llvm=target\l.ll --out target\l.exe ; target\l.exe
```

三路输出均为 `0 1 2 2 4 10`，SHA-256 相同（`c9b3606d…`），与 `29-cells.out` 逐字节一致。
`cargo test` 全绿（268 库 + 16 corpus + runnable + 两个后端），`format --check examples` 退出 0，`lint examples/runnable` 零诊断。

### 仍然存在的偏差（已知、可接受）

1. **`jump` 的返回值**：解释器返回 `Unit`，而 `hi_cell_jump` 返回设定值；`print(i.jump(10))` 这类写法仍不一致。要彻底对齐需要引入 void/Unit 的运行时表示。
2. **`Cell` 只支持局部变量**：后端靠「变量名集合」识别，作为函数参数或字段时不支持——与现有后端的无类型限制一致。
