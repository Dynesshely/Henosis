# L3 方案：references / rename / signatureHelp 的符号解析

> 2026-11-28 依据 HEAD `2e6d91a` 写成。只读调研的产物，**未改动任何 `crates/` 代码**。
> 本文只回答「怎么落地、先做什么」；LSP 的**接口契约仍以 [ecosystem/lsp.md](ecosystem/lsp.md) 为单一事实源**，
> 实现完成后把状态行写回那里，不要把契约漂移到本文。目标层定义见 [long-term-plan.md](long-term-plan.md) 的 L3。
>
> 文中的「探针 pN」指本次调研在 `target/probe-l3/` 下临时建的样例文件、用 `henosis parse` / `symbols` /
> `resolve` 与一次真 stdio 的 `henosis lsp --stdio` 实测（**采样后已删除**）；关键输出已摘录在正文里，
> 结论可照着重跑复现。
>
> 行号以 HEAD `2e6d91a` 为准。`crates/henosis/src/main.rs` 正被另一个会话改动，引用该文件时以函数名
> （`run_symbols` / `run_resolve`）为准而不是行号。

## 0. 结论先放前面

| 顺序 | 做什么 | 依赖 | 是否改文件内容 |
|---|---|---|---|
| Step 0 | 修位置换算 + 抽出「声明名位置」+ `Resolved` 带位置 | 无 | 否（纯前端，不动 LSP 行为） |
| Step 1 | `signatureHelp` | Step 0（只需要声明名位置可用） | 否（只读） |
| Step 2 | `references`（单文件） | Step 0 + Step 1 的「调用点识别」 | 否 |
| Step 3 | `rename`（单文件） | Step 2 | **是**（WorkspaceEdit） |
| Step 4 | 跨文件 references / rename | Step 2 + `modules::load_graph` 索引 | **是** |

三者**不是并列关系**：`signatureHelp` 独立可做；`references` 是 `rename` 的硬前置；
跨文件是单文件的硬前置。**先做 `signatureHelp`**——它只读、不产生编辑、不依赖跨文件，
是三个里唯一「做坏了也只是提示不准」的一项。

一条对 L3 进入条件的更正意见：`long-term-plan.md` 把 L3 的进入条件写成「L1 完成」，
理由是「MIR 才是唯一语义来源」。但 `references` / `rename` 依赖的是**前端**的
`parser` / `symbols` / `check`，而 L1 剩下的「退役旧直译」只删后端（`cbackend.rs` / `llvm.rs`，
**两者已在 `fbb2e99` 删除**；现行后端是 `ir_to_c.rs` / `ir_to_llvm.rs`），
**不动前端**。所以 L3 真正的进入条件不是 L1，而是本文的 Step 0：名字解析只有一处实现。
这条建议由仓库所有者决定是否写回 `long-term-plan.md`。

---

## 1. 现状：12 个方法各自的数据来源

> 计数口径与 [long-term-plan.md](long-term-plan.md) L3 一致：`didOpen` / `didChange` / `didClose` /
> `formatting` / `semanticTokens` / `foldingRange` / `codeAction` / `hover` / `completion` /
> `definition` / `documentSymbol` / `publishDiagnostics` 共 12 个。下表把生命周期方法`initialize` 等也列出来，
> 只是为了说明它们不参与符号解析。

### 1.1 总表

