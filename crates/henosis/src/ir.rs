//! 中间表示（见 docs/decisions/0033-ir.md）。
//!
//! 本模块**只定义数据**，不含任何下降或生成逻辑（`lower.rs` 是下一步）。
//!
//! 分两层：
//!
//! - [`Hir`]：对 AST 的**类型化视图**，不复制 AST。诊断 / hover / Lint 需要源码形状时用它，
//!   所以 `then` / `when` / `switch` / 分区这些语言构造在这里**保持原样**。
//!   （0033 D1 允许：「若 P1 结束时证明 HIR 只是 AST 的薄包装，允许把 HIR 降级为对 AST 的类型化视图」。）
//! - [`Mir`]：**三个后端共读的语义层**。变量槽显式化、Value / Place 分离、控制流规范化、
//!   `when` 已转 `if`、`then` 已展开成临时绑定、分区已转两重循环。
//!
//! 两条硬性约束（0033 §6）：**不做优化**（无常量折叠 / 死代码消除 / SSA / φ），
//! **不出现后端具体类型**（没有 hi_val / hi_ilist / i64 / double / i8*）。

use crate::lexer::Token;
use crate::overload::SigType;
use crate::parser::{Node, NodeKind};

/// 源码字节区间，与 [`Node::start`] / [`Node::end`] 同口径。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

/// 每个 IR 节点都带溯源。
///
/// 宏在 AST 层就已展开（`meta.rs`），展开后的节点位置指向**宏体**而不是调用点；
/// 要报出用户能理解的错误，就得在下降时把调用点的 span 带进来。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Origin {
    /// 这段 IR 最终对应源码的哪里。
    pub span: Span,
    /// 是否来自宏展开（诊断措辞要据此调整：不能说「你写的这行」）。
    pub from_macro: bool,
}

impl Origin {
    pub fn new(span: Span) -> Self {
        Self { span, from_macro: false }
    }

    pub fn from_node(node: &Node) -> Self {
        Self { span: Span::new(node.start, node.end), from_macro: false }
    }
}

/// MIR 里的变量槽句柄。
///
/// 用整数而不是名字：作用域、遮蔽、循环绑定在下降时已消解，
/// 生成阶段拿到的每个槽都是**全局唯一**的，不需要再查名字表。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SymbolId(pub u32);

/// 闭包句柄（`ClosureId` 索引到 [`Mir::closures`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClosureId(pub u32);

/// 一个槽的**类型声明来源**（见 [`Mir::each_declared_slot`]）。
///
/// 槽的类型事实有四个来源，而下游各表过去只按其中一个来源建——今天已经出现
/// 五次同形缺陷（`slot_types` 漏形参 / `fill_slot_types` 只扫第 0 层 /
/// `mir.globals` 补查 / `coerce_to_ctype` 判据 / `map_values` 漏形参）。
/// 把来源做成一等值，调用方才可能「要么全收、要么显式筛」，而不是靠记得。
///
/// 注意：`Stmt::Decl`（局部声明）**不是**这里的变体。它的结果已经落在
/// [`Mir::slot_types`] 上，而那张表是**推断结果**、不是声明事实；把它也塞进
/// 迭代器只会让「已推断」这个信号变假（`fill_slot_types` 正是它的建造者）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SlotSource {
    /// 顶层 `let`：类型在 [`GlobalVar::ty`] 上。
    Global,
    /// 函数形参：类型在 [`Function::params`] 上。
    FunctionParam,
    /// 方法形参（类方法 / 记录 extend / 接口默认方法）：[`MethodDef::params`]。
    MethodParam,
    /// 闭包形参：类型在 [`Closure::params`] 上。
    ClosureParam,
}

impl SlotSource {
    /// 是不是「形参」这一类（函数 / 方法 / 闭包）。
    ///
    /// 只想要形参的表用它筛；只想要顶层声明的表取反。有了这个方法，
    /// 「这张表该收哪几个来源」就是调用点上一行可读的判据，
    /// 而不是散在三个 `for` 循环里靠注释提醒。
    pub fn is_param(self) -> bool {
        matches!(
            self,
            SlotSource::FunctionParam | SlotSource::MethodParam | SlotSource::ClosureParam
        )
    }
}

/// IR 的类型。
///
/// **直接复用 `overload::SigType`**，不新造第三套：`check.rs` 的 `Vty` 负责「表达式 → 类型」，
/// `SigType` 负责「类型 → 决议与命名」，两者的变体已覆盖语言的全部类型形态
/// （`Int` / `Num` / `Text` / `Bool` / `NoneTy` / `List` / `Map` / `Nullable` / `Result` / `Named` / `Unknown`）。
/// 再加一套只会让三处类型判断继续漂移。
pub type Ty = SigType;

/// 一个闭包的形状：形参 + 函数体 + 捕获的槽。
///
/// `captured` 是**按值捕获**的槽列表（0023 的捕获是快照语义，见 0031 §3）。
#[derive(Debug, Clone, PartialEq)]
pub struct Closure {
    /// 形参：(槽, 名字, 类型)。
    ///
    /// 必须带槽 id——闭包体里读形参用的是 `Load(Place::Slot(id))`。
    /// 原来只有 (名字, 类型)，生成阶段就只能按顺序猜哪个 Slot 对应哪个形参。
    /// 形状与 [`Function::params`] 对齐。
    pub params: Vec<(SymbolId, String, Ty)>,
    pub ret: Ty,
    pub body: Block,
    pub captured: Vec<SymbolId>,
    pub origin: Origin,
}
/// 可寻址的位置（0033 D3）。
///
/// 语言有真地址语义：`swap(x, y) by ref` 传地址、`xs[i] = v` 是下标写、`Cell.advance` 改外部可见状态。
/// 把「位置」与「值」分开，生成阶段不需要再反推「这个表达式是不是地址」。
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// 一个变量槽。
    Slot(SymbolId),
    /// 容器下标：`xs[i]`。
    Index(Box<Place>, Box<Value>),
    /// 记录 / 类字段：`p.x`。
    Field(Box<Place>, String),
    /// `by ref` 形参的裸指针解引用。P1 只在下降 by ref 形参时产生。
    Deref(Box<Value>),
}

/// 右值。
///
/// 覆盖 0033 §1.6 的「表达式与字面量」18 种。对应关系写在每个变体上。
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `Literal`：整数、浮点、字符串、`true` / `false` / `null`。
    Literal(Literal),
    /// `Name` / `DotName`：读一个槽（或对闭包槽的间接读）。
    Load(Place),
    /// `self`：方法体里的**当前实例**。
    ///
    /// 语言一直有隐式 `this`（0006）：方法体里的裸字段名 `name` 由下降阶段
    /// 绑定成字段槽，生成阶段再落成 `self.name`。所以 `self` 以前没有任何
    /// **值位置**的载体——直到 `super.m()` 需要把「同一个实例」交给祖先那
    /// 一份方法（解释器 `call_super` 交的是 `method_receiver` 里的同一份字段）。
    ///
    /// 与 `Load(Place::Slot(…))` 分开的两个理由：
    /// - `self` 不占槽。继承方法按子类重发时，方法体里的字段引用来自**祖先**、
    ///   形参槽也是祖先那一份，没有哪个槽装得下子类实例；
    /// - 两个后端的 self 本来就不是槽：C 是形参 `hi_cls_Dog self`，LLVM 是
    ///   `%self`（`emit_method` 里先 store 进一个隐藏 alloca）。给它一个专门的
    ///   值形态，后端直接取那个既有表示，不必再发明「self 的槽号」。
    ///
    /// `self` 本身不是字段、不是变量：`lower` 只在方法体里认它，方法体之外写
    /// `self` 与写 `this` 一样落到「未定义的变量」。
    SelfValue,
    /// `Member`：读字段；`Call` 的接收者求值一次后存槽，见 [`Value::Call`]。
    Field(Place),
    /// `Call`：函数调用、方法调用、内建调用。`recv` 已求值成 Place（若有接收者）。
    ///
    /// 方法接收者只求值一次（避免 `get-primes(n).take(count)` 把 sieve 跑两遍）。
    Call {
        callee: Callee,
        recv: Option<Box<V>>,
        args: Vec<Arg>,
        origin: Origin,
    },
    /// `Index` 读：`xs[i]`。
    Index(Place),
    /// `Binary`：算术、比较、逻辑、`then`（下降后已只剩普通二元）。
    Binary {
        op: BinOp,
        left: Box<Value>,
        right: Box<Value>,
        origin: Origin,
    },
    /// `Unary`：`not`、`-`、`+`。
    Unary {
        op: UnOp,
        operand: Box<Value>,
        origin: Origin,
    },
    /// `List` / `ListFill` / `Hole`：列表构造。
    List {
        items: ListInit,
        origin: Origin,
    },
    /// `Map`：映射字面量。
    Map {
        entries: Vec<(Value, Value)>,
        origin: Origin,
    },
    /// union 变体值（`Attack` / `Defend`）：C 里是一个枚举常量。
    ///
    /// 与 `Literal::Text` 区分开：后者在 C 里是字符串字面量，而变体是
    /// `enum { Attack = 0, ... }` 的成员——两者生成形态完全不同，用同一个变体承载
    /// 会让生成侧必须反查「这个名字是不是变体」。
    VariantValue(String),
    /// `Tuple`：元组构造。
    Tuple {
        items: Vec<Value>,
        origin: Origin,
    },
    /// `Lambda`：闭包构造（体在 [`Mir::closures`] 里）。
    Closure {
        id: ClosureId,
        captured: Vec<SymbolId>,
        origin: Origin,
    },
    /// `IfExpr`：表达式 if（两条分支都是值）。
    If {
        cond: Box<Value>,
        then_value: Box<Value>,
        else_value: Box<Value>,
        origin: Origin,
    },
    /// `SwitchExpr`：模式匹配表达式。
    Match {
        scrutinee: Box<Value>,
        arms: Vec<MatchArm>,
        origin: Origin,
    },
    /// `Quote`：语法片段（`meta.rs` 在 AST 层已展开，这里只留常量文本）。
    Quote {
        text: String,
        origin: Origin,
    },
    /// 字符串插值：已降成「多次求值 + 拼接」。
    Interpolate {
        parts: Vec<InterpPart>,
        origin: Origin,
    },
    /// `comptime { ... }`：**同一次运行内只求值一次并缓存**（0026）。
    ///
    /// 与 [`Value::Sequence`] 的区别正是这一点：Sequence 每次都求值，
    /// Comptime 只在首次求值，之后复用缓存值。缓存键是 `cache_id`——
    /// 下降阶段为每个 comptime **节点**分配一个稳定 id，两个后端据此生成静态槽。
    ///
    /// 若把 comptime 当普通块下降（不加这个变体），有副作用的块会被重复执行，
    /// 那是**静默的语义错误**——所以它的存在是必要的，不是「多一层封装」。
    Comptime {
        /// 稳定的缓存键：同一个 comptime 节点每次下降都得到同一个 id。
        cache_id: u32,
        /// 块内语句（每次只在首次执行）。
        prelude: Vec<Stmt>,
        /// 块的尾值（首次求值后缓存）。
        value: Box<Value>,
        origin: Origin,
    },
    /// 「前置语句 + 最终值」：表达式位置需要插入语句时的载体。
    ///
    /// 主要用于 `then` 的展开（0033 D6）：`A then B` 的值来自左侧、副作用来自右侧，
    /// 展开后是「把 A 存进临时槽 → 跑 B → 取那个槽」，前半截是语句、后半截是值。
    ///
    /// 有了它，后端不需要为「表达式里的副作用」另设一套机制——
    /// 只要按顺序先发 `prelude` 里的语句、再求值 `value` 即可。
    Sequence {
        prelude: Vec<Stmt>,
        value: Box<Value>,
        origin: Origin,
    },
    /// `Assign`：赋值表达式（`x = v`、`xs[i] = v`），值是**赋进去的值**。
    ///
    /// 它是**表达式**，不是语句：可以出现在任意值位置（分支尾值、实参、链式
    /// `p = q = 3`）。语义凭证是解释器的 `assignment_as_tail_expression_returns_value`
    /// （`eval.rs`）——`if x == 1 then 100 else x = 200` 的值是 100，而
    /// `if x == 2 then 100 else x = 200` 的值是 200。
    ///
    /// **不要**折成「赋值语句 + 读回临时槽」：那会丢掉「表达式位置」这个约束——
    /// 求值顺序（目标与右值谁先）与「能否直接作实参」都会变。
    ///
    /// 语句位置仍用 [`Stmt::Assign`]（不产生临时量，产物形状也更贴近旧路径）；
    /// 两者的区别只在「值是否被使用」，不是两套语义。
    Assign {
        target: Place,
        value: Box<Value>,
        origin: Origin,
    },
}

