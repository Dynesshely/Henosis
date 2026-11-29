# 方案：VS Code 扩展层用上全部能力（完整版）

> 2026-11-29。**不含妥协项**。每一处取舍都按「最好」定，工作量只作参考不作约束。
> 本文只做方案，等你批准后执行。

## 零、一句话结论

**缺口不在扩展侧，在服务端。**

`editors/vscode/src/client.ts` 明确写着「不注册任何 middleware，服务端返回的必须原样透传」，
所以扩展侧不需要为任何标准 LSP 能力写代码——服务端实现并声明了，VS Code 自动转发。

真正的问题是：**服务端有大量能力，但一个都没接进 LSP**。

| 能力 | 服务端 | LSP | 用户能看到吗 |
|---|---|---|---|
| 语义检查（类型错误、重载决议、`?` 传播、重复定义、元组长度） | `check::check` **已 pub** | ❌ 未接入 | **不能** |
| 类型推断 | `TyEnv` / `infer_vty` / `CallTyper` | ❌ 全私有 | **不能** |
| hover 的表达式推断类型 | 数据在 `check` 里 | ❌ 只显示声明形态 | **不能** |

**所以本方案的五件事都是「把已有的东西接出来」，不是「新造能力」。**

## 一、盘点（有实测依据）

### 1.1 服务端已实现的 15 个 LSP 方法

```
didOpen  didChange  didClose   completion  hover        definition
documentSymbol      foldingRange        codeAction   formatting
semanticTokens/full publishDiagnostics  signatureHelp
references          rename + prepareRename
```

### 1.2 诊断只有 `lint`

`lsp.rs:579` 的 `diagnostics_notification`：

```rust
let items: Vec<Json> = lint::lint(&text)   // ← 只有 lint，没有 check
```

而 `check` 能报、现在**一条都显示不出来**的：

| 错误类别 | 实现 |
|---|---|
| 实参类型不匹配 | `check_call_types` |
| 重载决议失败（带候选列表） | `signatures_for` / `check_call` |
| switch 分支类型不符 | `check_switch_pattern_types` |
| 重复定义 | `partition_errors` |
| 元组长度不符 | `tuple_errors` |
| 成员不存在 | 类型成员检查 |

### 1.3 `CheckError` 的结构缺陷

```rust
pub struct CheckError {
    pub start: usize,   // 只有起点
    pub message: String,
}
```

**没有 `end`、没有 `code`。** 后果：

1. 波浪线只能画成**零宽**（一条竖线），用户看不出错误覆盖哪段代码；
2. 无法按类别过滤 / 抑制（没有 `code`）；
3. 与 `lint::Diagnostic`（有 `line/column/length/severity/code`）**形状不一致**，合并时要各写一套。

**本方案要把这三个缺陷全部修掉，不做零宽的妥协。**

可行性已核实：

- `Node { start, end }` 都有；
- 24 个 `CheckError` 构造点**全在 `check.rs`**，其中 13 个已经是 `node.start` / `call.start`，直接换成 `node.end` 即可；
- 其余 11 个逐个按语义定 `end`（大多也有节点在手）。

### 1.4 类型推断的内部结构

```rust
fn infer_vty(node: &Node, env: &TyEnv) -> Vty   // 纯函数
struct TyEnv { vars, fns, fields, named_types, ... }
struct CallTyper { env: TyEnv, scopes: HashMap<usize, TyEnv>, owners }  // pub
```

**一个关键技术点**：`infer_vty` 对 `Name` 直接查 `env.vars`，**不区分作用域**。
而 `CallTyper` 已经为每个函数造了带形参的环境（`scopes`）。

所以要做**精确**的推断，必须复用 `CallTyper::scopes`，不能只用全局 `env`——
否则 `fn f(x) { x }` 里的 `x` 会拿到别的函数的同名变量类型。

## 二、六个阶段

