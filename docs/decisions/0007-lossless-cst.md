# 0007 — 无损 CST

- 状态：已落地
- 日期：2026-11-23

## 问题

AST 只保留结构，丢掉空白与注释。于是格式化器只能按行处理：它知道哪几列要对齐，不知道某一行属于哪个语法结构，因此无法重排缩进。

## 方案

CST 与 AST 并存，而不是替换：

| 层 | 职责 |
|---|---|
| AST（parser.rs） | 语义：检查、求值、名字解析 |
| CST（cst.rs） | 保真：一个字节都不丢，供格式化与编辑器使用 |

CST 的每个节点记录 token 区间，子节点之间的空隙用叶子补齐（关键字、标点、空白、注释都是叶子）。

### 不变量

> 按顺序拼接所有叶子文本 == 源码。

这条不变量由 cst::roundtrip_matches 验证，并在 corpus 测试里对全部示例文件断言（cst_roundtrip_is_lossless）。

### 为什么用字节偏移而不是 token 下标

parse() 过滤掉了空白与注释，AST 里的 token 下标指向过滤后的数组；CST 需要未过滤的 token 流。两套下标混用必然错位，所以 CST 构建统一走字节偏移：AST 的 node.start/end 先换算成字节，再在完整 token 流上对齐。

## 落地能力

1. henosis cst <文件>：打印带 trivia 的树，并报告 lossless ok。
2. henosis format --stdin --reindent：按嵌套深度重排缩进（.foo() 与 |> 续行额外缩进一级；多行字符串内部不动）。
3. cst::line_depths：给编辑器用的行级深度，后续语义高亮与折叠范围可以直接复用。

## 后续：运算符空格归一

`normalize_spacing` 按 token 重排水平空白：赋值与复合赋值、=> / -> / |> / ??、逗号、冒号、四则、== / !=、逻辑词两侧留空格；调用与成员保持紧贴。`<` `>` 与泛型同形，暂不处理。

管线是 reindent 然后 normalize_spacing 然后 format_source（对齐）。三条 corpus 级断言：

1. 全线幂等（再跑一次结果不变）
2. 规范化后仍可解析（零诊断）
3. **token 序列不变**（只改空白，不改内容）

`henosis format --stdin --reindent` 与 LSP 的 formatting 都走这条管线。

## 仍未做

- 命令行默认仍是行级对齐（--reindent 为 opt-in），避免一次性重排全部示例产生巨大 diff；编辑器侧已默认规范化。
- `<` `>` 与泛型同形，暂不归一空格。
- 语义高亮（semanticTokens）尚未接 CST。