| 方法 | 数据来源 | 每次请求重新解析？ | 位置 |
|---|---|---|---|
| `initialize` / `initialized` / `shutdown` / `exit` | 静态能力表（手写） | — | [lsp.rs:154](../crates/henosis/src/lsp.rs) |
| `didOpen` / `didChange` / `didClose` | `ServerState.docs`（uri → **原文**）+ `lint::lint` | 是（lint 内部 parse） | [lsp.rs:239](../crates/henosis/src/lsp.rs) |
| `publishDiagnostics` | `lint::lint(&text)` → `lint_with_path(src, None)` | 是 | [lsp.rs:475](../crates/henosis/src/lsp.rs) |
| `textDocument/formatting` | `fmt::format_source` / `+normalize_spacing+reindent` | 是 | [lsp.rs:265](../crates/henosis/src/lsp.rs) |
| `semanticTokens/full` | `semantic::tokens_data`（自己的扫描器，UTF-16 正确） | 是 | [semantic.rs:88](../crates/henosis/src/semantic.rs) |
| `foldingRange` | `lexer::lex` 的括号配对 | 是 | `lsp.rs:529` |
| `codeAction` | `lint::lint` + **按源码行文本猜名字** | 是 | `lsp.rs:563` |
| `hover` | 多词搭配表 → `parse`+`symbols::collect` → `find_symbol` → 内建词法回落 | 是（parse + collect 各一次） | `lsp.rs:321` |
| `definition` | `parse`+`symbols::collect` → `find_symbol` → `find_imported_symbol` | 是（跨文件还要读盘再 parse） | `lsp.rs:356` |
| `documentSymbol` | `parse` 后取**顶层** children | 是 | `lsp.rs:1260` |
| `completion` | `completion::complete(text, line, **字节列**)` | 是 | `lsp.rs:398` |

### 1.2 三个具体问题的答案

**（1）`definition` 怎么定位符号？用 `symbols.rs` 还是自己扫？**

用 [symbols.rs](../crates/henosis/src/symbols.rs) 的 `collect`（**定义表**），但**没有**用 `symbols::resolve`（名字解析）。
定位规则是 `lsp.rs` 自己的 `find_symbol`（`lsp.rs:729-796`）：

1. 按名字全表过滤；一个都没有时再按 0004 首字母折叠重试（`getName` → `GetName`）；
2. 按 `symbol.start` 排序，取**声明位置在光标之前、且最靠后**的那一条；一条都没有就取第一条。

所以它是「**声明顺序上的就近猜测**」，不是作用域解析，也不判断光标处的名字是不是一次调用。
`symbols::resolve` 没被 `definition` 用，只在 `check` / `lint` / `stats` / `resolve` CLI 里用——
这意味着**声明表只有一份（好消息），名字解析已经有一份而 LSP 没用它（这才是缺口所在）**。

**（2）`hover` 的类型信息从哪来？**

从 `symbols::Symbol` 上**收集时就算好**的字段：`type_display`（`symbols::type_display_of` 渲染泛型 / `?` / 装饰）、
函数则用 `params` + `ret`、记录用 `fields`（`lsp.rs:806-850` 只负责拼 Markdown）。
**不做任何表达式类型推导**：`let x = f()` 的 hover 只能显示声明上写着的类型（没有注解就什么都不显示）。
声明里找不到时回落到内建词法表：`parser::keyword_list()` / `describe_json()` 的 `builtin_types` 与 `type_aliases` /
`stdlib_members::STD_MEMBERS` / `log::LEVELS` / `completion::BUILTIN_FNS`——**这些词表都不是手抄的**（`lsp.rs:1166-1210` 有明确注释）。

**（3）按请求重新解析，还是有缓存？**

**没有任何缓存。** `ServerState` 只有两个字段（`lsp.rs:119-124`）：

```rust
struct ServerState {
    docs: HashMap<String, String>,   // uri → 原文，仅此而已
    format_reindent: bool,
}
```

- 每个 `hover` / `definition` 各自 `parse(text)` 一次、`collect` 一次；
- `find_imported_symbol`（`lsp.rs:1224-1258`）每个请求都**重新读磁盘**、**重新 parse** 被导入的文件，
  而且**不查 `docs`**——所以别的文件在编辑器里改了没保存时，跳转看到的是磁盘旧版；
- 诊断走 `lint::lint`，与 hover 的 parse 互不复用。`lint::analyze`（`lint.rs:614`）注释写着「供 LSP 复用的解析入口」，
  但**全仓库没有任何调用方**——是死代码，会误导后来者以为已经有共享 parse。

实测成本（`henosis parse` 含进程启动与 AST 打印，粗略基准）：
`examples` 里最大的文件 3.6 KB 约 27 ms；合成 2401 行 / 41 KB 文件约 45 ms；
`resolve`（parse + collect + resolve）在同一文件上约 85 ms。**单文件量级完全够用**，
缓存只在 Step 4 的跨文件扫描时才成为必要。