### 阶段 1：`CheckError` 结构升级 + 诊断完整接入  ✅ **已完成**（`8b675b0`）

> **实测修正了方案的两处**：
>
> 1. **构造点是 23 个不是 24 个**——`grep 'CheckError {'` 的 24 处含结构体定义本身；
> 2. **四处数据源不是正交的**——`check::check` 内部已含 `check_partitions` + `tuple_errors`，
>    按方案再单独加会产生 **7 条同位置同消息重复**（实测）。所以合并只取 `lint`（剔除 `code=="check"`）+ `check::check`。
>
> **重叠实测**：examples 75 个文件（方案写 73），check × lint 同位置重叠 **0**；三元组碰撞 7 次全是同消息。
>
> `CheckCode` 22 个变体、无 `Default`、无 `..`；23 处逐个显式给 `end` + `code`。
> 其中 2 个（`E-ANNOTATION` / `E-RETURN`）按「最小错节点」把起点改到初值/尾部表达式——
> 理由是整条声明/整个函数体太宽，取舍写进了提交信息。
>
> 验收：`tests/lsp_stdio.rs` 3/3（真 `Command::new` + stdio）、负向实测 2 条转红、全量 test EXIT=0、three-way 40/40。

**这是地基，必须先做。**

#### 1a. 结构升级

```rust
pub struct CheckError {
    pub start: usize,
    pub end: usize,           // 新增：真实长度，不是零宽
    pub code: CheckCode,      // 新增：错误类别（可过滤、可抑制）
    pub message: String,
}
```

`CheckCode` 是一个枚举（不是字符串），每条一个变体：

```rust
pub enum CheckCode {
    UnknownMember,      // 类型没有成员 X
    ArgTypeMismatch,    // 实参类型不匹配
    UnknownParamName,   // 没有名为 X 的形参
    Arity,              // 实参个数不对
    OverloadNoMatch,    // 重载决议失败
    DuplicateDecl,      // 重复定义
    TupleLength,        // 元组长度不符
    SwitchPattern,      // switch 分支类型不符
    // … 按实际构造点补齐
}
```

**为什么用枚举而不是 `&'static str`**：编译器能保证穷尽——
新增一个构造点忘了给 code 就编不过。今天反复出现的「漏一处」正是靠这种机制防的。

#### 1b. 24 个构造点全部改

逐个改，不遗漏。`cargo build` 会逼出所有漏的（因为多了两个必填字段）。

#### 1c. 诊断合并

`publishDiagnostics` 的数据源从 1 个变成 4 个：

```rust
lint::lint(&text)                       // 风格（warning / info）
+ check::check(&root, &table)           // 语义错误
+ check::partition_errors(&root)        // 重复定义
+ check::tuple_errors(&root)            // 元组长度
```

**合并规则**：

| 项 | 规则 |
|---|---|
| 排序 | 按 `start` 升序，同起点按 `code` 排序（稳定） |
| 去重 | `(start, end, code)` 三元组相同 → 只留一条 |
| severity | `check` → `Error`；`lint` → 它自己的 severity |
| `code` | `check` 用 `CheckCode` 的稳定短名（如 `E-MEMBER`）；`lint` 用它已有的 |

**实现前必须先跑一次对比**：`check` 与 `lint` 是否有重叠规则（比如「未使用变量」两边都报）。
如果有，去重规则要能识别——这是本阶段唯一的未知项，我会先用一个对比脚本扫 73 个 examples 拿到真实重叠情况。

### 阶段 2：类型推断暴露 + hover 显示  ✅ **已完成**（`81ebb13`）