/// 一个已求值的接收者：避免方法调用把接收者求值两次。
///
/// 只存**槽**而不是任意表达式，是因为 MIR 里所有有副作用的中间结果都先落槽
/// （与 `then` 展开同一条规则），这样后端不需要「表达式结果缓存」这套东西。
pub type V = Value;

/// 字面量。数字保留原文，让后端各自决定格式（0033 §4.1 点名浮点文本是最容易翻车的一项）。
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Int(i128),
    /// 浮点保留**原文**：`1.0` / `1e0` / `0.1` 的格式由后端决定，IR 不归一化。
    Float(String),
    Text(String),
    /// 字节串字面量（ADR 0044 D2）：解码后的字节，不是源码原文。
    ///
    /// 解码只发生在 `lower`（唯一一份 `lexer::decode_bytes_literal`），所以两个后端
    /// 拿到的字节逐字节相同——它们的差别只在「静态数据怎么发」，不在「值是什么」。
    Bytes(Vec<u8>),
    Bool(bool),
    Null,
}

/// 段修饰符（0038）的一次**写入操作**。
///
/// `Vec` 的顺序就是源码里的书写顺序，所以修饰符可以重复、可以任意排列：
/// 后者按顺序覆盖前者，无需归一化（ADR 0038 第二节 / 第七节）。
#[derive(Debug, Clone, PartialEq)]
pub enum ListSegment {
    /// `filled with v`：索引 `0..n` **全填** `v`。
    ///
    /// 顺序模型下它执行时不知道自己后面还有没有 `started` / `ended`，
    /// 所以只能有一个不依赖上下文的含义——全填（不是「填中间区段」）。
    Fill(Value),
    /// `started with [xs]`：从索引 0 起依次写入 `xs`。
    Started(Vec<Value>),
    /// `ended with [xs]`：从索引 n-1 向前依次写入 `xs`（保持 `xs` 的顺序）。
    Ended(Vec<Value>),
}

/// 列表的初始化形态（对应 `List` / `ListFill` / `Hole` 三种 AST 节点）。
#[derive(Debug, Clone, PartialEq)]
pub enum ListInit {
    /// `[a, b, c]`
    Items(Vec<Value>),
    /// `[ ... n ]`：长度 n 的零值列表。
    Sized(Box<Value>),
    /// `[ ... n ] filled with v`：长度 n、每槽 v。
    Filled { len: Box<Value>, value: Box<Value> },
    /// `[ ... n ] started with xs / filled with v / ended with ys`：段修饰符（0038）。
    ///
    /// 求值模型是**一串写入操作**：先建长度 n 的全零列表，再按 `ops` 的顺序依次写入，
    /// **后写覆盖先写**。`ops` 的顺序就是源码里的书写顺序——所以修饰符可以重复、
    /// 可以任意排列，不需要归一化或优先级逻辑（ADR 0038 第二节 / 第七节）。
    ///
    /// | 一次操作 | 写入 |
    /// |---|---|
    /// | [`ListSegment::Fill`] | 索引 `0..n` 全部写 `v`（永远不越界） |
    /// | [`ListSegment::Started`] | 从索引 0 起依次写 |
    /// | [`ListSegment::Ended`] | 从索引 n-1 向前依次写（保持列表顺序） |
    ///
    /// 为什么不能由 `lower` 展开成 [`Items`]：`n` 允许运行期值（实测
    /// `let n = 4; [ ... n ] filled with 0` 三路都成立），元素个数到运行期才知道。
    /// 越界检查因此落在**运行期**，判据是「**这一次写入**是否超过容量」——
    /// 两次写入各占一部分、加起来超过容量并**不是**错误（后写只是为了覆盖先写）。
    /// 两个后端生成检查代码并带源码行号。
    Segmented {
        len: Box<Value>,
        ops: Vec<ListSegment>,
    },
    /// `[ , , ]`：空槽列表，按元素类型的零值填（0031 P1 顺带修的那处）。
    Holes(Vec<Option<Value>>),
}

/// 二元运算符。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add, Sub, Mul, Div, Mod,
    Eq, Ne, Lt, Le, Gt, Ge,
    And, Or,
    /// `is not`：可空判定（两词搭配，见 `lsp.rs` 的 MULTIWORD_HOVER）。
    IsNot,
    /// `a...b`：闭区间（`0028` 的区间运算符）。
    Range,
    /// `a..b`：半开区间。
    RangeExclusive,
    /// `a ?? b`：空值合并，保持短路（`0028` 求值顺序表最后一行）。
    Coalesce,
    /// `a ** b`：幂运算。
    ///
    /// C 里落成 `((hi_int)pow((double)a, (double)b))`——走 libm 而不是循环。
    /// 结果恒为整数（与旧路径同口径）。
    Pow,
}

/// 一元运算符。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Not, Neg, Pos,
}
/// 被调用者。
#[derive(Debug, Clone, PartialEq)]
pub enum Callee {
    /// 用户函数（按名字；重载在下降时已决议到具体签名）。
    Function { name: String, sig: Option<Vec<Ty>> },
    /// 记录 / 类 / 接口的构造器：`P(x: 1)`。
    Construct(String),
    /// 方法：`recv.method(args)`。
    Method(String),
    /// 内建 / 标准库成员（`Math.abs`、`Text.format`、`Time.Constants.Iso8601` …）。
    Builtin { owner: String, name: String },
    /// 调用一个绑定了闭包的变量（`let add = (a, b) => ...` 之后 `add(2, 3)`）。
    ///
    /// 不能复用 `Function { name }`：那个名字在函数表里查不到，
    /// 而这里要的是「取某个槽里存的闭包 id」。两者在生成阶段的行为完全不同。
    ///
    /// **槽必须跟着一起来了**（F-3 闭包别名）：`let g = f` 是**值拷贝**，`g` 有
    /// 自己的槽；`f` 之后可以被重新赋值成另一个闭包甚至非闭包（2026-11-28 用
    /// 解释器实测：`g` 保持赋值那一刻的闭包值，不跟着 `f` 变）。调用点只带 id
    /// 的话，生成侧只能自己扫一张「id → 槽」的表，而一个 id 只对应一个槽——
    /// 别名与原始绑定分不开，`g(1)` 会去读 `f` 的槽，读到重新赋值后的东西。
    Closure {
        /// 下降期按名字决议到的闭包字面量（决定形状：返回类型 / 形参个数 / 环境布局）。
        id: crate::ir::ClosureId,
        /// 调用点那**一个**槽：闭包值就存在这里（字面量初值槽，或别名的槽）。
        slot: crate::ir::SymbolId,
    },
}

