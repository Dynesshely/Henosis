//! 类型检查骨架（第一阶段：调用实参数目）。

use crate::overload::{self, SigType as OverloadType};
use crate::lexer::{Token, TokenKind};
use crate::parser::{Node, NodeKind, ParseResult};
use crate::symbols::{Resolution, SymbolTable, resolve};
use std::collections::{HashMap, HashSet};

/// `Text.length` 的拒绝文案。
///
/// 这不是「还没实现」——`docs/stdlib/core/text.md` 只登记了按单位计数
/// （`count(.inGrapheme)` / `.inByte` / `.inCodePoint`），**没有** `length`。
/// 解释器以前对文本给 `s.chars().count()`（**code point 数**），既不是字节数
/// （`"héllo"` = 6）也不是 grapheme 数（= 5 只在这一个例子里恰好相等）——
/// 那是文档三个单位之外的第四种语义。与其把歧义固化成语言特性，不如明确拒绝
/// 并指名三种单位。四个消费方（check / eval / ir_to_c / ir_to_llvm）共用这一句，
/// 保证三路报的是同一件事。
pub const TEXT_LENGTH_MESSAGE: &str =
    "类型 String 没有成员 length：文本长度必须按单位计数，用 .count(.inByte) / .count(.inGrapheme) / .count(.inCodePoint)";

/// `Text.isEmpty` 的拒绝文案。
///
/// `isEmpty` 登记在 `Countable` 契约上，但文档只把它挂在**集合**上：
/// `list.md:17`（`xs.isEmpty() -> Boolean`）与 `map.md:22`（`m.isEmpty()`），
/// `text.md` **没有**这一行——文本判空在文档里是 `count(.inByte) == 0`。
///
/// 所以这与 `TEXT_LENGTH_MESSAGE` 是同一类判断：**不是「还没实现」，是语言没定义**。
/// 后端原来报「尚未支持 `const char*` 上的方法 isEmpty」，把「语言没定义」说成了
/// 「后端没做」，两者对用户的意义完全不同。四个消费方（check / eval / ir_to_c /
/// ir_to_llvm）共用这一句，三路报的是同一件事。
pub const TEXT_ISEMPTY_MESSAGE: &str =
    "类型 Text 没有成员 isEmpty：判空用 .count(.inByte) == 0";

/// 任何类型上都不会报错的成员：语言内建或标准库约定。
const UNIVERSAL_MEMBERS: &[&str] = &[
    "clone", "to", "format", "length", "isEmpty", "toString", "equals", "hash", "okOr", "map",
];

/// `Bytes` 的 P0 成员表（ADR 0044 D2）。
///
/// 为什么不直接写进 `stdlib_members::STD_MEMBERS`：那是 `docs/stdlib/**/*.md` 的**生成物**，
/// 手改会与 `tests/stdlib_members.rs` 的守门测试打架。本期先在这里登记最小成员集，
/// 等 `docs/stdlib/core/bytes.md` 落地后由生成表接管（届时删掉这张表）。
///
/// `to` / `toList` 也在表里：它们在**解释器与后端**里都有明确入口，只是形态是
/// 「明确报未实现」而不是静默退化——「成员不存在」与「成员存在但没落地」必须分开。
const BYTES_MEMBERS: &[&str] = &[
    "length", "isEmpty", "get", "slice", "concat", "text", "clone", "to", "toList",
];

/// 一条语义错误的**稳定类别**。
///
/// 为什么是枚举、不是字符串：新增构造点忘了给 code 会**编不过**。
/// 本仓库反复出现的「同一件事两处实现、漏一处」只能靠编译器兜底，靠自觉兜不住。
///
/// as_str 是给 LSP 的 Diagnostic.code 用的稳定短名（E- 前缀，与 lint 自有小写 code 区分开）；
/// 改名字等于改对外契约，改之前先看 docs/ecosystem/lsp.md。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CheckCode {
    /// 类型没有这个成员
    UnknownMember,
    /// ? 传播的错误类型与函数返回的错误类型不兼容
    QuestionErrorType,
    /// ? 传播 Result，但所在函数不返回 Result
    QuestionNotResult,
    /// ? 传播可空值，但所在函数不返回可空类型
    QuestionNotNullable,
    /// 调用里写了不存在的具名实参
    UnknownParamName,
    /// 实参个数不在 [必填, 总数] 内
    Arity,
    /// let / var 的标注与初值不符
    AnnotationMismatch,
    /// 函数声明的返回类型与函数体尾部表达式不符
    ReturnMismatch,
    /// 列表字面量里元素类型不一致
    MixedListElement,
    /// 可空值（或 null）直接参与算术运算（0004「未判空直接参与运算 → 编译错误」）
    NullableOperand,
    /// 算术运算符的操作数是一个刚写出来的值，但类型确定不是它接受的值
    /// （Boolean / 容器 / Result / 具名类型……，见 ADR 0042 推荐 B）
    OperandType,
    /// switch 分支的模式类型不可能匹配
    SwitchPattern,
    /// 元组解构模式里有不受支持的形式
    TuplePattern,
    /// 元组解构的元素个数不匹配
    TupleLength,
    /// 元组解构缺少初值
    TupleMissingValue,
    /// 分区循环嵌套
    NestedPartition,
    /// 分区数 < 1
    PartitionCount,
    /// with 之后缺少分区数
    PartitionMissingCount,
    /// 同一个 for 头里重复写 with N parts
    PartitionDuplicateClause,
    /// 分区循环体内 break
    PartitionBreak,
    /// 分区循环体内 return
    PartitionReturn,
    /// 分区循环体内 ? 传播
    PartitionQuestion,
    /// 分区循环头的 `timeout:` 不是 Duration（0031 D6）
    PartitionTimeout,
    /// 重载决议找不到匹配的候选
    OverloadNoMatch,
    /// 实参类型与形参不符
    ArgTypeMismatch,
    /// 形参默认值引用了本函数的其他形参（调用点求值时没有那个绑定）
    DefaultCitesParam,
    /// 非 void 函数没有写返回类型标注（语言规则见 0039）
    MissingReturnType,
    /// 标识符里连字符与下划线相邻：编码后可能与另一个名字撞成同一个产物符号
    AmbiguousIdentifier,
    /// 引用了一个所有作用域里都不存在的名字（不是「推不出类型」，是「没有这个值」）
    UndefinedVariable,
    /// if 的两支分支形态不一致：一支产出值、另一支是语句（Unit）
    IfBranchMixed,
    /// 两支都是 Unit 的 if 出现在了需要值的位置
    IfBranchUnitValue,
    /// `view` 是保留语法，尚未实现（issue #9）
    ReservedSyntax,
    /// `|>` 右侧不是合法的调用目标（ADR 0041）
    PipeTarget,
    /// 语句位置**丢弃**了一个 `Result` 值（`Integer.parse("42")` 写完就走）
    ///
    /// 丢弃的 `Result` 会把 `Err` 静默吞掉：程序照常退出 0，错误再也看不到。
    /// 语言没有 `unwrap()`，取载荷只有 `?` 与 `switch` 两条明路（0004「错误模型」），
    /// 所以「有一个 Result 没人接」一定是写错了。
    MustUse,
    /// 边界声明（ADR 0043）的命名不是 C 标识符
    FfiName,
    /// 边界声明的签名不完整（缺形参名 / 缺类型标注 / by ref / 默认值 / 非顶层）
    FfiSignature,
    /// 边界声明的类型不在闭集内
    FfiType,
    /// 边界函数重名（两个边界声明，或与普通 fn 重名）
    FfiDup,
}

impl CheckCode {
    /// 稳定的对外短名（LSP Diagnostic.code）。不要在 lsp.rs 里另写一份映射表。
    pub fn as_str(self) -> &'static str {
        match self {
            CheckCode::UnknownMember => "E-MEMBER",
            CheckCode::QuestionErrorType => "E-QUESTION-ERROR-TYPE",
            CheckCode::QuestionNotResult => "E-QUESTION-NOT-RESULT",
            CheckCode::QuestionNotNullable => "E-QUESTION-NULLABLE",
            CheckCode::UnknownParamName => "E-PARAM-NAME",
            CheckCode::Arity => "E-ARITY",
            CheckCode::AnnotationMismatch => "E-ANNOTATION",
            CheckCode::ReturnMismatch => "E-RETURN",
            CheckCode::MixedListElement => "E-LIST-ELEMENT",
            CheckCode::NullableOperand => "E-NULLABLE-OPERAND",
            CheckCode::OperandType => "E-OPERAND-TYPE",
            CheckCode::SwitchPattern => "E-SWITCH-PATTERN",
            CheckCode::TuplePattern => "E-TUPLE-PATTERN",
            CheckCode::TupleLength => "E-TUPLE-LENGTH",
            CheckCode::TupleMissingValue => "E-TUPLE-MISSING",
            CheckCode::NestedPartition => "E-PARTITION-NESTED",
            CheckCode::PartitionCount => "E-PARTITION-COUNT",
            CheckCode::PartitionMissingCount => "E-PARTITION-MISSING",
            CheckCode::PartitionDuplicateClause => "E-PARTITION-DUPLICATE",
            CheckCode::PartitionBreak => "E-PARTITION-BREAK",
            CheckCode::PartitionReturn => "E-PARTITION-RETURN",
            CheckCode::PartitionQuestion => "E-PARTITION-QUESTION",
            CheckCode::PartitionTimeout => "E-PARTITION-TIMEOUT",
            CheckCode::OverloadNoMatch => "E-OVERLOAD",
            CheckCode::ArgTypeMismatch => "E-ARG-TYPE",
            CheckCode::DefaultCitesParam => "E-DEFAULT-PARAM",
            CheckCode::MissingReturnType => "E-RETURN-TYPE",
            CheckCode::AmbiguousIdentifier => "E-IDENT-AMBIGUOUS",
            CheckCode::UndefinedVariable => "E-UNDEFINED",
            CheckCode::IfBranchMixed => "E-IF-BRANCH",
            CheckCode::IfBranchUnitValue => "E-IF-UNIT-VALUE",
            CheckCode::ReservedSyntax => "E-RESERVED",
            CheckCode::PipeTarget => "E-PIPE-TARGET",
            CheckCode::MustUse => "E-MUST-USE",
            CheckCode::FfiName => "E-FFI-NAME",
            CheckCode::FfiSignature => "E-FFI-SIGNATURE",
            CheckCode::FfiType => "E-FFI-TYPE",
            CheckCode::FfiDup => "E-FFI-DUP",
        }
    }
}

/// 一条语义错误。
///
/// start / end 是 **token 下标**（与 Node::start / Node::end 同一坐标系，end 不含），
/// 不是字节偏移——AST 内部一律用下标，只有面向编辑器/终端时才用 byte_range 换算。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckError {
    pub start: usize,
    /// 错误的**结束** token 下标（不含）。零宽错误不接受：编辑器上的零宽等于看不见。
    pub end: usize,
    pub code: CheckCode,
    pub message: String,
}

impl CheckError {
    /// token 下标区间 → 源码字节区间 [start, end)。
    ///
    /// 所有调用方（LSP 诊断、将来的其它编辑器集成）必须走这一份换算，
    /// 否则 start / end 的坐标系会被各写一遍。
    pub fn byte_range(&self, tokens: &[Token]) -> (usize, usize) {
        let start = tokens.get(self.start).map(|t| t.start).unwrap_or(0);
        let end = if self.end > self.start {
            tokens
                .get(self.end - 1)
                .map(|t| t.end)
                .unwrap_or(start)
        } else {
            // 兜底：理论上不会发生（节点至少覆盖一个 token），但宁可宽一格也不给零宽。
            tokens.get(self.start).map(|t| t.end).unwrap_or(start)
        };
        (start, end.max(start))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Ty {
    Named(String),
    Generic(String, Vec<Ty>),
    Nullable(Box<Ty>),
    Unknown,
}

fn ty_from_node(node: &Node) -> Ty {
    match node.kind {
        NodeKind::Type => {
            // 元组类型（Type 节点没有 text，见 parser::is_tuple_type）在这份旧 Ty 里
            // 没有变体：它不是 Result / 可空，? 传播的判据对它无从下手，落 Unknown 放行。
            // 逐元素比较在下面 Vty 那一侧（见 vty_of_type_node）。
            let Some(base) = node.text.clone() else {
                return Ty::Unknown;
            };
            if node.children.is_empty() {
                Ty::Named(base)
            } else {
                Ty::Generic(base, node.children.iter().map(ty_from_node).collect())
            }
        }
        NodeKind::TypeNullable => node
            .children
            .first()
            .map(|c| Ty::Nullable(Box::new(ty_from_node(c))))
            .unwrap_or(Ty::Unknown),
        NodeKind::DecoratedType => node
            .children
            .first()
            .map(ty_from_node)
            .unwrap_or(Ty::Unknown),
        _ => Ty::Unknown,
    }
}

fn annotation_of(node: &Node) -> Option<Ty> {
    node.children
        .iter()
        .find(|c| {
            matches!(
                c.kind,
                NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
            )
        })
        .map(ty_from_node)
}

fn build_env(root: &Node) -> (HashMap<String, Ty>, HashMap<String, Ty>, HashMap<String, Vec<String>>) {
    let mut vars: HashMap<String, Ty> = HashMap::new();
    let mut fns: HashMap<String, Ty> = HashMap::new();
    let mut is_a: HashMap<String, Vec<String>> = HashMap::new();

    fn walk(
        node: &Node,
        vars: &mut HashMap<String, Ty>,
        fns: &mut HashMap<String, Ty>,
        is_a: &mut HashMap<String, Vec<String>>,
    ) {
        match node.kind {
            NodeKind::Fn => {
                if let (Some(name), Some(ret)) = (&node.text, annotation_of(node)) {
                    fns.insert(crate::overload::canonical_fn_name(name), ret);
                }
            }
            NodeKind::Decl => {
                if let Some(name) = &node.text {
                    if let Some(ty) = annotation_of(node) {
                        vars.insert(name.clone(), ty);
                    } else if let Some(value) = node.children.last() {
                        if value.kind == NodeKind::Call {
                            if let Some(callee) = value.children.first() {
                                if let Some(ty_name) = &callee.text {
                                    vars.insert(name.clone(), Ty::Named(ty_name.clone()));
                                }
                            }
                        }
                    }
                }
            }
            NodeKind::Param => {
                if let (Some(name), Some(ty)) = (&node.text, annotation_of(node)) {
                    vars.insert(name.clone(), ty);
                }
            }
            _ => {}
        }
        if matches!(node.kind, NodeKind::Class | NodeKind::Record) {
            if let Some(name) = &node.text {
                for child in &node.children {
                    if matches!(child.kind, NodeKind::Implements | NodeKind::Extends) {
                        for ty in &child.children {
                            if let Some(base) = &ty.text {
                                is_a.entry(name.clone()).or_default().push(base.clone());
                            }
                        }
                    }
                }
            }
        }
        for child in &node.children {
            walk(child, vars, fns, is_a);
        }
    }
    walk(root, &mut vars, &mut fns, &mut is_a);
    (vars, fns, is_a)
}

fn is_sub(a: &Ty, b: &Ty, is_a: &HashMap<String, Vec<String>>) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (Ty::Named(x), Ty::Named(y)) => {
            if y == "Error" {
                return true;
            }
            let mut stack = vec![x.clone()];
            let mut seen = HashSet::new();
            while let Some(current) = stack.pop() {
                if !seen.insert(current.clone()) {
                    continue;
                }
                if let Some(bases) = is_a.get(&current) {
                    for base in bases {
                        if base == y {
                            return true;
                        }
                        stack.push(base.clone());
                    }
                }
            }
            false
        }
        _ => false,
    }
}

fn ty_of_expr(
    expr: &Node,
    vars: &HashMap<String, Ty>,
    fns: &HashMap<String, Ty>,
) -> Ty {
    match expr.kind {
        NodeKind::Name => expr
            .text
            .as_ref()
            .and_then(|n| vars.get(n).cloned())
            .unwrap_or(Ty::Unknown),
        NodeKind::Call => expr
            .children
            .first()
            .filter(|c| c.kind == NodeKind::Name)
            .and_then(|c| c.text.as_ref())
            .map(|n| crate::overload::canonical_fn_name(n))
            .and_then(|n| fns.get(&n).cloned())
            .unwrap_or(Ty::Unknown),
        NodeKind::Postfix if expr.text.as_deref() == Some("?") => {
            match expr.children.first().map(|c| ty_of_expr(c, vars, fns)) {
                Some(Ty::Generic(base, args)) if base == "Result" && args.len() == 2 => {
                    args[0].clone()
                }
                Some(Ty::Nullable(inner)) => *inner,
                _ => Ty::Unknown,
            }
        }
        _ => Ty::Unknown,
    }
}

/// 把命名宏的定义体剪掉（保留 `Macro` 声明节点本身）。
///
/// 理由见 `check` 里的注释：宏模板在展开前没有形参绑定，任何基于当前作用域
/// 的检查都只会误报。展开后的片段由 eval / lower 的 `sugar_with_program` 处理。
///
/// `comptime fn …` 也被解析成 `Macro`（text 是 `fn`），但它是**构建期函数**而不是
/// 语法模板：它有自己的形参绑定，仍按原有语义检查（`basic/17-metaprogramming` 的
/// KNOWN_CHECK_GAPS 就是这么来的）。
fn prune_macro_templates(node: &Node) -> Node {
    let is_template = node.kind == NodeKind::Macro
        && node
            .text
            .as_deref()
            .is_some_and(|text| !matches!(text, "fn" | "function"));
    if is_template {
        let mut out = node.clone();
        out.children.clear();
        return out;
    }
    let mut out = node.clone();
    out.children = node.children.iter().map(prune_macro_templates).collect();
    out
}

pub fn check(root: &Node, table: &SymbolTable) -> Vec<CheckError> {
    // ADR 0041：管道在共享前端糖化成普通 Call；check / eval / lower 都只消费这一份改写。
    let (sugared, pipe_errors) = crate::pipe::sugar(root, table);
    // 命名宏的定义体是**模板**：形参（`e`）在这里没有绑定，宏体内的调用 / 成员
    // 也没有可检查的实参类型。展开前对它做语义检查只会误报（`e |> add(3)` 的
    // `add(3)` 会被当成真调用）。这里只保留声明节点本身，交给展开后的二次糖化。
    let sugared = prune_macro_templates(&sugared);
    let root = &sugared;
    let mut errors: Vec<CheckError> = pipe_errors
        .into_iter()
        .map(|error| CheckError {
            start: error.start,
            end: error.end,
            code: match error.kind {
                crate::pipe::PipeErrorKind::Arity => CheckCode::Arity,
                crate::pipe::PipeErrorKind::Target => CheckCode::PipeTarget,
            },
            message: error.message,
        })
        .collect();
    let resolution = resolve(root, table);
    let (vars, fns, is_a) = build_env(root);
    let mut question_errors = Vec::new();
    walk_question(root, &vars, &fns, &is_a, &Ty::Unknown, &mut question_errors);
    let types = build_types(root);
    let vars = infer_bindings(root, &types);
    let pattern_bindings = collect_pattern_bindings(root);
    let extends = collect_extends(root);
    walk(
        root,
        root,
        table,
        &resolution,
        &types,
        &vars,
        &pattern_bindings,
        &extends,
        None,
        &mut errors,
    );
    errors.extend(question_errors);
    errors.extend(typing_check(root));
    // 「Result 不许静默丢弃」：这一条是**语言规则**（0004 的错误模型只有 `?` 与
    // `switch` 两条出口），不是风格提示，所以与其它编译期规则一起进同一个门。
    errors.extend(must_use_errors(root));
    // 下降之前就必须跑完的规则（标识符混排 / 分区循环 / 返回类型标注）。
    // **判据只有 `pre_lower_errors` 这一处**：`lower_source` 入口与 `henosis build`
    // 都指向它，不在别处另抄一份。
    errors.extend(pre_lower_errors(root));
    // 元组解构的编译期规则（0004「元组」）：个数不匹配必须在编译期报，不是运行期
    errors.extend(tuple_errors(root));
    // 形参默认值引用了本函数的形参：默认值在调用点求值，那里没有形参的绑定。
    // 判据与下降 / 解释器共用 `default_referencing_param`，文案共用 `default_param_message`。
    default_param_errors(root, &mut errors);
    errors
}

/// 「`Result` 不许静默丢弃」：语句位置的裸调用如果返回 `Result`，就必须被 `?` 传播、
/// 被 `switch` 解构，或被 `let` 接住。
///
/// 判据只看**丢弃**的那一侧：语句块（`Block`）的最后一条语句是块尾值（函数返回值），
/// 不是丢弃，所以整块跳过——`fn f() -> Result<…> { ok() }` 与 `Ok(x)` 作为分支体
/// 照旧合法。保守取舍：`for` / `while` 体与语句位置 `if` 分支的「块尾」同样按块尾
/// 放过；先把最典型的两处（顶层语句、块中非尾语句）钉住，宁可漏报也不误报。
///
/// 为什么是**编译错误**而不是警告：语言里取 `Result` 载荷只有 `?` 与 `switch`
/// 两条明路（0004「错误模型」），丢掉一个 `Result` 等于把错误路径删掉——那是
/// 语义改变，不是风格问题。`Integer.parse("42")` 一行写完曾被静默放行（实测 exit 0、无输出）。
pub fn must_use_errors(root: &Node) -> Vec<CheckError> {
    let env = collect_ty_env(root);
    let mut errors = Vec::new();
    walk_discarded(root, &env, &mut errors);
    errors
}

fn walk_discarded(node: &Node, env: &TyEnv, errors: &mut Vec<CheckError>) {
    match node.kind {
        // 块尾是这一块的**值**，不是丢弃：交给标注 / 返回类型那两条规则去判。
        NodeKind::Block => {
            let last = node.children.len().saturating_sub(1);
            for (index, stmt) in node.children.iter().enumerate() {
                if index != last {
                    report_discarded(stmt, env, errors);
                }
                walk_discarded(stmt, env, errors);
            }
        }
        // 模块顶层**没有**块尾值：每条语句的产物都是丢弃的（`Integer.parse("42")` 就写在这里）。
        NodeKind::Module => {
            for stmt in &node.children {
                report_discarded(stmt, env, errors);
                walk_discarded(stmt, env, errors);
            }
        }
        _ => {
            for child in &node.children {
                walk_discarded(child, env, errors);
            }
        }
    }
}

/// 一条语句是不是「丢弃了 Result」。
fn report_discarded(stmt: &Node, env: &TyEnv, errors: &mut Vec<CheckError>) {
    if stmt.kind != NodeKind::ExprStmt {
        return;
    }
    let Some(value) = stmt.children.first() else {
        return;
    };
    if !matches!(infer_vty(value, env), Vty::Result(_, _)) {
        return;
    }
    errors.push(CheckError {
        start: value.start,
        end: value.end,
        code: CheckCode::MustUse,
        message: "这个表达式返回 Result，但结果被丢弃了：用 `?` 传播、用 `switch` 解构 Ok/Err，或先 `let` 接住再处理".to_string(),
    });
}

/// 「默认值引用了形参」这条规则**只有一份判据**，三个执行体都调它。
fn default_param_errors(root: &Node, errors: &mut Vec<CheckError>) {
    fn walk(node: &Node, errors: &mut Vec<CheckError>) {
        if node.kind == NodeKind::Fn {
            if let Some(param) = default_referencing_param(node) {
                let name = node.text.clone().unwrap_or_default();
                // 范围盖住整条声明：默认值表达式本身的 token 区间要另外找，
                // 而报错要指向「这个函数的默认值有问题」。
                errors.push(CheckError {
                    start: node.start,
                    end: node.end,
                    code: CheckCode::DefaultCitesParam,
                    message: default_param_message(&name, &param),
                });
            }
        }
        for child in &node.children {
            walk(child, errors);
        }
    }
    walk(root, errors);
}

/// 用户写的入口 `main`（无参）：`fn main()` 就是 void 入口，**不要求**返回类型标注。
///
/// 判据只有这一份：`lower` 的 `user_main_position` 也调它（与两个原生后端
/// 早已同流的「第一条无参 main」约定一致）。带参数的 `main(x)` 不是入口，
/// 仍按普通函数检查——它会返回值，就该写标注。
pub fn is_entry_main(item: &Node) -> bool {
    item.kind == NodeKind::Fn
        && item.text.as_deref() == Some("main")
        && !item.children.iter().any(|child| child.kind == NodeKind::Param)
}

/// 没有返回类型标注的函数里，哪些其实**没有返回值**（块尾只做副作用）→ void。
///
/// 判据**只有这一份**：`check` 的「非 void 必须标注」与 `lower` 的返回类型兜底
/// 结算都走它。三条都来自「旧直译后端的 `return_ctype` / `tail_is_unit_expr`」，
/// 这里只是把它们收进一处：
///
/// - 块尾是 `print` / `write` / `Log.setLevel` / 已判定为 void 的用户函数 → void；
/// - 其余 → 有值（默认落 `Text`，但 0039 之后这类函数在 check 层就被拒了）。
///
/// **固定点**：`fn a() { b() }` 的 void 判定取决于 `b`，而 `b` 可能写在 `a` 后面；
/// 互相调用收敛到「都不是 void」。只允许把「有值」提升成 void，反复到不再变化，
/// 所以结果与声明顺序无关。
pub fn unannotated_void_fns(root: &Node) -> HashSet<usize> {
    let mut all: Vec<&Node> = Vec::new();
    collect_fn_nodes(root, &mut all);
    let candidates: Vec<&Node> = all
        .into_iter()
        .filter(|node| annotation_of(node).is_none())
        .collect();
    if candidates.is_empty() {
        return HashSet::new();
    }
    // 重名的（重载）不参与「尾调用的是不是 void 函数」的判定：按源码名查表本来就
    // 查不到重载，硬算只会让同名函数互相污染。
    let mut name_count: HashMap<&str, usize> = HashMap::new();
    for node in &candidates {
        if let Some(name) = node.text.as_deref() {
            *name_count.entry(name).or_insert(0) += 1;
        }
    }
    let mut void_names: HashSet<String> = HashSet::new();
    let mut settled: HashSet<usize> = HashSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for node in &candidates {
            if settled.contains(&node.start) {
                continue;
            }
            if !body_is_void(node, &void_names) {
                continue;
            }
            settled.insert(node.start);
            changed = true;
            if let Some(name) = node.text.as_deref() {
                if name_count.get(name).copied().unwrap_or(0) == 1 {
                    void_names.insert(name.to_string());
                }
            }
        }
    }
    settled
}

/// 收集整棵树里的函数节点（顶层 `fn` 与类型 / extend 里的方法都算）。
///
/// `pub(crate)`：`lower` 的返回类型结算要遍历同一批节点（两份遍历迟早漂开）。
pub(crate) fn collect_fn_nodes<'n>(node: &'n Node, out: &mut Vec<&'n Node>) {
    if node.kind == NodeKind::Fn {
        out.push(node);
    }
    for child in &node.children {
        collect_fn_nodes(child, out);
    }
}

/// 函数体**不产生值**（void）吗？判据与两个原生后端的「隐式返回」规则逐条对齐：
///
/// - 「=> expr」形态：只有 unit 调用（print / write / void 函数）才没有值；
/// - 「{ … }」形态：块尾那条语句必须是**会被落成 return 的表达式**——
///   普通 ExprStmt、或 if / if-else 某一支的块尾；赋值、声明、循环、
///   return 语句本身都不算；
/// - 体内任何位置有**带值的 return**（不被内层 fn / lambda / comptime 吞掉）
///   都让函数变成「有返回值」。
///
/// 只按「块尾是不是 unit 调用」判会漏掉「fn f() { var x = 1 }」这种显然 void
/// 的写法，把它们也要求标注；而只按「块尾不是表达式就是 void」又会让
/// 「fn f() { if c { 1 } else { 2 } }」漏网（后端会把分支尾巴落成 return）。
fn body_is_void(node: &Node, void_names: &HashSet<String>) -> bool {
    let Some(body) = crate::eval::body_for(node) else {
        return false;
    };
    if body.kind != NodeKind::Block {
        return expr_is_unit_call(body, void_names);
    }
    if body_has_value_return(body) {
        return false;
    }
    match body.children.last() {
        None => true,
        Some(last) => !stmt_yields_value(last, void_names),
    }
}

/// 体内有没有「return <值>」。内层 fn / lambda / comptime 各自的 return 不算。
fn body_has_value_return(node: &Node) -> bool {
    if matches!(
        node.kind,
        NodeKind::Fn | NodeKind::Lambda | NodeKind::Macro | NodeKind::MacroCall | NodeKind::Quote
    ) {
        return false;
    }
    if node.kind == NodeKind::Unary
        && node.text.as_deref() == Some("return")
        && !node.children.is_empty()
    {
        return true;
    }
    node.children.iter().any(body_has_value_return)
}

/// 这条语句作为函数体块尾时会不会落成返回值。
fn stmt_yields_value(stmt: &Node, void_names: &HashSet<String>) -> bool {
    match stmt.kind {
        NodeKind::ExprStmt => match stmt.children.first() {
            // break / continue：没有值
            None => false,
            Some(inner) => match inner.kind {
                // return <值>：由 body_has_value_return 统一判定，这里不重复算
                NodeKind::Unary if inner.text.as_deref() == Some("return") => false,
                // 赋值语句的值在语句位置被丢弃（解释器与两个后端同口径）
                NodeKind::Binary if is_assign_op(inner.text.as_deref().unwrap_or("")) => false,
                NodeKind::Call => !expr_is_unit_call(inner, void_names),
                _ => true,
            },
        },
        // 语句形态的 if：分支块的块尾会被落成 return（if c { 1 } else { 2 }）。
        NodeKind::If => stmt
            .children
            .iter()
            .skip(1)
            .any(|branch| branch_yields_value(branch, void_names)),
        _ => false,
    }
}

/// if 的一个分支会不会落成返回值。
fn branch_yields_value(branch: &Node, void_names: &HashSet<String>) -> bool {
    match branch.kind {
        NodeKind::Block => branch
            .children
            .last()
            .is_some_and(|last| stmt_yields_value(last, void_names)),
        NodeKind::If | NodeKind::ExprStmt => stmt_yields_value(branch, void_names),
        // 表达式形态的分支：它本身就是值。
        _ => crate::lower::Lowerer::is_expression_kind(branch),
    }
}

/// 赋值 / 复合赋值的操作符：以 parser / eval 实际产生的 `%=` 为准；
/// `lower::assign_op_of` 仍写旧拼写 `mod=`，两边尚未统一（复核 R3，见 type-next2 报告）。
fn is_assign_op(text: &str) -> bool {
    matches!(text, "=" | "+=" | "-=" | "*=" | "/=" | "%=")
}

/// 算术二元 / 复合赋值运算符：操作数必须确定非空（0004「未判空直接参与运算 → 编译错误」）。
/// 单纯赋值 `=` 与比较 / 逻辑 / 位运算不在本规则内：`== null` / `is null` 仍是既有的判空写法。
fn is_arithmetic_binary_op(text: &str) -> bool {
    matches!(
        text,
        "+" | "-" | "*" | "/" | "%" | "mod" | "**" | "+=" | "-=" | "*=" | "/=" | "%="
    )
}

/// 一元算术运算符；与 `is_arithmetic_binary_op` 同一口径（0004 的可空值规则）。
/// parser 只有一元 `-`（没有一元 `+`），不要按二元表顺手加上死分支。
fn is_arithmetic_unary_op(text: &str) -> bool {
    matches!(text, "-")
}

/// 一个算术操作数若可能是 null（`T?` 类型或 null 字面量）就报 NullableOperand；
/// 若它是**刚写出来的值**且类型确定不是该运算符接受的值，就报 OperandType。
///
/// 推不出来（Unknown）或不是 fresh 值的名字 / 下标 / 成员 / 用户调用一律放行——与整个
/// checker 的「宁可漏报」同一口径（ADR 0042 推荐 B：标注只是静态提示，不能拿一个可能
/// 被写过的名字的声明类型去判「确定错了」）。
///
/// `accepts_text`：`+` 额外接受 Text 做拼接（解释器 `add` 的文本臂）。`+=` 只在左值
/// 本身是 Text 时由调用点的 `text_concat` 整段跳过，不在这里给 Text 开绿灯。
///
/// `judge_type`：是否在这一侧做新的类型判据。`+` / `+=` 的拼接取决于**另一侧**，所以
/// 调用点只在两侧都是 fresh 值时传 true（一侧可能过期就两侧都不判）。既有的
/// NullableOperand 不受 `judge_type` 影响，两侧照旧都判。
fn check_arithmetic_operand(
    operand: &Node,
    env: &TyEnv,
    op: &str,
    accepts_text: bool,
    judge_type: bool,
    errors: &mut Vec<CheckError>,
) {
    let ty = infer_vty(operand, env);
    if matches!(ty, Vty::Nullable(_) | Vty::NoneTy) {
        errors.push(CheckError {
            start: operand.start,
            end: operand.end,
            code: CheckCode::NullableOperand,
            message: format!(
                "{op} 的操作数可能为 null（类型是 {}）；先用 is not null 判空，或用 ?? 兜底",
                ty.describe()
            ),
        });
        return;
    }
    if !judge_type {
        return;
    }
    let Some(ty) = fresh_operand_vty(operand, env) else {
        return;
    };
    if !is_definitely_non_arithmetic(&ty, accepts_text, env) {
        return;
    }
    let accepted = if accepts_text {
        "Integer、Number 或 Text"
    } else {
        "Integer 或 Number"
    };
    errors.push(CheckError {
        start: operand.start,
        end: operand.end,
        code: CheckCode::OperandType,
        message: format!(
            "{op} 不能作用于 {}：该运算符只接受 {accepted}",
            ty.describe()
        ),
    });
}

/// 这个类型**确定**不是算术运算符能接受的值吗？
///
/// 只在确定时返回 true。判据是运行期语义本身：解释器的 `add` / `arith` 只认
/// `Value::Int` / `Value::Float` / `Value::Str`（`+` 对文本是拼接），其余一律报
/// 「需要数值或字符串」/「需要数值」；语言也没有运算符重载——`docs/stdlib/time.md`
/// 明确写「时间类型的唯一加减写法是 `.add`」。所以 Boolean、容器、元组、Result、
/// 函数值，以及身份明确的具名类型（见下），都不能参与算术。
///
/// 放行：`Unknown`（推不出来）、可空（由 NullableOperand 单独判）、以及
/// `accepts_text` 为真时的 Text。
///
/// 具名类型只认**能确定身份**的两类：`env.named_types`（本文件声明的 record / class /
/// interface）与 stdlib 门面类型（`is_stdlib_type`）。其余具名名（如并集别名）本阶段
/// 不建模，落「不知道」放行——它完全可能装着 Integer。
fn is_definitely_non_arithmetic(ty: &Vty, accepts_text: bool, env: &TyEnv) -> bool {
    match ty {
        Vty::Int | Vty::Num => false,
        Vty::Text => !accepts_text,
        // Bytes 没有任何算术（ADR 0044 D1：只有相等，没有大小比较）
        Vty::Bytes
        | Vty::Bool
        | Vty::List(_)
        | Vty::Map(_, _)
        | Vty::MapEntry(_, _)
        | Vty::Result(_, _)
        | Vty::Tuple(_)
        | Vty::Fn { .. } => true,
        // `Function` 是函数值形状的名字（`let f: Function = inc`），不是普通具名类型：
        // 运行期它就是 `Value::Function`，同样没有算术。
        Vty::Named(name) => {
            name == FUNCTION_TYPE_NAME || env.named_types.contains(name) || is_stdlib_type(name)
        }
        Vty::Nullable(_) | Vty::NoneTy | Vty::Unknown => false,
    }
}

/// 这个表达式是不是 ADR 0042 的「fresh 值」（**值的来源明确**）？
///
/// 白名单（刻意很短，只有语法上刚写出来的东西）：
/// - 字面量（`true` / `"x"` / `1` / `null`）；
/// - 列表 / 映射 / 元组 / 闭包字面量；
/// - 内建构造器（`Integer` / `Number` / `Ok` / `Err` / `MapEntry`）与用户类型构造器
///   （record / class / interface，`env.named_types`）；
/// - 比较 / 逻辑运算的结果（`==` `!=` `<` `<=` `>` `>=` `is` `is not` `and` `or`
///   `xor` 与一元 `not`）——结果一定是 Boolean；
/// - 静态 stdlib 调用（接收者是未被遮蔽的 stdlib 类型名，如 `Duration.seconds(1)`）；
/// - 函数名（唯一一条顶层函数声明的名字，且没有被任何绑定 / 形参 / 模式遮蔽）。
///
/// 其余一律 **Unknown**：名字（含 `let` / `var` 绑定、形参）、`Index`、`Member`、用户
/// 函数 / 闭包 / 实例方法调用、`if` / `switch` 表达式、`??`、算术 / 拼接结果……。
/// 名字不参与判定是 B 的设计：不需要作用域解析，遮蔽 / 同名重声明（`t6`–`t9`）与
/// 赋值 / 元素写入后的过期类型（`r*`）都不再是被误拒的理由。宁可漏报。
///
/// 返回值是用于**报错文案**的确定类型；`None` 表示「不是 fresh 值，或推不出类型」，
/// 新规则都按放行处理。既有 `NullableOperand` 仍用 `infer_vty`，不受这里影响。
fn fresh_operand_vty(node: &Node, env: &TyEnv) -> Option<Vty> {
    match node.kind {
        NodeKind::Literal => {
            let ty = literal_vty(node.text.as_deref().unwrap_or_default());
            ty.is_known().then_some(ty)
        }
        // 字节串字面量的类型恒为 `Bytes`（ADR 0044 D2）
        NodeKind::BytesLiteral => Some(Vty::Bytes),
        // 外层形状是语法本身决定的：即使元素类型推不出来，它仍然是 List / Map / Tuple。
        NodeKind::List | NodeKind::Map | NodeKind::Tuple => {
            let ty = infer_vty(node, env);
            ty.is_known().then_some(ty)
        }
        // `infer_vty` 对 Lambda 一律 Unknown（闭包参数类型未建模）。这里只做一个保守的
        // 外形状判定：闭包字面量一定是函数值，用它做算术运行期必然失败。
        NodeKind::Lambda => Some(Vty::Named(FUNCTION_TYPE_NAME.to_string())),
        // 比较 / 逻辑运算的结果一定是 Boolean（与两侧能不能比无关：比不出来时 run 本来也失败）。
        NodeKind::Binary
            if is_outcome_binary_op(node.text.as_deref().unwrap_or("")) =>
        {
            Some(Vty::Bool)
        }
        NodeKind::Unary if node.text.as_deref() == Some("not") => Some(Vty::Bool),
        NodeKind::Name => fresh_function_name_vty(node, env),
        NodeKind::Call => fresh_call_vty(node, env),
        _ => None,
    }
}

/// 结果类型与操作数无关的二元运算：比较与逻辑。
fn is_outcome_binary_op(text: &str) -> bool {
    matches!(
        text,
        "==" | "!=" | "<" | "<=" | ">" | ">=" | "is" | "is not" | "and" | "or" | "xor"
    )
}

/// 函数名作为值：只有**唯一一条**顶层声明、且没有被任何绑定遮蔽时才认。
///
/// 不看 `env.vars` 里的类型；只把函数声明自身的形状拿来报类型。参数/返回推不出来也
/// 无所谓——`Vty::Fn { .. }` 已经是确定非算术的外形状。
fn fresh_function_name_vty(node: &Node, env: &TyEnv) -> Option<Vty> {
    let name = node.text.as_deref()?;
    if env.bound_names.contains(name) || env.vars.contains_key(name) {
        return None;
    }
    let declarations = env.fns.get(&crate::overload::canonical_fn_name(name))?;
    if declarations.len() != 1 {
        return None;
    }
    let declaration = &declarations[0];
    Some(Vty::Fn {
        params: declaration.params.clone(),
        ret: Box::new(declaration.ret.clone()),
    })
}