> **`type_at` 的实际签名比方案细化**：`type_at(src, parsed, byte) -> Option<InferredType { text, start, end }>`
> ——因为 `Node` 只有 **token 下标**（不是字节），byte→节点必须借 token 表 + 源码。
>
> **定位策略四步，顺序不能换**：
> 1. token 下标 → 字节区间，取**最内层**包含该字节的节点链；
> 2. 沿链记住所在 `Fn` 起点，用 `CallTyper.scopes[owner]`（**不是**全局 `env`）；
> 3. **只允许一处往外爬**：最内层是调用点被调名时，外层 `Call` 的返回类型才是答案；其余不爬（否则 `u` 会显示成 `u.name` 的类型）；
> 4. 只有整棵树 `is_concrete()` 才返回。
>
> **六类位置的实际输出**（真 stdio 抓的）：`u.name`→`Text`、`greet(ada)`→`Text`、`ada`→`User`、`fn takes(x)` 的 `x`→`Integer`、`a + 1`→`Integer`、`[1,2,3]`→`List<Integer>`、`{ "k": 1 }`→`Map<Text, Integer>`。
>
> **负向实测**：把 `env_for(owner)` 改成 `env_for(None)` → 2 条转红（`x` 拿到 `Text` 而非 `Integer`）。
>
> **额外实现**：无注解形参从调用点回填（`infer_param_types_from_calls`），只在 `type_at` 里调用，`CallTyper::new()` 口径不变 → 后端零影响。

#### 2a. 暴露推断入口

```rust
// check.rs
pub fn type_at(root: &Node, byte: usize) -> Option<String>
```

内部：

1. 造 `CallTyper`（它已经算好了每个函数的作用域环境与 owner）；
2. 找到**包含 `byte` 的最内层表达式节点**；
3. 用该节点的 owner 对应的 `TyEnv` 调 `infer_vty`；
4. `Vty` → 字符串（复用 `vty_of_type_text` 的反向展示逻辑）。

**不新建推断实现**——只是给 `infer_vty` 一个正确的 `env`。

#### 2b. hover 追加推断类型

渲染形态（**这版不含妥协**）：

````
```henosis
fn greet(u: User) -> Text
```

---

推断类型：`Text`

返回：`hi_text`　　签名：`(u: User) -> Text`
````

**为什么单起一段而不是塞进签名**：

签名描述「声明是什么」，推断描述「这里是什么」——两个不同语义。
塞在一起就是 0037 那次的错误（同一处显示两个东西，用户分不清）。

**推断失败时怎么办**（关键取舍，不做静默）：

| 情况 | 显示 |
|---|---|
| 推断成功 | `推断类型：`T`` |
| 推断为 `Vty::Unknown` | **不显示这一行**（未知不是信息，显示 `Unknown` 是噪音） |
| 该位置没有符号也没有表达式 | 回落到既有的内建词表 / 返回 `null` |

#### 2c. 必须覆盖的四类位置

| 位置 | 期望 |
|---|---|
| 成员访问 `u.name` 的 `name` | `Text` |
| 调用结果 `greet(ada)` 的 `greet` | `Text`（返回类型） |
| 无注解绑定 `let ada = User(...)` 的 `ada` | `User` |
| 无注解参数 `fn f(x)` 的 `x` | 调用点实参类型 |
| 算术表达式 `a + 1` | `Integer` / `Number`（按 `infer_vty` 的算术规则） |
| 列表 / Map 字面量 | `List<T>` / `Map<K, V>` |

### 阶段 3：`inlayHint`  ✅ **已完成**（`cb1cbda`）

> **`range` 做的是真剪枝，不是返回前筛选**：
> ① `position_to_byte` 换成字节区间 → ② 递归遍历时节点与请求区间不相交就**整棵子树 return**（连类型都不推）→
> ③ 插入点再判一次 → ④ **只限制「报哪些」，不限制「拿谁推类型」**（范围外的调用点照旧参与形参回填）。
>
> **方案与任务的一处矛盾**：方案写 `paddingLeft: true`，任务写 `false`。**按任务执行**——
> label 里已有空格，再加 padding 会多一列。方案此处作废。
>
> **返回类型 hint 没做，理由是实质性的**：
> 位置其实能定（参数表 `)` 之后），**真正障碍是本仓库没有「从函数体推返回类型」的机制**——
> `infer_vty` 对 `Call` 只读声明处的标注，未注解函数的返回类型两侧都是 `Unknown`。
> 硬从 `=> expr`/`return` 推，会出现「inlayHint 说 `-> Integer`、hover 说推不出来」的分歧，
> 违反「宁可漏报，不许两处说法不一致」的口径。要做对得先补返回路径推断（多 return 收敛、分支、递归），是独立一步。
>
> 负向实测：删掉 `is_concrete()` → `List<?>` 这种半成品漏出来，测试转红。