/// 一个实参，带 `by ref` / `by value` 的传参方式（0004 的两词搭配）。
#[derive(Debug, Clone, PartialEq)]
pub struct Arg {
    pub value: Value,
    pub mode: ArgMode,
    pub origin: Origin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgMode {
    Value,
    Ref,
}

/// 字符串插值的一段。
#[derive(Debug, Clone, PartialEq)]
pub enum InterpPart {
    Text(String),
    Value(Value),
}

/// `switch` / `switch` 表达式的一个分支。
#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub body: MatchBody,
    pub origin: Origin,
}

/// 分支体：语句块（`switch` 语句）或值（`switch` 表达式）。
#[derive(Debug, Clone, PartialEq)]
pub enum MatchBody {
    Block(Block),
    Value(Value),
}

/// 模式。
///
/// 三种「比常量」的模式在**源码里就有语法差异**，MIR 必须把它们分开——
/// 它们的比较对象不同，混成一个变体会让后端只能靠文本形状猜：
///
/// | 写法 | 变体 | 比什么 |
/// |---|---|---|
/// | `0` / `1.5` / `"x"` / `true` | [`Pattern::Literal`] | 字面量值 |
/// | `.get` / `.post` | [`Pattern::Constant`] | 文本内容（解释器的 `Value::Str`） |
/// | `Attack` / `JsonNull` / `Ok` | [`Pattern::Variant`] | 变体（解释器的 `Value::Variant`） |
///
/// 绑定只有 `Name` 与 `_`（`Wildcard`）两种。
#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    /// 字面量模式：`0` / `1.5` / `"x"` / `true`（**源码原文**，含引号）。
    ///
    /// 原文交给 `ir_to_c::classify_pattern_text` 分类（两个后端共用的唯一判决点）。
    /// 单独一个变体而不是塞进 `Constant`：文本字面量比较的是**值**，裸名字比较的是
    /// **变体**，`switch "Attack" { Attack => … }` 里那个裸名字不该命中文本。
    Literal(String),
    /// 常量成员模式：`.get` / `.post`。
    ///
    /// 比的是 `Value::Str(名字)`（解释器 `NodeKind::DotName` 分支），所以它在
    /// 文本主语上按**内容**比较；在标量主语上恒不命中。
    Constant(String),
    /// 绑定：把整个被匹配值绑到槽。
    Bind(SymbolId, String),
    /// 通配 `_`：不绑定。
    Wildcard,
    /// 元组模式：`(a, b) =>`（0004 的 `switch` 元组分支，属 SYN-15 的开放项）。
    Tuple(Vec<Pattern>),
    /// 变体模式：`Attack`（裸名字、无载荷）/ `Ok(v)` / `Err(e)` / `JsonObject(fields)`。
    ///
    /// `name` 是变体名（union 成员 / Json 构造器 / `Ok` / `Err`），
    /// `payload` 是载荷绑定（裸名字模式为 `None`）。
    /// 单独一个变体而不是复用 `Bind`：前者能区分「匹配 Ok」与「匹配 Err」，
    /// 后者只表达「绑到一个名字」，生成侧无从判断该比较什么。
    ///
    /// 空载荷的形态必须与 [`Pattern::Constant`] 分开：`switch "Attack" { Attack => … }`
    /// 在解释器里比的是 `Value::Variant("Attack") != Value::Str("Attack")`，
    /// **不命中**；两者同形时 C / LLVM 会拿 `strcmp` 比出命中（静默错分支）。
    Variant {
        name: String,
        payload: Option<(SymbolId, String)>,
    },
}

/// 语句块：语句序列 + 尾表达式。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// 块尾表达式（无尾表达式时为 None，此时块的值是 `None`）。
    pub tail: Option<Value>,
}
/// 语句。
#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    /// `let` / `var` / `const`：声明一个槽（`mutable` 区分 `var`）。
    Decl {
        slot: SymbolId,
        name: String,
        ty: Ty,
        mutable: bool,
        init: Option<Value>,
        origin: Origin,
    },
    /// 赋值：`x = v`、`x += v`、`xs[i] = v`、`p.x = v`。
    ///
    /// 目标是 [`Place`]（0033 D3）：下标写与字段写都落在这里，
    /// 生成阶段不需要再区分「这是赋值还是声明」。
    Assign {
        target: Place,
        /// 复合赋值（`+=` 等）在下降时已展开成「读 + 算 + 写」，所以这里恒为 None；
        /// 保留字段是为了让下降侧能显式表达它而不必在 MIR 里造临时槽。
        op: Option<BinOp>,
        value: Value,
        origin: Origin,
    },
    /// 表达式语句：值被丢弃。
    Expr(Value),
    /// `if`（语句形态）。
    If {
        cond: Value,
        then_block: Block,
        else_block: Option<Block>,
        origin: Origin,
    },
    /// `while`。
    While {
        cond: Value,
        body: Block,
        origin: Origin,
    },
    /// `for`（普通迭代）。
    For {
        /// 迭代绑定：`for i, x in …`（`i` 可缺省）。
        index_slot: Option<(SymbolId, String)>,
        item_slot: (SymbolId, String),
        iterable: Value,
        body: Block,
        origin: Origin,
    },
    /// `for … with N parts` —— **两重循环 + 段号绑定**（0031 P1 的语义）。
    ///
    /// 语义已由 0031 钉死，MIR 必须与之一致，不能选「更优雅」的形状
    /// （0033 §5-3：若先物化每段的下标列表，P2 的 diff 会在分区程序上炸，
    /// 而炸出来的错误看起来像语义问题）。
    ///
    /// 段长公式：`len / N + (p < len % N ? 1 : 0)`，余数归靠前的段。
    Partition {
        /// 段号绑定（`i`），取值 `0..N`。
        part_slot: (SymbolId, String),
        /// 元素绑定（`x`）。单绑定形式 `for x in … with N parts` 时只有它。
        item_slot: (SymbolId, String),
        iterable: Value,
        parts: Value,
        /// `timeout: <Duration>`：整个循环的**总预算**（0031 D6，与 0030 D7 的 fetch
        /// 同口径，不拆阶段）。`None` = 不设预算，行为与 P2 第 4 步**逐字节一致**。
        ///
        /// 只有解释器落地；两个原生后端在 `Some(..)` 时**明确拒绝**（0031:350 的
        /// 三路分级把「循环级 timeout」标成级别 B：解释器 ✅ / C ❌ / LLVM ❌）。
        timeout: Option<Value>,
        body: Block,
        origin: Origin,
    },
    /// `switch`（语句形态）。
    Switch {
        scrutinee: Value,
        arms: Vec<MatchArm>,
        /// 无匹配时的行为：语句形态为「什么都不做」，表达式形态必须报错。
        origin: Origin,
    },
    /// 嵌套块。
    Block(Block),
    /// `return`。
    Return { value: Option<Value>, origin: Origin },
    /// `expr?` 的传播：**若这个 Result 是 Err 就返回它**，否则什么也不做。
    ///
    /// 不能拆成 `Return`（那是无条件返回），也不能只靠 `If`（IR 的 If 需要布尔条件，
    /// 而这里判的是 `is_err` 字段）。这个语句是 `?` 的唯一载体，
    /// 生成侧展开成 `if (t.is_err) return t;`——与旧路径逐字一致。
    PropagateIfErr { result: Place, origin: Origin },
    /// `break`（分区循环体内是编译期错误，见 0031 D7.2）。
    Break { origin: Origin },
    /// `continue`。
    Continue { origin: Origin },
}
/// 一个字段：记录 / 类 / 接口的成员。
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDecl {
    pub name: String,
    pub ty: Ty,
    /// 是否 `var`（可变字段）；记录默认不可变。
    pub mutable: bool,
    pub origin: Origin,
}

/// 一条函数在链接期 C ABI 里的角色（ADR 0043 D1）。
///
/// 只携带**方向**：具体 C 形状（`hn_v1_` 符号、`hn_val` 映射、版本号）在
/// [`abi`] 里，两个原生后端必须用同一份。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiRole {
    /// `extern fn`：宿主提供实现，产物里只是外部声明（C 的 `extern` / LLVM 的 `declare`）。
    Extern,
    /// `export fn`：本模块实现，产物额外导出 `hn_v1_<名字>` 包装。
    Export,
}

/// 一个函数。
#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub name: String,
    pub params: Vec<(SymbolId, String, Ty)>
    ,
    pub ret: Ty,
    pub body: Block,
    /// 形参是 `by ref` 的（真地址语义，见 0004 与 0033 D3）。
    pub by_ref_params: Vec<usize>,
    /// 边界角色（ADR 0043）：`None` 是普通函数。
    ///
    /// `extern` 的函数体恒为空——实现由宿主提供；调用点照常按 `Callee::Function`
    /// 解析，生成侧据这个字段决定「发定义」还是「发声明」。
    pub ffi: Option<FfiRole>,
    /// 边界符号的**源码名**（ADR 0043 D2：extern 用源码里的原名、export 用 `hn_v1_<原名>`）。
    ///
    /// 为什么不能直接用 `name`：`lower::encode_mir_names` 会把用户标识符编码一次
    /// （`host_add` → `host__add`），那一份是**产物内部**符号。宿主侧的符号必须与
    /// 用户源码里写的名字一致，否则 `--link` 的宿主实现按源码名写就成了「未定义符号」。
    /// 于是边界角色另存一份未编码的名字；非边界函数恒为 `None`。
    pub ffi_symbol: Option<String>,
    pub origin: Origin,
}