**一处文档与实现不一致**（顺手记录）：[ecosystem/lsp.md](ecosystem/lsp.md) 把 `documentSymbol` 写成
「模块 → 类型 → 方法三层」，但 `document_symbols` 只遍历 `parsed.root.children`（`lsp.rs:1263-1273`），
**类型体内的字段与方法并没有输出**。references 落地时两处对「哪些是符号」的口径必须一致：
要么补齐嵌套符号，要么把 lsp.md 的描述改掉。这条应在 Step 0 一并裁定。

### 1.3 已经存在但没人用的解析能力

`henosis symbols <文件>` 与 `henosis resolve <文件>` 已经存在（[main.rs:167](../crates/henosis/src/main.rs)、`main.rs:196`），
分别打印定义表与解析结果。它们就是 L3 的**无编辑器调试面**——新能力必须能在这两个命令上验证，
否则测试只能靠手点编辑器。

---

## 2. 三个缺口：各自要什么、复用哪个模块

### 2.1 `textDocument/references`

**需要四样东西**：引用点位置（字节）、声明名位置、符号身份、跨文件映射。

| 需要 | 现状 | 复用 / 改动 |
|---|---|---|
| 声明表 | `symbols::collect` 已给出全表（含 scope / kind / start） | **直接复用**，不新增定义表 |
| 引用点（名字 → 目标声明） | `symbols::resolve` 已有，但 `Resolved` **不带位置** | `Resolved` 加一个 `start`（见下） |
| 声明**名字**的字节位置 | `Symbol.start` 指向的是**关键字** token（`fn`/`record`…） | 抽成一个函数，替换现在两处手写（见 §3.1） |
| 跨文件 | 无（`resolve` 是文件内解析） | Step 4 用 `modules::load_graph` |

**为什么 `Resolved` 必须先带位置**（`symbols.rs:43-48`）：

```rust
pub struct Resolved { pub name: String, pub target: usize }   // 只有名字与目标
pub struct Unresolved { pub name: String, pub start: usize }  // 未解析的反而有位置
```

`walk_resolve` 里 `node.start` 就在手上（`symbols.rs:114-125`），只是没往 `Resolved` 里放。
加一个 `start: usize` 是**纯增量**：现有调用方只读 `.name` / `.target`
（`check.rs:565-572`、`main.rs:211-213`、`tests/corpus.rs:227`），构造点只有 `symbols.rs` 一处。

顺带能修一个**真 bug**：`check_call` 用 `resolution.resolved.iter().find(|r| r.name == name)` 找目标
（`check.rs:565-572`），**按名字取第一个匹配**，不管位置。实测（探针 p2）：

```text
fn size() -> Integer => 1
fn g() {
    let size = 2
    print(size)
    print(size())
}
```

`henosis resolve` 输出：

```text
size             -> binding  scope 2
size             -> binding  scope 2      ← 第二处是 size() 的调用点，却绑到了局部变量
```

于是 `check_call` 拿到 `kind != "fn"` 就 `return`，**重载决议与实参检查被静默跳过**。
带位置的 `Resolved` 让这里可以按 `node.start` 精确匹配。

**不能复用 `lower::names_used_in_functions`**（`lower.rs:45-71`）：它是**名字集合**，没有位置、没有作用域、
并且源码注释就写着「属于**保守**判断……别把它当成精确的作用域分析」（`lower.rs:57-59`）。
它服务的是「顶层变量要不要提升成全局」，用途完全不同；拿它做 references 就是拿一份保守统计冒充精确解析。

**`check.rs` 的「符号表」不是第二个来源**：`check::check(root, &table)` 收的就是 `symbols::collect` 的产物
（`check.rs:185-186`）。但 `check.rs` 里有**第二个解析器**——`type_of` + `check_member`（`check.rs:366-437`），
用「名字 → 最后一个带类型注解的符号」猜接收者类型，同样没有位置。成员级 references 将来要复用它
（连 `build_types` 的 implements / extend 合并一起，`check.rs:219-324`），而不是另写一遍字段遍历。

**Step 2 明确不覆盖（必须返回空，而不是猜）**：