`textDocument/inlayHint` 是 VS Code 显示推断类型的主流方式，比 hover 常驻。

| 项 | 做法 |
|---|---|
| 声明 | `inlayHintProvider: { resolveProvider: false }` |
| 显示什么 | ① 无注解绑定的类型（`let ada` 后面灰字 `: User`）② 无注解函数返回类型（`-> Text`） |
| 不显示什么 | 已注解的（重复）｜`Unknown` 的（噪音） |
| padding | `paddingLeft: true`（贴在前一个 token 后） |
| 性能 | 只算**请求范围**内的节点，不全文件扫 |

**为什么不妥协**：hover 需要鼠标动，inlayHint 是「看一眼就知道」——这是两种不同场景，都要有。

### 阶段 4：扩展侧 UI  ✅ **已完成**（`0cf509f`）

> **4b 用了只读虚拟文档**（`TextDocumentContentProvider`，scheme `henosis-hover-type:`），理由：
> `showInformationMessage` 会截断且代码块渲染差；untitled 文档可编辑、会留脏标记。
>
> **4c 的「关掉就不请求」靠 middleware 不调用 `next`**：
> `LanguageClient` **没有**现成开关（`InlayHintsFeature.initialize` 只要服务端声明就注册 provider），
> 唯一拦截点是 middleware；关闭时直接 `return []` 且**不调 `next`** → JSON-RPC 请求根本不产生。
> 每次调用重读配置，立即生效。
>
> **4d 复用了 `tasks.ts` 整套组织**（`activeDocument` / `resolveSettings` / `ensureExecutable` / `workingDirectory` /
> `terminalCommand`），只新增 `testArguments()` 与「输出去独立通道」这一条差异。
>
> **额外钉住了「解析自己输出」的静默失效风险**：`lsp-smoke` 从 `src/typeAtCursor.ts` 抽出正则，
> 对着**真服务端** hover 断言——服务端改 Markdown 或扩展改正则，任一边都会让 `check:lsp` 变红。
>
> 验收：`typecheck` 0、`check:lsp` 35/35、`check:degradation` 全绿、`check:ux` 7 脚本全绿（新增 `run-typeui.mjs` 41 项）；
> 负向实测：改坏正则 → `run-typeui` 36/41、`check:lsp` 34/35。

| 项 | 内容 |
|---|---|
| 4a | **状态栏**：光标所在处显示推断类型（`$(symbol-class) User`），点击执行 4b |
| 4b | **命令** `henosis.showTypeAtCursor`：把 hover 的完整 markdown 弹出来（键盘可达） |
| 4c | **配置项** `henosis.inlayHints.enabled`（默认 `true`）+ `henosis.statusBar.showType`（默认 `true`） |
| 4d | **命令** `henosis.runTests`：调 `henosis test`，输出进独立通道 |
| 4e | **能力表同步**：`CAPABILITY_PROVIDERS` 加 `inlayHintProvider` 等；`run-capabilities.mjs` 与 `lsp-smoke` 自动覆盖 |
| 4f | **文档**：`editors/vscode/README.md` 补新命令与配置项 |

**4a 的刷新策略**：跟随 `onDidChangeTextEditorSelection`，**加 150ms 去抖**（否则每次移动光标都请求 LSP）。

### 阶段 5：两个 LSP 标准能力  ✅ **已完成**（`6dd8684`）