/// 一个具名类型的布局（记录 / 类 / 接口共用）。
#[derive(Debug, Clone, PartialEq)]
pub struct TypeLayout {
    pub name: String,
    pub fields: Vec<FieldDecl>,
    /// 实现的接口名（`implements`）。
    pub interfaces: Vec<String>,
    /// 类的**父类名**（`class Dog extends Animal` 里的 `Animal`）。
    ///
    /// 只对 `is_class` 有意义；记录 / 接口的这个字段恒为 `None`。
    /// **不是** `extend` 块的目标——`extend X { … }` 那样写作用在已有类型上，
    /// 由下降阶段并进那个类型自己的 `methods`，不经过这个字段。
    /// 由 `lower.rs` 从 `NodeKind::Extends` 填（单继承，只取第一个类型名）。
    pub extends: Option<String>,
    /// 是否是类（有 `let` 构造字段与可变状态）。
    pub is_class: bool,
    /// 是否是接口声明。
    ///
    /// 单独一个标志，不靠「interfaces 为空 + 有方法」之类组合去猜：
    /// `interface Shape { fn describe() -> String }` 与
    /// `record User { ... }` + extend 在字段上完全同形，
    /// 生成阶段（为接口发 typedef 还是跳过）必须能区分。
    pub is_interface: bool,
    /// 方法表：类 / 记录 extend / 接口默认方法都落在这里。
    ///
    /// 之前 `TypeLayout` 只有字段没有方法——`class Circle { fn area() ... }` 的方法体
    /// 在下降时被整个跳过，生成阶段无从发射。
    pub methods: Vec<MethodDef>,
    pub origin: Origin,
}

/// 一个类型上的方法定义。
#[derive(Debug, Clone, PartialEq)]
pub struct MethodDef {
    pub name: String,
    /// 形参（不含 `self`）。
    pub params: Vec<(SymbolId, String, Ty)>,
    pub ret: Ty,
    /// 方法体。`self` 不占槽：生成时按字段名从 self 上取。
    pub body: Block,
    /// 方法体里引用到的父级字段：(槽, 字段名)。
    ///
    /// 带槽 id 是必须的——方法体里读字段用的是 `Load(Place::Slot(id))`，
    /// 生成阶段要把这些槽落成 `self.<字段>`，只给名字找不到对应槽。
    pub field_refs: Vec<(SymbolId, String)>,
    /// 这一份方法是不是为 `super.<名>()` **物化**出来的父类版本。
    ///
    /// - `None`：普通方法（自己写的 / 接口默认实现 / 继承重发），符号名不变；
    /// - `Some(目标)`：`Dog::describe` 里写了 `super.describe()`，`lower` 就把
    ///   `Animal` 的 `describe`**复制**一份挂到 `Dog` 上，`target` 是 `super`
    ///   决议到的那个祖先（`Mir::super_target` 的结果）。
    ///
    /// 为什么必须复制、而不是「调父类那份」：类方法的 self 恒为**声明它的类**的
    /// 布局（`hi_cls_Animal_describe(hi_cls_Animal self)`），把 `hi_cls_Dog` 按值
    /// 传给它是 C / LLVM 里都不成立的类型。继承重发（`clsinherit`）早就是这个
    /// 形状，`super` 的副本与它同构，只是**不参与名字覆盖**——同一个类上因此
    /// 可以同时存在 `hi_cls_Dog_describe`（自己的）与
    /// `hi_cls_Dog__super_Animal_describe`（`super.describe()` 的目标）。
    ///
    /// 名字只在下降阶段定（`MethodDef.name` 里带 `__super_<祖先>_` 前缀），
    /// 两个后端照 `layout.methods` 发、照 `Callee::Method` 查到什么发什么，
    /// **不做任何 `super` 决议**——判据只有 `Mir::super_target` 一份。
    pub super_of: Option<String>,
    pub origin: Origin,
}

impl MethodDef {
    /// 这份方法有没有**实现**（体里有语句或块尾表达式）。
    ///
    /// 只有声明的接口方法（`interface Shape { fn area() -> Number }`）没有体：
    /// 接口自己不发方法、继承 / 接口默认两遍也都不复制它（没有体可发）。
    /// 判据写在 `MethodDef` 上而不是各后端各写一遍——那正是会漂移的地方。
    pub fn has_body(&self) -> bool {
        !self.body.stmts.is_empty() || self.body.tail.is_some()
    }
}

/// 一条**方法来源**：某个类要从哪儿拿到一份方法（见 `Mir::method_sources`）。
///
/// 两个原生后端（C / LLVM）都只按这份计划发射：名字里的 `owner` 恒为**目标类**
/// （方法体按目标类重发、`self` 落目标类布局），`declared_in` 才是它真正
/// 声明的地方（祖先类 / 接口）——`super` 决议与报错措辞要的是后者。
#[derive(Debug, Clone, Copy)]
pub struct MethodSource<'a> {
    /// 这条来源要落成的类（生成 `hi_cls_<owner>_<method>` 里的 owner）。
    pub owner: &'a str,
    /// 方法体与签名。
    pub method: &'a MethodDef,
    /// 声明它的类型：祖先类名，或接口名。
    pub declared_in: &'a str,
    /// 是否是接口默认实现（字段引用的重建口径与类方法不同）。
    pub from_interface: bool,
}

impl<'a> MethodSource<'a> {
    /// 是不是目标类**自己**声明的方法（不是继承来的、也不是接口默认实现）。
    ///
    /// 两个后端用它区分「第一遍已经发过」与「这一遍是补发的」：类自己的方法
    /// 由第一遍按声明顺序发（C 侧连没有体的也照发，与旧产物同形），补发的
    /// 一律要求有体。
    pub fn is_own(&self) -> bool {
        !self.from_interface && self.declared_in == self.owner
    }
}

/// 模块级变量。
///
/// 今天的两个原生后端用 `hoist_globals` 从函数体里反推「哪些顶层变量被引用过」，
/// 结果把循环绑定也提升成 global（同名就撞 `redefinition of global`）。
/// MIR 里显式表达成「模块级槽」，后端不需要再发现。
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalVar {
    pub slot: SymbolId,
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    /// 是否被 `$script` 之外的函数引用过。
    ///
    /// 这决定了生成形态，两种都合法但产物不同：
    /// - `true`：提升成文件作用域的 `static`，函数体直接读写它；
    /// - `false`：留在入口函数的局部变量里（C 后端的既有行为）。
    ///
    /// 由下降阶段统计（谁访问过这个槽），而不是生成阶段再扫一遍 AST——
    /// 后者正是 `hoist_globals` 出错的原因。
    pub referenced_by_function: bool,
    pub origin: Origin,
}

/// 整个程序的 MIR。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mir {
    pub globals: Vec<GlobalVar>,
    pub functions: Vec<Function>,
    pub types: Vec<TypeLayout>,
    pub closures: Vec<Closure>,
    /// 换行符在源码里的字节偏移（升序）。
    ///
    /// 生成阶段不持有源码，而部分运行时函数（`Math.clamp` / `Math.lcm` /
    /// `Log.setLevel`）要用**真实行号**做错误信息。行号表在下降时建一次，
    /// 生成侧用二分查即可——比把整份源码带进生成器轻得多。
    pub source_lines: Vec<usize>,
    /// 下降阶段已用到的临时序号（`hi_tN`）。
    ///
    /// 生成阶段继续用 `hi_tN` 命名临时量时要从这里往后数——两个独立的计数器
    /// 都从 1 开始会撞名，而撞名的两个临时量在 C 里会变成同一个变量。
    pub temp_watermark: u32,
    /// 入口 `main`：有的程序没有（纯模块）。
    pub entry: Option<usize>,
    /// 槽 → 静态类型。
    ///
    /// **这是给后端用的**，不是给诊断用的：两个原生后端各自维护着一套
    /// 「按 AST 形状反推类型」的实现（`cbackend.rs` 的 `expr_ctype` 648 行、
    /// `llvm::expr_type_of` 464 行），逻辑重叠但输出形态不同（`hi_int` vs `i64`）。
    /// 抽 IR 的目的之一就是消掉这份重复——而它必须先有地方放。
    ///
    /// 下降阶段能确定的就填（字面量、构造、方法返回值、别名继承）；
    /// 确定不了的留空，由后端按自己的 C 类型补齐。**不是**「一次填满」。
    pub slot_types: std::collections::HashMap<SymbolId, Ty>,
}

impl Mir {
    /// 查一个槽的静态类型。
    pub fn slot_type(&self, slot: SymbolId) -> Option<&Ty> {
        self.slot_types.get(&slot)
    }