| 场景 | 为什么现在做不到 | 证据 |
|---|---|---|
| 成员名 `todo.title` | `Member` 的 `text` 是 `".title"`/`"?.title"`，**没有 Name 节点** | 探针 p4：`Member .title` 下只有 `Name todo` |
| 限定调用 `math.add(2,3)` | 形状是 `Call(Member(Name math, ".add"), args)`，`add` 只在 Member.text | 探针 p5 |
| 导入的名字 `add` / `double` | `resolve` 是文件内解析，导入名一律 `unresolved` | 探针：`import probe.math` 的文件 `resolved=0, unresolved: double print` |

> **2026-11-28 更正**：上面这行原写「默认不含声明（LSP 默认）」，是错的。
> LSP 3.17 的 `ReferenceContext.includeDeclaration` 是**必填布尔**，没有默认值；
> 客户端漏传属于违反规范，此时按 `true` 处理是防御性选择（`ff85ae4` 即如此实现，实测三态）。

### 2.1b `textDocument/references` 已完成（2026-11-28）

`ff85ae4` 实现了单文件 `references`。关键实现点：

| 点 | 做法 |
|---|---|
| 符号身份 | **只用 `symbols` 符号表下标**，从不比较名字字符串 |
| 光标在引用上 | `resolve` 的 `Resolved.target`（符号下标）+ `start`（token 下标） |
| 光标在声明上 | 声明名不是 `Name` 节点，按符号表的**声明名区间**反查下标 |
| 声明 range | `decl_name_span(src, tokens, symbol.start, name)`：判据是「第一个文本等于声明名的 token」，不另抄关键字表 |
| 位置换算 | 全部走 `offset_position`（UTF-16 码元） |

**同名变量的反例已实测**：`fn f { let x }` 与 `fn g { let x }` 各是一个下标，
`f` 的查询不含 `g` 的 `x`（真 stdio：`f=2, g=2`；负向改成按名字匹配后是 `f=3, g=3`）。

### 2.2 `textDocument/rename`

**= `references` + 能改所有位置**。在 2.1 之上多四件事：

**（a）编辑位置必须是 UTF-16——这是当前代码的硬缺陷。**
`lsp.rs` 有两个方向相反的换算，且**不等价**：

| 方向 | 函数 | 用的单位 |
|---|---|---|
| 入：LSP position → 字节 | `position_to_byte`（`lsp.rs:666-688`） | `ch.len_utf16()`，**正确** |
| 出：字节 → LSP position | `offset_position`（`lsp.rs:521-526`） | `chars().count()`，**错误** |

`semantic.rs` 的注释与测试明确要求 UTF-16（`semantic.rs:4`、`semantic.rs:1014` 的 `utf16_positions_after_emoji`），
所以这**不是规范上的分歧，是 `lsp.rs` 单点的实现错误**。实测（本次探针，走真 stdio）：

```text
源码第 2 行：  print("😀", area())
请求：hover @ line 1, character 14
返回：range.start.character = 11      ← 正确值应为 12（😀 占 2 个 UTF-16 单元）
```

后果分两层：hover/definition 的下划线偏移一列（观感问题）；**`rename` 用同一个函数生成 WorkspaceEdit
就会改错区间，直接把源码改坏**（这是数据问题）。所以它是 Step 0 的第一项。

**（b）新名字的合法性校验必须复用解析器，不能手写规则。**
候选方案：用 `lexer::lex(candidate)` 断言「恰好一个 `Ident` token + `Eof`」——标识符规则只有 lexer 一处；
再查 `parser::keyword_list()` / `describe_json()` 的 `builtin_types` 拒绝改名为关键字/内建类型。
**不要**用 `lsp.rs:690` 的 `is_word_char`（`[A-Za-z0-9_-]`）当规则——它是文本层启发式，不是词法。

**（c）冲突检测复用 `symbols` 的重复定义判定。**
改完的名字若与同作用域已有声明冲突，`symbols::collect` 会把它放进 `duplicates`（`symbols.rs:218-226`）。
所以 rename 可以**自校验**：对编辑后的文本重新 `collect`，若 `duplicates` 比改之前多，就拒绝这次重命名。
比较必须用 `overload::same_fn_name`（处理 0004 首字母折叠），不能用 `==`。

