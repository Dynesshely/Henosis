# 交接：`Cell` 的原生后端支持

日期：2026-11-23　状态：**未完成**（解释器已可用，两个后端明确报错）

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