/// 构造器调用 / 静态 stdlib 调用：只有**结构上确定**的这两种调用结果才算 fresh。
///
/// 用户函数、闭包、实例方法 / 成员调用一律不算：调用点允许 `Unknown` 实参，返回标注
/// 也不是运行期保证（复核 `s2` / `s3` / `s6`），实例方法还会读到被写过的元素（`r11`）。
fn fresh_call_vty(call: &Node, env: &TyEnv) -> Option<Vty> {
    let callee = call.children.first()?;
    match callee.kind {
        NodeKind::Name => fresh_constructor_call_vty(callee, env),
        NodeKind::Member => fresh_static_stdlib_call_vty(call, callee, env),
        _ => None,
    }
}

/// 内建构造器（`Integer` / `Number` / `Ok` / `Err` / `MapEntry`）与用户构造器。
///
/// 名字必须是**未绑定**的：同名局部变量 / 形参 / 模式变量会遮蔽它（没有作用域解析，
/// 所以全文件任何一处绑定同名都按遮蔽处理）。同名用户函数也不按内建构造器算——
/// 函数返回值不是值的事实。
fn fresh_constructor_call_vty(callee: &Node, env: &TyEnv) -> Option<Vty> {
    let name = callee.text.as_deref()?;
    if env.bound_names.contains(name) || env.vars.contains_key(name) {
        return None;
    }
    // 同名用户函数优先按「用户函数」保守放行：`named_types` 是全文件扫出来的（也含
    // 引号 / 宏里的声明），若它被函数名遮蔽，`R(...)` 的运行期结果是函数返回值，
    // 返回值标注不是值的事实。真正同名 record + fn 同时存在时也只是少报。
    if env.fns.contains_key(&crate::overload::canonical_fn_name(name)) {
        return None;
    }
    if env.named_types.contains(name) {
        return Some(Vty::Named(name.to_string()));
    }
    match name {
        "Integer" => Some(Vty::Int),
        "Number" => Some(Vty::Num),
        "Ok" | "Err" => Some(Vty::Result(
            Box::new(Vty::Unknown),
            Box::new(Vty::Unknown),
        )),
        "MapEntry" => Some(Vty::MapEntry(
            Box::new(Vty::Unknown),
            Box::new(Vty::Unknown),
        )),
        _ => None,
    }
}

/// 静态 stdlib 调用（`Duration.seconds(1)` / `Json.parse(...)` / `Math.max(...)`）：
/// 接收者必须是一个 stdlib 类型名且没有被任何绑定遮蔽；同时表里确实有同名的静态成员。
/// 只有这时 `infer_vty` 返回的类型才是「签名说了算」的结果，而不是实例方法的猜测。
fn fresh_static_stdlib_call_vty(call: &Node, callee: &Node, env: &TyEnv) -> Option<Vty> {
    let receiver = callee.children.first()?;
    if receiver.kind != NodeKind::Name {
        return None;
    }
    let base = receiver.text.as_deref()?;
    if env.bound_names.contains(base) || env.vars.contains_key(base) || !is_stdlib_type(base) {
        return None;
    }
    let member = crate::overload::canonical_fn_name(
        callee
            .text
            .as_deref()
            .unwrap_or_default()
            .trim_start_matches("?.")
            .trim_start_matches('.'),
    );
    let has_static = crate::stdlib_members::STD_MEMBERS.iter().any(|(owner, members)| {
        *owner == base
            && members
                .iter()
                .any(|(name, _, is_static)| *is_static && *name == member)
    });
    if !has_static {
        return None;
    }
    let ty = infer_vty(call, env);
    ty.is_known().then_some(ty)
}

/// 全文件扫描**被绑定的名字**：`let` / `var` / `const`、函数与 lambda 的形参、模式变量、
/// import 绑定。只用于「这个名字有没有可能被一个绑定 / 形参遮蔽」这一条保守判据，
/// 不参与任何类型推导（B 明确不做作用域解析，也不按名字取类型）。
fn collect_bound_names(node: &Node, out: &mut HashSet<String>) {
    match node.kind {
        NodeKind::Decl => {
            if let Some(name) = &node.text {
                out.insert(name.clone());
            }
        }
        // import 的 `show a, b` / `for(i, j) => ...` 把若干名字塞在一个字符串里；
        // 按标识符拆开全加进去（多算一个名字只是少报，不会误报）。
        NodeKind::ImportBinding | NodeKind::ForMarker => {
            if let Some(text) = &node.text {
                for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                    if !word.is_empty() {
                        out.insert(word.to_string());
                    }
                }
            }
        }
        NodeKind::Fn | NodeKind::Lambda => {
            for child in &node.children {
                if child.kind == NodeKind::Param
                    && let Some(name) = &child.text
                {
                    out.insert(name.clone());
                }
            }
        }
        NodeKind::Pattern => collect_pattern_names(node, out),
        _ => {}
    }
    for child in &node.children {
        collect_bound_names(child, out);
    }
}

/// 模式里的 `Name` 节点是绑定（for 子句的循环变量、switch 模式变量等）。
fn collect_pattern_names(node: &Node, out: &mut HashSet<String>) {
    if node.kind == NodeKind::Name
        && let Some(name) = &node.text
    {
        out.insert(name.clone());
    }
    for child in &node.children {
        collect_pattern_names(child, out);
    }
}

/// 一条「直接给名字赋值」语句（`x = rhs` / `x += rhs`）的 RHS 写回分类。
///
/// 右值先于外层目标写入求值，所以 RHS 只读时可以用写入前的窄化；RHS 自己写回的变量
/// 才必须在检查前恢复，而**外层 LHS 目标不应被 Rhs 内无关的写入连带失效**（review R5）。
enum AssignmentRhsMutation {
    /// 外层不是可延迟分析的名字赋值（含索引 / 字段目标、非赋值语句）。
    NotDeferable,
    /// RHS 有不可精确归属的 by-ref 形状：检查前整份 vars 保守失效。
    Opaque,
    /// RHS 内没有任何可识别的写回：检查前保留窄化，语句结束后整句失效。
    Pure,
    /// RHS 内有可归属的写回：检查前只恢复这些名字，语句结束后再整句失效。
    Names(HashSet<String>),
}

/// 对名字赋值语句的 RHS 做写回分类；`collect_mutated_names` 只看 RHS，不把外层 LHS
/// 目标算进来。`a = ((b = null) then (a + 1))` 因此只失效 RHS 写到的 b，a 仍保留
/// guard 后的非空窄化；若 RHS 自己写了 a，a 就在集合里，r1/r2/r3/r10 仍会报。
fn assignment_rhs_mutation(stmt: &Node) -> AssignmentRhsMutation {
    let expr = match stmt.kind {
        NodeKind::ExprStmt if stmt.children.len() == 1 => &stmt.children[0],
        _ => stmt,
    };
    if expr.kind != NodeKind::Binary
        || !expr.text.as_deref().is_some_and(is_assign_op)
        || !expr
            .children
            .first()
            .is_some_and(|lhs| lhs.kind == NodeKind::Name)
    {
        return AssignmentRhsMutation::NotDeferable;
    }
    let Some(rhs) = expr.children.get(1) else {
        return AssignmentRhsMutation::NotDeferable;
    };
    let mut mutated = HashSet::new();
    if collect_mutated_names(rhs, &mut mutated) {
        return AssignmentRhsMutation::Opaque;
    }
    if mutated.is_empty() {
        AssignmentRhsMutation::Pure
    } else {
        AssignmentRhsMutation::Names(mutated)
    }
}

/// 检查一条语句之前的失效动作；返回值表示语句走完后是否还要整句失效一次。
/// - 不可延迟 / Opaque：检查前整句失效（Opaque 即整份 vars），返回 false；
/// - RHS 只读 / RHS 有可归属写入：返回 true；Names 情况下检查前只恢复 RHS 写到的名字。
fn invalidate_before_statement(original: &TyEnv, flow_env: &mut TyEnv, stmt: &Node) -> bool {
    match assignment_rhs_mutation(stmt) {
        AssignmentRhsMutation::NotDeferable | AssignmentRhsMutation::Opaque => {
            invalidate_mutated_bindings(original, flow_env, stmt);
            false
        }
        AssignmentRhsMutation::Pure => true,
        AssignmentRhsMutation::Names(names) => {
            invalidate_names(original, flow_env, &names);
            true
        }
    }
}

/// 这个表达式求值后是不是 Unit（没有值可返回）。
///
/// `pub(crate)`：`lower` 的 `lower_branch` 必须按**同一份**判据决定
/// 「分支是值还是语句」——两处各写一份，就会一边当值、一边当语句。
pub(crate) fn expr_is_unit_call(expr: &Node, void_names: &HashSet<String>) -> bool {
    if expr.kind != NodeKind::Call {
        return false;
    }
    let Some(callee) = expr.children.first() else {
        return false;
    };
    match callee.kind {
        NodeKind::Name => {
            let name = callee.text.clone().unwrap_or_default();
            name == "print" || name == "write" || void_names.contains(&name)
        }
        NodeKind::Member => {
            let base = callee
                .children
                .first()
                .and_then(|receiver| receiver.text.clone())
                .unwrap_or_default();
            let method = crate::overload::canonical_fn_name(
                callee
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.'),
            );
            if base == "Log" && method == "setLevel" {
                return true;
            }
            void_names.contains(&method)
        }
        _ => false,
    }
}

/// 非 void 函数必须写返回类型标注（0039）。**这是语言规则，不是风格建议**：
/// 无标注时返回类型只能按块尾猜，猜错的表现是「静默按 Text 处理，然后 C 编译炸」，
/// 或者更糟——编过了、答案是错的。
///
/// 豁免只有两类：入口 `main()`（void 入口），以及块尾确实没有返回值的 void 函数
/// （判据见 `unannotated_void_fns`）。
pub fn missing_return_type_errors(root: &Node) -> Vec<CheckError> {
    let voids = unannotated_void_fns(root);
    let mut errors = Vec::new();
    walk_missing_returns(root, &voids, &mut errors);
    errors
}

fn walk_missing_returns(node: &Node, voids: &HashSet<usize>, errors: &mut Vec<CheckError>) {
    if node.kind == NodeKind::Fn
        && annotation_of(node).is_none()
        && !is_entry_main(node)
        && !voids.contains(&node.start)
    {
        let name = node.text.clone().unwrap_or_default();
        errors.push(CheckError {
            start: node.start,
            end: node.end,
            code: CheckCode::MissingReturnType,
            message: format!(
                "函数 {name} 没有写返回类型标注：返回类型只能按块尾推断，推不出来时会被兜底成 Text（产物可能编不过，或者编过了却给出错值）。请写成 fn {name}(…) -> 类型（例如 -> Integer）；确实没有返回值就写 -> None。只有入口 main() 与块尾只做副作用的 void 函数可以省略"
            ),
        });
    }
    for child in &node.children {
        walk_missing_returns(child, voids, errors);
    }
}

/// 名字编码要改写的节点类型——**与 `names.rs` 的 `rewrites` 同表**。
///
/// 那张表在 `names.rs` 里是私有的（编码只在 `encode_tree` 里做），这里镜像一份是为了
/// 能在下降**之前**用 AST 上的节点位置报错。改一边必须同步另一边；判据是
/// `names::encode_tree` 与 `Lowerer::encode_mir_names` 是否还覆盖同一批名字。
fn identifier_nodes(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Fn
            | NodeKind::Decl
            | NodeKind::Param
            | NodeKind::Name
            | NodeKind::Member
            | NodeKind::Field
            | NodeKind::Pattern
            | NodeKind::Class
            | NodeKind::Record
            | NodeKind::Interface
            | NodeKind::Extend
            | NodeKind::Type
            | NodeKind::Implements
            | NodeKind::Extends
            | NodeKind::ForClause
            | NodeKind::DefaultValue
    )
}

/// 标识符编码的单射性规则：连字符与下划线相邻的混排（`a-_b` / `a_-b` / `a--b`）
/// 会被 `names::encode_ident` 抹平成与另一个名字相同的产物符号。
///
/// **判据只有这一处**。原先它在 `lower.rs`（`lower::check_before_lowering`），只有
/// 下降路线跑它，于是 `henosis check` / `run` 放过而 `build` 拒绝——同一个程序两条结论。
/// 现在 `check::check` 通过 `pre_lower_errors` 调用它，四条路（check / build / run /
/// 直接 `lower_source`）共用同一份判据与同一句文案（文案来自 `names::ambiguity_message`）。
pub fn ambiguous_identifier_errors(root: &Node) -> Vec<CheckError> {
    fn walk(node: &Node, errors: &mut Vec<CheckError>) {
        if identifier_nodes(node.kind)
            && let Some(text) = node.text.as_deref()
            && crate::names::is_ambiguous(text)
        {
            errors.push(CheckError {
                start: node.start,
                end: node.end.max(node.start + 1),
                code: CheckCode::AmbiguousIdentifier,
                message: crate::names::ambiguity_message(text),
            });
        }
        for child in &node.children {
            walk(child, errors);
        }
    }
    let mut errors = Vec::new();
    walk(root, &mut errors);
    errors
}

/// 下降**之前**就必须跑完的编译期规则（`run` / `build` / `check` 共用的最小集）：
///
/// 1. 标识符混排（名字编码的单射性，`ambiguous_identifier_errors`）；
/// 2. 分区循环（0031 D7.1 / D7.2 / D6 的 `timeout:` 类型，`partition_errors`）；
/// 3. 非 void 函数必须写返回类型标注（0039，`missing_return_type_errors`）。
///
/// 这几条都是「两个旧直译后端在生成前都会跑」的规则，**判据只有这一处**：
/// - `check::check` 把它并进去，于是 `henosis check` / `lint` / LSP / `run` 全都有；
/// - `lower::check_before_lowering` 只调它、再把 token 下标换算成行号；
/// - `henosis build` 在下降之前跑完整 `check::check`，不再另开「只跑三条」的第二套门。
pub fn pre_lower_errors(root: &Node) -> Vec<CheckError> {
    let mut errors = reserved_syntax_errors(root);
    errors.extend(ambiguous_identifier_errors(root));
    check_partitions(root, &mut errors);
    // 0031 D6：`timeout:` 的静态类型必须是 Duration（需要绑定环境，见该函数注释）。
    errors.extend(partition_timeout_errors(root));
    errors.extend(missing_return_type_errors(root));
    errors.extend(if_branch_mix_errors(root));
    // ADR 0043 D1：extern / export 的签名、名字与闭集类型。
    errors.extend(ffi_errors(root));
    errors
}

// ---- 链接期 C ABI 的边界声明（ADR 0043 D1）----

/// C 标识符判据：`[A-Za-z_][A-Za-z0-9_]*`（ADR 0043 D1）。
///
/// 边界函数名必须满足它：kebab、反引号、连字符一律不接受；也**不**参与函数名的
/// 首字母大小写折叠（调用与导出都用原拼写）。
pub fn is_c_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// 一条边界错误：`end` 至少比 `start` 大 1（零宽错误编辑器上看不见）。
fn ffi_error(start: usize, end: usize, code: CheckCode, message: impl Into<String>) -> CheckError {
    CheckError {
        start,
        end: end.max(start + 1),
        code,
        message: message.into(),
    }
}

/// 收集到的一条边界声明：声明节点、方向，以及它在树里的父节点种类。
///
/// 父节点种类只用来判「是不是顶层」——`extern` / `export` 只能写模块作用域。
struct FfiDecl<'a> {
    node: &'a Node,
    modifier: crate::parser::FfiModifier,
    parent: Option<NodeKind>,
}

fn collect_ffi<'a>(
    node: &'a Node,
    parent: Option<NodeKind>,
    ffi: &mut Vec<FfiDecl<'a>>,
    plain: &mut Vec<(&'a Node, String)>,
) {
    if node.kind == NodeKind::Fn {
        match crate::parser::ffi_modifier(node) {
            Some(modifier) => ffi.push(FfiDecl {
                node,
                modifier,
                parent,
            }),
            None => {
                // 「普通 fn」只算顶层的：类型体 / extend 里的方法有自己的命名空间，
                // 与一个自由函数同名并不构成 C 符号冲突。
                if parent == Some(NodeKind::Module) {
                    plain.push((node, node.text.clone().unwrap_or_default()));
                }
            }
        }
    }
    for child in &node.children {
        collect_ffi(child, Some(node.kind), ffi, plain);
    }
}

/// 程序里声明了哪些 record（边界闭集允许「非泛型 record」作参数 / 返回值）。
fn record_names(root: &Node) -> HashSet<String> {
    fn walk(node: &Node, out: &mut HashSet<String>) {
        if node.kind == NodeKind::Record {
            if let Some(name) = &node.text {
                out.insert(name.clone());
            }
        }
        for child in &node.children {
            walk(child, out);
        }
    }
    let mut out = HashSet::new();
    walk(root, &mut out);
    out
}

/// 节点上挂的类型注解（`Type` / `TypeNullable` / `DecoratedType`）。
fn ffi_type_child(node: &Node) -> Option<&Node> {
    node.children.iter().find(|child| {
        matches!(
            child.kind,
            NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType,
        )
    })
}

/// 函数的返回类型：`Block` 之前、最后一个类型注解节点（与 `lower::return_type_of` 同口径）。
fn ffi_return_annotation(node: &Node) -> Option<&Node> {
    node.children
        .iter()
        .take_while(|child| child.kind != NodeKind::Block)
        .filter(|child| {
            matches!(
                child.kind,
                NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType,
            )
        })
        .last()
}

/// 边界闭集（ADR 0043 D1 / D3）：`Integer` / `Number` / `Text` / `Boolean` /
/// `None`（**仅返回值**）/ 非泛型 `record` / `List<T>` / `Result<T, E>` / `T?`，
/// 递归套用。`Map` / `Cell` / class / interface / union / 函数值 / 闭包都不在内。
fn ffi_abi_type(node: &Node, allow_none: bool, records: &HashSet<String>) -> Result<(), String> {
    match node.kind {
        NodeKind::TypeNullable => {
            let inner = node
                .children
                .first()
                .ok_or_else(|| "可空类型 T? 缺少内部类型".to_string())?;
            ffi_abi_type(inner, allow_none, records)
        }
        NodeKind::DecoratedType => {
            Err("带 with 修饰的类型（DecoratedType）不在边界闭集内".to_string())
        }
        NodeKind::Type => {
            let Some(name) = node.text.as_deref() else {
                return Err("元组类型不在边界闭集内".to_string());
            };
            match name {
                "Integer" | "int" | "integer" => Ok(()),
                "Number" | "number" | "float" | "Float" => Ok(()),
                "Text" | "text" | "String" | "string" => Ok(()),
                "Boolean" | "boolean" | "bool" => Ok(()),
                "None" | "none" | "Unit" | "unit" if allow_none && node.children.is_empty() => Ok(()),
                "None" | "none" | "Unit" | "unit" => {
                    Err("None 只能作返回值，不能作形参 / 字段 / 泛型实参".to_string())
                }
                "List" | "list" => match node.children.as_slice() {
                    [item] => ffi_abi_type(item, false, records),
                    _ => Err("List 需要恰好一个元素类型（List<T>）".to_string()),
                },
                "Result" | "result" => match node.children.as_slice() {
                    [ok, err] => {
                        ffi_abi_type(ok, false, records)?;
                        ffi_abi_type(err, false, records)
                    }
                    _ => Err("Result 需要恰好两个类型实参（Result<T, E>）".to_string()),
                },
                other => {
                    if !records.contains(other) {
                        return Err(format!(
                            "{other} 不在边界闭集内：只接受 Integer / Number / Text / Boolean / None（仅返回值）/ 非泛型 record / List<T> / Result<T, E> / T?；Map / Cell / class / interface / union / 函数值 / 闭包都不在内（ADR 0043 D1）"
                        ));
                    }
                    if node.children.is_empty() {
                        Ok(())
                    } else {
                        Err(format!("record {other} 不能带泛型实参（边界只收非泛型 record）"))
                    }
                }
            }
        }
        _ => Err("这里不是类型节点".to_string()),
    }
}

/// 边界声明的完整校验（ADR 0043 第一节）：命名、签名标注、闭集类型、重名与位置。
///
/// 判据只有这一处：`check::check` 经 `pre_lower_errors` 调它，于是 `check` /
/// `run` / `build` / `lower_source` / `lint` / LSP 看到的是同一批 `E-FFI-*`。
///
/// 这里只校验**声明本身**；「解释器不能跑 extern」「WASM 一律拒绝 FFI」是目标级
/// 拒绝，在 `main.rs`（判据用 [`has_extern`] / [`has_ffi`]）。
pub fn ffi_errors(root: &Node) -> Vec<CheckError> {
    let records = record_names(root);
    let mut found: Vec<FfiDecl<'_>> = Vec::new();
    let mut plain: Vec<(&Node, String)> = Vec::new();
    collect_ffi(root, None, &mut found, &mut plain);
    let mut errors = Vec::new();
    for decl in &found {
        let node = decl.node;
        let modifier = decl.modifier.as_str();
        if decl.parent != Some(NodeKind::Module) {
            errors.push(ffi_error(
                node.start,
                node.end,
                CheckCode::FfiSignature,
                format!(
                    "{modifier} fn 只能声明在顶层（模块作用域）：写在函数体 / 类型体里没有可链接的 C 符号（ADR 0043 D1）"
                ),
            ));
        }
        let name = node.text.clone().unwrap_or_default();
        if name.is_empty() {
            errors.push(ffi_error(
                node.start,
                node.end,
                CheckCode::FfiName,
                format!("{modifier} fn 缺少名字"),
            ));
        } else if !is_c_identifier(&name) {
            errors.push(ffi_error(
                node.start,
                node.end,
                CheckCode::FfiName,
                format!(
                    "边界函数名 {name} 不是 C 标识符（[A-Za-z_][A-Za-z0-9_]*）：kebab / 反引号 / 连字符都不行；边界函数也不参与首字母大小写折叠，调用与导出都用原拼写（ADR 0043 D1）"
                ),
            ));
        }
        for param in node
            .children
            .iter()
            .filter(|child| child.kind == NodeKind::Param)
        {
            let param_name = param.text.clone().unwrap_or_default();
            if param_name.is_empty() {
                errors.push(ffi_error(
                    param.start,
                    param.end,
                    CheckCode::FfiSignature,
                    format!("{name} 的形参缺少名字：边界签名要求每个位置形参都显式命名（ADR 0043 D1）"),
                ));
                continue;
            }
            if param
                .children
                .iter()
                .any(|child| child.kind == NodeKind::With && child.text.as_deref() == Some("by ref"))
            {
                errors.push(ffi_error(
                    param.start,
                    param.end,
                    CheckCode::FfiSignature,
                    format!(
                        "{name} 的形参 {param_name} 用了 by ref：边界只按值传参（指针 / 引用语义不在 v1 的闭集内，ADR 0043 D1）"
                    ),
                ));
            }
            if param
                .children
                .iter()
                .any(|child| child.kind == NodeKind::DefaultValue)
            {
                errors.push(ffi_error(
                    param.start,
                    param.end,
                    CheckCode::FfiSignature,
                    format!(
                        "{name} 的形参 {param_name} 有默认值：边界签名不接受默认值 / 命名实参差异，C 侧也没有这个东西（ADR 0043 D1）"
                    ),
                ));
            }
            match ffi_type_child(param) {
                None => errors.push(ffi_error(
                    param.start,
                    param.end,
                    CheckCode::FfiSignature,
                    format!("{name} 的形参 {param_name} 必须显式标注类型：边界声明不接受推断（ADR 0043 D1）"),
                )),
                Some(ty) => {
                    if let Err(message) = ffi_abi_type(ty, false, &records) {
                        errors.push(ffi_error(
                            ty.start,
                            ty.end,
                            CheckCode::FfiType,
                            format!("{name} 的形参 {param_name} 类型不在边界闭集内：{message}"),
                        ));
                    }
                }
            }
        }
        match ffi_return_annotation(node) {
            None => errors.push(ffi_error(
                node.start,
                node.end,
                CheckCode::FfiSignature,
                format!("{name} 必须显式写后置返回类型（-> 类型；没有返回值就写 -> None，ADR 0043 D1）"),
            )),
            Some(ty) => {
                if let Err(message) = ffi_abi_type(ty, true, &records) {
                    errors.push(ffi_error(
                        ty.start,
                        ty.end,
                        CheckCode::FfiType,
                        format!("{name} 的返回类型不在边界闭集内：{message}"),
                    ));
                }
            }
        }
    }
    // 重名：两条边界声明同名，或边界函数与顶层普通 fn 同名。C 标识符不折叠大小写，
    // 所以这里按原拼写比较；「折叠后同名」的那一类由符号表的 duplicates 报。
    for (index, decl) in found.iter().enumerate() {
        let Some(name) = decl.node.text.as_deref() else {
            continue;
        };
        if found
            .iter()
            .take(index)
            .any(|other| other.node.text.as_deref() == Some(name))
        {
            errors.push(ffi_error(
                decl.node.start,
                decl.node.end,
                CheckCode::FfiDup,
                format!(
                    "边界函数 {name} 重复声明：同一个程序里同名的 extern / export 只能有一条（C 标识符不参与大小写折叠，同名即冲突，ADR 0043 D1）"
                ),
            ));
        }
        if plain.iter().any(|(_, plain_name)| plain_name.as_str() == name) {
            errors.push(ffi_error(
                decl.node.start,
                decl.node.end,
                CheckCode::FfiDup,
                format!("边界函数 {name} 与普通 fn 重名：同一个 C 符号会被两处定义（ADR 0043 D1）"),
            ));
        }
    }
    errors
}

/// 程序里有没有 `extern` 声明：解释器必须在**运行前**拒绝（ADR 0043 D7）。
pub fn has_extern(root: &Node) -> bool {
    fn walk(node: &Node) -> bool {
        if crate::parser::ffi_modifier(node) == Some(crate::parser::FfiModifier::Extern) {
            return true;
        }
        node.children.iter().any(walk)
    }
    walk(root)
}

/// 程序里有没有任何边界声明（`extern` 或 `export`）：WASM 目标一律拒绝（ADR 0043 D7）。
pub fn has_ffi(root: &Node) -> bool {
    fn walk(node: &Node) -> bool {
        if crate::parser::ffi_modifier(node).is_some() {
            return true;
        }
        node.children.iter().any(walk)
    }
    walk(root)
}

/// `view` 在 2026-12-19 的决定（issue #9）中保持为**保留语法**：
/// 语法仍可解析，但尚未实现；任何执行/构建路径都必须明确报错，不能静默跳过。
/// `|>` 已按 ADR 0041 落地（共享前端糖化），不再是保留语法。
pub const RESERVED_VIEW_MESSAGE: &str =
    "`view` 是保留语法，尚未实现（见 docs/roadmap.md 的「剩余缺口」/ issue #9）";

/// 找出所有保留语法的使用点。判据只有这一处：`check::check`、`run`、`build`、
/// `lint` 与 LSP 都经由 `pre_lower_errors` 得到同一批 `E-RESERVED` 诊断。
pub fn reserved_syntax_errors(root: &Node) -> Vec<CheckError> {
    fn walk(node: &Node, errors: &mut Vec<CheckError>) {
        let message = match node.kind {
            NodeKind::View => Some(RESERVED_VIEW_MESSAGE),
            _ => None,
        };
        if let Some(message) = message {
            errors.push(CheckError {
                start: node.start,
                end: node.end.max(node.start + 1),
                code: CheckCode::ReservedSyntax,
                message: message.to_string(),
            });
        }
        for child in &node.children {
            walk(child, errors);
        }
    }
    let mut errors = Vec::new();
    walk(root, &mut errors);
    errors
}

/// `if c then <值> else <语句>` 这种**混用**分支必须明确报错。
///
/// 语言里 `if` 的分支只允许两种一致的形状（解释器 `exec_if` 走 `exec_stmt`，
/// 值分支与语句分支都能「执行」，所以它**不报错**——但那正是静默错值的来源）：
///
/// | then / else | 语义 | 这里 |
/// |---|---|---|
/// | 都是值 | `if` 的值就是那一支 | 放行 |
/// | 都没有值 | 执行完是 Unit | 放行 |
/// | **一支值、一支没有值** | **没有合理类型** | **报错** |
///
/// 为什么必须报错而不是「按 Unit 处理」：`let x = if c then 1 else print("x")`
/// 在解释器上**印 1**（then 走值那支），两个后端却各自落一个临时量——
/// 三路互不相同，而每一路都能编过。这是最坏的一类不一致：能编、能跑、答案错。
///
/// 判据是**类型**不是 AST 形状：`print(...)` 的返回类型是 `None`，
/// 而 `f()`（返回 `Integer`）是值。按形状判会把后者误报成语句。
///
/// 判据只有这一份：四个执行体（check / lint / LSP / run）经 `check::check`
/// 与 `lower::check_before_lowering` 拿到同一条规则。
pub(crate) fn if_branch_mix_errors(root: &Node) -> Vec<CheckError> {
    // 没有返回标注的 void 函数名（块尾只做副作用）——它们同样是「调用后没有值」。
    // 与 `unannotated_void_fns` 用同一张表，不另算一份。
    let void_starts = unannotated_void_fns(root);
    let mut void_names: HashSet<String> = HashSet::new();
    {
        let mut all: Vec<&Node> = Vec::new();
        collect_fn_nodes(root, &mut all);
        for node in all {
            if void_starts.contains(&node.start) {
                if let Some(name) = node.text.as_deref() {
                    void_names.insert(name.to_string());
                }
            }
        }
    }
    let mut errors = Vec::new();
    walk_if_branch_mix(root, &void_names, &mut errors);
    walk_unit_value_position(root, &void_names, &mut errors);
    errors
}

/// 两支都产出 Unit 的 `if` 出现在**值位置**时必须报错。
///
/// `let x = if true then print("a") else print("b")` 的 `x` 是 Unit——
/// 解释器上 `print(x)` 什么都不印，而两个后端各自落一个临时量：
/// LLVM 印 `false`（静默错值），C 直接编译失败（`hi_int x = hi_print_str(...)`）。
/// 三路互不相同，所以这里明确拒绝，而不是让三条路各猜一种。
///
/// 判据：`if`/表达式 `if` 的两支**都** `branch_yields_unit` 为真，
/// 且它正处在「需要值」的位置（声明初值 / 实参 / return / 赋值右值）。
fn walk_unit_value_position(
    node: &Node,
    void_names: &HashSet<String>,
    errors: &mut Vec<CheckError>,
) {
    let mut check = |candidate: &Node, what: &str, errors: &mut Vec<CheckError>| {
        if matches!(candidate.kind, NodeKind::If | NodeKind::IfExpr)
            && candidate.children.len() >= 3
            && branch_yields_unit(&candidate.children[1], void_names)
            && branch_yields_unit(&candidate.children[2], void_names)
        {
            errors.push(CheckError {
                start: candidate.start,
                end: candidate.end.max(candidate.start + 1),
                code: CheckCode::IfBranchUnitValue,
                message: format!(
                    "这个 if 的两支都是语句（没有值），整体是 Unit，不能用在{what}位置\
                     ——解释器与两个后端对它各给一种结果。请把它当**语句**写，\
                     或让两支都产出值"
                ),
            });
        }
    };
    match node.kind {
        NodeKind::Decl => {
            if let Some(init) = node.children.last() {
                check(init, "声明初值", errors);
            }
        }
        NodeKind::Unary if node.text.as_deref() == Some("return") => {
            if let Some(value) = node.children.first() {
                check(value, " return ", errors);
            }
        }
        NodeKind::Binary if is_assign_op(node.text.as_deref().unwrap_or("")) => {
            if let Some(value) = node.children.get(1) {
                check(value, "赋值右值", errors);
            }
        }
        _ => {}
    }
    for child in &node.children {
        walk_unit_value_position(child, void_names, errors);
    }
}

/// 遍历整棵树，对每个 `if` / 表达式 `if` 检查两支的值形态是否一致。
fn walk_if_branch_mix(node: &Node, void_names: &HashSet<String>, errors: &mut Vec<CheckError>) {
    if matches!(node.kind, NodeKind::If | NodeKind::IfExpr) && node.children.len() >= 3 {
        let then_branch = &node.children[1];
        let else_branch = &node.children[2];
        if branch_yields_unit(then_branch, void_names)
            != branch_yields_unit(else_branch, void_names)
        {
            errors.push(CheckError {
                start: node.start,
                end: node.end.max(node.start + 1),
                code: CheckCode::IfBranchMixed,
                message: "if 的两支分支形态不一致：一支产出值、另一支是语句（Unit）——两者没有共同的类型。请让两支都产出值（例如把语句那一支改成表达式），或都改成语句".to_string(),
            });
        }
    }
    for child in &node.children {
        walk_if_branch_mix(child, void_names, errors);
    }
}

/// 一个 `if` 分支**产出 Unit**（没有值）吗？
///
/// 三种分支形态：
/// - `{ … }` 块：看块尾（块尾是 Unit 调用 → 没有值；否则是值）；
/// - 表达式 / 语句：按 `expr_is_unit_call` 判——**这是类型判据**，
///   `print(...)` / `write(...)` / 已判定为 void 的用户函数调用都是 Unit，
///   而 `f()`（返回 Integer）是值；
/// - 其余（`return` / 循环 / 声明等语句形态）：没有值。
fn branch_yields_unit(branch: &Node, void_names: &HashSet<String>) -> bool {
    match branch.kind {
        NodeKind::Block => match branch.children.last() {
            None => true,
            Some(last) => stmt_yields_unit(last, void_names),
        },
        // `if c then a else b` 里嵌套的 if：递归看它的两支。
        NodeKind::If | NodeKind::IfExpr if branch.children.len() >= 3 => {
            branch_yields_unit(&branch.children[1], void_names)
                && branch_yields_unit(&branch.children[2], void_names)
        }
        NodeKind::Call => expr_is_unit_call(branch, void_names),
        NodeKind::ExprStmt => match branch.children.first() {
            None => true,
            Some(inner) => stmt_yields_unit(inner, void_names),
        },
        // `return` 是语句；`-` / `+` / `not` **不是**——判别只看 text，
        // 按 node.kind 一刀切会把 `return if n < 0 then -1 else 1` 的 `-1`
        // 误判成语句（2026-12-02 实测，native_parity 当场抓到）。
        NodeKind::Unary => branch.text.as_deref() == Some("return"),
        NodeKind::While | NodeKind::For | NodeKind::Switch => true,
        // 其余表达式形态（字面量、名字、算术……）都是值。
        _ => !crate::lower::Lowerer::is_expression_kind(branch),
    }
}

/// 一条**语句**（作为块尾）产出 Unit 吗？
fn stmt_yields_unit(stmt: &Node, void_names: &HashSet<String>) -> bool {
    match stmt.kind {
        NodeKind::ExprStmt => match stmt.children.first() {
            None => true,
            Some(inner) => stmt_yields_unit(inner, void_names),
        },
        NodeKind::Call => expr_is_unit_call(stmt, void_names),
        NodeKind::If | NodeKind::IfExpr if stmt.children.len() >= 3 => {
            branch_yields_unit(&stmt.children[1], void_names)
                && branch_yields_unit(&stmt.children[2], void_names)
        }
        // `return` 与**赋值**：语句位置的值被丢弃，没有值留下来。
        // 其余 Binary（`1 + 2`）仍是表达式；其余 Unary（`-1`）同理。
        NodeKind::Unary => stmt.text.as_deref() == Some("return"),
        NodeKind::Binary => is_assign_op(stmt.text.as_deref().unwrap_or("")),
        _ => false,
    }
}

#[derive(Debug, Default)]
pub(crate) struct TypeInfo {
    pub(crate) fields: Vec<String>,
    pub(crate) methods: Vec<String>,
}

/// 子类 → 直接父类（`class B extends A`）。
///
/// 单继承：`extends` 子节点下只取**第一个**类型名（与 `eval::extends_chain`、
/// `lower::lower_type_decl` 同口径）。**这一份是全仓 check 侧的唯一来源**：
/// 成员检查（`check_member` 的 `super`）与 `build_types` 的父链合并都从它取，
/// 不再各自在 AST 上找一遍 `Extends` 子节点。
fn collect_extends(root: &Node) -> HashMap<String, String> {
    let mut extends = HashMap::new();
    fn walk(node: &Node, extends: &mut HashMap<String, String>) {
        if matches!(node.kind, NodeKind::Class | NodeKind::Record) {
            if let Some(name) = &node.text {
                if let Some(base) = node
                    .children
                    .iter()
                    .find(|c| c.kind == NodeKind::Extends)
                    .and_then(|c| c.children.first())
                    .and_then(|t| t.text.clone())
                {
                    extends.insert(name.clone(), base);
                }
            }
        }
        for child in &node.children {
            walk(child, extends);
        }
    }
    walk(root, &mut extends);
    extends
}

/// `start` 自己 + 它的 `extends` 链（父、祖父……不含接口）。
///
/// 环保护：互相 `extends` 时停下来。与 `eval::extends_chain` 同一判据、同一顺序。
fn extends_chain(start: &str, extends: &HashMap<String, String>) -> Vec<String> {
    let mut chain = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut current = Some(start.to_string());
    while let Some(name) = current {
        if !seen.insert(name.clone()) {
            break;
        }
        current = extends.get(&name).cloned();
        chain.push(name);
    }
    chain
}