    /// 所有槽的静态类型：`slot_types` 之外，再把**形参与模块级变量**带上。
    ///
    /// 为什么需要它：`slot_types` 只收「声明点能从注解 / 初值确定」的局部槽，
    /// 形参的类型在 `Function::params` / `MethodDef::params` / `Closure::params` 上，
    /// 顶层 `let` 的在 `GlobalVar.ty` 上。后端要按「槽的静态类型」判决（比如区分
    /// union 与整数——两者在两种后端里**同形**）时，漏掉形参就会把
    /// `fn describe(action: Action)` 里的 `switch action` 判成整数主语。
    ///
    /// 已有的槽类型优先：`slot_types` 来自更细的推断（初值形态 / 内建返回），
    /// 只有它没说清（缺项或 `Unknown`）时才用形参 / 全局的声明类型补。
    ///
    /// **建表方式已经归一**：四个来源全部经 [`Mir::each_declared_slot`]，
    /// 这里不再各写一遍 `for` 循环——那种写法正是「漏一个来源」的温床。
    pub fn all_slot_types(&self) -> std::collections::HashMap<SymbolId, Ty> {
        let mut table = self.slot_types.clone();
        for (slot, ty, _) in self.each_declared_slot() {
            if matches!(ty, Ty::Unknown) {
                continue;
            }
            match table.get(&slot) {
                Some(existing) if !matches!(existing, Ty::Unknown) => {}
                _ => {
                    table.insert(slot, ty.clone());
                }
            }
        }
        table
    }

    /// 逐个产出「有**静态类型声明**的槽」：`(槽, 声明的类型, 来源)`。
    ///
    /// **这是槽类型声明的唯一入口。** 四个来源缺一不可：
    ///
    /// | 来源 | 出处 | 典型写法 |
    /// |---|---|---|
    /// | [`SlotSource::Global`] | [`GlobalVar::ty`] | 顶层 `let m: Map<Text, Integer> = …` |
    /// | [`SlotSource::FunctionParam`] | [`Function::params`] | `fn pick(m: Map<Text, Integer>)` |
    /// | [`SlotSource::MethodParam`] | [`MethodDef::params`] | `extend User { fn show(m: …) }` |
    /// | [`SlotSource::ClosureParam`] | [`Closure::params`] | `(xs: List<Text>) => …` |
    ///
    /// **只产出声明的 `Ty`，不产出任何投影。** 各表要的是不同的东西——
    /// `map_values` 要 `Ty::Map` 的第二个分量、`vlist_values` 要元素类型、
    /// `slot_record_ok` 要 `Result<记录, JsonError>` 的记录名、`slot_llvm_types`
    /// 要 LLVM 宽度。让本函数去推这些投影，等于把「同一份判据」复制到
    /// 迭代器里一遍，又会漂。**提取什么由各表自己决定。**
    ///
    /// **局部声明（`Stmt::Decl`）不在其中**：那是 [`Mir::slot_types`] 的来源，
    /// 而 `slot_types` 是**推断结果**，不是声明事实。需要它的调用方自己叠
    /// `slot_types`（`all_slot_types` 就是这么做的）——本函数不替它做，
    /// 也不假定它必须做。
    ///
    /// 顺序固定为 全局 → 函数形参 → 方法形参 → 闭包形参（同一槽可能被多个来源
    /// 声明，调用方按自己的优先级取第一个或最后一个）。
    ///
    /// 注意**不筛 `Ty::Unknown`**：`fn f(x)` 这种没写标注的形参照样会出现，
    /// 由调用方决定「未知算不算一条事实」。`all_slot_types` 的做法是跳过它。
    pub fn each_declared_slot(&self) -> impl Iterator<Item = (SymbolId, &Ty, SlotSource)> {
        let globals = self
            .globals
            .iter()
            .map(|global| (global.slot, &global.ty, SlotSource::Global));
        let function_params = self.functions.iter().flat_map(|function| {
            function
                .params
                .iter()
                .map(|(slot, _, ty)| (*slot, ty, SlotSource::FunctionParam))
        });
        let method_params = self.types.iter().flat_map(|layout| {
            layout.methods.iter().flat_map(|method| {
                method
                    .params
                    .iter()
                    .map(|(slot, _, ty)| (*slot, ty, SlotSource::MethodParam))
            })
        });
        let closure_params = self.closures.iter().flat_map(|closure| {
            closure
                .params
                .iter()
                .map(|(slot, _, ty)| (*slot, ty, SlotSource::ClosureParam))
        });
        globals
            .chain(function_params)
            .chain(method_params)
            .chain(closure_params)
    }

    /// 按名字查一个类型布局。
    pub fn layout(&self, name: &str) -> Option<&TypeLayout> {
        self.types.iter().find(|layout| layout.name == name)
    }

    /// `type_name` 自己 + 它的 `extends` 父类链（自己在前，祖先后）。
    ///
    /// 只含类：`extends` 是单继承的唯一入口，记录 / 接口的这个字段恒为 `None`，
    /// 所以非类类型只会得到 `[自己]`。
    ///
    /// **这是全仓唯一一份链推导**：两个原生后端（C / LLVM）的继承方法决议都调它，
    /// 各自不再写一遍。今天反复出现的「两处实现漂移」就是同一判据写了两份——
    /// 一处改了另一处没改，产物仍然合法，只是决议到不同的方法。共享一份推导让
    /// 这种漂移**在结构上不可能发生**，而不是靠「记得两边都改」。
    ///
    /// 环保护：`class A extends B` / `class B extends A` 这类写法会让链无限上溯，
    /// 所以每走到一个名字先查 `seen`，重复即停——结果是「不完整的链」，不是死循环。
    /// 与解释器 `eval::Scope::extends_chain` 同一口径（同样用 `seen` 截断）。
    ///
    /// 父类名**不在** `types` 里时（写错名字 / 父类没声明）链就到此为止：
    /// 决议侧找不到方法会各自报「不支持」，而不是在这里猜一个类型。
    pub fn extends_chain(&self, type_name: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut current = Some(type_name.to_string());
        while let Some(name) = current {
            if !seen.insert(name.clone()) {
                break;
            }
            current = self.layout(&name).and_then(|layout| layout.extends.clone());
            chain.push(name);
        }
        chain
    }

    /// 一个类型的**布局字段**：父类链的字段在前、自己的字段在后。
    ///
    /// 为什么必须合并（而不是让后端各自拼）：没有它，`class Dog extends Animal`
    /// 的 `hi_cls_Dog` 里根本没有父类的 `name`，而继承来的方法（第一步已按子类
    /// 重发了一份 `hi_cls_Dog_describe`）方法体里要读的是 `self.name`——两个后端
    /// 各自都会在「查不到字段」处失败（C 报 `no member named 'name'`，
    /// LLVM 报 `类型 Dog 没有字段 name`）。
    ///
    /// **选的布局是「字段平铺」，不是「结构体首成员是父类」**：
    /// - 方法签名恒为 `hi_cls_<声明类>_<method>(hi_cls_<声明类> self, ...)`，
    ///   而继承方法已按子类重发一份，self 就是子类布局本身——平铺时
    ///   `self.name` 一句都不用改写；首成员形态则要让每个字段访问在父级字段上
    ///   多绕一层 `self.base.name`；
    /// - 平铺与 LLVM 的 `%hi_cls_Dog = type { <父类字段>, <自己字段> }` 同构，
    ///   两个后端的字段序号天然一致。
    ///
    /// 同名重复声明（`class Dog(let name: Text) extends Animal(name: name)`）只保留
    /// **父类那一格**：字段只有一个，位置由祖先定。顺序与 `lower` 预扫描的
    /// `construct_fields` **同一份来源**——构造实参按那个顺序落位，这里按同一个
    /// 顺序发结构体，才不会错位。
    pub fn layout_fields(&self, name: &str) -> Vec<FieldDecl> {
        let mut merged: Vec<FieldDecl> = Vec::new();
        // `extends_chain` 是「自己在前、祖先后」，翻转成「祖先在前」。
        let mut chain = self.extends_chain(name);
        if !chain.is_empty() {
            chain.remove(0);
        }
        chain.reverse();
        for ancestor in &chain {
            if let Some(layout) = self.layout(ancestor) {
                for field in &layout.fields {
                    if !merged.iter().any(|known| known.name == field.name) {
                        merged.push(field.clone());
                    }
                }
            }
        }
        if let Some(layout) = self.layout(name) {
            for field in &layout.fields {
                if !merged.iter().any(|known| known.name == field.name) {
                    merged.push(field.clone());
                }
            }
        }
        merged
    }