**（d）0004 首字母折叠是语言特有陷阱。**
`lookup` 对函数参与折叠（`symbols.rs:71-96`），所以 `GetName` 与调用点 `getName()` **是同一个符号**。
`references` 会把调用点算进来（它们是各自独立的 `Name` 节点，只是文本大小写不同），
rename 必须**按节点**改而不是按字符串全局替换——否则全局替换会顺手改掉注释、字符串、map 键。

**（e）跨文件要动 import 子句，且子句内部没有节点。**
`import demo.math as math show add` 解析成 `Import` + 若干 `ImportBinding`，其中 `ImportBinding.text` 是
`"show add"` 这类**整段文本**（探针 p5 的 AST 打印）；`add` 本身没有独立节点。
所以跨文件 rename 在 `show`/`hide` 列表里只能按 `modules::import_filter`（`modules.rs:494-515`）给出的
「模式 + 名字列表」在 `ImportBinding` 的字节区间内定位——**这是文本级编辑，但事实来源仍是解析器输出**。
这一条建议推迟到 Step 4，Step 3 遇到「符号出现在 import 子句里」时明确拒绝并给出原因。

### 2.3 `textDocument/signatureHelp`

**需要**：「光标在哪个调用的第几个实参」+ 被调函数（含重载）的形参表。

**CST 不需要，AST 已经够。** `parser` 的 `Call` 形状是（`parser.rs:2028-2073`）：

```text
Call
  <callee>            Name / Member / DotName / Lambda ...
  Param               实参，text = Some("w") 表示命名实参 w: 2；None 表示位置实参
    <表达式>
```

实测（探针 p1）：

```text
Decl r let r = area(w: 2, h: 3)
  Call area(w: 2, h: 3)
    Name area area
    Param w w: 2          ← 命名实参：label 在 Param.text
      Literal 2 2
    Param h h: 3
      Literal 3 3
```

算法（全部在 AST + 已有模块上，不需要 CST、不需要位置回查）：

1. `parse` 一次；把光标字节换成 token 下标（`parsed.tokens[i].start <= byte` 的最后一个，同 `find_symbol` 的做法）；
2. 自顶向下找**最深的**包含该 token 的 `Call` 节点——嵌套调用 `f(g(1), 2)` 自然落到内层；
3. 实参序号：按顺序数 `Param` 子节点，序号 = 「起点早于光标的实参个数」；若光标落在某个命名实参内部，直接取 `Param.text` 作为参数名匹配；
4. 找声明：callee 是 `Name` 时，用 `symbols::resolve` 的 `target`（Step 0 之后带位置，可以精确匹配 callee 那一个节点）
   拿到 `Symbol`；同名的其余声明即重载（`overload::same_fn_name` + 同 scope 的过滤规则已经在 `find_symbol` 里写过一次，应抽出来共用）；
5. 出参：`Symbol.params`（名字 + `type_display`）与 `Symbol.ret` 直接就是 signatureHelp 的 label 素材，
   **不需要新写类型渲染**；
6. 重载挑一个：用「必填数 ≤ 实参数 ≤ 总数」筛选。必填数/总数现在只有 `check.rs` 的私有
   `Signature::signature_of`（`check.rs:439-464`，靠 `Param` 下的 `DefaultValue` 子节点判断）算得出来——
   建议**把它改成 `pub`**（`check` 已经在用它），而不是在 `lsp.rs` 里再数一遍 `DefaultValue`；
7. callee 是 `Member`（`todo.method(...)`）时返回 `null`：接收者类型要靠 2.1 里说的 `check::type_of`，Step 1 不做。

**能力声明**：`signatureHelpProvider: { triggerCharacters: ["(", ","], retriggerCharacters: [","] }`。
注意 `completionProvider` 的 `triggerCharacters` 已经含 `"("` 与 `","`——两者不冲突，但要一起验证（探针脚本可复用）。

---

## 3. 风险：最容易做成「另一套符号解析」的地方