pub(crate) fn build_types(root: &Node) -> HashMap<String, TypeInfo> {
    let mut types = HashMap::new();
    fn walk(node: &Node, types: &mut HashMap<String, TypeInfo>) {
        if matches!(
            node.kind,
            NodeKind::Record | NodeKind::Class | NodeKind::Interface
        ) {
            if let Some(name) = &node.text {
                let mut info = TypeInfo::default();
                for child in &node.children {
                    if child.kind == NodeKind::Block {
                        for item in &child.children {
                            match item.kind {
                                NodeKind::Field => {
                                    if let Some(f) = &item.text {
                                        info.fields.push(f.clone());
                                    }
                                }
                                NodeKind::Fn => {
                                    if let Some(m) = &item.text {
                                        info.methods.push(m.clone());
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                types.insert(name.clone(), info);
            }
        }
        for child in &node.children {
            walk(child, types);
        }
    }
    walk(root, &mut types);

    // 接口默认方法、extend 追加的方法与**父类的方法**都算「存在的成员」。
    //
    // 少一条就是一条独立的成员决议在漂移：这里的 `implements` 合了、`extends` 没合，
    // 于是 `class B extends A` 的实例调 `b.name()` 在 check 阶段就被判「类型 B 没有成员 name」，
    // 而解释了同一件事的 `eval::find_method` 早已沿链找到了——check 先拒绝，run 根本轮不到。
    let mut implements: HashMap<String, Vec<String>> = HashMap::new();
    let mut extensions: HashMap<String, Vec<String>> = HashMap::new();
    // 子类 → 直接父类：取 `collect_extends`，不在 AST 上再找一遍 `Extends`。
    let extends = collect_extends(root);
    fn collect_relations(
        node: &Node,
        implements: &mut HashMap<String, Vec<String>>,
        extensions: &mut HashMap<String, Vec<String>>,
    ) {
        if node.kind == NodeKind::Class {
            if let Some(name) = &node.text {
                let list: Vec<String> = node
                    .children
                    .iter()
                    .filter(|c| c.kind == NodeKind::Implements)
                    .flat_map(|c| c.children.iter())
                    .filter_map(|t| t.text.clone())
                    .collect();
                if !list.is_empty() {
                    implements.insert(name.clone(), list);
                }
            }
        }
        if node.kind == NodeKind::Extend {
            if let Some(name) = &node.text {
                let entry = extensions.entry(name.clone()).or_default();
                for child in &node.children {
                    if child.kind == NodeKind::Block {
                        for member in &child.children {
                            if member.kind == NodeKind::Fn {
                                if let Some(method) = &member.text {
                                    entry.push(method.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        for child in &node.children {
            collect_relations(child, implements, extensions);
        }
    }
    collect_relations(root, &mut implements, &mut extensions);

    // 父类的方法按链合并进来。从**最上层往下**走，这样子类自己声明的方法在后面
    // 覆盖同名父方法时仍然保留一份（成员检查只看「有没有」，重复无害；顺序也不影响）。
    // 链与环保护都走 `extends_chain`（与 `eval::extends_chain` 同一判据）。
    let chain_of = |start: &str| -> Vec<String> {
        let mut chain = extends_chain(start, &extends);
        chain.remove(0); // 去掉自己：这里要的是「祖先」
        chain.reverse();
        chain
    };
    let inherited_from_parents: Vec<(String, Vec<String>)> = extends
        .keys()
        .map(|child| {
            let mut methods = Vec::new();
            for base in chain_of(child) {
                if let Some(info) = types.get(&base) {
                    methods.extend(info.methods.iter().cloned());
                    methods.extend(info.fields.iter().cloned());
                }
            }
            (child.clone(), methods)
        })
        .collect();

    let inherited: Vec<(String, Vec<String>)> = implements
        .iter()
        .map(|(class, list)| {
            let mut methods = Vec::new();
            for interface in list {
                if let Some(info) = types.get(interface) {
                    methods.extend(info.methods.iter().cloned());
                }
            }
            (class.clone(), methods)
        })
        .collect();
    for (class, methods) in inherited {
        if let Some(info) = types.get_mut(&class) {
            info.methods.extend(methods);
        }
    }
    // 父类的成员（方法 + 字段）先合进来，再合 extend 追加的方法。
    // 父类自己的 `extend` 块对子类同样成立，所以下面 `extensions` 那一轮要再沿链展开一次
    // （见后面的 `extensions_via_parents`）。
    for (child, members) in inherited_from_parents {
        if let Some(info) = types.get_mut(&child) {
            info.methods.extend(members);
        }
    }
    // 父类身上的 `extend` 对子类实例一样成立：把每个类型的 extend 方法沿 extends 链
    // 分发下去。少了这一步，`extend A { fn hi() }` + `class B extends A` 会在 check 阶段
    // 被判「类型 B 没有成员 hi」，而解释器的 find_method 明明沿链找到了它。
    let via_parents: Vec<(String, Vec<String>)> = extends
        .keys()
        .map(|child| {
            let mut methods = Vec::new();
            for base in chain_of(child) {
                if let Some(list) = extensions.get(&base) {
                    methods.extend(list.iter().cloned());
                }
            }
            (child.clone(), methods)
        })
        .collect();
    for (child, methods) in via_parents {
        if let Some(info) = types.get_mut(&child) {
            info.methods.extend(methods);
        }
    }
    for (target, methods) in extensions {
        if let Some(info) = types.get_mut(&target) {
            info.methods.extend(methods);
        }
    }

    types
}

/// 变量名 → 类型名，供成员访问检查使用。
///
/// 与重载决议共用同一份绑定推导（`TyEnv`）：显式注解、构造器调用与无标注绑定的
/// 链式推导都在那里。这里只取「推成了具名类型」的绑定——内建类型名在
/// `types`（record / class / interface）里查不到，成员检查本来也会放行。
fn infer_bindings(root: &Node, types: &HashMap<String, TypeInfo>) -> HashMap<String, String> {
    collect_ty_env(root)
        .vars
        .into_iter()
        .filter_map(|(name, ty)| match ty {
            Vty::Named(ty) if types.contains_key(&ty) => Some((name, ty)),
            _ => None,
        })
        .collect()
}

/// 绑定在当前作用域里的名字：模式绑定 + **lambda 形参**。
///
/// lambda 形参必须算进来：`m.mapValues(x => x.name)` 里的 `x` 既不在 `vars`
/// 也不在符号表里，漏了它 `undefined_receiver_name` 就会把合法的 lambda
/// 判成「未定义的变量」（实测误杀 `map_generic` 的 record 用例）。
/// 两类都是「由某个语法构造引入、生命周期限于该构造内」的名字，判据同源。
fn collect_pattern_bindings(root: &Node) -> HashSet<String> {
    let mut names = HashSet::new();
    fn walk(node: &Node, names: &mut HashSet<String>) {
        // lambda 形参：`Lambda` 的 `Param` 子节点。
        if node.kind == NodeKind::Lambda {
            for child in &node.children {
                if child.kind == NodeKind::Param {
                    if let Some(name) = &child.text {
                        names.insert(name.clone());
                    }
                }
            }
        }
        if node.kind == NodeKind::Pattern {
            fn gather(node: &Node, names: &mut HashSet<String>) {
                if node.kind == NodeKind::Name {
                    if let Some(name) = &node.text {
                        names.insert(name.clone());
                    }
                }
                for child in &node.children {
                    gather(child, names);
                }
            }
            gather(node, names);
        }
        for child in &node.children {
            walk(child, names);
        }
    }
    walk(root, &mut names);
    names
}

/// 成员访问静态检查用的表达式类型推导。
///
/// 返回 `Option<String>` 的 `None` 只表示**「推不出来」**（Lambda、quote、comptime、
/// 模式绑定、内建容器的元素类型……）。调用方遇到 `None` 必须放行——那是「我不知道」，
/// 不是「它不存在」。「它不存在」（未定义变量）由 `undefined_name` 单独判定。
/// **两者不允许共用同一个返回值**：混在一起正是「`zzz.nope` 静默放过」的成因。
///
/// 深度上限是必须的：`Member(o, .f)` 要递归 `type_of(o)`，畸形 AST 会让它无限递归。
/// 上限取 32——比任何真实表达式链都深；越界即「推不出来」。
const TYPE_OF_DEPTH_LIMIT: usize = 32;

fn type_of(
    expr: &Node,
    table: &SymbolTable,
    types: &HashMap<String, TypeInfo>,
    vars: &HashMap<String, String>,
    pattern_bindings: &HashSet<String>,
) -> Option<String> {
    type_of_at(expr, table, types, vars, pattern_bindings, 0)
}

fn type_of_at(
    expr: &Node,
    table: &SymbolTable,
    types: &HashMap<String, TypeInfo>,
    vars: &HashMap<String, String>,
    pattern_bindings: &HashSet<String>,
    depth: usize,
) -> Option<String> {
    if depth > TYPE_OF_DEPTH_LIMIT {
        return None;
    }
    let next = depth + 1;
    match expr.kind {
        NodeKind::Name => {
            let name = expr.text.as_deref()?;
            if pattern_bindings.contains(name) {
                return None;
            }
            if let Some(ty) = vars.get(name) {
                return Some(ty.clone());
            }
            // 绑定表里没有、符号表里却有同名**值**声明（形参 / 已折叠到别处的变量）时
            // 取它的外层类型名。`fn` 不算：函数当值时类型是签名，不是成员接收者。
            table
                .symbols
                .iter()
                .rev()
                .find(|s| s.name == name && s.kind != "fn" && s.type_name.is_some())
                .and_then(|s| s.type_name.clone())
        }
        // 字面量的类型是确定的，且与标注检查的 `literal_vty` 同一份判据——
        // 不在两处各写一遍「哪些字面量是文本」。
        NodeKind::Literal => {
            let ty = literal_vty(&expr.text.clone().unwrap_or_default());
            if ty.is_known() {
                Some(ty.describe())
            } else {
                None
            }
        }
        // `b"…"` 的类型名就是 `Bytes`（ADR 0044 D2）
        NodeKind::BytesLiteral => Some(Vty::Bytes.describe()),
        NodeKind::Call => {
            let callee = expr.children.first()?;
            match callee.kind {
                NodeKind::Name => {
                    let name = callee.text.as_deref()?;
                    table
                        .symbols
                        .iter()
                        .rev()
                        .find(|s| {
                            s.kind == "fn" && crate::overload::same_fn_name(&s.name, name)
                        })
                        .and_then(|s| s.ret.clone().or_else(|| s.type_name.clone()))
                }
                // 链式调用 `o.get().nope()`：先算接收者的类型，再在这个类型的成员表
                // 里查方法 `m` 的返回类型。成员表只有 `build_types` 那一份。
                NodeKind::Member => {
                    let receiver = callee.children.first()?;
                    let receiver_ty =
                        type_of_at(receiver, table, types, vars, pattern_bindings, next)?;
                    member_declared_type(table, types, &receiver_ty, &member_label(callee)?, true)
                }
                _ => None,
            }
        }
        // 字段访问 `o.f`：接收者推得出具名类型时，查这个类型里字段 `f` 的标注类型。
        NodeKind::Member => {
            let receiver = expr.children.first()?;
            let receiver_ty =
                type_of_at(receiver, table, types, vars, pattern_bindings, next)?;
            let member = member_label(expr)?;
            member_declared_type(table, types, &receiver_ty, &member, false)
        }
        // `xs[i]`：元素类型写在类型实参里，而 `vars` 只存外层名（`List`），
        // 推不出元素类型——那是「不知道」，不是「不存在」。
        NodeKind::Index => None,
        _ => None,
    }
}

/// `Member` 节点的成员名（去掉 `.x` / `?.x` 的前缀）。
fn member_label(node: &Node) -> Option<String> {
    node.text.as_deref().map(|label| {
        label
            .trim_start_matches("?.")
            .trim_start_matches('.')
            .to_string()
    })
}

/// 在**已声明的成员**里查 `type_name.member` 的类型。
///
/// 「这个类型有没有这个成员」的事实源是 `build_types`（与 `check_member` 同一条），
/// 这里只在**已经确认成员存在**之后补一层「它的类型是什么」：
/// - 字段：取符号表里那条 `field` 声明的外层类型名；
/// - 方法：取 `fn` 的返回类型标注；重载返回类型不一致时返回 `None`（不猜）。
///
/// `folding`：方法名参与 0004 首字母折叠，字段名不折叠——与 `check_member` 同口径。
/// 返回 `None` 表示「查不到声明类型」，调用方只能当作「不知道」。
fn member_declared_type(
    table: &SymbolTable,
    types: &HashMap<String, TypeInfo>,
    type_name: &str,
    member: &str,
    folding: bool,
) -> Option<String> {
    let info = types.get(type_name)?;
    let matches = |declared: &str| {
        if folding {
            crate::overload::same_fn_name(declared, member)
        } else {
            declared == member
        }
    };
    let is_method = info.methods.iter().any(|m| matches(m));
    let is_field = info.fields.iter().any(|f| f == member);
    if is_method {
        // 重载的返回类型不一致时不猜：把「不知道」伪装成确定类型会让上层的
        // 成员检查误杀合法程序。
        let mut found: Option<&String> = None;
        let mut inconsistent = false;
        for symbol in table
            .symbols
            .iter()
            .filter(|s| s.kind == "fn" && matches(&s.name))
        {
            let Some(ret) = symbol.ret.as_ref().or(symbol.type_name.as_ref()) else {
                continue;
            };
            match found {
                None => found = Some(ret),
                Some(seen) if seen == ret => {}
                Some(_) => {
                    inconsistent = true;
                    break;
                }
            }
        }
        if inconsistent {
            return None;
        }
        if let Some(ret) = found {
            return Some(ret.clone());
        }
    }
    if is_field {
        return table
            .symbols
            .iter()
            .find(|s| s.kind == "field" && s.name == member && s.type_name.is_some())
            .and_then(|s| s.type_name.clone());
    }
    None
}

/// 成员访问的静态检查。
///
/// `owner` 是**当前所在的类型名**（`class` / `record` 体内的方法为 `Some`，顶层为 `None`），
/// 只有 `super.<成员>` 需要它：`super` 的「上一层」由它决定。
fn check_member(
    node: &Node,
    table: &SymbolTable,
    types: &HashMap<String, TypeInfo>,
    vars: &HashMap<String, String>,
    pattern_bindings: &HashSet<String>,
    extends: &HashMap<String, String>,
    owner: Option<&str>,
    errors: &mut Vec<CheckError>,
) {
    let Some(receiver) = node.children.first() else { return };
    let Some(label) = node.text.as_deref() else { return };
    let member = label.trim_start_matches("?.").trim_start_matches('.');
    // `super.<成员>`：**先于** `type_of` 处理。`type_of` 只认变量与调用，
    // `super` 两样都不是，返回 None 后整个函数静默 return——
    // 那正是「`super.nope()` 在 check 通过、在 run 报错」的成因。
    if receiver.kind == NodeKind::Name && receiver.text.as_deref() == Some("super") {
        let Some(owner) = owner else {
            errors.push(CheckError {
                start: node.start,
                end: node.end,
                code: CheckCode::UnknownMember,
                message: "super 只能在类型（class / record）的方法体内使用：它指的是当前类型从它继承来的那一层".into(),
            });
            return;
        };
        // 从**父类**开始找：跳过 owner 自己。链与 `build_types` 的父链合并同源。
        let mut chain = extends_chain(owner, extends);
        chain.remove(0);
        if chain.iter().any(|base| {
            types.get(base).is_some_and(|info| {
                info.fields.iter().any(|f| f == member)
                    || info
                        .methods
                        .iter()
                        .any(|m| crate::overload::same_fn_name(m, member))
            })
        }) {
            return;
        }
        errors.push(CheckError {
            start: node.start,
            end: node.end,
            code: CheckCode::UnknownMember,
            message: format!("类型 {owner} 的父链上没有成员 {member}（super 从 {owner} 的父类开始找）"),
        });
        return;
    }
    // `Text` 没有 `.length`：`length` 在 UNIVERSAL_MEMBERS 里（集合类的通用成员），
    // 但字符串不是集合——文本长度**必须按单位**（见 `TEXT_LENGTH_MESSAGE` 的说明）。
    // 这条要放在 UNIVERSAL_MEMBERS **之前**，否则通用成员的放行会把它整个盖掉。
    if member == "length" {
        if let Some(ty) = type_of(receiver, table, types, vars, pattern_bindings) {
            if matches!(ty.as_str(), "Text" | "String" | "string") {
                errors.push(CheckError {
                    start: node.start,
                    end: node.end,
                    code: CheckCode::UnknownMember,
                    message: TEXT_LENGTH_MESSAGE.into(),
                });
                return;
            }
        }
    }
    // `Text` 也没有 `.isEmpty`：`docs/stdlib/core/text.md` 没有登记它，
    // 而 `list.md:17` / `map.md:22` 把 `isEmpty` 登记在 `Countable` 上——
    // 那份契约只覆盖集合，不覆盖文本。与 `Text.length` 同一类：不是「后端没做」，
    // 是**语言没定义**（见 `TEXT_ISEMPTY_MESSAGE`）。
    // 同样要放在 UNIVERSAL_MEMBERS **之前**，否则 `isEmpty` 的白名单会整个盖掉它。
    if member == "isEmpty" {
        if let Some(ty) = type_of(receiver, table, types, vars, pattern_bindings) {
            if matches!(ty.as_str(), "Text" | "String" | "string") {
                errors.push(CheckError {
                    start: node.start,
                    end: node.end,
                    code: CheckCode::UnknownMember,
                    message: TEXT_ISEMPTY_MESSAGE.into(),
                });
                return;
            }
        }
    }
    if UNIVERSAL_MEMBERS.contains(&member) {
        return;
    }
    // **名字存在性**先于成员决议：接收者是裸名字、而且在所有作用域里都找不到，
    // 那么它根本不是一个值——报「未定义的变量」，与 `run` / `lower` 同一个结论、
    // 同一个顺序（它们也是先解析接收者、再找成员）。
    //
    // 这一步是 `None` 的**第二种含义**的落点：`type_of` 返回 `None` 只能说
    // 「我不知道它是什么类型」，不能推出「它不存在」；而「符号表里查无此名」是
    // **确定的**「不存在」。两者混用一个返回值，就是 `zzz.nope` 被静默放过的原因。
    // **类型体内一律不判名字存在性**：`class Circle(let radius: Number)` 的构造字段
    // 不在 AST 里（parser 把它整个吞进 Class 节点的文本），只有 `eval::class_fields`
    // 那种「拿源码切片再切括号」的做法才看得见它——check 手上没有 src / tokens。
    // 于是 `fn first() -> Integer => items[0]` 里的 `items` 在这里「查无此名」，
    // 报出去就是误杀 `examples/runnable/50-class-field-types`。
    // 这条线宁可漏报：类型体内的未定义变量交给 `run` / `lower`（它们有源码）。
    if owner.is_none() {
        if let Some(name) = undefined_receiver_name(receiver, table, vars, pattern_bindings) {
            errors.push(CheckError {
                start: receiver.start,
                end: receiver.end,
                code: CheckCode::UndefinedVariable,
                message: format!("未定义的变量 {name}"),
            });
            return;
        }
    }
    let Some(ty) = type_of(receiver, table, types, vars, pattern_bindings) else { return };
    // 内建类型（Text / Integer / Number / Boolean / List / Map / Result …）没有
    // TypeInfo：它们的成员写在 `stdlib_members` 的生成表里（上游是 docs/stdlib，
    // 由 `scripts/gen-stdlib-members.ps1` 生成）。这条分支与上面用户类型的成员决议
    // 是同一件事的两种类型来源，判据共用 `member_exists`。
    if let Some(info) = types.get(&ty) {
        // 字段不折叠；方法参与首字母折叠（0004）。
        if info.fields.iter().any(|f| f == member)
            || info
                .methods
                .iter()
                .any(|m| crate::overload::same_fn_name(m, member))
        {
            return;
        }
        errors.push(CheckError {
            start: node.start,
            end: node.end,
            code: CheckCode::UnknownMember,
            message: format!("类型 {ty} 没有成员 {member}"),
        });
        return;
    }
    // 内建类型：标准库生成表里查不到就不是它的成员。**只在类型确实内建时才判**——
    // 具名类型走上面那条，`Option` 为 None 在这里就是「不是内建类型」，一律放行。
    if !is_builtin_type_name(&ty) {
        return;
    }
    if stdlib_member_exists(&ty, member) {
        return;
    }
    errors.push(CheckError {
        start: node.start,
        end: node.end,
        code: CheckCode::UnknownMember,
        message: format!("类型 {ty} 没有成员 {member}"),
    });
}

/// 内建类型的成员是否存在。
///
/// 只查生成表 `stdlib_members::STD_MEMBERS`——它的上游是 `docs/stdlib/**/*.md`，
/// 是「内建类型有哪些成员」的唯一事实源。`members_of` 已经做了 `int` / `string`
/// 这类别名归一。
///
/// 两处例外必须放行：
/// - 长度 / 克隆这类**通用成员**（`UNIVERSAL_MEMBERS`，调用方已提前放行）；
/// - 生成表里的 `Constants.X` 两级常量（`Math.Constants.Pi`）：它们不在 `member`
///   这一层，比的是 `Constants` 这一段。
fn stdlib_member_exists(type_name: &str, member: &str) -> bool {
    // `Bytes` 的成员先查本地的 P0 表（见 BYTES_MEMBERS：生成表还没有 bytes.md 那一行）
    if type_name == "Bytes" {
        return BYTES_MEMBERS.contains(&member);
    }
    // Text → Bytes 的显式入口（ADR 0044 D2）。生成表尚未收录 text.md 的这一行，
    // 与 BYTES_MEMBERS 一样先在这里临时放行。
    if type_name == "Text" && member == "bytes" {
        return true;
    }
    // `members_of` 只归一 `int` / `integer` / `string` 三个小写别名；`Vty::describe`
    // 给出的规范名是 `Text` / `Integer` / `Number` / `Boolean`，正好与生成表的
    // 门面名（`String` / `Integer` / `Number` / `Boolean`）差 `Text` 这一个。
    // 这层对应关系只在这里展开一次（与 `semantic::BUILTIN_TYPES` / describe_json 的
    // `type_aliases` 同源：`string` ↔ `String`，规范名是 `Text`）。
    let canonical = match type_name {
        "Text" => "String",
        other => other,
    };
    let Some(members) = crate::stdlib_members::members_of(canonical) else {
        return false;
    };
    members.iter().any(|(name, _, _)| {
        *name == member
            // 两级常量：成员名里带点时，首段就是这个成员。
            || name.split_once('.').is_some_and(|(head, _)| head == member)
    })
}

/// 接收者是不是一个**查无此名**的裸名字？是就返回名字。
///
/// 这是「它不存在」的唯一判据，必须**保守**：只有以下全部成立才算不存在——
///
/// 1. 接收者是裸 `Name`（`foo.bar.baz` 的接收者 `foo.bar` 不在这里判：它的
///    存在性由内层那一次成员访问负责）；
/// 2. 不是模式绑定（解构 / `for` 引入的名字，`vars` 与符号表里可能都没有）；
/// 3. 不在 `vars`（`TyEnv` 推出来的绑定）；
/// 4. 符号表里没有任何同名声明（变量 / 字段 / 形参 / 函数 / 类型都算「存在」）；
/// 5. 不是语言内建名（`print` / `Ok` / `this` / `super` …）或标准库门面与内建类型；
/// 6. 不是语言关键字或字面量关键字。
///
/// 任何一条不成立都返回 `None`——那是「不知道」，调用方必须放行。
fn undefined_receiver_name(
    receiver: &Node,
    table: &SymbolTable,
    vars: &HashMap<String, String>,
    pattern_bindings: &HashSet<String>,
) -> Option<String> {
    if receiver.kind != NodeKind::Name {
        return None;
    }
    let name = receiver.text.as_deref()?;
    if pattern_bindings.contains(name) || vars.contains_key(name) {
        return None;
    }
    if table.symbols.iter().any(|s| s.name == name) {
        return None;
    }
    if is_known_global_name(name) {
        return None;
    }
    Some(name.to_string())
}

/// 这个裸名字是不是**语言层面已知的全局名**（不是用户定义的，所以符号表里查不到）。
///
/// 多认一个名字的代价是**漏报**，少认一个是**误杀**——所以这里取「宁可漏报」：
/// 不确定的一律当已知。候选来源都是仓库里已有的单一事实源，不另抄一份清单。
fn is_known_global_name(name: &str) -> bool {
    // 语言关键字 / 值关键字 / 运算符词（`this` / `super` / `true` / `null` …）。
    if crate::parser::keyword_list().iter().any(|k| *k == name) {
        return true;
    }
    // 语言内建函数（print / write / Ok / Err / main …）。
    if matches!(name, "print" | "write" | "Ok" | "Err" | "main") {
        return true;
    }
    // 标准库门面（Math / Time / Json / Log / Fs / Process …）。
    if crate::completion::STD_NAMES
        .iter()
        .any(|(facade, _, _)| *facade == name)
    {
        return true;
    }
    // 标准库类型名（含 String / int 这类别名）。
    if crate::stdlib_members::members_of(name).is_some() {
        return true;
    }
    // 内建类型名（Integer / Number / Text / Boolean / None / List / Map / Result）。
    //
    // **不能**拿 `vty_of_name` 判：`overload::type_of_name` 对任何未知名字都返回
    // `Named(原样)`（它还要为具名类型服务），用它当「是不是内建」会得到恒 true，
    // 探针就永远不触发——这个坑实测踩过一次，测试 `undefined_receiver_is_reported`
    // 会把它钉住。
    if is_builtin_type_name(name) {
        return true;
    }
    false
}

/// 内建类型名（含 `int` / `string` 这类别名）。
///
/// 事实源是 `parser::describe_json` 的 `builtin_types` / `type_aliases`——
/// 与 LSP 的类型 hover、语义高亮同一份清单。**不在 check 里再抄一张表**：
/// 抄一份就是「新增内建类型时只改一处」的老问题，而这里的后果是误杀合法程序。
fn is_builtin_type_name(name: &str) -> bool {
    use std::sync::OnceLock;
    static BUILTIN: OnceLock<Vec<String>> = OnceLock::new();
    let names = BUILTIN.get_or_init(|| {
        let json = crate::parser::describe_json();
        let mut names: Vec<String> = Vec::new();
        // 只取 `"builtin_types":["A","B"]` 与 `"type_aliases":{"a":"A"}` 两段，
        // 其余字段（关键字 / 运算符）与本判据无关。
        for key in ["\"builtin_types\":[", "\"type_aliases\":{"] {
            let Some(start) = json.find(key) else { continue };
            let rest = &json[start + key.len()..];
            let end = rest.find(']').or_else(|| rest.find('}')).unwrap_or(rest.len());
            for quoted in rest[..end].split('"').skip(1).step_by(2) {
                // 类型别名段里 `"int":"Integer"` 的键与值都是名字，两个都要收。
                if quoted.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    names.push(quoted.to_string());
                }
            }
        }
        names
    });
    names.iter().any(|known| known == name)
}

/// 一条函数声明的**实参契约**：必填几个、总共几个、形参都叫什么。
///
/// 必填数只能看 Param 下的 DefaultValue 子节点，所以这个判断只有这一处实现。
/// 公开是给 LSP 的 textDocument/signatureHelp 用的：它需要「必填数 ≤ 实参个数 ≤ 总数」
/// 来挑重载，**不许**在 lsp.rs 里再数一遍默认值（那就是同一条规则两处实现，
/// 见 docs/lsp-references-plan.md §2.3 / §3）。
#[derive(Debug, Clone, Default)]
pub struct Signature {
    /// 没有默认值的形参个数
    pub required: usize,
    /// 形参总数
    pub total: usize,
    /// 形参名（声明顺序），命名实参按它对齐
    pub names: Vec<String>,
    /// 每个形参**有没有默认值**（声明顺序）。长度恒等于 `total`。
    ///
    /// 与 `required` 是同一份判据的两个投影：按位置补默认值必须知道
    /// 「**哪一个**形参可以省」，只知道「能省几个」补不出来。
    pub has_default: Vec<bool>,
}

pub fn signature_of(fn_node: &Node) -> Signature {
    let params: Vec<&Node> = fn_node
        .children
        .iter()
        .filter(|c| c.kind == NodeKind::Param)
        .collect();
    let has_default: Vec<bool> = params
        .iter()
        .map(|p| p.children.iter().any(|c| c.kind == NodeKind::DefaultValue))
        .collect();
    let required = has_default.iter().filter(|has| !**has).count();
    Signature {
        required,
        total: params.len(),
        names: params
            .iter()
            .map(|p| p.text.clone().unwrap_or_default())
            .collect(),
        has_default,
    }
}

/// 实参对不上形参的原因。
///
/// 单独一个枚举而不是直接给文案：三个执行体（`check` / 下降 / 解释器）都要
/// 在**同一处**判定、报**同一句**话。任何一处自己写 `args.len() != params.len()`
/// 就又是一份实现——那正是这条线反复出问题的地方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlignError {
    /// 必填形参没给全
    TooFew { required: usize, provided: usize },
    /// 实参多于形参总数
    TooMany { total: usize, provided: usize },
    /// 命名实参的名字在声明里不存在
    UnknownName(String),
    /// 同一个形参被给了两次（同名命名实参写两遍，或与位置实参撞上）
    Duplicate(String),
}

/// 对齐失败的**唯一**文案。
///
/// 三处共用一份的理由与上面一致：同一件事只留一种说法。
pub fn align_message(fn_name: &str, error: &AlignError) -> String {
    match error {
        AlignError::TooFew { required, provided } => format!(
            "{fn_name} 实参过少：至少需要 {required} 个，实际 {provided} 个"
        ),
        AlignError::TooMany { total, provided } => {
            format!("{fn_name} 实参过多：最多 {total} 个，实际 {provided} 个")
        }
        AlignError::UnknownName(name) => format!("{fn_name} 没有名为 {name} 的形参"),
        AlignError::Duplicate(name) => format!(
            "{fn_name} 的形参 {name} 被赋值了两次（命名实参与位置实参撞上，或同名实参写了两次）"
        ),
    }
}

/// 把一次调用的实参对齐到形参：返回**按声明顺序**的「实参下标 / None（用默认值）」。
///
/// 规则（与 docs/ecosystem/lsp.md「命名实参按声明里的序号对齐」同源）：
///
/// 1. 命名实参按**名字**落到声明里那个形参；
/// 2. 位置实参按声明顺序填**尚未被命名实参占用的**形参；
/// 3. 剩下的格子必须有默认值，否则是 `TooFew`；
/// 4. 名字不存在 / 同一个形参给两次 / 位置实参多到填不下，各自明确报错。
///
/// 早前没有这条规则的三路共用实现：解释器与两个后端都按**源码顺序 zip**
/// 绑定，于是 `sub(b: 1, a: 10)` 在三个执行体上都算成 `1 - 10 = -9`（三路一起错）。
pub fn align_args(
    sig: &Signature,
    arg_names: &[Option<&str>],
) -> Result<Vec<Option<usize>>, AlignError> {
    let mut slots: Vec<Option<usize>> = vec![None; sig.total];
    // 位置实参不回头：`f(1, b: 2)` 里第一个位置实参只能是第一个**未占用**的形参。
    let mut cursor = 0usize;
    for (index, name) in arg_names.iter().enumerate() {
        match name {
            Some(name) => {
                let Some(param) = sig.names.iter().position(|declared| declared == name) else {
                    return Err(AlignError::UnknownName((*name).to_string()));
                };
                if slots[param].is_some() {
                    return Err(AlignError::Duplicate((*name).to_string()));
                }
                slots[param] = Some(index);
            }
            None => {
                while cursor < sig.total && slots[cursor].is_some() {
                    cursor += 1;
                }
                if cursor >= sig.total {
                    return Err(AlignError::TooMany {
                        total: sig.total,
                        provided: arg_names.len(),
                    });
                }
                slots[cursor] = Some(index);
                cursor += 1;
            }
        }
    }
    for (index, slot) in slots.iter().enumerate() {
        if slot.is_none() && !sig.has_default.get(index).copied().unwrap_or(false) {
            return Err(AlignError::TooFew {
                required: sig.required,
                provided: arg_names.len(),
            });
        }
    }
    Ok(slots)
}

/// 默认值表达式里引用了**本函数的形参名**吗？是就返回那个名字。
///
/// 默认值在**调用点**求值（`lower.rs` 的 `collect_referenced_names` 与
/// `ir.rs` 的下降计划都写明了这一点），调用点没有形参的绑定——
/// `fn f(a: Integer, b: Integer = a * 2)` 里的 `a` 只可能读到**调用方**的同名变量，
/// 那是静默取错值。所以三路统一明确拒绝，而不是各读各的。
pub fn default_referencing_param(fn_node: &Node) -> Option<String> {
    let names = param_names_of(fn_node);
    let mut found = None;
    fn scan(node: &Node, names: &[String], found: &mut Option<String>) {
        if found.is_some() {
            return;
        }
        if node.kind == NodeKind::DefaultValue {
            if let Some(expr) = node.children.first() {
                *found = expr_citing_param(expr, names);
            }
            return;
        }
        for child in &node.children {
            scan(child, names, found);
        }
    }
    scan(fn_node, &names, &mut found);
    found
}

/// 一条函数声明里的形参名（声明顺序）。
pub fn param_names_of(fn_node: &Node) -> Vec<String> {
    fn_node
        .children
        .iter()
        .filter(|c| c.kind == NodeKind::Param)
        .filter_map(|p| p.text.clone())
        .collect()
}

/// 这个表达式里引用了 `names` 中的哪一个名字？
///
/// 用于「默认值引用了本函数形参」的判定（见 [`default_param_message`]）。
/// 只认 `Name` 节点：类型注解、字符串字面量里的同名文本都不是变量引用。
pub fn expr_citing_param(expr: &Node, names: &[String]) -> Option<String> {
    if expr.kind == NodeKind::Name {
        return expr
            .text
            .as_deref()
            .filter(|text| names.iter().any(|name| name == text))
            .map(|text| text.to_string());
    }
    expr.children
        .iter()
        .find_map(|child| expr_citing_param(child, names))
}

/// 「默认值不能引用形参」的**唯一**文案（`check` / 下降 / 解释器共用）。
pub fn default_param_message(fn_name: &str, param: &str) -> String {
    format!(
        "{fn_name} 的默认值引用了形参 {param}：默认值在调用点求值，那里没有形参的绑定（会读到调用方的同名变量）。请改成调用时显式传入"
    )
}

fn walk_question(
    node: &Node,
    vars: &HashMap<String, Ty>,
    fns: &HashMap<String, Ty>,
    is_a: &HashMap<String, Vec<String>>,
    current_ret: &Ty,
    errors: &mut Vec<CheckError>,
) {
    let mut ret = current_ret.clone();
    if node.kind == NodeKind::Fn {
        if let Some(annotation) = annotation_of(node) {
            ret = annotation;
        }
    }
    if node.kind == NodeKind::Postfix && node.text.as_deref() == Some("?") {
        if let Some(inner) = node.children.first() {
            let ty = ty_of_expr(inner, vars, fns);
            match &ty {
                Ty::Generic(base, args) if base == "Result" && args.len() == 2 => match &ret {
                    Ty::Generic(rbase, rargs) if rbase == "Result" && rargs.len() == 2 => {
                        if !is_sub(&args[1], &rargs[1], is_a) {
                            errors.push(CheckError {
                                start: node.start,
                                end: node.end,
                                code: CheckCode::QuestionErrorType,
                                message: "? 传播的错误类型与函数返回的错误类型不兼容".into(),
                            });
                        }
                    }
                    Ty::Unknown => {}
                    _ => errors.push(CheckError {
                        start: node.start,
                        end: node.end,
                        code: CheckCode::QuestionNotResult,
                        message: "? 传播 Result，但所在函数不返回 Result".into(),
                    }),
                },
                Ty::Nullable(_) => {
                    if !matches!(ret, Ty::Nullable(_) | Ty::Unknown) {
                        errors.push(CheckError {
                            start: node.start,
                            end: node.end,
                            code: CheckCode::QuestionNotNullable,
                            message: "? 传播可空值，但所在函数不返回可空类型".into(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    for child in &node.children {
        walk_question(child, vars, fns, is_a, &ret, errors);
    }
}

fn walk(
    node: &Node,
    root: &Node,
    table: &SymbolTable,
    resolution: &Resolution,
    types: &HashMap<String, TypeInfo>,
    vars: &HashMap<String, String>,
    pattern_bindings: &HashSet<String>,
    extends: &HashMap<String, String>,
    owner: Option<&str>,
    errors: &mut Vec<CheckError>,
) {
    if node.kind == NodeKind::Call {
        check_call(node, root, table, resolution, errors);
    }
    if node.kind == NodeKind::Member {
        check_member(
            node,
            table,
            types,
            vars,
            pattern_bindings,
            extends,
            owner,
            errors,
        );
    }
    // 进入 class / record 的体时记住「现在在哪个类型里」——`super` 要靠它取父类。
    // 方法体、字段默认值都在这棵子树下，不用逐个 Fn 再判一次。
    let inner_owner = if matches!(node.kind, NodeKind::Class | NodeKind::Record) {
        node.text.as_deref().or(owner)
    } else {
        owner
    };
    for child in &node.children {
        walk(
            child,
            root,
            table,
            resolution,
            types,
            vars,
            pattern_bindings,
            extends,
            inner_owner,
            errors,
        );
    }
}

/// 符号表里第 target 条声明对应的 Fn 节点。
///
/// Symbol::start 是声明关键字 token 的下标，按它回查 AST。LSP 要拿它喂 signature_of，
/// 所以一并公开：AST 形状的判断只留在这里，不在 lsp.rs 里另搜一遍。
pub fn find_fn<'a>(root: &'a Node, table: &SymbolTable, target: usize) -> Option<&'a Node> {
    let start = table.symbols.get(target)?.start;
    fn search<'a>(node: &'a Node, start: usize) -> Option<&'a Node> {
        if node.kind == NodeKind::Fn && node.start == start {
            return Some(node);
        }
        for child in &node.children {
            if let Some(found) = search(child, start) {
                return Some(found);
            }
        }
        None
    }
    search(root, start)
}

/// 符号表里 `start` 对应的 `Decl` 节点（`let` / `var` / `const`）。
fn find_decl<'a>(root: &'a Node, start: usize) -> Option<&'a Node> {
    fn search<'a>(node: &'a Node, start: usize) -> Option<&'a Node> {
        if node.kind == NodeKind::Decl && node.start == start {
            return Some(node);
        }
        for child in &node.children {
            if let Some(found) = search(child, start) {
                return Some(found);
            }
        }
        None
    }
    search(root, start)
}

/// 这个绑定在程序里有没有被重新赋值（`var g = f` 后 `g = g2`）。
///
/// 有的话初值签名就不是调用点的真实签名，闭包元数检查必须放弃，不能误杀。
fn binding_is_reassigned(root: &Node, resolution: &Resolution, target: usize) -> bool {
    fn walk(node: &Node, resolution: &Resolution, target: usize) -> bool {
        if node.kind == NodeKind::Binary
            && node
                .text
                .as_deref()
                .is_some_and(|text| matches!(text, "=" | "+=" | "-=" | "*=" | "/=" | "%="))
        {
            if let Some(lhs) = node.children.first()
                && lhs.kind == NodeKind::Name
                && resolution
                    .resolved
                    .iter()
                    .any(|entry| entry.start == lhs.start && entry.target == target)
            {
                return true;
            }
        }
        node.children
            .iter()
            .any(|child| walk(child, resolution, target))
    }
    walk(root, resolution, target)
}

/// 可调用绑定（`let g = add` / `let g = x => …`）的签名。
///
/// 只认两种**形状确定**的初值：lambda、以及指向唯一函数声明的裸名字。
/// 其余（条件表达式、成员、调用结果…）返回 None——推不出来就交回原有行为，不猜。
fn closure_binding_signature(
    root: &Node,
    table: &SymbolTable,
    resolution: &Resolution,
    target: usize,
) -> Option<Signature> {
    let symbol = table.symbols.get(target)?;
    if symbol.kind != "binding" {
        return None;
    }
    let decl = find_decl(root, symbol.start)?;
    let value = decl.children.last()?;
    // 可变绑定后面可能被重新赋成另一个函数：拿初值签名做元数检查会误杀。
    if binding_is_reassigned(root, resolution, target) {
        return None;
    }
    match value.kind {
        NodeKind::Lambda => Some(signature_of(value)),
        NodeKind::Name => {
            let referenced = resolution
                .resolved
                .iter()
                .find(|entry| entry.start == value.start)?
                .target;
            if table.symbols.get(referenced)?.kind != "fn" {
                return None;
            }
            // 重载函数不能当值（eval 的 function_value 已明确拒绝）；这里也不猜哪个签名。
            let referenced_symbol = &table.symbols[referenced];
            let overloads = table
                .symbols
                .iter()
                .filter(|symbol| {
                    symbol.kind == "fn"
                        && symbol.scope == referenced_symbol.scope
                        && crate::overload::same_fn_name(&symbol.name, &referenced_symbol.name)
                })
                .count();
            if overloads > 1 {
                return None;
            }
            find_fn(root, table, referenced).map(signature_of)
        }
        _ => None,
    }
}

fn check_call(
    call: &Node,
    root: &Node,
    table: &SymbolTable,
    resolution: &Resolution,
    errors: &mut Vec<CheckError>,
) {
    let Some(callee) = call.children.first() else { return };
    if callee.kind != NodeKind::Name {
        return;
    }
    let Some(name) = callee.text.as_deref() else { return };
    // 按**位置**取这次调用的被调绑定，不能按名字取第一个匹配：
    // 同名变量遮蔽同名函数时（`fn size` + `let size`），按名字找会拿到变量，
    // 下面 `kind != "fn"` 就直接返回——重载决议与实参检查被静默跳过。
    // `symbols::resolve` 现在给每个引用带上 `start`，可以精确对上 callee 这一个节点。
    let Some(target) = resolution
        .resolved
        .iter()
        .find(|r| r.start == callee.start)
        .map(|r| r.target)
    else {
        return;
    };
    // 内建 net 构造器（Tls / HeaderEntry / Request / Response / Url / Header / NetError）
    // 优先于同名值绑定：eval 的 `net::constructor_fields` 分支只要没有同名
    // class / record 就按构造器装配字段，不把它当闭包调用。这里必须同口径，
    // 否则文件后部的 `let Tls = (x) => …` 会让较早的 `Tls(.pinned, serverName: …)`
    // 被误报成闭包实参错误（net_constructor_argument_edges_run_three_way）。
    if crate::net::constructor_fields(name).is_some()
        && !table
            .symbols
            .iter()
            .any(|symbol| matches!(symbol.kind, "class" | "record") && symbol.name == name)
    {
        return;
    }
    // 调用目标可以是函数，也可以是**装着可调用闭包 / 函数值的绑定**（`let g = add`）。
    // 后者此前直接 return：`g(1)` 的实参个数从不在 check 报，直到解释器 / 下降期才炸。
    let signature = if table.symbols[target].kind == "fn" {
        // 重载：实参能不能对上由 overload::resolve 统一判定（参数个数也含在决议里），
        // 这里只对「只有一个同名声明」的情况做原有的具名实参 / 个数检查。
        {
            let scope = table.symbols[target].scope;
            let declarations = table
                .symbols
                .iter()
                .filter(|s| {
                    s.kind == "fn"
                        && s.scope == scope
                        && crate::overload::same_fn_name(&s.name, name)
                })
                .count();
            if declarations > 1 {
                return;
            }
        }
        let Some(fn_node) = find_fn(root, table, target) else { return };
        signature_of(fn_node)
    } else if table.symbols[target].kind == "binding" {
        // 定义顺序：**后声明**的同名绑定不能反过来影响较早的调用点。
        // symbols::resolve 在同一作用域取最后一条声明，不在这里按调用位置截断的话，
        // 文件后部的 `let Tls = …` / `let g = …` 会把前面的调用错误地算成闭包调用。
        if table.symbols[target].start > call.start {
            return;
        }
        let Some(signature) = closure_binding_signature(root, table, resolution, target) else {
            return;
        };
        signature
    } else {
        return;
    };

    let args: Vec<&Node> = call
        .children
        .iter()
        .skip(1)
        .filter(|c| c.kind == NodeKind::Param)
        .collect();
    let arg_names: Vec<Option<&str>> = args.iter().map(|a| a.text.as_deref()).collect();
    // 判据只有 `align_args` 一份：必填 / 总数 / 命名实参按名落位 / 重复赋值
    // 全在它里面，三个执行体共用。这里只负责把失败换成诊断。
    if let Err(error) = align_args(&signature, &arg_names) {
        let code = match error {
            AlignError::UnknownName(_) => CheckCode::UnknownParamName,
            _ => CheckCode::Arity,
        };
        errors.push(CheckError {
            start: call.start,
            end: call.end,
            code,
            message: align_message(name, &error),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;
    use crate::symbols::collect;

    fn errors_of(src: &str) -> Vec<CheckError> {
        let root = parse(src).root;
        let table = collect(&root);
        check(&root, &table)
    }

    /// 只要文案的版本（成员访问 / 未定义变量的用例读起来更直接）。
    fn messages(src: &str) -> Vec<String> {
        errors_of(src).into_iter().map(|e| e.message).collect()
    }

    // ---- 文本长度（缺口的「明确报错」一侧）----

    /// `Text` 没有 `.length`：`docs/stdlib/core/text.md` 只登记了
    /// `count(.inGrapheme)` / `.inByte` / `.inCodePoint`。
    /// 列表 / 映射的 `.length`（`Countable`）不受影响。
    #[test]
    fn text_has_no_length_but_lists_and_maps_do() {
        let msgs = messages("print(\"hello\".length)\n");
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].contains(".count(.inByte)"), "{msgs:?}");

        let msgs = messages("let s: String = \"héllo\"\nprint(s.length)\n");
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].contains(".count(.inGrapheme)"), "{msgs:?}");

        let msgs = messages(
            "let xs: List<Integer> = [1, 2]\nprint(xs.length)\nlet m = {\"a\": 1}\nprint(m.length)\n",
        );
        assert!(msgs.is_empty(), "{msgs:?}");
    }

    /// `Text` 没有 `.isEmpty`：`text.md` 没登记，`isEmpty` 只挂在
    /// `list.md:17` / `map.md:22` 的 `Countable` 上。
    ///
    /// **两个方向必须分开**（这就是本用例的判据）：
    /// - 列表 / 映射的 `.isEmpty()` 保留在成员表里，**不许被这条拒绝波及**；
    /// - 文本的两种形态（属性 `t.isEmpty` / 调用 `"" .isEmpty()`）都报同一句话。
    #[test]
    fn text_has_no_isempty_but_lists_and_maps_do() {
        for src in [
            "print(\"\".isEmpty())\n",
            "let t: String = \"abc\"\nprint(t.isEmpty)\n",
        ] {
            let msgs = messages(src);
            assert_eq!(msgs.len(), 1, "{src}: {msgs:?}");
            assert_eq!(
                msgs[0], crate::check::TEXT_ISEMPTY_MESSAGE,
                "{src}: 文案必须与后端同一句：{msgs:?}"
            );
        }

        let msgs = messages(
            "let xs: List<Integer> = [1, 2]\nprint(xs.isEmpty())\n\
             let parts: List<String> = [\"a\"]\nprint(parts.isEmpty())\n\
             let m = {\"a\": 1}\nprint(m.isEmpty())\nprint([3].isEmpty())\n",
        );
        assert!(msgs.is_empty(), "List / Map 的 isEmpty 必须仍然放行：{msgs:?}");
    }

    // ---- 元组解构（0004「元组」）----

    /// 个数不匹配必须在**编译期**报，文案指出期望几个、给了几个。
    #[test]
    fn tuple_destructuring_count_mismatch_is_a_check_error() {
        let errors = errors_of("var (a, b) = (1, 2, 3)\nprint(a)\nprint(b)\n");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0]
                .message
                .contains("元组解构的元素个数不匹配：模式期望 2 个，右值给出 3 个"),
            "{errors:?}"
        );
        let errors = errors_of("let (a, b, c) = (1, 2)\n");
        assert!(errors[0].message.contains("模式期望 3 个，右值给出 2 个"), "{errors:?}");
    }

    /// 嵌套解构逐层比对：内层个数不匹配同样报出来。
    #[test]
    fn nested_tuple_destructuring_is_checked_level_by_level() {
        let errors = errors_of("var (a, (b, c)) = (1, (2, 3))\nprint(a)\nprint(b)\nprint(c)\n");
        assert!(errors.is_empty(), "{errors:?}");
        let errors = errors_of("var (a, (b, c)) = (1, (2, 3, 4))\n");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("元素个数不匹配"), "{errors:?}");
    }

    /// 右值不是元组字面量时长度只有运行期知道：静态侧**不猜**，交给解释器兜底。
    #[test]
    fn destructuring_from_a_call_is_not_guessed_statically() {
        let errors = errors_of("fn pair() {\n    (1, 2)\n}\nvar (a, b) = pair()\nprint(a)\n");
        assert!(
            !errors.iter().any(|e| e.message.contains("元素个数不匹配")),
            "{errors:?}"
        );
    }

    #[test]
    fn too_few_arguments() {
        let errors = errors_of("fn f(a: Integer, b: Integer) -> Integer => a\nf(1)\n");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("实参过少"), "{:?}", errors);
    }

    /// 变量遮蔽同名函数时，调用点**仍然**绑到函数，实参检查照常进行。
    ///
    /// 修 `symbols::resolve` 的 call-aware 之前这里是**静默跳过**的：按名字取第一个
    /// 匹配拿到了变量，`kind != "fn"` 就返回。见 docs/lsp-references-plan.md §3.5。
    #[test]
    fn call_check_survives_a_shadowing_variable() {
        let errors = errors_of("fn size(a: Integer) -> Integer => a\nlet size = 3\nprint(size())\n");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("实参过少"), "{errors:?}");
    }

    /// 遮蔽关系不能反过来变成假阳性：实参对得上时不许报错。
    #[test]
    fn shadowing_variable_does_not_reject_valid_calls() {
        let errors = errors_of("fn size(a: Integer) -> Integer => a\nlet size = 3\nprint(size(1))\n");
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn too_many_arguments() {
        let errors = errors_of("fn f(a: Integer) -> Integer => a\nf(1, 2)\n");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("实参过多"), "{:?}", errors);
    }

    #[test]
    fn default_argument_is_optional() {
        let errors = errors_of("fn f(a: Integer, b: Integer = 1) -> Integer => a\nf(1)\n");
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn named_argument_must_exist() {
        let errors = errors_of("fn f(a: Integer) -> Integer => a\nf(b: 1)\n");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("没有名为"), "{errors:?}");
    }

    #[test]
    fn json_parse_target_record_is_inferred() {
        // 标注 Result<记录, JsonError> 时，? 取出的是记录，不是标量
        let errors = errors_of(
            "record Order {\n    id: String\n}\nlet loaded: Result<Order, JsonError> = Json.parse(\"x\")\nlet n: Integer = loaded?\n",
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("Order"), "{errors:?}");
        let ok = errors_of(
            "record Order {\n    id: String\n}\nlet loaded: Result<Order, JsonError> = Json.parse(\"x\")\nlet o: Order = loaded?\nprint(o.id)\n",
        );
        assert!(ok.is_empty(), "{ok:?}");
    }

    #[test]
    fn result_propagation_is_ok() {
        let errors = errors_of(
            "fn a() -> Result<Integer, Error> { Ok(1) }\nfn b() -> Result<Integer, Error> {\n    let x = a()?\n    Ok(x)\n}\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn result_propagation_in_plain_fn_is_error() {
        let errors = errors_of(
            "fn a() -> Result<Integer, Error> { Ok(1) }\nfn b() -> Integer {\n    let x = a()?\n    x\n}\n",
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("不返回 Result"), "{errors:?}");
    }

    #[test]
    fn nullable_propagation_in_plain_fn_is_error() {
        let errors = errors_of(
            "fn o() -> Integer? { null }\nfn b() -> Result<Integer, Error> {\n    let x = o()?\n    Ok(x)\n}\n",
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("可空"), "{errors:?}");
    }

    #[test]
    fn existing_field_is_ok() {
        let errors = errors_of(
            "record Point {\n    x: Integer\n    y: Integer\n}\nlet p = Point(x: 1, y: 2)\nlet a = p.x\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn missing_field_is_reported() {
        let errors = errors_of(
            "record Point {\n    x: Integer\n}\nlet p = Point(x: 1)\nlet a = p.z\n",
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("没有成员 z"), "{errors:?}");
    }

    #[test]
    fn method_call_is_ok() {
        let errors = errors_of(
            "class Counter {\n    prv_n: Integer\n    fn bump() -> Integer => prv_n\n}\nlet c = Counter(prv_n: 0)\nlet v = c.bump()\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    /// 模式位置的 `.name` 只能匹配 Text：确定不是文本才报，拿不准就放行。
    #[test]
    fn dot_name_pattern_requires_text_subject() {
        let errors = errors_of(
            "fn f(n: Integer) -> Text {\n    switch n {\n        .get => \"g\"\n        _ => \"x\"\n    }\n}\n",
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("文本常量"), "{errors:?}");
        // Text 主语正常
        let text = errors_of(
            "fn f(m: Text) -> Text {\n    switch m {\n        .get => \"g\"\n        _ => \"x\"\n    }\n}\n",
        );
        assert!(text.is_empty(), "{text:?}");
        // 选项集别名（Log.level）本身是文本，不报
        let option_set = errors_of(
            "fn f(l: Log.level) -> Text {\n    switch l {\n        .debug => \"d\"\n        _ => \"x\"\n    }\n}\n",
        );
        assert!(option_set.is_empty(), "{option_set:?}");
    }

    /// 推不出接收者类型时**必须放行**：那是「我不知道」，不是「它不存在」。
    ///
    /// 这条与下面「不存在」那几条是同一个返回值的两种含义——混在一起就是
    /// `zzz.nope` 静默放过的成因，所以两边都要有测试钉住。
    #[test]
    fn unknown_receiver_type_is_skipped() {
        let errors = errors_of("let s = \"x\"\nlet n = s.length\n");
        assert!(errors.is_empty(), "{errors:?}");
    }

    // ---- 成员访问：区分「推不出类型」与「名字 / 成员不存在」----

    /// 内建类型上的成员：生成表里没有就必须拒。
    #[test]
    fn builtin_type_without_the_member_is_reported() {
        let found = messages("print(\"abc\".nope)\n");
        assert!(
            found.iter().any(|m| m.contains("类型 Text 没有成员 nope")),
            "文本字面量上的未知成员必须报：{found:?}"
        );
        let found = messages("let n: Integer = 1\nprint(n.nope)\n");
        assert!(
            found.iter().any(|m| m.contains("类型 Integer 没有成员 nope")),
            "整数绑定上的未知成员必须报：{found:?}"
        );
    }

    /// 白名单：`.length` 这类通用成员对所有类型都成立，不许因为「表里没有」被拒。
    ///
    /// **文本是例外**：`Text` 没有 `.length`（见 `text_has_no_length_but_lists_and_maps_do`）。
    /// 这个用例以前拿 `"abc".length` 当「合法成员」的证据——那正是把歧义当成成的缺陷。
    #[test]
    fn universal_member_stays_allowed_on_builtin_types() {
        for src in [
            "let xs = [1, 2, 3]\nprint(xs.length)\n",
            "print(\"a,b\".split(\",\"))\n",
            "print(\"x\".to(.upper))\n",
        ] {
            let found = messages(src);
            assert!(found.is_empty(), "合法成员不该被拒（{src}）：{found:?}");
        }
    }

    /// lambda / 闭包上的成员一律放行：类型推不出来，但那是保守放行的正确方向。
    ///
    /// `run` 会对 `f.nope` 报「未实现的成员」，静态侧**故意**不跟——线索只有
    /// 「接收者是函数值」，成员集合是开放问题。
    #[test]
    fn member_on_a_lambda_binding_is_not_rejected() {
        let found = messages("let f = x => x\nprint(f.nope)\n");
        assert!(found.is_empty(), "lambda 绑定上的成员必须放行：{found:?}");
    }

    /// `zzz.nope`：名字不存在，且**先于**成员决议报出来（与 `run` 同一顺序）。
    #[test]
    fn undefined_receiver_is_reported_instead_of_the_member() {
        let errors = errors_of("print(zzz.nope)\n");
        assert_eq!(errors.len(), 1, "只该报一条：{errors:?}");
        assert_eq!(errors[0].code, CheckCode::UndefinedVariable, "{errors:?}");
        assert_eq!(errors[0].message, "未定义的变量 zzz", "{errors:?}");
    }

    /// 内建名 / 标准库门面 / 关键字不是「未定义变量」：它们根本不在符号表里。
    ///
    /// 这条是探针的**误杀防线**：判宽一点只是漏报，判窄一点就是拒掉合法程序。
    #[test]
    fn known_global_names_are_not_undefined_variables() {
        for src in [
            "print(1)\n",
            "print(Math.abs(-1))\n",
            "print(Integer.parse(\"1\"))\n",
            "print(Json.parse(\"{}\"))\n",
        ] {
            let found = messages(src);
            assert!(
                !found.iter().any(|m| m.contains("未定义的变量")),
                "已知全局名不该被判未定义（{src}）：{found:?}"
            );
        }
    }

    /// 链式调用：`o.get()` 返回具名类型时，`.nope` 要在 check 就被拒。
    #[test]
    fn chained_call_receiver_member_is_checked() {
        let src = "class A {\n    fn get() -> A => this\n}\nlet o = A()\nprint(o.get().nope)\n";
        let found = messages(src);
        assert!(
            found.iter().any(|m| m.contains("类型 A 没有成员 nope")),
            "链式调用的接收者类型要推出来并检查成员：{found:?}"
        );
    }

    #[test]
    fn unknown_callee_is_ignored() {
        let errors = errors_of("print(1)\n");
        assert!(errors.is_empty());
    }

    // ---- 函数当值（`let f = add`）----

    /// `let f = add` 之后：`f` 与值位置的 `add` 都报出函数签名，`f(1, 2)` 报返回类型。
    #[test]
    fn type_at_reports_function_values() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nlet f = add\nprint(f(1, 2))\n";
        let parsed = parse(src);
        // 值位置的 `add`
        let add_byte = src.find("= add").unwrap() + 2;
        let ty = type_at(src, &parsed, add_byte).expect("值位置的 add 应能推断");
        assert_eq!(ty.text, "(Integer, Integer) -> Integer");
        // 绑定 `f`
        let f_byte = src.find("let f").unwrap() + 4;
        let ty = type_at(src, &parsed, f_byte).expect("f 应能推断");
        assert_eq!(ty.text, "(Integer, Integer) -> Integer");
        // 调用表达式本身
        let call_byte = src.find("f(1").unwrap();
        let ty = type_at(src, &parsed, call_byte).expect("f(1, 2) 应能推断");
        assert_eq!(ty.text, "Integer");
    }

    /// 取值位置时 `add` 也不被当成 union 变体（PascalCase 函数名同理）。
    #[test]
    fn pascal_case_function_is_a_value_not_a_variant() {
        let src = "fn GetName() -> Text => \"x\"\nlet f = GetName\n";
        let parsed = parse(src);
        let byte = src.find("= GetName").unwrap() + 2;
        let ty = type_at(src, &parsed, byte).expect("PascalCase 函数名在值位置应报函数签名");
        assert_eq!(ty.text, "() -> Text");
    }

    /// 无注解的 `let f = add` 应该得到一条 inlayHint（与 hover 同一份推断）。
    #[test]
    fn inlay_hint_shows_the_function_value_type() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nlet f = add\n";
        let parsed = parse(src);
        let hints = inlay_hints_in(src, &parsed, 0, src.len());
        assert_eq!(hints.len(), 1, "{hints:?}");
        assert_eq!(hints[0].label, ": (Integer, Integer) -> Integer");
    }

    /// 标注成整数却赋一个函数值：确认报「类型不符」，而不是静默放行。
    #[test]
    fn function_value_does_not_satisfy_an_integer_annotation() {
        let errors = errors_of("fn add(a: Integer, b: Integer) -> Integer => a + b\nlet f: Integer = add\n");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, CheckCode::AnnotationMismatch, "{errors:?}");
        assert!(
            errors[0].message.contains("标注为 Integer"),
            "{errors:?}"
        );
    }

    /// 重载函数当值：静态侧不猜形状（返回 Unknown，由下降期明确拒绝）。
    #[test]
    fn overloaded_function_has_no_value_type() {
        let src = "fn g(a: Integer) -> Integer => a\nfn g(a: Text) -> Text => a\nlet f = g\n";
        let parsed = parse(src);
        let byte = src.find("= g").unwrap() + 2;
        assert!(type_at(src, &parsed, byte).is_none(), "重载函数当值不该报形状");
    }
}

// ---- 第一阶段类型推导（见 0024）----
//
// 只做「表达式类型推导 + 标注一致性」。推导不出来一律 Unknown 并放行：
// 每个报错都必须是「确定错了」，宁可漏报。

/// 第一阶段的值类型。
#[derive(Debug, Clone, PartialEq)]
enum Vty {
    Int,
    Num,
    Text,
    /// 不可变的原始字节序列（ADR 0044 D2）。与 `Text` 并列，不是它的子类型。
    Bytes,
    Bool,
    NoneTy,
    List(Box<Vty>),
    Map(Box<Vty>, Box<Vty>),
    /// `MapEntry<K, V>`：`Map.entries()` 的元素类型，也是 `Map.from` 的入参元素。
    MapEntry(Box<Vty>, Box<Vty>),
    Nullable(Box<Vty>),
    Result(Box<Vty>, Box<Vty>),
    Named(String),
    /// 函数值：`let f = add` 之后 `f` 的类型，报成 `(Integer, Integer) -> Integer`。
    ///
    /// 语言里还没有**写**函数类型的语法，这个变体只活在「表达式 → 类型」这一侧
    /// （hover / inlayHint）。它不参与重载决议：`OverloadType` 里没有对应项，
    /// 转过去就是 `Unknown`（与 `MapEntry` 同一处置）。
    Fn {
        params: Vec<Vty>,
        ret: Box<Vty>,
    },
    /// 元组类型 / 元组值：(Integer, Text)。按**位置**比较，元数必须相同。
    ///
    /// 它没有进 OverloadType（ir::Ty 不加元组变体），所以元组形参参与重载决议时
    /// 一律 Unknown——build 反正不支持元组值，加了变体只是让两个后端多一条
    /// 永远走不到的分支。
    Tuple(Vec<Vty>),
    Unknown,
}

impl Vty {
    fn is_known(&self) -> bool {
        !matches!(self, Vty::Unknown)
    }

    /// 能不能当成一个确定的类型写进绑定环境。
    ///
    /// `is_known` 只看最外层：`ListUnknown`（空列表）也算 known，但它匹配不上任何
    /// 具体签名，写进绑定环境只会把「推不出来」伪装成「类型不对」。这里要求整个类型
    /// 树里没有任何 Unknown，空列表 / 空映射 / `Ok(x)` 的未知错误类型都因此保持 Unknown。
    fn is_concrete(&self) -> bool {
        match self {
            Vty::Unknown => false,
            Vty::List(inner) => inner.is_concrete(),
            Vty::Map(key, value) => key.is_concrete() && value.is_concrete(),
            Vty::MapEntry(key, value) => key.is_concrete() && value.is_concrete(),
            Vty::Nullable(inner) => inner.is_concrete(),
            Vty::Result(ok, err) => ok.is_concrete() && err.is_concrete(),
            Vty::Fn { params, ret } => {
                params.iter().all(|param| param.is_concrete()) && ret.is_concrete()
            }
            Vty::Tuple(items) => items.iter().all(Vty::is_concrete),
            _ => true,
        }
    }

    fn describe(&self) -> String {
        match self {
            Vty::Int => "Integer".to_string(),
            Vty::Num => "Number".to_string(),
            Vty::Text => "Text".to_string(),
            Vty::Bytes => "Bytes".to_string(),
            Vty::Bool => "Boolean".to_string(),
            Vty::NoneTy => "None".to_string(),
            Vty::List(inner) => format!("List<{}>", inner.describe()),
            Vty::Map(k, v) => format!("Map<{}, {}>", k.describe(), v.describe()),
            Vty::MapEntry(k, v) => format!("MapEntry<{}, {}>", k.describe(), v.describe()),
            Vty::Nullable(inner) => format!("{}?", inner.describe()),
            Vty::Result(ok, err) => format!("Result<{}, {}>", ok.describe(), err.describe()),
            Vty::Named(name) => name.clone(),
            Vty::Fn { params, ret } => format!(
                "({}) -> {}",
                params
                    .iter()
                    .map(Vty::describe)
                    .collect::<Vec<_>>()
                    .join(", "),
                ret.describe()
            ),
            Vty::Tuple(items) => format!(
                "({})",
                items.iter().map(Vty::describe).collect::<Vec<_>>().join(", ")
            ),
            Vty::Unknown => "?".to_string(),
        }
    }
}

impl From<OverloadType> for Vty {
    fn from(ty: OverloadType) -> Self {
        match ty {
            OverloadType::Int => Vty::Int,
            OverloadType::Num => Vty::Num,
            OverloadType::Text => Vty::Text,
            OverloadType::Bytes => Vty::Bytes,
            OverloadType::Bool => Vty::Bool,
            OverloadType::NoneTy => Vty::NoneTy,
            OverloadType::List(inner) => Vty::List(Box::new(Vty::from(*inner))),
            OverloadType::Map(k, v) => Vty::Map(Box::new(Vty::from(*k)), Box::new(Vty::from(*v))),
            OverloadType::Nullable(inner) => Vty::Nullable(Box::new(Vty::from(*inner))),
            OverloadType::Result(ok, err) => {
                Vty::Result(Box::new(Vty::from(*ok)), Box::new(Vty::from(*err)))
            }
            OverloadType::Named(name) => Vty::Named(name),
            OverloadType::Unknown => Vty::Unknown,
        }
    }
}

impl From<&Vty> for OverloadType {
    fn from(ty: &Vty) -> Self {
        match ty {
            Vty::Int => OverloadType::Int,
            Vty::Num => OverloadType::Num,
            Vty::Text => OverloadType::Text,
            Vty::Bytes => OverloadType::Bytes,
            Vty::Bool => OverloadType::Bool,
            Vty::NoneTy => OverloadType::NoneTy,
            Vty::List(inner) => OverloadType::List(Box::new(OverloadType::from(&**inner))),
            Vty::Map(k, v) => OverloadType::Map(
                Box::new(OverloadType::from(&**k)),
                Box::new(OverloadType::from(&**v)),
            ),
            Vty::Nullable(inner) => OverloadType::Nullable(Box::new(OverloadType::from(&**inner))),
            Vty::Result(ok, err) => OverloadType::Result(
                Box::new(OverloadType::from(&**ok)),
                Box::new(OverloadType::from(&**err)),
            ),
            Vty::Named(name) => OverloadType::Named(name.clone()),
            // MapEntry 没有进重载决议用的 SigType：条目流不参与重载匹配，
            // 落成 Unknown 与「推不出来」同一档（不误报，也不假装匹配）。
            Vty::MapEntry(_, _) => OverloadType::Unknown,
            // 函数值同样没有进 SigType：重载决议只按实参类型匹配，函数值参与不了。
            Vty::Fn { .. } => OverloadType::Unknown,
            // 元组类型也没有进 SigType（ir::Ty 不加元组变体——build 不支持元组值）。
            // 落 Unknown 与「推不出来」同一档：元组实参在重载决议里不假装匹配。
            Vty::Tuple(_) => OverloadType::Unknown,
            Vty::Unknown => OverloadType::Unknown,
        }
    }
}

/// 从类型标注节点取类型；泛型与可空标注本阶段一律 Unknown（不猜）。
/// 解析规则的事实源在 overload 模块，避免「检查用一套、后端用另一套」。
///
/// **元组类型是唯一例外**：ir::Ty 没有元组变体（build 不支持元组值），overload
/// 那一侧把它认成 Unknown；而 check 的值类型 Vty 必须能表达它（逐元素比较是
/// 本次验收矩阵的核心）。所以这里先认元组，其余仍然回到 overload 的同一条判据。
fn vty_of_annotation(node: &Node) -> Option<Vty> {
    node.children
        .iter()
        .find(|child| {
            matches!(
                child.kind,
                NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
            )
        })
        .map(vty_of_type_node)
}

/// 类型节点 → Vty。元组走自己的分支，其余（含可空 / 装饰）与 overload 同口径。
fn vty_of_type_node(node: &Node) -> Vty {
    if crate::parser::is_tuple_type(node) {
        return Vty::Tuple(node.children.iter().map(vty_of_type_node).collect());
    }
    match node.kind {
        NodeKind::TypeNullable => {
            let inner = node
                .children
                .first()
                .map(vty_of_type_node)
                .unwrap_or(Vty::Unknown);
            if inner.is_known() {
                Vty::Nullable(Box::new(inner))
            } else {
                Vty::Unknown
            }
        }
        NodeKind::DecoratedType => node
            .children
            .first()
            .map(vty_of_type_node)
            .unwrap_or(Vty::Unknown),
        _ => Vty::from(overload::type_of_type_node(node)),
    }
}

/// 节点上挂着的类型注解节点（Decl / Param / Field / Fn 都有）。
pub fn annotation_node_of(node: &Node) -> Option<&Node> {
    node.children.iter().find(|child| {
        matches!(
            child.kind,
            NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
        )
    })
}

/// 这个类型节点里有没有元组类型（自身或任意嵌套层级）。
pub fn annotation_has_tuple(node: &Node) -> bool {
    crate::parser::is_tuple_type(node) || node.children.iter().any(annotation_has_tuple)
}

/// 类型标注的人读文本：元组渲染成 (Integer, Text)，其余**保持 symbols 的既有渲染**。
///
/// 存在的理由：symbols::type_display_of 只认「具名 + 泛型」形态，元组类型的 Type
/// 节点没有 text，会被渲染成 <Integer, Text>——那是用户写不出来的类型。
/// check 这边本来就有 Vty（逐元素比较），渲染口径自然落在它手里。
pub fn annotation_display(node: &Node) -> Option<String> {
    if annotation_has_tuple(node) {
        let ty = vty_of_type_node(node);
        if ty.is_known() {
            return Some(ty.describe());
        }
    }
    crate::symbols::type_display_of(node)
}

/// 单个类型名文本 -> Vty（标准库签名解析用）。
fn vty_of_name(name: &str) -> Vty {
    Vty::from(overload::type_of_name(name))
}


/// 字面量的整数化：`let n: Integer = 1e7` 允许，`1.5` 仍然报错。
/// 只在**标注已经是 Integer** 时生效，且值必须精确可表示（见 0028）。
fn loosen_integral_literal(actual: &Vty, expr: &Node) -> Vty {
    if *actual != Vty::Num || expr.kind != NodeKind::Literal {
        return actual.clone();
    }
    let text = expr.text.clone().unwrap_or_default();
    let Ok(value) = text.parse::<f64>() else {
        return actual.clone();
    };
    if value.fract() == 0.0 && value.is_finite() {
        Vty::Int
    } else {
        actual.clone()
    }
}

/// 函数值类型的**名字**：`let f: Function = add` / `List<Function>` 里的那个 `Function`。
///
/// 它不是内建类型（不在 `parser::describe_json` 的 `builtin_types`、也不在
/// `semantic::BUILTIN_TYPES` 里）：那两个表是「有成员方法、能被当接收者」的类型，
/// `Function` 没有自己的方法，它只是函数值形状的上界。写进那两张表反而会改变
/// 编辑器的类型高亮与补全面，与这条规则的语义不符。
pub(crate) const FUNCTION_TYPE_NAME: &str = "Function";

/// `actual` 能不能当成 `expected` 用（类型标注 / 返回标注 / 实参位置的唯一判据）。
///
/// 具名类型不是只比字符串相等：`env` 里带着声明处的 implements / extends 关系，
/// 所以「接口引用指向实现类实例」合法，而「没有声明关系的两个具名类型」仍不相容。
/// 推不出来（Unknown）一律放行——与整个 `typing_check` 的「宁可漏报」同一口径。
fn is_sub_vty(actual: &Vty, expected: &Vty, env: &TyEnv) -> bool {
    if !actual.is_known() || !expected.is_known() {
        return true;
    }
    if actual == expected {
        return true;
    }
    match (actual, expected) {
        // Integer 可以喂给 Number
        (Vty::Int, Vty::Num) => true,
        // Error 接受任何错误类型
        (_, Vty::Named(name)) if name == "Error" => true,
        // null 字面量可以给任何可空类型
        (Vty::NoneTy, Vty::Nullable(_)) => true,
        // 两侧都可空：可空只表示「可能没有」，里面那层仍按普通子类型判。
        // `Integer?` 当 `Number?` 用、`C?` 当 `I?` 用都是合法的——与 `Integer` 当 `Number`
        // 用同一条放宽规则；否则 `let n: Number? = a ?? b`（a/b 都是 `Integer?`）会被误报。
        // 这条必须排在下一行「可空不能当非空用」之前：那条判的是 expected **非可空** 的情形。
        (Vty::Nullable(a), Vty::Nullable(b)) => is_sub_vty(a, b, env),
        // 可能为 null 的值不能当成非空用——这是本阶段最想要的那类错误
        (Vty::Nullable(_), _) => false,
        (actual, Vty::Nullable(b)) => is_sub_vty(actual, b, env),
        (Vty::List(a), Vty::List(b)) => is_sub_vty(a, b, env),
        (Vty::Result(a1, b1), Vty::Result(a2, b2)) => {
            is_sub_vty(a1, a2, env) && is_sub_vty(b1, b2, env)
        }
        (Vty::Map(ak, av), Vty::Map(bk, bv)) => is_sub_vty(ak, bk, env) && is_sub_vty(av, bv, env),
        (Vty::MapEntry(ak, av), Vty::MapEntry(bk, bv)) => {
            is_sub_vty(ak, bk, env) && is_sub_vty(av, bv, env)
        }
        // 元组按位置逐个比较，**元数必须相同**：(Integer, Text) 与
        // (Integer, Text, Boolean) 不相容——这就是标注元数不符的判据。
        (Vty::Tuple(a), Vty::Tuple(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| is_sub_vty(a, b, env))
        }
        // 具名类型沿**声明处的** implements / extends 关系判断（含传递）。
        // 以前只比字符串相等，于是「接口引用 = 实现类实例」被误报成类型错误。
        (Vty::Named(a), Vty::Named(b)) => env.named_is_sub(a, b),
        // `Function` 是**函数值类型的上界**：任何函数值都能当它用，别的都不行。
        //
        // 为什么需要：语言里的函数是一等公民（0003「函数视作由代码组成的数据，
        // 可入容器、可比较、可序列化」），而 `List<Function>` 是「函数列表」的
        // **唯一写法**——没有这条，`let ops: List<Function> = [totalOf, o => o.total]`
        // 会被报成标注错误，那条设计目标就没有对应的类型语法。
        //
        // 为什么只放开这一个方向、只认这一个名字：
        // - 本臂的 `actual` 被钉死成 `Vty::Fn`，所以 `let n: Function = 42` /
        //   `= "abc"` / `= R(x: 1)` 仍然走 `_ => false`（下面有单测钉住）；
        // - 不让 `Function` 进 `builtin_types` / `BUILTIN_TYPES`（它不是普通内建类型，
        //   只是函数值形状的名字），也不让 `Named(x) -> Named("Function")` 放行——
        //   否则任何具名类型都能冒充函数值，"万能类型"就是这么打开的；
        // - 反方向（`let x: Integer = add`）不走本臂：expected 是 Integer 不是 Function，
        //   仍按「形状不相容」报错。
        (Vty::Fn { .. }, Vty::Named(name)) if name == FUNCTION_TYPE_NAME => true,
        // 函数值只在「形状完全相同」时相容：参数与返回都要逐项相容（逆变不做，
        // 本阶段没有函数子类型这个概念）。
        (
            Vty::Fn {
                params: a_params,
                ret: a_ret,
            },
            Vty::Fn {
                params: b_params,
                ret: b_ret,
            },
        ) => {
            a_params.len() == b_params.len()
                && a_params
                    .iter()
                    .zip(b_params.iter())
                    .all(|(a, b)| is_sub_vty(a, b, env))
                && is_sub_vty(a_ret, b_ret, env)
        }
        _ => false,
    }
}

fn literal_vty(text: &str) -> Vty {
    if text.starts_with('"') || text.starts_with('\u{1}') {
        return Vty::Text;
    }
    if text == "true" || text == "false" {
        return Vty::Bool;
    }
    if text == "null" {
        return Vty::NoneTy;
    }
    if text.contains('.') || text.contains('e') || text.contains('E') {
        return Vty::Num;
    }
    Vty::Int
}
/// 一条具名函数声明（同一文件内）。
#[derive(Debug, Clone)]
struct FnDecl {
    /// 声明处写的名字（mangling 与候选文案用；查表键是折叠后的规范名）。
    name: String,
    params: Vec<Vty>,
    ret: Vty,
}

#[derive(Debug, Default, Clone)]
struct TyEnv {
    vars: HashMap<String, Vty>,
    /// 当前检查点可见的局部绑定名：函数 / lambda 形参、外层块已走过的声明，
    /// 以及闭包按值捕获的父层局部。顶层全局变量不在其中。
    ///
    /// 只给 `walk_typing_at` 的 fall-through 窄化用。locals 随 Block 作用域推进；
    /// 子块的声明只存在于子块自己的流环境副本里，不回流父块。
    locals: HashSet<String>,
    /// 函数名 → 各条声明（按源码顺序）。单条声明与重载共用这一张表：
    /// 只有多条时才走 overload 决议，单条保持原来的逐参数检查与错误文案。
    fns: HashMap<String, Vec<FnDecl>>,
    /// record / class / interface 名 → 字段名 → 字段类型（成员访问推导用）。
    fields: HashMap<String, HashMap<String, Vty>>,
    /// 能当构造器调用的具名类型（record / class / interface）。
    named_types: HashSet<String>,
    /// 类型名 → 直接父类型（`class C implements I` / `class D extends C` / `interface I extends J`）。
    ///
    /// 类型标注的相容判断要靠它：「接口引用指向实现类实例」是接口的用途，
    /// 不是类型错误。只在**明确写了 implements / extends** 的地方登记，没写就没有关系。
    bases: HashMap<String, Vec<String>>,
    /// 全文件里被绑定过的名字：`let` / `var` / `const`、函数与 lambda 形参、模式变量、
    /// import 绑定。只用于 fresh 值的遮蔽判断（ADR 0042 B：不做作用域解析、不按名字取类型）——
    /// 一个可能被绑定 / 形参遮蔽的名字，不能当函数名 / 构造器 / 静态 stdlib 类型名来信任。
    bound_names: HashSet<String>,
}

impl TyEnv {
    /// `actual` 是不是 `expected` 的子类型：沿声明处的 implements / extends 关系向上走。
    ///
    /// 只认源码里写明的父子关系（含传递：`D extends C`、`C implements I` ⇒ D → I）。
    /// 走不通就是 false——「两个没有声明关系的具名类型互不相容」仍要报。
    /// 带 `seen` 去重：手写 AST 或将来允许循环声明也不会在这里死循环。
    fn named_is_sub(&self, actual: &str, expected: &str) -> bool {
        if actual == expected {
            return true;
        }
        let mut stack = vec![actual.to_string()];
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(current) = stack.pop() {
            if !seen.insert(current.clone()) {
                continue;
            }
            let Some(bases) = self.bases.get(&current) else {
                continue;
            };
            for base in bases {
                if base == expected {
                    return true;
                }
                stack.push(base.clone());
            }
        }
        false
    }
}

/// 供后端在生成代码前做重载决议：按与 check 完全相同的静态规则推导实参类型。
///
/// 后端不自己写一套「实参是什么类型」的判断——check / cbackend / llvm 用同一份推导，
/// 解释器则用运行期 Value 的类别（规则与这份静态规则一致：不做隐式提升）。
#[derive(Debug)]
pub struct CallTyper {
    env: TyEnv,
    /// 函数体起点 -> 该函数的局部类型环境（形参覆盖全局近似）
    scopes: HashMap<usize, TyEnv>,
    /// 调用点起点 -> 所在函数的起点
    owners: HashMap<usize, usize>,
}

impl CallTyper {
    pub fn new(root: &Node) -> Self {
        let env = collect_ty_env(root);
        let mut typer = CallTyper {
            env,
            scopes: HashMap::new(),
            owners: HashMap::new(),
        };
        let global = typer.env.clone();
        typer.walk(root, None, &global);
        typer
    }

    /// 供**文档级缓存**使用：`new()` 的整树 walk 加上调用点回填，一次做完。
    ///
    /// 两件事必须一起缓存。`new()` 故意不带回填（后端重载决议沿用它的口径，见
    /// [`Self::infer_param_types_from_calls`]），而 hover / inlayHint / typeDefinition
    /// 要的是回填后的环境；它们原先每次请求各自 `new()` + 回填一遍，
    /// 17.5 KB 文件上实测单次 161.9 ms——开销全在这里。
    ///
    /// 缓存的生命周期绑在文档上（`DocAnalysis`），文本一变整份作废：回填结果只取决于
    /// 源码里的声明与调用点，所以不存在「源码变了而这里没失效」的可能。
    pub fn for_analysis(root: &Node) -> Self {
        let mut typer = CallTyper::new(root);
        typer.infer_param_types_from_calls(root);
        typer
    }

    /// 逐层记录「这个调用点在哪个函数体里」，并给每个函数造一份带本函数形参的环境。
    /// 这样重载声明可以用同名形参（value: Integer / value: Text），函数体内的调用
    /// 不会拿到最后一条声明的注解。
    fn walk(&mut self, node: &Node, owner: Option<usize>, env: &TyEnv) {
        let mut scoped;
        let env = if node.kind == NodeKind::Fn {
            scoped = env.clone();
            for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
                if let (Some(name), Some(ty)) = (&param.text, vty_of_annotation(param)) {
                    scoped.vars.insert(name.clone(), ty);
                }
            }
            // 函数体内的无标注绑定也要按本函数的形参推导（全局推导时形参还不在环境里）
            infer_decls_in(node, &mut scoped);
            self.scopes.insert(node.start, scoped.clone());
            &scoped
        } else {
            env
        };
        let owner = if node.kind == NodeKind::Fn {
            Some(node.start)
        } else {
            owner
        };
        if node.kind == NodeKind::Call {
            if let Some(owner) = owner {
                self.owners.insert(node.start, owner);
            }
        }
        for child in &node.children {
            self.walk(child, owner, env);
        }
    }

    /// 调用点的位置实参类型（按源码顺序；具名实参同样按位置取值——解释器本来就是这么绑定的）。
    pub fn arg_types(&self, call: &Node) -> Vec<OverloadType> {
        call_arg_sig_types(call, self.env_for(self.owners.get(&call.start).copied()))
    }

    /// 某个函数体（`owner` 是 `Fn` 节点起点）的类型环境；不在函数里就用文件级环境。
    ///
    /// 形参只活在各自函数的作用域里（`scopes`），不在全局 `env.vars` 里：
    /// `infer_vty` 对 `Name` 只查 `env.vars`，拿错环境就会把别的函数同名变量的
    /// 类型当成本函数的。
    fn env_for(&self, owner: Option<usize>) -> &TyEnv {
        owner
            .and_then(|start| self.scopes.get(&start))
            .unwrap_or(&self.env)
    }

    /// 把无注解形参的类型从调用点回填进各函数的作用域环境。
    ///
    /// 只在 `type_at` 里调用：后端的重载决议沿用 `new()` 的口径，不因为 hover
    /// 的需求改变生成代码。规则与 0024 的「宁可漏报」一致：
    ///
    /// - 同名多条声明（重载）整组跳过——分不清调用点属于哪一条，就不猜；
    /// - 所有调用点同位置的实参类型必须都推得出且完全一致，否则保持 Unknown；
    /// - 回填后重跑该函数体的无注解绑定推导（`let y = x + 1` 这类要跟着动）。
    fn infer_param_types_from_calls(&mut self, root: &Node) {
        let mut decls: HashMap<&str, Vec<(usize, &Node)>> = HashMap::new();
        collect_fn_decls(root, 0, &mut decls);
        if decls.is_empty() {
            return;
        }
        let mut sites: HashMap<String, Vec<Vec<Vty>>> = HashMap::new();
        collect_call_sites(self, root, &mut sites);
        if sites.is_empty() {
            return;
        }
        let mut updates: Vec<(usize, &Node, String, Vty)> = Vec::new();
        for (name, group) in &decls {
            if group.len() != 1 {
                continue;
            }
            let (start, fn_node) = group[0];
            let Some(calls) = sites.get(&crate::overload::canonical_fn_name(name)) else {
                continue;
            };
            let params: Vec<&Node> = fn_node
                .children
                .iter()
                .filter(|c| c.kind == NodeKind::Param)
                .collect();
            for (index, param) in params.iter().enumerate() {
                if vty_of_annotation(param).is_some() {
                    continue;
                }
                let Some(param_name) = &param.text else {
                    continue;
                };
                let mut inferred: Option<Vty> = None;
                let mut consistent = true;
                for args in calls {
                    let Some(arg) = args.get(index) else {
                        continue;
                    };
                    if !arg.is_concrete() {
                        consistent = false;
                        break;
                    }
                    match &inferred {
                        None => inferred = Some(arg.clone()),
                        Some(known) if known == arg => {}
                        _ => {
                            consistent = false;
                            break;
                        }
                    }
                }
                if consistent {
                    if let Some(ty) = inferred {
                        updates.push((start, fn_node, param_name.clone(), ty));
                    }
                }
            }
        }
        let mut touched: HashSet<usize> = HashSet::new();
        for (owner, _, name, ty) in updates {
            if let Some(scope) = self.scopes.get_mut(&owner) {
                scope.vars.insert(name, ty);
                touched.insert(owner);
            }
        }
        // 形参类型变了，函数体里的无注解绑定要重新推一遍
        for (start, fn_node) in decls.values().flatten().copied() {
            if !touched.contains(&start) {
                continue;
            }
            if let Some(scope) = self.scopes.get_mut(&start) {
                infer_decls_in(fn_node, scope);
            }
        }
    }
}

/// 顶层函数声明（`Fn` 节点，depth 1）：折叠名 -> 各条声明。
///
/// 类 / 接口里的同名方法属于各自类型，不能与顶层函数混成一组（与 `collect_ty_env` 同口径）。
fn collect_fn_decls<'a>(
    node: &'a Node,
    depth: usize,
    out: &mut HashMap<&'a str, Vec<(usize, &'a Node)>>,
) {
    if node.kind == NodeKind::Fn && depth == 1 {
        if let Some(name) = node.text.as_deref() {
            out.entry(name).or_default().push((node.start, node));
        }
    }
    for child in &node.children {
        collect_fn_decls(child, depth + 1, out);
    }
}

/// 每个调用点按位置记录的实参类型（用**调用方**所在函数的环境推导）。
fn collect_call_sites(typer: &CallTyper, node: &Node, out: &mut HashMap<String, Vec<Vec<Vty>>>) {
    if node.kind == NodeKind::Call {
        if let Some(callee) = node.children.first() {
            if callee.kind == NodeKind::Name {
                if let Some(name) = callee.text.as_deref() {
                    let env = typer.env_for(typer.owners.get(&node.start).copied());
                    let args: Vec<Vty> = node
                        .children
                        .iter()
                        .skip(1)
                        .filter(|c| c.kind == NodeKind::Param)
                        .map(|p| {
                            p.children
                                .first()
                                .map(|expr| infer_vty(expr, env))
                                .unwrap_or(Vty::Unknown)
                        })
                        .collect();
                    out.entry(crate::overload::canonical_fn_name(name))
                        .or_default()
                        .push(args);
                }
            }
        }
    }
    for child in &node.children {
        collect_call_sites(typer, child, out);
    }
}

/// 光标位置上的推断结果：展示文本 + 该表达式覆盖的字节区间。
#[derive(Debug, Clone, PartialEq)]
pub struct InferredType {
    /// 面向用户的类型文本（`Vty::describe` 的产物，如 `Map<Text, Integer>`）
    pub text: String,
    /// 表达式起点（字节）
    pub start: usize,
    /// 表达式终点（字节，不含）
    pub end: usize,
}

/// 光标（字节偏移）所在位置的推断类型；推断不出来返回 `None`。
///
/// 节点定位策略（四步，顺序不能换）：
///
/// 1. **找最内层包含该字节的节点**：`Node::start`/`end` 是 token 下标不是字节，
///    所以先用 token 表换算成字节区间，再顺着同时包含该字节的子节点一路往下走；
/// 2. **按 owner 选环境**：走的时候记住所在函数（`Fn` 节点起点），用 `CallTyper::scopes`
///    里该函数的环境调 `infer_vty`。**不能只用全局 `env`**——`infer_vty` 对 `Name`
///    直接查 `env.vars`，不分作用域，`fn f(x)` 里的 `x` 会拿到别的函数同名变量的类型；
/// 3. **只在一处允许往外爬**：最内层是调用点的被调名（`greet(ada)` 的 `greet`）时，
///    名字本身推不出类型（它是函数，不是变量），外层 `Call` 的返回类型才是「这里是什么」。
///    其余情况不往外爬——否则 `u` 会显示成 `u.name` 的类型，那是错的；
/// 4. **整棵树都能确定才返回**（`is_concrete`）：`List<?>` 这种半成品是噪音，宁可不说。
pub fn type_at(src: &str, parsed: &ParseResult, byte: usize) -> Option<InferredType> {
    // 管道糖化后的树才是类型推断看得见的形状（与 LSP 的 DocAnalysis::pipe_parsed 同源）。
    let table = crate::symbols::collect(&parsed.root);
    let (root, _) = crate::pipe::sugar(&parsed.root, &table);
    let sugared = ParseResult {
        root,
        diags: parsed.diags.clone(),
        tokens: parsed.tokens.clone(),
        src_len: parsed.src_len,
        stats: parsed.stats,
    };
    let typer = CallTyper::for_analysis(&sugared.root);
    type_at_with_typer(src, &sugared, byte, &typer)
}

/// 与 [`type_at`] 同一套定位，但环境由调用方给（通常是 `DocAnalysis` 里缓存的那一份）。
///
/// `typer` 必须是**用同一份 AST** 建的 `CallTyper::for_analysis`：`owners` / `scopes` 的键
/// 是节点起点，跨 AST 复用会取到错误的函数环境（拿树 A 的 typer 解释树 B 就是串味）。
pub fn type_at_with_typer(
    src: &str,
    parsed: &ParseResult,
    byte: usize,
    typer: &CallTyper,
) -> Option<InferredType> {
    let mut path = deepest_path(&parsed.root, &parsed.tokens, byte, None)?;
    let mut inner: Option<&Node> = None;
    while let Some((node, owner)) = path.pop() {
        let env = typer.env_for(owner);
        // 被调名（`add(1, 2)` 里的 `add`）不显示函数签名：那里的「这里是什么类型」
        // 的答案是**调用结果**，第 3 步的「允许往外爬一层」正是为此。函数值类型只在
        // 值位置（`let f = add`）显示，否则 `greet(ada)` 的 hover 会从 Text 变成函数签名。
        let callee_of_call = path.last().is_some_and(|(parent, _)| {
            parent.kind == NodeKind::Call
                && parent
                    .children
                    .first()
                    .is_some_and(|first| std::ptr::eq(first, node))
        });
        if let Some(ty) = infer_at_node(node, src, &parsed.tokens, byte, env) {
            if ty.is_concrete() && !(callee_of_call && matches!(ty, Vty::Fn { .. })) {
                let (start, end) = node_bytes(node, &parsed.tokens).unwrap_or((byte, byte));
                return Some(InferredType {
                    text: ty.describe(),
                    start,
                    end,
                });
            }
        }
        // 第 3 步：只有「调用点的被调名」可以往外爬一层
        let climb_ok = match inner {
            None => true,
            Some(child) => {
                node.kind == NodeKind::Call
                    && node
                        .children
                        .first()
                        .map(|first| std::ptr::eq(first, child))
                        .unwrap_or(false)
            }
        };
        if !climb_ok {
            break;
        }
        inner = Some(node);
    }
    None
}

/// 包含该字节的最深节点链（根 → 最内层）。字节落在节点区间外返回 `None`。
fn deepest_path<'a>(
    node: &'a Node,
    tokens: &[Token],
    byte: usize,
    owner: Option<usize>,
) -> Option<Vec<(&'a Node, Option<usize>)>> {
    let (start, end) = node_bytes(node, tokens)?;
    if byte < start || byte >= end {
        return None;
    }
    let owner = if node.kind == NodeKind::Fn {
        Some(node.start)
    } else {
        owner
    };
    let mut deepest: Option<Vec<(&'a Node, Option<usize>)>> = None;
    for child in &node.children {
        if let Some(mut chain) = deepest_path(child, tokens, byte, owner) {
            if deepest
                .as_ref()
                .map(|best| chain.len() > best.len())
                .unwrap_or(true)
            {
                deepest = Some(std::mem::take(&mut chain));
            }
        }
    }
    let mut path = vec![(node, owner)];
    if let Some(mut deeper) = deepest {
        path.append(&mut deeper);
    }
    Some(path)
}

/// 节点的字节区间（起止都取整 token，空白不算）。
fn node_bytes(node: &Node, tokens: &[Token]) -> Option<(usize, usize)> {
    if node.end <= node.start {
        return None;
    }
    Some((tokens.get(node.start)?.start, tokens.get(node.end - 1)?.end))
}

/// 名字 token 的字节区间。声明 / 形参的名字不是子节点，得在节点区间里按原文找。
fn name_bytes(node: &Node, src: &str, tokens: &[Token], name: &str) -> Option<(usize, usize)> {
    for index in node.start..node.end.min(tokens.len()) {
        let token = tokens.get(index)?;
        if token.kind != TokenKind::Ident && token.kind != TokenKind::Backtick {
            continue;
        }
        if src.get(token.start..token.end) == Some(name) {
            return Some((token.start, token.end));
        }
    }
    None
}

/// 这条绑定 / 形参自己带类型标注吗？
///
/// 三处共用（`infer_decls_in` 的「无注解才推导」、inlayHint 的「已注解的不重复显示」），
/// 写两份就会漂移：一个把 `DecoratedType` 当标注、另一个漏了，行为立刻不一致。
fn has_type_annotation(node: &Node) -> bool {
    node.children.iter().any(|child| {
        matches!(
            child.kind,
            NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
        )
    })
}

/// 一条 inlayHint：插入位置（字节）+ 已拼好冒号的标签。
///
/// label 自带冒号是 LSP 的约定：服务端给完整文本，客户端不会替你补任何东西。
#[derive(Debug, Clone, PartialEq)]
pub struct InlayHintAt {
    /// 插入位置（字节）：名字 token 之后（`let ada` 插在 `ada` 后面）
    pub byte: usize,
    /// 展示文本，形如 `: User`
    pub label: String,
}

/// 字节区间 `[start, end)` 里要显示的 inlayHint：无注解绑定 + 无注解形参。
///
/// 三件事在这里定死（见 docs/vscode-feature-sync-plan.md 阶段 3）：
///
/// 1. **只算请求范围**：遍历按节点字节区间剪枝，范围外的子树整棵跳过（连类型都不推）。
///    VS Code 滚动时会频繁请求 inlayHint，全文件扫大文件会卡——这是性能要求，不是优化项；
/// 2. **只报确定的类型**：整棵类型树不是 `is_concrete()`（`List<?>` 这种半成品）就不报。
///    未知不是信息，灰字挂个 `?` 只是噪音；
/// 3. **已注解的不报**：`let x: Integer = 1` 已经有标注，再挂一个 `: Integer` 是重复。
///
/// **函数返回类型 hint 有意不做**：本仓库的类型引擎里没有「从函数体推返回类型」这条机制
/// （`infer_vty` 对 `Call` 只读声明处的返回标注），而 `-> T` 该挂在声明处哪一侧、多个
/// `return` 点又该怎么一致地收敛，都不是复用阶段 2 能回答的事。硬做等于让 inlayHint
/// 显示一个 hover 无法印证的类型（同一个函数两处说法不一致）。要做得先补「返回路径推断」，
/// 那是独立一步，不塞进这一阶段——详见提交信息与任务报告。
pub fn inlay_hints_in(
    src: &str,
    parsed: &ParseResult,
    start: usize,
    end: usize,
) -> Vec<InlayHintAt> {
    if start >= end {
        // 零宽范围没有可显示的位置（VS Code 的 range 是半开区间，end 必须大于 start）。
        return Vec::new();
    }
    // 无注解形参的类型只能从调用点回填：与 type_at 共用同一份机制，不另写实现。
    let typer = CallTyper::for_analysis(&parsed.root);
    inlay_hints_in_with_typer(src, parsed, start, end, &typer)
}

/// 与 [`inlay_hints_in`] 同一套收集，但类型环境由调用方给（`DocAnalysis` 里缓存的那一份）。
///
/// 与 `type_at_with_typer` 同理：`typer` 必须建自同一份 AST。
pub fn inlay_hints_in_with_typer(
    src: &str,
    parsed: &ParseResult,
    start: usize,
    end: usize,
    typer: &CallTyper,
) -> Vec<InlayHintAt> {
    if start >= end {
        return Vec::new();
    }
    let mut out = Vec::new();
    collect_inlay_hints(
        typer,
        &parsed.root,
        src,
        &parsed.tokens,
        (start, end),
        None,
        &mut out,
    );
    out.sort_by_key(|hint| hint.byte);
    out
}

/// 递归收集 hint，附带作用域与范围剪枝。
fn collect_inlay_hints(
    typer: &CallTyper,
    node: &Node,
    src: &str,
    tokens: &[Token],
    range: (usize, usize),
    owner: Option<usize>,
    out: &mut Vec<InlayHintAt>,
) {
    // 剪枝先于一切：整棵子树都在请求范围外时立刻返回，不看它也不推它的类型。
    if let Some((node_start, node_end)) = node_bytes(node, tokens) {
        if node_end <= range.0 || node_start >= range.1 {
            return;
        }
    }
    let owner = if node.kind == NodeKind::Fn {
        Some(node.start)
    } else {
        owner
    };
    // 环境按所在函数取（与 type_at 同口径）：形参只在各自函数的作用域里，
    // 拿全局 env 会让 `fn f(x)` 里的 x 显示成别处同名绑定的类型。
    let env = typer.env_for(owner);
    match node.kind {
        NodeKind::Decl if !has_type_annotation(node) => {
            if let (Some(name), Some(value)) = (node.text.clone(), node.children.last()) {
                push_inlay_hint(node, &name, &infer_vty(value, env), src, tokens, range, out);
            }
        }
        NodeKind::Param if vty_of_annotation(node).is_none() => {
            if let Some(name) = node.text.clone() {
                // 形参自己不带标注，类型只可能来自环境（声明处的标注或调用点回填）
                if let Some(ty) = env.vars.get(&name).cloned() {
                    push_inlay_hint(node, &name, &ty, src, tokens, range, out);
                }
            }
        }
        _ => {}
    }
    for child in &node.children {
        collect_inlay_hints(typer, child, src, tokens, range, owner, out);
    }
}

/// 把一条 hint 追加进结果：插入点必须落在请求范围内，且类型必须是确定的。
fn push_inlay_hint(
    node: &Node,
    name: &str,
    ty: &Vty,
    src: &str,
    tokens: &[Token],
    range: (usize, usize),
    out: &mut Vec<InlayHintAt>,
) {
    if !ty.is_concrete() {
        return;
    }
    let Some((_, name_end)) = name_bytes(node, src, tokens, name) else {
        return;
    };
    // 节点与范围只是相交时，hint 的插入点仍可能落在范围外：以插入点为准再判一次。
    if name_end < range.0 || name_end >= range.1 {
        return;
    }
    out.push(InlayHintAt {
        byte: name_end,
        label: format!(": {}", ty.describe()),
    });
}

/// 在单个节点上推类型。非表达式节点只在「字节正好落在名字上」时给绑定类型：
/// 光标停在 `let` / `fn` 关键字上不该显示这个声明的类型。
fn infer_at_node(
    node: &Node,
    src: &str,
    tokens: &[Token],
    byte: usize,
    env: &TyEnv,
) -> Option<Vty> {
    match node.kind {
        NodeKind::Decl | NodeKind::Param => {
            let name = node.text.as_ref()?;
            let (start, end) = name_bytes(node, src, tokens, name)?;
            if byte < start || byte >= end {
                return None;
            }
            env.vars.get(name).cloned()
        }
        NodeKind::Literal
        | NodeKind::Name
        | NodeKind::Member
        | NodeKind::Call
        | NodeKind::MacroCall
        | NodeKind::Index
        | NodeKind::Binary
        | NodeKind::Then
        | NodeKind::Unary
        | NodeKind::Postfix
        | NodeKind::List
        | NodeKind::Map
        | NodeKind::BytesLiteral => Some(infer_vty(node, env)),
        _ => None,
    }
}

fn collect_ty_env(root: &Node) -> TyEnv {
    let mut env = TyEnv::default();
    /// depth 0 是文件根，depth 1 才是顶层声明：只有顶层 fn 参与重载表，
    /// 类/接口里的同名方法属于各自类型，不能和顶层函数混成一组候选。
    fn walk(node: &Node, env: &mut TyEnv, depth: usize) {
        match node.kind {
            NodeKind::Fn => {
                if depth == 1 {
                    if let Some(name) = &node.text {
                    let ret = vty_of_annotation(node).unwrap_or(Vty::Unknown);
                    let params: Vec<Vty> = node
                        .children
                        .iter()
                        .filter(|c| c.kind == NodeKind::Param)
                        .map(|p| vty_of_annotation(p).unwrap_or(Vty::Unknown))
                        .collect();
                        env.fns
                            .entry(crate::overload::canonical_fn_name(name))
                            .or_default()
                            .push(FnDecl {
                                name: name.clone(),
                                params,
                                ret,
                            });
                    }
                }
                // 形参不写进全局绑定表：函数体的类型环境由 CallTyper::walk /
                // walk_typing 进入函数时单独叠加（同名形参不能污染文件级的 let）。
            }
            NodeKind::Decl => {
                if let Some(name) = &node.text {
                    if let Some(ty) = vty_of_annotation(node) {
                        env.vars.insert(name.clone(), ty);
                    }
                }
            }
            NodeKind::Record | NodeKind::Class | NodeKind::Interface => {
                if let Some(name) = &node.text {
                    env.named_types.insert(name.clone());
                    let mut fields = HashMap::new();
                    for child in &node.children {
                        if child.kind != NodeKind::Block {
                            continue;
                        }
                        for item in &child.children {
                            if item.kind != NodeKind::Field {
                                continue;
                            }
                            if let Some(field) = &item.text {
                                fields.insert(
                                    field.clone(),
                                    vty_of_annotation(item).unwrap_or(Vty::Unknown),
                                );
                            }
                        }
                    }
                    env.fields.insert(name.clone(), fields);
                    // 声明处的父类型：`implements` / `extends` 子节点下每个类型名一条。
                    // 与 `build_env`（is_a）取同一批节点，避免两处判据不一致。
                    for child in &node.children {
                        if !matches!(child.kind, NodeKind::Implements | NodeKind::Extends) {
                            continue;
                        }
                        let bases: Vec<String> = child
                            .children
                            .iter()
                            .filter_map(|base| base.text.clone())
                            .collect();
                        if !bases.is_empty() {
                            env.bases.entry(name.clone()).or_default().extend(bases);
                        }
                    }
                }
            }
            _ => {}
        }
        for child in &node.children {
            walk(child, env, depth + 1);
        }
    }
    walk(root, &mut env, 0);
    collect_bound_names(root, &mut env.bound_names);
    infer_decls_in(root, &mut env);
    env
}

/// 无标注 `let` / `var` / `const` 的绑定类型推导：每轮扫一遍全部绑定，迭代到不动点。
///
/// - 只做「Unknown → 具体类型」的单向写入：已有类型（显式注解、形参、上一轮推出来的）
///   永远不被覆盖，所以每轮至少往前一步，最多写满「绑定个数」次就必然收敛；
/// - 每轮都用同一份快照推导，链式绑定（a → b → c）因此与源码顺序无关；
/// - 上限 16 轮，防止实现出错时把检查拖死（正常链再长也有确定上限）；
/// - 推不出来（自引用、空列表、闭包、quote / comptime 等）保持 Unknown，绝不报错。
const INFERENCE_ROUND_LIMIT: usize = 16;

fn infer_decls_in(root: &Node, env: &mut TyEnv) {
    fn gather<'a>(node: &'a Node, out: &mut Vec<(String, &'a Node)>) {
        if node.kind == NodeKind::Decl && !has_type_annotation(node) {
            if let (Some(name), Some(value)) = (&node.text, node.children.last()) {
                // 没有初值（或初值回退成不透明区间）就没有可推的东西
                if !matches!(
                    value.kind,
                    NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                ) {
                    out.push((name.clone(), value));
                }
            }
        }
        for child in &node.children {
            gather(child, out);
        }
    }

    let mut decls: Vec<(String, &Node)> = Vec::new();
    gather(root, &mut decls);

    for _ in 0..INFERENCE_ROUND_LIMIT {
        let snapshot = env.clone();
        let mut changed = false;
        for (name, value) in &decls {
            if matches!(snapshot.vars.get(name), Some(ty) if ty.is_known()) {
                continue;
            }
            let ty = infer_vty(value, &snapshot);
            if ty.is_concrete() {
                env.vars.insert(name.clone(), ty);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// 一个名字的类型：先查绑定，再查「是不是一个唯一的、形状完全确定的顶层函数」。
///
/// 第二条是「函数当值」（`let f = add`）的类型来源：语言还没有写函数类型的语法，
/// 所以 `add` 在值位置要能报出它自己的签名。三个前提缺一不可，都是「宁可漏报」：
/// - 只有**一条**声明（重载函数当值无法确定形状，下降期已经明确拒绝）；
/// - 形参与返回都推得出来（`is_concrete`），否则拼出来的 `(?) -> ?` 只是噪音；
/// - 该名字不在绑定里（绑定优先：`let add = 3` 之后 `add` 是整数）。
fn infer_name_vty(name: &str, env: &TyEnv) -> Vty {
    if let Some(ty) = env.vars.get(name) {
        return ty.clone();
    }
    let declarations = env.fns.get(&crate::overload::canonical_fn_name(name));
    let Some(declarations) = declarations.filter(|list| list.len() == 1) else {
        return Vty::Unknown;
    };
    let declaration = &declarations[0];
    let ty = Vty::Fn {
        params: declaration.params.clone(),
        ret: Box::new(declaration.ret.clone()),
    };
    if ty.is_concrete() {
        ty
    } else {
        Vty::Unknown
    }
}

/// 推导表达式类型。推不出来返回 Unknown——永远不报错。
fn infer_vty(node: &Node, env: &TyEnv) -> Vty {
    match node.kind {
        NodeKind::Literal => literal_vty(&node.text.clone().unwrap_or_default()),
        // 字节串字面量：类型恒为 `Bytes`（无插值、无多行，见 ADR 0044 D2）
        NodeKind::BytesLiteral => Vty::Bytes,
        NodeKind::Name => node
            .text
            .as_ref()
            .map(|name| infer_name_vty(name, env))
            .unwrap_or(Vty::Unknown),
        // 元组字面量：逐元素推；推不出来的元素留 Unknown（整棵树因此不 is_concrete，
        // 不会写进绑定环境）。元数原样保留——元数不符由标注比较负责。
        NodeKind::Tuple => Vty::Tuple(
            node.children
                .iter()
                .map(|child| infer_vty(child, env))
                .collect(),
        ),
        NodeKind::List => {
            let mut element = Vty::Unknown;
            for child in &node.children {
                let ty = infer_vty(child, env);
                if !ty.is_known() {
                    continue;
                }
                if !element.is_known() {
                    element = ty;
                } else if element != ty {
                    // 元素不一致：交给专门的检查报错，这里不猜
                    return Vty::List(Box::new(Vty::Unknown));
                }
            }
            Vty::List(Box::new(element))
        }
        // 映射字面量：解析器把每对写成 Binary{":", key, value}
        NodeKind::Map => {
            let mut key = Vty::Unknown;
            let mut value = Vty::Unknown;
            for pair in &node.children {
                if pair.kind != NodeKind::Binary || pair.text.as_deref() != Some(":") {
                    continue;
                }
                let pair_key = pair
                    .children
                    .first()
                    .map(|c| infer_vty(c, env))
                    .unwrap_or(Vty::Unknown);
                let pair_value = pair
                    .children
                    .get(1)
                    .map(|c| infer_vty(c, env))
                    .unwrap_or(Vty::Unknown);
                if !pair_key.is_known() || !pair_value.is_known() {
                    continue;
                }
                if !key.is_known() {
                    key = pair_key;
                    value = pair_value;
                } else if key != pair_key || value != pair_value {
                    // 键/值类型不一致：交给专门的检查报错，这里不猜
                    return Vty::Map(Box::new(Vty::Unknown), Box::new(Vty::Unknown));
                }
            }
            Vty::Map(Box::new(key), Box::new(value))
        }
        NodeKind::Binary => {
            let op = node.text.clone().unwrap_or_default();
            match op.as_str() {
                "==" | "!=" | "<" | "<=" | ">" | ">=" | "and" | "or" | "is" | "is not" => {
                    Vty::Bool
                }
                "??" => {
                    let left = node
                        .children
                        .first()
                        .map(|c| infer_vty(c, env))
                        .unwrap_or(Vty::Unknown);
                    let right = node
                        .children
                        .get(1)
                        .map(|c| infer_vty(c, env))
                        .unwrap_or(Vty::Unknown);
                    // ?? 剥掉可空——**前提是兜底值本身非空**。
                    //
                    // 左值可空时，运行期在左值为 null 的那一刻交出的是**兜底值**：
                    // `a ?? null` 得到 null，`a ?? b`（b 也是 `T?`）得到 b 本身。
                    // 以前这里无条件取左值载荷，等于替代码保证了一个它没有保证的
                    // 性质——下游的 let 标注 / 返回标注 / 实参 / 算术全部因此漏报
                    // （`let c: Integer = a ?? b` 能编过，运行期 c 是 null）。
                    // 因此兜底值仍是可空（或就是 null 字面量）时，结果保持可空。
                    //
                    // 右侧**非空但与载荷不相容**（`Integer? ?? Text`）不在这里判：
                    // 结果是一个本阶段无法表达的联合，报错需要先定 join 口径
                    // （见 type-next3 报告「边界」），这里只修正可空性这一条确定事实。
                    match left {
                        Vty::Nullable(inner) => {
                            if !inner.is_known() {
                                right
                            } else if matches!(&right, Vty::NoneTy | Vty::Nullable(_)) {
                                Vty::Nullable(inner)
                            } else {
                                *inner
                            }
                        }
                        // 左边的 `null` 字面量与推不出来的左值：结果只能是兜底值。
                        Vty::NoneTy | Vty::Unknown => right,
                        // 左值确定非空：`??` 在运行期直接取左、**右值根本不求值**
                        // （ir_to_c 的「非可选就取左」分支与解释器同一短路口径）。
                        // 以前这里一律返回右值类型，于是 `5 ?? a`（a: Integer?）被推导成
                        // 可空、在 let 标注 / 返回 / 实参位置误报——那是本次顺带修掉的
                        // 既有误报，不是新规则。
                        concrete => concrete,
                    }
                }
                "+" | "-" | "*" | "/" | "%" => {
                    let left = node
                        .children
                        .first()
                        .map(|c| infer_vty(c, env))
                        .unwrap_or(Vty::Unknown);
                    let right = node
                        .children
                        .get(1)
                        .map(|c| infer_vty(c, env))
                        .unwrap_or(Vty::Unknown);
                    match (left, right) {
                        // 文本 + 标量 / 标量 + 文本：与解释器 / 两个后端同一口径，
                        // 结果仍是 Text（"n=" + n 是 Display 拼接）。
                        //
                        // **必须排在 Num 那条前面**："x=" + 2.5 的右值是 Num，
                        // 排在后面会被推成 Number——而结果是文本。
                        // 容器与记录**不给**这条：运行时没有对应的追加器，三个执行体
                        // 都做不到（字符串插值同样是这个边界）。
                        (Vty::Text, Vty::Text | Vty::Int | Vty::Num | Vty::Bool)
                        | (Vty::Int | Vty::Num | Vty::Bool, Vty::Text) => Vty::Text,
                        (Vty::Num, _) | (_, Vty::Num) => Vty::Num,
                        (Vty::Int, Vty::Int) => Vty::Int,
                        _ => Vty::Unknown,
                    }
                }
                _ => Vty::Unknown,
            }
        }
        NodeKind::Unary => {
            let op = node.text.clone().unwrap_or_default();
            match op.as_str() {
                "not" => Vty::Bool,
                "-" | "+" => node
                    .children
                    .first()
                    .map(|c| infer_vty(c, env))
                    .unwrap_or(Vty::Unknown),
                _ => Vty::Unknown,
            }
        }
        NodeKind::Call => {
            let Some(callee) = node.children.first() else {
                return Vty::Unknown;
            };
            if callee.kind == NodeKind::Member {
                let Some(receiver) = callee.children.first() else {
                    return Vty::Unknown;
                };
                // 这是调用点：成员名参与首字母折叠（0004）。字段 / 常量不在这里。
                let member = crate::overload::canonical_fn_name(
                    callee
                        .text
                        .clone()
                        .unwrap_or_default()
                        .trim_start_matches("?.")
                        .trim_start_matches('.'),
                );
                // 静态调用：Json.parse(x) —— 接收者是类型名，不是变量
                if receiver.kind == NodeKind::Name {
                    let base = receiver.text.clone().unwrap_or_default();
                    if !env.vars.contains_key(&base) && is_stdlib_type(&base) {
                        // Math 的签名带 T / 联合返回，表里的文本推不出确定类型，
                        // 由这里按实参类别给出（与解释器、两个后端的类别完全一致）。
                        if base == "Math" {
                            if let Some(ty) = math_static_vty(&member, node, env) {
                                return ty;
                            }
                        }
                        // Map.from 的 K / V 从实参的 List<MapEntry<K, V>> 反推：
                        // 生成表里的签名带 K / V，没有接收者可供绑定。
                        if base == "Map" && member == "from" {
                            if let Some(ty) = map_from_vty(node, env) {
                                return ty;
                            }
                        }
                        if let Some(ty) = stdlib_member_vty(&base, &member, true) {
                            return ty;
                        }
                    }
                }
                let receiver_ty = infer_vty(receiver, env);
                if let Some(ty) = stdlib_member_vty_on(&receiver_ty, &member, false) {
                    return ty;
                }
                return builtin_member_vty(&receiver_ty, &member);
            }
            if callee.kind != NodeKind::Name {
                return Vty::Unknown;
            }
            let Some(name) = callee.text.as_deref() else {
                return Vty::Unknown;
            };
            // 函数值调用：`let f = add` 之后 `f(1, 2)` 的类型就是那个绑定的返回类型。
            // 必须排在「按函数名查表」之前：`f` 根本不在 `env.fns` 里，而绑定可能
            // 遮蔽同名函数（`let add = ...`），与解释器「绑定优先」同一条规则。
            if let Some(Vty::Fn { ret, .. }) = env.vars.get(name) {
                return (**ret).clone();
            }
            // 记录构造器：User(...) -> Named("User")。解释器也是先查 record 再查全局函数。
            if env.named_types.contains(name) {
                return Vty::Named(name.to_string());
            }
            if let Some(decls) = env.fns.get(&crate::overload::canonical_fn_name(name)) {
                if decls.len() == 1 {
                    return decls[0].ret.clone();
                }
                // 重载：按实参静态类型选返回类型；决议失败返回 Unknown，
                // 真正的诊断由 check_call_types 统一报（这里不重复报错）。
                let signatures = signatures_for(name, decls);
                let arg_types = call_arg_sig_types(node, env);
                return match overload::resolve(&signatures, &arg_types) {
                    Ok(index) => decls[index].ret.clone(),
                    Err(_) => Vty::Unknown,
                };
            }
            builtin_constructor_vty(name, node, env)
        }
        NodeKind::Member => {
            let Some(receiver) = node.children.first() else {
                return Vty::Unknown;
            };
            let member = node
                .text
                .clone()
                .unwrap_or_default()
                .trim_start_matches("?.")
                .trim_start_matches('.')
                .to_string();
            // 两级常量命名空间：Math.Constants.Pi 的类型写在生成表的 detail 里
            if let Some(path) = crate::parser::member_path(node) {
                if let Some(ty) = stdlib_constant_vty(&path) {
                    return ty;
                }
            }
            let mut receiver_ty = infer_vty(receiver, env);
            let is_optional = node
                .text
                .clone()
                .unwrap_or_default()
                .starts_with("?.");
            // 可选链：先在非空类型上算成员，再把结果包成可空
            let mut wrap = is_optional;
            if let Vty::Nullable(inner) = &receiver_ty {
                receiver_ty = (**inner).clone();
                wrap = true;
            }
            // 用户类型的字段（record / class）：字段类型直接来自声明处的标注
            let user_field = match &receiver_ty {
                Vty::Named(name) => env
                    .fields
                    .get(name)
                    .and_then(|fields| fields.get(&member))
                    .cloned(),
                _ => None,
            };
            // 属性（不带括号）也走标准库表，如 t.zone / t.unix
            let result = user_field.unwrap_or_else(|| {
                stdlib_member_vty_on(&receiver_ty, &member, false)
                    .unwrap_or_else(|| builtin_member_vty(&receiver_ty, &member))
            });
            if wrap && result.is_known() {
                Vty::Nullable(Box::new(result))
            } else {
                result
            }
        }
        // x? 传播：Result<T, E> 取出 T；可空取出非空
        NodeKind::Postfix if node.text.as_deref() == Some("?") => {
            match node
                .children
                .first()
                .map(|inner| infer_vty(inner, env))
                .unwrap_or(Vty::Unknown)
            {
                Vty::Result(ok, _) => *ok,
                Vty::Nullable(inner) => *inner,
                _ => Vty::Unknown,
            }
        }
        NodeKind::Index => match node
            .children
            .first()
            .map(|c| infer_vty(c, env))
            .unwrap_or(Vty::Unknown)
        {
            Vty::List(inner) => *inner,
            Vty::Map(_, value) => *value,
            _ => Vty::Unknown,
        },
        // 表达式层 `then`（见 0028「二·补」）：`A then B ≡ { let __t = A; B; __t }`，
        // 值取**左侧**，右侧只作副作用。右侧仍要被 walk_typing 走一遍（通用递归负责）。
        NodeKind::Then => node
            .children
            .first()
            .map(|left| infer_vty(left, env))
            .unwrap_or(Vty::Unknown),
        // quote / comptime 是语法对象：运行期是 Value::Ast / 宏展开结果，静态侧一律 Unknown
        NodeKind::Quote | NodeKind::Macro | NodeKind::Lambda => Vty::Unknown,
        _ => Vty::Unknown,
    }
}

/// 内建构造器 / 转换函数的结果类型。
///
/// 只覆盖结果确定、且与解释器运行期类别一致的那些：
/// - `Integer(x)` / `Number(x)` 是显式数值转换；
/// - `Ok(x)` / `Err(e)` 是 Result（另一半未知，绑定推导会因此保持 Unknown）；
/// - `Cell(...)` 在运行期是 `Value::Cell`，动态侧把它算作 Unknown，这里必须一致，
///   否则解释器与两个后端会选出不同的重载；
/// - 其余内建（print / assert / quote 等）没有可当类型的返回值。
fn builtin_constructor_vty(name: &str, call: &Node, env: &TyEnv) -> Vty {
    let arg = |index: usize| {
        call.children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .nth(index)
            .and_then(|p| p.children.first())
            .map(|expr| infer_vty(expr, env))
            .unwrap_or(Vty::Unknown)
    };
    match name {
        // MapEntry(key:, value:) 是 entries() 的元素构造器（见 map.md）
        "MapEntry" => {
            let mut key = Vty::Unknown;
            let mut value = Vty::Unknown;
            let mut positional = 0usize;
            for param in call.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
                let ty = param
                    .children
                    .first()
                    .map(|expr| infer_vty(expr, env))
                    .unwrap_or(Vty::Unknown);
                match param.text.as_deref() {
                    Some("key") => key = ty,
                    Some("value") => value = ty,
                    Some(_) => {}
                    None => {
                        if positional == 0 {
                            key = ty;
                        } else if positional == 1 {
                            value = ty;
                        }
                        positional += 1;
                    }
                }
            }
            if key.is_known() && value.is_known() {
                Vty::MapEntry(Box::new(key), Box::new(value))
            } else {
                Vty::Unknown
            }
        }
        "Integer" => Vty::Int,
        "Number" => Vty::Num,
        "Ok" => Vty::Result(Box::new(arg(0)), Box::new(Vty::Unknown)),
        "Err" => Vty::Result(Box::new(Vty::Unknown), Box::new(arg(0))),
        // 运行期 Value::Cell 在 sig_type_of_value 里是 Unknown，静态侧不能比它更聪明
        "Cell" => Vty::Unknown,
        _ => Vty::Unknown,
    }
}
/// 函数体的尾表达式（=> 形式，或块的最后一条表达式语句）。
fn tail_expression(body: &Node) -> Option<&Node> {
    match body.kind {
        NodeKind::Block => body.children.last().and_then(|stmt| {
            if stmt.kind == NodeKind::ExprStmt {
                stmt.children.first()
            } else {
                None
            }
        }),
        NodeKind::ExprStmt => body.children.first(),
        _ => Some(body),
    }
}


/// 内建成员与方法的结果类型。只看得出确定答案的那些，其余一律 Unknown。
fn builtin_member_vty(receiver: &Vty, member: &str) -> Vty {
    match (receiver, member) {
        (_, "length") => match receiver {
            // 文本**不在**这里：`Text.length` 不是语言的一部分（见 TEXT_LENGTH_MESSAGE）。
            // `Bytes.length` 是**字节数**（ADR 0044 D1）——与 List / Map 同类，不涉及单位歧义。
            Vty::List(_) | Vty::Map(_, _) | Vty::Tuple(_) | Vty::Bytes => Vty::Int,
            _ => Vty::Unknown,
        },
        // ---- Bytes 的成员（ADR 0044 D2，P0 最小集）----
        (Vty::Bytes, "isEmpty") => Vty::Bool,
        (Vty::Bytes, "get") => Vty::Nullable(Box::new(Vty::Int)),
        (Vty::Bytes, "slice" | "concat" | "clone") => Vty::Bytes,
        (Vty::Bytes, "text") => Vty::Result(Box::new(Vty::Text), Box::new(Vty::Text)),
        (Vty::Bytes, "toList") => Vty::List(Box::new(Vty::Int)),
        // `b.to(.hex)` / `b.to(.base64)` 都是文本（ADR 0044 D2）
        (Vty::Bytes, "to") => Vty::Text,
        // Text → Bytes 的显式入口（全函数，UTF-8 编码）
        (Vty::Text, "bytes") => Vty::Bytes,
        (Vty::List(inner), "get") => (**inner).clone(),
        (Vty::List(inner), "sorted" | "clone" | "iter" | "take" | "drop" | "filter") => {
            Vty::List(inner.clone())
        }
        (Vty::List(inner), "map") => Vty::List(inner.clone()),
        (Vty::List(_), "sum") => Vty::Int,
        (Vty::List(_), "join") => Vty::Text,
        (Vty::List(_), "to") => Vty::List(Box::new(Vty::Unknown)),
        (Vty::Map(key, _), "keys") => Vty::List(key.clone()),
        (Vty::Map(_, value), "get") => (**value).clone(),
        (Vty::Text, "split") => Vty::List(Box::new(Vty::Text)),
        (Vty::Text, "to") => Vty::Text,
        (Vty::Text, "contains" | "startsWith" | "endsWith" | "isMatch") => Vty::Bool,
        (Vty::List(_), "isEmpty") => Vty::Bool,
        (Vty::Map(_, _), "isEmpty") => Vty::Bool,
        // 错误对象取值：`Err(e)` 的载荷是 Text（内建全部如此），用户错误类按
        // docs/stdlib/README.md 的约定实现 `fn message() -> String`；两者结果都是 Text。
        (_, "message") => Vty::Text,
        _ => Vty::Unknown,
    }
}


/// 从 `x != null` / `x == null` / `x is not null` / `x is null` 条件里取出被窄化的
/// 变量名与「when-true 时的类型」。`is` / `is not` 是 0004 的可空判定写法，
/// 与 `==` / `!=` 同一口径（只配 `null`，类型测试不在这里猜）。
fn narrow_from_condition(cond: &Node, env: &TyEnv) -> Option<(String, Vty)> {
    if cond.kind != NodeKind::Binary {
        return None;
    }
    let op = cond.text.clone().unwrap_or_default();
    if !matches!(op.as_str(), "!=" | "==" | "is not" | "is") {
        return None;
    }
    let left = cond.children.first()?;
    let right = cond.children.get(1)?;
    // 只认 `变量 <op> null` 这四种形状，其余不猜
    if left.kind != NodeKind::Name || literal_vty(&right.text.clone().unwrap_or_default()) != Vty::NoneTy {
        return None;
    }
    let name = left.text.clone()?;
    let current = env.vars.get(&name)?.clone();
    let Vty::Nullable(inner) = current else {
        return None;
    };
    if !inner.is_known() {
        return None;
    }
    // `x != null` / `x is not null` 在 then 分支成立；`x == null` / `x is null` 在 else 分支成立
    Some((name, *inner))
}

/// 收集一条语句可能改写的当前作用域变量名（含嵌套分支 / 块 / 循环里的写入）。
///
/// - 直接赋值 / 复合赋值：左边是 Name 时记入 `out`；
/// - `by ref` 调用：被调函数能通过地址改写入参，把直接 Name 实参记入 `out`；
/// - `comptime`（无名字的 Macro）在当前作用域执行，递归扫描其体内写入；
///   命名 macro 的定义体、quote 与嵌套函数 / lambda 不在这里执行，跳过。
///
/// 返回 true 表示遇到无法精确归属的 by-ref 形状，调用方须保守地丢弃全部窄化。
fn collect_mutated_names(node: &Node, out: &mut HashSet<String>) -> bool {
    if matches!(node.kind, NodeKind::Fn | NodeKind::Lambda | NodeKind::Quote) {
        return false;
    }
    if node.kind == NodeKind::Macro && node.text.is_some() {
        return false;
    }
    let mut all = node.kind == NodeKind::With && node.text.as_deref() == Some("by ref");
    if node.kind == NodeKind::Postfix && node.text.as_deref() == Some("by ref") {
        match node.children.first() {
            Some(call) if call.kind == NodeKind::Call => {
                for arg in call.children.iter().filter(|c| c.kind == NodeKind::Param) {
                    let Some(value) = arg.children.first() else {
                        continue;
                    };
                    if value.kind == NodeKind::Name
                        && let Some(name) = &value.text
                    {
                        out.insert(name.clone());
                    }
                }
            }
            // 非调用形状的 by-ref 后缀没有可精确分析的实参，宁可整份失效。
            _ => all = true,
        }
    }
    if node.kind == NodeKind::Binary
        && node.text.as_deref().is_some_and(is_assign_op)
        && let Some(left) = node.children.first()
        && left.kind == NodeKind::Name
        && let Some(name) = &left.text
    {
        out.insert(name.clone());
    }
    for child in &node.children {
        all |= collect_mutated_names(child, out);
    }
    all
}

/// 一条语句里若出现赋值、by-ref 写入、comptime 写入，或语句本身就是声明
/// （同块重声明会建立新绑定，解构声明的每个 Pattern Name 也一样），
/// 就把对应变量（或整份 vars）恢复成进入块时的类型。
/// 先扫描整条语句，因此同一语句里写入之前的读取也不会使用旧窄化。
/// 只恢复 vars，保留当前流环境已积累的 locals 作用域。
fn invalidate_mutated_bindings(original: &TyEnv, flow_env: &mut TyEnv, stmt: &Node) {
    let mut mutated = HashSet::new();
    let all = collect_mutated_names(stmt, &mut mutated);
    if stmt.kind == NodeKind::Decl {
        if let Some(name) = &stmt.text {
            mutated.insert(name.clone());
        }
        for pattern in stmt.children.iter().filter(|c| c.kind == NodeKind::Pattern) {
            let mut names = Vec::new();
            pattern_names(pattern, &mut names);
            mutated.extend(names.into_iter().map(|(name, _)| name));
        }
    }
    if all {
        flow_env.vars = original.vars.clone();
        return;
    }
    invalidate_names(original, flow_env, &mutated);
}

/// 只把 `names` 里的绑定恢复成进入块时的类型（没有则移除），不影响其它变量的窄化。
/// `invalidate_mutated_bindings` 与 RHS 精确失效（review R5）共用这一份。
fn invalidate_names(original: &TyEnv, flow_env: &mut TyEnv, names: &HashSet<String>) {
    for name in names {
        match original.vars.get(name) {
            Some(ty) => {
                flow_env.vars.insert(name.clone(), ty.clone());
            }
            None => {
                flow_env.vars.remove(name);
            }
        }
    }
}

/// 本块直接声明的变量名在走到该声明之后才进入可见作用域。
/// 子块内的同名声明由子块自己的 `flow_env.locals` 副本处理，不会回流到父块。
fn add_block_local_decl(flow_env: &mut TyEnv, stmt: &Node) {
    if stmt.kind == NodeKind::Decl
        && let Some(name) = &stmt.text
    {
        flow_env.locals.insert(name.clone());
    }
}

/// then 分支顶层是否有一条直接 `return`。
///
/// 只认这一种足够简单的早返回形状：不递归证明嵌套 `if` / 循环 / lambda 是否必然返回。
/// 顶层块里只要存在直接 `return`，控制流到达它就会离开当前函数；它之前的语句即使条件执行，
/// 也不影响「到这儿若没返回就必然沿同一条路继续」的结论。
fn branch_definitely_returns(branch: &Node) -> bool {
    let statement_returns = |stmt: &Node| match stmt.kind {
        NodeKind::Unary => stmt.text.as_deref() == Some("return"),
        NodeKind::ExprStmt => stmt.children.first().is_some_and(|expr| {
            expr.kind == NodeKind::Unary && expr.text.as_deref() == Some("return")
        }),
        _ => false,
    };
    match branch.kind {
        NodeKind::Block => branch.children.iter().any(statement_returns),
        _ => statement_returns(branch),
    }
}

/// 一条 if 语句是否可以给同一块的后续语句留下 `a` 非空的 fall-through 事实。
///
/// 范围故意很窄：`if a == null { ... return ... }` / `if a is null { ... return ... }`，
/// 没有 else，且 then 分支直接提前返回。`!=` / `is not` 的早返回不算；`and` / `or`、
/// 循环、else 分支都不在这里猜。
fn fallthrough_narrow_from_guard(stmt: &Node, env: &TyEnv) -> Option<(String, Vty)> {
    if stmt.kind != NodeKind::If || stmt.children.get(2).is_some() {
        return None;
    }
    let cond = stmt.children.first()?;
    if !matches!(cond.text.as_deref(), Some("==") | Some("is")) {
        return None;
    }
    if !branch_definitely_returns(stmt.children.get(1)?) {
        return None;
    }
    narrow_from_condition(cond, env)
}

/// 把刚走完的简单 guard 的 fall-through 窄化写进当前块的流环境。
/// 只处理当前检查点可见的局部绑定：顶层 `var` 可被普通调用改写，不在这里窄化；
/// 局部绑定仍可能被 by-ref 调用或 comptime 改写，由 `invalidate_mutated_bindings` 提前失效。
fn narrow_after_guard(flow_env: &mut TyEnv, stmt: &Node) {
    let Some((name, inner)) = fallthrough_narrow_from_guard(stmt, flow_env) else {
        return;
    };
    if flow_env.locals.contains(&name) {
        flow_env.vars.insert(name, inner);
    }
}

/// 函数 / lambda 的块尾表达式判断返回类型时，也要带上块尾之前简单 guard 留下的窄化。
/// 与 `NodeKind::Block` 的实际遍历共用失效、局部声明入域与 guard 窄化三条更新规则。
fn typing_env_at_tail(body: &Node, env: &TyEnv) -> TyEnv {
    let mut flow_env = env.clone();
    if body.kind != NodeKind::Block {
        return flow_env;
    }
    let Some((_, preceding)) = body.children.split_last() else {
        return flow_env;
    };
    for stmt in preceding {
        let invalidate_after = invalidate_before_statement(env, &mut flow_env, stmt);
        add_block_local_decl(&mut flow_env, stmt);
        narrow_after_guard(&mut flow_env, stmt);
        if invalidate_after {
            invalidate_mutated_bindings(env, &mut flow_env, stmt);
        }
    }
    flow_env
}

// ---- 标准库 API 面的类型（见 0024）----
//
// 签名的事实源是 docs/stdlib，经 scripts/gen-stdlib-members.ps1 生成到
// stdlib_members.rs。这里只做「从签名里取返回类型」这一件事，不再手抄一份。

/// 从签名原文里取 `-> 返回类型` 那一段。
fn return_type_text(signature: &str) -> Option<&str> {
    let at = signature.find("-> ")?;
    Some(signature[at + 3..].trim())
}

/// 按顶层逗号切分泛型实参，忽略嵌套尖括号里的逗号。
fn split_generic_args(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for ch in text.chars() {
        match ch {
            '<' => {
                depth += 1;
                current.push(ch);
            }
            '>' => {
                depth = depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if depth == 0 => {
                parts.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

/// 类型渲染文本的**基础类型名**：`List<Integer>` → `List`，`User?` → `User`。
///
/// 给「跳到类型定义」用：`Symbol::type_name` 已经只存外层名，但 `check::type_at`
/// 返回的是 `Vty::describe` 的完整渲染（`Map<Text, Integer>`），所以要削掉泛型实参
/// 与可空标记。只认最外层：`List<List<Integer>>` 的基础名仍是 `List`。
///
/// 内建类型同样会返回自己的名字（`List` / `Integer` …）——**调用方**负责判断它在
/// 符号表里有没有声明；本函数不做「是不是内建」的裁决，避免第二份内建类型表。
pub fn base_type_name(text: &str) -> &str {
    let text = text.trim();
    // `List<Integer>?` 这类可空泛型：先削 `?`，再在 `<` 处截断。
    let text = text.strip_suffix('?').unwrap_or(text).trim_end();
    match text.find('<') {
        Some(index) => text[..index].trim_end(),
        None => text,
    }
}

/// 把类型名文本转成 Vty。认不出来的（泛型参数、未知类型）返回 Unknown。
fn vty_of_type_text(text: &str) -> Vty {
    let text = text.trim();
    if text.is_empty() {
        return Vty::Unknown;
    }
    if let Some(inner) = text.strip_suffix('?') {
        let inner = vty_of_type_text(inner);
        return if inner.is_known() {
            Vty::Nullable(Box::new(inner))
        } else {
            Vty::Unknown
        };
    }
    if let Some(rest) = text.strip_prefix("List<") {
        let inner = rest.trim_end_matches('>');
        let inner = vty_of_type_text(inner);
        return if inner.is_known() {
            Vty::List(Box::new(inner))
        } else {
            Vty::Unknown
        };
    }
    if let Some(rest) = text.strip_prefix("Map<") {
        let inner = rest.trim_end_matches('>');
        let parts = split_generic_args(inner);
        if parts.len() == 2 {
            let key = vty_of_type_text(&parts[0]);
            let value = vty_of_type_text(&parts[1]);
            return if key.is_known() && value.is_known() {
                Vty::Map(Box::new(key), Box::new(value))
            } else {
                Vty::Unknown
            };
        }
        return Vty::Unknown;
    }
    if let Some(rest) = text.strip_prefix("MapEntry<") {
        let inner = rest.trim_end_matches('>');
        let parts = split_generic_args(inner);
        if parts.len() == 2 {
            let key = vty_of_type_text(&parts[0]);
            let value = vty_of_type_text(&parts[1]);
            return if key.is_known() && value.is_known() {
                Vty::MapEntry(Box::new(key), Box::new(value))
            } else {
                Vty::Unknown
            };
        }
        return Vty::Unknown;
    }
    if let Some(rest) = text.strip_prefix("Result<") {
        let inner = rest.trim_end_matches('>');
        let parts = split_generic_args(inner);
        if parts.len() == 2 {
            let ok = vty_of_type_text(&parts[0]);
            let err = vty_of_type_text(&parts[1]);
            return if ok.is_known() && err.is_known() {
                Vty::Result(Box::new(ok), Box::new(err))
            } else {
                Vty::Unknown
            };
        }
        return Vty::Unknown;
    }
    if text.contains('<') {
        return Vty::Unknown;
    }
    // 单个大写字母是类型参数（T / U / E），不是具体类型
    if text.len() == 1 && text.chars().all(|c| c.is_ascii_uppercase()) {
        return Vty::Unknown;
    }
    vty_of_name(text)
}

/// 查标准库成员表：给类型名与成员名，返回它的返回类型。
///
/// `want_static` 区分 `Json.parse(...)` 与 `d.add(...)`——同名成员在两者上可能有不同签名。
fn stdlib_member_vty(type_name: &str, member: &str, want_static: bool) -> Option<Vty> {
    for (owner, members) in crate::stdlib_members::STD_MEMBERS {
        if *owner != type_name {
            continue;
        }
        for (name, signature, is_static) in *members {
            if *name != member || *is_static != want_static {
                continue;
            }
            let ty = return_type_text(signature)
                .map(vty_of_type_text)
                .unwrap_or(Vty::Unknown);
            return Some(ty);
        }
    }
    None
}


/// 类型名 → 它的类型形参名，顺序与文档一致。
///
/// 这份顺序是**手写约定**，无法从签名文本里可靠地反推。
/// 只覆盖 `Vty` 能表达的几个容器；其余类型的泛型实参直接不绑定。
fn type_params_of(owner: &str) -> &'static [&'static str] {
    match owner {
        "List" | "Iter" => &["T"],
        "Map" | "MapEntry" => &["K", "V"],
        "Result" => &["T", "E"],
        _ => &[],
    }
}

/// 把带泛型的接收者拆成 (类型名, 实参)。
fn owner_and_args(vty: &Vty) -> Option<(&'static str, Vec<Vty>)> {
    match vty {
        // 标量也进标准库成员表：Integer / Number 的实例方法（abs / floor / sqrt ...）
        Vty::Int => Some(("Integer", vec![])),
        Vty::Num => Some(("Number", vec![])),
        Vty::List(inner) => Some(("List", vec![(**inner).clone()])),
        Vty::Map(k, v) => Some(("Map", vec![(**k).clone(), (**v).clone()])),
        Vty::MapEntry(k, v) => Some(("MapEntry", vec![(**k).clone(), (**v).clone()])),
        Vty::Result(a, b) => Some(("Result", vec![(**a).clone(), (**b).clone()])),
        Vty::Named(name) => Some((Box::leak(name.clone().into_boxed_str()) as &str, vec![])),
        _ => None,
    }
}

/// 按类型参数绑定把签名里的返回类型实例化。
fn instantiate_return(text: &str, bindings: &HashMap<String, Vty>) -> Vty {
    let text = text.trim();
    if let Some(inner) = text.strip_suffix('?') {
        let inner = instantiate_return(inner, bindings);
        return if inner.is_known() {
            Vty::Nullable(Box::new(inner))
        } else {
            Vty::Unknown
        };
    }
    if let Some(bound) = bindings.get(text) {
        return bound.clone();
    }
    for (prefix, arity) in [
        ("List<", 1usize),
        ("Iter<", 1),
        ("Map<", 2),
        ("MapEntry<", 2),
        ("Result<", 2),
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            let parts = split_generic_args(rest.trim_end_matches('>'));
            if parts.len() != arity {
                return Vty::Unknown;
            }
            let args: Vec<Vty> = parts
                .iter()
                .map(|p| instantiate_return(p, bindings))
                .collect();
            return match arity {
                1 => {
                    if args[0].is_known() {
                        Vty::List(Box::new(args[0].clone()))
                    } else {
                        Vty::Unknown
                    }
                }
                _ => {
                    if args[0].is_known() && args[1].is_known() {
                        match prefix {
                            "Result<" => {
                                Vty::Result(Box::new(args[0].clone()), Box::new(args[1].clone()))
                            }
                            "MapEntry<" => {
                                Vty::MapEntry(Box::new(args[0].clone()), Box::new(args[1].clone()))
                            }
                            _ => Vty::Map(Box::new(args[0].clone()), Box::new(args[1].clone())),
                        }
                    } else {
                        Vty::Unknown
                    }
                }
            };
        }
    }
    vty_of_type_text(text)
}

/// 带类型参数替换的标准库成员查询。
fn stdlib_member_vty_on(receiver: &Vty, member: &str, want_static: bool) -> Option<Vty> {
    let (owner, args) = owner_and_args(receiver)?;
    let names = type_params_of(owner);
    let mut bindings: HashMap<String, Vty> = HashMap::new();
    for (name, value) in names.iter().zip(args.iter()) {
        bindings.insert((*name).to_string(), value.clone());
    }
    for (type_name, members) in crate::stdlib_members::STD_MEMBERS {
        if *type_name != owner {
            continue;
        }
        for (name, signature, is_static) in *members {
            if *name != member || *is_static != want_static {
                continue;
            }
            let text = return_type_text(signature)?;
            return Some(instantiate_return(text, &bindings));
        }
    }
    None
}
/// 生成表里的两级常量：detail 形如 `Math.Constants.Pi: Number`。
fn stdlib_constant_vty(path: &str) -> Option<Vty> {
    for (owner, members) in crate::stdlib_members::STD_MEMBERS {
        for (name, detail, is_static) in *members {
            if !*is_static || !name.contains('.') {
                continue;
            }
            if format!("{owner}.{name}") != path {
                continue;
            }
            let (_, ty) = detail.split_once(": ")?;
            return Some(vty_of_type_text(ty));
        }
    }
    None
}

/// `Map.from(entries)` 的返回类型：K / V 取自实参元素的 `MapEntry<K, V>`。
///
/// 生成表里的签名是 `Map.from(entries: List<MapEntry<K, V>>) -> Map<K, V>`，
/// 静态调用没有接收者可绑定 K / V，只能从实参类型反推；推不出来就放行（Unknown）。
fn map_from_vty(call: &Node, env: &TyEnv) -> Option<Vty> {
    let arg = call
        .children
        .iter()
        .skip(1)
        .filter(|c| c.kind == NodeKind::Param)
        .find_map(|p| p.children.first())?;
    match infer_vty(arg, env) {
        Vty::List(inner) => match *inner {
            Vty::MapEntry(k, v) => Some(Vty::Map(k, v)),
            _ => None,
        },
        _ => None,
    }
}

/// `Math.*` 静态调用的返回类型。
///
/// 文档签名里的 `T` 表示「Integer 或 Number」，表驱动的 `vty_of_type_text` 推不出来，
/// 这里按实参类别给出与解释器运行期一致的结果。
fn math_static_vty(member: &str, call: &Node, env: &TyEnv) -> Option<Vty> {
    let arg = |index: usize| -> Vty {
        call.children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .nth(index)
            .and_then(|p| p.children.first())
            .map(|expr| infer_vty(expr, env))
            .unwrap_or(Vty::Unknown)
    };
    let result = |ok: Vty| Vty::Result(Box::new(ok), Box::new(Vty::Named("MathError".to_string())));
    Some(match member {
        "abs" => match arg(0) {
            Vty::Int => Vty::Int,
            Vty::Num => Vty::Num,
            _ => Vty::Unknown,
        },
        "sign" => Vty::Int,
        "min" | "max" => match (arg(0), arg(1)) {
            (Vty::Int, Vty::Int) => Vty::Int,
            (Vty::Int, Vty::Num) | (Vty::Num, Vty::Int) | (Vty::Num, Vty::Num) => Vty::Num,
            _ => Vty::Unknown,
        },
        "clamp" => match arg(0) {
            Vty::Int => Vty::Int,
            Vty::Num => Vty::Num,
            _ => Vty::Unknown,
        },
        "floor" | "ceil" | "round" | "trunc" => Vty::Int,
        "sqrt" => result(Vty::Num),
        "pow" => Vty::Num,
        "isqrt" | "factorial" | "binomial" | "powMod" => result(Vty::Int),
        "gcd" | "lcm" => Vty::Int,
        "isPrime" => Vty::Bool,
        // Vty 里没有 Iter：按「整数元素的可迭代序列」给 List<Integer>，
        // for 循环因此能推出元素类型；真正的形态由运行期决定。
        "primes" => Vty::List(Box::new(Vty::Int)),
        _ => return None,
    })
}

/// 这个类型名是不是标准库门面里的类型。
fn is_stdlib_type(name: &str) -> bool {
    crate::stdlib_members::STD_MEMBERS
        .iter()
        .any(|(owner, _)| *owner == name)
}

fn typing_check(root: &Node) -> Vec<CheckError> {
    let env = collect_ty_env(root);
    let mut errors = Vec::new();
    walk_typing(root, &env, &mut errors);
    errors
}

fn walk_typing(node: &Node, env: &TyEnv, errors: &mut Vec<CheckError>) {
    walk_typing_at(node, env, errors, None, None);
}

/// 带「父级期望类型」的遍历。
///
/// `expected` 是父级标注对这一位置的要求：`let xs: List<T> = ...` 的那个 `List<T>`。
/// 它只影响**列表字面量的元素怎么判**（有标注按标注、无标注要求一致），
/// 其余分支一概不看——传它进来只是为了让标注能抵达嵌套位置：
/// 返回尾值、块尾值、实参、`Ok(...)` / `Err(...)` 的载荷、嵌套列表的元素。
///
/// 没有标注的位置一律是 `None`，行为与本函数改造前完全相同。
///
/// `return_ty` 是当前所在函数的返回标注：显式 `return expr` 必须与它相容，
/// 判据与函数体尾表达式的 `ReturnMismatch` 完全相同。进入嵌套函数 / lambda 时
/// 换成它自己的标注；顶层没有函数标注，所以是 `None`（不检查）。
fn walk_typing_at(
    node: &Node,
    env: &TyEnv,
    errors: &mut Vec<CheckError>,
    expected: Option<&Vty>,
    return_ty: Option<&Vty>,
) {
    // 函数体用「本函数的形参」覆盖全局近似：重载里不同声明可以用同名形参
    // （value: Integer / value: Text），不能用最后一条声明的注解去检查前一条的函数体。
    // lambda 与函数同一条：形参注解只属于自己那个体（`(x: Integer) => …` 里的 `x`
    // 不能拿到文件级的同名绑定）。返回类型检查要把体尾值的类型推出来，就得先有
    // 形参类型——否则形参在环境里是 `Unknown`，`-> Text { x * 2 }` 这类错配永远是
    // 「推不出来」而不是「推出来不符」。
    let mut scoped;
    let env = if matches!(node.kind, NodeKind::Fn | NodeKind::Lambda) {
        scoped = env.clone();
        // 闭包按值捕获外层局部绑定；保留父环境已进入作用域的 locals，体内 guard 也能使用该事实。
        // 本函数体里的局部声明由 Block 遍历逐句加入，不能预先跨嵌套块收集同名 Decl。
        for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
            if let Some(name) = &param.text {
                scoped.locals.insert(name.clone());
            }
            if let (Some(name), Some(ty)) = (&param.text, vty_of_annotation(param)) {
                scoped.vars.insert(name.clone(), ty);
            }
        }
        // 局部绑定按本函数的形参推导（全局推导时形参还不在环境里）
        infer_decls_in(node, &mut scoped);
        &scoped
    } else {
        env
    };
    match node.kind {
        // let 标注 vs 初值
        NodeKind::Decl => {
            if let Some(annotation) = vty_of_annotation(node) {
                if let Some(value) = node.children.last() {
                    if !matches!(
                        value.kind,
                        NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                    ) {
                        let actual = loosen_integral_literal(&infer_vty(value, env), value);
                        if !is_sub_vty(&actual, &annotation, env) {
                            errors.push(CheckError {
                                start: value.start,
                                end: value.end,
                                code: CheckCode::AnnotationMismatch,
                                message: format!(
                                    "{} 标注为 {}，初值是 {}",
                                    node.text.clone().unwrap_or_default(),
                                    annotation.describe(),
                                    actual.describe()
                                ),
                            });
                        }
                    }
                }
            }
        }
        // 返回标注 vs 返回表达式
        //
        // lambda 与函数是**同一条规则**：`(x: Integer) -> Text { x * 2 }` 与
        // `fn f(x: Integer) -> Text { x * 2 }` 的错配性质完全相同。`-> T` 现在会落
        // 成 `Lambda` 的 `Type` 子节点（parser 复用 `parse_type`），`vty_of_annotation`
        // 与 `body_for` 都直接可用——不另写一套 lambda 专用判据。
        NodeKind::Fn | NodeKind::Lambda => {
            if let Some(expected) = vty_of_annotation(node) {
                if let Some(body) = crate::eval::body_for(node) {
                    if let Some(tail) = tail_expression(body) {
                        let tail_env = typing_env_at_tail(body, env);
                        let actual = loosen_integral_literal(&infer_vty(tail, &tail_env), tail);
                        if !is_sub_vty(&actual, &expected, env) {
                            errors.push(CheckError {
                                start: tail.start,
                                end: tail.end,
                                code: CheckCode::ReturnMismatch,
                                message: format!(
                                    "{} 声明的返回类型是 {}，函数体给出的是 {}",
                                    // lambda 没有名字：用 `lambda` 当主语（与函数名同一屏）。
                                    node.text.clone().unwrap_or_else(|| "lambda".to_string()),
                                    expected.describe(),
                                    actual.describe()
                                ),
                            });
                        }
                    }
                }
            }
        }
        // 显式 `return expr`：与函数体尾表达式同一条 ReturnMismatch 规则。
        // 以前只看尾表达式，`fn f() -> Integer { return "abc" }` 整个漏报。
        // 只比推得出来的类型：返回表达式是 Unknown 时一律放行。
        // 裸 `return`（void）没有子节点，不参与这里的非空标注比较。
        NodeKind::Unary if node.text.as_deref() == Some("return") => {
            if let (Some(expected), Some(value)) = (return_ty, node.children.first()) {
                let actual = loosen_integral_literal(&infer_vty(value, env), value);
                if !is_sub_vty(&actual, expected, env) {
                    errors.push(CheckError {
                        start: value.start,
                        end: value.end,
                        code: CheckCode::ReturnMismatch,
                        message: format!(
                            "声明的返回类型是 {}，return 给出的是 {}",
                            expected.describe(),
                            actual.describe()
                        ),
                    });
                }
            }
        }
        // 列表元素：**有标注按标注、无标注要求一致**。
        //
        // 以前只有「元素之间必须一致」一条判据，于是 `let ops: List<Function> = [add, neg]`
        // 被报成元素不一致——两条函数形状确实不同，但外面已经声明了它们共同的类型。
        // 有标注时按标注判，正是「标注有意义」的全部理由；没有标注时**仍然要求一致**：
        // 语言没有定义「求共同上界」，自动找 `add` 与 `neg` 的共同类型是猜测，
        // 而不是推导（同一条理由也挡住 `[1, "a", true]` 推出某个类型）。
        NodeKind::List => {
            let element_expected = match expected {
                Some(Vty::List(inner)) if inner.is_known() => Some(&**inner),
                _ => None,
            };
            match element_expected {
                Some(want) => {
                    // 元素彼此一致时不在这一层报：那条不符由绑定 / 返回处的整体比较
                    // 报成「标注为 List<T>」，同一条错误只出现一次。
                    // 元素彼此不一致时，标注就是唯一判据——这正是本分支存在的理由。
                    let agree = agree_on_one_type(&node.children, env);
                    if !agree {
                        for child in &node.children {
                            let ty = loosen_integral_literal(&infer_vty(child, env), child);
                            if !ty.is_known() {
                                continue;
                            }
                            if !is_sub_vty(&ty, want, env) {
                                errors.push(CheckError {
                                    start: child.start,
                                    end: child.end,
                                    code: CheckCode::MixedListElement,
                                    message: format!(
                                        "列表元素与标注 {} 不符：这里是 {}",
                                        want.describe(),
                                        ty.describe()
                                    ),
                                });
                            }
                        }
                    }
                }
                None => {
                    let mut seen: Option<Vty> = None;
                    for child in &node.children {
                        let ty = infer_vty(child, env);
                        if !ty.is_known() {
                            continue;
                        }
                        match &seen {
                            None => seen = Some(ty),
                            Some(first) if *first != ty => {
                                errors.push(CheckError {
                                    start: child.start,
                                    end: child.end,
                                    code: CheckCode::MixedListElement,
                                    message: format!(
                                        "列表元素类型不一致：先是 {}，这里是 {}",
                                        first.describe(),
                                        ty.describe()
                                    ),
                                });
                                seen = None;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        // 空值窄化：if x != null / x is not null { ... } else { ... }
        NodeKind::If => {
            let mut handled = false;
            if let Some(cond) = node.children.first() {
                if let Some((name, inner)) = narrow_from_condition(cond, env) {
                    let truthy = matches!(cond.text.as_deref(), Some("!=") | Some("is not"));
                    let then_branch = node.children.get(1);
                    let else_branch = node.children.get(2);
                    let mut then_env = env.clone();
                    let mut else_env = env.clone();
                    if truthy {
                        then_env.vars.insert(name.clone(), inner.clone());
                        else_env.vars.insert(name, Vty::NoneTy);
                    } else {
                        then_env.vars.insert(name.clone(), Vty::NoneTy);
                        else_env.vars.insert(name, inner);
                    }
                    if let Some(branch) = then_branch {
                        walk_typing_at(branch, &then_env, errors, None, return_ty);
                    }
                    if let Some(branch) = else_branch {
                        walk_typing_at(branch, &else_env, errors, None, return_ty);
                    }
                    handled = true;
                }
            }
            if handled {
                // 条件本身还要走一遍（其中可能有调用要检查）
                if let Some(cond) = node.children.first() {
                    walk_typing_at(cond, env, errors, None, return_ty);
                }
                return;
            }
        }
        // 简单 guard 早返回后的 fall-through 窄化（SEM-15 的有限子集）：
        // 同一块里，`if a == null { return ... }` / `if a is null { return ... }`
        // 且没有 else、then 分支确定 return 时，后续语句才把局部 a 当作非空。
        // 这里按语句顺序重建的是一张很薄的「当前块流环境」，不是完整 CFG：
        // 赋值 / by-ref 调用 / comptime 写入会让相应旧窄化失效；
        // locals 只在本块走到声明后加入，子块的同名声明与窄化都不会带回外层。
        NodeKind::Block if node.text.is_none() => {
            let mut flow_env = env.clone();
            for (index, child) in node.children.iter().enumerate() {
                // 纯读取 RHS：检查时保留写入前的窄化，语句走完后再整句失效；
                // RHS 有可归属写回：检查前只恢复 RHS 写到的名字（外层目标写在其后，不能连带失效）；
                // RHS 有不可归属 by-ref：检查前整份保守失效；其余语句保持原有时序。
                let invalidate_after = invalidate_before_statement(env, &mut flow_env, child);
                let child_expected = expected_for_child(node, index, &flow_env, expected)
                    .or_else(|| expected.cloned());
                walk_typing_at(child, &flow_env, errors, child_expected.as_ref(), return_ty);
                if invalidate_after {
                    invalidate_mutated_bindings(env, &mut flow_env, child);
                }
                add_block_local_decl(&mut flow_env, child);
                narrow_after_guard(&mut flow_env, child);
            }
            return;
        }
        // 实参标注 vs 传入值
        NodeKind::Call => check_call_types(node, env, errors),
        // 可空算术操作数（0004：未判空直接参与运算 → 编译错误）。
        // 这里只查算术族；`==` / `!=`（既有判空窄化）与比较 / 逻辑 / 位运算不在本规则内。
        NodeKind::Binary if is_arithmetic_binary_op(node.text.as_deref().unwrap_or("")) => {
            let op = node.text.as_deref().unwrap_or("");
            let left = node.children.first();
            let right = node.children.get(1);
            // `Text + x` / `x + Text` 是 String 拼接（runnable 43）：运行期 `add` 会把
            // 另一侧（含 null）按 Display 文本化，因此不要求另一侧非空。
            // `+=` 不同：它按**目标槽**的类型做拼接（runnable 44、ir_to_c 的文本目标分支），
            // 所以只有左值为 Text 时才放行 `s += n`；`n += "x"`（n 可空数值）仍要报。
            let left_text = left.is_some_and(|operand| infer_vty(operand, env) == Vty::Text);
            let right_text = right.is_some_and(|operand| infer_vty(operand, env) == Vty::Text);
            let text_concat = match op {
                "+" => left_text || right_text,
                "+=" => left_text,
                _ => false,
            };
            if !text_concat {
                // `+` 的 Text 拼接（已由上面整段跳过）之外，Text 只对 `+` 合法：`+=` 并不
                // 因为右值是 Text 就放行——它只有左值本身是 Text 时才在运行期拼接。
                let accepts_text = op == "+";
                // `+` / `+=` 的拼接取决于另一侧的运行期类型；只有**两侧都是 fresh 值**时
                // 这个前提才成立（ADR 0042 B）。一侧可能是会过期的名字 / 下标 / 字段，
                // 就两侧都不判；其余算术运算符两侧各自独立。
                let pair_is_fresh = if matches!(op, "+" | "+=") {
                    left.is_some_and(|operand| fresh_operand_vty(operand, env).is_some())
                        && right.is_some_and(|operand| fresh_operand_vty(operand, env).is_some())
                } else {
                    true
                };
                if let Some(left) = left {
                    check_arithmetic_operand(
                        left,
                        env,
                        &format!("运算符 {op}"),
                        accepts_text,
                        pair_is_fresh,
                        errors,
                    );
                }
                if let Some(right) = right {
                    check_arithmetic_operand(
                        right,
                        env,
                        &format!("运算符 {op}"),
                        accepts_text,
                        pair_is_fresh,
                        errors,
                    );
                }
            }
        }
        NodeKind::Unary if is_arithmetic_unary_op(node.text.as_deref().unwrap_or("")) => {
            let op = node.text.as_deref().unwrap_or("");
            if let Some(inner) = node.children.first() {
                check_arithmetic_operand(
                    inner,
                    env,
                    &format!("一元 {op}"),
                    false,
                    true,
                    errors,
                );
            }
        }
        // 模式位置的 `.name` 是文本常量：被匹配值必须是 Text（见 0004）
        NodeKind::Switch | NodeKind::SwitchExpr => check_switch_pattern_types(node, env, errors),
        _ => {}
    }
    // 标注只沿「值所在的位置」向下传（见 expected_for_child 的表）。
    // 子节点没有自己的新期望时**沿用**当前期望：像 `f([1, 2])` 的实参包裹节点，
    // 标注要穿过它才能抵达列表字面量。没有标注的位置全程是 None，
    // 所以没写标注的代码行为与改造前完全一样。
    let inherited: Vec<Option<Vty>> = node
        .children
        .iter()
        .enumerate()
        .map(|(index, _child)| {
            expected_for_child(node, index, env, expected).or_else(|| expected.cloned())
        })
        .collect();
    // 嵌套函数 / lambda 的 `return` 属于它自己的标注，不继承外层；`quote`
    // 里的代码是数据，不按当前函数做返回类型检查；`comptime`（`Macro`）的
    // `return` 是块自己的值（不冒出块外），同样不继承外层函数标注。
    let own_return_ty = if matches!(node.kind, NodeKind::Fn | NodeKind::Lambda) {
        vty_of_annotation(node)
    } else {
        None
    };
    let inherited_return_ty = if matches!(node.kind, NodeKind::Quote | NodeKind::Macro) {
        None
    } else {
        return_ty
    };
    let child_return_ty = if matches!(node.kind, NodeKind::Fn | NodeKind::Lambda) {
        own_return_ty.as_ref()
    } else {
        inherited_return_ty
    };
    for (index, child) in node.children.iter().enumerate() {
        walk_typing_at(child, env, errors, inherited[index].as_ref(), child_return_ty);
    }
}

/// 列表字面量的元素是否彼此一致（推不出来的元素不参与，与无标注分支同口径）。
fn agree_on_one_type(children: &[Node], env: &TyEnv) -> bool {
    let mut seen: Option<Vty> = None;
    for child in children {
        let ty = infer_vty(child, env);
        if !ty.is_known() {
            continue;
        }
        match &seen {
            None => seen = Some(ty),
            Some(first) if *first != ty => return false,
            _ => {}
        }
    }
    true
}
/// 某个子节点承载的「父级期望类型」：标注只沿着值所在的位置往下传。
///
/// 只认这几种形状，其余一律 `None`（＝改造前的行为）：
///
/// | 父节点 | 子节点 | 传下去的类型 |
/// |---|---|---|
/// | `let x: T = v` / 形参 / 字段 | 初值 v | `T` |
/// | `fn f() -> T => e` | 尾表达式 | `T` |
/// | `f(x: T)` 的调用 | 第 i 个实参 | 第 i 个形参的类型 |
/// | `Ok(x)` / `Err(x)` | 载荷 | `Result` 对应的那一半 |
/// | `List<T>` 标注下的列表字面量 | 元素 | `T` |
///
/// 传下去的只是**标注**，不是猜测：没有标注就没有期望类型，列表元素仍须彼此一致。
fn expected_for_child(
    parent: &Node,
    index: usize,
    env: &TyEnv,
    expected: Option<&Vty>,
) -> Option<Vty> {
    let Some(child) = parent.children.get(index) else {
        return None;
    };
    let is_last = index + 1 == parent.children.len();
    let is_type_node = matches!(
        child.kind,
        NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
    );
    // 1) `let x: T = v` / 形参 / 字段：把 T 交给最后一个子节点（初值）。
    //    解析器保证初值是最后一个非类型子节点；这里只认「最末位」，
    //    位置对不上就不传——宁可漏报，也不给错位置塞一个期望类型。
    if is_last && !is_type_node {
        if matches!(
            parent.kind,
            NodeKind::Decl | NodeKind::Param | NodeKind::Field
        ) {
            if let Some(annotation) = vty_of_annotation(parent) {
                return Some(annotation);
            }
        }
    }
    // 2) 函数的尾表达式：返回标注就是它的期望类型（表达式形式的 body 也要覆盖）。
    if parent.kind == NodeKind::Fn && !is_type_node {
        if let Some(body) = crate::eval::body_for(parent) {
            if body.start == child.start {
                if let Some(annotation) = vty_of_annotation(parent) {
                    return Some(annotation);
                }
            }
        }
    }
    // 3) 列表字面量：`List<T>` 标注下每个元素都按 T 判
    if parent.kind == NodeKind::List {
        if let Some(Vty::List(inner)) = expected {
            if inner.is_known() {
                return Some((**inner).clone());
            }
        }
    }
    // 3.5) 元组字面量：`(T1, T2)` 标注下第 i 个元素按 Ti 判（位置对应，不看元素之间
    //      是否一致——元组本来就是异构的）。元数不符的位置没有期望，由外层整体比较报。
    if parent.kind == NodeKind::Tuple {
        if let Some(Vty::Tuple(items)) = expected {
            if let Some(item) = items.get(index) {
                if item.is_known() {
                    return Some(item.clone());
                }
            }
        }
    }
    // 4) 调用实参：按位置取形参标注（第 i 个 Param 子节点对应第 i 个形参）。
    //    重载不在这里猜——多条声明时由 overload 决议负责，标注可能不是同一个。
    if parent.kind == NodeKind::Call && child.kind == NodeKind::Param {
        let arg_index = parent.children[..index]
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .count();
        if let Some(callee) = parent.children.first() {
            if callee.kind == NodeKind::Name {
                if let Some(name) = callee.text.as_deref() {
                    if let Some(decls) = env.fns.get(&crate::overload::canonical_fn_name(name)) {
                        if decls.len() == 1 {
                            if let Some(param_ty) = decls[0].params.get(arg_index) {
                                if param_ty.is_known() {
                                    return Some(param_ty.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    // 5) `Ok(x)` / `Err(x)`：把 Result 的对应一半交给载荷
    if parent.kind == NodeKind::Call && child.kind == NodeKind::Param {
        if let Some(Vty::Result(ok, err)) = expected {
            if let Some(callee) = parent.children.first() {
                if callee.kind == NodeKind::Name {
                    let half = match callee.text.as_deref() {
                        Some("Ok") => Some(&**ok),
                        Some("Err") => Some(&**err),
                        _ => None,
                    };
                    if let Some(half) = half {
                        if half.is_known() {
                            return Some(half.clone());
                        }
                    }
                }
            }
        }
    }
    None
}
/// 模式位置的 `.name` 一律是**常量模式**，值就是去点的文本。
///
/// 只报「确定错了」：被匹配值的类型能推出来、且不是 Text 时，该分支永远不可能匹配。
/// 推不出来一律放行——与 0024 的「宁可漏报」同一口径。
fn check_switch_pattern_types(node: &Node, env: &TyEnv, errors: &mut Vec<CheckError>) {
    let Some(subject) = node.children.first() else {
        return;
    };
    let subject_ty = infer_vty(subject, env);
    // 只对「确定不是文本」的类型报错：`Named`（可能是 `Log.level` 这类选项集别名）、
    // `Text?`、`Result` 与推不出来的类型一律放行，避免把没建模的类型误判成错误。
    let definitely_not_text = matches!(
        subject_ty,
        Vty::Int
            | Vty::Num
            | Vty::Bool
            | Vty::NoneTy
            | Vty::List(_)
            | Vty::Map(_, _)
            | Vty::MapEntry(_, _)
    );
    if !definitely_not_text {
        return;
    }
    let Some(body) = node.children.iter().find(|c| c.kind == NodeKind::Block) else {
        return;
    };
    fn find_dot(node: &Node) -> Option<&Node> {
        if node.kind == NodeKind::DotName {
            return Some(node);
        }
        node.children.iter().find_map(find_dot)
    }
    for arm in &body.children {
        if arm.kind != NodeKind::Binary || arm.children.len() < 2 {
            continue;
        }
        let Some(pattern) = arm.children.first() else {
            continue;
        };
        if let Some(dot) = find_dot(pattern) {
            errors.push(CheckError {
                start: dot.start,
                end: dot.end,
                code: CheckCode::SwitchPattern,
                message: format!(
                    "模式 .{} 是文本常量，只能匹配 Text；这里的被匹配值是 {}",
                    dot.text.clone().unwrap_or_default(),
                    subject_ty.describe()
                ),
            });
        }
    }
}

// ---------------------------------------------------------------------------
// 分区循环（for i, x in E with N parts）的编译期规则 —— 0031 D7.1 / D7.2
//
// 语义在 eval.rs / cbackend.rs / llvm.rs 三处落地；这里只管「写错了要报」：
//   1. 分区数必须 ≥ 1（字面量直接判；动态值留运行期兜底）；
//   2. 分区循环体内 break / return / ? / 嵌套分区 = 编译期错误；
//   3. 同一个 for 头里 with N parts 只能出现一次；
//   4. `timeout:` 的静态类型必须是 Duration（0031 D6，`partition_timeout_errors`）。
// ---------------------------------------------------------------------------

/// 从字面量节点取出整数值（支持 `1_000` 与负号的 `-1`）。
fn literal_int(node: &Node) -> Option<i128> {
    match node.kind {
        NodeKind::Literal => {
            let text = node.text.as_deref()?.trim();
            let digits: String = text.chars().filter(|c| *c != '_').collect();
            digits.parse::<i128>().ok()
        }
        NodeKind::Unary if node.text.as_deref() == Some("-") => {
            literal_int(node.children.first()?).map(|value| -value)
        }
        _ => None,
    }
}

/// 分区循环的编译期规则（供 run / build 复用：这两个路径不跑完整的 lint）。
///
/// 只覆盖**顺序执行下也没有定义**的部分：D7.1 的分区数、D7.2 的控制流。
/// D7.3 的跨段共享写不在这里——它在顺序执行下语义是确定的，是「一旦并行就会错」
/// 的静态规则，落在 `lint`（`partition/shared-write`），不阻断 `run` / `build`。
pub fn partition_errors(root: &Node) -> Vec<CheckError> {
    let mut errors = Vec::new();
    check_partitions(root, &mut errors);
    // 0031 D6：`timeout:` 必须是 Duration。静态类型检查需要绑定环境，单独一遍。
    errors.extend(partition_timeout_errors(root));
    errors
}

/// 分区循环头 `timeout: <expr>` 的静态类型必须能推出 **`Duration`**（0031 D6）。
///
/// 与 `check_partitions` 分开的原因只有一个：后者是纯 CST 规则（`run` / `lower`
/// 直接调、没有绑定环境），而「timeout 是不是 Duration」要读 `let` / 形参 / 标准库
/// 返回类型。**判据仍然只有这一处**：`check::check`（经 `pre_lower_errors`）、
/// `lower_source`（同一入口）与 `run`（经 `partition_errors`）都走它。
///
/// **推不出来就报错**，不放过：`timeout` 是「超时保护」，静默接受一个未必是
/// Duration 的值，等于让用户以为循环有预算而运行期才发现——那正是 0031 D6 要避免的。
pub fn partition_timeout_errors(root: &Node) -> Vec<CheckError> {
    /// 收集全部 `timeout:` 表达式节点。没有就立刻返回：绝大多数程序不该为这条
    /// 规则付「建一次类型环境」的钱（`run` 每个程序都会经过 `partition_errors`）。
    fn collect<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
        if node.kind == NodeKind::For {
            for clause in node.children.iter().filter(|c| c.kind == NodeKind::ForClause) {
                for part in clause.children.iter().filter(|c| c.kind == NodeKind::Partition) {
                    if let Some(timeout) = part.children.get(1) {
                        out.push(timeout);
                    }
                }
            }
        }
        for child in &node.children {
            collect(child, out);
        }
    }
    fn walk(node: &Node, env: &TyEnv, errors: &mut Vec<CheckError>) {
        // 函数 / lambda 的形参只属于自己那个体：与 `walk_typing_at` 同一条口径，
        // 否则形参注解 `d: Duration` 在全局环境里是 Unknown → 误报。
        let mut scoped;
        let env = if matches!(node.kind, NodeKind::Fn | NodeKind::Lambda) {
            scoped = env.clone();
            for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
                if let (Some(name), Some(ty)) = (&param.text, vty_of_annotation(param)) {
                    scoped.vars.insert(name.clone(), ty);
                }
            }
            infer_decls_in(node, &mut scoped);
            &scoped
        } else {
            env
        };
        if node.kind == NodeKind::For {
            for clause in node.children.iter().filter(|c| c.kind == NodeKind::ForClause) {
                for part in clause.children.iter().filter(|c| c.kind == NodeKind::Partition) {
                    let Some(timeout) = part.children.get(1) else {
                        continue;
                    };
                    let ty = infer_vty(timeout, env);
                    match &ty {
                        Vty::Named(name) if name == "Duration" => {}
                        Vty::Unknown => errors.push(CheckError {
                            start: timeout.start,
                            end: timeout.end,
                            code: CheckCode::PartitionTimeout,
                            message: "分区循环的 timeout 无法确定静态类型：它必须是 Duration（见 0031 D6）。直接写 Duration.seconds(...) / Time.duration(...)，或给绑定加 Duration 标注".to_string(),
                        }),
                        other => errors.push(CheckError {
                            start: timeout.start,
                            end: timeout.end,
                            code: CheckCode::PartitionTimeout,
                            message: format!(
                                "分区循环的 timeout 必须是 Duration（见 0031 D6），这里是 {}",
                                other.describe()
                            ),
                        }),
                    }
                }
            }
        }
        for child in &node.children {
            walk(child, env, errors);
        }
    }
    let mut nodes = Vec::new();
    collect(root, &mut nodes);
    if nodes.is_empty() {
        return Vec::new();
    }
    // 收集与检查一步做完（上面的 walk 同时负责作用域），这里只需要环境。
    let env = collect_ty_env(root);
    let mut errors = Vec::new();
    walk(root, &env, &mut errors);
    errors
}

// ---------------------------------------------------------------------------
// 元组解构的编译期规则 —— 0004「元组」
//
// 只报**静态能确定**的错：右值是元组字面量时逐元素比对个数（可递归进嵌套元组）。
// 右值是函数调用 / 变量时长度只有运行期才知道，留给解释器的运行期兜底
// （同一条文案），这里绝不猜。
// ---------------------------------------------------------------------------

/// 解构模式里绑定的名字（含嵌套元组内的名字）；供符号表 / 补全 / hover 复用。
pub fn pattern_names(node: &Node, out: &mut Vec<(String, usize)>) {
    match node.kind {
        NodeKind::Name => {
            if let Some(name) = &node.text {
                out.push((name.clone(), node.start));
            }
        }
        NodeKind::Tuple | NodeKind::Pattern => {
            for child in &node.children {
                pattern_names(child, out);
            }
        }
        _ => {}
    }
}

/// 元组解构的编译期检查（供 run / build / lint 复用）。
///
/// 覆盖三件事：
/// 1. 右值是元组字面量时，个数必须与模式逐层一致（含嵌套）；
/// 2. 模式里只能有名字 / `_` / 嵌套元组，其余（字面量、构造器）明确报错；
/// 3. 元组解构的显式类型标注第一步不支持——解析器已经报了，这里不重复。
pub fn tuple_errors(root: &Node) -> Vec<CheckError> {
    let mut errors = Vec::new();

    /// 按模式比对一个元组字面量节点；不匹配就报错（文案与解释器运行期一致）。
    fn compare(pattern: &Node, value: &Node, errors: &mut Vec<CheckError>) {
        let pattern = match pattern.kind {
            NodeKind::Pattern => match pattern.children.first() {
                Some(inner) => inner,
                None => return,
            },
            _ => pattern,
        };
        if pattern.kind == NodeKind::Wildcard {
            return;
        }
        if pattern.kind != NodeKind::Tuple {
            if !matches!(pattern.kind, NodeKind::Name) {
                errors.push(CheckError {
                    start: pattern.start,
                    end: pattern.end,
                    code: CheckCode::TuplePattern,
                    message: format!(
                        "元组解构模式只支持名字、_ 与嵌套元组，这里是 {}（见 0004「元组」）",
                        pattern.kind.as_str()
                    ),
                });
            }
            return;
        }
        if value.kind != NodeKind::Tuple {
            // 右值不是元组字面量：形状只有运行期知道，交给解释器兜底
            return;
        }
        if pattern.children.len() != value.children.len() {
            errors.push(CheckError {
                start: pattern.start,
                end: pattern.end,
                code: CheckCode::TupleLength,
                message: format!(
                    "元组解构的元素个数不匹配：模式期望 {} 个，右值给出 {} 个（见 0004「元组」）",
                    pattern.children.len(),
                    value.children.len()
                ),
            });
            return;
        }
        for (sub_pattern, sub_value) in pattern.children.iter().zip(&value.children) {
            compare(sub_pattern, sub_value, errors);
        }
    }

    fn walk(node: &Node, errors: &mut Vec<CheckError>) {
        if node.kind == NodeKind::Decl && node.text.is_none() {
            let pattern = node.children.iter().find(|c| c.kind == NodeKind::Pattern);
            let value = node.children.iter().rev().find(|c| {
                !matches!(
                    c.kind,
                    NodeKind::Pattern
                        | NodeKind::Type
                        | NodeKind::TypeNullable
                        | NodeKind::DecoratedType
                )
            });
            match (pattern, value) {
                (Some(pattern), Some(value)) => compare(pattern, value, errors),
                (Some(pattern), None) => errors.push(CheckError {
                    start: pattern.start,
                    end: pattern.end,
                    code: CheckCode::TupleMissingValue,
                    message: "元组解构缺少初值：右边必须是元组（见 0004「元组」）".to_string(),
                }),
                _ => {}
            }
        }
        for child in &node.children {
            walk(child, errors);
        }
    }
    walk(root, &mut errors);
    errors
}

fn check_partitions(root: &Node, errors: &mut Vec<CheckError>) {
    /// depth = 从最近的分区循环体往下数**内层循环**的层数。
    /// depth == 0 表示 break 指向的正是分区循环本身（禁止）；
    /// 内层 while / for 自己接住 break，所以它里面的 break 合法。
    fn walk(node: &Node, inside: bool, depth: usize, errors: &mut Vec<CheckError>) {
        // lambda 有自己的控制流：(x) => { return x } 在段内完全合法。
        if node.kind == NodeKind::Lambda {
            return;
        }
        // 函数声明是新的控制流边界：它里面的 return 返回的是它自己。
        // （注意不能直接 return：否则整个函数体都不再被检查。）
        if node.kind == NodeKind::Fn {
            for child in &node.children {
                walk(child, false, 0, errors);
            }
            return;
        }
        if node.kind == NodeKind::For || node.kind == NodeKind::While {
            let partitions: Vec<&Node> = if node.kind == NodeKind::For {
                node.children
                    .iter()
                    .filter(|c| c.kind == NodeKind::ForClause)
                    .flat_map(|clause| clause.children.iter())
                    .filter(|c| c.kind == NodeKind::Partition)
                    .collect()
            } else {
                Vec::new()
            };
            for partition in &partitions {
                if inside {
                    errors.push(CheckError {
                        start: partition.start,
                        end: partition.end,
                        code: CheckCode::NestedPartition,
                        message: "分区循环不能嵌套（见 0031 D7.2）：并行度组合无定义，P3 再议"
                            .to_string(),
                    });
                }
                match partition.children.first() {
                    Some(count) => {
                        if let Some(value) = literal_int(count) {
                            if value < 1 {
                                errors.push(CheckError {
                                    start: count.start,
                                    end: count.end,
                                    code: CheckCode::PartitionCount,
                                    message: format!(
                                        "分区数必须 ≥ 1（见 0031 D7.1），这里是 {value}"
                                    ),
                                });
                            }
                        }
                    }
                    None => errors.push(CheckError {
                        start: partition.start,
                        end: partition.end,
                        code: CheckCode::PartitionMissingCount,
                        message: "with 之后缺少分区数".to_string(),
                    }),
                }
            }
            if partitions.len() > 1 {
                errors.push(CheckError {
                    start: partitions[1].start,
                    end: partitions[1].end,
                    code: CheckCode::PartitionDuplicateClause,
                    message: "同一个 for 头里 with N parts 只能写一次".to_string(),
                });
            }
            let is_partition_loop = !partitions.is_empty();
            let child_inside = inside || is_partition_loop;
            // 新进入分区体的那一层把 depth 归零；普通内层循环则加一层。
            let child_depth = if is_partition_loop {
                0
            } else if inside {
                depth + 1
            } else {
                0
            };
            for child in &node.children {
                walk(child, child_inside, child_depth, errors);
            }
            return;
        }
        if inside {
            if depth == 0 {
                check_partition_body_node(node, errors);
            } else {
                // 内层循环里的 return / ? 仍然是在段内提前离开外层函数
                check_partition_exit_node(node, errors);
            }
        }
        for child in &node.children {
            walk(child, inside, depth, errors);
        }
    }
    walk(root, false, 0, errors);
}

/// 段内直接（不在内层循环里）出现的非法构造（0031 D7.2）。
fn check_partition_body_node(node: &Node, errors: &mut Vec<CheckError>) {
    match node.kind {
        // break 是「带关键字文本、没有子节点」的 ExprStmt（见 parser）
        NodeKind::ExprStmt if node.text.as_deref() == Some("break") => errors.push(CheckError {
            start: node.start,
            end: node.end,
            code: CheckCode::PartitionBreak,
            message: "分区循环体内不能使用 break（见 0031 D7.2）：并行下没有确定语义；改用 continue 或提前 if"
                .to_string(),
        }),
        _ => check_partition_exit_node(node, errors),
    }
}

/// 段内任何深度都不允许提前离开函数（return / ?）。
fn check_partition_exit_node(node: &Node, errors: &mut Vec<CheckError>) {
    match node.kind {
        NodeKind::Unary if node.text.as_deref() == Some("return") => errors.push(CheckError {
            start: node.start,
            end: node.end,
            code: CheckCode::PartitionReturn,
            message: "分区循环体内不能使用 return（见 0031 D7.2）：等于提前离开一个可能正在跑别的段的任务组；要提前结束就用 continue，或用分区序号索引的容器带出结果"
                .to_string(),
        }),
        NodeKind::Postfix if node.text.as_deref() == Some("?") => errors.push(CheckError {
            start: node.start,
            end: node.end,
            code: CheckCode::PartitionQuestion,
            message: "分区循环体内不能使用 ? 传播（见 0031 D7.2）：段内没有可传播的目标；改用 switch 显式处理"
                .to_string(),
        }),
        _ => {}
    }
}

/// 同名函数的全部候选签名（按声明顺序）。
fn signatures_for(_name: &str, decls: &[FnDecl]) -> Vec<overload::Signature> {
    decls
        .iter()
        .map(|decl| {
            overload::Signature::new(
                &decl.name,
                decl.params.iter().map(OverloadType::from).collect(),
            )
        })
        .collect()
}

/// 调用点的位置实参类型（按源码顺序；具名实参也按位置取——解释器就是这么绑定的）。
fn call_arg_sig_types(call: &Node, env: &TyEnv) -> Vec<OverloadType> {
    call.children
        .iter()
        .skip(1)
        .filter(|c| c.kind == NodeKind::Param)
        .map(|arg| match arg.children.first() {
            Some(expr) => OverloadType::from(&infer_vty(expr, env)),
            None => OverloadType::Unknown,
        })
        .collect()
}

fn check_call_types(call: &Node, env: &TyEnv, errors: &mut Vec<CheckError>) {
    let Some(callee) = call.children.first() else {
        return;
    };
    if callee.kind != NodeKind::Name {
        return;
    }
    let Some(name) = callee.text.as_deref() else {
        return;
    };
    let Some(decls) = env.fns.get(&crate::overload::canonical_fn_name(name)) else {
        return;
    };

    // 重载：用 overload::resolve 统一决议。错误文案（候选签名 / 实参类型 / 第几个实参未知）
    // 由 overload 模块给出，三个执行路径看到的都是这一份。
    // TODO: 具名实参暂不做「按名字选形参」的映射，与解释器一样按位置参与决议。
    if decls.len() > 1 {
        let signatures = signatures_for(name, decls);
        let arg_types = call_arg_sig_types(call, env);
        if let Err(error) = overload::resolve(&signatures, &arg_types) {
            errors.push(CheckError {
                start: callee.start,
                end: callee.end,
                code: CheckCode::OverloadNoMatch,
                message: error.to_string(),
            });
        }
        return;
    }

    // 单条声明：沿用原来的逐参数检查（错误文案不变）
    let params = &decls[0].params;
    let args: Vec<&Node> = call
        .children
        .iter()
        .skip(1)
        .filter(|c| c.kind == NodeKind::Param)
        .collect();
    for (index, arg) in args.iter().enumerate() {
        if arg.text.is_some() {
            continue; // 具名实参本阶段不检查
        }
        let Some(expected) = params.get(index) else {
            break;
        };
        if !expected.is_known() {
            continue;
        }
        let Some(expr) = arg.children.first() else {
            continue;
        };
        let actual = loosen_integral_literal(&infer_vty(expr, env), expr);
        if !is_sub_vty(&actual, expected, env) {
            errors.push(CheckError {
                start: arg.start,
                end: arg.end,
                code: CheckCode::ArgTypeMismatch,
                message: format!(
                    "{} 的第 {} 个形参是 {}，传入的是 {}",
                    name,
                    index + 1,
                    expected.describe(),
                    actual.describe()
                ),
            });
        }
    }
}
#[cfg(test)]
mod typing_tests {
    use super::*;

    fn messages(src: &str) -> Vec<String> {
        let root = crate::parser::parse(src).root;
        let table = crate::symbols::collect(&root);
        check(&root, &table)
            .into_iter()
            .map(|e| e.message)
            .collect()
    }

    #[test]
    fn let_annotation_must_match() {
        let found = messages("let n: Integer = \"abc\"\n");
        assert!(found.iter().any(|m| m.contains("标注为 Integer")), "{found:?}");
    }

    /// 继承来的方法在**静态检查**阶段也必须认得。
    ///
    /// 这是今天最典型的「第二处实现」陷阱：`eval::find_method` 沿 `extends` 链找了，
    /// 但 `check::build_types` 另有一份成员表 —— 它把 `implements` 的接口方法与
    /// `extend` 的方法都合进了 TypeInfo，**唯独漏了 `extends`**。于是
    /// `class B extends A` 的 `b.name()` 在 check 就被判「类型 B 没有成员 name」，
    /// run 根本轮不到。内联的 `B().name()` 反而没事（那条不走这个表）。
    #[test]
    fn inherited_members_are_visible_to_the_static_check() {
        let src = "class A {\n    fn name() -> Text => \"A\"\n}\nclass B extends A {\n    fn mid() -> Text => \"B\"\n}\nlet b = B()\nprint(b.name())\nprint(b.mid())\n";
        let found = messages(src);
        assert!(found.is_empty(), "继承来的方法不该被静态检查拒绝：{found:?}");
    }

    /// 三层链 + 父类身上的 `extend` 块：静态检查同样要沿链认。
    #[test]
    fn inherited_members_include_grandparents_and_parent_extensions() {
        let src = "class A {\n    fn name() -> Text => \"A\"\n}\nextend A {\n    fn hi() -> Text => \"hi\"\n}\nclass B extends A {\n    fn mid() -> Text => \"B\"\n}\nclass C extends B {\n    fn low() -> Text => \"C\"\n}\nlet c = C()\nprint(c.name())\nprint(c.hi())\nprint(c.mid())\nprint(c.low())\n";
        let found = messages(src);
        assert!(found.is_empty(), "祖父层与父类 extend 的方法都该认得：{found:?}");
    }

    /// `super.m()` 在静态检查侧也必须走**同一条父链**，不能因为 `type_of` 认不出
    /// `super` 就静默放过。
    ///
    /// 修之前：`super.describe()` 与 `super.nope()` 在 check 都是 exit 0 ——
    /// `check_member` 里 `type_of(receiver)` 返回 `None` 就 `return`，
    /// 于是 run 报错、check 说没问题，三路不一致。
    #[test]
    fn super_resolves_on_the_parent_chain_in_the_static_check() {
        let src = "class Animal(let name: Text) {\n    fn describe() -> Text => \"I am \" + name\n}\nclass Dog(let name: Text) extends Animal(name: name) {\n    fn describe() -> Text => \"Dog: \" + super.describe()\n}\nprint(Dog(name: \"Rex\").describe())\n";
        let found = messages(src);
        assert!(found.is_empty(), "super 调用不该被静态检查拒绝：{found:?}");
    }

    /// 负向：父链上没有的成员，check 必须报错**并带类型名**（让人知道往哪找）。
    #[test]
    fn super_missing_parent_member_is_reported_with_the_type_name() {
        let src = "class A {\n    fn hi() -> Text => \"A.hi\"\n}\nclass B extends A {\n    fn call() -> Text => super.nope()\n}\nprint(B().call())\n";
        let found = messages(src);
        assert!(
            found
                .iter()
                .any(|m| m.contains("父链上没有成员 nope") && m.contains("类型 B")),
            "应当带上类型名指出父链上没有该成员：{found:?}"
        );
    }

    /// 负向：`super` 在类型体之外没有「上一层」可言，check 必须明确报错。
    #[test]
    fn super_outside_a_type_body_is_reported() {
        let src = "class A {\n    fn hi() -> Text => \"A.hi\"\n}\nprint(super.hi())\n";
        let found = messages(src);
        assert!(
            found.iter().any(|m| m.contains("super 只能在类型")),
            "类型体之外的 super 必须报错：{found:?}"
        );
    }

    /// 负向：链上没有的成员仍然必须报「没有成员」，不能因为加了链查找就一律放过。
    #[test]
    fn unknown_member_after_inheritance_still_errors() {
        let src = "class A {\n    fn name() -> Text => \"A\"\n}\nclass B extends A {\n    fn mid() -> Text => \"B\"\n}\nlet b = B()\nprint(b.nope())\n";
        let found = messages(src);
        assert!(
            found.iter().any(|m| m.contains("没有成员 nope")),
            "链上不存在的方法必须报错：{found:?}"
        );
    }

    /// 接口引用 = 实现类实例：**合法**，这正是接口的用途（原先只比字符串，误报）。
    ///
    /// 回归背景：`run` / `build` 共用 `check::check` 之后，`build` 也跑这条规则，
    /// 于是 native_parity 的 methods-globals 因「s 标注为 Showable，初值是 C」被误杀。
    #[test]
    fn interface_reference_accepts_implementing_class() {
        let src = "interface Showable {\n    fn show() -> Integer\n}\nclass C(let value: Integer) implements Showable {\n    fn show() -> Integer => value\n}\nlet s: Showable = C(value: 3)\n";
        assert!(messages(src).is_empty(), "实现类实例赋给接口引用不该报错：{:?}", messages(src));
    }

    /// 传递关系：`D extends C`、`C implements I` ⇒ `let x: I = D(...)` 合法。
    #[test]
    fn interface_reference_accepts_transitively_inheriting_class() {
        let src = "interface Shape {\n    fn name() -> Text\n}\nclass Circle(let r: Integer) implements Shape {\n    fn name() -> Text => \"circle\"\n}\nclass Colored(let r: Integer) extends Circle(r) {\n    fn name() -> Text => \"colored\"\n}\nlet s: Shape = Colored(r: 2)\n";
        assert!(messages(src).is_empty(), "传递继承到接口也不该报错：{:?}", messages(src));
    }

    /// 反方向仍要报：整数字面量不是任何接口的实现，没有声明关系就是不相容。
    #[test]
    fn interface_reference_rejects_unrelated_value() {
        let src = "interface Showable {\n    fn show() -> Integer\n}\nlet y: Showable = 123\n";
        let found = messages(src);
        assert!(found.iter().any(|m| m.contains("标注为 Showable")), "{found:?}");
    }

    /// 反方向仍要报：实现的是 A，赋给 B 用——两个接口之间没有声明关系。
    #[test]
    fn interface_reference_rejects_class_of_another_interface() {
        let src = "interface A {\n    fn fa() -> Integer\n}\ninterface B {\n    fn fb() -> Integer\n}\nclass X(let n: Integer) implements A {\n    fn fa() -> Integer => n\n}\nclass Y(let n: Integer) implements B {\n    fn fb() -> Integer => n\n}\nlet z: B = X(n: 1)\n";
        let found = messages(src);
        assert!(found.iter().any(|m| m.contains("标注为 B")), "{found:?}");
    }
    // ---- 元组类型标注（(A, B)）：parser 负责解析，这里钉「逐元素比较」----

    /// 过：元组标注 + 同形元组字面量；无标注的元组、形参 / 返回值标注都放行。
    #[test]
    fn tuple_annotation_matches_elementwise() {
        let cases = [
            "let t: (Integer, Text) = (1, \"a\")\n",
            "let t = (1, 2)\n",
            "fn f(p: (Integer, Text)) -> Integer => 0\n",
            "fn f() -> (Integer, Text) => (1, \"a\")\n",
        ];
        for src in cases {
            let found = messages(src);
            assert!(found.is_empty(), "{src:?} 不该报错：{found:?}");
        }
    }

    /// 拒：元素类型不符（两个方向都要报）。
    #[test]
    fn tuple_annotation_rejects_wrong_element_type() {
        for src in [
            "let t: (Integer, Text) = (1, 2)\n",
            "let t: (Integer, Text) = (\"a\", 1)\n",
        ] {
            let found = messages(src);
            assert!(
                found.iter().any(|m| m.contains("标注为 (Integer, Text)")),
                "{src:?} 必须报元素类型不符：{found:?}"
            );
        }
    }

    /// 拒：元数不符（元组按位置比较，元数必须相同）。
    #[test]
    fn tuple_annotation_rejects_wrong_arity() {
        let found = messages("let t: (Integer, Text) = (1, \"a\", 3)\n");
        assert!(
            found.iter().any(|m| m.contains("标注为 (Integer, Text)")),
            "元数不符必须报错：{found:?}"
        );
    }

    // ---- `Function`：函数值类型的上界（List<Function> 是「函数列表」的唯一写法）----
    //
    // 这张表是**双向**的：三条该过、三条该拒。只验「该过的过了」挡不住
    // 「Function 变成接受一切的万能类型」——那会把所有标注检查一起绕过。

    /// 过：具名函数当值赋给 `Function`。
    #[test]
    fn function_type_accepts_a_named_function_value() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nlet f: Function = add\n";
        let found = messages(src);
        assert!(found.is_empty(), "函数值赋给 Function 不该报错：{found:?}");
    }

    /// 过：`List<Function>` 是「函数列表」的唯一写法（examples/basic/12 第 26 行）。
    ///
    /// 元素是「具名函数 + lambda」的混合——正是示例里那行的形状。lambda 的形状静态
    /// 推不出来（`Vty::Unknown`，与 `closures_and_quotes_stay_unknown` 同口径），
    /// 所以列表元素类型由具名函数那条定，再按 `Function` 判相容。
    ///
    #[test]
    fn function_type_accepts_a_list_of_mixed_function_values() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nlet ops: List<Function> = [add, x => 0 - x]\n";
        let found = messages(src);
        assert!(found.is_empty(), "List<Function> 收函数值不该报错：{found:?}");
    }

    // ---- 列表元素：**有标注按标注、无标注要求一致** ----
    //
    // 下面这些是同一件事的五个位置：绑定初值 / 返回尾值 / 实参 / Result 载荷 / 嵌套列表。
    // 以前只有「元素之间必须一致」一条判据，于是两条形状不同的函数放一起就报，
    // 哪怕外面已经写了 `List<Function>`。

    /// 过：显式标注 `List<Function>`，元素是两条形状不同的具名函数。
    #[test]
    fn annotated_list_uses_the_annotation_not_element_agreement() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nfn neg(a: Integer) -> Integer => 0 - a\nlet ops: List<Function> = [add, neg]\n";
        let found = messages(src);
        assert!(found.is_empty(), "List<Function> 收两条不同形状的函数不该报错：{found:?}");
    }

    /// 拒：**无标注**时仍要求元素一致——语言没有定义「求共同上界」，
    /// 自动找 `add` 与 `neg` 的共同类型就是猜测（同一条理由也挡住 `[1, "a", true]`）。
    #[test]
    fn unannotated_list_still_requires_element_agreement() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nfn neg(a: Integer) -> Integer => 0 - a\nlet ops = [add, neg]\n";
        let found = messages(src);
        assert!(
            found.iter().any(|m| m.contains("列表元素类型不一致")),
            "无标注的 [add, neg] 仍必须拒绝：{found:?}"
        );
    }

    /// 拒：标注是 `List<Integer>`，元素之间再怎么不一致也不能放行。
    #[test]
    fn annotated_list_still_rejects_incompatible_elements() {
        let found = messages("let xs: List<Integer> = [1, \"a\"]\n");
        assert!(
            found.iter().any(|m| m.contains("列表元素与标注 Integer 不符")),
            "List<Integer> 里塞 Text 必须报错：{found:?}"
        );
    }

    /// 过：本来就该过的那条，别修坏。
    #[test]
    fn annotated_list_of_uniform_elements_still_passes() {
        assert!(messages("let xs: List<Integer> = [1, 2]\n").is_empty());
    }

    /// 拒：`List<Function>` 里塞标量——标注不是「什么都能进」的通行证。
    #[test]
    fn annotated_list_still_rejects_non_function_elements() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nlet ops: List<Function> = [add, 1]\n";
        let found = messages(src);
        assert!(
            found.iter().any(|m| m.contains("列表元素与标注 Function 不符")),
            "List<Function> 里塞整数必须报错：{found:?}"
        );
    }

    /// 过：返回标注位置（`=> [...]` 尾值）。
    #[test]
    fn return_annotation_reaches_a_list_literal() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nfn neg(a: Integer) -> Integer => 0 - a\nfn ops() -> List<Function> => [add, neg]\nprint(ops().length)\n";
        let found = messages(src);
        assert!(found.is_empty(), "-> List<Function> 的尾值列表不该报错：{found:?}");
    }

    /// 过：实参位置（形参标注 `List<Function>`）。
    #[test]
    fn parameter_annotation_reaches_a_list_argument() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nfn neg(a: Integer) -> Integer => 0 - a\nfn take(xs: List<Function>) -> Integer => xs.length\nprint(take([add, neg]))\n";
        let found = messages(src);
        assert!(found.is_empty(), "形参是 List<Function> 时实参列表不该报错：{found:?}");
    }

    /// 过：标注穿过 `Ok(...)` 抵达列表载荷（`Result<List<Function>, Text>`）。
    #[test]
    fn result_annotation_reaches_a_list_payload() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nfn neg(a: Integer) -> Integer => 0 - a\nlet r: Result<List<Function>, Text> = Ok([add, neg])\n";
        let found = messages(src);
        assert!(found.is_empty(), "Result<List<Function>, Text> 收列表载荷不该报错：{found:?}");
    }

    /// 嵌套泛型标注**能解析**（`a09e33d` 在类型上下文里拆开 `>>`）：
    /// 外层与内层标注都抵达 check，`[[1], ["a"]]` 按 `List<List<Integer>>` 逐层判。
    ///
    /// 回归背景：曾经标注在解析阶段就断了（内层收不走 `>>`），check 拿到 Unknown
    /// 一律放行，连 `let xs: List<List<Integer>> = 5` 都不报。
    #[test]
    fn nested_generic_annotation_is_enforced_across_levels() {
        let found = messages("let xs: List<List<Integer>> = [[1], [\"a\"]]\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("列表元素与标注 List<Integer> 不符"),
            "{found:?}"
        );
        // 整体比较也认得出嵌套泛型（不再退化成 Unknown 放行标量初值）
        let found = messages("let xs: List<List<Integer>> = 5\n");
        assert!(
            found.iter().any(|m| m.contains("标注为 List<List<Integer>>")),
            "{found:?}"
        );
        // 本来就该过的那条，别修坏
        assert!(messages("let xs: List<List<Integer>> = [[1], [2]]\n").is_empty());
    }

    /// 单元素列表与标注不符时只报一条：整体比较与逐元素比较不能各报一次。
    #[test]
    fn list_annotation_mismatch_is_reported_once() {
        let found = messages("let xs: List<Integer> = [\"a\"]\n");
        assert_eq!(found.len(), 1, "同一条错误只该报一次：{found:?}");
    }

    /// 过：实参位置同样认 `Function`（本条同时钉住另一条路径：形参标注 vs 传入值）。
    #[test]
    fn function_type_accepts_a_function_value_as_an_argument() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nfn pick(f: Function) -> Integer => 1\nprint(pick(f: add))\n";
        let found = messages(src);
        assert!(found.is_empty(), "函数值当实参传给 Function 形参不该报错：{found:?}");
    }

    /// 拒：标量不是函数值。这条一旦放行，`Function` 就是万能类型。
    #[test]
    fn function_type_rejects_an_integer_literal() {
        let found = messages("let n: Function = 42\n");
        assert!(
            found.iter().any(|m| m.contains("标注为 Function")),
            "整数赋给 Function 必须报错：{found:?}"
        );
    }

    /// 拒：文本不是函数值。
    #[test]
    fn function_type_rejects_text() {
        let found = messages("let s: Function = \"abc\"\n");
        assert!(
            found.iter().any(|m| m.contains("标注为 Function")),
            "文本赋给 Function 必须报错：{found:?}"
        );
    }

    /// 拒：记录（以及任何具名类型）不是函数值。
    ///
    /// 这条是「防止函数值名字变成万能类型」的关键：如果把规则写成
    /// `Named(_) -> Named("Function")`，下面这些全都会静默放行。
    #[test]
    fn function_type_rejects_a_record_value() {
        let src = "record R {\n    x: Integer\n}\nlet r: Function = R(x: 1)\n";
        let found = messages(src);
        assert!(
            found.iter().any(|m| m.contains("标注为 Function")),
            "记录赋给 Function 必须报错：{found:?}"
        );
    }

    /// 拒：列表元素也走同一条判据——`List<Function>` 里塞非函数要报。
    #[test]
    fn function_type_rejects_non_function_list_elements() {
        let found = messages("let ops: List<Function> = [1, 2]\n");
        assert!(
            found.iter().any(|m| m.contains("标注为 List<Function>")),
            "非函数进 List<Function> 必须报错：{found:?}"
        );
    }

    /// 反方向：函数值不能赋给**别的**具名类型。
    ///
    /// `Function` 只是「函数值能去哪」的一个上界，不是「具名类型都能收函数值」的通行证。
    #[test]
    fn function_value_does_not_satisfy_an_unrelated_named_type() {
        let src = "interface Showable {\n    fn show() -> Integer\n}\nfn add(a: Integer, b: Integer) -> Integer => a + b\nlet x: Showable = add\n";
        let found = messages(src);
        assert!(
            found.iter().any(|m| m.contains("标注为 Showable")),
            "函数值赋给无关的具名类型必须报错：{found:?}"
        );
        // 文本同理（非具名但同样不是函数值）
        let found = messages("fn add(a: Integer, b: Integer) -> Integer => a + b\nlet t: Text = add\n");
        assert!(
            found.iter().any(|m| m.contains("标注为 Text")),
            "函数值赋给 Text 必须报错：{found:?}"
        );
    }

    #[test]
    fn integer_flows_into_number() {
        assert!(messages("let n: Number = 1\n").is_empty());
    }

    #[test]
    fn return_annotation_must_match() {
        let found = messages("fn f(a: Integer) -> Text { a }\n");
        assert!(found.iter().any(|m| m.contains("声明的返回类型是 Text")), "{found:?}");
    }

    /// lambda 的 `-> T` 与函数返回标注走**同一条**判据：体尾值必须是它的子类型。
    ///
    /// 此前 `-> T` 被 parser 跳过，这条检查对 lambda 根本无从触发。
    #[test]
    fn lambda_return_annotation_must_match() {
        let found = messages("let g = (x: Integer) -> Text { x * 2 }\n");
        assert!(
            found.iter().any(|m| m.contains("lambda 声明的返回类型是 Text")),
            "lambda 的返回标注不符必须报错：{found:?}"
        );
        // 相符时不报（含形参类型参与推导：`x * 2` 是 Integer）。
        let found = messages("let g = (x: Integer) -> Integer { x * 2 }\n");
        assert!(found.is_empty(), "相符的 lambda 不该报错：{found:?}");
        // 可空返回标注：`null` 字面量可以给可空类型。
        let found = messages("let g = (x: Integer) -> Text? { null }\n");
        assert!(found.is_empty(), "`null` 给可空返回类型不该报错：{found:?}");
    }

    #[test]
    fn list_elements_must_agree() {
        let found = messages("let xs = [1, \"a\"]\n");
        assert!(found.iter().any(|m| m.contains("列表元素类型不一致")), "{found:?}");
    }

    #[test]
    fn argument_types_are_checked() {
        let found = messages("fn g(x: Integer) -> Integer { x }\nprint(g(\"oops\"))\n");
        assert!(found.iter().any(|m| m.contains("第 1 个形参是 Integer")), "{found:?}");
    }

    #[test]
    fn folded_function_call_is_resolved() {
        assert!(messages("fn GetName() -> Integer => 1\nprint(getName())\n").is_empty());
        assert!(messages("fn getValue() -> Integer => 2\nprint(GetValue())\n").is_empty());
    }

    #[test]
    fn folded_static_and_instance_methods_are_typed() {
        assert!(messages("print(Math.Abs(-7))\n").is_empty());
        assert!(messages("print((-7).Abs())\n").is_empty());
    }

    #[test]
    fn fields_do_not_fold() {
        let found = messages("record R {\n    Value: Integer\n}\nlet r = R(Value: 1)\nprint(r.value)\n");
        assert!(found.iter().any(|m| m.contains("没有成员 value")), "{found:?}");
    }

    #[test]
    fn overload_resolves_by_exact_argument_types() {
        let src = "fn g(x: Integer) -> Integer => x\nfn g(x: Text) -> Text => x\nprint(g(1))\nprint(g(\"a\"))\n";
        assert!(messages(src).is_empty(), "{:?}", messages(src));
    }

    #[test]
    fn overload_missing_signature_lists_candidates_and_argument_types() {
        let src = "fn g(x: Integer) -> Integer => x\nfn g(x: Text) -> Text => x\nprint(g(true))\n";
        let found = messages(src);
        let message = found
            .iter()
            .find(|m| m.contains("找不到匹配的重载"))
            .unwrap_or_else(|| panic!("{found:?}"));
        assert!(message.contains("候选签名：g(Integer)、g(Text)"), "{message}");
        assert!(message.contains("(Boolean)"), "{message}");
    }

    #[test]
    fn overload_ambiguous_signatures_are_reported() {
        // 参数类型列表完全相同 -> 既是重复定义，也是二义重载
        let src = "fn g(x: Integer) -> Integer => x\nfn g(y: Integer) -> Integer => y\nprint(g(1))\n";
        let found = messages(src);
        assert!(
            found.iter().any(|m| m.contains("二义重载")),
            "{found:?}"
        );
    }

    #[test]
    fn overload_unknown_argument_names_its_position() {
        let src =
            "fn g(x: Integer) -> Integer => x\nfn g(x: Text) -> Text => x\nprint(g([].get(0)))\n";
        let found = messages(src);
        assert!(
            found.iter().any(|m| m.contains("第 1 个实参的类型无法确定")),
            "{found:?}"
        );
    }

    #[test]
    fn unknown_types_are_never_errors() {
        // 推不出来的必须放行：宁可漏报，不可误报
        assert!(messages("let x: Integer = mystery()\nfn mystery() -> Integer => 1\n").is_empty());
        assert!(messages("let xs: List<Integer> = [1]\n").is_empty());
        // null 给非空标注是确定错了，不算"推不出来"
        assert!(!messages("let n: Integer = null\n").is_empty());
    }
    #[test]
    fn nullable_cannot_be_used_as_non_null() {
        let found = messages("let a: Integer? = null\nlet b: Integer = a\n");
        assert!(found.iter().any(|m| m.contains("初值是 Integer?")), "{found:?}");
    }

    #[test]
    fn null_fits_any_nullable() {
        assert!(messages("let a: Integer? = null\nprint(a)\n").is_empty());
    }

    #[test]
    fn coalesce_strips_nullability() {
        assert!(messages(
            "let a: Integer? = null\nlet b: Integer = a ?? 0\nprint(b)\n"
        )
        .is_empty());
    }

    #[test]
    fn not_equal_null_narrows_the_then_branch() {
        let src = "let a: Integer? = null\nif a != null { let x: Integer = a\n print(x) }\n";
        assert!(messages(src).is_empty());
    }

    #[test]
    fn equal_null_narrows_the_else_branch() {
        let src = "let a: Integer? = null\nif a == null { print(0) } else { let x: Integer = a\n print(x) }\n";
        assert!(messages(src).is_empty());
    }

    #[test]
    fn optional_chain_result_stays_nullable() {
        // a 是 Text?，a?.length 是 Integer?，直接给 Integer 是确定错了
        let found = messages(
            "let a: Text? = null\nlet n: Integer = a?.length\nprint(n)\n"
        );
        assert!(!found.is_empty(), "可空链的结果不该被当成非空");
    }


    #[test]
    fn stdlib_property_types_are_known() {
        // t.unix 的签名是 t.unix -> Integer
        let found = messages(
            "let t: DateTime = DateTime.now()\nlet u: Text = t.unix\nprint(u)\n"
        );
        assert!(found.iter().any(|m| m.contains("初值是 Integer")), "{found:?}");
    }

    #[test]
    fn stdlib_instance_method_types_are_known() {
        // t.add(...) 的签名是 t.add(d: Duration) -> DateTime
        let found = messages(
            "let t: DateTime = DateTime.now()\nlet n: Integer = t.add(Duration.of(days: 1))\nprint(n)\n"
        );
        assert!(found.iter().any(|m| m.contains("初值是 DateTime")), "{found:?}");
    }

    #[test]
    fn math_constants_are_numbers() {
        // `Math.Constants.Pi` 必须是 Number，不是 Unknown，也不是 Named
        let src = format!("{GREET_OVERLOADS}let pi = Math.Constants.Pi
greet(pi)
");
        assert_eq!(resolved_ok(&src), vec![expected_mangled(SigType::Num)]);
    }

    #[test]
    fn integer_constants_are_integers() {
        // Integer.Constants.Max / Min 必须是 Integer（不是 Unknown / Named）
        let src = format!("{GREET_OVERLOADS}let hi = Integer.Constants.Max\ngreet(hi)\n");
        assert_eq!(resolved_ok(&src), vec![expected_mangled(SigType::Int)]);
        let src = format!("{GREET_OVERLOADS}let lo = Integer.Constants.Min\ngreet(lo)\n");
        assert_eq!(resolved_ok(&src), vec![expected_mangled(SigType::Int)]);
    }

    #[test]
    fn error_message_result_is_text() {
        // e.message() 的结果是 Text：标成 Text 通过，标成 Integer 是确定错了
        let ok = "switch Math.factorial(-1) {\n    Ok(v) => print(v)\n    Err(e) => {\n        let m: Text = e.message()\n        print(m)\n    }\n}\n";
        assert!(messages(ok).is_empty(), "{:?}", messages(ok));
        let found = messages(
            "switch Math.factorial(-1) {\n    Ok(v) => print(v)\n    Err(e) => {\n        let m: Integer = e.message()\n        print(m)\n    }\n}\n",
        );
        assert!(found.iter().any(|m| m.contains("初值是 Text")), "{found:?}");
    }

    #[test]
    fn math_static_return_types_are_known() {
        let src = format!(
            "{GREET_OVERLOADS}\
             greet(Math.abs(-1))\n\
             greet(Math.abs(-1.5))\n\
             greet(Math.sign(-1))\n\
             greet(Math.floor(2.5))\n\
             greet(Math.ceil(2.5))\n\
             greet(Math.round(2.5))\n\
             greet(Math.trunc(2.5))\n\
             greet(Math.pow(2, 3))\n\
             greet(Math.gcd(4, 6))\n\
             greet(Math.lcm(4, 6))\n\
             greet(Math.isPrime(7))\n\
             greet(Math.min(1, 2))\n\
             greet(Math.min(1, 2.5))\n\
             greet(Math.max(1.5, 2))\n\
             greet(Math.clamp(5, 1, 3))\n"
        );
        assert_eq!(
            resolved_ok(&src),
            vec![
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Num),
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Num),
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Bool),
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Num),
                expected_mangled(SigType::Num),
                expected_mangled(SigType::Int),
            ]
        );
    }

    #[test]
    fn math_result_returning_calls_are_not_plain_values() {
        let found = messages("let n: Integer = Math.sqrt(4.0)\nprint(n)\n");
        assert!(
            found
                .iter()
                .any(|m| m.contains("Result<Number, MathError>")),
            "{found:?}"
        );
        let found = messages("let n: Integer = Math.isqrt(4)\nprint(n)\n");
        assert!(
            found
                .iter()
                .any(|m| m.contains("Result<Integer, MathError>")),
            "{found:?}"
        );
    }

    #[test]
    fn integer_instance_method_types_are_known() {
        let ok = "let n: Integer = -3\nlet a: Integer = n.abs()\nlet s: Integer = n.sign()\nlet g: Integer = n.gcd(6)\nlet l: Integer = n.lcm(6)\nlet p: Integer = n.pow(2)\nlet e: Boolean = n.isEven()\nprint(a)\nprint(s)\nprint(g)\nprint(l)\nprint(p)\nprint(e)\n";
        assert!(messages(ok).is_empty(), "{:?}", messages(ok));
        let found = messages("let n: Integer = 3\nlet s: Text = n.abs()\n");
        assert!(found.iter().any(|m| m.contains("初值是 Integer")), "{found:?}");
    }

    #[test]
    fn number_instance_method_types_are_known() {
        let ok = "let x: Number = 2.5\nlet a: Number = x.abs()\nlet f: Integer = x.floor()\nlet c: Integer = x.ceil()\nlet r: Integer = x.round()\nlet t: Integer = x.trunc()\nprint(a)\nprint(f)\nprint(c)\nprint(r)\nprint(t)\n";
        assert!(messages(ok).is_empty(), "{:?}", messages(ok));
        let found = messages("let x: Number = 2.5\nlet n: Integer = x.abs()\n");
        assert!(found.iter().any(|m| m.contains("初值是 Number")), "{found:?}");
    }

    #[test]
    fn new_stdlib_apis_have_return_types() {
        // DateTime.now / Duration.seconds / Log.enabled / Map.from 的返回类型都要能推出来
        let ok = "let t: DateTime = DateTime.now()\nlet d: Duration = Duration.seconds(1)\nlet e: Boolean = Log.enabled(.debug)\nlet c: Text = Time.Constants.Iso8601\nlet m: Map<Text, Integer> = { \"a\": 1 }\nlet back: Map<Text, Integer> = Map.from(m.entries())\nprint(t)\nprint(d)\nprint(e)\nprint(c)\nprint(back)\n";
        assert!(messages(ok).is_empty(), "{:?}", messages(ok));
        // Map.from 的 K / V 从实参的 List<MapEntry<K, V>> 反推
        let found = messages(
            "let m: Map<Text, Integer> = { \"a\": 1 }\nlet back = Map.from(m.entries())\nlet n: Integer = back\nprint(n)\n",
        );
        assert!(
            found.iter().any(|m| m.contains("Map<Text, Integer>")),
            "{found:?}"
        );
        // entries() 的元素类型是 List<MapEntry<...>>，不是裸 Unknown
        let ok = "let m: Map<Text, Integer> = { \"a\": 1 }\nlet es = m.entries()\nlet back: Map<Text, Integer> = Map.from(es)\nprint(back)\n";
        assert!(messages(ok).is_empty(), "{:?}", messages(ok));
        // Duration.seconds 不是 Integer
        let found = messages("let n: Integer = Duration.seconds(1)\nprint(n)\n");
        assert!(found.iter().any(|m| m.contains("初值是 Duration")), "{found:?}");
        // Log.enabled 是 Boolean（不是 None / Unknown）
        let found = messages(
            "let n = Log.enabled(.debug)\nlet bad: Integer = n\nprint(bad)\n",
        );
        assert!(
            found.iter().any(|m| m.contains("初值是 Boolean")),
            "{found:?}"
        );
    }

    #[test]
    fn result_returning_calls_are_not_plain_values() {
        // DateTime.parse 返回 Result<DateTime, TimeError>，不能直接当 DateTime 用
        let found = messages("let d: DateTime = DateTime.parse(\"2026-01-01\")\nprint(d)\n");
        assert!(
            found.iter().any(|m| m.contains("Result<DateTime, TimeError>")),
            "{found:?}"
        );
    }

    #[test]
    fn question_mark_unwraps_result() {
        let src = "let r: Result<Integer, Text> = Ok(1)\nlet n: Integer = r?\nprint(n)\n";
        assert!(messages(src).is_empty());
    }

    #[test]
    fn list_element_type_flows_through_methods() {
        // xs.sorted() 的签名是 List<T>，T 由接收者绑定为 Integer
        let found = messages("let xs: List<Integer> = [1, 2]\nlet s: List<Text> = xs.sorted()\n");
        assert!(
            found.iter().any(|m| m.contains("List<Integer>")),
            "{found:?}"
        );
    }

    #[test]
    fn map_value_type_flows_through_get() {
        let src = "let m: Map<Text, Integer> = { \"a\": 1 }\nlet v: Integer = m.get(\"a\") ?? 0\nprint(v)\n";
        assert!(messages(src).is_empty());
    }

    #[test]
    fn integral_literal_fits_an_integer_annotation() {
        assert!(messages("let n: Integer = 1e7\nprint(n)\n").is_empty());
        let found = messages("let n: Integer = 1.5\nprint(n)\n");
        assert!(found.iter().any(|m| m.contains("初值是 Number")), "{found:?}");
    }

    // ---- 无标注绑定的类型推导（见 0024）----

    use crate::overload::{SigType, Overloads};
    use crate::parser::parse;

    /// 一组按类型区分的 greet 重载：决议结果的名字直接说明实参被推成了什么。
    const GREET_OVERLOADS: &str = "\
fn greet(a: Integer) -> Text => \"int\"
fn greet(a: Number) -> Text => \"num\"
fn greet(a: Text) -> Text => \"text\"
fn greet(a: Boolean) -> Text => \"bool\"
fn greet(a: List<Integer>) -> Text => \"list\"
fn greet(a: Map<Text, Integer>) -> Text => \"map\"
fn greet(a: User) -> Text => \"user\"
fn greet(a: None) -> Text => \"none\"
";

    fn expected_mangled(ty: SigType) -> String {
        crate::overload::mangled_name("greet", &[ty])
    }

    /// 源码里每一次 greet(...) 的决议结果（含错误文案），按出现顺序。
    fn resolved_calls(src: &str) -> Vec<Result<String, String>> {
        fn gather<'a>(node: &'a Node, name: &str, out: &mut Vec<&'a Node>) {
            if node.kind == NodeKind::Call
                && node.children.first().and_then(|c| c.text.as_deref()) == Some(name)
            {
                out.push(node);
            }
            for child in &node.children {
                gather(child, name, out);
            }
        }

        let root = parse(src).root;
        let typer = CallTyper::new(&root);
        let overloads = Overloads::from_root(&root);
        let mut calls = Vec::new();
        gather(&root, "greet", &mut calls);
        calls
            .into_iter()
            .map(|call| {
                overloads
                    .resolve_call("greet", &typer.arg_types(call))
                    .map_err(|error| error.to_string())
            })
            .collect()
    }

    fn resolved_ok(src: &str) -> Vec<String> {
        resolved_calls(src)
            .into_iter()
            .map(|result| result.unwrap_or_else(|error| panic!("{error}\n{src}")))
            .collect()
    }

    #[test]
    fn unannotated_bindings_infer_literal_types() {
        // let / var / const 三种声明都要推
        let src = format!(
            "{GREET_OVERLOADS}let a = 1\nlet b = 1.5\nvar c = \"x\"\nconst d = true\ngreet(a)\ngreet(b)\ngreet(c)\ngreet(d)\n"
        );
        assert_eq!(
            resolved_ok(&src),
            vec![
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Num),
                expected_mangled(SigType::Text),
                expected_mangled(SigType::Bool),
            ]
        );
    }

    #[test]
    fn unannotated_bindings_propagate_through_chains() {
        // 顺序故意打乱：c 依赖 b，b 依赖 a，但扫描顺序不应该是决定因素
        let src = format!(
            "{GREET_OVERLOADS}let c = b\nlet b = a\nlet a = 1\ngreet(c)\ngreet(b)\ngreet(a)\n"
        );
        assert_eq!(
            resolved_ok(&src),
            vec![
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Int),
                expected_mangled(SigType::Int),
            ]
        );
    }

    #[test]
    fn unannotated_bindings_use_function_return_types() {
        let src = format!(
            "fn make() -> Integer => 1\n{GREET_OVERLOADS}let a = make()\ngreet(a)\n"
        );
        assert_eq!(resolved_ok(&src), vec![expected_mangled(SigType::Int)]);
    }

    #[test]
    fn unannotated_bindings_read_record_fields() {
        let src = format!(
            "record User {{\n    name: Text\n    age: Integer\n}}\n{GREET_OVERLOADS}let u = User(name: \"a\", age: 1)\nlet n = u.age\ngreet(u)\ngreet(n)\n"
        );
        assert_eq!(
            resolved_ok(&src),
            vec![
                expected_mangled(SigType::Named("User".into())),
                expected_mangled(SigType::Int),
            ]
        );
    }

    #[test]
    fn unannotated_bindings_infer_arithmetic_results() {
        let src = format!(
            "{GREET_OVERLOADS}let a = 1 + 2 * 3\nlet b = 1.5 + 1\ngreet(a)\ngreet(b)\n"
        );
        assert_eq!(
            resolved_ok(&src),
            vec![expected_mangled(SigType::Int), expected_mangled(SigType::Num)]
        );
    }

    #[test]
    fn unannotated_bindings_infer_comparisons() {
        let src = format!("{GREET_OVERLOADS}let b = 1 < 2\ngreet(b)\n");
        assert_eq!(resolved_ok(&src), vec![expected_mangled(SigType::Bool)]);
    }

    #[test]
    fn unannotated_bindings_infer_null() {
        let src = format!("{GREET_OVERLOADS}let n = null\ngreet(n)\n");
        assert_eq!(resolved_ok(&src), vec![expected_mangled(SigType::NoneTy)]);
    }

    #[test]
    fn unannotated_bindings_infer_list_and_map_literals() {
        let src = format!(
            "{GREET_OVERLOADS}let xs = [1, 2]\nlet m = {{ \"a\": 1 }}\ngreet(xs)\ngreet(m)\n"
        );
        assert_eq!(
            resolved_ok(&src),
            vec![
                expected_mangled(SigType::List(Box::new(SigType::Int))),
                expected_mangled(SigType::Map(
                    Box::new(SigType::Text),
                    Box::new(SigType::Int)
                )),
            ]
        );
    }

    #[test]
    fn unannotated_constructor_calls_infer_named_types() {
        let src = format!(
            "record User {{\n    name: Text\n}}\n{GREET_OVERLOADS}let u = User(name: \"a\")\ngreet(u)\n"
        );
        assert_eq!(
            resolved_ok(&src),
            vec![expected_mangled(SigType::Named("User".into()))]
        );
    }

    #[test]
    fn self_reference_stays_unknown() {
        // 推导不出来就保持 Unknown：不能报类型错误，更不能猜一个类型
        assert!(messages("let a = a\nprint(a)\n").is_empty());
        let resolved = resolved_calls(&format!("{GREET_OVERLOADS}let a = a\ngreet(a)\n"));
        assert_eq!(resolved.len(), 1);
        assert!(
            resolved[0].as_ref().unwrap_err().contains("无法确定"),
            "{resolved:?}"
        );
    }

    #[test]
    fn empty_list_stays_unknown() {
        let resolved = resolved_calls(&format!("{GREET_OVERLOADS}let xs = []\ngreet(xs)\n"));
        assert_eq!(resolved.len(), 1);
        assert!(
            resolved[0].as_ref().unwrap_err().contains("无法确定"),
            "{resolved:?}"
        );
    }

    #[test]
    fn closures_and_quotes_stay_unknown() {
        // 闭包 / quote / comptime 都推不出可参与重载决议的类型
        let resolved = resolved_calls(&format!(
            "{GREET_OVERLOADS}let f = x => x\nlet q = quote {{ 1 }}\nlet c = comptime {{ 1 }}\ngreet(f)\ngreet(q)\ngreet(c)\n"
        ));
        assert_eq!(resolved.len(), 3);
        for result in &resolved {
            assert!(
                result.as_ref().unwrap_err().contains("无法确定"),
                "{resolved:?}"
            );
        }
    }

    #[test]
    fn truly_unknown_types_still_report_unknown_argument() {
        // 回归：不是「推不出来」而是真的未知的调用，仍然照旧报第几个实参未知
        let src = format!("{GREET_OVERLOADS}let a = mystery()\ngreet(a)\n");
        let found = messages(&src);
        assert!(
            found.iter().any(|m| m.contains("第 1 个实参的类型无法确定")),
            "{found:?}"
        );
    }

    #[test]
    fn annotations_still_win_over_inference() {
        // 有标注时候选按标注走，且原有的「标注 vs 初值」检查文案不变
        let src = format!("{GREET_OVERLOADS}let a: Text = 1\ngreet(a)\n");
        let found = messages(&src);
        assert!(found.iter().any(|m| m.contains("标注为 Text，初值是 Integer")), "{found:?}");
        assert_eq!(
            resolved_ok(&format!("{GREET_OVERLOADS}let a: Integer = 1\ngreet(a)\n")),
            vec![expected_mangled(SigType::Int)]
        );
    }
}
/// 非 void 函数必须写返回类型标注（ADR 0039）——语言规则的回归。
#[cfg(test)]
mod missing_return_type_tests {
    use super::*;

    fn errors_of(src: &str) -> Vec<CheckError> {
        let root = crate::parser::parse(src).root;
        let table = crate::symbols::collect(&root);
        check(&root, &table)
    }

    fn missing(src: &str) -> Vec<String> {
        errors_of(src)
            .into_iter()
            .filter(|error| error.code == CheckCode::MissingReturnType)
            .map(|error| error.message)
            .collect()
    }

    #[test]
    fn unannotated_non_void_function_is_an_error() {
        // 语言规则：非 void 函数必须标注，否则返回类型只能按块尾猜，猜错就是静默错值。
        let errors = errors_of("fn add3(a: Integer, b: Integer) => a + b");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, CheckCode::MissingReturnType);
        assert_eq!(errors[0].code.as_str(), "E-RETURN-TYPE");
        assert!(errors[0].message.contains("add3"), "{errors:?}");
        assert!(errors[0].message.contains("-> Integer"), "{errors:?}");
        // 报错范围覆盖整条声明（不是零宽）
        assert!(errors[0].end > errors[0].start, "{errors:?}");
    }

    #[test]
    fn annotated_functions_are_fine() {
        let src = "fn add3(a: Integer, b: Integer) -> Integer => a + b\nfn log(msg: Text) -> None { print(msg) }\nprint(add3(1, 2))\n";
        assert!(errors_of(src).is_empty(), "{:?}", errors_of(src));
    }

    #[test]
    fn entry_main_needs_no_annotation() {
        // fn main() 是 void 入口：豁免（带参数的 main(x) 不是入口，不豁免）。
        assert!(missing("fn main() { print(\"hi\") }\n").is_empty());
        assert!(missing("main() {\n    print(\"hi\")\n}\n").is_empty());
        let errors = missing("fn main(x: Integer) => 1\n");
        assert_eq!(errors.len(), 1, "{errors:?}");
    }

    #[test]
    fn void_functions_need_no_annotation() {
        // 块尾只做副作用 / 声明 / 赋值 / 循环：都是 void，不该要求标注。
        for src in [
            "fn log() { print(\"x\") }\n",
            "fn nothing() {\n    var x = 1\n}\n",
            "var g = 0\nfn set() { g = 2 }\n",
            "fn loop() { for i in 0...3 { print(i) } }\n",
            "fn wait() { while false { print(1) } }\n",
            // 尾调用已判定为 void 的用户函数
            "fn b() { print(1) }\nfn a() { b() }\n",
            // lambda 里的 return 属于 lambda，不属于这个函数
            "fn f() { let g = (x) => { return x } }\n",
        ] {
            let found = missing(src);
            assert!(found.is_empty(), "{src:?} 应当豁免：{found:?}");
        }
    }

    #[test]
    fn block_tail_value_or_value_return_requires_annotation() {
        // 这些形态后端都会落成 return：块尾表达式语句、if 分支尾巴、带值 return。
        for src in [
            "fn f() {\n    1\n}\n",
            "fn pick(c: Boolean) { if c { 1 } else { 2 } }\n",
            "fn f() { return 1 }\n",
            "fn f() {\n    let x = 1\n    x\n}\n",
        ] {
            let found = missing(src);
            assert_eq!(found.len(), 1, "{src:?} 应当要求标注：{found:?}");
        }
    }

    #[test]
    fn mutual_unannotated_chain_is_not_void_and_is_reported() {
        // 互相尾调收敛到「都不是 void」：两条都要标注，别只报一条。
        let found = missing("fn a() { b() }\nfn b() { a() }\n");
        assert_eq!(found.len(), 2, "{found:?}");
    }
    // ---- if 分支的值形态（2026-12-02）----

    /// 一支值、一支语句：没有共同类型，必须报错。
    ///
    /// 以前**静默给 1**（解释器只跑 then 那支），两个后端各落一个临时量。
    /// 三路互不相同而每路都能编过——最坏的一类不一致。
    #[test]
    fn mixed_value_and_statement_branches_are_rejected() {
        for src in [
            "let x = if true then 1 else print(\"x\")\n",
            "if true then 1 else print(\"x\")\n",
            "if true then print(\"x\") else 1\n",
        ] {
            let found = errors_of(src);
            assert!(
                found.iter().any(|e| e.code == CheckCode::IfBranchMixed),
                "{src:?} 应当报混用分支：{found:?}"
            );
        }
    }

    /// 两支都是语句：整体是 Unit，不能用在值位置。
    ///
    /// 以前解释器的 `x` 是 Unit、LLVM 印 `false`、C 编译失败。
    #[test]
    fn unit_if_in_value_position_is_rejected() {
        let src = "let x = if true then print(\"a\") else print(\"b\")\n";
        let found = errors_of(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::IfBranchUnitValue),
            "{src:?} 应当报值位置用了 Unit if：{found:?}"
        );
    }

    /// 两支都是语句、且**也**是语句位置：合法，不能误报。
    #[test]
    fn unit_if_as_statement_is_fine() {
        let src = "if true then print(\"a\") else print(\"b\")\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{src:?} 是合法语句形态：{found:?}");
    }

    /// 两支都是值：合法（`Value::If` 的既有路径，不能修坏）。
    #[test]
    fn value_branches_stay_legal() {
        for src in [
            "let s = if 1 > 0 then \"big\" else \"small\"\n",
            "let plain: Integer = if true then 10 else 20\n",
            "let absent: Integer? = if false then 1 else null\n",
        ] {
            let found = errors_of(src);
            assert!(found.is_empty(), "{src:?} 是合法值分支：{found:?}");
        }
    }

    /// `return if … then -1 else 1`：一元运算符是**值**不是语句。
    ///
    /// 按 `node.kind == Unary` 一刀切会把 `-1` 判成语句、把整条 return 误报成混用。
    #[test]
    fn unary_operator_branch_is_a_value() {
        let src = "fn sign(n: Integer) -> Integer {\n    return if n < 0 then -1 else 1\n}\nprint(sign(-7))\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "一元运算符分支是值：{found:?}");
    }

    /// 无标注 void 函数作分支同样算「没有值」。
    #[test]
    fn unannotated_void_call_branch_is_rejected_with_a_value_branch() {
        let src = "fn loud() {\n    print(\"lo\")\n}\nlet x = if true then 1 else loud()\n";
        let found = errors_of(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::IfBranchMixed),
            "{src:?} 应当报混用：{found:?}"
        );
    }

    // ---- `|>` 管道（ADR 0041）----
    //
    // 合法管道不再报 E-RESERVED；RHS 不是调用目标时由共享糖化阶段报 E-PIPE-TARGET。
    // 注入后的实参错误复用既有诊断（E-ARITY / E-PARAM-NAME / 类型不匹配）。

    #[test]
    fn pipe_is_no_longer_reserved() {
        let found = errors_of("fn twice(x: Integer) -> Integer => x * 2\nprint(5 |> twice)\n");
        assert!(found.iter().all(|e| e.code != CheckCode::ReservedSyntax), "{found:?}");
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn pipe_accepts_data_first_function_and_named_arg() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nprint(5 |> add(2))\nprint(5 |> add(b: 2))\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn pipe_accepts_namespace_instance_static_and_lambda_args() {
        let cases = [
            "print([3, 1, 3, 2] |> List.distinct)\n",
            "print([1, 2] |> List.get(0))\n",
            "print([1, 2, 3] |> List.map(x => x * 2))\n",
            "let s: String = \" x \"\nprint(s |> String.trim)\n",
            "let x: Integer = -3\nprint(x |> Math.abs)\n",
            "let xs: List<Integer> = [1, 2]\nlet ys: List<Integer> = xs |> List.distinct\n",
            "fn f(a: Integer, b: Integer) -> Integer => a + b\nprint(1 |> f(2) |> f(3))\n",
        ];
        for src in &cases {
            let found = errors_of(src);
            assert!(found.is_empty(), "{src:?} 应当合法：{found:?}");
        }
    }

    #[test]
    fn pipe_rejects_non_target_rhs_with_pipe_target() {
        for src in [
            "print(1 |> 2)\n",
            "fn f(x: Integer) -> Integer => x\nfn g(x: Integer) -> Integer => x\nprint(5 |> (f or g))\n",
            "print(5 |> (x => x + 1))\n",
            "fn f(x: Integer) -> Integer => x\nprint(5 |> f + 1)\n",
            "print([1, 2] |> List.length)\n",
            "print([1, 2] |> List.nope)\n",
            "fn f(x: Integer) -> Integer => x\nprint(5 |> f?)\n",
            "let xs = [1, 2]\nprint(5 |> xs.length)\n",
        ] {
            let found = errors_of(src);
            assert!(
                found.iter().any(|e| e.code == CheckCode::PipeTarget),
                "{src:?} 必须报 E-PIPE-TARGET：{found:?}"
            );
            assert!(
                found.iter().all(|e| e.code == CheckCode::PipeTarget),
                "{src:?} 不应叠加其它错误：{found:?}"
            );
        }
    }

    #[test]
    fn pipe_reuses_arity_and_argument_diagnostics() {
        // 右侧不能接受注入的参数：既有 E-ARITY。
        let found = errors_of("fn seed() -> Integer => 1\nprint(5 |> seed)\n");
        assert!(found.iter().any(|e| e.code == CheckCode::Arity), "{found:?}");
        let found = errors_of("fn f(a: Integer) -> Integer => a\nprint(5 |> f(1))\n");
        assert!(found.iter().any(|e| e.code == CheckCode::Arity), "{found:?}");
        // 命名实参撞上注入的第一个位置实参：重复绑定，不是静默覆盖。
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nprint(5 |> add(a: 1))\n";
        let found = errors_of(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::Arity && e.message.contains("被赋值了两次")),
            "{found:?}"
        );
        // 实例方法显式实参按方法实参处理：注入的是接收者，不是第一形参。
        let found = errors_of("print([1, 2] |> List.distinct(1))\n");
        assert!(found.iter().any(|e| e.code == CheckCode::Arity), "{found:?}");
    }

    #[test]
    fn pipe_receiver_type_is_checked_by_ordinary_member_rules() {
        let found = errors_of("let x: Integer = 1\nprint(x |> List.distinct)\n");
        assert!(found.iter().any(|e| e.message.contains("类型 Integer 没有成员 distinct")), "{found:?}");
    }

    #[test]
    fn pipe_does_not_unwrap_result_or_nullable() {
        let src = "fn f(x: Integer) -> Integer => x\nlet a: Integer? = null\nprint(a |> f)\n";
        let found = errors_of(src);
        assert!(found.iter().any(|e| e.code == CheckCode::ArgTypeMismatch), "{found:?}");
        let src = "fn f(x: Integer) -> Integer => x\nfn g() -> Result<Integer, Text> => Ok(1)\nprint(g() |> f)\n";
        let found = errors_of(src);
        assert!(found.iter().any(|e| e.code == CheckCode::ArgTypeMismatch), "{found:?}");
    }

    #[test]
    fn pipe_accepts_closure_binding_and_user_type_instance_method() {
        let src = "fn twice(x: Integer) -> Integer => x * 2\nlet g = twice\nprint(5 |> g)\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{found:?}");
        let src = "class Box(let v: Integer) {\n    fn add(k: Integer) -> Integer => v + k\n}\nlet b = Box(v: 5)\nprint(b |> Box.add(2))\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn pipe_closure_binding_arity_is_checked() {
        // `let g = twice`（单形参）后写 `g(1)`：注入后是两个实参，必须报 E-ARITY。
        let src = "fn twice(x: Integer) -> Integer => x * 2\nlet g = twice\nprint(5 |> g(1))\n";
        let found = errors_of(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::Arity && e.message.contains("实参过多")),
            "{found:?}"
        );
        // 合法的闭包绑定元数仍然放行（`let add(a,b)` + `x |> add(2)`）。
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nlet g = add\nprint(5 |> g(2))\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{found:?}");
        // `var` 绑定后面被重新赋值：初值签名不再可信，元数检查必须放弃（不误杀）。
        let src = "fn twice(x: Integer) -> Integer => x * 2\nfn add(a: Integer, b: Integer) -> Integer => a + b\nvar g = twice\ng = add\nprint(5 |> g(2))\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn closure_binding_arity_respects_definition_order_and_net_constructors() {
        // 文件后部的同名 let 不能反过来把前面调用解析成闭包；
        // 内建 net 构造器优先于同名值绑定（与 eval 的 constructor_fields 同口径）。
        let src = "print(HeaderEntry(value: \"v\", name: \"n\"))\nprint(Tls(.pinned, serverName: \"x\"))\nlet Tls = (x) => x + 1\nlet HeaderEntry = (x) => x - 1\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{found:?}");
        // 较早的同名普通调用同样不被后面的同名 let 影响（旧逻辑会报闭包实参过少）。
        let src = "print(helper())\nlet helper = (x) => x + 1\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn pipe_stdlib_callback_arity_is_not_mistaken_for_a_default() {
        // `=>` 是函数类型箭头，不是默认值：`List.map` 的回调必填。
        for src in [
            "print([1, 2] |> List.map())\n",
            "print([1, 2] |> List.filter())\n",
            "print([1, 2] |> List.fold(0))\n",
        ] {
            let found = errors_of(src);
            assert!(
                found.iter().any(|e| e.code == CheckCode::Arity && e.message.contains("实参过少")),
                "{src:?} 必须报 E-ARITY：{found:?}"
            );
        }
        // 合法写法不能被误杀。
        let src = "print([1, 2] |> List.map(x => x * 2))\nprint([1, 2] |> List.fold(0, (a, x) => a + x))\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn pipe_rejects_lhs_question_and_optional_member_syntax() {
        let src = "fn f(x: Integer) -> Integer => x\nfn g() -> Integer? => 7\nprint(g()? |> f)\n";
        let found = errors_of(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::PipeTarget && e.message.contains("左侧")),
            "{found:?}"
        );
        for src in ["print(5 |> Math?.abs)\n", "print([1] |> List?.distinct)\n"] {
            let found = errors_of(src);
            assert!(
                found.iter().any(|e| e.code == CheckCode::PipeTarget && e.message.contains("可选成员")),
                "{src:?} 必须拒绝可选成员：{found:?}"
            );
        }
    }

    #[test]
    fn pipe_inside_macro_template_is_not_checked_against_macro_parameters() {
        // 宏模板里的 `e` 是占位符：提前糖化成 `e.distinct()` 会被成员检查当成普通变量。
        let src = "macro distinctit(e) {\n    e |> List.distinct\n}\nprint($$distinctit([1, 2, 2])$$)\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{found:?}");
        let src = "class Box(let v: Integer) {\n    fn add(k: Integer) -> Integer => v + k\n}\nmacro boxadd(e) {\n    e |> Box.add(2)\n}\nprint($$boxadd(Box(v: 5))$$)\n";
        let found = errors_of(src);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn reserved_view_is_rejected_not_ignored() {
        let src = "view ReportPage(report: Integer) {\n    heading \"hi\"\n}\nprint(\"ok\")\n";
        let found = errors_of(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::ReservedSyntax),
            "view 不得静默跳过，必须报 E-RESERVED：{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|e| e.message.contains("保留语法") && e.message.contains("view")),
            "view 的文案必须说明是保留语法：{found:?}"
        );
    }

}
