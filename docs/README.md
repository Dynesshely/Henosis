# 文档索引

| 文件 | 内容 |
|---|---|
| [roadmap.md](roadmap.md) | **单一事实源**：做到哪、还剩什么、下一步先做什么 |
| [long-term-plan.md](long-term-plan.md) | **分层目标**：L1–L4 的进入条件与可验证判据 |
| [lsp-references-plan.md](lsp-references-plan.md) | **L3 方案**：references / rename / signatureHelp 的复用点与风险 |
| [l1-retirement-plan.md](l1-retirement-plan.md) | **L1 第三步施工记录（已完成）**：删 20000 行旧直译的四步顺序与风险；文中 `cbackend.rs` / `llvm.rs` 已不存在 |
| [audit-match-fallbacks.md](audit-match-fallbacks.md) | **审计**：569 处 `_ =>` 兜底里哪些会静默吞掉遗漏 |
| [ignore-ledger.md](ignore-ledger.md) | **L1 真实剩余缺口**：`#[ignore]` 账本（已清零） |
| [examples-coverage-audit.md](examples-coverage-audit.md) | **示例覆盖盘点（历史快照）**：5 个后端缺陷 + 14 个语言未实现；文中计数早于当前语料，当前为 100 个 `.henosis` |
| [l4-wasm-plan.md](l4-wasm-plan.md) | **L4 WASM 方案**：freestanding 路线、本机工具链实测、三个坑 |
| [milestone-four-layers.md](milestone-four-layers.md) | **四层目标收官**：判据、证据、五条方法论 |
| [vscode-feature-sync-plan.md](vscode-feature-sync-plan.md) | **VS Code 功能同步方案**（六阶段，已完成） |
| [vscode-feature-sync-delivery.md](vscode-feature-sync-delivery.md) | **交付摘要**：六个提交、你能看到什么、验收清单 |
| [tour.md](tour.md) | **语言导览**：从 hello world 到分区循环，代码全部摘自示例 |
| [architecture.md](architecture.md) | **先读这个**：项目总览、前端管线、已知限制 |
| [embedding.md](embedding.md) | **宿主嵌入 API**：`henosis::api` 六个入口、错误模型（`Diagnostic` / `Diagnostics` / `ApiError`）、`RunOptions` 语义、线程与并发、C / LLVM 产物的链接步骤、`API_VERSION` 与当前未做项 |
| [handoff-cell-backends.md](handoff-cell-backends.md) | **历史交接（已失效）**：`Cell` 的原生后端支持，写于旧直译后端时期 |
| [type-system-report.md](type-system-report.md) | **专题报告**：类型系统是否图灵完备、能否做类型体操 |
| [0037-closure-alias.md](decisions/0037-closure-alias.md) | 闭包别名：值拷贝、不随源变量变；`Callee::Closure` 必须带槽 |
| [0036-comptime-caching.md](decisions/0036-comptime-caching.md) | `comptime` 缓存语义：键、生命周期、惰性与三路差异 |
| [0035-closure-capture.md](decisions/0035-closure-capture.md) | 闭包捕获：按值、定义时冻结、循环变量各拿当轮快照 |
| [0034-result-representation.md](decisions/0034-result-representation.md) | `Result` 的 7 种后端聚合，与「共享事实源」的适用界限 |
| [0033-ir.md](decisions/0033-ir.md) | 抽 IR：HIR + MIR，三个执行体收敛到一份共享语义 |
| [0029-toolchain-config.md](decisions/0029-toolchain-config.md) | `henosis.toml`：工具链与项目配置 |
| [0028-syntax-revision.md](decisions/0028-syntax-revision.md) | 语法批改：when / then / 算符族 / 拒绝静默跳过 |
| [0027-macro-expansion.md](decisions/0027-macro-expansion.md) | 宏展开设计（提案，未实现） |
| [0026-metaprogramming-stage-one.md](decisions/0026-metaprogramming-stage-one.md) | 元编程第一阶段：quote 与 comptime |
| [0025-optimization-evidence.md](decisions/0025-optimization-evidence.md) | 优化级别的实测证据 |
| [0024-type-system.md](decisions/0024-type-system.md) | 类型系统：分阶段推进的范围与判据 |
| [0023-native-value-model.md](decisions/0023-native-value-model.md) | 原生后端的值模型：lambda 与字符串列表 |
| [0022-assignment-value.md](decisions/0022-assignment-value.md) | 赋值表达式的值 + `let` 的可变范围（待确认） |
| [0021-module-system.md](decisions/0021-module-system.md) | 模块系统：命名空间 + 文件即模块 + 包管理意图 |
| [0020-cross-file-compilation.md](decisions/0020-cross-file-compilation.md) | 跨文件编译：依赖图 + 拓扑序合并 |
| [0019-llvm-backend.md](decisions/0019-llvm-backend.md) | LLVM 后端：直接生成 IR 文本、alloca+load/store |
| [0018-property-and-snapshot.md](decisions/0018-property-and-snapshot.md) | 属性测试与快照测试 |
| [0017-lazy-iter.md](decisions/0017-lazy-iter.md) | 惰性迭代器：源 + 步骤链 |
| [0016-c-backend.md](decisions/0016-c-backend.md) | C 后端计划 |
| [0015-log.md](decisions/0015-log.md) | 日志模块 |
| [0014-raw-strings.md](decisions/0014-raw-strings.md) | 原始字符串语法 |
| [0013-network.md](decisions/0013-network.md) | 网络层的取舍 |
| [0012-stdlib-std-layer.md](decisions/0012-stdlib-std-layer.md) | std 层落地 |
| [0011-datetime-as-record.md](decisions/0011-datetime-as-record.md) | DateTime 的表示与理由 |
| [0010-regex-and-json.md](decisions/0010-regex-and-json.md) | 正则与 JSON 的落地与取舍 |
| [0009-stdlib-implementation.md](decisions/0009-stdlib-implementation.md) | 标准库落地进度 |
| [0008-module-resolution.md](decisions/0008-module-resolution.md) | 模块解析规则与限制 |
| [0007-lossless-cst.md](decisions/0007-lossless-cst.md) | 无损 CST：不变量、字节偏移、重排缩进 |
| [engineering-notes.md](engineering-notes.md) | **工程笔记**：歧义的四个层、兜底计数、踩过的 8 个坑 |
| [stdlib/](stdlib/README.md) | **标准库门面**：三层划分、门面原则、各模块 API 面 |
| [ecosystem/](ecosystem/README.md) | **编辑器生态**：语法高亮、语义高亮、补全、LSP 契约、VS Code 扩展（本仓库 `editors/vscode`，0.4.3） |
| [open-questions.md](open-questions.md) | 待决问题登记表（语法 / 解析 / 语义 / 工具链） |
| [dev-environment.md](dev-environment.md) | 构建环境与本机 MSVC 问题 |
| [decisions/0001](decisions/0001-codename-henosis.md) | 项目代号 |
| [decisions/0002](decisions/0002-tech-stack.md) | 技术栈与工程边界 |
| [decisions/0003](decisions/0003-core-model.md) | 核心模型 |
| [decisions/0004](decisions/0004-syntax-baseline.md) | 语法基线 |
| [decisions/0006](decisions/0006-interpreter-plan.md) | 解释器计划与求值模型 |
| [decisions/0007](decisions/0007-lossless-cst.md) | 无损 CST |
| [decisions/0008](decisions/0008-module-resolution.md) | 模块解析规则 |
| [decisions/0009](decisions/0009-stdlib-implementation.md) | 标准库落地进度 |
| [decisions/0010](decisions/0010-regex-and-json.md) | 正则与 JSON |
| [decisions/0011](decisions/0011-datetime-as-record.md) | DateTime 的表示 |
| [decisions/0012](decisions/0012-stdlib-std-layer.md) | std 层落地 |
| [decisions/0013](decisions/0013-network.md) | 网络层取舍 |
| [decisions/0014](decisions/0014-raw-strings.md) | 原始字符串语法 |
| [decisions/0015](decisions/0015-log.md) | 日志模块 |
| [decisions/0005](decisions/0005-frontend-plan.md) | 前端计划与里程碑结论 |
| [examples/README.md](../examples/README.md) | 示例目录约定 |

- [type-system-report.md](type-system-report.md) —— 类型系统是否图灵完备、能否做类型体操