按危险程度排序。每一项都给出了**现在已经有几份、第几份会出现在哪里**。

### 3.1 声明名位置（关键字跳过逻辑）——已经在两处，会被复制成四份

`Symbol.start` 是**关键字**的 token 下标，取名字要往后跳一个 token。这段逻辑现在有两份：

- `lsp.rs:779-790`（`find_symbol`）——手写清单 `fn|function|record|class|interface|let|var|const`；
- `lsp.rs:1243-1251`（`find_imported_symbol`）——同一清单再抄一遍，还多一个 `type`。

而 `parser.rs` 的 `BLOCK_KEYWORDS` 是另一份清单（`parser.rs:143-146`）。references / rename / signatureHelp
每个都要「声明名在哪」，不抽出来就是**第四、第五份**，并且任何一处清单漂移都会让跳转/重命名落到关键字上。
**处置**：在 `symbols.rs` 提供唯一实现（例如 `decl_name_byte(parsed, symbol) -> usize`，因为它需要 `tokens`），
`lsp.rs` 两处改调它，Step 1/2/3 全部只调它。

### 3.2 词边界：`is_word_char` 是一份自造的语法规则

`lsp.rs:690-692`：`[A-Za-z0-9_] || '-'`；`word_at`（`lsp.rs:694-715`）据此从**文本**里切词，再拿这个词去查符号表。
这就是「文本层猜语义」：它不知道 `.title` 的点属于成员访问、不知道 `?.`、也不知道这个词是不是在字符串/注释里
（`multiword_hover` 用 lexer 过滤 token 才躲开了这个问题，`lsp.rs:1068-1084`）。
**references / rename 的编辑区间必须来自 lexer 的 token 区间，而不是 `word_at`。** 用 `word_at` 做 rename，
第一个受害者就是 `user-count` 这类带连字符的名字与 `?.member`。

### 3.3 成员名 / 限定名的「去点」逻辑

`Member.text` 带前导点（`parser.rs:2012-2018`：`".name"` 或 `"?." + name`）。目前去点逻辑已有一份：
`check.rs:418` 的 `trim_start_matches("?.").trim_start_matches('.')`。LSP 侧若再写一遍就是第二份。
**处置**：这类「节点 → 语义身份」的提取放在 `symbols` / `check` 里，LSP 只消费结果。

### 3.4 map 字面量的键是 `Name` 节点——`resolve` 会把它当成引用

这是**最容易被忽略的假阳性**，实测（探针 p6）：

```text
fn f() {
    let id = 7
    let m = { id: 1, name: "x" }    ← Map 的键是 Name 节点
    print(id)
    print(m)
}
```

```text
$ henosis parse  → Map { id: 1, ... } → Binary : id: 1 → Name id id
$ henosis resolve → resolved=3：id、id、m   ← 两个 id 里有一个是 map 的键
```

也就是说，**照搬 `resolve` 的 rename 会把 `{ id: 1 }` 的键一起改掉**。
修法必须写在 `symbols::walk_resolve`（它已经在按父节点做同类判断：`Pattern` 作为 for/解构声明时跳过，
`symbols.rs:106-111`），**不能写在 `lsp.rs`**——否则 LSP 里就长出一套「哪些 Name 不是引用」的语法知识，
这正是 `AGENTS.md` 禁止的「编辑器侧复制语法规则」的内核。

### 3.5 `resolve` 不是 call-aware：调用点可能绑到同名变量

探针 p2 已证（变量 `size` 遮蔽了同名函数，`size()` 的 callee 绑到变量）。
对 references 而言这是「少报」：**找 `fn size` 的引用会漏掉调用点**；对 signatureHelp 而言这是「找不到被调函数」。
**处置**：在 `walk_resolve` 里带上「这个 Name 是不是 `Call` 的 callee」的上下文（父节点已知），
把 `lookup` 的过滤条件拓宽为「callee 位置优先接受 `kind == "fn"`」。这同样属于 `symbols.rs` 的职责。

### 3.6 导入解析：`find_imported_symbol` 是第二套模块系统