    /// `type_name` 的**父类侧方法表**：从父类开始、沿 `extends` 链由近到远。
    ///
    /// 这是 `super.<方法名>()` 的唯一决议入口，与解释器
    /// `eval::Scope::find_method_on_parent` **同一套判据**：
    ///
    /// 1. `extends_chain` 给出「自己 + 父类链（自己在前）」，**去掉第一个**
    ///    ——`super` 的全部含义就是「跳过当前这一层」；
    /// 2. 由近到远，第一个有同名方法的类胜出（近祖先优先）。
    ///
    /// 仍然可以被子类**覆盖**：返回的是「父类链上的第一个同名方法」所在类，
    /// 不是「当前类」。所以 `Dog::describe` 里写 `super.describe()` 拿到的是
    /// `Animal::describe` 的体——绝不会绕回 `Dog` 自己（那就是无限递归）。
    ///
    /// 接口默认方法**在第二轮里查**：`super` 只对类的单继承链成立（接口不是 `super`
    /// 的目标），但链上某个祖先 `implements` 的接口可能提供这个方法的默认实现。
    /// 解释器 `find_method_on_parent` 就是三轮：类方法 → extend → `implements`，
    /// 第三轮只认**有默认实现**（`has_body`）的接口方法。
    ///
    /// 返回 `None` 表示：没有父类（或父类链上没有这个方法）。调用方据此报错，
    /// 措辞要说明「从哪个类的父类开始找」——那是用户唯一能检查的信息。
    pub fn super_target(&self, type_name: &str, method: &str) -> Option<String> {
        let mut chain = self.extends_chain(type_name);
        if !chain.is_empty() {
            // 第一个是自己：`super` 从父类开始。
            chain.remove(0);
        }
        // 1) 祖先自己声明的方法（extend 追加的已由 `lower` 合并进 `layout.methods`）。
        let class_own = chain.iter().find(|ancestor| {
            self.layout(ancestor).is_some_and(|layout| {
                layout
                    .methods
                    .iter()
                    .any(|own| crate::overload::same_fn_name(&own.name, method))
            })
        });
        if class_own.is_some() {
            return class_own.cloned();
        }
        // 2) 祖先 `implements` 的接口上的**默认实现**。
        //
        // 只认有体的（与解释器同一口径）：只有声明没有实现的方法没有可复制的体，
        // 物化阶段会发一份空方法。
        chain.into_iter().find(|ancestor| {
            self.layout(ancestor).is_some_and(|layout| {
                layout.interfaces.iter().any(|interface| {
                    self.layout(interface).is_some_and(|iface| {
                        iface.methods.iter().any(|own| {
                            crate::overload::same_fn_name(&own.name, method)
                                && (!own.body.stmts.is_empty() || own.body.tail.is_some())
                        })
                    })
                })
            })
        })
    }
    /// `type_name` 在**接口默认方法**里的同名方法（物化 `super` 时的取源）。
    ///
    /// `super_target` 返回的是**祖先类**（`super` 停在哪一层），而方法体可能在那个
    /// 祖先 `implements` 的接口上。取源因此要分两步：先看祖先自己的方法表，
    /// 再沿着它的 `implements` 找有默认实现的那一份。
    ///
    /// 与 `super_target` **同一批数据、同一套判据**（`has_body` 也一样），
    /// 两处分开写是因为返回的是不同的东西（一层 / 一份方法体），不是两套决议。
    pub fn super_method_source(&self, ancestor: &str, method: &str) -> Option<&MethodDef> {
        let layout = self.layout(ancestor)?;
        if let Some(own) = layout
            .methods
            .iter()
            .find(|own| crate::overload::same_fn_name(&own.name, method))
        {
            return Some(own);
        }
        for interface in &layout.interfaces {
            let Some(iface) = self.layout(interface) else {
                continue;
            };
            if let Some(own) = iface.methods.iter().find(|own| {
                crate::overload::same_fn_name(&own.name, method)
                    && (!own.body.stmts.is_empty() || own.body.tail.is_some())
            }) {
                return Some(own);
            }
        }
        None
    }

    /// 一个类**要拿到哪些方法**——生成阶段的唯一一份来源推导。
    ///
    /// 两个原生后端（C / LLVM）都只按这份计划发射，各自不再写
    /// 「接口默认方法复制到实现类」「继承方法沿 `extends` 链重发」两个循环。
    ///
    /// **为什么必须共享**：这两遍在同一天里已经漂移出真三路不一致——
    /// 接口默认方法只复制给**直接 `implements` 的类**，而继承重发只读祖先的
    /// `layout.methods`。于是
    ///
    /// ```henosis
    /// interface I { fn twice() -> Text => "t-default" }
    /// class Base implements I { }
    /// class S extends Base { }
    /// print(S().twice())
    /// ```
    ///
    /// 里 `Base` 有 `hi_cls_Base_twice`，`S` 却没有任何一份：解释器印
    /// `t-default`（它的 `find_method` 按链查接口），两个后端同声报
    /// 「尚未支持 `hi_cls_S` 上的方法 `twice`」。
    ///
    /// **顺序就是解释器 `eval::Scope::find_method` 的顺序**（同一套判据，
    /// 不另写一份）：先沿链逐层取类自己的方法（`extend X { … }` 已由下降阶段
    /// 并进 `layout.methods`，所以它与类方法同层、同顺序），再由近到远逐层取
    /// `implements` 的接口默认实现。近处胜出，同名只在最高优先级的那一处保留。
    ///
    /// 返回的每一条都带 `declared_in`（真正声明它的类或接口）——两个后端生成
    /// 的符号名里的 `owner` 恒为**目标类**（方法体按目标类重发、self 落目标类布局），
    /// 而 `super` / 报错措辞要的是「它从哪来」。
    pub fn method_sources<'a>(&'a self, type_name: &'a str) -> Vec<MethodSource<'a>> {
        let mut sources: Vec<MethodSource<'_>> = Vec::new();
        // 链推导也只有一份（见 `extends_chain`）：自己在前、祖先后。
        let chain = self.extends_chain(type_name);
        // 第一轮：链上每一层**类自己的方法**（extend 块已并进 methods）。
        for layer in &chain {
            // 父类名没有对应布局（写错 / 未声明）：不猜，链到此为止——
            // 与两个后端原来那两遍的边界一致。
            let Some(layout) = self.layout(layer) else {
                break;
            };
            for method in &layout.methods {
                if sources
                    .iter()
                    .any(|known| crate::overload::same_fn_name(&known.method.name, &method.name))
                {
                    continue;
                }
                sources.push(MethodSource {
                    owner: type_name,
                    method,
                    // 取布局自己的名字（借自 `self`），不借本地 `chain` 里的字符串。
                    declared_in: &layout.name,
                    from_interface: false,
                });
            }
        }
        // 第二轮：链上每一层 `implements` 的**接口默认实现**（只认有体的）。
        //
        // 这一轮的「沿链」就是本缺陷的修法：默认方法不因为是**父类**实现的
        // 接口就与子类无关——子类实例一样能调它（解释器正是这么决议的）。
        for layer in &chain {
            let Some(layout) = self.layout(layer) else {
                break;
            };
            for interface in &layout.interfaces {
                let Some(iface) = self.layout(interface) else {
                    continue;
                };
                for method in &iface.methods {
                    if !method.has_body() {
                        continue;
                    }
                    if sources
                        .iter()
                        .any(|known| crate::overload::same_fn_name(&known.method.name, &method.name))
                    {
                        continue;
                    }
                    sources.push(MethodSource {
                        owner: type_name,
                        method,
                        declared_in: interface,
                        from_interface: true,
                    });
                }
            }
        }
        sources
    }

    /// 登记一个槽的类型（下降阶段用）。
    ///
    /// 只在还能改进时覆盖：`Unknown` 不该盖掉已知类型。
    pub fn set_slot_type(&mut self, slot: SymbolId, ty: Ty) {
        if matches!(ty, Ty::Unknown) {
            return;
        }
        self.slot_types.insert(slot, ty);
    }
}

/// HIR：对 AST 的**类型化视图**，不复制 AST（0033 D1 允许的降级形态）。
///
/// 诊断 / hover / Lint 需要源码形状时用它——那里 `then` / `when` / `switch` / 分区
/// 必须保持用户写的样子，否则报错会指到「凭空出现的临时变量」。
#[derive(Debug, Clone, Copy)]
pub struct Hir<'a> {
    pub root: &'a Node,
    pub tokens: &'a [Token],
}

impl<'a> Hir<'a> {
    pub fn new(root: &'a Node, tokens: &'a [Token]) -> Self {
        Self { root, tokens }
    }

    /// 顶层声明里第一类与第二类（函数 / 类型）——诊断与 hover 常用。
    pub fn declarations(&self) -> impl Iterator<Item = &'a Node> + '_ {
        self.root.children.iter().filter(|node| {
            matches!(
                node.kind,
                NodeKind::Fn
                    | NodeKind::Record
                    | NodeKind::Class
                    | NodeKind::Interface
                    | NodeKind::TypeAlias
                    | NodeKind::Macro
                    | NodeKind::DecorationSet
                    | NodeKind::Extend
                    | NodeKind::Test
            )
        })
    }