> **两处都是复用，没有第二份实现**：新增文档级 `DocAnalysis`（AST + 符号表 + `resolve`）挂在 `ServerState`，
> `references` / `definition` / `typeDefinition` / `documentHighlight` 全部改走它——**原先每个请求都 parse+collect+resolve 一次**。
>
> `documentHighlight`：复用 `symbol_at_position` + `occurrence_spans`，`kind` 恒报 `1`（不猜读写）；
> **`include_declarations = true` 写死**——LSP 规范里它没有开关，声明必须在结果里。
>
> `typeDefinition`：两种落点（光标在类型名上 → 走 `definition`；否则 → `type_at` 推断 + `base_type_name`；
> 泛型 `List<Integer>` 的基础名是内建 `List` 无声明 → **`null`，不猜内层**）。
>
> **性能实测**（真 stdio / 真 JSON-RPC，N=200，debug，17.5 KB）：
> `references` 改前 **19.1 ms** → 改后 **0.074 ms**；`documentHighlight` 热 0.110 ms；
> **但 `typeDefinition` 仍 139.5 ms、hover 仍 161.9 ms**——根因是 `type_at` 每次新建全文件 `CallTyper`。
> 阶段 5 如实报告了这个数字，**没有粉饰**，留给阶段 6 修（**阶段 6 已修**：`CallTyper` 收进
> `DocAnalysis`，hover → 2.60 ms、typeDefinition → 0.139 ms，见下节）。
>
> 负向实测 3 次（highlight 不含声明、泛型猜内层、拿掉缓存）。
>
> **附带发现（未修，超出边界）**：`type X = A | B` 的别名本身不在符号表里，typeDefinition 跳不到类型别名。

| 能力 | 价值 | 复用 |
|---|---|---|
| `textDocument/documentHighlight` | 光标停在符号上时，高亮同文件所有引用（VS Code 自动做的，不需要额外按键） | 直接复用 `references` 的实现 |
| `textDocument/typeDefinition` | 跳到「类型的定义」（`let x: User` 上的 User） | 复用 `definition` 的符号表 |

**为什么列进来**：它们都是「编辑器里几乎人人会用到」的能力，而且**实现成本低**（复用已有代码），
不做的话「用上全部功能」就还差一截。

### 阶段 6：验收与文档  ✅ **已完成**（`9cd001c` 性能修复 + 本次文档提交）

> **`CallTyper` 收进 `DocAnalysis`**：`check::type_at` 原先每个请求 `CallTyper::new` +
> `infer_param_types_from_calls` 各扫一遍整棵树；现在 `CallTyper::for_analysis` 与 AST
> 同源同时刻构建、**同一时刻失效**，hover / inlayHint / typeDefinition 全部复用。
> 后端重载决议仍走 `new()`（不含调用点回填），生成代码的口径不变。
>
> **性能实测**（真 stdio、debug、17.5 KB、N=200，中位数）：
>
> | 能力 | 阶段 5 | 阶段 6 | 倍数 |
> |---|---|---|---|
> | `hover` | 161.9 ms | **2.60 ms** | 62× |
> | `typeDefinition` | 139.5 ms | **0.139 ms** | 1000× |
> | `inlayHint` | 155.5 ms | **0.561 ms** | 277× |
>
> **缓存正确性**：didChange 后 hover 的推断类型必须跟着变（形参类型只从调用点回填，
> 改实参类型就换）；另有「只改 `docs`、不发 didChange」的 source 逐字比较兜底测试。
> 两条都做过负向实测（无视 source 比较 / hover 走回重建 `CallTyper` 都会红）。
>
> **文档**：`docs/ecosystem/lsp.md` 补齐三项能力 + 悬停的「推断类型」约定 + inlayHint
> 约定 + 文档级分析缓存；`docs/architecture.md` / `docs/roadmap.md` 同步；
> `editors/vscode/README.md` 补两项能力。

