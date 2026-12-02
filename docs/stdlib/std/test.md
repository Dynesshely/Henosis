# test

内建测试框架：`test` 块、断言、property、快照，以及用模块替换做替身。

## 入口

- 内建，无需 `import`：`test` / `assert` / `expect error` / `property` / `snapshot`。
- 替身入口：`builtIn.modules.replaced`（**设计承诺，尚未实现**；作用域内整体替换模块，离开作用域自动恢复）。
- `AssertionError implements Error` —— `message()` 给出期望值与实际值。
- 运行入口是 CLI：`henosis test`，可加 `--update` 重写快照（当前 CLI 只有这一个开关，没有 `--filter`）。
- 报告：每个用例的 `name` / 通过与否 / 失败位置；整个运行以一个退出码结束（0 全通过）。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `test` | `test "name" { … }` | 用例声明；块内抛错即失败 |
| `test … for` | `test "name" for [ (field: value), … ] { … }` | 参数化；每条记录的字段成为同名绑定 |
| `assert` | `assert condition: Boolean` | 唯一的断言形态；失败抛 `AssertionError` |
| `assertNear` | `assertNear(actual: Number, expected: Number, tolerance: Number = 1e-9) -> None` | 浮点比较，避免精确相等 |
| `fail` | `fail(message: String) -> None` | 无条件失败，用于不可达分支 |
| `expect error` | `expect error { … }` | 块内必须抛出错误；未抛即失败 |
| `property` | `property((a: Integer, b: Integer) => Boolean) -> None` | 按参数类型生成输入；失败时报告最小反例 |
| `snapshot` | `snapshot "name" { expr }` | 与快照文件逐字比对；首次运行写入 |
| `builtIn.modules.replaced` | `with builtIn.modules.replaced(@std/db/pool, FakePool()) { … }` | 作用域内模块整体替换 |

## 示例

```henosis
fn add(a: Integer, b: Integer) -> Integer => a + b

// 普通用例：只有布尔断言，期望与实际由表达式自己表达
test "adds" {
    assert add(1, 1) == 2
}

// 浮点比较没有内建 assertNear：把容差写进条件里（见「当前实现」）
test "average is close" {
    let actual = 0.1 + 0.2
    assert actual - 1e-9 <= 0.3 and actual + 1e-9 >= 0.3
}

// property：输入由类型生成，失败时报告最小反例
test "addition is commutative" {
    property((a: Integer, b: Integer) => add(a, b) == add(b, a))
}

// 快照：与同名 .snap 文件逐字比对；首次运行需要 --update 写入
snapshot "rendered report" {
    print("report: {add(1, 2)}")
}
```

## 当前实现（2026-12-02）

> 上半部分是 **API 承诺**。解释器里真正能跑的是下表 ✅ 的四种语法；❌ 的条目只存在于设计与函数表。

| 构造 | 状态 |
|---|---|
| `test "name" { … }` | ✅ 由 `henosis test` 执行；`henosis run` 下整块跳过 |
| `assert condition` | ✅ 失败即用例失败，报出行号与期望 |
| `property(lambda)` | ✅ 按参数类型生成输入；通过时打 `PROPERTY` 标签 |
| `snapshot "name" { … }` | ✅ 捕获块内 `print` 输出，与 `<文件>.snap` 逐字比对；首次运行要 `--update` |
| `assertNear(actual, expected, tolerance)` | ❌ open: 没有这个函数（调用报「未定义的函数 assertNear」）。把容差写进 `assert` 的条件里 |
| `test "name" for [ (field: value), … ]` | ❌ open: 参数化未实现（记录字段不会成为绑定，报「未定义的变量」） |
| `expect error { … }` | ❌ open: 整条语法未实现（报「该表达式在解释器中尚未实现」） |
| `fail(message)` | ❌ open: 没有这个函数 |
| `builtIn.modules.replaced(module, fake)` | ❌ open: 未实现 |
| `--filter` / `--update-snapshots` | ❌ 不存在；CLI 只有 `henosis test [--update] [<路径>…]` |

## 边界（不做什么）

- 不提供 mock / spy / stub 库：替身只有 `builtIn.modules.replaced` 一条路，不做调用计数与参数录制。
- 不做断言匹配器链（`expect` 返回可链式匹配对象那类形态）：比较由运算符表达，断言只接受 `Boolean`。
- 不做覆盖率、基准、报告格式转换 —— 归 `henosis test` 的 CLI 参数与 CI 工具，不是库 API。
- 不做快照的 diff 展示与版本管理：只比对文件，更新由 CLI 的 `--update` 触发。
- 不做网络与 UI 的端到端驱动 —— 归 `extra/e2e`；本模块只跑进程内的语言代码。
- 不做测试发现、排序与并行调度 —— 由 CLI 决定，避免库与 CLI 两套执行模型。

## 待定

- 断言是表达式还是语句（示例 16 的 open 项）；若是表达式，`assert` 的返回值类型待定。
- 快照默认位置与命名（`__snapshots__/<文件>/<名称>.snap` 只是候选）。
- `property` 的生成器范围、可复现种子从哪来（CLI 参数还是 `test` 块选项）。
- `test` 块能否返回 `Result` 以参与 `?` 传播（当前：块内自行 `switch` 处理）。