`lsp.rs:1212-1258` 手写了：`file:///` URI ↔ 路径、`%20` 解码、`canonicalize`、`imports_of`、单层 `Resolver::resolve`、
顶层声明扫描。而真正的模块系统在 [modules.rs](../crates/henosis/src/modules.rs)：`Resolver`（`@core`/`@std`/`show`/`hide`/`as`/`namespace`）、
`load_graph`（依赖在前）、`declared_names`、`import_filter`。
**Step 4 必须让 LSP 走 `load_graph`，并删掉 `find_imported_symbol`**（或把它改成 `load_graph` 的薄封装），
否则 `show`/`hide`、源码根、内建模块在 LSP 里会有一套不同的语义——这就是「第五套解析」的入口。

### 3.7 位置换算的两份实现（见 §2.2a）

一进一出两个函数单位不同（UTF-16 vs char）。**这是唯一一处会直接改坏源码的风险**，
必须在任何写操作（rename / codeAction）之前修掉；修完后 `offset_position` 只留一个实现，
`semantic.rs` 内部那套要么抽成公共 helper，要么明确注释「两者必须一致」。

### 3.8 类型/成员信息：别另写 `record_fields` 遍历

`symbols` 有 `record_fields_of`（hover 用，`symbols.rs:626-644`），`check` 有 `build_types`（成员存在性检查用，
含 implements / extend 合并，`check.rs:219-324`），`completion` 有自己的一份成员收集（`completion.rs:671-690`）。
已经是三份「类型 → 成员」。**成员级 references 落地时必须先决定落在这三份里的哪一份上**（建议 `check::build_types`
升级为公共事实源），否则就是第四份。

### 3.9 手写的关键字/内建文案表

`keyword_doc`（`lsp.rs:996-1017`）是关键字 → 文案的表，白名单判断仍回到 `parser::keyword_list()`（`lsp.rs:1206`）。
rename 校验新名字时必须查 `keyword_list()` / `describe_json()`，**不要**在 `lsp.rs` 里写「这名字能不能用」的清单。

### 3.10 语义定义本身的漂移（比代码更难防）

下面这几条**必须在文档里定死**，否则同一个「references」会被实现成四种：

| 问题 | 建议定义 | 落到哪 |
|---|---|---|
| 声明处算不算一处 reference | 由 `context.includeDeclaration` 决定。**规范里它是 `ReferenceContext` 的必填项**，没有「LSP 默认」；客户端漏传（违反规范）时按 **true** 处理，不要猜 false | `ecosystem/lsp.md` |
| 跨文件时改未打开的文件 | 改（WorkspaceEdit 就是多文件语义），但读取内容必须「打开文档用内存、否则用磁盘」 | 同上 |
| 折叠名（`GetName`/`getName`）算不算同一符号 | 算（0004），一处改、全部改 | 同上 |
| 无法解析的 `Name`（导入名、成员名） | **返回空**，不猜；并在 `serverInfo` 之外不加新能力声明 | 同上 |
| map 键 / 命名实参标签 / 类型名 | 都不是引用 | `symbols.rs` 注释 + 测试 |

---

## 4. 分几步做

每一步都要求「测试先行 + 可在 `henosis` CLI 上验证」，符合仓库既有做法（`examples` 为准，判据先行）。

### Step 0：把符号解析收敛成一处（无新功能，独立可回退）

| 动作 | 文件 | 判据 |
|---|---|---|
| `offset_position` 改成 UTF-16（或换成与 `position_to_byte` 同源的 helper） | `lsp.rs` | 新增 inline test：含 emoji 的行 hover range 起点 = 12（§2.2a 的 stdio 探针可复现） |
| 抽出唯一「声明名位置」实现 | `symbols.rs` + `lsp.rs` 两处改调 | `document symbols` / `definition` 行为不变 |
| `Resolved` 加 `start`；`walk_resolve` 填它 | `symbols.rs` | `check` 全绿；`henosis resolve` 顺带打印位置 |
| `check_call` 改按位置匹配 | `check.rs` | 新增用例：变量遮蔽同名函数时，调用点仍绑到 `fn`（否则显式记成已知限制） |
| `lint::analyze` 要么被 LSP 用起来，要么删掉 | `lint.rs` / `lsp.rs` | 不留「注释说复用、实际没人用」 |