## 三、五个需要判断的取舍（我已决定）

| # | 问题 | 决定 | 理由 |
|---|---|---|---|
| 1 | 顺序 | **1 → 2 → 3 → 4 → 5** | 阶段 1 是地基（`CheckError` 结构），阶段 2 依赖它；阶段 3/5 依赖阶段 2 的推断入口；阶段 4 依赖服务端全部就绪 |
| 2 | inlayHint 做不做 | **做** | hover 要鼠标、inlayHint 不用；两种场景都要覆盖 |
| 3 | hover 渲染形态 | **单起一段「推断类型」**，不塞进签名 | 声明形态与推断类型是两个语义 |
| 4 | range 零宽还是精确 | **精确**——`CheckError` 加 `end` | 零宽在 VS Code 里就是一条竖线，用户看不出错误覆盖哪段 |
| 5 | `check` 与 `lint` 重叠 | **先扫 73 个 examples 拿真实重叠，再定去重规则** | 不拍脑袋定规则 |

## 四、约束

| # | 约束 | 来源 |
|---|---|---|
| 1 | 能力全部内建在 `henosis` 可执行文件里，**绝不在 TS 里复制类型规则** | `AGENTS.md` 硬性 |
| 2 | 不新建第二份事实源——`TyEnv` / `infer_vty` 是唯一推断实现 | 今天反复的教训 |
| 3 | 推断不出来就不显示，**不显示 `Unknown`** | 明确报错 > 静默降级 |
| 4 | `CheckCode` 用**枚举**不用字符串 | 让「漏一个 code」编不过 |
| 5 | 每阶段独立提交，带路径、GPG 签名、不 push | `AGENTS.md` |

## 五、验收标准（每阶段同一套）

| 项 | 要求 |
|---|---|
| 真 stdio | `henosis lsp --stdio` 发请求断言响应（不是只跑单元测试） |
| **负向实测** | 故意改坏，确认测试会红（今天 5 个 agent 都做过） |
| 全量 test | `cargo test` EXIT=0，0 ignored |
| `three-way.ps1` | 40/40 不回归 |
| format + lint | 0 违规 / 0 诊断 |
| 扩展侧 | `npm run typecheck` + `check:lsp` + `check:degradation` |
| 视觉验证 | inlayHint / hover 的实际渲染——**我只验证 JSON 结构，视觉由你确认** |

最后一条要说明：**我不会用模拟键鼠或截图自动化去「看」inlayHint 长什么样**。
我能验的是「LSP 响应里有这几条 hint、位置正确」；
**实际显示效果要你在 VS Code 里看一眼**——这是本方案唯一需要你亲手确认的环节。

## 六、规模

| 阶段 | 内容 | 估计 |
|---|---|---|
| 1 | `CheckError` 结构 + 24 个构造点 + 诊断合并 | 2 轮，约 500 行 |
| 2 | `type_at` + hover 渲染 + 六类位置 | 2-3 轮，约 600 行 |
| 3 | `inlayHint` | 1-2 轮，约 350 行 |
| 4 | 扩展侧 UI（命令 / 状态栏 / 配置 / 文档） | 2 轮，约 500 行 TS |
| 5 | `documentHighlight` + `typeDefinition` | 1-2 轮，约 400 行 |
| 6 | 收尾验证 + 文档 | 1 轮 |

**合计 9–12 轮。** 每轮独立可验收，可随时叫停。

## 七、不在本方案内（附理由）

| 项 | 理由 |
|---|---|
| 跨文件 references / rename | 依赖 `modules::load_graph` 的跨文件索引，是 `lsp-references-plan.md` Step 4 的独立一块 |
| `callHierarchy` | 同上，需要跨文件调用图 |
| `workspaceSymbol` | 同上 |
| WASM 第二期 | 与编辑器无关 |
| 14 个语言未实现 | `examples-coverage-audit.md`，语言层不是编辑器层 |