# 交付摘要：VS Code 扩展层功能同步（六阶段完成）

> 2026-11-29。按 `docs/vscode-feature-sync-plan.md` 执行完毕。**等你亲手验收。**

## 一、六个阶段的提交

| 阶段 | 内容 | 提交 |
|---|---|---|
| 1 | `CheckError` 加 `end`+`code`，诊断接 `check` | `8b675b0` |
| 2 | `type_at` + hover 显示推断类型 | `81ebb13` |
| 3 | `inlayHint` | `cb1cbda` |
| 4 | 扩展侧 UI（状态栏 / 命令 / 配置） | `0cf509f` |
| 5 | `documentHighlight` + `typeDefinition` | `6dd8684` |
| 6 | `CallTyper` 缓存（性能）+ 文档 | `9cd001c` + `179bc04` |

## 二、你在 VS Code 里应该能看到什么

### 2.1 红波浪线终于有类型错误了

改前：只有 `lint` 的风格问题（未使用变量、命名规则）。

改后：`check` 的语义错误也会显示——**精确覆盖出错的代码段**，不是一条竖线。

```henosis
record User {
    name: Text
}
let u = User(name: "ada")
print(u.nme)        // ← 这里会红：类型 User 没有成员 nme
```

### 2.2 鼠标悬停显示推断类型

```
```henosis
fn greet(u: User) -> Text
```

---

推断类型：`Text`
```

六类位置都覆盖：成员访问、调用结果、无注解绑定、无注解形参、算术、列表/Map 字面量。

**推断不出来时不显示那一行**（不显示 `Unknown`）。

### 2.3 inlayHint：不用动鼠标就能看到类型

```henosis
let ada = User(name: "ada")     // ada: User ← 灰字
fn takes(x) { x }                // x: Integer ← 灰字（从调用点回填）
```

可以在设置里关掉 `henosis.inlayHints.enabled`——**关掉后不发请求**，不是发出去再丢弃。

### 2.4 状态栏 + 命令

| 入口 | 效果 |
|---|---|
| 状态栏（右下） | 光标处的推断类型，如 `$(symbol-class) User` |
| `Henosis: Show Type at Cursor` | 用只读虚拟文档打开完整 hover 内容（键盘可达） |
| `Henosis: Run Tests` | 跑 `henosis test`，输出进独立通道 |

### 2.5 光标停在符号上会自动高亮同名引用

`documentHighlight`——不用按任何键，VS Code 自动做。

### 2.6 「跳到类型定义」

`let ada: User` 上的 `User` → 跳到 `record User` 的声明。

## 三、性能

同一台机器、同一脚本、真 stdio、debug 构建、17.5 KB / 500 行文件、N=200、中位数：

| 能力 | 修复前 | 修复后 | 倍数 |
|---|---|---|---|
| **hover** | 163.36 ms | **2.60 ms** | 63× |
| **typeDefinition** | 142.11 ms | **0.139 ms** | 1022× |
| **inlayHint** | 155.49 ms | **0.561 ms** | 277× |

「修复前」不是引用旧数字，是**当场从 `HEAD` 导出源码另建二进制**用同一脚本测的。

根因：`check::type_at` 每次请求新建全文件 `CallTyper`。
修法：把它收进 `DocAnalysis`，与 AST **同一份源码、同一时刻构建、同一机制失效**。

## 四、验证（我亲自跑过）

| 项 | 结果 |
|---|---|
| 全量 `cargo test` | **939 passed / 0 failed / 0 ignored**，EXIT=0 |
| `three-way.ps1` | **40 / 40** |
| `format --check examples` | 0 违规 |
| `lint examples/runnable` | 0 条诊断 |
| 扩展 `typecheck` | 0 错误 |
| 扩展 `check:lsp` | **39 / 39** |
| 扩展 `check:typeui` | **41 / 41** |
| 扩展 `check:degradation` | 8 个子脚本全绿 |

## 五、每个阶段都做了负向实测

| 阶段 | 负向实测 |
|---|---|
| 1 | 去掉诊断合并 → 2 条转红 |
| 2 | 改成全局 `env`（不用函数作用域）→ 2 条转红 |
| 3 | 去掉 `is_concrete()` → `List<?>` 漏出来，转红 |
| 4 | 改坏 markdown 提取正则 → `run-typeui` 36/41、`check:lsp` 34/35 |
| 5 | ① highlight 不含声明 ② 泛型猜内层 ③ 拿掉缓存——三次都转红 |
| 6 | ① source 比较恒命中 → 单测红 ② hover 走回重建 `CallTyper` → 性能测试红（打印冷 245ms / 热 104ms） |

## 六、你验收时建议看的

| # | 看什么 | 怎么看 |
|---|---|---|
| 1 | **inlayHint 的视觉** | 打开一个无注解的 `.henosis` 文件，看灰字类型是否干扰阅读 |
| 2 | **状态栏** | 移动光标，看右下角类型是否跟着变、150ms 去抖是否顺滑 |
| 3 | **诊断精度** | 故意写个类型错误，看波浪线是否覆盖出错的表达式（不是一条竖线） |
| 4 | **hover** | 悬停在 `u.name`、`greet(ada)`、`ada` 上，看「推断类型」那一行 |
| 5 | `henosis.inlayHints.enabled = false` | 看 inlayHint 是否消失，且**不产生 LSP 请求**（可用日志确认） |

**我只能验证 JSON 结构与测试断言，实际视觉效果要你亲手看。**

## 七、已知遗留

| # | 项 | 状态 |
|---|---|---|
| 1 | 函数返回类型 hint（`-> Text` 灰字） | **没做**。位置能定，但仓库没有「从函数体推返回类型」的机制，硬做会造成 inlayHint 与 hover 口径不一致 |
| 2 | `type X = A | B` 跳不到别名 | 别名本身不在符号表里（`documentSymbol` / hover 同样看不到），属既有缺口 |
| 3 | 跨文件 references / rename / typeDefinition | 依赖 `modules::load_graph` 的跨文件索引，是独立一块 |

## 八、提交状态

**全部在本地 `main`，未 push。** 等你验收通过后再决定是否推送。