    /// `then` 的两半：左侧（值来源）与右侧（副作用）。
    ///
    /// 语义见 0028：`A then B` ≡ `{ let __t = A; B; __t }`。
    pub fn then_parts(&self, node: &'a Node) -> Option<(&'a Node, &'a Node)> {
        if node.kind != NodeKind::Then || node.children.len() < 2 {
            return None;
        }
        Some((&node.children[0], &node.children[1]))
    }
}
/// 64 种 `NodeKind` 的下降计划（P1 的验收基础）。
///
/// 这张表是 P2 之前**唯一**能证明「IR 覆盖了语言」的手段：漏一个变体，
/// P2 会以「某个 runnable 编不过」的形式暴露，而不是以「IR 有洞」的形式暴露——
/// 后者的诊断成本高得多（见 0033 §4）。
///
/// 四类的含义：
///
/// - `Mir`：真的下降成 MIR 构造；
/// - `Desugar`：下降时消解成别的构造（不单独存在）；
/// - `DeclOnly`：只登记到符号表 / 检查层，不进 IR 主体；
/// - `Reject`：明确不支持（今天只在解释器），P2 起在下降时就报错并指向文档。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    Mir(&'static str),
    Desugar(&'static str),
    DeclOnly,
    Reject(&'static str),
}

/// 64 个 `NodeKind` 与它们的下降计划。**表长必须等于 64 且无重复**（见单测）。
pub const NODE_KIND_PLAN: &[(NodeKind, Plan)] = &[
    (NodeKind::Module, Plan::DeclOnly), // 根节点，只用来遍历
    (NodeKind::Namespace, Plan::DeclOnly), // 命名空间声明，只登记
    (NodeKind::Using, Plan::DeclOnly), // using 已被 modules 解析成 import
    (NodeKind::Import, Plan::DeclOnly), // 模块依赖，不产生运行期代码
    (NodeKind::Decl, Plan::Mir("let / var / const → Stmt::Decl")),
    (NodeKind::TypeAlias, Plan::DeclOnly), // 类型别名只在 check 层有意义
    (NodeKind::Fn, Plan::Mir("→ Function + 闭包表条目")),
    (NodeKind::Class, Plan::Mir("→ TypeLayout { is_class: true }")),
    (NodeKind::Record, Plan::Mir("→ TypeLayout")),
    (NodeKind::Interface, Plan::Mir("→ TypeLayout（无实体）")),
    (NodeKind::Extend, Plan::DeclOnly), // extend 在符号层合并方法，不产生新类型
    (NodeKind::Test, Plan::DeclOnly), // test 块不进 MIR（由 run_tests 直接跑 AST）
    (NodeKind::Macro, Plan::DeclOnly), // 宏在 meta.rs 已展开，定义本身不进 IR
    (NodeKind::DecorationSet, Plan::DeclOnly), // 修饰器集合，检查期概念
    (NodeKind::View, Plan::Reject("view 是保留语法，尚未实现（issue #9）")),
    (NodeKind::Transaction, Plan::Reject("transaction/on fail 只在解释器实现")),
    (NodeKind::For, Plan::Mir("→ Stmt::For")),
    (NodeKind::While, Plan::Mir("→ Stmt::While")),
    (NodeKind::If, Plan::Mir("→ Stmt::If / Value::If")),
    (NodeKind::Switch, Plan::Mir("→ Stmt::Switch / Value::Match")),
    (NodeKind::Block, Plan::Mir("→ Block")),
    (NodeKind::ExprStmt, Plan::Mir("→ Stmt::Expr")),
    (NodeKind::Literal, Plan::Mir("→ Value::Literal / Literal")),
    (NodeKind::BytesLiteral, Plan::Mir("→ Value::Literal(Literal::Bytes)（ADR 0044 D2）")),
    (NodeKind::Name, Plan::Mir("→ Value::Load / Place::Slot")),
    (NodeKind::DotName, Plan::Desugar("`.name` 在模式里是 Pattern::Constant，在表达式里是枚举成员")),
    (NodeKind::Member, Plan::Mir("→ Value::Field / Place::Field")),
    (NodeKind::Call, Plan::Mir("→ Value::Call（方法接收者先落槽）")),
    (NodeKind::MacroCall, Plan::Desugar("已在 meta.rs 展开成普通节点")),
    (NodeKind::Index, Plan::Mir("→ Value::Index / Place::Index")),
    (NodeKind::Binary, Plan::Mir("→ Value::Binary / Stmt::Assign（复合赋值）")),
    (NodeKind::Then, Plan::Desugar("0033 D6：展开成「求左存槽、跑右、取槽」")),
    (NodeKind::Unary, Plan::Mir("→ Value::Unary")),
    (NodeKind::Postfix, Plan::Desugar("后缀链在解析期已是 Member/Call，下降时按链展开")),
    (NodeKind::List, Plan::Mir("→ Value::List { ListInit::Items }")),
    (NodeKind::Map, Plan::Mir("→ Value::Map")),
    (NodeKind::Tuple, Plan::Mir("→ Value::Tuple")),
    (NodeKind::Lambda, Plan::Mir("→ Value::Closure + 闭包表条目")),
    (NodeKind::IfExpr, Plan::Mir("→ Value::If")),
    (NodeKind::SwitchExpr, Plan::Mir("→ Value::Match")),
    (NodeKind::Pattern, Plan::Desugar("消解成 Pattern（常量 / 绑定 / 通配 / 元组）")),
    (NodeKind::Param, Plan::Desugar("并入 Function::params / Closure::params")),
    (NodeKind::Field, Plan::Desugar("并入 TypeLayout::fields")),
    (NodeKind::Type, Plan::Desugar("降成 Ty（复用 SigType）")),
    (NodeKind::ForClause, Plan::Desugar("拆成绑定 + 迭代表达式 + 可选分区数")),
    (NodeKind::ForMarker, Plan::Desugar("`in` 标记，下降时消解")),
    (NodeKind::With, Plan::Desugar("`with N parts` 的计数，并入 Stmt::Partition")),
    (NodeKind::Expect, Plan::DeclOnly), // `expect error` 是测试期断言（stdlib/test）
    (NodeKind::OnFail, Plan::Reject("补偿子句，只在解释器实现")),
    (NodeKind::ViewItem, Plan::Reject("view 的成员，同上")),
    (NodeKind::ModulePath, Plan::DeclOnly), // import 路径文本，解析期已用掉
    (NodeKind::Quote, Plan::Mir("→ Value::Quote（常量文本）")),
    (NodeKind::TypeNullable, Plan::Desugar("`T?` → Ty::Nullable")),
    (NodeKind::DecoratedType, Plan::Desugar("`int: 32b` 的修饰器，降成基础类型 + 修饰信息")),
    (NodeKind::Decorator, Plan::DeclOnly), // 修饰器声明，类型作者侧概念（SYN-10 未定）
    (NodeKind::UnionType, Plan::Desugar("并集类型 → Ty（今天落在 Named / Nullable）")),
    (NodeKind::ImportBinding, Plan::DeclOnly), // `import … as h` 的绑定名，B2 未实现成员访问
    (NodeKind::Wildcard, Plan::Desugar("`_` → Pattern::Wildcard")),
    (NodeKind::DefaultValue, Plan::Desugar("形参默认值，并入 Arg / param 默认")),
    (NodeKind::Implements, Plan::DeclOnly), // 并入 TypeLayout::interfaces
    (NodeKind::Extends, Plan::DeclOnly), // 并入 TypeLayout::extends
    (NodeKind::Partition, Plan::Desugar("→ Stmt::Partition（两重循环，见 0031 P1）")),
    (NodeKind::Hole, Plan::Desugar("空槽 → ListInit::Holes")),
    (NodeKind::ListFill, Plan::Desugar("`filled with` → Filled；`started/ended with` → Composed（0038）")),
];
#[cfg(test)]
mod tests {
    use super::*;

    /// 64 个变体一个都不能漏：表长 == 64，且无重复、无遗漏。
    #[test]
    fn plan_table_covers_every_node_kind() {
        const ALL: &[NodeKind] = &[
            NodeKind::Module, NodeKind::Namespace, NodeKind::Using, NodeKind::Import,
            NodeKind::Decl, NodeKind::TypeAlias, NodeKind::Fn, NodeKind::Class,
            NodeKind::Record, NodeKind::Interface, NodeKind::Extend, NodeKind::Test,
            NodeKind::Macro, NodeKind::DecorationSet, NodeKind::View, NodeKind::Transaction,
            NodeKind::For, NodeKind::While, NodeKind::If, NodeKind::Switch,
            NodeKind::Block, NodeKind::ExprStmt,
            NodeKind::Literal, NodeKind::BytesLiteral, NodeKind::Name, NodeKind::DotName, NodeKind::Member,
            NodeKind::Call, NodeKind::MacroCall, NodeKind::Index, NodeKind::Binary,
            NodeKind::Then, NodeKind::Unary, NodeKind::Postfix, NodeKind::List,
            NodeKind::Map, NodeKind::Tuple, NodeKind::Lambda, NodeKind::IfExpr,
            NodeKind::SwitchExpr, NodeKind::Pattern, NodeKind::Param, NodeKind::Field,
            NodeKind::Type, NodeKind::ForClause, NodeKind::ForMarker, NodeKind::With,
            NodeKind::Expect, NodeKind::OnFail, NodeKind::ViewItem, NodeKind::ModulePath,
            NodeKind::Quote, NodeKind::TypeNullable, NodeKind::DecoratedType,
            NodeKind::Decorator, NodeKind::UnionType, NodeKind::ImportBinding,
            NodeKind::Wildcard, NodeKind::DefaultValue, NodeKind::Implements,
            NodeKind::Extends, NodeKind::Partition, NodeKind::Hole, NodeKind::ListFill,
        ];
        assert_eq!(ALL.len(), 64, "变体清单本身应当是 64 个");
        assert_eq!(NODE_KIND_PLAN.len(), 64, "下降计划漏了变体");

        for kind in ALL {
            assert!(
                NODE_KIND_PLAN.iter().any(|(planned, _)| planned == kind),
                "{} 没有下降计划",
                kind.as_str()
            );
        }
        for (index, (kind, _)) in NODE_KIND_PLAN.iter().enumerate() {
            assert!(
                !NODE_KIND_PLAN[..index]
                    .iter()
                    .any(|(earlier, _)| earlier == kind),
                "{} 在下降计划里出现了两次",
                kind.as_str()
            );
        }
    }

    /// `Reject` 必须是少数：太多说明 IR 覆盖不足，抽完仍然只有解释器能跑。
    #[test]
    fn reject_entries_stay_minority() {
        let reject = NODE_KIND_PLAN
            .iter()
            .filter(|(_, plan)| matches!(plan, Plan::Reject(_)))
            .count();
        assert!(
            reject <= 8,
            "Reject 有 {reject} 条，超过 8 条说明 IR 没覆盖住语言"
        );
    }

    /// 每一个 Mir / Desugar / Reject 都必须写明理由或白话说明。
    #[test]
    fn every_plan_has_an_explanation() {
        for (kind, plan) in NODE_KIND_PLAN {
            let text = match plan {
                Plan::Mir(text) | Plan::Desugar(text) | Plan::Reject(text) => *text,
                Plan::DeclOnly => continue,
            };
            assert!(!text.trim().is_empty(), "{} 的说明是空的", kind.as_str());
        }
    }

    #[test]
    fn hir_exposes_declarations_and_then_parts() {
        let parsed = crate::parser::parse("fn f() -> Integer => 1");
        let hir = Hir::new(&parsed.root, &parsed.tokens);
        assert_eq!(hir.declarations().count(), 1);

        let parsed = crate::parser::parse("print(1 then 2)");
        let hir = Hir::new(&parsed.root, &parsed.tokens);
        let then = hir
            .root
            .children
            .iter()
            .flat_map(|node| node.children.iter())
            .flat_map(|node| node.children.iter())
            .find(|node| node.kind == NodeKind::Then);
        if let Some(node) = then {
            assert!(hir.then_parts(node).is_some());
        }
    }

    /// `each_declared_slot` 必须收全**四个来源**，每个来源各钉一个槽。
    ///
    /// 这条测试的写法本身就是判据：四个来源写成四组独立的构造，
    /// 少一组就少一个断言。以前每张下游表各写一遍 `for`，「漏哪个来源」
    /// 只能靠人记得——这条测试把它变成「少一个来源就红」。
    #[test]
    fn each_declared_slot_covers_all_four_sources() {
        let mir = Mir {
            globals: vec![crate::ir::GlobalVar {
                slot: SymbolId(10),
                name: "g".to_string(),
                ty: Ty::Map(Box::new(Ty::Text), Box::new(Ty::Int)),
                mutable: false,
                referenced_by_function: true,
                origin: Origin::default(),
            }],
            functions: vec![Function {
                name: "f".to_string(),
                params: vec![(SymbolId(20), "p".to_string(), Ty::List(Box::new(Ty::Text)))],
                ret: Ty::NoneTy,
                body: Block::default(),
                by_ref_params: Vec::new(),
                ffi: None,
                ffi_symbol: None,
                origin: Origin::default(),
            }],
            types: vec![TypeLayout {
                name: "User".to_string(),
                fields: Vec::new(),
                interfaces: Vec::new(),
                extends: None,
                is_class: true,
                is_interface: false,
                methods: vec![MethodDef {
                    name: "show".to_string(),
                    params: vec![(SymbolId(30), "m".to_string(), Ty::Named("Json".to_string()))],
                    ret: Ty::NoneTy,
                    body: Block::default(),
                    field_refs: Vec::new(),
                    super_of: None,
                    origin: Origin::default(),
                }],
                origin: Origin::default(),
            }],
            closures: vec![Closure {
                params: vec![(SymbolId(40), "c".to_string(), Ty::Bool)],
                ret: Ty::NoneTy,
                body: Block::default(),
                captured: Vec::new(),
                origin: Origin::default(),
            }],
            ..Mir::default()
        };

        let collected: Vec<(SymbolId, Ty, SlotSource)> = mir
            .each_declared_slot()
            .map(|(slot, ty, source)| (slot, ty.clone(), source))
            .collect();

        // 四个来源各一个，一个都不许少。
        for (slot, expected, source) in [
            (SymbolId(10), Ty::Map(Box::new(Ty::Text), Box::new(Ty::Int)), SlotSource::Global),
            (SymbolId(20), Ty::List(Box::new(Ty::Text)), SlotSource::FunctionParam),
            (SymbolId(30), Ty::Named("Json".to_string()), SlotSource::MethodParam),
            (SymbolId(40), Ty::Bool, SlotSource::ClosureParam),
        ] {
            assert!(
                collected
                    .iter()
                    .any(|(got_slot, got_ty, got_source)| *got_slot == slot
                        && *got_ty == expected
                        && *got_source == source),
                "each_declared_slot 漏了来源 {source:?}（槽 {}）：{collected:?}",
                slot.0
            );
        }
        assert_eq!(collected.len(), 4, "每个来源恰好一条：{collected:?}");

        // 「形参」这一类必须能一次性筛出来：只想要声明表的调用方靠它。
        let params: Vec<SlotSource> = mir
            .each_declared_slot()
            .filter(|(_, _, source)| source.is_param())
            .map(|(_, _, source)| source)
            .collect();
        assert_eq!(
            params,
            vec![
                SlotSource::FunctionParam,
                SlotSource::MethodParam,
                SlotSource::ClosureParam
            ],
            "is_param 筛出来的集合不对"
        );

        // `all_slot_types` 与它同源：四个槽的声明类型都要在终表里。
        let all = mir.all_slot_types();
        for slot in [SymbolId(10), SymbolId(20), SymbolId(30), SymbolId(40)] {
            assert!(all.contains_key(&slot), "all_slot_types 漏了槽 {}", slot.0);
        }
    }

    /// 分区循环的 MIR 形状必须承载段号 + 元素两个绑定（0031 P1）。
    #[test]
    fn partition_statement_carries_both_bindings() {
        let stmt = Stmt::Partition {
            part_slot: (SymbolId(0), "i".to_string()),
            item_slot: (SymbolId(1), "x".to_string()),
            iterable: Value::Literal(Literal::Int(0)),
            parts: Value::Literal(Literal::Int(3)),
            timeout: None,
            body: Block::default(),
            origin: Origin::default(),
        };
        match stmt {
            Stmt::Partition { part_slot, item_slot, .. } => {
                assert_eq!(part_slot.1, "i");
                assert_eq!(item_slot.1, "x");
            }
            _ => unreachable!(),
        }
    }
}

/// 链接期 C ABI（ADR 0043）里**与后端无关**的那部分：符号命名、版本号、C 形状映射。
///
/// 两个原生后端（C / LLVM）必须用同一份映射表：`extern` 的名字不加前缀、
/// `export` 的符号是 `hn_v1_<名字>`、类型按 `hn_text` / `hn_val` / 标量展开。
///
/// **生成路径两个原生后端都已落地**：C 后端在 `ir_to_c` 的 `ffi_*` 与
/// `cbackend_runtime.c` 的 `#ifdef HENOSIS_FFI` 块；LLVM 后端在 `ir_to_llvm` 的
/// `prepare_ffi` / `hn_v1_*` 包装（`b495330` 起，`--lib` 仍明确拒绝）。
/// [`CODEGEN_UNIMPLEMENTED`] 是那一层落地**之前**的拒绝文案，现在只作为历史与
/// 外部引用的载荷保留，`henosis build` 不再发出它。
pub mod abi {
    use super::Ty;

    /// `hn_abi_version()` 的返回值：major / minor 各 16 位（ADR 0043 D2）。
    pub const VERSION: u32 = 0x0001_0000;

    /// `export` 的公共符号前缀：`hn_v1_<名字>`。
    pub const EXPORT_PREFIX: &str = "hn_v1_";

    /// 公共头（入库手写，不是编译器生成物）的路径，相对仓库根（ADR 0043 D2）。
    pub const HEADER_PATH: &str = "include/henosis/ffi.h";

    /// **历史文案**：C 后端落地之前，`henosis build` 对边界声明的无条件拒绝。
    ///
    /// 生成路径已在 C 后端落地，`henosis build` 不再发出它；保留是因为外部可能按这个
    /// 常量做断言 / 展示。新代码不要拿它当「边界声明必定失败」的依据。
    #[deprecated(note = "C 后端的生成已落地；边界声明不再被无条件拒绝")]
    pub const CODEGEN_UNIMPLEMENTED: &str = "E-FFI-TARGET: 链接期 C ABI（ADR 0043）的代码生成尚未实现：extern / export 声明、--link 与 --lib 目前只做到解析与校验，产物不会导出 hn_v1_* 符号，也不会链接宿主目标文件。请先按 ADR 0043 第九节准备宿主侧代码，等这一层落地后再构建";

    /// `extern` 的 C 符号 = 源码里的名字（原样，不加前缀，ADR 0043 D2）。
    pub fn extern_symbol(name: &str) -> String {
        name.to_string()
    }

    /// `export` 的 C 符号 = `hn_v1_<名字>`（ADR 0043 D2）。
    pub fn export_symbol(name: &str) -> String {
        format!("{EXPORT_PREFIX}{name}")
    }

    /// 边界 ABI 里的 C 形状（ADR 0043 D3 的映射表）。
    ///
    /// 出参与入参的指针形态不同（例如 `Text`：入参 `const hn_text *`、出参 `hn_text`），
    /// 所以这里只描述**值本体**，指针层次留给生成侧按「入参 / 出参」决定。
    ///
    /// `#[allow(dead_code)]`：骨架阶段赋值者只有 `shape_of` 的调用方（尚未存在）。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[allow(dead_code)]
    pub enum CShape {
        /// `int64_t`
        Int64,
        /// `double`（IEEE-754 binary64）
        Double,
        /// `uint8_t`（只许 0 / 1）
        Byte,
        /// `hn_text`（入参 `const hn_text *`）
        Text,
        /// `hn_val`（入参 `const hn_val *`）
        Value,
        /// 没有 out 参数（只有返回值 `None` 用；作形参 / 字段是 `check` 已经拒掉的）
        Unit,
    }

    /// MIR 类型 → C 形状。闭集之外的形状返回 `None`。
    ///
    /// 闭集本身由 `check::ffi_errors` 保证；这里只是把类型翻成 C 侧的形状，
    /// 不做二次判定（两处各判一次必然漂移）。
    pub fn shape_of(ty: &Ty) -> Option<CShape> {
        match ty {
            Ty::Int => Some(CShape::Int64),
            Ty::Num => Some(CShape::Double),
            Ty::Bool => Some(CShape::Byte),
            Ty::Text => Some(CShape::Text),
            Ty::NoneTy => Some(CShape::Unit),
            Ty::List(_) | Ty::Named(_) | Ty::Result(_, _) | Ty::Nullable(_) => Some(CShape::Value),
            Ty::Map(_, _) | Ty::Unknown | Ty::Bytes => None,
        }
    }
}