### Step 1：`signatureHelp`（只读，风险最低）

- 复用：`parser` 的 `Call`/`Param` 跨度、`symbols::collect`、`symbols::resolve`（拿 callee 的 `target`）、
  公共化的 `check::signature_of`（必填/总数）、`Symbol.params`/`ret`（label）。
- 用例（inline test，走 `handle()` 全链路）：位置实参 / 命名实参 / 默认值 / 两层嵌套 / 重载 / `todo.method(`（返回 null）。
- 能力：`signatureHelpProvider`。

### Step 2：`references`（单文件）

- 复用：`collect` + `resolve` + `decl_name_byte`。
- 先补 `symbols.rs` 的两个语义修正（§3.4 map 键、§3.5 callee 优先），再实现 LSP 方法；
  顺序不能反，否则测试会围绕错误语义写成。
- 范围：只对「经 `Name` 解析到的声明」返回结果；成员/限定名/导入名**返回空数组**。
- 用例：探针 p6（map 键不得算引用）、p2（`size()` 必须算 `fn size` 的引用）、`includeDeclaration` 两态。
- 可选顺手：`textDocument/documentHighlight`（同一套数据，零额外解析）。

### Step 3：`rename`（单文件）

- = Step 2 + 新名字校验（lexer）+ 冲突自校验（`collect` 的 `duplicates` 不变多）+ `WorkspaceEdit`。
- 覆盖：`prepareRename`（返回可重命名区间）、`renameProvider: { prepareProvider: true }`。
- 边界：符号出现在任何 import/export 子句里 → **拒绝**并说明「跨文件重命名尚未支持」。
- 用例：折叠名、遮蔽、命名实参、含 emoji 的行（验证 UTF-16 编辑区间）、改名为关键字/已存在名字 → 拒绝。

### Step 4：跨文件 references / rename

- 索引：一条 `modules::load_graph` 结果（依赖在前）→ 每文件 `(parse, collect, resolve)`；
  缓存键 `(path, mtime, size)`（或内容 hash），打开中的文档优先用 `ServerState.docs`。
- 把 `find_imported_symbol` 换成「基于同一索引的查表」，删掉手写 URI/路径换算（与 `modules` 统一）。
- import 子句内的名字用 `modules::import_filter` 定位后改写（文本级，但事实来源是解析器）。
- 判据：`examples/modules/`（`main.henosis` + `demo/math.henosis`）上 rename `add` 能同时改到
  `main.henosis` 的调用点与 import 的 `show add`；`examples/runnable` 全量 `lint` 仍 0 诊断。

### 不建议的做法（明确排除）

| 做法 | 为什么不行 |
|---|---|
| 在 VS Code 扩展里做符号解析/引用搜索 | `AGENTS.md`「不允许编辑器侧复制一份语法规则」；必然与 `check` 漂移 |
| 另建一个 LSP 专用的语法扫描器（正则/词法自写） | 第五套解析；成员名、map 键、`?.` 全都会错 |
| 用 `grep` 式全局字符串替换实现 rename | 会改注释/字符串/map 键，且与作用域无关 |
| 用 `lower::names_used_in_functions` 当"引用集合" | 无位置、无作用域，注释自述「保守、不精确」 |
| 拉起第二个进程 / 独立 indexer 可执行文件 | `AGENTS.md`：LSP 能力必须内建在 `henosis` 可执行文件里 |

---

## 5. 与既有文档的衔接（不要新建平行事实源）

| 实现完成后要更新的地方 | 更新什么 |
|---|---|
| [ecosystem/lsp.md](ecosystem/lsp.md) | 能力清单表加三行；新增「references / rename / signatureHelp 的返回约定」小节，把 §3.10 那五条语义定义写进去 |
| [roadmap.md](roadmap.md) | M11 的「八类能力」→ 实际数量；L3 判据 |
| [long-term-plan.md](long-term-plan.md) | L3 进入条件（建议从「L1 完成」改述为「Step 0 完成」，见 §0） |
| `docs/README.md` | 索引里登记本文（调研/方案类，与 `type-system-report.md` 同级） |
