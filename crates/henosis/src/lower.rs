//! AST → MIR 的下降（见 docs/decisions/0033-ir.md 的 D3 / D6 / D7）。
//!
//! **第一批：骨架**。只做作用域、声明、赋值、控制流、Place 三态，以及最小的值集。
//! 未实现的构造返回 `Err` 并附节点名——`lower.rs` 现在**还没有调用方**，
//! 所以 `Err` 就是进度清单，不会影响任何现有路径。
//!
//! 三条硬性约定：
//!
//! 1. **不做优化**（无常量折叠、无死代码消除）；
//! 2. **不出现后端具体类型**（没有 hi_val / hi_ilist / i64 / double / i8*）；
//! 3. **AST 是容错的**：`children` 可能比预期少，缺就返回 `Err`，不 `panic`、不 `unwrap`。

use std::collections::{HashMap, HashSet};

use crate::ir::{
    BinOp, Block, Function, Literal, Mir, Origin, Place, Span, Stmt, SymbolId, Ty, UnOp, Value,
};
use crate::lexer::Token;
use crate::parser::{Node, NodeKind};

/// 下降失败。`node` 是出问题的节点名，便于把 `Err` 当进度清单读。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LowerError {
    pub message: String,
    pub span: Span,
}

impl LowerError {
    fn at(span: Span, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }
}

impl std::fmt::Display for LowerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}..{}: {}", self.span.start, self.span.end, self.message)
    }
}

pub type R<T> = Result<T, LowerError>;

/// 函数 / 方法体里**引用到的名字**（含实参位置的名字）。
///
/// 顶层 `let` / `var` 只在这些名字被引用时才需要提升成模块级变量（C 的 `static`、
/// LLVM 的 `internal global`）：其余顶层变量仍旧只是入口函数里的局部量。
/// 这个判断在 MIR 里是 `GlobalVar.referenced_by_function`。
///
/// **现状（2026-12-03）：生成路径已经没有调用者，只剩测试在用。** 它存在的理由是
/// 「有的后端直接译 AST、拿不到 MIR」——那两个直译后端（`cbackend` / `llvm`）已在
/// 2026-11-28（L1）随 `cbackend.rs` / `llvm.rs` 一并删除，现在的 `ir_to_c` /
/// `ir_to_llvm` 都走 MIR，直接读 `referenced_by_function`。本函数**不删**是另一个决定，
/// 但它的调用方现在只有 `tests/globals_reference_parity.rs` 与本模块的单测，
/// 所以改动它不会影响任何生成产物。
///
/// **这里是名字统计的唯一实现。** 两个后端此前各抄了一份，抄的时候都把
/// `NodeKind::Param` 整个跳过——可实参也包在 `Param` 里（`print(g)` 的 `g`），
/// 于是「函数体只在调用实参里引用顶层变量」这种写法永远统计不到，两边都生成出
/// 未声明的标识符（见 examples/runnable/31-globals-shared.henosis）。
///
/// **与下降阶段的区别**：`Lowerer::resolve_and_capture` 按槽（`SymbolId`）精确记，
/// 这里只有名字。已经做到精确的那一类是**形参**：形参列表就是 `NodeKind::Param`，
/// 能按函数单元逐个枚举，所以单元体里的名字会减掉**它自己的**形参名
/// （见 [`collect_names_in_unit`]）。仍然保守的是**块内局部量**——那需要作用域分析，
/// 同名局部量会让顶层变量一并被提升，代价只是多做一条全局声明，语义不变。
/// 别把它当成完整的作用域分析。
///
/// **扫描范围**（与 MIR 侧 `GlobalVar.referenced_by_function` 必须一致，
/// 见 `tests/globals_reference_parity.rs`）：凡会发射成独立函数体的位置都算——
/// 顶层函数体、类 / 记录 extend / 接口的方法体（含类自己的方法），以及 **lambda 体**
/// （含顶层 `let f = () => g` 里的那个）。顶层语句**不算**：它们活在入口函数里，
/// 与顶层变量同一个栈帧。
pub fn names_used_in_functions(root: &Node) -> HashSet<String> {
    let mut names: Vec<String> = Vec::new();
    for item in &root.children {
        if matches!(
            item.kind,
            NodeKind::Fn | NodeKind::Class | NodeKind::Interface | NodeKind::Extend
        ) {
            // 类 / 接口 / extend 的体里有多个方法，每个方法各自是一个函数单元：
            // 走同一套「按单元收集」，形参名就只会遮住自己那个体。
            collect_names_in_bodies(item, &HashSet::new(), &mut names);
            continue;
        }
        // 其余顶层项里的 **lambda 体**同样要算：lambda 会发射成独立函数（C 的一个
        // 函数、LLVM 的一个 define），函数体里能直接读的名字在那边读不到。
        // 只收 lambda 体、不收顶层语句本身——顶层语句就活在入口里，与顶层变量同一个
        // 栈帧，不需要提升（否则每个顶层变量都会被自己的声明统计进去）。
        collect_lambda_names(item, &mut names);
    }
    names.into_iter().collect()
}

/// 收集一棵子树里**所有 lambda 体**引用到的名字。
///
/// 与 [`collect_referenced_names`] 的分工：那个收「整棵体」，这个只收 lambda 体。
/// 判据是「这段代码会不会发射成独立的函数」——lambda 会，顶层语句不会。
fn collect_lambda_names(node: &Node, out: &mut Vec<String>) {
    if node.kind == NodeKind::Lambda {
        collect_names_in_bodies(node, &HashSet::new(), out);
        return;
    }
    for child in &node.children {
        collect_lambda_names(child, out);
    }
}

/// 按源码顺序收集一棵子树里引用到的名字（不去重——调用方各取所需）。
///
/// lambda 的捕获检查也用它：那里同样需要「形参之外的名字」。
///
/// 只跳过两类节点：**类型**（类型名不是变量引用）与**形参默认值**
/// （调用方求值，不属于函数体）。`Param` 本身不跳过——形参的名字在 `text` 里，
/// 它的子节点是类型（被上面那条挡掉）；调用实参的子节点是表达式，必须走下去。
pub fn collect_referenced_names(node: &Node, out: &mut Vec<String>) {
    match node.kind {
        NodeKind::Name => {
            if let Some(name) = &node.text {
                out.push(name.clone());
            }
            return;
        }
        NodeKind::Type
        | NodeKind::TypeNullable
        | NodeKind::DecoratedType
        | NodeKind::DefaultValue => return,
        _ => {}
    }
    for child in &node.children {
        collect_referenced_names(child, out);
    }
}

/// 遍历「会发射成独立函数」的区域，**按函数单元**收名字。
///
/// 与 [`collect_referenced_names`] 的唯一区别：碰到 `Fn` / `Lambda` 时把它交给
/// [`collect_names_in_unit`] 单独处理，于是**形参名只在自己那个单元里被排除**，
/// 不会牵连别的函数。`Class` / `Interface` / `Extend` 直接递归就行——它们体里的
/// 每个方法都是独立的 `Fn`，各自成立一个单元。
///
/// `shadowed` 是**外层函数单元的形参名**：单元里嵌套的 lambda 读到同名名字时，
/// 解析到的是外层形参槽（闭包按槽捕获），不是顶层变量——MIR 侧同样解析到形参槽、
/// 不记 `referenced_by_function`，所以这里也要跟着排除。
fn collect_names_in_bodies(node: &Node, shadowed: &HashSet<&str>, out: &mut Vec<String>) {
    match node.kind {
        NodeKind::Fn | NodeKind::Lambda => {
            collect_names_in_unit(node, shadowed, out);
            return;
        }
        NodeKind::Name => {
            if let Some(name) = &node.text {
                if !shadowed.contains(name.as_str()) {
                    out.push(name.clone());
                }
            }
            return;
        }
        // 类型名不是变量引用；形参默认值在调用点求值，不属于函数体。
        NodeKind::Type
        | NodeKind::TypeNullable
        | NodeKind::DecoratedType
        | NodeKind::DefaultValue => return,
        // 模式里的名字是**绑定**，不是引用：`let (a, b) = …` / `for i, x in …` /
        // `Ok(v) => …` 三处的 Pattern 全在绑定位置。MIR 侧由 `lower_pattern`
        // `declare` 成局部槽，从不记 `referenced_by_function`，所以整棵跳过。
        NodeKind::Pattern => return,
        // `for`：绑定名只遮**循环体**——迭代源与 `with N parts` 的计数在绑定之前
        // 求值（`lower_for` 的顺序就是「先降 iterable / count，再 push_scope」），
        // 它们里面的同名名字仍然是对外层变量的引用。
        NodeKind::For => {
            let mut inner = shadowed.clone();
            for clause in node.children.iter().filter(|c| c.kind == NodeKind::ForClause) {
                for pattern in clause.children.iter().filter(|p| p.kind == NodeKind::Pattern) {
                    inner.extend(pattern_binding_names(pattern));
                }
            }
            for child in &node.children {
                if child.kind == NodeKind::ForClause {
                    for part in &child.children {
                        if part.kind != NodeKind::Pattern {
                            collect_names_in_bodies(part, shadowed, out);
                        }
                    }
                } else {
                    collect_names_in_bodies(child, &inner, out);
                }
            }
            return;
        }
        // `switch` / 表达式 switch：被匹配值在模式之外，照常收；每个分支的绑定名
        // 只遮**它自己的分支体**。`Ok(v) => v` 里体中的 `v` 解析到载荷槽，不是顶层
        // 变量——MIR 侧同样按槽解析、不记 `referenced_by_function`。
        NodeKind::Switch | NodeKind::SwitchExpr => {
            for child in &node.children {
                if child.kind != NodeKind::Block {
                    collect_names_in_bodies(child, shadowed, out);
                    continue;
                }
                for arm in &child.children {
                    let mut inner = shadowed.clone();
                    for part in &arm.children {
                        if part.kind == NodeKind::Pattern {
                            inner.extend(pattern_binding_names(part));
                        }
                    }
                    for part in &arm.children {
                        if part.kind != NodeKind::Pattern {
                            collect_names_in_bodies(part, &inner, out);
                        }
                    }
                }
            }
            return;
        }
        _ => {}
    }
    for child in &node.children {
        collect_names_in_bodies(child, shadowed, out);
    }
}

/// 一个模式子树里**真正被绑定**的名字（与 `lower_pattern` 的分类同一口径）。
///
/// `lower_pattern` 把模式分成三类：常量 / 变体名（PascalCase，不 `declare`）、
/// 绑定名（`declare` 成局部槽）。只有第三类会遮蔽外层同名变量，所以这里只收它：
///
/// - `Ok(v)` / `Err(e)` 这类 `Call` 模式：变体名在 callee 上，载荷名在 `Param` 里；
/// - 裸名字：PascalCase 是 union 变体（`Attack`），camelCase 才是绑定；
/// - `.name`（`DotName`）/ 字面量 / `_`：都不是绑定。
///
/// 元组模式 MIR 还没实现（`lower_pattern` 直接报错），这里按「名字都可能是绑定」
/// 保守收集——两侧都跑不到那条路径，不影响判据。
fn pattern_binding_names(node: &Node) -> Vec<&str> {
    let mut names = Vec::new();
    fn walk<'a>(node: &'a Node, names: &mut Vec<&'a str>) {
        match node.kind {
            NodeKind::Pattern | NodeKind::Tuple => {
                for child in &node.children {
                    walk(child, names);
                }
            }
            NodeKind::Call => {
                for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
                    for inner in &param.children {
                        if let Some(name) = &inner.text {
                            names.push(name.as_str());
                        }
                    }
                }
            }
            NodeKind::Name => {
                if let Some(name) = &node.text {
                    // 与 `Lowerer::looks_like_type` 同一判据：首字母大写是变体名。
                    if !Lowerer::looks_like_type(name) {
                        names.push(name.as_str());
                    }
                }
            }
            _ => {}
        }
    }
    walk(node, &mut names);
    names
}

/// 一个函数单元（`Fn` / `Lambda`）引用的名字：体里的名字**减去它自己的形参名**。
///
/// 形参列表就在 `children` 里的 `NodeKind::Param` 上，能精确枚举——所以这一层
/// 可以比「保守」更准（见 [`names_used_in_functions`] 的注释）。块内局部量仍然不排除
/// （那需要作用域分析，保守面保留）。
///
/// **每个单元各自收集、各自排除**：绝不把全文件的形参名汇总起来统一减，
/// 否则 `var n = 7` + `fn usesGlobal() => n` + `fn shadow(n) => n` 里的
/// `usesGlobal` 会被误伤——漏记会让 `n` 不被提升，生成出
/// `use of undeclared identifier`。
fn collect_names_in_unit(unit: &Node, inherited: &HashSet<&str>, out: &mut Vec<String>) {
    let own: HashSet<&str> = unit
        .children
        .iter()
        .filter(|child| child.kind == NodeKind::Param)
        .filter_map(|child| child.text.as_deref())
        .collect();
    let mut shadowed = inherited.clone();
    shadowed.extend(own);
    for child in &unit.children {
        // 形参节点本身不是引用；它的子节点是类型与默认值，也不属于函数体。
        // 调用实参虽然也包在 `Param` 里，但它们不是单元的**直接**子节点，
        // 走到那里时仍由 [`collect_names_in_bodies`] 递归进去收（见其注释）。
        if child.kind == NodeKind::Param {
            continue;
        }
        collect_names_in_bodies(child, &shadowed, out);
    }
}

/// 下降器：持有作用域栈与符号分配器。
pub struct Lowerer<'a> {
    src: &'a str,
    tokens: &'a [Token],
    /// 整份程序（糖化后）的 AST 根：宏展开后再糖化时要用它找用户类型方法。
    program_root: Option<&'a Node>,
    scopes: Vec<HashMap<String, SymbolId>>,
    next_symbol: u32,
    /// 已下降的闭包（`ClosureId` 是这里的下标）。
    closures: Vec<crate::ir::Closure>,
    /// 下降 lambda 体时，记录「解析到了 lambda 之外的槽」——那就是捕获。
    ///
    /// 栈的每一层对应一个正在下降的 lambda；空栈表示不在 lambda 里。
    captures: Vec<Vec<SymbolId>>,
    /// 每个 lambda 开始下降时的作用域深度，用来判断某个槽是「自己的」还是「外层的」。
    capture_depths: Vec<usize>,
    /// comptime 的缓存键：**源码位置**（`origin.span.start`，字节偏移）→ 缓存 id。
    ///
    /// 按位置而不是「遇到顺序」（ADR 0036 §3.4 / D1）。这一格的存在本身就表达了
    /// 「谁与谁共享缓存」：
    ///
    /// - 宏展开复制出的多个副本带着**宏体定义处**的 `start` / `end`
    ///   （`meta::rewrite_macro_body` 只改 `text` 与 `children`，不碰位置），
    ///   于是同一个宏被调用 N 次只登记一项，**共享首次求值的结果**；
    /// - 两处源码书写的 comptime 即使文本逐字相同也各有各的位置，**不共享**。
    ///
    /// 以前这里是「自增序号」（`comptime_seq += 1`），按遇到顺序编号，于是
    /// 宏副本各得一个 id、同一个节点被求值两次——`1 / 2 / 2` 而不是 `1 / 1 / 1`。
    comptime_ids: HashMap<usize, u32>,
    /// 下一个要分配的 comptime 缓存 id。
    ///
    /// 从 1 开始（首个 comptime 拿到 1），槽名形状与改动前一致：
    /// C 侧 `hi_ctdone_1` / `hi_ctval_1`，LLVM 侧 `@hi_ct_done.1` / `@hi_ct_val.1`。
    /// 变的是**谁拿哪个号**（按源码位置查表），不是槽名怎么拼。
    next_comptime_id: u32,
    /// 临时量序号（`hi_tN`）：与旧路径的 temp 空间同名同形。
    temp_seq: u32,
    /// 当前是否在**会发射成独立函数**的体里下降（顶层函数 / 方法 / lambda）。
    ///
    /// 入口 `$script` 与顶层语句**不算**：它们就活在入口函数里，与顶层变量同一个
    /// 栈帧，不需要把变量提升。方法体与闭包体必须算——它们各自是独立的产物函数。
    in_function: usize,
    /// 这些槽在函数体里被访问过 → 需要提升成 static 全局。
    globals_used_in_functions: HashSet<SymbolId>,
    /// 方法体里解析不到的裸名字（它们是类的字段）：(槽, 名字)。
    method_field_refs: Vec<(SymbolId, String)>,
    /// 正在下降的方法属于哪个**类**（记录 / 接口的 extend 方法为 None）。
    ///
    /// `super` 的全部含义都是相对「当前这一层」的，而这一层在 MIR 里就是
    /// 方法所在的 `TypeLayout`。下降到这里时布局还没建完，所以先存下来。
    method_owner: Option<String>,
    /// 接口名 → 它声明的方法名，以及有没有默认实现（有体）。
    ///
    /// 服务两处判据，都与解释器同一口径：
    ///
    /// - **裸方法名决议**（`fn twice() => "{greet()}"`）：方法体里调同接口的另一个方法时，
    ///   下降期要判断「owner 有没有这个方法」。**带不带默认实现都算**——没有默认实现的
    ///   由实现类提供，后端按 `self` 的实际布局分派。
    /// - **`implements` 那一轮**：解释器 `find_method` 只接受**有体**的接口方法
    ///   （`has_body` 那段，见 eval.rs），这里必须与它同一口径，否则
    ///   「接口声明了但没给默认实现、实现类也没写」会在解释器报错、在两个后端静默调空。
    interface_methods: HashMap<String, Vec<(String, bool)>>,
    /// 类 / 记录 → `implements` 的接口名清单。
    ///
    /// 与 `class_bases` 同一批预扫描、同一个理由：类可以声明在方法体之后，
    /// 而方法体里的裸名在下降那一刻就要知道「我的类型实现了哪些接口」。
    class_implements: HashMap<String, Vec<String>>,

    /// 类 → 自己声明的方法名（预扫描）。
    ///
    /// `super` 的决议要在**下降期**就知道父类链上谁有这个方法，而那时
    /// `mir.types` 还没建完（类可以声明在调用点之后）。这张表是
    /// `Mir::super_target` 的数据源在下降期的等价物——判据（跳过自己、
    /// 由近到远、第一个有同名方法的胜出）只有一条，两边照同一条写。
    class_own_methods: HashMap<String, Vec<String>>,
    /// 待物化的 `super` 副本：(声明类, 祖先, 方法名)。
    ///
    /// 全部类型降完之后统一复制——那时父类的 `MethodDef`（含槽 id）已经就位。
    pending_supers: Vec<(String, String, String)>,
    /// 宏展开的序号（`___macroN`，与两个原生后端同一套卫生性约定）。
    macro_seq: u32,
    /// 重载表：把「声明」与「调用点」都映射到产物里的唯一名字。
    overloads: crate::overload::Overloads,
    /// 调用点的实参类型（重载决议要用）。`Lowerer::new` 直接构造时为空。
    typer: Option<crate::check::CallTyper>,
    /// 待合并的 extend：(目标类型名, 方法列表)。
    ///
    /// extend 可能出现在类型声明之后，所以先攒着，等所有类型降完再合并进去。
    pending_extends: Vec<(String, Vec<crate::ir::MethodDef>)>,
    /// 已知类型的字段名：类型名 → 字段名列表。
    ///
    /// extend 的方法体里裸字段名要按**目标类型**的字段登记，而 extend 可能在类型
    /// 声明之前出现——所以要有一份预先扫好的字段表（`scan_type_fields`）。
    type_fields: HashMap<String, Vec<String>>,
    /// 类 / 记录的构造实参**该按什么顺序落位**：类型名 → 字段名（按构造实参的语义顺序）。
    ///
    /// 与 `type_fields` 的区别是**顺序**：那张表是「方法体里哪些裸名算字段」，
    /// 顺序无关；这张表是「`P(y: 2, x: 1)` 的实参各自落到第几格」，顺序就是语义。
    ///
    /// 类的头部构造字段（`class P(let x: Integer, let y: Integer)`）只存在于源码切片里，
    /// 必须走 `class_header_fields` 才拿得到；记录字段在 type-body 上。
    /// 构造实参在下降期按它重排，生成侧就能继续「按位置对应字段」。
    construct_fields: HashMap<String, Vec<String>>,
    /// 类 → 父类名（单继承，`class Dog extends Animal` 的 `Animal`）。
    ///
    /// 必须在预扫描里就收齐（而不是等 `lower_type_decl` 走到那个类）：
    /// 布局要拼父类链、继承方法的字段引用要查父类的字段类型，而这些查询
    /// 都可能发生在**父类被下降之前**。
    class_bases: HashMap<String, String>,
    /// 已知的全局槽（用来判断一次访问是不是全局访问）。
    global_slots: HashSet<SymbolId>,
    /// 已知的类型名（record / class / interface）：调用这些名字是构造，不是函数调用。
    type_names: HashSet<String>,
    /// union 变体名 → 声明它的 union 别名（`Attack` → `Action`）。
    ///
    /// 为什么下降期就要有这张表：解释器的相等是**严格相等**（比 `Value` 枚举本身，
    /// `Value::Variant("Attack") != Value::Int(0)`），而两个后端里 union 与整数
    /// **同形**（`hi_int` / `i64`）——唯一的区分渠道是 MIR 的 `Ty::Named("Action")`。
    /// 不登记的话 `let a = Attack` 的槽类型是 `Unknown`，后端只能把「变体名模式」
    /// 一律当成枚举编号比较，于是 `switch 0 { Attack => … }` 静默命中。
    ///
    /// 表源是 AST 的 `UnionType`（成员名 + 别名），见 `lower_module` 的预扫描。
    variant_unions: HashMap<String, String>,
    /// 这些槽里存的是闭包 → 调用它们时要生成 `Callee::Closure`。
    ///
    /// 允许多个槽指向同一个 id：`let g = f` 是**值拷贝**（语义见
    /// `note_closure_binding`），`g` 有自己的槽，但装的是同一个闭包字面量。
    /// 调用点必须带着**自己的槽**进 MIR（`Callee::Closure { id, slot }`），
    /// 否则别名会去读原始绑定的槽。
    closure_slots: HashMap<SymbolId, crate::ir::ClosureId>,
    /// 未标注返回类型的**顶层函数**结算后的返回类型（键是节点起始 token）。
    ///
    /// 为什么要在下降前一次性算好：无返回标注的函数，其 void 判定会互相参照
    /// （`fn a() { b() }` 的签名取决于 `b` 是不是 None），而 `lower` 按源码顺序走，
    /// 定义在前的那条压根看不到后面的函数。旧路径也踩过同一个坑：`8883c97` 修前向
    /// 调用时，「原型按预登记表算、定义按已结算表再算一次」直接得到两种返回类型，
    /// C 侧报 `conflicting types`。MIR 只有一份 `Function`，所以这里只要求
    /// **结算结果与声明顺序无关**——见 `settle_unannotated_returns`。
    unannotated_returns: HashMap<usize, Ty>,
    /// 「函数当值」的顶层函数形状表：折叠名 → 形状。
    ///
    /// 这是「函数当值」在下降期唯一需要的新信息。`let f = add` 走路线 A：
    /// 把 `add` 包成一个**零捕获闭包**（体就是调 `add`），于是调用、别名、
    /// 两个后端全部复用已有的闭包机制，不需要新增 MIR 变体。
    ///
    /// 包装体的形状必须与 `add` 本人一致：形参类型决定 C 侧的形参宽度，
    /// 返回类型决定闭包的返回类型。没有这张表就只能猜，而猜错是「产物能过编译、
    /// 但把指针当整数读」那一类静默错误。
    fn_value_sigs: HashMap<String, FnValueSig>,
    /// 有多个重载的函数名：函数值没有实参可供决议重载，只能明确报错。
    fn_value_overloaded: HashSet<String>,
    /// 已经生成的包装闭包：折叠名 → 闭包 id。
    ///
    /// 同一个函数在多处被当值引用时复用同一份包装：形状只由函数签名决定，
    /// 每处新建一份只会让产物里多出 N 个逐字相同的 `hi_lam_N`。
    fn_value_closures: HashMap<String, crate::ir::ClosureId>,
    /// 包装闭包 id → 源码里的函数名（只用于元数不符时的报错文案）。
    ///
    /// 生成侧对闭包元数不符的报错带内部符号（`hi_lam_3 需要 2 个实参`），
    /// 对 `let f = add; f(1)` 这种写法毫无帮助，所以在下降期就按源码名报。
    fn_value_closure_names: HashMap<u32, String>,
    /// 宏定义表（名字 → 宏声明节点）。
    ///
    /// 宏在**生成期**才展开（`meta.rs` 被两个后端各调一次），不是 AST 层；
    /// 所以下降要自己收集定义、自己展开，与解释器走同一条 `meta::expand`。
    macro_defs: HashMap<String, Node>,
    /// 调用后**没有值**的函数名（`print` / `write` 之外的用户函数 + 无标注 void 函数）。
    ///
    /// 判据来源是 `check::expr_is_unit_call` 与 `check::unannotated_void_fns`——
    /// `lower_branch` 判定「分支是值还是语句」时要用同一份表，不能自己另推一套。
    void_call_names: HashSet<String>,
    /// 产物函数名 → 形参默认值（与声明顺序一一对应，没有默认值的格是 `None`）。
    ///
    /// 默认值在**调用点**求值（见 `collect_referenced_names` 的注释与 `ir.rs`
    /// 的下降计划）：调用点省略了形参，就在这里取那个表达式、降到调用点所在的
    /// 上下文里求值。签名本身来自 `check::signature_of`（必填 / 总数 / 名字 /
    /// 有没有默认值只有它一份实现），这里只额外持有「默认值表达式是哪个节点」。
    fn_param_defaults: HashMap<String, FnDefaults>,
}

/// 一个函数的默认值材料：`check::signature_of` 的结果 + 每个形参的默认值表达式。
#[derive(Debug, Clone)]
struct FnDefaults {
    signature: crate::check::Signature,
    /// 与 `signature.total` 等长：第 i 格是该形参声明的默认值表达式。
    exprs: Vec<Option<Node>>,
}

/// 内建成员的形参表：`check::Signature`（必填 / 总数 / 名字 / 有无默认值）
/// 加每个形参的默认值（已降成 MIR 值）。
///
/// 与 [`FnDefaults`] 的差别只有一处：内建的默认值来自 `docs/stdlib` 的签名
/// **原文**（`stdlib_members` 是它的生成物），所以是已经落好的 `Value`，
/// 没有 AST 节点可降。
#[derive(Debug, Clone)]
struct BuiltinSignature {
    signature: crate::check::Signature,
    /// 与 `signature.total` 等长：第 i 格是该形参的默认值。
    defaults: Vec<Option<Value>>,
}

/// 「函数当值」需要一个顶层函数的什么信息（路线 A 的包装闭包按它生成）。
#[derive(Debug, Clone)]
struct FnValueSig {
    /// 产物里的函数名（重载 mangling 之后；单条声明就是原名）。
    output: String,
    /// 形参：(名字, 类型)。名字进包装闭包的 C 形参名，类型决定宽度。
    params: Vec<(String, Ty)>,
    /// 返回类型（有标注用标注，没标注用 `settle_unannotated_returns` 的结算值）。
    ret: Ty,
    /// 有 `by ref` 形参：包装闭包没法把地址语义透传过去（闭包按值传参），明确拒绝。
    by_ref: bool,
    /// 是不是用户写的入口 `main`（无参）：它的体被内联进入口，没有可调用的独立函数。
    entry: bool,
    /// 是不是 `extern fn`（ADR 0043）：宿主提供的函数，**不能当函数值传**。
    extern_ffi: bool,
}

impl<'a> Lowerer<'a> {
    pub fn new(src: &'a str, tokens: &'a [Token]) -> Self {
        Self::new_with_root(src, tokens, None)
    }

    /// 带 AST 根节点的构造：重载名编码要用它建 `Overloads` / `CallTyper`。
    pub fn new_with_root(src: &'a str, tokens: &'a [Token], root: Option<&'a crate::parser::Node>) -> Self {
        Self {
            src,
            tokens,
            program_root: root,
            scopes: vec![HashMap::new()],
            next_symbol: 0,
            closures: Vec::new(),
            captures: Vec::new(),
            capture_depths: Vec::new(),
            macro_defs: HashMap::new(),
            unannotated_returns: HashMap::new(),
            comptime_ids: HashMap::new(),
            next_comptime_id: 0,
            temp_seq: 0,
            in_function: 0,
            globals_used_in_functions: HashSet::new(),
            method_field_refs: Vec::new(),
            method_owner: None,
            class_own_methods: HashMap::new(),
            interface_methods: HashMap::new(),
            class_implements: HashMap::new(),
            pending_supers: Vec::new(),
            macro_seq: 0,
            // 没有 root 时用空表（单测里 `Lowerer::new` 直接构造的场景）。
            overloads: root
                .map(crate::overload::Overloads::from_root)
                .unwrap_or_default(),
            typer: root.map(crate::check::CallTyper::new),
            pending_extends: Vec::new(),
            type_fields: HashMap::new(),
            construct_fields: HashMap::new(),
            class_bases: HashMap::new(),
            global_slots: HashSet::new(),
            type_names: HashSet::new(),
            variant_unions: HashMap::new(),
            closure_slots: HashMap::new(),
            fn_value_sigs: HashMap::new(),
            fn_value_overloaded: HashSet::new(),
            fn_value_closures: HashMap::new(),
            fn_value_closure_names: HashMap::new(),
            fn_param_defaults: HashMap::new(),
            void_call_names: HashSet::new(),
        }
    }

    /// 把整棵 AST 下降成 MIR。
    pub fn lower_module(&mut self, root: &Node) -> R<Mir> {
        let mut mir = Mir::default();
        let mut script: Vec<Stmt> = Vec::new();
        // 未标注返回类型的函数必须在**按源码顺序下降之前**全体结算一次：
        // `fn a() { b() }` 的返回类型取决于定义在它后面的 `b`。见字段注释。
        let settled = self.settle_unannotated_returns(root);
        self.unannotated_returns = settled;
        // 「调用后没有值」的用户函数名：`lower_branch` 判「分支是值还是语句」要用它。
        // 判据与 `check::expr_is_unit_call` 同一份（无标注 void 函数的固定点结算），
        // 这里只是把「节点起始 token」投影成「函数名」。
        {
            let voids = crate::check::unannotated_void_fns(root);
            let mut all: Vec<&Node> = Vec::new();
            crate::check::collect_fn_nodes(root, &mut all);
            for node in all {
                // 只收**有返回标注且是 None**、或**无标注且判定为 void** 的。
                // 有标注 -> Integer 的函数即使被误收也进不来（它不在 voids 里、也不是 None）。
                let annotated_none = node
                    .children
                    .iter()
                    .find(|child| {
                        matches!(
                            child.kind,
                            NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                        )
                    })
                    .map(|child| matches!(Self::ty_of_annotation(child), Ty::NoneTy))
                    .unwrap_or(false);
                if annotated_none || voids.contains(&node.start) {
                    if let Some(name) = node.text.as_deref() {
                        self.void_call_names.insert(crate::overload::canonical_fn_name(name));
                        self.void_call_names.insert(name.to_string());
                    }
                }
            }
        }
        // 先扫一遍类型的字段名：extend 可能在类型声明之前出现，它需要这份表。
        for item in &root.children {
            if matches!(
                item.kind,
                NodeKind::Record | NodeKind::Class | NodeKind::Interface
            ) {
                if let Some(name) = item.text.clone() {
                    let mut fields = Vec::new();
                    if let Some(body) = item
                        .children
                        .iter()
                        .find(|child| child.kind == NodeKind::Block)
                    {
                        for entry in &body.children {
                            if matches!(entry.kind, NodeKind::Field | NodeKind::Decl) {
                                if let Some(field) = entry.text.clone() {
                                    fields.push(field);
                                }
                            }
                        }
                    }
                    // 类的**头部构造字段**（`class C(let value: Integer)`）不在 type-body
                    // 里，AST 也只把它留在源码切片中。漏掉它们，
                    // `extend C { fn show() => value }` 里的裸 `value` 就解析不到——
                    // 报「未定义的变量 value」，而 `extend` 同形的记录却能过。
                    if item.kind == NodeKind::Class {
                        for (field, _ty, _mutable) in self.class_header_fields(item) {
                            fields.push(field);
                        }
                    }
                    self.type_fields.insert(name, fields);
                }
            }
        }
        // 具名类型的**字段顺序**（类含父类链，记录只有自己）——构造实参落位与
        // 两个后端的布局共用这一份顺序，不允许各推一次。
        //
        // 为什么必须在这里就定：构造实参在 `lower_call` 里重排，而 `lower_call`
        // 按源码顺序运行；类可以声明在构造之后（甚至只在源码后面），那时
        // `mir.types` 里还没有它。预扫一遍就没有这个前后依赖。
        //
        // 三件事一起在这里定：
        // - `class_bases`：类 → 父类名（单继承）。布局拼父类链、字段类型查父类
        //   都要它，而这些查询可能发生在父类被下降之前。
        // - `type_fields`：方法体里哪些裸名算字段（extend 需要；顺序无关）。
        // - `construct_fields`：构造实参该按什么顺序落位（顺序**就是**语义）。
        //
        // 顺序规则：**父类链在前、子类自己的字段在后**（Swift / Kotlin 的单继承口径）。
        // 记录没有继承，就是体里的声明顺序。
        for item in &root.children {
            if !matches!(item.kind, NodeKind::Record | NodeKind::Class | NodeKind::Interface) {
                continue;
            }
            let Some(name) = item.text.clone() else {
                continue;
            };
            let mut fields: Vec<String> = Vec::new();
            // 类的头部构造字段（`class C(let value: Integer)`）不在 type-body 里，
            // AST 也只把它留在源码切片中，必须走 `class_header_fields`。
            if item.kind == NodeKind::Class {
                for (field, _ty, _mutable) in self.class_header_fields(item) {
                    fields.push(field);
                }
            }
            if let Some(body) = item
                .children
                .iter()
                .find(|child| child.kind == NodeKind::Block)
            {
                for entry in &body.children {
                    if matches!(entry.kind, NodeKind::Field | NodeKind::Decl) {
                        if let Some(field) = entry.text.clone() {
                            fields.push(field);
                        }
                    }
                }
            }
            // 单继承：`extends` 子节点下只取**第一个**类型名（与 `lower_type_decl`
            // 同一口径，那边也是 `.children.first()`）。
            let base = item
                .children
                .iter()
                .find(|child| child.kind == NodeKind::Extends)
                .and_then(|child| child.children.first())
                .and_then(|ty| ty.text.clone());
            if let Some(base) = &base {
                self.class_bases.insert(name.clone(), base.clone());
            }
            self.type_fields.insert(name.clone(), fields.clone());
            self.construct_fields.insert(name, fields);
        }
        // 类 → 自己声明的方法名（`super` 决议在下降期要用）。
        //
        // 与 `class_bases` 同一批预扫描、同一个理由：类可以声明在调用点之后，
        // 而 `Dog::describe` 里的 `super.describe()` 在下降那一刻就要知道
        // 「Animal 有没有 describe」。只收类自己的方法——继承来的不算：
        // `super` 找的是「父类**声明**的那一份」。
        for item in &root.children {
            if item.kind != NodeKind::Class {
                continue;
            }
            let Some(name) = item.text.clone() else {
                continue;
            };
            let mut methods: Vec<String> = Vec::new();
            if let Some(body) = item
                .children
                .iter()
                .find(|child| child.kind == NodeKind::Block)
            {
                for entry in &body.children {
                    if entry.kind == NodeKind::Fn {
                        if let Some(method) = entry.text.clone() {
                            methods.push(method);
                        }
                    }
                }
            }
            self.class_own_methods.insert(name, methods);
        }
        // 接口 → 自己声明的方法（名字, 有没有默认实现），以及类 / 记录 → implements 清单。
        //
        // 与上面 `class_own_methods` 同一批预扫描、同一个理由：接口和实现关系都可能
        // 声明在**调用点之后**，而方法体里的裸名在下降那一刻就要决议。
        //
        // 「有没有默认实现」的判据与解释器一字不差（eval.rs 里 `find_method` 的
        // `has_body`）：除形参与类型注解之外还有别的子节点——那才是有函数体的方法。
        for item in &root.children {
            if item.kind != NodeKind::Interface {
                continue;
            }
            let Some(name) = item.text.clone() else {
                continue;
            };
            let mut methods: Vec<(String, bool)> = Vec::new();
            if let Some(body) = item
                .children
                .iter()
                .find(|child| child.kind == NodeKind::Block)
            {
                for entry in &body.children {
                    if entry.kind != NodeKind::Fn {
                        continue;
                    }
                    let Some(method) = entry.text.clone() else {
                        continue;
                    };
                    let has_body = entry.children.iter().any(|child| {
                        !matches!(
                            child.kind,
                            NodeKind::Param | NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                        )
                    });
                    methods.push((method, has_body));
                }
            }
            self.interface_methods.insert(name, methods);
        }
        for item in &root.children {
            if !matches!(item.kind, NodeKind::Class | NodeKind::Record) {
                continue;
            }
            let Some(name) = item.text.clone() else {
                continue;
            };
            let implemented: Vec<String> = item
                .children
                .iter()
                .filter(|child| child.kind == NodeKind::Implements)
                .flat_map(|child| child.children.iter())
                .filter_map(|ty| ty.text.clone())
                .collect();
            if !implemented.is_empty() {
                self.class_implements.insert(name, implemented);
            }
        }
        // 同时收 `extend` 块追加到类上的方法：解释器 `find_method_on_parent` 在
        // 类方法之后会继续查 `extensions`，`super` 因此也能落到 extend 方法上。
        // 这里不收，`super` 的决议就比解释器窄一档——而窄的那一档是**静默**的
        // （报「父类链上没有方法」，看起来像用户的错）。
        for item in &root.children {
            if item.kind != NodeKind::Extend {
                continue;
            }
            let Some(target) = item.text.clone() else {
                continue;
            };
            let Some(body) = item
                .children
                .iter()
                .find(|child| child.kind == NodeKind::Block)
            else {
                continue;
            };
            let entry = self.class_own_methods.entry(target).or_default();
            for child in &body.children {
                if child.kind == NodeKind::Fn {
                    if let Some(method) = child.text.clone() {
                        entry.push(method);
                    }
                }
            }
        }
        // 父类字段拼进子类：沿 `extends` 链从**最上层往下**累积。
        //
        // 顺序就是「祖先在前、后代在后」，于是「第 index 个字段」在父类与子类里
        // 是同一个含义——两个后端按位置拼 `(Dog){ .name = … }` 才对得上。
        // 先算深度再按深度排序，保证父类一定排在子类之前（源码里子类可以写在
        // 父类前面，那个顺序不能当成层次）。
        let class_names: Vec<String> = self
            .class_bases
            .keys()
            .cloned()
            .collect();
        let mut depth_of: HashMap<String, usize> = HashMap::new();
        for name in &class_names {
            let mut depth = 0usize;
            let mut seen = HashSet::new();
            let mut current = self.class_bases.get(name).cloned();
            while let Some(base) = current {
                if !seen.insert(base.clone()) {
                    // 继承环：截断即可（与 `Mir::extends_chain` 的 `seen` 同口径）。
                    break;
                }
                depth += 1;
                current = self.class_bases.get(&base).cloned();
            }
            depth_of.insert(name.clone(), depth);
        }
        let mut ordered = class_names.clone();
        ordered.sort_by_key(|name| depth_of.get(name).copied().unwrap_or(0));
        for name in ordered {
            // 祖先已经拼好了（按深度排序保证）。
            let Some(base) = self.class_bases.get(&name).cloned() else {
                continue;
            };
            let inherited = self.construct_fields.get(&base).cloned().unwrap_or_default();
            let own = self.construct_fields.get(&name).cloned().unwrap_or_default();
            let mut merged: Vec<String> = inherited;
            for field in own {
                // 子类重复声明同名构造字段（`class Dog(let name: Text) extends Animal(name: name)`）：
                // 保留父类那一格的位置，**不重复添加**。字段只有一个，位置由祖先定。
                if !merged.contains(&field) {
                    merged.push(field);
                }
            }
            self.construct_fields.insert(name, merged);
        }
        // 先扫类型名：调用一个类型名是**构造**，不是函数调用。
        for item in &root.children {
            if matches!(
                item.kind,
                NodeKind::Record | NodeKind::Class | NodeKind::Interface
            ) {
                if let Some(name) = item.text.clone() {
                    self.type_names.insert(name);
                }
            }
        }
        // 先收宏定义：宏可能在任意位置被调用，先扫一遍最稳妥。
        for item in &root.children {
            if item.kind == NodeKind::Macro {
                if let Some(name) = item.text.clone() {
                    self.macro_defs.insert(name, item.clone());
                }
            }
        }
        // 先收 union 声明：`type Action = Attack | Defend`。
        //
        // 变体名与整数在两个后端里同形，解释器却按 `Value::Variant` / `Value::Int`
        // 严格区分；要把这条区分带进 MIR，先得知道「哪些名字是变体、属于哪个
        // union」——AST 里只有 `UnionType` 的成员带着这个信息（别名的文本由
        // `parser::parse_type_alias` 填进 `UnionType.text`）。
        for item in &root.children {
            if item.kind != NodeKind::TypeAlias {
                continue;
            }
            let Some(union) = item
                .children
                .iter()
                .find(|child| child.kind == NodeKind::UnionType)
            else {
                continue;
            };
            let Some(alias) = union.text.clone() else {
                continue;
            };
            for member in &union.children {
                if let Some(variant) = member.text.clone() {
                    self.variant_unions.insert(variant, alias.clone());
                }
            }
        }
        // 用户写的 `main`（无参）**不是普通函数**：旧直译在 `cbackend:1588`
        // 把它的函数体内联进入口，解释器在顶层语句之后调用它（`run_entry_main`）。
        // MIR 路径若也把它当普通函数发射，产物里就会有两个入口：LLVM 报
        // `invalid redefinition of function 'main'`，C 报 `conflicting types`。
        // 判据与两个直译后端同一份：**第一条无参的 `main`**（有参的不是入口）。
        let user_main = Self::user_main_position(root);
        // 形参默认值的表同样要在下降**之前**收齐：`greet(...)` 完全可以写在
        // `fn greet` 之前，调用点那时还没有签名可查。
        self.collect_fn_defaults(root);
        // 「函数当值」的形状表要在按源码顺序下降**之前**建好：`let f = add` 完全可以
        // 写在 `fn add` 之前，而下降是顺序走的。
        let (fn_value_sigs, fn_value_overloaded) = self.fn_value_table(root, user_main);
        self.fn_value_sigs = fn_value_sigs;
        self.fn_value_overloaded = fn_value_overloaded;
        let mut user_main_body: Option<(Block, Ty)> = None;
        for (position, item) in root.children.iter().enumerate() {
            match item.kind {
                NodeKind::Fn => {
                    let mut function = self.lower_fn(item)?;
                    if Some(position) == user_main {
                        // 函数体留作入口（见下面合成 `$script`），函数本身不进 functions。
                        let body = std::mem::take(&mut function.body);
                        user_main_body = Some((body, function.ret));
                    } else {
                        mir.functions.push(function);
                    }
                }
                // 顶层变量：进 globals，**同时**把初值降成入口里的一条赋值。
                //
                // 只登记 GlobalVar 会丢掉初值——那不只是少个初始化，
                // 初值表达式里的 lambda / 调用 / 内建都会被整个跳过（实测 09-lambdas 因此 0 闭包）。
                NodeKind::Decl => {
                    let mut global = self.lower_global(item)?;
                    let slot = global.slot;
                    let init = item
                        .children
                        .iter()
                        .rev()
                        .find(|child| {
                            !matches!(
                                child.kind,
                                NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                            )
                        })
                        .map(|child| self.lower_value(child))
                        .transpose()?;
                    // 没有声明注解时，`GlobalVar.ty` 必须按初值**形状**补上：
                    // 两个后端都拿它当「模块级槽的权威类型」（`ir_to_c` 直接
                    // `ctype(global.ty)` 发 `static T name;`，`ir_to_llvm` 的
                    // `module_slot_ir_type` 也先看它）。留 `Unknown` 的后果实测是
                    // `var primes = [ ... n ]` 被发成 `static hi_int primes;`，
                    // 于是 `primes.items[j]` 报「base type 'hi_int' is not a
                    // structure or union」——列表字面量的元素类型其实一直是确定的，
                    // 只是没被搬到 `GlobalVar.ty` 上。`746bd9d`/`adf6f00` 修的是
                    // **有注解**时的丢失，这里是**没有注解**时根本没登记。
                    //
                    // 只补「形态能确定」的那部分（与 `literal_init_ty` 同一套判据）：
                    // 初值是调用 / 闭包时保持 `Unknown`，不在这里猜。
                    if matches!(global.ty, Ty::Unknown) {
                        if let Some(inferred) = init
                            .as_ref()
                            .and_then(|value| Self::literal_init_ty(value, &self.variant_unions))
                        {
                            global.ty = inferred;
                        }
                    }
                    mir.globals.push(global);
                    if let Some(value) = init {
                        // 初值是闭包时登记槽 → id：后续 `add(2, 3)` 要认成闭包调用。
                        self.note_closure_binding(slot, &value);
                        script.push(Stmt::Assign {
                            target: Place::Slot(slot),
                            op: None,
                            value,
                            origin: self.origin_of(item),
                        });
                    }
                }
                // 其余顶层语句：脚本式程序没有 main，它们构成隐式入口。
                NodeKind::ExprStmt | NodeKind::If | NodeKind::While | NodeKind::For
                | NodeKind::Switch | NodeKind::Block => {
                    script.push(self.lower_stmt(item)?);
                }
                // 声明类节点只登记到符号表，不进 IR 主体（见 0033 的 NODE_KIND_PLAN）。
                NodeKind::Class | NodeKind::Record | NodeKind::Interface => {
                    let layout = self.lower_type_decl(item)?;
                    mir.types.push(layout);
                }
                // `extend User { fn greet() ... }`：给已有类型追加方法。
                //
                // 之前 Extend 落在 DeclOnly 里被整个跳过——extend 方法因此根本不在 MIR 中，
                // 生成侧只会报「不支持该类型上的方法」。
                NodeKind::Extend => {
                    let (target, methods) = self.lower_extend(item)?;
                    self.pending_extends.push((target, methods));
                }
                NodeKind::Module
                | NodeKind::Namespace
                | NodeKind::Using
                | NodeKind::Import
                | NodeKind::TypeAlias
                | NodeKind::Test
                | NodeKind::Macro
                | NodeKind::DecorationSet
                | NodeKind::Transaction => {}
                NodeKind::View => {
                    return Err(self.err(item, crate::check::RESERVED_VIEW_MESSAGE));
                }
                _ => return Err(self.unsupported(item)),
            }
        }
        // 回填「是否被函数引用过」：这个决策在下降时统计，不在生成时再扫一遍 AST。
        let used = std::mem::take(&mut self.globals_used_in_functions);
        for global in &mut mir.globals {
            global.referenced_by_function = used.contains(&global.slot);
        }
        // 入口：顶层语句构成隐式入口，用户 `main` 的函数体**内联**在它后面。
        //
        // 合成一个名为 `$script` 的函数并标记为 entry。两种情况都走这里：
        // - 只有顶层语句（脚本式程序）→ `main` 为空；
        // - 有用户 `main`（无参）→ 它的体接在顶层语句之后（与旧直译
        //   `cbackend.rs` 的 `emit_user_main_body` / 解释器 `run_entry_main` 同序）。
        //
        // 入口的返回类型只保留「退出码」这一种含义：旧直译只把 `-> Integer` 的
        // 块尾值 / 显式 return 值当进程退出码，其余（未标注、None、其它类型）
        // 一律 void 语义。这里就按这条归一到 NoneTy，后端不必各自再判一次。
        if !script.is_empty() || user_main_body.is_some() {
            let (mut stmts, tail, ret) = match user_main_body {
                Some((body, ret)) => (body.stmts, body.tail, ret),
                None => (Vec::new(), None, Ty::NoneTy),
            };
            script.append(&mut stmts);
            let ret = if matches!(ret, Ty::Int) { Ty::Int } else { Ty::NoneTy };
            mir.entry = Some(mir.functions.len());
            mir.functions.push(crate::ir::Function {
                name: "$script".to_string(),
                params: Vec::new(),
                ret,
                body: Block {
                    stmts: script,
                    tail,
                },
                by_ref_params: Vec::new(),
                ffi: None,
                ffi_symbol: None,
                origin: Origin::default(),
            });
        }
        mir.closures = std::mem::take(&mut self.closures);
        // 合并 extend：把追加的方法并到目标类型的方法表里。
        //
        // **必须排在 `super` 的物化之前**：解释器的 `find_method_on_parent` 在类方法
        // 之后会继续查 `extensions`，所以 `super` 也能落到 extend 方法上。物化阶段
        // 从 `layout.methods` 取父类版本，extend 还没并进来的话那份根本取不到——
        // 实测会报「下降期指向 Base，Mir::super_target 指向 None」（那条一致性检查
        // 正是为这类顺序错误准备的）。
        for (target, methods) in std::mem::take(&mut self.pending_extends) {
            if let Some(layout) = mir.types.iter_mut().find(|layout| layout.name == target) {
                for method in methods {
                    // 同名方法以 extend 为准（后写的覆盖先写的）。
                    layout.methods.retain(|existing| existing.name != method.name);
                    layout.methods.push(method);
                }
            }
        }
        // `super` 的物化：把父类那份方法按**子类 self** 复制到子类上。
        //
        // 排在 extend 合并之后：那时父类的 `MethodDef`（含槽 id、含 extend 追加的
        // 方法）都在 `mir.types` 里，决议与复制都只需要这一份数据。
        self.materialize_super_methods(&mut mir)?;
        // 把临时序号的水位交给生成阶段，避免两套计数器撞名。
        mir.temp_watermark = self.temp_seq;
        // 槽类型：把「能从初值形态确定」的那部分填进 MIR。
        //
        // 这条规则原先只在生成器里（`ir_to_c::infer_value_ctype`），而两个原生后端
        // 各自都有一份等价实现。搬进 MIR 之后，后端只需查表——搬不动的部分留空，
        // 由后端按自己的表示补齐。
        Self::fill_slot_types(&mut mir, &self.variant_unions);
        // 名字编码：**恰好一次**，在 IR 之后、后端之前（0033 D5）。
        //
        // 两个原生后端原来各调一次 `names::encode_tree(&mut parsed.root)`——在 AST 上编码。
        // MIR 路径没有 AST 可编码，于是 `ir_to_c` 生成出了 `int is-even(...)`
        // （C 里的非法标识符）。
        //
        // 放在这里而不是生成器内部的原因：`encode_ident` **不是幂等**的
        // （`is-even` → `is_even` → `is__even`），套两次就错。放一处才安全。
        Self::encode_mir_names(&mut mir);
        // 行号表：换行符的字节偏移（升序），供生成侧算真实行号。
        mir.source_lines = self
            .src
            .bytes()
            .enumerate()
            .filter(|(_, byte)| *byte == b'\n')
            .map(|(offset, _)| offset)
            .collect();
        Ok(mir)
    }

    // ---- 类型布局与模块级变量 ----

    /// `record P { x: Integer }` / `class C(let n: Integer) { var count: Integer }` /
    /// `interface I { fn m() -> T }`，以及它们的 `implements` / `extends` 修饰。
    ///
    /// AST 形状（实测）：
    ///
    /// ```text
    /// Record Point record Point {
    ///   Block type-body
    ///     Field x x: Integer      // 无 let/var 的字段是 Field（记录默认不可变）
    ///       Type Integer Integer
    /// Class Counter class Counter(let n: Integer) {
    ///   Block type-body
    ///     Decl count var count: Integer   // 带 var / let 的字段是 Decl
    /// Record Circle implements Shape {
    ///   Implements implements Shape       // Type 子节点承载体名字
    ///   Block type-body { r: Number }
    /// ```
    /// `class C(let a: Integer, var b: Text)` **头部构造字段**：(名字, 类型文本, 是否 var)。
    ///
    /// 这些字段在 AST 里没有子节点：`node.text` 只有类名，字段只存在于**源码切片**里
    /// （parser 把完整签名留在了 token 区间内）。两处要用它：
    ///
    /// 1. 类型布局（`lower_type_decl`）——不在 `TypeLayout.fields` 里就没有布局；
    /// 2. extend 的字段预扫（`type_fields`）——漏了它们，
    ///    `extend C { fn show() => value }` 里裸写的 `value` 解析不到，
    ///    报「未定义的变量 value」，而同样写法的 `extend Tag`（记录，字段在 type-body 里）却能过。
    ///
    /// 只看**第一个 `{` 之前**：类体里的方法也有括号（`fn show(n: Integer)`），
    /// 整段切片找第一个 `(` 会把方法形参当成构造字段。
    fn class_header_fields(&self, node: &Node) -> Vec<(String, String, bool)> {
        if node.kind != NodeKind::Class {
            return Vec::new();
        }
        let span = self.span_of(node);
        let slice = self.src.get(span.start..span.end).unwrap_or_default();
        let header = match slice.find('{') {
            Some(brace) => &slice[..brace],
            None => slice,
        };
        let Some(open) = header.find('(') else {
            return Vec::new();
        };
        let Some(close) = header[open..].find(')') else {
            return Vec::new();
        };
        let inner = &header[open + 1..open + close];
        let mut fields = Vec::new();
        // 按**顶层**逗号切分：`Map<Text, Integer>` 里的逗号不是字段分隔符。
        // 以前直接 `split(',')`，`class C(let m: Map<Text, Integer>)` 被切成
        // `let m: Map<Text` 与 ` Integer` 两段——前者类型文本不完整（泛型解析
        // 不出来，按未知具名类型落成整数），后者没有冒号被静默丢掉。
        // 记录字段走 AST 没有这个问题；类头字段只有文本，切分规则得自己带。
        for piece in Self::split_header_fields(inner) {
            let piece = piece.trim();
            let (mutable, rest) = match piece.strip_prefix("var ") {
                Some(rest) => (true, rest),
                None => (false, piece.strip_prefix("let ").unwrap_or(piece)),
            };
            let Some((field_name, ty_text)) = rest.split_once(':') else {
                continue;
            };
            let field_name = field_name.trim();
            if field_name.is_empty() {
                continue;
            }
            fields.push((
                field_name.to_string(),
                ty_text.trim().to_string(),
                mutable,
            ));
        }
        fields
    }

    /// 类头构造字段列表按**顶层**逗号切成若干段（`let a: Text, var b: Integer`）。
    ///
    /// `<>` / `()` / `[]` 里的逗号不是字段分隔符：`Map<Text, Integer>` 切开后
    /// 两段都解析不成合法类型，字段会静默落成整数布局。
    fn split_header_fields(text: &str) -> Vec<&str> {
        let mut pieces = Vec::new();
        let mut depth = 0i32;
        let mut start = 0usize;
        for (index, ch) in text.char_indices() {
            match ch {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth -= 1,
                ',' if depth <= 0 => {
                    pieces.push(&text[start..index]);
                    start = index + 1;
                }
                _ => {}
            }
        }
        pieces.push(&text[start..]);
        pieces
    }

    fn lower_type_decl(&mut self, node: &Node) -> R<crate::ir::TypeLayout> {
        let name = node
            .text
            .clone()
            .ok_or_else(|| self.err(node, "类型声明缺少名字"))?;
        let is_class = node.kind == NodeKind::Class;
        let is_interface = node.kind == NodeKind::Interface;
        let mut fields = Vec::new();
        let mut methods = Vec::new();
        let mut pending_methods: Vec<Node> = Vec::new();
        // 类头部的构造字段：`class Circle(let radius: Number, let name: String)`。
        //
        // 这些字段在 AST 里**没有子节点**（`parse` 的输出里 Class 只有 type-body），
        // 它们只存在于 `node.text`。不解析出来，TypeLayout.fields 就是空的——
        // 布局、构造、方法体里的 `self.field` 全都无从生成。
        // text 是权威来源（parser 完整记下了签名），所以从这里取，而不是猜。
        if is_class {
            for (field_name, ty_text, mutable) in self.class_header_fields(node) {
                fields.push(crate::ir::FieldDecl {
                    name: field_name,
                    ty: Self::ty_of_text(&ty_text),
                    mutable,
                    origin: self.origin_of(node),
                });
            }
        }
        if let Some(body) = node
            .children
            .iter()
            .find(|child| child.kind == NodeKind::Block)
        {
            // 类头部的构造字段 `class C(let n: Integer)` 在 node.text 里，
            // 真正的字段在 type-body 的 Field / Decl 子节点上。
            for item in &body.children {
                match item.kind {
                    NodeKind::Field => {
                        let field_name = item
                            .text
                            .clone()
                            .ok_or_else(|| self.err(item, "字段缺少名字"))?;
                        fields.push(crate::ir::FieldDecl {
                            name: field_name,
                            ty: self.type_of_node(item),
                            mutable: false,
                            origin: self.origin_of(item),
                        });
                    }
                    NodeKind::Decl => {
                        let field_name = item
                            .text
                            .clone()
                            .ok_or_else(|| self.err(item, "字段缺少名字"))?;
                        let keyword = self.keyword_at(item.start);
                        fields.push(crate::ir::FieldDecl {
                            name: field_name.clone(),
                            ty: self.type_of_node(item),
                            mutable: keyword == "var",
                            origin: self.origin_of(item),
                        });
                    }
                    // 类 / 记录 extend / 接口里的方法：进方法表，不参与「字段布局」。
                    //
                    // 必须在**字段收集完之后**才降方法——方法体里的裸字段名要靠
                    // 字段清单登记进作用域。所以先占位、循环结束后再降。
                    NodeKind::Fn => {
                        pending_methods.push(item.clone());
                    }
                    _ => {}
                }
            }
        }
        // 字段清单齐了，现在才降方法体（裸字段名要查它）。
        // 每个方法单独分配字段槽——同一字段在不同方法里是不同的槽，
        // 生成阶段都落成 `self.<字段>`，语义等价。
        let field_names: Vec<String> = fields.iter().map(|field| field.name.clone()).collect();
        for method in &pending_methods {
            let placeholders: Vec<(SymbolId, String)> = field_names
                .iter()
                .map(|name| (SymbolId(u32::MAX), name.clone()))
                .collect();
            // `super` 要知道「当前这一层」是谁：方法所在的那个类。
            // 记录的 `extend` 方法没有父类链，`method_owner` 保持 None（那里写 super 会报错）。
            let saved_owner = std::mem::replace(&mut self.method_owner, Some(name.clone()));
            let lowered = self.lower_method_with_fields(method, &placeholders);
            self.method_owner = saved_owner;
            methods.push(lowered?);
        }
        let interfaces = node
            .children
            .iter()
            .filter(|child| child.kind == NodeKind::Implements)
            .flat_map(|child| child.children.iter())
            .filter_map(|ty| ty.text.clone())
            .collect();
        let extends = node
            .children
            .iter()
            .find(|child| child.kind == NodeKind::Extends)
            .and_then(|child| child.children.first())
            .and_then(|ty| ty.text.clone());
        Ok(crate::ir::TypeLayout {
            name,
            fields,
            interfaces,
            extends,
            is_class,
            is_interface,
            methods,
            origin: self.origin_of(node),
        })
    }

    /// `this.<字段>` 落到哪个槽：0006 的「方法体内字段直接可见（隐式 this）」的显式写法。
    ///
    /// `this` **不是变量**：下降从来没绑过它，唯一成立的形态就是方法体里的字段访问。
    /// 方法体降临时 `lower_method` 已经把目标类型的字段按原名 `declare` 进作用域，
    /// 于是 `this.x` 与裸 `x` 落到同一个槽，生成阶段照旧按 `method_field_refs`
    /// 落成 `self.x`。
    ///
    /// 判据必须是「这个槽确实是当前方法登记的字段槽」（`method_field_refs`）：
    /// 只按能否解析来认，方法体里同名的**全局变量**就会被 `this.x` 悄悄读出来。
    /// 方法体之外 `this` 仍然报「未定义的变量 this」。
    fn this_field_slot(&mut self, node: &Node) -> Option<SymbolId> {
        let base = node.children.first()?;
        if base.kind != NodeKind::Name || base.text.as_deref() != Some("this") {
            return None;
        }
        // Member 的 text 带前导点（`.x`）
        let field = node.text.clone()?.trim_start_matches('.').to_string();
        let slot = self.resolve(&field)?;
        if !self.method_field_refs.iter().any(|(known, _)| *known == slot) {
            return None;
        }
        self.resolve_and_capture(&field)
    }

    /// `extend User { fn greet() -> String => "hi {name}" }`。
    ///
    /// 返回 (目标类型名, 方法列表)。方法体里的裸字段名同样要按目标类型的字段登记，
    /// 但 extend 可能出现在类型声明**之后**，所以走 `pending_extends` 延后合并。
    fn lower_extend(&mut self, node: &Node) -> R<(String, Vec<crate::ir::MethodDef>)> {
        let target = node
            .text
            .clone()
            .or_else(|| {
                node.children
                    .iter()
                    .find(|child| child.kind == NodeKind::Name)
                    .and_then(|child| child.text.clone())
            })
            .ok_or_else(|| self.err(node, "extend 缺少目标类型"))?;
        // 目标类型不在本程序里：这批方法在合并阶段本来就挂不到任何 layout 上
        // （`mir.types` 里找不到同名 layout，整批丢掉），产物里根本没有它们。
        // 所以不要下降方法体：体内只能用到**这个类型之外无从知道**的字段
        // （`extend User { fn f() => this.name }` 里的 `this.name`），下降得到的
        // 「未定义的变量 this」指向方法体，而事实是「这条 extend 压根不生效」——
        // 报错位置与真正的问题对不上。这里不静默：main 的 build 路径会打出警告。
        if !self.type_names.contains(&target) {
            return Ok((target, Vec::new()));
        }
        // extend 的方法体里裸字段名按**目标类型**的字段登记（预扫表见 scan_type_fields）。
        let fields: Vec<(SymbolId, String)> = self
            .type_fields
            .get(&target)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|name| (SymbolId(u32::MAX), name))
            .collect();
        let mut methods = Vec::new();
        if let Some(body) = node.children.iter().find(|child| child.kind == NodeKind::Block) {
            for item in &body.children {
                if item.kind == NodeKind::Fn {
                    // `extend` 方法体里也能写 `super`（解释器的 `method_owner` 在
                    // extend 方法里同样是目标类型名）：owner 落成 `target`，于是
                    // `super` 的决议与「在类型体里写」完全同一条。
                    let saved_owner = std::mem::replace(&mut self.method_owner, Some(target.clone()));
                    let lowered = self.lower_method_with_fields(item, &fields);
                    self.method_owner = saved_owner;
                    methods.push(lowered?);
                }
            }
        }
        Ok((target, methods))
    }

    /// 一个类型上的方法（`fn area() -> Number => 3.14 * radius * radius`）。
    ///
    /// 方法体里的**裸字段名**（`radius`）在下降时会被解析成「不在作用域里」的名字。
    /// 这里把它们记进 `field_refs`——生成阶段据此知道 `radius` 要落成 `self.radius`，
    /// 而不必再猜哪个裸名字是字段。
    fn lower_method_with_fields(
        &mut self,
        node: &Node,
        class_fields: &[(SymbolId, String)],
    ) -> R<crate::ir::MethodDef> {
        // 方法体里的裸字段名（`radius`）在作用域里查不到——它们是类的字段。
        // 下降阶段先把它们登记成「字段槽」，生成阶段据此落成 `self.radius`。
        self.method_field_refs = class_fields.to_vec();
        self.lower_method(node)
    }

    fn lower_method(&mut self, node: &Node) -> R<crate::ir::MethodDef> {
        // `Fn` 节点没有 `Name` 子节点，但 `node.text` 就是方法名（"area"）。
        //
        // 注意别被 `henosis parse` 的输出误导：那里的长串是
        // 「kind + text + 源码切片」的**显示格式**，不是 text 本身。
        let name = node
            .text
            .clone()
            .filter(|name| !name.is_empty())
            .ok_or_else(|| self.err(node, "方法缺少名字"))?;
        self.push_scope();
        // 字段名按原名登记成槽：方法体里的 `radius` 就解析到它。
        // 生成阶段靠 `MethodDef.field_refs` 的 (槽, 名字) 知道哪些槽要落成 `self.radius`。
        let mut declared_fields = Vec::new();
        for (_, field) in self.method_field_refs.clone() {
            let slot = self.declare(&field);
            declared_fields.push((slot, field));
        }
        self.method_field_refs = declared_fields.clone();
        let mut params = Vec::new();
        for param in node
            .children
            .iter()
            .filter(|child| child.kind == NodeKind::Param)
        {
            let param_name = param
                .text
                .clone()
                .ok_or_else(|| self.err(param, "方法形参缺少名字"))?;
            let ty = self.type_of_node(param);
            let slot = self.declare(&param_name);
            params.push((slot, param_name, ty));
        }
        // 方法体：`=> expr` 或 `{ ... }`。
        //
        // 方法体会发射成**独立函数**（C 的一个函数、LLVM 的一个 define），
        // 所以它算「在函数体里」：这里读到的全局槽必须提升成模块级变量，
        // 否则生成侧得到 `use of undeclared identifier 'g'`。
        // `in_function` 原来只在 `lower_fn` 里加减，方法体因此整个漏掉（0034 第六例）。
        self.in_function += 1;
        // 方法体与顶层函数**同一套判据**（`lower_fn_body`）：先找 Block，否则取
        // 最后一个「不是形参 / 类型注解」的子节点当 `=> expr` 的值。
        //
        // 这里原来额外排除了 `Name`，于是 `fn get() -> Integer => n`（箭头体是裸标识符）
        // 被当成「没有函数体」，方法体整个留空——生成侧落成
        // `hi_int hi_cls_Box_get(hi_cls_Box self) { hi_int n = self.n; }`：
        // 能编译，但缺 return，调用方拿到的返回值是垃圾。这是**静默语义错误**，
        // 比缺能力报错更糟。也不能再漏掉 `TypeNullable` / `DecoratedType`——
        // `fn get() -> Integer? => n` 的箭头体会被 `TypeNullable` 节点抢走。
        //
        // 接口里的**方法声明**（`fn area() -> Number`）没有函数体：那是合法的声明，
        // 不是缺口，用空块表示「只声明」。
        let has_body = node.children.iter().any(|child| {
            !matches!(
                child.kind,
                NodeKind::Param | NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
            )
        });
        let body = if has_body {
            self.lower_fn_body(node)?
        } else {
            Block {
                stmts: Vec::new(),
                tail: None,
            }
        };
        self.in_function -= 1;
        let ret = node
            .children
            .iter()
            .take_while(|child| !matches!(child.kind, NodeKind::Block))
            .filter(|child| matches!(child.kind, NodeKind::Type | NodeKind::TypeNullable))
            .last()
            .map(Self::ty_of_annotation)
            .unwrap_or(Ty::Unknown);
        self.pop_scope();
        let field_refs = std::mem::take(&mut self.method_field_refs);
        Ok(crate::ir::MethodDef {
            name,
            params,
            ret,
            body,
            field_refs,
            // 普通方法（自己写的）：不是为 `super` 物化出来的副本。
            // `super` 的副本由 `materialize_super_methods` 在全部类型降完之后补。
            super_of: None,
            origin: self.origin_of(node),
        })
    }

    /// 模块级变量：`let top = 42` / `var counter = 0`（在 root.children 上）。
    ///
    /// 显式进 `Mir::globals`，后端不需要再像 `hoist_globals` 那样从函数体反推
    /// 「哪些顶层变量被引用过」——那条路会把循环绑定也提升成 global。
    fn lower_global(&mut self, node: &Node) -> R<crate::ir::GlobalVar> {
        let name = node
            .text
            .clone()
            .ok_or_else(|| self.err(node, "顶层声明缺少名字"))?;
        let keyword = self.keyword_at(node.start);
        let ty = self.type_of_node(node);
        let slot = self.declare(&name);
        self.global_slots.insert(slot);
        Ok(crate::ir::GlobalVar {
            slot,
            name,
            ty,
            mutable: keyword == "var",
            referenced_by_function: false,
            origin: self.origin_of(node),
        })
    }
    /// 节点的字节区间。
    ///
    /// **注意**：`Node::start` / `Node::end` 是**token 索引**，不是字节偏移
    /// （见 `parser.rs` 与 `lsp.rs` 里 `tokens.get(node.start)` 的用法）。
    /// 报错要给人看，所以这里换算成字节。
    fn span_of(&self, node: &Node) -> Span {
        let start = self
            .tokens
            .get(node.start)
            .map(|token| token.start)
            .unwrap_or(0);
        let end = node
            .end
            .checked_sub(1)
            .and_then(|index| self.tokens.get(index))
            .map(|token| token.end)
            .unwrap_or(start);
        Span::new(start, end)
    }

    fn err(&self, node: &Node, message: impl Into<String>) -> LowerError {
        LowerError::at(self.span_of(node), message)
    }

    fn unsupported(&self, node: &Node) -> LowerError {
        self.err(
            node,
            format!("此构造尚未下降到 MIR：{}", node.kind.as_str()),
        )
    }

    fn origin_of(&self, node: &Node) -> Origin {
        Origin::new(self.span_of(node))
    }

    /// comptime 的缓存 id：按「(单元, 源码位置)」查，查不到才分配新号并登记
    /// （ADR 0036 §3.4 / D1）。
    ///
    /// 参数是 `origin.span.start`（源码**字节**偏移），不是 `Node::start`
    /// （那是 token 下标）。两者对同一棵树是一一对应的，但字节偏移与
    /// `Origin::span` 同源，缓存键与溯源信息不会出现「两套位置」。
    ///
    /// **单元标识**：ADR 的键是 `(UnitId, usize)`，而当前 MIR 里没有 `UnitId`
    /// ——多文件 `import` 是在 `main.rs` 里把各单元源码**拼成一份**再下降的
    /// （`main.rs:722-728` 与 `main.rs:1588-1593` 的 `join("\n")`），
    /// 所以一次下降只见到一个 AST、一套 token 表、一份字节偏移空间：
    /// 不同单元的位置天然落在不重叠的字节区间里，不会撞。
    /// 换句话说，这里的 `usize` 已经是「拼接后那份源码里的偏移」——
    /// 它对本进程的这一次下降就是唯一的单元标识。ADR 的 `UnitId` 要等
    /// MIR 真的按单元分别下降（而不是先拼源码）时才有承载它的字段。
    fn comptime_id(&mut self, span_start: usize) -> u32 {
        if let Some(id) = self.comptime_ids.get(&span_start) {
            return *id;
        }
        self.next_comptime_id += 1;
        let id = self.next_comptime_id;
        self.comptime_ids.insert(span_start, id);
        id
    }

    // ---- 作用域 ----

    /// 类型**文本** → `Ty`。
    ///
    /// 只有一种调用者需要它：`class C(let a: Text)` 的**头部构造字段**——那些字段
    /// 在 AST 里没有子节点（parser 只把签名留在 token 区间里，见
    /// `class_header_fields`），所以拿不到 `Node` 去走 `ty_of_annotation`。
    ///
    /// 以前这里手写一张名字表，于是与 `ty_of_annotation` **漂移**：
    /// 表里没有 `Text`，也没有 `List<…>` / `Map<…>` / `Result<…>` / `T?`，
    /// 这些一律落到 `Ty::Named("Text")`，下游按「未知具名类型 = 整数」布局。
    /// 记录字段走 `ty_of_annotation` 所以是对的，类字段全错——
    /// `class Box(let label: Text)` 的字段落成 `hi_int`，而构造时塞进去的是
    /// `const char*`：C 侧直接编不过，更早的版本则是把指针当整数印出来（`no 1`）。
    ///
    /// 现在不维护第二张表：把这段类型文本交给**真正的 parser**，再走
    /// `ty_of_annotation` 的同一条判据。类型语法只有 parser 那一份事实源。
    fn ty_of_text(text: &str) -> Ty {
        let text = text.trim();
        if text.is_empty() {
            return Ty::Unknown;
        }
        // 合成一个最小声明来借 parser 的类型解析（`parse_type` 不是公开入口）。
        let probe = format!("let __henosis_type_probe: {text} = null\n");
        let parsed = crate::parser::parse(&probe);
        if let Some(decl) = parsed.root.children.first() {
            let annotation = decl.children.iter().find(|child| {
                matches!(
                    child.kind,
                    NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                )
            });
            if let Some(annotation) = annotation {
                let ty = Self::ty_of_annotation(annotation);
                if ty != Ty::Unknown {
                    return ty;
                }
                // 元组标注落的是 Unknown（见 ty_of_annotation）：不要掉进下面
                // 「parser 认不出 → Ty::Named(原文)」的兜底，那会造一个叫
                // "(Integer, Text)" 的假具名类型。
                if crate::parser::is_tuple_type(annotation) {
                    return Ty::Unknown;
                }
            }
        }
        // parser 认不出的写法（例如已登记但尚未实现的元组类型）：与
        // `ty_of_annotation` 的兜底同口径，落成具名类型，不在这里另造一套映射。
        Ty::Named(text.to_string())
    }

    /// 记下「这个槽里存的是哪个闭包」，供后续 `add(2, 3)` 认出是闭包调用。
    ///
    /// 三种输入，三种动作：
    ///
    /// | 初值 / 右值 | 动作 |
    /// |---|---|
    /// | lambda 字面量 | 登记 `槽 → 新 id` |
    /// | 读一个「装着闭包值的槽」 | 登记**同一个 id**（别名） |
    /// | 其它（含复合赋值后的结果） | 注销该槽 |
    ///
    /// ## 别名的语义是「值拷贝」，不是「换个名字」
    ///
    /// 2026-11-28 用解释器逐条实测过（这是语义凭证，实现必须跟着它走）：
    ///
    /// ```henosis
    /// var f = (x) => x + 1
    /// var g = f
    /// f = (x) => x * 100
    /// print(g(1))     // 2   —— g 拿的是**赋值那一刻**的闭包值
    /// print(f(1))     // 100
    /// ```
    ///
    /// 还有两条同批实测：
    ///
    /// - `f = 42`（重新赋值成非闭包）之后 `g(1)` 仍是 `2` —— 别名不受源槽后续变化影响；
    /// - 环境也是按值拷贝的：`var a = 1; var inc = (x) => x + a; a = 10; let g = inc;
    ///   g(0)` 是 `1`（g 拿到的是 inc 构造点那份快照，不是 `a` 的当前值）。
    ///
    /// 所以别名登记的是「同一个闭包 id + 一个**不同的槽**」，而调用点必须从
    /// **自己的槽**里取值（`Callee::Closure { slot }`）。若只按 id 反查一个「规范槽」，
    /// 上面那段 `g(1)` 会挑到 `f` 的槽，读到重新赋值后的 `100`。
    ///
    /// 反过来，`f` 被重新赋值成非闭包时**自己的登记**要注销——否则 `f(1)` 会被
    /// 当成闭包调用去读一个整数槽（`g` 不受影响：它自己的槽里仍是那个闭包值）。
    ///
    /// 只认「直接读槽」这一种别名形态。更深的包装（`let g = if c then f else h`、
    /// `let g = cond.then(f)`）不登记——调用点会明确报「未知函数 g」，不静默降级。
    fn note_closure_binding(&mut self, slot: SymbolId, value: &Value) {
        let id = match value {
            Value::Closure { id, .. } => Some(*id),
            // `let g = f` / `g = f`：初值就是读槽。源槽装着闭包时，`g` 拿到的是
            // 同一个闭包（函数 + 环境快照都按值拷贝，见上）。
            Value::Load(crate::ir::Place::Slot(source)) => {
                self.closure_slots.get(source).copied()
            }
            _ => None,
        };
        match id {
            Some(id) => {
                self.closure_slots.insert(slot, id);
            }
            None => {
                self.closure_slots.remove(&slot);
            }
        }
    }

    /// 赋值落定后同步「这个槽是不是闭包绑定」。
    ///
    /// 判据与 `note_closure_binding` 同一份，只多一条「复合赋值的结果必然不是闭包」：
    ///
    /// ```henosis
    /// var f = (x) => x + 1
    /// f = 42          // 之后 f 不再是闭包；`f(1)` 要报「未知函数 f」，
    ///                 // 不能去读一个整数槽再间接调用
    /// ```
    ///
    /// (`g = f` 这类**别名赋值**与 `let g = f` 同义——2026-11-28 解释器实测两者的
    /// 可观察行为一致：`g` 拿到的是赋值那一刻的闭包值。)
    fn note_assignment_binding(
        &mut self,
        target: &crate::ir::Place,
        op: Option<BinOp>,
        value: &Value,
    ) {
        let crate::ir::Place::Slot(slot) = target else {
            return;
        };
        match op {
            // 复合赋值是「读 - 算 - 写」，结果必然不是闭包。
            Some(_) => {
                self.closure_slots.remove(slot);
            }
            None => self.note_closure_binding(*slot, value),
        }
    }

    fn declare(&mut self, name: &str) -> SymbolId {
        let id = SymbolId(self.next_symbol);
        self.next_symbol += 1;
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), id);
        }
        id
    }

    fn resolve(&self, name: &str) -> Option<SymbolId> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    /// 查找并**在必要时登记捕获**。
    ///
    /// 若该名字所在的槽属于 lambda 之外的某个作用域（层级低于该 lambda 的起始深度），
    /// 就是一次捕获。捕获是**按值快照**（0031 §3），所以只登记槽，不需要额外语义。
    ///
    /// **捕获必须沿 lambda 链向上传播**（0035 D5）：一个槽若属于某一层 lambda 的外面，
    /// 就要出现在**从该槽所在作用域到使用点之间每一层** lambda 的 `captured` 里。
    /// 只在最内层登记会得到非传递闭包——内层捕获了 `base`，外层的 `captured` 却是空，
    /// 于是外层闭包构造时根本拿不到 `base`，内层在构造点无从复制它的环境
    /// （0035 §1.9 的 F-3 实测：`Closure { id: ClosureId(1), captured: [], … }`）。
    ///
    /// 每一层**独立判定**：槽深度低于该层 lambda 的起始深度才记进该层。所以外层 lambda
    /// 自己的形参 / 局部量不会被记成外层的捕获——它们对内层仍是外层帧里的 `alloca`，
    /// 构造内层环境时直接读即可，不必（也不该）进外层环境。
    fn resolve_and_capture(&mut self, name: &str) -> Option<SymbolId> {
        let mut found = None;
        for (depth, scope) in self.scopes.iter().enumerate().rev() {
            if let Some(slot) = scope.get(name).copied() {
                found = Some((depth, slot));
                break;
            }
        }
        let (depth, slot) = found?;
        // 逐层登记：栈里每一层都是一个正在下降的 lambda，由外到内。
        for (captures, &start) in self.captures.iter_mut().zip(self.capture_depths.iter()) {
            if depth < start && !captures.contains(&slot) {
                captures.push(slot);
            }
        }
        // 在函数体里访问了全局槽 → 它必须提升成 static 全局（与旧路径同形）。
        if self.in_function > 0 && self.global_slots.contains(&slot) {
            self.globals_used_in_functions.insert(slot);
        }
        Some(slot)
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    // ---- 函数当值（`let f = add`）----

    /// 收集「可以当值引用」的顶层函数：折叠名 → 形状，以及「有重载的名字」。
    ///
    /// 只收**顶层 fn**：
    /// - 类型里的方法 / extend 方法不是自由函数（`obj.method` 是方法引用，属后续独立项）；
    /// - 入口 `main`（无参）仍然收进来，但打上 `entry` 标记——引用它必须在下降期报错，
    ///   而不是生成一个指向不存在实体的调用；
    /// - 同名多条声明（重载）单独记下：函数值没有实参可供决议。
    fn fn_value_table(
        &self,
        root: &Node,
        user_main: Option<usize>,
    ) -> (HashMap<String, FnValueSig>, HashSet<String>) {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for item in &root.children {
            if item.kind != NodeKind::Fn {
                continue;
            }
            if let Some(name) = &item.text {
                *counts
                    .entry(crate::overload::canonical_fn_name(name))
                    .or_insert(0) += 1;
            }
        }
        let mut sigs: HashMap<String, FnValueSig> = HashMap::new();
        let mut overloaded: HashSet<String> = HashSet::new();
        for (position, item) in root.children.iter().enumerate() {
            if item.kind != NodeKind::Fn {
                continue;
            }
            let Some(name) = item.text.clone() else {
                continue;
            };
            let key = crate::overload::canonical_fn_name(&name);
            if counts.get(&key).copied().unwrap_or(0) > 1 {
                overloaded.insert(key);
                continue;
            }
            let params: Vec<(String, Ty)> = item
                .children
                .iter()
                .filter(|child| child.kind == NodeKind::Param)
                .map(|param| (param.text.clone().unwrap_or_default(), self.type_of_node(param)))
                .collect();
            let by_ref = item
                .children
                .iter()
                .filter(|child| child.kind == NodeKind::Param)
                .any(Self::is_by_ref);
            let output = self
                .overloads
                .declaration_name(item.start)
                .map(|encoded| encoded.to_string())
                .unwrap_or(name);
            sigs.insert(
                key,
                FnValueSig {
                    output,
                    params,
                    ret: self.settled_return_type_of(item),
                    by_ref,
                    entry: Some(position) == user_main,
                    extern_ffi: crate::parser::ffi_modifier(item)
                        == Some(crate::parser::FfiModifier::Extern),
                },
            );
        }
        (sigs, overloaded)
    }

    /// 值位置的 `Name` 解析不到变量时，它是不是一个函数名？是就产出「函数值」。
    ///
    /// **路线 A**：不新增 MIR 变体，把函数包成一个**零捕获闭包**——
    /// `add` 变成 `(a, b) => add(a, b)`（体就是一次普通函数调用）。于是
    /// `Value::Closure` / `Callee::Closure` / 闭包别名 / 两个后端全部原样复用，
    /// 下降期新增的只有这一个包装动作。
    ///
    /// 返回 `Ok(None)` 表示这个名字既不是变量也不是函数（调用方继续走
    /// 「union 变体 / 未定义的变量」）。
    fn lower_function_value(&mut self, node: &Node, name: &str) -> R<Option<Value>> {
        let key = crate::overload::canonical_fn_name(name);
        if self.fn_value_overloaded.contains(&key) {
            return Err(self.err(
                node,
                format!(
                    "函数 {name} 有多个重载，函数值无法确定重载形状（暂不支持重载函数当值）"
                ),
            ));
        }
        let Some(sig) = self.fn_value_sigs.get(&key).cloned() else {
            return Ok(None);
        };
        if sig.entry {
            return Err(self.err(
                node,
                format!("入口函数 {name} 不能当值引用（它的函数体会内联进入口，没有可调用的独立函数）"),
            ));
        }
        if sig.by_ref {
            return Err(self.err(
                node,
                format!("函数 {name} 有 by ref 形参，暂时不能当值引用（闭包按值传参）"),
            ));
        }
        // ADR 0043 D1：extern 没有函数体，不能当函数值传（包装闭包会去调一个
        // 内部函数名，而 extern 在产物里是宿主符号）。
        if sig.extern_ffi {
            return Err(self.err(
                node,
                format!(
                    "extern 函数 {name} 不能当值引用：它没有函数体，只在原生链接构建里按 C 符号由宿主实现（ADR 0043 D1）"
                ),
            ));
        }
        let origin = self.origin_of(node);
        if let Some(id) = self.fn_value_closures.get(&key) {
            return Ok(Some(Value::Closure {
                id: *id,
                captured: Vec::new(),
                origin,
            }));
        }
        // 包装闭包的形参槽只属于这个闭包：直接分配，**不登记到作用域**
        // （它们不是用户能写出来的名字，闭包体里只按槽读）。
        let mut params = Vec::new();
        let mut args = Vec::new();
        for (param_name, ty) in &sig.params {
            let slot = SymbolId(self.next_symbol);
            self.next_symbol += 1;
            params.push((slot, param_name.clone(), ty.clone()));
            args.push(crate::ir::Arg {
                value: Value::Load(Place::Slot(slot)),
                mode: crate::ir::ArgMode::Value,
                origin: origin.clone(),
            });
        }
        let body = Block {
            stmts: Vec::new(),
            tail: Some(Value::Call {
                callee: crate::ir::Callee::Function {
                    name: sig.output,
                    sig: None,
                },
                recv: None,
                args,
                origin: origin.clone(),
            }),
        };
        let id = crate::ir::ClosureId(self.closures.len() as u32);
        self.closures.push(crate::ir::Closure {
            params,
            ret: sig.ret,
            body,
            captured: Vec::new(),
            origin: origin.clone(),
        });
        self.fn_value_closures.insert(key, id);
        self.fn_value_closure_names.insert(id.0, name.to_string());
        Ok(Some(Value::Closure {
            id,
            captured: Vec::new(),
            origin,
        }))
    }

    // ---- 函数 ----

    /// 用户写的 `main`（无参）在 `root.children` 里的位置。
    ///
    /// 判据与两个直译后端**同一份**（`cbackend.rs` 的 `user_main` / `llvm.rs` 的 `user_main`）：
    /// 第一条无参的 `main` 函数声明。带参数的 `main(x)` 不是入口，
    /// 仍按普通函数发射。
    fn user_main_position(root: &Node) -> Option<usize> {
        // 判据只有一份：`check::is_entry_main`（0039 的「main() 不要求标注」也用它）。
        root.children.iter().position(crate::check::is_entry_main)
    }

    /// 收齐顶层函数的形参默认值：产物名 → （签名, 默认值表达式）。
    ///
    /// 签名取 `check::signature_of`——必填数 / 总数 / 形参名 / 有没有默认值
    /// **只有它一份实现**，这里不再数一遍 `DefaultValue`。
    ///
    /// 产物名要与调用点解析出来的一致：`lower_call` 用 `overloads.resolve_call`
    /// 拿产物名，这里同样走它（重载是 mangling 后的名字）。
    fn collect_fn_defaults(&mut self, root: &Node) {
        for item in &root.children {
            if item.kind != NodeKind::Fn {
                continue;
            }
            let Some(declared) = item.text.clone() else {
                continue;
            };
            let output = self
                .overloads
                .declaration_name(item.start)
                .map(|encoded| encoded.to_string())
                .unwrap_or(declared);
            let exprs: Vec<Option<Node>> = item
                .children
                .iter()
                .filter(|child| child.kind == NodeKind::Param)
                .map(|param| {
                    param
                        .children
                        .iter()
                        .find(|child| child.kind == NodeKind::DefaultValue)
                        .and_then(|default| default.children.first().cloned())
                })
                .collect();
            self.fn_param_defaults.insert(
                output,
                FnDefaults {
                    signature: crate::check::signature_of(item),
                    exprs,
                },
            );
        }
    }

    /// 默认值可以引用的东西：**调用点**能看见的一切（全局变量 / 常量 / 标准库）。
    ///
    /// 唯一被拒绝的是引用**本函数的形参**：默认值在调用点求值，那里没有形参的
    /// 绑定，`fn f(a: Integer, b: Integer = a * 2)` 里的 `a` 只会读到调用方的同名
    /// 变量——那是静默取错值，所以明确报错（三路同一句文案）。
    fn default_value_citing_a_param(&self, fn_name: &str, expr: &Node) -> Option<String> {
        let defaults = self.fn_param_defaults.get(fn_name)?;
        crate::check::expr_citing_param(expr, &defaults.signature.names)
    }

    /// 调用点的实参对齐：命名实参按名落位、位置实参填空、缺的用默认值。
    ///
    /// 判据全都来自 `check::align_args`（三处共用的那一份）。这里只负责
    /// 把「用第几个实参」翻译成「哪个表达式」，并把默认值表达式降到**调用点**的上下文。
    ///
    /// 返回 `None` 表示这次调用查不到签名（内建 / 方法 / 闭包 / 转发名），
    /// 调用方保持原样，不做补齐。
    fn fill_default_args(&mut self, call: &Node, name: &str, args: &mut Vec<crate::ir::Arg>) -> R<()> {
        self.fill_default_args_with_fn(call, name, args, None)
    }

    /// 同上，但调用方已知被调的声明节点时可以直接给（函数当值走这条：下划线
    /// 报错要用**源码里的名字**，而 `name` 在这条路上已是产物名 / 闭包名）。
    ///
    /// `fn_node` 为 `None` 时按「省略的格子没有默认值」处理——这只可能出现在
    /// 上游判据漂了的时候，所以明确报错，不静默补任何东西。
    fn fill_default_args_with_fn(
        &mut self,
        call: &Node,
        name: &str,
        args: &mut Vec<crate::ir::Arg>,
        fn_node: Option<&Node>,
    ) -> R<()> {
        let defaults = match self.fn_param_defaults.get(name).cloned() {
            Some(defaults) => defaults,
            None => match fn_node {
                Some(node) => FnDefaults {
                    signature: crate::check::signature_of(node),
                    exprs: node
                        .children
                        .iter()
                        .filter(|child| child.kind == NodeKind::Param)
                        .map(|param| {
                            param
                                .children
                                .iter()
                                .find(|child| child.kind == NodeKind::DefaultValue)
                                .and_then(|default| default.children.first().cloned())
                        })
                        .collect(),
                },
                None => return Ok(()),
            },
        };
        // 实参已经按源码顺序降好了；这里只需要它们**各自的名字**来对齐。
        let arg_names: Vec<Option<String>> = call
            .children
            .iter()
            .skip(1)
            .filter(|child| child.kind == NodeKind::Param)
            .map(|param| param.text.clone())
            .collect();
        if arg_names.len() != args.len() {
            // 形状对不上就是上游出了问题；不在这里猜，交给原有路径报错。
            return Ok(());
        }
        let borrowed: Vec<Option<&str>> = arg_names.iter().map(|name| name.as_deref()).collect();
        let slots = match crate::check::align_args(&defaults.signature, &borrowed) {
            Ok(slots) => slots,
            Err(error) => {
                return Err(self.err(call, crate::check::align_message(name, &error)));
            }
        };
        let mut aligned: Vec<crate::ir::Arg> = Vec::with_capacity(slots.len());
        for (index, slot) in slots.iter().enumerate() {
            match slot {
                Some(arg) => aligned.push(args[*arg].clone()),
                None => {
                    let Some(default) = defaults.exprs.get(index).cloned().flatten() else {
                        // `align_args` 已经保证「没给的格子必有默认值」，走到这里
                        // 说明两处的判据漂了——明确报错，不静默补任何东西。
                        return Err(self.err(
                            call,
                            format!("{name} 的第 {} 个形参没有默认值，却没有对应实参", index + 1),
                        ));
                    };
                    if let Some(param) = self.default_value_citing_a_param(name, &default) {
                        return Err(self.err(
                            &default,
                            crate::check::default_param_message(name, &param),
                        ));
                    }
                    let origin = self.origin_of(&default);
                    let value = self.lower_value(&default)?;
                    aligned.push(crate::ir::Arg {
                        value,
                        mode: crate::ir::ArgMode::Value,
                        origin,
                    });
                }
            }
        }
        *args = aligned;
        Ok(())
    }

    fn lower_fn(&mut self, node: &Node) -> R<Function> {
        self.in_function += 1;
        let result = self.lower_fn_inner(node);
        self.in_function -= 1;
        result
    }

    fn lower_fn_inner(&mut self, node: &Node) -> R<Function> {
        let name = node
            .text
            .clone()
            .ok_or_else(|| self.err(node, "函数节点缺少名字"))?;
        self.push_scope();
        let mut params = Vec::new();
        let mut by_ref_params = Vec::new();
        for (index, param) in node
            .children
            .iter()
            .filter(|child| child.kind == NodeKind::Param)
            .enumerate()
        {
            let param_name = param
                .text
                .clone()
                .ok_or_else(|| self.err(param, "形参缺少名字"))?;
            let ty = self.type_of_node(param);
            let slot = self.declare(&param_name);
            // `by ref` 形参的真地址语义（0004 / 0033 D3）在第一批只登记位置，
            // 生成侧尚未消费它。
            if Self::is_by_ref(param) {
                by_ref_params.push(index);
            }
            params.push((slot, param_name, ty));
        }
        let ret = self.settled_return_type_of(node);
        // ADR 0043 D1：`extern fn` 没有函数体（解析期已经判过「extern 不许带体 /
        // export 必须有体」），这里不能再走 `lower_fn_body`——它会把「最后一个非
        // 类型子节点」当成 `=> expr` 的体来降，而那里剩下的是修饰符节点。
        let ffi = crate::parser::ffi_modifier(node);
        let body = match ffi {
            Some(crate::parser::FfiModifier::Extern) => Block {
                stmts: Vec::new(),
                tail: None,
            },
            _ => self.lower_fn_body(node)?,
        };
        self.pop_scope();
        // ADR 0043 D2：边界符号必须与**源码里写的名字**一致，而 `name` 下面会被
        // `overloads` 换成 mangling 名、之后还要被 `encode_mir_names` 编码一次
        // （`host_add` → `host__add`）。宿主侧只认源码名，所以在这里留一份未编码的。
        let ffi_symbol = ffi.map(|_| name.clone());
        // 重载函数在产物里的名字是 mangling 后的唯一名（`show__1_Integer`）；
        // 单条声明保持原名。这张表与两个原生后端用的是同一份 `Overloads`。
        let name = self
            .overloads
            .declaration_name(node.start)
            .map(|encoded| encoded.to_string())
            .unwrap_or(name);
        Ok(Function {
            name,
            params,
            ret,
            body,
            by_ref_params,
            ffi: ffi.map(|modifier| match modifier {
                crate::parser::FfiModifier::Extern => crate::ir::FfiRole::Extern,
                crate::parser::FfiModifier::Export => crate::ir::FfiRole::Export,
            }),
            ffi_symbol,
            origin: self.origin_of(node),
        })
    }

    /// 函数体的两种写法：`{ ... }` 是 Block，`=> expr` 直接是表达式。
    fn lower_fn_body(&mut self, node: &Node) -> R<Block> {
        if let Some(block) = node
            .children
            .iter()
            .find(|child| child.kind == NodeKind::Block)
        {
            return self.lower_block(block);
        }
        // `=> expr`：整个函数体就是一个值。
        let expr = node
            .children
            .iter()
            .rev()
            .find(|child| {
                !matches!(
                    child.kind,
                    NodeKind::Param | NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                )
            })
            .ok_or_else(|| self.err(node, "函数体为空"))?;
        let value = self.lower_value(expr)?;
        Ok(Block {
            stmts: Vec::new(),
            tail: Some(value),
        })
    }

    /// 返回类型：函数 children 里、Block 之前、最后一个 Type 节点。
    fn return_type_of(&self, node: &Node) -> Ty {
        node.children
            .iter()
            .take_while(|child| child.kind != NodeKind::Block)
            .filter(|child| {
                matches!(
                    child.kind,
                    NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                )
            })
            .last()
            .map(|child| Self::ty_of_annotation(child))
            .unwrap_or(Ty::Unknown)
    }

    /// 顶层函数的返回类型：**有注解用注解，没注解用已结算的表**。
    ///
    /// 表的键是节点起始 token（`node.start`），不是名字——重载函数的源码名可能相同，
    /// 但声明处是唯一的 AST 节点。
    fn settled_return_type_of(&self, node: &Node) -> Ty {
        let annotated = self.return_type_of(node);
        if !matches!(annotated, Ty::Unknown) {
            return annotated;
        }
        self.unannotated_returns
            .get(&node.start)
            .cloned()
            .unwrap_or(Ty::Unknown)
    }

    /// 结算所有**无返回标注的顶层函数**的返回类型（`8883c97` 的 MIR 版）。
    ///
    /// 「块尾只做副作用 → void」这条判据**只有一份**，在 `check::unannotated_void_fns`：
    /// `check` 层要求「非 void 必须写标注」（ADR 0039），用的是同一张表。这里只负责：
    ///
    /// - 块尾只做副作用（`print` / `write` / `Log.setLevel` / 已判定为 void 的用户函数）
    ///   → `NoneTy`（C 侧 `void`）；
    /// - 其余 → `Text`（C 侧 `const char*`，与旧路径的默认返回类型同一份）。
    ///
    /// **为什么是「先全体结算」而不是「下降到谁算谁」**：`fn a() { b() }` 里 a 的
    /// 返回类型取决于 b，而 b 可以写在 a 后面。按源码顺序结算时，a 会先被定成
    /// `Text`（还看不到 b），b 再定成 `NoneTy`——两段互相矛盾的结论。
    /// 共享判据取的是那个固定点：**只允许把「有值」提升成 void，反复到不再变化**，
    /// 所以结果与声明顺序无关。
    ///
    /// ADR 0039 之后这条兜底**正常程序走不到**：非 void 的无标注函数在 `check` 层与
    /// `check_before_lowering` 处都已经明确报错。它保留下来是给直接调 `Lowerer`
    /// 的调用方（单测、工具）用的，行为与改动前逐条一致。
    fn settle_unannotated_returns(&self, root: &Node) -> HashMap<usize, Ty> {
        let voids = crate::check::unannotated_void_fns(root);
        let mut all: Vec<&Node> = Vec::new();
        crate::check::collect_fn_nodes(root, &mut all);
        // 判据仍是「`lower` 解不出返回类型」（`-> List` 这种缺实参的注解也解不出），
        // 与共享表的口径不同：共享表只看「有没有写标注」，那是 0039 的规则口径。
        all.into_iter()
            .filter(|node| matches!(self.return_type_of(node), Ty::Unknown))
            .map(|node| {
                let ty = if voids.contains(&node.start) { Ty::NoneTy } else { Ty::Text };
                (node.start, ty)
            })
            .collect()
    }

    /// 这个节点是不是 `return <expr>`（`return` 在 AST 里是 `Unary`，text 为 "return"）。
    fn is_return_node(node: &Node) -> bool {
        node.kind == NodeKind::Unary && node.text.as_deref() == Some("return")
    }

    /// 形参的类型注解（`children` 里的 Type 节点）。
    fn type_of_node(&self, node: &Node) -> Ty {
        node.children
            .iter()
            .find(|child| {
                matches!(
                    child.kind,
                    NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                )
            })
            .map(|child| Self::ty_of_annotation(child))
            .unwrap_or(Ty::Unknown)
    }

    /// 把类型注解节点降成 `Ty`（复用 `overload::SigType`，见 ir.rs 的说明）。
    fn ty_of_annotation(node: &Node) -> Ty {
        match node.kind {
            NodeKind::Type => {
                // 元组类型（Type 节点没有 text，见 parser::is_tuple_type）：ir::Ty 没有
                // 元组变体——build 侧本来就不支持元组值（ir_to_c 尚未支持值：Tuple），
                // 加变体只会让两个后端各多一条永远走不到的分支。这里明确落 Unknown，
                // 不落成 Ty::Named("(Integer, Text)") 那种不存在的假具名类型。
                if crate::parser::is_tuple_type(node) {
                    return Ty::Unknown;
                }
                let base = node.text.clone().unwrap_or_default();
                // 内建类型名**大小写不敏感**：`overload::type_of_name` 与 `check` 都是
                // 这么认的（0004 的简写表：`Text` / `text` / `String` / `string` 同义）。
                // 这里以前只认大写那几种，于是 `greet(name: string, ...)` 的形参落成
                // `Ty::Unknown` → C 侧 `hi_int`，传 `char*` 直接编译失败——同一份判据
                // 两处实现、漏一处的老问题。
                match base.to_lowercase().as_str() {
                    "integer" | "int" | "i64" | "i32" | "u64" | "u32" => Ty::Int,
                    // `Decimal` / `decimal` 与 `Number` 同一语义（0004「类型」的简写表）。
                    // 不映射的话它落到 `Ty::Named("Decimal")`，下游按整数布局取字段，
                    // `1.5` 会被静默截成 `1`（错误值比报错危险）。
                    "number" | "float" | "decimal" => Ty::Num,
                    "text" | "string" => Ty::Text,
                    "boolean" | "bool" => Ty::Bool,
                    "none" => Ty::NoneTy,
                    // ADR 0044 D2：`Bytes` 是与 Text 并列的内建类型（无简写）。
                    // 不映射的话它落到 `Ty::Named("Bytes")`，下游按「未知具名类型 =
                    // 整数」布局：`fn f(b: Bytes)` 的形参在 C 侧成了 `hi_int`
                    // （clang 直接报 member reference base type 'hi_int'），LLVM 侧则
                    // 根本认不出该拒绝——ADR 0044 P0 的 E-BYTES-TARGET 形同虚设。
                    "bytes" => Ty::Bytes,
                    "list" => node
                        .children
                        .first()
                        .map(|inner| Ty::List(Box::new(Self::ty_of_annotation(inner))))
                        .unwrap_or(Ty::Unknown),
                    "map" => {
                        let mut children = node.children.iter();
                        match (children.next(), children.next()) {
                            (Some(k), Some(v)) => Ty::Map(
                                Box::new(Self::ty_of_annotation(k)),
                                Box::new(Self::ty_of_annotation(v)),
                            ),
                            _ => Ty::Unknown,
                        }
                    }
                    "result" => {
                        let mut children = node.children.iter();
                        match (children.next(), children.next()) {
                            (Some(ok), Some(err)) => Ty::Result(
                                Box::new(Self::ty_of_annotation(ok)),
                                Box::new(Self::ty_of_annotation(err)),
                            ),
                            _ => Ty::Unknown,
                        }
                    }
                    // 具名类型**保留原样大小写**：`record P` 与 `record p` 是两个类型，
                    // 这里若用折叠后的小写名，`-> P` 就找不到布局了。
                    _ => Ty::Named(base),
                }
            }
            NodeKind::TypeNullable => node
                .children
                .first()
                .map(|inner| Ty::Nullable(Box::new(Self::ty_of_annotation(inner))))
                .unwrap_or(Ty::Unknown),
            NodeKind::DecoratedType => node
                .children
                .first()
                .map(Self::ty_of_annotation)
                .unwrap_or(Ty::Unknown),
            _ => Ty::Unknown,
        }
    }

    fn is_by_ref(param: &Node) -> bool {
        param
            .children
            .iter()
            .any(|child| child.kind == NodeKind::With && child.text.as_deref() == Some("by ref"))
    }    // ---- 语句 ----

    fn lower_block(&mut self, node: &Node) -> R<Block> {
        self.push_scope();
        let mut stmts = Vec::new();
        let mut tail = None;
        for (index, child) in node.children.iter().enumerate() {
            // 块尾表达式：最后一个子节点且是表达式形态。
            let is_last = index + 1 == node.children.len();
            if is_last && Self::is_expression_kind(child) {
                tail = Some(self.lower_value(child)?);
                break;
            }
            stmts.push(self.lower_stmt(child)?);
        }
        self.pop_scope();
        Ok(Block { stmts, tail })
    }

    /// 把一个块按**值位置**下降：块尾的 `Stmt::Expr` 提升成块的值。
    ///
    /// `lower_block` 认的「块尾值」是**裸表达式节点**（`is_expression_kind`），
    /// 而解析器把语句位置的表达式一律归成 `ExprStmt`——两条口径只在「块是值」
    /// 的场合才需要对齐。早先只有 `lower_value` 的 `Block` 分支自己做这次提升，
    /// 于是**块形态的 switch 分支**（`1 => { print("hi")\n [] }`）漏掉了：
    ///
    /// - C 后端自己能兜回来（`ir_to_c` 的 `value_ctype_opt` 从块尾值取类型前
    ///   也走这条提升），于是 `hi` / `[]` 照常输出；
    /// - LLVM 直接报「值位置 switch 分支 0 没有值（块尾为空）」。
    ///
    /// 同一份 MIR 两种结局，正是三路不一致的来源。提升现在只写这一份，
    /// 值位置的块与块形态的 switch 分支都走它。
    ///
    /// **不要把它并回 `lower_block`**：同一个 `Block` 在函数体 / 循环体 / 语句
    /// 位置共用，给语句位置凭空加一个 tail 会造出「循环有返回值」这类怪语义。
    fn lower_block_with_tail(&mut self, node: &Node) -> R<Block> {
        let mut block = self.lower_block(node)?;
        // 块的最后一条语句若是 `Stmt::Expr`，它的值就是块的值（与 eval 的 exec_block
        // 同口径）。解析器把 `{ expr + expr }` 归成 ExprStmt，所以这里的 tail 通常为空。
        //
        // 先 `last()` 判断再 `pop()`：`if let ... = stmts.pop()` 会先执行 pop，
        // 不匹配时语句已被弹出丢弃。
        if block.tail.is_none() && matches!(block.stmts.last(), Some(Stmt::Expr(_))) {
            if let Some(Stmt::Expr(value)) = block.stmts.pop() {
                block.tail = Some(value);
            }
        }
        Ok(block)
    }

    /// 这个节点在块尾算不算「表达式」（会落成块的值）。
    ///
    /// `pub(crate)`：`check` 的 void 判定要按同一条口径认「块尾有没有值」。
    pub(crate) fn is_expression_kind(node: &Node) -> bool {
        matches!(
            node.kind,
            NodeKind::Literal
                | NodeKind::BytesLiteral
                | NodeKind::Name
                | NodeKind::DotName
                | NodeKind::Member
                | NodeKind::Call
                | NodeKind::Index
                | NodeKind::Binary
                | NodeKind::Then
                | NodeKind::Unary
                | NodeKind::Postfix
                | NodeKind::List
                | NodeKind::Map
                | NodeKind::Tuple
                | NodeKind::Lambda
                | NodeKind::IfExpr
                | NodeKind::SwitchExpr
                | NodeKind::Quote
                | NodeKind::MacroCall
                // `comptime { … }` 是 **Macro**（parser.rs 的表达式分支，text 为空），
                // 不是 **MacroCall**（`$…$` 或宏调用，text 是整段源码）。
                // 两者只共用「元编程」这一层归类，语义完全不同：前者是编译期纯块，
                // 后者要展开成普通节点。以前这里只列了 MacroCall，于是语句位置的
                // `comptime { … }` 落进 lower_stmt 的兜底 `_ => Err(unsupported)`，
                // 两个原生后端都报「尚未下降到 MIR：Macro」，而解释器照常跑。
                //
                // 值位置由 lower_value 的 `NodeKind::Macro` 分支处理（具名宏声明会在
                // 那里被明确拒绝），语句位置经这里落成 `Stmt::Expr(Value::Comptime)`。
                | NodeKind::Macro
        )
    }

    fn lower_stmt(&mut self, node: &Node) -> R<Stmt> {
        match node.kind {
            NodeKind::Decl => self.lower_decl(node),
            NodeKind::Block => Ok(Stmt::Block(self.lower_block(node)?)),
            NodeKind::If => self.lower_if(node),
            NodeKind::While => self.lower_while(node),
            NodeKind::For => self.lower_for(node),
            NodeKind::Switch => self.lower_switch(node),
            NodeKind::ExprStmt => self.lower_expr_stmt(node),
            _ if Self::is_expression_kind(node) => Ok(Stmt::Expr(self.lower_value(node)?)),
            _ => Err(self.unsupported(node)),
        }
    }

    /// `let a = 1` / `var b = 2` / `const c = 3`。
    ///
    /// 关键字在 `Decl` 节点的**第一个 token** 上（不是 `text`，`text` 是名字）；
    /// 初值是 `children` 里非类型注解的那一个。
    fn lower_decl(&mut self, node: &Node) -> R<Stmt> {
        let name = node
            .text
            .clone()
            .ok_or_else(|| self.err(node, "声明缺少名字"))?;
        if name.contains('(') || name.contains(',') {
            return Err(self.err(
                node,
                "解构声明尚未下降到 MIR（等 tuple 那一轮）",
            ));
        }
        let keyword = self.keyword_at(node.start);
        if !matches!(keyword.as_str(), "let" | "var" | "const") {
            return Err(self.err(
                node,
                format!("声明关键字无法识别：{keyword}"),
            ));
        }
        let ty = self.type_of_node(node);
        let init = node
            .children
            .iter()
            .rev()
            .find(|child| {
                !matches!(
                    child.kind,
                    NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                )
            })
            .map(|child| self.lower_value(child))
            .transpose()?;
        let slot = self.declare(&name);
        // 初值是闭包时记下槽 → id：后续 `add(2, 3)` 才能认出是闭包调用。
        if let Some(init) = &init {
            let init_clone = init.clone();
            self.note_closure_binding(slot, &init_clone);
        }
        Ok(Stmt::Decl {
            slot,
            name,
            ty,
            mutable: keyword == "var",
            init,
            origin: self.origin_of(node),
        })
    }

    /// `ExprStmt` 的四种形态：普通表达式、`return`、复合赋值，以及
    /// `break` / `continue`（关键字本身是个**无子节点**的 ExprStmt，见 parser.rs）。
    fn lower_expr_stmt(&mut self, node: &Node) -> R<Stmt> {
        // `break` / `continue` 在 AST 里是「text = 关键字、没有子节点」的 ExprStmt。
        // 以前这里落到兜底的 `Stmt::Expr(Literal::Null)`——关键字被**静默**降成空语句，
        // 于是 MIR 路径下 `for i in 0...10 { if i == 3 { break } … }` 输出 55 而非 3，
        // 而且 IR / C 全都合法、编译器一声不响（2026-11-28 实测）。
        // 0031 D7.2 的循环控制语义要求它们在 MIR 里有真实表示。
        if node.children.is_empty() {
            match node.text.as_deref() {
                Some("break") => {
                    return Ok(Stmt::Break {
                        origin: self.origin_of(node),
                    });
                }
                Some("continue") => {
                    return Ok(Stmt::Continue {
                        origin: self.origin_of(node),
                    });
                }
                _ => {}
            }
        }
        let Some(expr) = node.children.first() else {
            return Ok(Stmt::Expr(Value::Literal(Literal::Null)));
        };
        // return 是一个 Unary，text 为 "return"（与 eval.rs 同口径）。
        if expr.kind == NodeKind::Unary && expr.text.as_deref() == Some("return") {
            return self.lower_return(node, expr);
        }
        // 赋值与复合赋值都落成 Binary，text 是操作符（"=" / "+=" …）。
        if expr.kind == NodeKind::Binary
            && expr.text.as_deref().and_then(Self::assign_op_of).is_some()
        {
            return self.lower_assign(node, expr);
        }
        Ok(Stmt::Expr(self.lower_value(expr)?))
    }

    /// return <值>：值可以缺省（裸 return）。
    ///
    /// stmt 是**语句**节点，报错位置取它——指到整句而不是那个 return 符号。
    /// 抽出来是因为语句 if 的分支体也可能就是 return（if c then return 1 else 2）：
    /// 它不能走 lower_value（表达式层没有语句的位置），于是两条路径共用这一处下降。
    fn lower_return(&mut self, stmt: &Node, expr: &Node) -> R<Stmt> {
        let value = match expr.children.first() {
            Some(inner) => Some(self.lower_value(inner)?),
            None => None,
        };
        Ok(Stmt::Return {
            value,
            origin: self.origin_of(stmt),
        })
    }

    /// 赋值 / 复合赋值（x = 1 / x += 1）。与 lower_return 同一个理由抽出来。
    fn lower_assign(&mut self, stmt: &Node, expr: &Node) -> R<Stmt> {
        let op = expr
            .text
            .as_deref()
            .and_then(Self::assign_op_of)
            .ok_or_else(|| self.err(expr, "无法识别的赋值操作符"))?;
        let target = expr
            .children
            .first()
            .ok_or_else(|| self.err(expr, "赋值缺少目标"))?;
        let value = expr
            .children
            .get(1)
            .ok_or_else(|| self.err(expr, "赋值缺少右值"))?;
        let target = self.lower_place(target)?;
        let value = self.lower_value(value)?;
        // `f = (x) => …` / `g = f` / `f = 42`：赋完值后槽的「闭包身份」要跟着变。
        self.note_assignment_binding(&target, op, &value);
        Ok(Stmt::Assign {
            target,
            op,
            value,
            origin: self.origin_of(stmt),
        })
    }

    fn assign_op_of(text: &str) -> Option<Option<BinOp>> {
        match text {
            "=" => Some(None),
            "+=" => Some(Some(BinOp::Add)),
            "-=" => Some(Some(BinOp::Sub)),
            "*=" => Some(Some(BinOp::Mul)),
            "/=" => Some(Some(BinOp::Div)),
            "mod=" => Some(Some(BinOp::Mod)),
            _ => None,
        }
    }    // ---- 控制流 ----

    fn lower_if(&mut self, node: &Node) -> R<Stmt> {
        let cond = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "if 缺少条件"))?;
        // 分支体的排布：条件之后的**每一个**子节点按顺序是 then / else（与 eval.rs 的
        // `branches` 同一口径）。以前这里只挑 **Block** 子节点，于是表达式形态的 if
        // （`if c then a else b`：两个分支都是值表达式，没有 Block）被降成了错的东西：
        //   - else 分支**整段丢掉**（`blocks.get(1)` 取不到）；
        //   - then 分支的值被降成一句 `Stmt::Expr`，块的 `tail` 是空的。
        // 函数尾位置时 MIR 里于是既没有 `else_block`、也没有块尾值，两个后端只能按
        // 「没有值」补一句 `return 0`——合法、可编译、不报错，静默错值。
        // `examples/bench/light/01-fib.henosis` 的 `fib` 就死在这里（2026-11-28）。
        let branches: Vec<&Node> = node.children.iter().skip(1).collect();
        let then_block = match branches.first() {
            Some(branch) => self.lower_branch(branch)?,
            None => return Err(self.err(node, "if 缺少 then 分支")),
        };
        let else_block = match branches.get(1) {
            Some(branch) => Some(self.lower_branch(branch)?),
            None => None,
        };
        Ok(Stmt::If {
            cond: self.lower_value(cond)?,
            then_block,
            else_block,
            origin: self.origin_of(node),
        })
    }

    /// 一个分支体落成 `Block`。
    ///
    /// 两种形态：
    ///
    /// - `{ … }`：保持块形态（多条语句、自己的尾值都留着）；
    /// - 语句形态（`return x`、`break` / `continue`、后置 `when` 的 `ExprStmt`）：
    ///   落成「语句 + 无尾值」；
    /// - 其余表达式：落成**块尾值**。`if c then a else b` 的两个分支就是这一类——
    ///   它必须是尾值，否则 `Stmt::If` 没有任何值可返回（见上一条注释的静默错值）。
    ///   **赋值也在这一类**（`else parent[x] = find(parent[x])`）：赋值是表达式，
    ///   MIR 里有 `Value::Assign` 承载它的值，不能再降成语句把值丢掉。
    fn lower_branch(&mut self, node: &Node) -> R<Block> {
        if node.kind == NodeKind::Block {
            return self.lower_block(node);
        }
        if let Some(stmt) = self.lower_statement_branch(node)? {
            return Ok(Block {
                stmts: vec![stmt],
                tail: None,
            });
        }
        // 分支是一条**没有值的调用**（`print` / `write` / 已判定为 void 的用户函数）：
        // 它是**语句**，不是块的值。落成块尾值会同时炸两个后端：
        //
        // - C：`(void)(hi_print_str("zero"); hi_nl(););` ——
        //   `(void)(stmt; stmt;)` 根本不是 C 表达式，编译失败；
        // - LLVM / void 函数：`emit_block` 把块尾当「值返回点」，生成 `ret void`，
        //   于是分支提前返回，分支后面的语句全成死代码（2026-12-02 实测：
        //   `if true then print("mid") else print("other")` 之后的 `print("after")` 丢失）。
        //
        // 判据是**类型**不是形状（见 `check::expr_is_unit_call`）：
        // `f()` 返回 Integer 就仍然是值，只有返回 None 的调用落这里。
        if crate::check::expr_is_unit_call(node, &self.void_call_names) {
            let value = self.lower_value(node)?;
            return Ok(Block {
                stmts: vec![Stmt::Expr(value)],
                tail: None,
            });
        }
        Ok(Block {
            stmts: Vec::new(),
            tail: Some(self.lower_value(node)?),
        })
    }

    /// 分支体是「一条语句」时把它落成 Stmt；是「一个值」时返回 None。
    ///
    /// 两种语句形态必须在这里认出来，**不能**交给 lower_value（那里没有语句的位置）：
    ///
    /// - break / continue 与后置 when 的 then 侧是 ExprStmt；
    /// - return 是 Unary。
    ///
    /// 赋值（Binary 的 `=`）**不在**这张表里：它是表达式，MIR 的 `Value::Assign`
    /// 承载它的值，所以它必须落到「块尾值」那一支——`if parent[x] == x then x else
    /// parent[x] = find(parent[x])`（examples/scenarios/algorithms/01-unite.henosis）
    /// 的 else 分支就是它。以前在这里把它当语句，值当场丢掉，`find` 在非根结点返回 0。
    ///
    /// 复合赋值仍在语句位置之外报错（见 lower_value）：值语义是「算完的新值」，
    /// 两个后端都只实现了语句形态。
    fn lower_statement_branch(&mut self, node: &Node) -> R<Option<Stmt>> {
        match node.kind {
            NodeKind::ExprStmt => Ok(Some(self.lower_stmt(node)?)),
            NodeKind::Unary if node.text.as_deref() == Some("return") => {
                Ok(Some(self.lower_return(node, node)?))
            }
            // 分支体是嵌套语句（if / while / for / switch）时按语句落，保持既有行为。
            NodeKind::If | NodeKind::While | NodeKind::For | NodeKind::Switch => {
                Ok(Some(self.lower_stmt(node)?))
            }
            _ => Ok(None),
        }
    }

    fn lower_while(&mut self, node: &Node) -> R<Stmt> {
        let cond = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "while 缺少条件"))?;
        let body = node
            .children
            .iter()
            .find(|child| child.kind == NodeKind::Block)
            .ok_or_else(|| self.err(node, "while 缺少循环体"))?;
        Ok(Stmt::While {
            cond: self.lower_value(cond)?,
            body: self.lower_block(body)?,
            origin: self.origin_of(node),
        })
    }

    /// 循环体：`{ ... }` 或单条语句（不带花括号的形式）。
    ///
    /// **必须在 `push_scope` 之后调用**——绑定名那时才进作用域。
    fn lower_for_body(&mut self, node: &Node) -> R<Block> {
        if node.kind == NodeKind::Block {
            self.lower_block(node)
        } else {
            Ok(Block {
                stmts: vec![self.lower_stmt(node)?],
                tail: None,
            })
        }
    }

    /// `for i, x in E` / `for x in E`，以及带 `with N parts` 的分区形式。
    ///
    /// AST 形状（实测）：
    ///
    /// ```text
    /// For
    ///   ForClause
    ///     Pattern i, x        // 绑定名（children 是 Name）
    ///     List [1, 2]         // 迭代表达式
    ///     Partition with 2 parts  // 有它才是分区循环
    ///   Block { ... }
    /// ```
    fn lower_for(&mut self, node: &Node) -> R<Stmt> {
        let clause = node
            .children
            .iter()
            .find(|child| child.kind == NodeKind::ForClause)
            .ok_or_else(|| self.err(node, "for 缺少循环头"))?;
        // 循环体可以是 `{ ... }`，也可以是不带花括号的单条语句（`for i in 1...n`
        // 换行缩进一条 `parent[i] = i`）——后者在 AST 里是普通语句节点，
        // 要包成单语句 Block，否则会被误判成「缺少循环体」。
        let body_node = node
            .children
            .iter()
            .find(|child| !matches!(child.kind, NodeKind::ForClause));
        let Some(body_node) = body_node else {
            return Err(self.err(node, "for 缺少循环体"));
        };
        // 只取节点引用；**降低必须发生在 `push_scope` 之后**（绑定名那时才在作用域里）。
        let body_node = body_node.clone();
        let pattern = clause
            .children
            .iter()
            .find(|child| child.kind == NodeKind::Pattern)
            .ok_or_else(|| self.err(clause, "for 缺少绑定模式"))?;
        let partition = clause
            .children
            .iter()
            .find(|child| child.kind == NodeKind::Partition);
        // 迭代表达式 = ForClause 里既不是 Pattern 也不是 Partition 的那个子节点。
        let iterable = clause
            .children
            .iter()
            .find(|child| {
                !matches!(child.kind, NodeKind::Pattern | NodeKind::Partition)
            })
            .ok_or_else(|| self.err(clause, "for 缺少迭代表达式"))?;

        let names: Vec<String> = pattern
            .children
            .iter()
            .filter_map(|child| child.text.clone())
            .collect();
        if names.is_empty() || names.len() > 2 {
            return Err(self.err(
                pattern,
                format!("for 的绑定个数不支持：{}", names.len()),
            ));
        }
        let iterable = self.lower_value(iterable)?;
        match partition {
            Some(partition) => {
                // 分区循环：两个绑定（段号 i、元素 x）。单绑定形式只有元素。
                let (part_name, item_name) = if names.len() == 2 {
                    (names[0].clone(), names[1].clone())
                } else {
                    (String::new(), names[0].clone())
                };
                let count = partition
                    .children
                    .first()
                    .ok_or_else(|| self.err(partition, "with N parts 缺少计数"))?;
                let parts = self.lower_value(count)?;
                // 0031 D6：`parts` 之后可选的 `timeout: <Duration>`。求值顺序与文本顺序
                // 一致（0028）：E → N → timeout，三者在**进入段作用域之前**求值，
                // 所以预算只算一次，不会每轮迭代重算，也不受段内绑定影响。
                let timeout = match partition.children.get(1) {
                    Some(node) => Some(self.lower_value(node)?),
                    None => None,
                };
                self.push_scope();
                let part_slot = if part_name.is_empty() {
                    // 单绑定形式：段号没有名字，但仍然要有一个槽承载它。
                    SymbolId(u32::MAX)
                } else {
                    self.declare(&part_name)
                };
                let item_slot = self.declare(&item_name);
                let body = self.lower_for_body(&body_node)?;
                self.pop_scope();
                Ok(Stmt::Partition {
                    part_slot: (part_slot, part_name),
                    item_slot: (item_slot, item_name),
                    iterable,
                    parts,
                    timeout,
                    body,
                    origin: self.origin_of(node),
                })
            }
            None => {
                let (index_name, item_name) = if names.len() == 2 {
                    (Some(names[0].clone()), names[1].clone())
                } else {
                    (None, names[0].clone())
                };
                self.push_scope();
                let index_slot = index_name
                    .as_ref()
                    .map(|name| (self.declare(name), name.clone()));
                let item_slot = (self.declare(&item_name), item_name);
                let body = self.lower_for_body(&body_node)?;
                self.pop_scope();
                Ok(Stmt::For {
                    index_slot,
                    item_slot,
                    iterable,
                    body,
                    origin: self.origin_of(node),
                })
            }
        }
    }

    /// `switch` 语句：先只支持「常量模式 + 块体」这一种形态，其余明确报错。
    fn lower_switch(&mut self, node: &Node) -> R<Stmt> {
        let scrutinee = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "switch 缺少被匹配值"))?;
        let arms_node = node
            .children
            .iter()
            .find(|child| child.kind == NodeKind::Block)
            .ok_or_else(|| self.err(node, "switch 缺少分支列表"))?;
        let scrutinee = self.lower_value(scrutinee)?;
        let mut arms = Vec::new();
        for arm in &arms_node.children {
            let pattern = arm
                .children
                .iter()
                .find(|child| child.kind == NodeKind::Pattern)
                .ok_or_else(|| self.err(arm, "switch 分支缺少模式"))?;
            let body_node = arm
                .children
                .iter()
                .find(|child| !matches!(child.kind, NodeKind::Pattern))
                .ok_or_else(|| self.err(arm, "switch 分支缺少分支体"))?;
            // **每个 arm 一个作用域**：模式里的载荷绑定（`Ok(v)` 的 `v`、
            // 裸名字绑定 `n`）是**本分支私有**的，分支结束必须消失。
            //
            // 以前这里没有作用域，`lower_pattern` 的 `declare` 直接落在函数作用域里，
            // 于是 `switch … { Ok(v) => 0 }` 之后的 `v` 被解析成那个载荷槽，
            // 而该槽在后端只存在于 switch 内 —— C 直接报
            // `use of undeclared identifier 'v'`（解释器却能正确找到外层的 `v`）。
            //
            // 顺序与 `lower_for` 的 Partition/For 分支一致：
            // 被匹配值先下降（在外面）、模式与分支体在作用域内、`pop_scope` 收尾。
            // `lower_block` 自己还会开一层作用域，分支体里的绑定名照样能解析。
            self.push_scope();
            let pattern = self.lower_pattern(pattern)?;
            // `A => return 10`：分支体是**表达式位**的 return。
            //
            // return 在 MIR 里只有 `Stmt::Return`（语句），值层没有对应变体，
            // 所以不能走 `lower_value`（那一层会报「return 只允许出现在语句位置」）。
            // 语句 switch 的分支体本来就允许块形态（`MatchBody::Block`），把这条
            // return 包成只有一条语句的块即可：两个后端都发成
            // `if (匹配) { { return 10; } }`，语义与解释器一致。
            //
            // 表达式 switch（`let v = switch … { A => return 1 }`）没有这条出路：
            // 那里分支体必须是值，而「有值的 return」在 MIR 里没有载体，继续报错。
            let body = if body_node.kind == NodeKind::Block {
                crate::ir::MatchBody::Block(self.lower_block(body_node)?)
            } else if Self::is_return_node(body_node) {
                let value = match body_node.children.first() {
                    Some(inner) => Some(self.lower_value(inner)?),
                    None => None,
                };
                crate::ir::MatchBody::Block(Block {
                    stmts: vec![Stmt::Return {
                        value,
                        origin: self.origin_of(body_node),
                    }],
                    tail: None,
                })
            } else {
                crate::ir::MatchBody::Value(self.lower_value(body_node)?)
            };
            self.pop_scope();
            arms.push(crate::ir::MatchArm {
                pattern,
                body,
                origin: self.origin_of(arm),
            });
        }
        Ok(Stmt::Switch {
            scrutinee,
            arms,
            origin: self.origin_of(node),
        })
    }

    fn lower_pattern(&mut self, node: &Node) -> R<crate::ir::Pattern> {
        if node.children.is_empty() {
            // `.name` 是**常量模式**（0030 L1 / 0004），不是绑定。
            if let Some(text) = node.text.clone() {
                return Ok(crate::ir::Pattern::Constant(text));
            }
            return Ok(crate::ir::Pattern::Wildcard);
        }
        match node.children.len() {
            1 => {
                let child = &node.children[0];
                match child.kind {
                    // `.name` 比的是 `Value::Str(名字)`（解释器 DotName 分支）——
                    // 与裸名字的 `Value::Variant` 是两回事，MIR 里分开记。
                    NodeKind::DotName => Ok(crate::ir::Pattern::Constant(
                        child.text.clone().unwrap_or_default(),
                    )),
                    // 字面量模式（`0 =>` / `"x" =>`）：原文记在 text 里，
                    // 分类交给 `classify_pattern_text`（两个后端共用的唯一判决点）。
                    NodeKind::Literal => Ok(crate::ir::Pattern::Literal(
                        child.text.clone().unwrap_or_default(),
                    )),
                    NodeKind::Wildcard => Ok(crate::ir::Pattern::Wildcard),
                    // `Ok(v)` / `Err(e)`：变体 + 载荷绑定。
                    // Call 的 text 是整段 `Ok(v)`，变体名在它的 callee（Name）上。
                    NodeKind::Call => {
                        let variant = child
                            .children
                            .first()
                            .and_then(|callee| callee.text.clone())
                            .ok_or_else(|| self.err(child, "变体模式缺少变体名"))?;
                        let param = child
                            .children
                            .iter()
                            .find(|c| c.kind == NodeKind::Param);
                        let payload = match param {
                            Some(param) => {
                                let inner = param.children.first().ok_or_else(|| {
                                    self.err(param, "变体载荷缺少绑定名")
                                })?;
                                let name = inner.text.clone().ok_or_else(|| {
                                    self.err(inner, "变体载荷缺少绑定名")
                                })?;
                                let slot = self.declare(&name);
                                Some((slot, name))
                            }
                            None => None,
                        };
                        Ok(crate::ir::Pattern::Variant {
                            name: variant,
                            payload,
                        })
                    }
                    _ => {
                        let name = child.text.clone().unwrap_or_default();
                        // union 变体（`Attack`）与变量绑定在 AST 里同形（都是 Name），
                        // 靠 0004 的命名约定区分：PascalCase 是变体名，camelCase 才是绑定。
                        //
                        // 变体名落 `Variant { payload: None }`，**不落 `Constant`**：
                        // 后者比的是文本内容（`.get` 那种），于是 `switch "Attack" {
                        // Attack => … }` 会拿 `strcmp` 比出命中，而解释器比的是
                        // `Value::Variant("Attack")`，结论是**不命中**（静默错分支）。
                        if Self::looks_like_type(&name) {
                            return Ok(crate::ir::Pattern::Variant {
                                name,
                                payload: None,
                            });
                        }
                        let slot = self.declare(&name);
                        Ok(crate::ir::Pattern::Bind(slot, name))
                    }
                }
            }
            _ => {
                // `Ok(re)` / `Err(e)` 这类**变体 + 载荷绑定**形态：Pattern 下是一个 Call，
                // Call 的名字是变体、实参是绑定名。载荷是单个绑定，所以记成一个 Bind。
                let first = &node.children[0];
                if first.kind == NodeKind::Call {
                    let variant = first.text.clone().unwrap_or_default();
                    if first.children.len() > 1 {
                        let inner = &first.children[1];
                        let name = inner
                            .children
                            .first()
                            .and_then(|child| child.text.clone())
                            .or_else(|| inner.text.clone())
                            .ok_or_else(|| self.err(inner, "变体载荷缺少绑定名"))?;
                        let slot = self.declare(&name);
                        // 模式本身按常量（变体名）记，载荷绑定由 MatchArm 之外的规则消费；
                        // 这里先返回 Bind，保证名字在作用域里可解析。
                        let _ = variant;
                        return Ok(crate::ir::Pattern::Bind(slot, name));
                    }
                }
                Err(self.err(
                    node,
                    "元组模式尚未下降到 MIR（SYN-15 开放项）",
                ))
            }
        }
    }

    // ---- 值 ----

    /// 下降一个右值。第一批只覆盖最小集，其余明确报错。
    fn lower_value(&mut self, node: &Node) -> R<Value> {
        match node.kind {
            NodeKind::Literal => self.lower_literal(node),
            // 字节串字面量（ADR 0044 D2）：与普通字面量同一条下降路径，
            // 解码后的字节落进 `Literal::Bytes`。
            NodeKind::BytesLiteral => self.lower_literal(node),
            NodeKind::Name => {
                let name = node
                    .text
                    .clone()
                    .ok_or_else(|| self.err(node, "名字节点缺少文本"))?;
                match self.resolve_and_capture(&name) {
                    Some(slot) => Ok(Value::Load(Place::Slot(slot))),
                    None => {
                        // 函数当值：`let f = add` 把 `add` 包成零捕获闭包（路线 A）。
                        // 必须**先于**下面的「首字母大写 = union 变体」判断：
                        // `fn GetName() ...` 是合法函数名，按 PascalCase 当成变体就静默错了。
                        if let Some(value) = self.lower_function_value(node, &name)? {
                            return Ok(value);
                        }
                        // 首字母大写且不在作用域里：union 变体（`Attack` / `Defend`）。
                        // 降成 VariantValue 而不是 Text——前者在 C 里是枚举常量，后者是字符串。
                        if Self::looks_like_type(&name) {
                            return Ok(Value::VariantValue(name));
                        }
                        Err(self.err(node, format!("未定义的变量 {name}")))
                    }
                }
            }
            NodeKind::Binary => {
                let op_text = node.text.clone().unwrap_or_default();
                // 赋值落在**值位置**：MIR 用 Value::Assign 承载，值是赋进去的值
                // （解释器的 assignment_as_tail_expression_returns_value 是语义凭证）。
                //
                // 复合赋值（+= 等）仍只允许在语句位置：它的值语义是「算完的新值」，
                // 生成侧要「读 - 算 - 写」，而两个后端目前只实现了语句形态。这里明确报错，
                // 不是静默降级——猜一个错值比拒绝编译危险得多。
                if let Some(assign) = Self::assign_op_of(&op_text) {
                    if assign.is_some() {
                        return Err(self.err(
                            node,
                            "复合赋值只允许出现在语句位置（赋值表达式目前只支持 =）",
                        ));
                    }
                    let target = node
                        .children
                        .first()
                        .ok_or_else(|| self.err(node, "赋值缺少目标"))?;
                    let value = node
                        .children
                        .get(1)
                        .ok_or_else(|| self.err(node, "赋值缺少右值"))?;
                    let target = self.lower_place(target)?;
                    let value = self.lower_value(value)?;
                    // 表达式位置的赋值同样是「闭包身份可能变了」（这里 op 恒为 None，
                    // 复合赋值在上面已明确拒绝）。
                    self.note_assignment_binding(&target, None, &value);
                    return Ok(Value::Assign {
                        target,
                        value: Box::new(value),
                        origin: self.origin_of(node),
                    });
                }
                // `is null` / `is not null`：可空判空（0004）。
                //
                // 解释器把它们算成**与语言层 null 的相等 / 不等**（`eval.rs:2725`），
                // 所以这里降成同形的 `Eq` / `Ne`——两个后端已有的
                // `emit_null_compare` 直接接管。不为它新造 IR 运算符：`BinOp` 在
                // `ir.rs`，而本批的可改范围里没有它，也不该为一个语法糖扩枚举。
                if matches!(op_text.as_str(), "is" | "is not") {
                    let right = node
                        .children
                        .get(1)
                        .ok_or_else(|| self.err(node, "is 缺少右操作数"))?;
                    if right.text.as_deref() != Some("null") {
                        return Err(self.err(
                            node,
                            "is / is not 只用于判空（`x is null` / `x is not null`）",
                        ));
                    }
                    let left = node
                        .children
                        .first()
                        .ok_or_else(|| self.err(node, "is 缺少左操作数"))?;
                    let origin = self.origin_of(node);
                    let compare = Value::Binary {
                        op: if op_text == "is not" { BinOp::Ne } else { BinOp::Eq },
                        left: Box::new(self.lower_value(left)?),
                        right: Box::new(Value::Literal(Literal::Null)),
                        origin,
                    };
                    // `is` → `==`、`is not` → `!=`：**逐字**取解释器的口径
                    // （`eval.rs:2725`：`"is" => lhs == rhs`、`"is not" => lhs != rhs`）。
                    // 不要再套一层 `not`——那会把 `is null` 变成 `is not null`。
                    return Ok(compare);
                }
                let op = match Self::binop_of(&op_text) {
                    Some(op) => op,
                    None => return Err(self.err(node, format!("未知二元运算符 {op_text}"))),
                };
                let left = node
                    .children
                    .first()
                    .ok_or_else(|| self.err(node, "二元运算缺少左操作数"))?;
                let right = node
                    .children
                    .get(1)
                    .ok_or_else(|| self.err(node, "二元运算缺少右操作数"))?;
                Ok(Value::Binary {
                    op,
                    left: Box::new(self.lower_value(left)?),
                    right: Box::new(self.lower_value(right)?),
                    origin: self.origin_of(node),
                })
            }
            NodeKind::Unary => {
                let text = node.text.clone().unwrap_or_default();
                if text == "return" {
                    return Err(self.err(node, "return 只允许出现在语句位置"));
                }
                let op = match text.as_str() {
                    "not" => UnOp::Not,
                    "-" => UnOp::Neg,
                    "+" => UnOp::Pos,
                    other => {
                        return Err(self.err(node, format!("未知一元运算符 {other}")));
                    }
                };
                let operand = node
                    .children
                    .first()
                    .ok_or_else(|| self.err(node, "一元运算缺少操作数"))?;
                Ok(Value::Unary {
                    op,
                    operand: Box::new(self.lower_value(operand)?),
                    origin: self.origin_of(node),
                })
            }
            NodeKind::Index => self.lower_index_value(node),
            NodeKind::Member => self.lower_member_value(node),
            NodeKind::List => self.lower_list(node),
            NodeKind::Call => self.lower_call(node),
            NodeKind::Then => self.lower_then(node),
            NodeKind::Map => self.lower_map(node),
            NodeKind::Tuple => self.lower_tuple(node),
            // 值位置的块：把块内语句塞进 Sequence 的 prelude，块尾值作为结果。
            // 宏体是 `{ ... }`，展开后正好落成这种形态。
            NodeKind::Block => {
                let block = self.lower_block_with_tail(node)?;
                match block.tail {
                    Some(value) => Ok(Value::Sequence {
                        prelude: block.stmts,
                        value: Box::new(value),
                        origin: self.origin_of(node),
                    }),
                    None => Err(self.err(
                        node,
                        "值位置的块没有尾表达式（块的值未定义）",
                    )),
                }
            }
            NodeKind::Lambda => self.lower_lambda(node),
            // `[ ... n ]` 与 `[ ... n ] filled with v`：AST 都是 ListFill。
            //
            // 这个节点此前被误当成「filled 的初值」——那只在 `with N parts` 一类
            // 语法里才成立。`[ ... n ]` 在值位置就是**定长列表构造**。
            NodeKind::ListFill => self.lower_list_fill(node),
            // `quote { ... }` 的产物是一段源码文本（0026），已在 AST 层定型。
            // `quote { ... }`：AST 是 Quote > Block > 语句。内容按**源码切片**取
            // （`meta.rs` 的 quote_text 同法），这样保留用户写下的原文，不用重建。
            NodeKind::Quote => {
                let span = self.span_of(node);
                let raw = self.src.get(span.start..span.end).unwrap_or_default();
                Ok(Value::Quote {
                    text: raw.to_string(),
                    origin: self.origin_of(node),
                })
            }
            // 宏调用：AST 层还没有展开（展开发生在生成期，见 meta.rs 与两个后端）。
            // 下降时按 `meta::expand` 展开成普通节点再下降——与解释器走同一条路径。
            NodeKind::MacroCall => {
                // 名字要从 Call 里取（MacroCall 的 text 是 `$$name(args)$$` 整段）。
                let (name, actual) = crate::meta::macro_call_parts(node)
                    .map_err(|message| self.err(node, message))?;
                let Some(definition) = self.macro_defs.get(&name).cloned() else {
                    return Err(self.err(node, format!("宏未定义：{name}")));
                };
                // 宏体局部名的后缀按**原生后端**的形状选（`___macroN`）：
                // MIR 的产物是给 C / LLVM 用的，而它们的卫生性约定是三连下划线 + 序号
                // （三连下划线不会出现在任何用户标识符里，见 meta.rs 的说明）。
                // 解释器那边用 `$lower`，那是它自己的中间名，不进 IR。
                // 序号从 1 开始（旧路径的第一个宏是 `___macro1`）。
                self.macro_seq += 1;
                let expanded = crate::meta::expand(&definition, &actual, &format!("___macro{}", self.macro_seq))
                    .map_err(|message| self.err(node, message))?;
                // ADR 0041 §8.6：宏展开产出的 `|>` 必须再经过同一糖化路径；类型 / 导入别名
                // 上下文取**整个程序**，展开片段自己看不到顶层类型与 import。
                let program = self.program_root.unwrap_or(&expanded);
                let (expanded, pipe_errors) = crate::pipe::sugar_with_program(
                    &expanded,
                    program,
                    &crate::symbols::SymbolTable::default(),
                );
                if let Some(error) = pipe_errors.first() {
                    let offending = Node {
                        kind: NodeKind::Binary,
                        start: error.start,
                        end: error.end,
                        text: Some("|>".to_string()),
                        children: Vec::new(),
                    };
                    return Err(self.err(&offending, error.message.clone()));
                }
                self.lower_value(&expanded)
            }
            // `comptime { expr }`：同一次运行内只求值一次并缓存（0026）。
            //
            // AST 是 Macro > Block，且这个 Macro 的 text 为空（具名宏的 text 是名字）。
            // 下降成 Value::Comptime，带上稳定的 cache_id；后端据此生成静态槽，
            // 而不是把块当普通表达式每次重算。
            NodeKind::Macro => {
                if node.text.as_deref().is_some_and(|text| !text.is_empty()) {
                    return Err(self.err(
                        node,
                        "具名宏声明不该出现在值位置（宏定义只登记、不下降）",
                    ));
                }
                let block = node
                    .children
                    .iter()
                    .find(|child| child.kind == NodeKind::Block)
                    .ok_or_else(|| self.err(node, "comptime 缺少块"))?;
                if let Some(what) = crate::meta::comptime_io_call(block) {
                    return Err(self.err(node, crate::meta::comptime_io_message(&what)));
                }
                let mut inner = self.lower_block(block)?;
                // 与值位置的 Block 同口径：末位是 ExprStmt 时它的值就是块的值。
                //
                // **不要写成 `if let Some(Stmt::Expr(v)) = stmts.pop()`**：pop 会先执行，
                // 不匹配时那条语句已被弹出并丢弃（Rust 的 if-let 是先求值再匹配）。
                if inner.tail.is_none() && matches!(inner.stmts.last(), Some(Stmt::Expr(_))) {
                    if let Some(Stmt::Expr(value)) = inner.stmts.pop() {
                        inner.tail = Some(value);
                    }
                }
                // `comptime { runs = runs + 1 }` 的末位是**赋值语句**：块的值就是
                // 「赋值表达式的值」（与解释器 eval_assign 返回 Flow::Value 同口径）。
                //
                // 所以把整条赋值**提升成尾值** `Value::Assign`，而不是「语句留在前导里、
                // 右值另存一份当尾值」。后者有两个坑：
                //
                // 1. 右值被求值**两次**（一次在赋值语句里、一次在尾值里）——右值带副作用
                //    时结果直接错；
                // 2. 生成侧拿不到「这条赋值就是尾值」这个信息：C 把前导末位赋值**当成**
                //    值，LLVM 把前导末位赋值**重读槽**当成值，于是「前导有副作用 + 尾值
                //    另有表达式」的块（`comptime { runs = runs + 1; runs * 40 + 2 }`）
                //    在被两端各自猜错，三路分裂成 42 / 1 / 1（2026-11-28 实测）。
                //
                // 复合赋值不在这里提升：`Value::Assign` 不承载 `op`（复合赋值在下降时
                // 已展开成读 - 算 - 写）。明确拒绝，不猜一个值。
                if inner.tail.is_none() {
                    if let Some(Stmt::Assign {
                        target,
                        op,
                        value,
                        origin,
                    }) = inner.stmts.last()
                    {
                        if op.is_some() {
                            return Err(self.err(
                                node,
                                "comptime 块的末位不能是复合赋值（块的值只认 = 的赋值表达式）",
                            ));
                        }
                        let target = target.clone();
                        let value = value.clone();
                        let origin = origin.clone();
                        inner.stmts.pop();
                        inner.tail = Some(Value::Assign {
                            target,
                            value: Box::new(value),
                            origin,
                        });
                    }
                }
                // `comptime { return 7 }` 的末位是 **return**：解释器的
                // `eval_comptime` 把块内 `Flow::Return(v)` 直接当作块值（return 不
                // 穿透 comptime，只在块内生效，见 eval.rs:1254-1258），所以这里的
                // 语义就是「槽位存 7」。旧直译的 comptime 生成器也把这条 return 当
                // 块值（`cbackend` 的「comptime 块内的 return 只能作为块的最后一条
                // 语句」），两边同一口径。
                //
                // 只认**块尾**这一种形态：块中间的 / 分支里的 return 需要把返回值
                // 冒出到块外，那是另一套语义（解释器同样不做），保持报错。
                if inner.tail.is_none() {
                    if let Some(Stmt::Return {
                        value: Some(value), ..
                    }) = inner.stmts.last()
                    {
                        let value = value.clone();
                        inner.stmts.pop();
                        inner.tail = Some(value);
                    }
                }
                let Some(value) = inner.tail else {
                    return Err(self.err(node, "comptime 块没有值（末位不是表达式）"));
                };
                // 缓存键 =「这个 comptime 节点在源码里的哪一处」，不是「第几个遇到的」。
                //
                // 键与 origin.span.start 是同一个数（两者都走 span_of），所以 IR 里记的
                // 溯源信息与缓存身份不会漂：宏展开复制出的多个副本带着**宏体定义处**的
                // start / end（meta::rewrite_macro_body 只改 text 与 children，不碰位置），
                // 它们在这里落进同一格、共享同一个 id —— 正是 D1 要的「宏副本视为同一节点」。
                //
                // 反过来，两处源码书写的 comptime 各有各的起点字节，各自分配一个新号，
                // 即使文本逐字相同也不共享（D1 的后半句）。
                let origin = self.origin_of(node);
                let cache_id = self.comptime_id(origin.span.start);
                Ok(Value::Comptime {
                    cache_id,
                    prelude: inner.stmts,
                    value: Box::new(value),
                    origin,
                })
            }
            NodeKind::IfExpr => self.lower_if_expr(node),
            NodeKind::SwitchExpr => self.lower_switch_expr(node),
            // `swap(a, b) by ref`：Postfix 的 text 是 "by ref"，children[0] 是那个 Call。
            // 它把**整次调用的所有实参**标成 Ref（0004 的 by ref 是调用级修饰）。
            NodeKind::Postfix => {
                match node.text.as_deref() {
                    Some("?") => self.lower_try(node),
                    Some("by ref") => self.lower_call_by_ref(node),
                    other => Err(self.err(
                        node,
                        format!("未知的后缀修饰：{}", other.unwrap_or("")),
                    )),
                }
            }
            // `.upper` 这类选项集成员：在 IR 里是常量文本（由 Callee::Builtin 承载 owner）。
            NodeKind::DotName => Ok(Value::Literal(Literal::Text(
                node.text.clone().unwrap_or_default(),
            ))),
            _ => Err(self.unsupported(node)),
        }
    }

    /// 值位置的成员访问：先认**只读常量命名空间**，其余才是字段读。
    ///
    /// MIR 路线原先整块漏了这一支：`Json.Constants.Null` / `Math.Constants.Pi`
    /// 一律按 `Place::Field` 下降，接收者 `Json` / `Math` 于是被当成变量解析，
    /// 报「未定义的变量 Json」——错误指向变量解析，看着像「缺个值变体」，
    /// 实际根因是**成员访问的点名字判定**（见下方探针与提交说明）。
    ///
    /// 常量的数值/文本只有一份事实源（`eval::math_constant` /
    /// `eval::integer_constant` / `time::time_constant`），这里按与旧直译后端
    /// 同一张表折叠成字面量——旧路径在 `cbackend` 里也是这么落成 C 字面量的。
    ///
    /// `Json.Constants.Null` 是唯一例外：它是**运行时分配的值节点**，不是标量，
    /// 落成字面量就是静默错值（见下）。
    fn lower_member_value(&mut self, node: &Node) -> R<Value> {
        // `this.<字段>`：与裸字段名同一形态（读到那个字段槽），不是字段链。
        if let Some(slot) = self.this_field_slot(node) {
            return Ok(Value::Load(Place::Slot(slot)));
        }
        let Some(path) = crate::parser::member_path(node) else {
            return self.lower_field_value(node);
        };
        // 只读命名空间不能整体取值（与解释器 / 两个旧后端同一句文案）。
        if matches!(
            path.as_str(),
            "Math.Constants" | "Integer.Constants" | "Time.Constants" | "Json.Constants"
        ) {
            return Err(self.err(node, format!("{path} 是只读命名空间，不能单独取值")));
        }
        if let Some(value) = crate::eval::math_constant(&path) {
            // 与旧 C 路径同形（`format!("{value:?}")`）：f64 的最短往返写法，
            // 不在这里另定精度口径。
            return Ok(Value::Literal(Literal::Float(format!("{value:?}"))));
        }
        if let Some(value) = crate::eval::integer_constant(&path) {
            return Ok(Value::Literal(Literal::Int(value)));
        }
        if let Some(value) = crate::time::time_constant(&path) {
            return Ok(Value::Literal(Literal::Text(value.to_string())));
        }
        if path == "Json.Constants.Null" {
            // JSON 的 null 是一个**值**（`hi_json_null_value()`，运行时分配一个节点），
            // 与语言层表示缺席的 `null` 不是一回事（json.md 明说两者不互相隐式转换）。
            //
            // **不能折叠成 `Literal::Null`**：那是语言 null，C 侧落成 `0`、
            // LLVM 侧根本不支持该字面量——折过去是**静默错值**，不是报错。
            //
            // 用**零参内建调用**承载它：`Callee::Builtin { owner: "Json", name: "Constants.Null" }`。
            //
            // 为什么不给 `Value` 加一个变体：那要同时改 `encode_value_names`（本文件）
            // 与 `ir_to_c` / `ir_to_llvm` 里 4 处穷尽匹配（实测），而这一阶段不许碰两个后端；
            // 加变体会让整个 crate 编译不过，同树上还有别的会话在改 `ir_to_c.rs`。
            // 语义上也更贴：生成形态本来就是一次零参运行时调用，MIR 与生成一对一同形。
            // 名字保留用户写的成员路径（`Constants.Null`），后端分派与错误文案都还能对上源码。
            return Ok(Value::Call {
                callee: crate::ir::Callee::Builtin {
                    owner: "Json".to_string(),
                    name: "Constants.Null".to_string(),
                },
                recv: None,
                args: Vec::new(),
                origin: self.origin_of(node),
            });
        }
        self.lower_field_value(node)
    }

    /// **读**路径：`xs[i]` —— 基座可以是任意有值的表达式。
    ///
    /// 与写路径的分歧只有 `lower_read_place` 那一处，见那个函数的说明。
    fn lower_index_value(&mut self, node: &Node) -> R<Value> {
        let (prelude, place) = self.lower_read_place(node)?;
        Ok(self.read_sequence(prelude, Value::Index(place), node))
    }

    /// **读**路径：`p.x` —— 基座可以是任意有值的表达式。
    fn lower_field_value(&mut self, node: &Node) -> R<Value> {
        let (prelude, place) = self.lower_read_place(node)?;
        Ok(self.read_sequence(prelude, Value::Field(place), node))
    }

    /// 读路径的「位置」：`Name` / `this.f` / `Member` / `Index` 递归下降，
    /// **基座是临时值时先求值落槽**；其余形态（构造 / 调用 / 字面量 / 条件式…）
    /// 整体求值后落槽。
    ///
    /// 这是「读」与「写」**唯一**的分歧点：
    ///
    /// | 路径 | 基座 |
    /// |---|---|
    /// | 写（`lower_place`） | 只认左值——临时值没有地址可写 |
    /// | 读（这里） | 任何有值的表达式——读从来不要求「能被赋值」 |
    ///
    /// 以前只有 `lower_place` 一条实现、两个方向共用，于是纯读的 `R(x: 5).x` 被按
    /// 「赋值目标」判据拒掉（`此构造不能作为赋值目标：Call`）——那句话本身是对的，
    /// 只是用在了没有赋值的地方。`R(x: 5).x = 1` 仍然要拒：它走写路径。
    ///
    /// 左值形态**逐字复用 `lower_place`**（不放宽任何判据），所以
    /// `p.x` / `xs[i]` / `this.f` 的产物与改动前逐字节相同；
    /// 只有「根是临时值」的那条链上才多出一条前置语句。
    ///
    /// `f().x.y` 不会为每一层各开一个槽：临时值只有**根**那一处，
    /// 上面几层是 `Place::Field(Place::Field(Slot, …), …)`，与 `p.x.y` 同形。
    fn lower_read_place(&mut self, node: &Node) -> R<(Vec<Stmt>, Place)> {
        match node.kind {
            NodeKind::Name => Ok((Vec::new(), self.lower_place(node)?)),
            // `this.<字段>`：与写路径同一条捷径（折成一个槽）。
            NodeKind::Member if self.this_field_slot(node).is_some() => {
                let slot = self
                    .this_field_slot(node)
                    .ok_or_else(|| self.err(node, "字段访问缺少接收者"))?;
                Ok((Vec::new(), Place::Slot(slot)))
            }
            NodeKind::Member => {
                let base = node
                    .children
                    .first()
                    .ok_or_else(|| self.err(node, "字段访问缺少接收者"))?;
                // Member 的 text 带前导点（`.x`），字段名要去掉它。
                let field = node
                    .text
                    .clone()
                    .map(|text| text.trim_start_matches('.').to_string())
                    .ok_or_else(|| self.err(node, "字段访问缺少字段名"))?;
                let (prelude, base_place) = self.lower_read_place(base)?;
                Ok((prelude, Place::Field(Box::new(base_place), field)))
            }
            NodeKind::Index => {
                let base = node
                    .children
                    .first()
                    .ok_or_else(|| self.err(node, "下标缺少接收者"))?;
                let index = node
                    .children
                    .get(1)
                    .ok_or_else(|| self.err(node, "下标缺少索引"))?;
                let (prelude, base_place) = self.lower_read_place(base)?;
                let index_value = self.lower_value(index)?;
                Ok((
                    prelude,
                    Place::Index(Box::new(base_place), Box::new(index_value)),
                ))
            }
            // 根是临时值（构造 / 调用 / 字面量 / 条件式 / 块 …）：整体求值后落槽。
            //
            // **只求值一次**：`f().x` 里 `f()` 不能因为「要取字段」再调一遍。
            _ => {
                let value = self.lower_value(node)?;
                Ok(self.temporary_place(node, value))
            }
        }
    }

    /// 把一个**已经求值好**的临时值落进临时槽：返回 (前置语句, 那个槽)。
    ///
    /// 名字沿用 `hi_t{N}`（与 `?` 的临时槽同一套：生成侧的临时符号规范化认得它）。
    /// 类型留 `Unknown`：两个后端的 `Stmt::Decl` 都会按**初值形态**补齐
    /// （`ir_to_c::sequence_decl_ctype` / `ir_to_llvm::emit_decl`）——
    /// 这里先猜一个只会把报错位置推离根因两跳。
    fn temporary_place(&mut self, node: &Node, value: Value) -> (Vec<Stmt>, Place) {
        self.temp_seq += 1;
        let name = format!("hi_t{}", self.temp_seq);
        let slot = self.declare(&name);
        let decl = Stmt::Decl {
            slot,
            name,
            ty: Ty::Unknown,
            mutable: false,
            init: Some(value),
            origin: self.origin_of(node),
        };
        (vec![decl], Place::Slot(slot))
    }

    /// 需要前置语句的读：用 `Value::Sequence` 承载（`then` / `?` 用的是同一个载体）。
    ///
    /// 前置语句为空时**原样返回**那个值——既有程序（基座都是左值）的 MIR 因此
    /// 与改动前逐字节相同，这是「不漂」的前提。
    fn read_sequence(&mut self, prelude: Vec<Stmt>, value: Value, node: &Node) -> Value {
        if prelude.is_empty() {
            return value;
        }
        Value::Sequence {
            prelude,
            value: Box::new(value),
            origin: self.origin_of(node),
        }
    }

    /// `Call`：用户函数 / 记录构造器 / 方法 / 内建四种形态。
    ///
    /// AST 形状（实测）：
    ///
    /// ```text
    /// Call add(1, 2)              // 直接调用：children[0] 是 Name
    ///   Name add add
    ///   Param 1 / Param 2
    /// Call "abc".to(.upper)        // 方法调用：children[0] 是 Member
    ///   Member .to "abc".to       // text = "to"，children[0] 是接收者
    ///   Param .upper
    /// Call Math.abs(-7)           // 静态方法：children[0] 同样是 Member
    ///   Member .abs Math.abs
    ///     Name Math Math          // 接收者是**类型名**而不是值
    /// ```
    /// 把「按源码顺序求值的实参临时量」放进 Value::Sequence 的前导语句里。
    ///
    /// 调用表达式本身只引用这些槽，因此字段序不会改变求值顺序（ADR 0028）。
    fn call_with_prelude(&self, node: &Node, prelude: Vec<crate::ir::Stmt>, value: Value) -> Value {
        if prelude.is_empty() {
            return value;
        }
        Value::Sequence {
            prelude,
            value: Box::new(value),
            origin: self.origin_of(node),
        }
    }
    fn lower_call(&mut self, node: &Node) -> R<Value> {
        let callee_node = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "调用缺少被调用者"))?;
        // 实参：`Param` 包装的表达式；`by ref` 在 Param 的 With 子节点上。
        let mut args = Vec::new();
        for param in node
            .children
            .iter()
            .skip(1)
            .filter(|child| child.kind == NodeKind::Param)
        {
            let value_node = param
                .children
                .iter()
                .find(|child| !matches!(child.kind, NodeKind::With))
                .ok_or_else(|| self.err(param, "实参缺少表达式"))?;
            let mode = if Self::is_by_ref(param) {
                crate::ir::ArgMode::Ref
            } else {
                crate::ir::ArgMode::Value
            };
            let value = self.lower_value(value_node)?;
            // 函数值暂时不能作实参：语言里还没有函数类型，两个原生后端只能把
            // 闭包值当函数指针传过去（形参在 MIR 里是 Unknown → 整数），而解释器
            // 的迭代器回调位置只认 lambda（`Step::Map(usize)`）。三路会分裂，
            // 所以明确拒绝——「函数类型 + 高阶签名」是下一批的事。
            if let Value::Closure { id, .. } = &value {
                if let Some(fn_name) = self.fn_value_closure_names.get(&id.0).cloned() {
                    return Err(self.err(
                        value_node,
                        format!("函数 {fn_name} 的值暂时不能作实参（语言还没有函数类型；先在函数里按名调用）"),
                    ));
                }
            }
            args.push(crate::ir::Arg {
                value,
                mode,
                origin: self.origin_of(param),
            });
        }
        match callee_node.kind {
            NodeKind::Name => {
                let name = callee_node
                    .text
                    .clone()
                    .ok_or_else(|| self.err(callee_node, "调用缺少函数名"))?;
                // `Cell(v)` 是**自由函数构造**（0030 的共享单元），不是用户函数、
                // 也不是类型构造——它没有 `Cell` 这个类型名登记。降成内建。
                if name == "Cell" {
                    return Ok(Value::Call {
                        callee: crate::ir::Callee::Builtin {
                            owner: "Cell".to_string(),
                            name: "new".to_string(),
                        },
                        recv: None,
                        args,
                        origin: self.origin_of(node),
                    });
                }
                // 调用顺序：先看是不是「绑定了闭包的变量」，再看是不是构造器，最后才是函数。
                // 闭包变量优先：`let add = (a, b) => ...` 之后 `add(2, 3)` 是闭包调用，
                // 而函数表里根本没有 `add`。
                // 槽与 id 都要：**槽决定从哪一格取闭包值**（别名 `let g = f` 之后
                // `g(1)` 必须读 `g` 的槽，不能读 `f` 的），id 决定形状（返回类型 /
                // 形参个数 / 环境布局）。同一条闭包可以有多个槽（原始绑定 + 各层别名）。
                // **内建 net 构造器优先于同名闭包变量**：解释器 `eval_call`
                // （eval.rs:3625）先查 `net::constructor_fields`，再落到闭包/函数。
                // 不这样判的话 `let Tls = (x) => x + 1; Tls(41)` 会被降成 0 参闭包调用
                // （位置实参已按内建语义丢弃），两个原生后端直接编译失败（net-review F5）。
                let net_ctor = !self.type_names.contains(&name)
                    && crate::net::constructor_fields(&name).is_some();
                let closure_slot = if net_ctor {
                    None
                } else {
                    self.resolve(&name).and_then(|slot| {
                        self.closure_slots
                            .get(&slot)
                            .copied()
                            .map(|id| (slot, id))
                    })
                };
                // 闭包在**调用位置**被引用，也是「内层用到了外层的值」，同样要登记捕获。
                //
                // 只按 `Callee::Closure { id, .. }` 生成调用是不够的：调用位置的槽还得进
                // `captured`，生成期才知道「要调的那个闭包值在环境的哪一格」。
                // 调用位置不登记，内层环境里就没有它（0035 §3.5 第 4、5 条）。
                //
                // 判据先看 `closure_slots`：普通函数名根本不在作用域里（`resolve` 返回 `None`），
                // 所以不会因为一个函数调用就凭空多出捕获。
                if closure_slot.is_some() {
                    self.resolve_and_capture(&name);
                }
                // 函数值的元数在下降期就报：生成侧的文案带内部符号（`hi_lam_3 需要
                // 2 个实参`），对 `let f = add; f(1)` 这种写法毫无帮助。
                // 只对「函数当值」的包装闭包生效，lambda 的元数错误保持原有行为。
                if let Some((_, id)) = closure_slot {
                    if let Some(fn_name) = self.fn_value_closure_names.get(&id.0).cloned() {
                        let want = self
                            .closures
                            .get(id.0 as usize)
                            .map(|closure| closure.params.len())
                            .unwrap_or(0);
                        // 包装闭包的形参就是原函数的形参（形状由签名决定），所以
                        // 省略的实参同样按默认值补——判据仍是 `check::align_args` 那份。
                        self.fill_default_args(node, &fn_name, &mut args)?;
                        if args.len() != want {
                            return Err(self.err(
                                node,
                                format!("{fn_name} 需要 {want} 个实参，实际 {}", args.len()),
                            ));
                        }
                    }
                }
                // 构造实参按**字段名**重排（而不是按源码顺序直接落位）。
                //
                // 级联实体按名字绑字段（`eval.rs` 的实例化：`values.insert(field, value)`），
                // 而两个原生后端的构造器都按**实参位置**对应字段顺序
                // （`ir_to_c.rs` 的 `layout.get(index)` / `ir_to_llvm.rs` 的
                // `layout.fields[index]`）。两边判据不一致的后果是**静默错值**：
                // `P(y: 2, x: 1)` 在解释器给 `x=1, y=2`，两个后端一起给 `x=2, y=1`
                // ——两个后端互相一致所以三路对拍发现不了，只有拿解释器做基准才看得出来。
                //
                // 排在这里（而不是生成阶段）：实参名只在 AST 的 `Param.text` 上，
                // MIR 的 `Value::Call` 不带名字。`lower` 是最后一个还看得见名字的地方。
                //
                // 判据复用 `check::align_args` —— 与函数调用**同一套**命名实参规则
                // （命名实参按名落位、位置实参填未占用的格子）。不另写一份对齐。
                // 命名实参按源码顺序求值、按字段顺序装配：前导语句在这里累积。
                let mut call_prelude: Vec<crate::ir::Stmt> = Vec::new();
                if self.type_names.contains(&name) {
                    let order = self.construct_fields.get(&name).cloned().unwrap_or_default();
                    let arg_names: Vec<Option<&str>> = node
                        .children
                        .iter()
                        .skip(1)
                        .filter(|child| child.kind == NodeKind::Param)
                        .map(|child| child.text.as_deref())
                        .collect();
                    if arg_names.iter().any(|name| name.is_some()) {
                        if arg_names.len() != args.len() {
                            return Err(self.err(
                                node,
                                format!("构造 {name} 的实参形状无法对齐"),
                            ));
                        }
                        let signature = crate::check::Signature {
                            // 构造字段没有默认值：省略的字段在两个后端里都是零初始化，
                            // 所以必填数是全量。写成 required = total 会让
                            // `P(x: 1)` 这类**只给一部分字段**的既有写法变成 TooFew
                            // ——那是另一条语义，不在这次修复里改（后端今天按
                            // `(P){ .x = 1 }` 余项零初始化，解释器给 null）。
                            required: 0,
                            total: order.len(),
                            names: order.clone(),
                            has_default: vec![true; order.len()],
                        };
                        let slots = match crate::check::align_args(&signature, &arg_names) {
                            Ok(slots) => slots,
                            Err(error) => {
                                return Err(self.err(
                                    node,
                                    crate::check::align_message(&name, &error),
                                ));
                            }
                        };
                        // 按字段顺序重排：`None` 的格子补一个零值占位。
                        //
                        // 补占位而不是跳过：生成侧是「第 index 个实参 → 第 index 个字段」，
                        // 少一个实参就会整体错位（`P(x: 1)` 的 `1` 会落到别处）。
                        let mut aligned: Vec<crate::ir::Arg> = Vec::with_capacity(order.len());
                        for index in 0..order.len() {
                            match slots[index] {
                                Some(position) => aligned.push(args[position].clone()),
                                None => {
                                    let origin = self.origin_of(node);
                                    aligned.push(crate::ir::Arg {
                                        value: Value::Literal(crate::ir::Literal::Null),
                                        mode: crate::ir::ArgMode::Value,
                                        origin,
                                    });
                                }
                            }
                        }
                        args = aligned;
                    }
                } else if let Some(builtin_fields) = crate::net::constructor_fields(&name) {
                    // **内建 net 记录构造**（Url / HeaderEntry / Header / Request / Response /
                    // Tls / NetError）。解释器（eval.rs:3625）只认**命名**实参：按字段名装配，
                    // 未知字段报错，位置实参被完全忽略（不求值）。原生后端却按实参位置对应
                    // 字段顺序——不在这里对齐的话，`HeaderEntry(value: "v", name: "n")`
                    // 两个后端都会给反（实测解释器 name=n,value=v；C 给出 name=v,value=n）。
                    //
                    // 同一张表（net::constructor_fields）既是字段顺序也是合法字段清单；
                    // `align_args` 与用户 record 构造 / 函数调用共用。
                    let params: Vec<&Node> = node
                        .children
                        .iter()
                        .skip(1)
                        .filter(|child| child.kind == NodeKind::Param)
                        .collect();
                    let mut named_positions: Vec<usize> = Vec::new();
                    let mut named: Vec<Option<&str>> = Vec::new();
                    for (index, param) in params.iter().enumerate() {
                        let Some(field) = param.text.as_deref() else {
                            continue;
                        };
                        if !builtin_fields.contains(&field) {
                            return Err(self.err(*param, format!("{name} 没有字段 {field}")));
                        }
                        named_positions.push(index);
                        named.push(Some(field));
                    }
                    if named.is_empty() {
                        // 只有位置实参：解释器全部忽略 → 构造结果为全 null。
                        args.clear();
                    } else {
                        let signature = crate::check::Signature {
                            required: 0,
                            total: builtin_fields.len(),
                            names: builtin_fields.iter().map(|s| s.to_string()).collect(),
                            has_default: vec![true; builtin_fields.len()],
                        };
                        // 重复命名实参：**统一拒绝**（net-review B2；解释器侧同样拒绝）。
                        // 复用 align_args 的 Duplicate 文案，与用户 record / 函数调用同一条。
                        let slots = match crate::check::align_args(&signature, &named) {
                            Ok(slots) => slots,
                            Err(error) => {
                                return Err(self.err(
                                    node,
                                    crate::check::align_message(&name, &error),
                                ));
                            }
                        };
                        // **求值顺序（ADR 0028，左到右）**：先按源码顺序把每个命名实参落到
                        // 临时槽（prelude），再按字段顺序引用这些槽。只重排「引用」，不重排
                        // 「求值」——否则 Tls(serverName: next(), verify: next()) 的副作用
                        // 顺序会与解释器相反（net-review B1）。
                        let mut field_slots: Vec<Option<(crate::ir::SymbolId, crate::ir::Origin)>> =
                            vec![None; builtin_fields.len()];
                        for position in 0..named_positions.len() {
                            let Some(field_index) =
                                slots.iter().position(|slot| *slot == Some(position))
                            else {
                                continue;
                            };
                            let (value, origin) = (
                                args[named_positions[position]].value.clone(),
                                args[named_positions[position]].origin,
                            );
                            // 无副作用的字面量不落临时槽：既没有求值顺序可保，也避免
                            // 空列表字面量被 Unknown 槽推断成 hi_ilist（再塞进
                            // hi_rlist/hi_slist 目标会 C 编译失败：Tls(roots: []) /
                            // Header(entries: [])）。
                            let pure = match &value {
                                Value::Literal(_) => true,
                                Value::List {
                                    items: crate::ir::ListInit::Items(items),
                                    ..
                                } => items.is_empty(),
                                _ => false,
                            };
                            if pure {
                                continue;
                            }
                            let (decls, place) = self.temporary_place(node, value);
                            call_prelude.extend(decls);
                            if let crate::ir::Place::Slot(slot) = place {
                                field_slots[field_index] = Some((slot, origin));
                            }
                        }
                        let mut aligned: Vec<crate::ir::Arg> =
                            Vec::with_capacity(builtin_fields.len());
                        for index in 0..builtin_fields.len() {
                            if let Some((slot, origin)) = field_slots[index] {
                                aligned.push(crate::ir::Arg {
                                    value: Value::Load(crate::ir::Place::Slot(slot)),
                                    mode: crate::ir::ArgMode::Value,
                                    origin,
                                });
                            } else if let Some(position) = slots[index] {
                                aligned.push(args[named_positions[position]].clone());
                            } else {
                                let origin = self.origin_of(node);
                                aligned.push(crate::ir::Arg {
                                    value: Value::Literal(crate::ir::Literal::Null),
                                    mode: crate::ir::ArgMode::Value,
                                    origin,
                                });
                            }
                        }
                        args = aligned;
                    }
                }
                // 方法体里的**裸方法名**：`fn twice() => "{greet()}"`。
                //
                // 顺序与解释器 `eval_call` 一致：闭包变量 → 构造 → **内建全局** →
                // **顶层函数** → 当前类型的方法。前四步都不成立时才落到方法，
                // 因此「方法体里的裸名以前解析到顶层函数」的既有语义不会被抢走。
                //
                // 发的是 `Callee::Method(name)` + `recv: SelfValue`：接收者就是 `this`。
                // 落到哪个实现由后端按 `self` 的实际布局查表——接口默认方法在两个
                // 后端都是逐实现类复制的，复制体里的 `self` 就是实现类，动态派发自带。
                if closure_slot.is_none() && !self.type_names.contains(&name) && !net_ctor {
                    if let Some(owner) = self.method_owner.clone() {
                        if !Self::is_builtin_global_call(&name)
                            && self.overloads.declaration_count(&name) == 0
                        {
                            if let Some(method) = self.bare_method_of(&owner, &name) {
                                return Ok(self.call_with_prelude(
                                    node,
                                    call_prelude,
                                    Value::Call {
                                        callee: crate::ir::Callee::Method(method),
                                        recv: Some(Box::new(Value::SelfValue)),
                                        args,
                                        origin: self.origin_of(node),
                                    },
                                ));
                            }
                        }
                    }
                }
                let callee = match closure_slot {
                    Some((slot, id)) => crate::ir::Callee::Closure { id, slot },
                    None if self.type_names.contains(&name) => {
                        crate::ir::Callee::Construct(name)
                    }
                    None => {
                        // 重载调用点：按实参类型决议出产物名（与旧路径同一份 resolve_call）。
                        let resolved = self
                            .typer
                            .as_ref()
                            .and_then(|typer| {
                                self.overloads
                                    .resolve_call(&name, &typer.arg_types(node))
                                    .ok()
                            })
                            .unwrap_or(name);
                        // 形参默认值：调用点省略的形参在这里补上（判据见 check::align_args）。
                        self.fill_default_args(node, &resolved, &mut args)?;
                        crate::ir::Callee::Function {
                            name: resolved,
                            sig: None,
                        }
                    }
                };
                Ok(self.call_with_prelude(
                    node,
                    call_prelude,
                    Value::Call {
                        callee,
                        recv: None,
                        args,
                        origin: self.origin_of(node),
                    },
                ))
            }
            NodeKind::Member => {
                let receiver = callee_node
                    .children
                    .first()
                    .ok_or_else(|| self.err(callee_node, "方法调用缺少接收者"))?;
                // Member 的 text 带前导点（`.abs` / `.to`），方法名要去掉它。
                let method = callee_node
                    .text
                    .clone()
                    .map(|text| text.trim_start_matches('.').to_string())
                    .ok_or_else(|| self.err(callee_node, "方法调用缺少方法名"))?;
                // `super.m(...)`：**必须在求值接收者之前拦截**——`super` 不是变量，
                // 走普通成员调用会在 `lower_value` 的 `Name super` 处报
                // 「未定义的变量 super」（解释器 `eval::eval_call` 同一个位置、同一条拦截）。
                //
                // 语义与解释器 `eval::call_super` **同一套判据**（`Mir::super_target`）：
                // 跳过当前这一层、从父类沿 `extends` 链由近到远找第一个同名方法。
                // 接收者不是 `self` 而是**父类版本的方法体**——本方法的名字因此被换成
                // `__super_<祖先>_<原名>`，那一份由 `materialize_super_methods` 物化到
                // 同一个类上（同一个类上两份，互不覆盖，这正是防递归的关键）。
                if receiver.kind == NodeKind::Name && receiver.text.as_deref() == Some("super") {
                    return self.lower_super_call(node, &method, args);
                }
                // 接收者是**类型名**（`Math` / `Text` / `Log` …）时是内建静态调用，
                // 不是对某个值的求值——这类名字不在作用域里，不能按变量解析。
                if let NodeKind::Name = receiver.kind {
                    if let Some(type_name) = receiver.text.clone() {
                        if self.resolve(&type_name).is_none() && Self::looks_like_type(&type_name) {
                            // 内建静态调用（`Duration.of(minutes: 90)`）的命名实参必须
                            // 在这里按名落位：MIR 的 `Value::Call` 只带值、不带名字，
                            // 生成侧两个后端按**位置**取，所以名字一旦丢失，
                            // `minutes: 90` 就被当成第一个形参 `days`（产物 7776000000，
                            // 解释器 5400000）——正是 0033 记录构造那条注释说的静默错值。
                            // `lower` 是最后一个还看得见名字的地方。
                            //
                            // 判据复用 `check::align_args`，与函数调用 / 记录构造**同一套**：
                            // 缺省的格子按签名补默认值表达式（`Duration.of` 的四个形参
                            // 文档里都写了 `= 0`，C 侧原本就靠这一点按序取）。
                            let aligned = self.align_builtin_args(node, &type_name, &method, &args)?;
                            return Ok(Value::Call {
                                callee: crate::ir::Callee::Builtin {
                                    owner: type_name,
                                    name: method,
                                },
                                recv: None,
                                args: aligned,
                                origin: self.origin_of(node),
                            });
                        }
                    }
                }
                Ok(Value::Call {
                    callee: crate::ir::Callee::Method(method),
                    recv: Some(Box::new(self.lower_value(receiver)?)),
                    args,
                    origin: self.origin_of(node),
                })
            }
            _ => Err(self.err(
                callee_node,
                format!("此调用形态尚未下降到 MIR：{}", callee_node.kind.as_str()),
            )),
        }
    }

    /// 内建成员的**形参表**（名字 + 默认值），来自共享事实源。
    ///
    /// 形参名与默认值都从 `docs/stdlib` 的签名原文读（`stdlib_members` 是它生成的），
    /// 不在下降阶段另抄一份参数表——那正是「同一份事实两处实现」的口子。
    ///
    /// 默认值只解析**能确定落成 MIR 字面量**的那几种（整数 / `true` / `false`）。
    /// 其余形态（`.info` / `{}` / `natural` / `" "`）返回 `None`：那些成员今天
    /// 的调用路径各自有专门处理（`Log.*` 的结构化字段、`List.sorted` 的排序器），
    /// 介进来只会多一条会漂的路径。`None` 表示「这次不做对齐」，不猜。
    fn builtin_signature(owner: &str, member: &str) -> Option<BuiltinSignature> {
        let rows = crate::stdlib_members::members_of(owner)?;
        let signature = rows
            .iter()
            .find(|(name, _, _)| *name == member)
            .map(|(_, signature, _)| *signature)?;
        let open = signature.find('(')?;
        let close = signature.rfind(')')?;
        if close < open {
            return None;
        }
        let inner = &signature[open + 1..close];
        let mut names: Vec<String> = Vec::new();
        let mut defaults: Vec<Option<Value>> = Vec::new();
        if !inner.trim().is_empty() {
            for part in Self::split_top_level_commas(inner) {
                // `days: Integer = 0`：名字在第一个 `:` 之前，默认值在 `=` 之后。
                let (head, default) = match part.split_once('=') {
                    Some((head, default)) => (head, Some(default.trim())),
                    None => (part.as_str(), None),
                };
                let name = head.split(':').next()?.trim();
                if name.is_empty() {
                    return None;
                }
                names.push(name.to_string());
                match default {
                    None => defaults.push(None),
                    Some(text) => defaults.push(Some(Value::Literal(Self::builtin_default_value(text)?))),
                }
            }
        }
        Some(BuiltinSignature {
            signature: crate::check::Signature {
                required: defaults.iter().filter(|value| value.is_none()).count(),
                total: names.len(),
                names,
                has_default: defaults.iter().map(|value| value.is_some()).collect(),
            },
            defaults,
        })
    }

    /// 按**顶层**逗号切分（`f: (T) => U` 里的逗号不算）。
    fn split_top_level_commas(text: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut depth = 0usize;
        let mut start = 0usize;
        for (index, ch) in text.char_indices() {
            match ch {
                '(' | '<' | '{' | '[' => depth += 1,
                ')' | '>' | '}' | ']' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    out.push(text[start..index].trim().to_string());
                    start = index + 1;
                }
                _ => {}
            }
        }
        out.push(text[start..].trim().to_string());
        out
    }

    /// 签名里的默认值文本 → MIR 字面量。认不出就 `None`（不做这次对齐）。
    fn builtin_default_value(text: &str) -> Option<crate::ir::Literal> {
        let text = text.trim();
        match text {
            "true" => return Some(crate::ir::Literal::Bool(true)),
            "false" => return Some(crate::ir::Literal::Bool(false)),
            _ => {}
        }
        text.parse::<i128>().ok().map(crate::ir::Literal::Int)
    }

    /// 内建静态调用（`Duration.of(minutes: 90)`）的命名实参对齐。
    ///
    /// 名字与默认值都取自**共享事实源**（`docs/stdlib` 的签名原文，经
    /// `stdlib_members` 生成），不在下降阶段另抄一份参数表。
    ///
    /// 三种情况原样返回（不做任何改动，与调用前一致）：
    /// 1. `args` 里没有任何命名实参——位置实参按源码顺序落位就是对的；
    /// 2. 签名里查不到这个成员——那不是已知的内建，交给后端报它自己的错；
    /// 3. 签名解析不出形参名——同上，不猜。
    ///
    /// 否则按 `check::align_args` 重排（缺省格子补默认值表达式）：判据与
    /// 函数调用、记录构造**同一份**，不另写一套。
    fn align_builtin_args(
        &mut self,
        node: &Node,
        owner: &str,
        method: &str,
        args: &[crate::ir::Arg],
    ) -> R<Vec<crate::ir::Arg>> {
        let arg_names: Vec<Option<&str>> = node
            .children
            .iter()
            .skip(1)
            .filter(|child| child.kind == NodeKind::Param)
            .map(|child| child.text.as_deref())
            .collect();
        // 没有命名实参 / 形状对不上：原样返回，交给既有路径。
        if !arg_names.iter().any(|name| name.is_some()) || arg_names.len() != args.len() {
            return Ok(args.to_vec());
        }
        let Some(signature) = Self::builtin_signature(owner, &crate::overload::canonical_fn_name(method)) else {
            return Ok(args.to_vec());
        };
        let slots = match crate::check::align_args(&signature.signature, &arg_names) {
            Ok(slots) => slots,
            Err(error) => {
                return Err(self.err(
                    node,
                    crate::check::align_message(&format!("{owner}.{method}"), &error),
                ));
            }
        };
        let mut aligned: Vec<crate::ir::Arg> = Vec::with_capacity(slots.len());
        for (index, slot) in slots.iter().enumerate() {
            match slot {
                Some(position) => aligned.push(args[*position].clone()),
                None => {
                    let Some(default) = signature.defaults.get(index).cloned().flatten() else {
                        // `align_args` 保证「没给的格子必有默认值」，到这里说明
                        // 签名表与形参表漂了——明确报错，不静默补 0。
                        return Err(self.err(
                            node,
                            format!("{owner}.{method} 的实参形状无法对齐"),
                        ));
                    };
                    // 默认值已经是 MIR 值（来自文档签名），没有 AST 节点可降。
                    let mut arg = args[0].clone();
                    arg.value = default;
                    arg.origin = self.origin_of(node);
                    aligned.push(arg);
                }
            }
        }
        Ok(aligned)
    }

    /// 把 `super.m()` 需要的父类版本**物化**到子类的 `methods` 里。
    ///
    /// 每一项来自 `pending_supers`（`lower_super_call` 记下的「哪个类的哪个方法
    /// 里写了 super」）：从 `target`（祖先）的 `MethodDef` 复制一份，名字换成
    /// `__super_<target>_<method>`，挂到 `current`（子类）上。
    ///
    /// **为什么是复制而不是「调父类那份」**：类方法的 self 恒为声明它的类的布局
    /// （`hi_cls_Animal_describe(hi_cls_Animal self)`），把 `hi_cls_Dog` 按值
    /// 传给它在 C / LLVM 里都是类型不符。继承重发（`clsinherit`）早就是这个形状，
    /// `super` 的副本与它同构——差别只在**名字不参与覆盖**：子类自己的
    /// `describe` 与 `__super_Animal_describe` 在方法表里是两条不同的名字，
    /// 两个后端按名字查，因此不可能互相遮住。
    ///
    /// **防递归就落在这一步**：副本的体是**祖先的**，它里面再写 `super` 早已在
    /// 祖先自己的下降里处理过（祖先的 `super` 又指向祖先前父类）。子类的
    /// `describe` 里那句 `super.describe()` 被换成了对副本的调用，副本里装的是
    /// `Animal` 的体——永远不会绕回 `Dog` 的 `describe`。
    ///
    /// `field_refs` 与形参槽原样带过来：方法与槽 id 一起复制，方法体里读字段 /
    /// 读形参用的还是同一批槽。**不重新下降**——重降会得到另一批槽 id，而方法体
    /// 已经在「父类那一层」的上下文中降好了，重降只会让两处判据漂移。
    fn materialize_super_methods(&mut self, mir: &mut Mir) -> R<()> {
        // 同一个 (类, 祖先, 方法) 只需要一份：多处 `super.m()` 复用同一条。
        let mut done: HashSet<(String, String, String)> = HashSet::new();
        let pending = std::mem::take(&mut self.pending_supers);
        for (current, target, method) in pending {
            if !done.insert((current.clone(), target.clone(), method.clone())) {
                continue;
            }
            // 决议复核：下降期按预扫描表算的那一份，与 `Mir::super_target` 这个
            // **全仓唯一入口**必须一致。不一致说明两张表漂移了，宁可报错也不要
            // 静默生成一份指向错误祖先的方法（那会变成「能跑但调错方法」）。
            let verified = mir.super_target(&current, &method);
            if verified.as_deref() != Some(target.as_str()) {
                // 报错位置只能给个空区间：这里已经没有 AST 节点了，而这条是
                // **内部一致性检查**（正常写法永远走不到）。
                return Err(LowerError::at(
                    Span::new(0, 0),
                    format!(
                        "内部错误：super 决议不一致（下降期指向 {target}，Mir::super_target 指向 {:?}）",
                        verified
                    ),
                ));
            }
            // 取源走 `Mir::super_method_source`：祖先自己的方法表，再沿它的
            // `implements` 找有默认实现的那一份（`super` 可以落到接口默认方法上，
            // 与解释器 `find_method_on_parent` 的第三轮同一判据）。
            let Some(source) = mir.super_method_source(&target, &method).cloned() else {
                // `super_target` 只挑「有这个方法」的类，走不到这里；真到了说明
                // 上面那条一致性已经在别处被绕过，明确报错而不是发一份空方法。
                return Err(LowerError::at(
                    Span::new(0, 0),
                    format!("父类 {target} 上没有方法 {method}（internal）"),
                ));
            };
            let copy = crate::ir::MethodDef {
                name: Self::super_method_name(&target, &method),
                params: source.params,
                ret: source.ret,
                body: source.body,
                field_refs: source.field_refs,
                super_of: Some(target.clone()),
                origin: source.origin,
            };
            if let Some(layout) = mir.types.iter_mut().find(|layout| layout.name == current) {
                // 同名只可能来自同一个 (类, 祖先, 方法)（上面已去重）；这里仍用
                // 覆盖语义兜底，避免两份逐字相同的副本进产物。
                layout.methods.retain(|own| own.name != copy.name);
                layout.methods.push(copy);
            }
        }
        Ok(())
    }

    /// `super.m(args)`：下降成「调**父类那份**方法，self 是当前实例」。
    ///
    /// 三件事在这里一次做完：
    ///
    /// 1. **决议**：`Mir::super_target` 给出父类链上第一个有 `m` 的类。判据与解释器
    ///    `eval::call_super` 完全同一份（同一条 `extends_chain` 去头、同一条近祖先优先），
    ///    不另写一套。方法体之外写 `super`、或父类链上没有这个方法，各自明确报错。
    /// 2. **物化**：把那个祖先的 `m` 记进 `pending_supers`，由
    ///    `materialize_super_methods` 在全部类型降完之后复制到当前类上。
    ///    **为什么必须复制、不能直接调**：类方法的 self 恒为声明它的类的布局
    ///    （`hi_cls_Animal_describe(hi_cls_Animal self)`），把 `hi_cls_Dog` 按值传
    ///    进去在两个后端都是类型不符。继承重发（`clsinherit`）早就是这个形状。
    /// 3. **接收者换成 `self`**：`super.m()` 与 `this.m()` 传的是**同一个实例**
    ///    （解释器 `call_super` 交的也是 `method_receiver` 里那同一份字段）。
    ///
    /// 调用点上写的是**物化后的名字**（`__super_<祖先>_<原名>`），不是 `m`：
    /// `Dog::describe` 里若写 `m`，后端会决议回 `Dog` 自己的版本——那就是无限递归。
    fn lower_super_call(
        &mut self,
        call: &Node,
        method: &str,
        mut args: Vec<crate::ir::Arg>,
    ) -> R<Value> {
        let Some(current) = self.method_owner.clone() else {
            return Err(self.err(
                call,
                "super 只在方法体内成立（它指的是当前类型从它继承来的那一层）",
            ));
        };
        // 本身不是类（记录 / 接口的 extend 里的方法）就没有「父类链」可言。
        let Some(target) = self.super_target_of(&current, method) else {
            return Err(self.err(
                call,
                format!("父类链上没有方法 {method}（super 从 {current} 的父类开始找）"),
            ));
        };
        // 名字里带祖先名：同一个类上可以有 `describe` 与
        // `__super_Animal_describe` 两份，前者是子类自己的（可能还在互相调），
        // 后者恒指向父类那份——所以 `super` 绝不会绕回自己。
        let materialized = Self::super_method_name(&target, method);
        self.pending_supers.push((current, target, method.to_string()));
        // 实参照常求值（已在 `lower_call` 里做完）；这里只补接收者。
        let _ = &mut args;
        Ok(Value::Call {
            callee: crate::ir::Callee::Method(materialized),
            recv: Some(Box::new(Value::SelfValue)),
            args,
            origin: self.origin_of(call),
        })
    }

    /// 裸方法名的**下降期**决议：`fn twice() => "{greet()}"` 里的 `greet`。
    ///
    /// 判据与解释器 `eval::find_method` **同一套顺序**，只是数据源换成预扫描
    /// （类可以声明在方法体之后）：
    ///
    /// 1. 自己 + 父类链上类**自己声明**的方法（含 `extend` 追加的，见 `class_own_methods`
    ///    的预扫描注释）；
    /// 2. 这条链上每个类型的 `implements`，逐个接口查它**有默认实现**的同名方法
    ///    （`has_body`，与解释器隔离抽象方法的那段一致）。
    ///
    /// 返回命中的方法名（用**声明处**的写法，调用点可能写的是折叠后的另一种），
    /// 调用点据此决定「这是方法调用还是顶层函数调用」。
    ///
    /// **为什么不在这里挑「具体调哪个类的那一份」**：下降是静态地降**声明**，
    /// owner 是「声明这个方法的类型」（接口 `Greeter`），而解释器的 `method_owner`
    /// 是「接收者实例的类型」（`Sub`）。两边本来就不是一个东西，也**不需要**是一个：
    /// MIR 只回答「这是方法调用」，落到哪个实现由后端按 `self` 的实际布局查表——
    /// 接口默认方法在两个后端都是**逐实现类复制**成 `hi_cls_<Impl>_<method>` 的
    /// （`ir_to_c.rs` 第二遍），复制体里的 `self` 就是实现类，动态派发是它自带的。
    fn bare_method_of(&self, owner: &str, method: &str) -> Option<String> {
        // 自己 + 父类链（自己在前），环保护与 `extends_chain` 同一口径。
        let mut chain: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        let mut current = Some(owner.to_string());
        while let Some(name) = current {
            if !seen.insert(name.clone()) {
                break;
            }
            current = self.class_bases.get(&name).cloned();
            chain.push(name);
        }
        // 0) owner **本身是接口**时，先查它自己声明的方法。
        //
        // 这一步解释器里没有对应的一行，因为解释器执行接口默认方法时 `method_owner`
        // 是**实现类**（`Sub`），`find_method("Sub", …)` 先在类方法里命中。下降期
        // owner 是**声明处**的接口，所以这里要单独把接口自己的方法算进来——
        // **不带默认实现的也算**：那种方法由实现类提供，后端按 `self` 的实际布局分派。
        if let Some(methods) = self.interface_methods.get(owner) {
            if let Some((found, _)) = methods
                .iter()
                .find(|(own, _body)| crate::overload::same_fn_name(own, method))
            {
                return Some(found.clone());
            }
        }
        // 1) 类自己声明的方法（`class_own_methods` 里 extend 追加的也在）。
        for name in &chain {
            if let Some(methods) = self.class_own_methods.get(name) {
                if let Some(found) = methods
                    .iter()
                    .find(|own| crate::overload::same_fn_name(own, method))
                {
                    return Some(found.clone());
                }
            }
        }
        // 2) 链上每个类型的 `implements`，逐个接口查**有默认实现**的同名方法。
        for name in &chain {
            let Some(interfaces) = self.class_implements.get(name) else {
                continue;
            };
            for interface in interfaces {
                let Some(methods) = self.interface_methods.get(interface) else {
                    continue;
                };
                if let Some((found, _)) = methods
                    .iter()
                    .find(|(own, body)| *body && crate::overload::same_fn_name(own, method))
                {
                    return Some(found.clone());
                }
            }
        }
        None
    }

    /// `super` 的决议：**与 `Mir::super_target` 同一套判据**，只是数据源换成预扫描。
    ///
    /// 下降时 `mir.types` 还没建完（类可以声明在调用点之后），所以这里用
    /// `class_bases`（类 → 父类）与 `class_own_methods`（类 → 自己的方法名）
    /// 拼出同一条链，按同一个规则（跳过自己、由近到远、第一个有同名方法的胜出）
    /// 求值。判据本身不在两处各写一份「谁更好」的版本——顺序与去头都是同一条。
    ///
    /// 物化阶段（`materialize_super_methods`）拿到真正的 `Mir` 之后会再用
    /// `Mir::super_target` 复核一次：两处不一致就报内部错误，而不是静默生成
    /// 一份指向错误祖先的方法。
    fn super_target_of(&self, class: &str, method: &str) -> Option<String> {
        // 自己 + 父类链（自己在前），环保护与 `Mir::extends_chain` 同一口径。
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut current = Some(class.to_string());
        while let Some(name) = current {
            if !seen.insert(name.clone()) {
                break;
            }
            current = self.class_bases.get(&name).cloned();
            chain.push(name);
        }
        if !chain.is_empty() {
            // 第一个是自己：`super` 从父类开始。
            chain.remove(0);
        }
        // 1) 祖先**自己声明**的方法（`class_own_methods` 里 extend 追加的也在）。
        let class_own = chain.iter().find(|ancestor| {
            self.class_own_methods
                .get(*ancestor)
                .is_some_and(|methods| {
                    methods
                        .iter()
                        .any(|own| crate::overload::same_fn_name(own, method))
                })
        });
        if class_own.is_some() {
            return class_own.cloned();
        }
        // 2) 祖先 **implements 的接口**上的默认方法。
        //
        // 解释器的 `find_method_on_parent` 在类方法 / extend 之后还有第三轮：沿同一条
        // 链查 `implements`，只认**有默认实现**（`has_body`）的接口方法。少了这一轮，
        // `class Base implements I {}` + `class S extends Base { fn call() => super.greet() }`
        // 会在两个后端报「父类链上没有方法」，而解释器给出 `I` 的默认实现——
        // 这正是「三路不一致」里最糟的那一类：同一个程序一种跑法能跑、两种不能。
        //
        // 返回的是**祖先类**（不是接口）：`super` 的语义是「跳过当前这一层」，
        // 停在哪一层由链决定；接口只是那一层上方法的来源（物化时再区分）。
        chain.into_iter().find(|ancestor| {
            self.class_implements.get(ancestor).is_some_and(|interfaces| {
                interfaces.iter().any(|interface| {
                    self.interface_methods.get(interface).is_some_and(|methods| {
                        methods.iter().any(|(own, body)| {
                            *body && crate::overload::same_fn_name(own, method)
                        })
                    })
                })
            })
        })
    }

    /// 物化出来的父类版本的方法名：`super__<祖先>__<原名>`。
    ///
    /// 三个约束一起决定了这个形状：
    ///
    /// 1. **不能以 `_` 开头**：`names::encode_ident` 会把每个 `_` 翻倍，于是
    ///    名字的编码形态取决于祖先 / 方法名里有多少下划线，而调用点与声明点
    ///    若各算一次就会漂移；
    /// 2. **要能跳过编码**：`encode_user_name` 认「`__` 后面紧跟数字」与
    ///    `hi_` / `___macro` 三种自造符号。这里用的是第四种——前缀 `super__`，
    ///    由 `encode_user_name` 一并放行（见那里的分支）；
    /// 3. **要在产物里可读**：`super__Animal__describe` 一眼能看出「谁的
    ///    super、里面对应哪个方法」。
    ///
    /// 名字里带祖先名而不是随计数编号：同一个 (类, 祖先, 方法) 只需要一份副本，
    /// 多处 `super.m()` 复用同一条，产物里不会堆出逐字相同的函数。
    fn super_method_name(ancestor: &str, method: &str) -> String {
        format!("super__{ancestor}__{method}")
    }

    /// `expr?`：Result 传播。
    ///
    /// 展开成「求值 → 是 Err 就提前 return 它 → 否则取出 Ok 载荷」，形状与旧路径一致：
    ///
    /// ```c
    /// hi_result hi_tN = g();
    /// if (hi_tN.is_err) return hi_tN;
    /// hi_int v = hi_tN.value;
    /// ```
    ///
    /// MIR 里用 Sequence 承载：prelude 是前两条，value 是「取载荷」。
    fn lower_try(&mut self, node: &Node) -> R<Value> {
        let inner = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "? 缺少被传播的表达式"))?;
        let result_value = self.lower_value(inner)?;
        // 临时槽的**声明类型**：被传播表达式的结果类型（`Result<Ok, Err>`）。
        //
        // 以前这里写死 `Ty::Named("Result")`——那是个**不带载荷的占位名**，
        // 于是「哪一种 Result」（`hi_result` / `hi_dt_result` / `hi_json_result` …）
        // 在下降期就丢了，两个后端各自按初值 / 按自己的表再猜一次。
        // `Result<Duration, TimeError>` 的 Ok 载荷是 `hi_duration`，与 `hi_result`
        // 的 `value`（`hi_int`）**同形不同名**，猜的代价就是
        // 「`hi_int` 上的方法 `to`」——类型信息该在产生它的地方保住。
        let result_ty = Self::propagated_result_ty(&result_value);
        // 临时槽承载中间结果：既要检查 is_err，又要取值。
        //
        // 名字用 `hi_t` 前缀：与旧路径的 temp 空间一致，c-diff 的临时符号规范化也认得它
        // （用 `$try` 这种名字 C 里非法，而且规范化认不出会导致误报差异）。
        self.temp_seq += 1;
        let temp_name = format!("hi_t{}", self.temp_seq);
        let slot = self.declare(&temp_name);
        let prelude = vec![
            Stmt::Decl {
                slot,
                name: temp_name,
                ty: result_ty,
                mutable: false,
                init: Some(result_value),
                origin: self.origin_of(inner),
            },
            // `if (t.is_err) return t;` —— 专门的语句，不是无条件 Return。
            Stmt::PropagateIfErr {
                result: Place::Slot(slot),
                origin: self.origin_of(node),
            },
        ];
        Ok(Value::Sequence {
            prelude,
            // `t.value`：取 Ok 的载荷（旧路径同形）。
            value: Box::new(Value::Field(Place::Field(
                Box::new(Place::Slot(slot)),
                "value".to_string(),
            ))),
            origin: self.origin_of(node),
        })
    }

    /// `expr?` 里被传播表达式的**结果类型**（写进临时槽的声明类型）。
    ///
    /// 只有内建调用问得到：`docs/stdlib` 的签名是共享事实源
    /// （`stdlib_types::member_return_text`），`Result<Ok, Err>` 两个载荷都写得出来。
    /// 用户函数调用的返回类型不在这条路上取——它已经在
    /// `fill_slot_types` 的第二遍里按 `Function::ret` 登记过了（那是声明事实的
    /// 另一条来路，不必在这里再推一遍）。
    ///
    /// 问不出结果类型时退回原来的占位名 `Ty::Named("Result")`：**信息没有就不编**，
    /// 让后端按初值形态判决（与改动前逐字一致）。
    fn propagated_result_ty(value: &Value) -> Ty {
        let Value::Call {
            callee: crate::ir::Callee::Builtin { owner, name },
            ..
        } = value
        else {
            return Ty::Named("Result".to_string());
        };
        let Some(text) = crate::stdlib_types::member_return_text(owner, name) else {
            return Ty::Named("Result".to_string());
        };
        let Some((ok, err)) = crate::stdlib_types::result_payloads(text) else {
            return Ty::Named("Result".to_string());
        };
        crate::stdlib_types::result_ty_of_texts(ok, err)
    }

    /// `call(...) by ref`：整次调用的实参都是 Ref。
    fn lower_call_by_ref(&mut self, node: &Node) -> R<Value> {
        let inner = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "by ref 修饰缺少被修饰的调用"))?;
        if inner.kind != NodeKind::Call {
            return Err(self.err(
                node,
                format!("by ref 只能修饰调用，这里是 {}", inner.kind.as_str()),
            ));
        }
        let mut value = self.lower_call(inner)?;
        if let Value::Call { args, .. } = &mut value {
            for arg in args.iter_mut() {
                arg.mode = crate::ir::ArgMode::Ref;
            }
        }
        Ok(value)
    }

    /// 首字母大写的名字按**类型名**看待（`Math` / `Text` / `DateTime`）。
    ///
    /// 这是 0004 的命名约定：类型 PascalCase、变量 camelCase。用它区分
    /// `Math.abs(x)`（内建静态调用）与 `obj.method(x)`（对值的调用）。
    /// 解释器 `call_global` / `eval_call` 里的**自由函数内建**名字。
    ///
    /// 这些名字在解释器里先于「顶层函数」和「方法」被处理（`eval_call` 的顺序是
    /// 内建 → 顶层函数 → 方法），所以方法体里的裸名如果是它们，**不能被**裸方法名
    /// 决议抢走。列表与 eval.rs 的两处一一对应：
    ///
    /// - `eval_call` 的 `match name.as_str()`：`Integer` / `Number` / `Cell` / `Ok` /
    ///   `Err` / `print` / `write`；
    /// - `call_global` 里**不带点**的自由函数：`log`（`Log.*` 与 `Math.*` 都带点，
    ///   走的是成员调用那条路，不会以裸名出现）。
    ///
    /// 少一个名字的后果是**静默改语义**：方法体里写 `print(...)`，而某个类恰好有
    /// `fn print()` 时，解释器调内建、后端调方法，同一份源码两种输出。
    fn is_builtin_global_call(name: &str) -> bool {
        matches!(
            name,
            "Integer" | "Number" | "Cell" | "Ok" | "Err" | "print" | "write" | "log"
        )
    }

    fn looks_like_type(name: &str) -> bool {
        name.chars()
            .next()
            .is_some_and(|first| first.is_ascii_uppercase())
    }

    /// `Lambda`：闭包体进 `self.closures`，这里产出 `Value::Closure`。
    ///
    /// AST 形状（实测）：`Param x` / `Param a` / `Param b` 若干个，然后是体——
    /// `x => x + 1` 的体是表达式，`x => { ... }` 的体是 Block。
    ///
    /// 捕获是**按值快照**（0031 §3）：只登记外层的槽，语义上等于进入时复制一份。
    fn lower_lambda(&mut self, node: &Node) -> R<Value> {
        // 捕获判据是「depth < start_depth」。start_depth 必须在 push_scope **之前**取，
        // 否则 lambda 自己的作用域（含形参）也会落在判据内，把形参误当捕获。
        let start_depth = self.scopes.len();
        self.push_scope();
        let mut params = Vec::new();
        for param in node
            .children
            .iter()
            .filter(|child| child.kind == NodeKind::Param)
        {
            let param_name = param
                .text
                .clone()
                .ok_or_else(|| self.err(param, "闭包形参缺少名字"))?;
            let ty = self.type_of_node(param);
            let slot = self.declare(&param_name);
            params.push((slot, param_name, ty));
        }
        // 捕获收集开始
        self.captures.push(Vec::new());
        self.capture_depths.push(start_depth);
        // 闭包体同样会发射成独立函数（C 的一个函数、LLVM 的一个 define），
        // 与函数体 / 方法体是同一类「体」：里面读到的全局槽也要提升。
        self.in_function += 1;
        // 体：与函数体**同一个判据**（`eval::body_for`：最后一个既不是形参、也不是
        // 返回类型注解的子节点）。这里原先自己写了一份「跳过 `Param | Type`」——
        // 返回类型是 `TypeNullable` / `DecoratedType`（`-> Integer?` / `-> Text with …`）
        // 时那份判据会把类型注解当成函数体。
        let body = match crate::eval::body_for(node) {
            Some(block) if block.kind == NodeKind::Block => self.lower_block(block)?,
            Some(expr) => Block {
                stmts: Vec::new(),
                tail: Some(self.lower_value(expr)?),
            },
            None => {
                self.in_function -= 1;
                self.captures.pop();
                self.capture_depths.pop();
                self.pop_scope();
                return Err(self.err(node, "闭包缺少函数体"));
            }
        };
        self.in_function -= 1;
        let captured = self.captures.pop().unwrap_or_default();
        self.capture_depths.pop();
        self.pop_scope();
        // 返回类型：**复用函数那一份**（`return_type_of` 就是 `fn f(...) -> T`
        // 用的同一个）。`b8e8a7e` 修形参时用同一条思路，这里补上返回类型这一半：
        // parser 现在会为 `-> T` 建 `Type` 子节点，这条路径才第一次真正有东西可读。
        let annotated_ret = self.return_type_of(node);
        // 没写返回标注、而体是**表达式 if / switch 且有一支是 `null`** 时，
        // 返回类型就是那个标量的可空形态。
        //
        // 不补这条的话 `let g = (c: Boolean) => if c then 1 else null` 的 ret
        // 是 `Ty::Unknown`，两个后端都落 `hi_int` / `i64`——`else null` 静默落 `0`
        // （C 印 `0`，解释器 `null`）：有值能过、无值静默错。
        //
        // 判据刻意**只认「有一支是 null」**：那是可空性唯一无需推断的直接证据。
        // 别的形态（两支都是具体标量）一律保留 `Unknown`，让后端按既有规则落——
        // 擅自把 `(x) => x + 1` 定成 `Integer` 会改变既有产物宽度，不该在本任务里做。
        let ret = if matches!(annotated_ret, Ty::Unknown) {
            Self::nullable_ret_from_tail(&body).unwrap_or(Ty::Unknown)
        } else {
            annotated_ret
        };
        let id = crate::ir::ClosureId(self.closures.len() as u32);
        self.closures.push(crate::ir::Closure {
            params,
            ret,
            body,
            captured: captured.clone(),
            origin: self.origin_of(node),
        });
        Ok(Value::Closure {
            id,
            captured,
            origin: self.origin_of(node),
        })
    }
    /// `if cond then a else b`：表达式 if。
    ///
    /// AST 是平的三个子节点（条件、then 值、else 值），不是 Block 形态——
    /// 语句 if 才是 `children[0] = cond` + 若干 Block。两者靠 NodeKind 区分（If vs IfExpr）。
    fn lower_if_expr(&mut self, node: &Node) -> R<Value> {
        let cond = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "表达式 if 缺少条件"))?;
        let then_value = node
            .children
            .get(1)
            .ok_or_else(|| self.err(node, "表达式 if 缺少 then 分支"))?;
        let else_value = node
            .children
            .get(2)
            .ok_or_else(|| self.err(node, "表达式 if 缺少 else 分支"))?;
        Ok(Value::If {
            cond: Box::new(self.lower_value(cond)?),
            then_value: Box::new(self.lower_value(then_value)?),
            else_value: Box::new(self.lower_value(else_value)?),
            origin: self.origin_of(node),
        })
    }

    /// `switch expr { pat => value }`：表达式位置的模式匹配。
    ///
    /// 与语句 switch 的区别只在分支体是**值**而不是 Block；AST 都是
    /// SwitchExpr/Switch + Block(分支列表)，每个分支是 Binary(text="=>")。
    fn lower_switch_expr(&mut self, node: &Node) -> R<Value> {
        let scrutinee = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "表达式 switch 缺少被匹配值"))?;
        let arms_node = node
            .children
            .iter()
            .find(|child| child.kind == NodeKind::Block)
            .ok_or_else(|| self.err(node, "表达式 switch 缺少分支列表"))?;
        let scrutinee = self.lower_value(scrutinee)?;
        let mut arms = Vec::new();
        for arm in &arms_node.children {
            let pattern_node = arm
                .children
                .iter()
                .find(|child| child.kind == NodeKind::Pattern)
                .ok_or_else(|| self.err(arm, "switch 分支缺少模式"))?;
            let body_node = arm
                .children
                .iter()
                .find(|child| child.kind != NodeKind::Pattern)
                .ok_or_else(|| self.err(arm, "switch 分支缺少分支体"))?;
            // 与语句 switch 同一口径：载荷绑定是**本分支私有**的。
            self.push_scope();
            let pattern = self.lower_pattern(pattern_node)?;
            // 块形态的分支体是**值位置**的块：块尾的 `ExprStmt` 要提升成分支值。
            //
            // 走 `lower_block` 会让 `1 => { print("hi")\n [] }` 的 tail 为空，
            // 两个后端就此分叉：C 自己兜回来（照常输出），LLVM 报
            // 「值位置 switch 分支 0 没有值」。见 `lower_block_with_tail`。
            let body = if body_node.kind == NodeKind::Block {
                crate::ir::MatchBody::Block(self.lower_block_with_tail(body_node)?)
            } else {
                crate::ir::MatchBody::Value(self.lower_value(body_node)?)
            };
            self.pop_scope();
            arms.push(crate::ir::MatchArm {
                pattern,
                body,
                origin: self.origin_of(arm),
            });
        }
        Ok(Value::Match {
            scrutinee: Box::new(scrutinee),
            arms,
            origin: self.origin_of(node),
        })
    }
    /// 编码一个名字，但跳过**生成器自造的临时符号**。
    ///
    /// `hi_t1` / `hi_ctval_3` 是下降阶段自己命名、给生成器直接用的产物符号，
    /// 不是用户标识符。对它们套 `encode_ident` 会把 `_` 变成 `__`（`hi__t1`），
    /// c-diff 的临时符号规范化就认不出、误报产物差异（`11-result` 被撞出来过）。
    fn encode_user_name(name: &str) -> String {
        // 生成器自造的产物符号（下降阶段命名、生成器直接用），不参与编码：
        if name.starts_with("hi_") {
            return name.to_string();
        }
        // 宏展开的卫生后缀（`tmp___macro2`）：`names.rs` 与两个原生后端约定好的
        // 形式，再加一层编码会变成 `tmp______macro2`，c-diff 也认不出。
        if name.contains("___macro") {
            return name.to_string();
        }
        // `super` 物化出来的父类版本（`super__Animal__describe`）：与上面三种同属
        // 「下降阶段自造、两个后端直接用」的符号。**必须绕开编码**，否则前缀里的
        // 两个下划线会变成四个，而调用点与声明点各有一处，任一处漏掉就分叉。
        if name.starts_with("super__") {
            return name.to_string();
        }
        // 重载 mangling 名（`show__1_Integer`）：`overload::mangled_name` 已经产出
        // 编码后的形态（arity 与类型段之间是 `__`），再套一次会变成 `show____1__Integer`。
        // 判据是「`__` 后面紧跟数字」——用户标识符里的 `__` 不会是这个形状
        // （`names::is_ambiguous` 已经拦掉了会被抹平的相邻混排）。
        if let Some((_, rest)) = name.split_once("__") {
            if rest.starts_with(|c: char| c.is_ascii_digit()) {
                return name.to_string();
            }
        }
        crate::names::encode_ident(name)
    }

    /// 把 MIR 里所有「会变成产物符号」的名字编码一次。
    ///
    /// 覆盖：函数名、变量名（含 `Decl` / `For` / `Partition` 的绑定与 `Pattern::Bind`）、
    /// 形参名、字段名（布局与 `Place::Field` 两处，必须同一次映射）、方法名（`MethodDef`）、
    /// 类型名。`Callee::Builtin` 的 `owner` / `name` **不编码**（标准库成员名，后端按原样
    /// 查表）；`SymbolId` 也不动（只改字符串）。
    ///
    /// 注意：`Callee::Method` / `Callee::Construct` 里的名字**不在这里编码**——
    /// 后端按字面量分派内建方法（`take` / `length` …），而构造名与 `Ty::Named` 共用
    /// 原始类型名。这两处与 `Ty` 的名字编码要一起改，属于另一条缺口，别在这里只改一半。
    fn encode_mir_names(mir: &mut Mir) {
        for function in &mut mir.functions {
            function.name = Self::encode_user_name(&function.name);
            for (_, name, _) in &mut function.params {
                *name = Self::encode_user_name(name);
            }
            Self::encode_block_names(&mut function.body);
        }
        for global in &mut mir.globals {
            global.name = Self::encode_user_name(&global.name);
        }
        for layout in &mut mir.types {
            layout.name = Self::encode_user_name(&layout.name);
            for field in &mut layout.fields {
                field.name = Self::encode_user_name(&field.name);
            }
            for method in &mut layout.methods {
                method.name = Self::encode_user_name(&method.name);
                for (_, name, _) in &mut method.params {
                    *name = Self::encode_user_name(name);
                }
                for (_, name) in &mut method.field_refs {
                    *name = Self::encode_user_name(name);
                }
                Self::encode_block_names(&mut method.body);
            }
        }
        for closure in &mut mir.closures {
            for (_, name, _) in &mut closure.params {
                *name = Self::encode_user_name(name);
            }
            Self::encode_block_names(&mut closure.body);
        }
    }

    fn encode_block_names(block: &mut Block) {
        for statement in &mut block.stmts {
            Self::encode_stmt_names(statement);
        }
        if let Some(tail) = &mut block.tail {
            Self::encode_value_names(tail);
        }
    }

    fn encode_stmt_names(statement: &mut Stmt) {
        match statement {
            Stmt::Decl { name, init, .. } => {
                *name = Self::encode_user_name(name);
                if let Some(init) = init {
                    Self::encode_value_names(init);
                }
            }
            Stmt::Assign { target, value, .. } => {
                // 目标也是 Place：`p.first-name = ...` 的字段名在 `Place::Field` 里。
                Self::encode_place_names(target);
                Self::encode_value_names(value);
            }
            Stmt::Expr(value) => Self::encode_value_names(value),
            Stmt::If { cond, then_block, else_block, .. } => {
                Self::encode_value_names(cond);
                Self::encode_block_names(then_block);
                if let Some(else_block) = else_block {
                    Self::encode_block_names(else_block);
                }
            }
            Stmt::While { cond, body, .. } => {
                Self::encode_value_names(cond);
                Self::encode_block_names(body);
            }
            Stmt::For { index_slot, item_slot, iterable, body, .. } => {
                if let Some((_, name)) = index_slot {
                    *name = Self::encode_user_name(name);
                }
                item_slot.1 = Self::encode_user_name(&item_slot.1);
                Self::encode_value_names(iterable);
                Self::encode_block_names(body);
            }
            Stmt::Partition { part_slot, item_slot, iterable, parts, timeout, body, .. } => {
                part_slot.1 = Self::encode_user_name(&part_slot.1);
                item_slot.1 = Self::encode_user_name(&item_slot.1);
                Self::encode_value_names(iterable);
                Self::encode_value_names(parts);
                // 0031 D6：`timeout:` 表达式里的用户名字同样要编码（与 iterable / parts 同一口径）
                if let Some(timeout) = timeout {
                    Self::encode_value_names(timeout);
                }
                Self::encode_block_names(body);
            }
            Stmt::Switch { arms, .. } => {
                for arm in arms {
                    Self::encode_pattern_names(&mut arm.pattern);
                    match &mut arm.body {
                        crate::ir::MatchBody::Block(block) => Self::encode_block_names(block),
                        crate::ir::MatchBody::Value(value) => Self::encode_value_names(value),
                    }
                }
            }
            Stmt::Block(block) => Self::encode_block_names(block),
            // `return <expr>`：表达式里可能有连字符函数调用 / 变量名。
            // `c6c2ce1` 用 `_ => {}` 兜底时，这一支与下面那支一起被静默跳过——
            // `fn is-even(n) { return is-odd(n - 1) }` 的调用点保留原始名 `is-odd`，
            // 而声明被编码成 `is_odd`，`ir_to_llvm` 报「未知函数 `is-odd`」。
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    Self::encode_value_names(value);
                }
            }
            // `expr?` 的载体：`result` 是 Place（槽或字段），名字在 Place 里。
            Stmt::PropagateIfErr { result, .. } => Self::encode_place_names(result),
            // 这两条只带跳转，没有名字。
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    /// 编码一个模式里的**声明名**（`switch` / 表达式 switch 的分支绑定）。
    ///
    /// 与 [`Self::encode_user_name`] 同一个映射：绑定名会变成产物里的变量名。
    /// 常量模式（`.get`）是**值名**不是声明，与 `Value::VariantValue` 共用原始名，不编码。
    fn encode_pattern_names(pattern: &mut crate::ir::Pattern) {
        match pattern {
            crate::ir::Pattern::Bind(_, name) => *name = Self::encode_user_name(name),
            crate::ir::Pattern::Tuple(patterns) => {
                for pattern in patterns {
                    Self::encode_pattern_names(pattern);
                }
            }
            crate::ir::Pattern::Variant { name, payload } => {
                *name = Self::encode_user_name(name);
                if let Some((_, binding)) = payload {
                    *binding = Self::encode_user_name(binding);
                }
            }
            crate::ir::Pattern::Literal(_)
            | crate::ir::Pattern::Constant(_)
            | crate::ir::Pattern::Wildcard => {}
        }
    }

    /// 编码一个位置里的名字：下标表达式与字段名。
    ///
    /// `Slot` 只带 `SymbolId`（名字在 `Decl` / 形参 / 全局那里编码过一次），不动。
    fn encode_place_names(place: &mut Place) {
        match place {
            Place::Slot(_) => {}
            Place::Index(base, index) => {
                Self::encode_place_names(base);
                Self::encode_value_names(index);
            }
            Place::Field(base, name) => {
                Self::encode_place_names(base);
                *name = Self::encode_user_name(name);
            }
            Place::Deref(value) => Self::encode_value_names(value),
        }
    }

    fn encode_value_names(value: &mut Value) {
        match value {
            Value::Call { callee, recv, args, .. } => {
                if let crate::ir::Callee::Function { name, .. } = callee {
                    *name = Self::encode_user_name(name);
                }
                // 方法调用的接收者也是表达式，里面可能有带连字符的变量名。
                if let Some(recv) = recv {
                    Self::encode_value_names(recv);
                }
                for argument in args {
                    Self::encode_value_names(&mut argument.value);
                }
            }
            Value::Tuple { items, .. } => {
                for item in items {
                    Self::encode_value_names(item);
                }
            }
            Value::If { cond, then_value, else_value, .. } => {
                Self::encode_value_names(cond);
                Self::encode_value_names(then_value);
                Self::encode_value_names(else_value);
            }
            Value::Match { scrutinee, arms, .. } => {
                Self::encode_value_names(scrutinee);
                for arm in arms {
                    Self::encode_pattern_names(&mut arm.pattern);
                    match &mut arm.body {
                        crate::ir::MatchBody::Block(block) => Self::encode_block_names(block),
                        crate::ir::MatchBody::Value(value) => Self::encode_value_names(value),
                    }
                }
            }
            Value::Comptime { prelude, value, .. } => {
                for statement in prelude {
                    Self::encode_stmt_names(statement);
                }
                Self::encode_value_names(value);
            }
            Value::Binary { left, right, .. } => {
                Self::encode_value_names(left);
                Self::encode_value_names(right);
            }
            Value::Unary { operand, .. } => Self::encode_value_names(operand),
            Value::List { items, .. } => match items {
                crate::ir::ListInit::Items(values) => {
                    for value in values {
                        Self::encode_value_names(value);
                    }
                }
                crate::ir::ListInit::Sized(len) => Self::encode_value_names(len),
                crate::ir::ListInit::Filled { len, value } => {
                    Self::encode_value_names(len);
                    Self::encode_value_names(value);
                }
                crate::ir::ListInit::Segmented { len, ops } => {
                    Self::encode_value_names(len);
                    for op in ops {
                        match op {
                            crate::ir::ListSegment::Fill(value) => {
                                Self::encode_value_names(value);
                            }
                            crate::ir::ListSegment::Started(values)
                            | crate::ir::ListSegment::Ended(values) => {
                                for value in values {
                                    Self::encode_value_names(value);
                                }
                            }
                        }
                    }
                }
                crate::ir::ListInit::Holes(items) => {
                    for item in items {
                        if let Some(value) = item {
                            Self::encode_value_names(value);
                        }
                    }
                }
            },
            Value::Map { entries, .. } => {
                for (key, entry_value) in entries {
                    Self::encode_value_names(key);
                    Self::encode_value_names(entry_value);
                }
            }
            Value::Sequence { prelude, value, .. } => {
                for statement in prelude {
                    Self::encode_stmt_names(statement);
                }
                Self::encode_value_names(value);
            }
            // 赋值表达式：目标位置里的字段 / 下标名与右值名都要编码。
            Value::Assign { target, value, .. } => {
                Self::encode_place_names(target);
                Self::encode_value_names(value);
            }
            Value::Interpolate { parts, .. } => {
                for part in parts {
                    if let crate::ir::InterpPart::Value(expr) = part {
                        Self::encode_value_names(expr);
                    }
                }
            }
            // 位置读：`p.first-name` 的字段名在 Place 里，`xs[i]` 的下标是值。
            Value::Load(place) | Value::Field(place) | Value::Index(place) => {
                Self::encode_place_names(place);
            }
            // 字面量、union 变体值、语法片段没有用户标识符；`self` 也不是用户写的名字。
            // 闭包构造的体在 `mir.closures` 里，由 `encode_mir_names` 单独一遍编码。
            Value::Literal(_)
            | Value::VariantValue(_)
            | Value::Quote { .. }
            | Value::SelfValue
            | Value::Closure { .. } => {}
        }
    }

    /// 补全槽类型：**先看声明注解，再看初值形态**。
    ///
    /// 只填**确定能确定**的：声明里的 Map / List 元素类型、字面量、列表 / Map
    /// 字面量、构造调用、别名继承。算术结果、内建返回值这些需要类型推导的，
    /// 留给后端（各家表示不同）。
    ///
    /// 顺序不能反。两处都是「登记类型」，但可信度不同：
    ///
    /// - **声明注解**是用户写下来的事实——`let a: Map<Text, Boolean> = { "y": true }`
    ///   的 V 是 Boolean；
    /// - **初值形态**只是一次粗看。`literal_init_ty` 看 Map 字面量时只能看到
    ///   「这是一个映射」，V 一律按 `Int` 兜底；空列表 `[]` 连元素都没有。
    ///
    /// 原先只有第二遍，于是注解被初值的粗看结果盖掉：`Map<Text, Boolean>`
    /// 在 `slot_types` 里变成 `Map(Text, Int)`，下游（比如 Map 打印要按 V 选
    /// 值槽打印器）只能各自回到 AST 的 `Decl.ty` 重建 V。
    ///
    /// 扫描范围是**所有**声明点，不只函数体顶层语句：`mir.functions` 之外还有
    /// 顶层变量（提升成 `GlobalVar`，注解只在 `ty` 里）、方法体、闭包体。
    /// 少扫一处，那一处的 `Decl.ty` 就仍然只剩后端自己去补。
    ///
    /// 注意这与 `Mir::set_slot_type` 的「拒绝 Unknown 覆盖已知」**不是同一条**：
    /// 那条防的是反向（推断结果反过来盖注解），这里修的是正向（注解被推断结果
    /// 覆盖）。两条都保留，不互相放松。
    fn fill_slot_types(mir: &mut Mir, unions: &HashMap<String, String>) {
        // 第一遍：声明注解里的容器类型优先落表。
        //
        // 只收 `Map` / `List`：元素类型只有注解带着，初值形态推不出来。别的
        // 注解形态（尤其 `Result`）不在这里登记——`Ty` 表达不了「哪一种 Result」，
        // 见下面内建调用那段注释；`Number` 与整数字面量的取舍也留给现有规则。
        let mut declared: Vec<(crate::ir::SymbolId, Ty)> = Vec::new();
        // 顶层 `let` 被提升成 `GlobalVar`，它的 `Decl` 不在任何函数体里
        // （`lower_module` 只往入口塞一条赋值）。所以注解要从 `GlobalVar.ty` 取。
        for global in &mir.globals {
            if let Some(container) = Self::declared_container_ty(&global.ty) {
                declared.push((global.slot, container));
            }
        }
        // **可空标量注解**（`Integer?` / `Text?` / `Number?` / `Boolean?`）必须
        // 一起登记，判据与容器那条**分开**（可空是标量标签，不是容器元素类型）。
        //
        // 为什么必须在这里而不是各后端自己补：
        //
        // 函数体里的 `let x: Integer? = …` 在 MIR 里是 **`Assign`（不是 `Decl`）**
        // ——首现与后续赋值同一个变体，而 `Assign` 没有 `ty` 字段，注解只剩 AST 层
        // 看得见。后端那边再补一次，就是「同一份声明事实的第二处实现」，
        // 而两处判据迟早漂开（本任务实测：C 侧函数体内的 `Integer?` 直接丢失，
        // 生成 `hi_int x`，而顶层同一个程序是对的）。
        //
        // 只登记**可空**注解，别的形态一律不动：
        // - `Result<Json, JsonError>` 这类泛化注解采用后会把具体别名降级
        //   （见 `ir_to_c::keep_nullable` 的注释）；
        // - 无注解的槽由初值形态决定（`literal_init_ty` 那一遍）。
        //
        // 内层没有可空表示的（记录 / 类 / Json / 列表）也跳过：登记进去只会让
        // 后端以为「这个槽有可空标签」，而它实际按内层类型落。
        for stmt in Self::all_stmt_refs(mir) {
            if let Stmt::Decl { slot, ty, .. } = stmt {
                if let Some(container) = Self::declared_container_ty(ty) {
                    declared.push((*slot, container));
                }
                if Self::declared_nullable_scalar(ty).is_some() {
                    declared.push((*slot, ty.clone()));
                }
            }
        }
        for global in &mir.globals {
            if Self::declared_nullable_scalar(&global.ty).is_some() {
                declared.push((global.slot, global.ty.clone()));
            }
        }
        for (slot, ty) in declared {
            mir.set_slot_type(slot, ty);
        }
        // 第二遍：初值形态补齐（先收构造点：`Type(a: 1)` 的槽类型就是那个类型名）。
        let mut pending: Vec<(crate::ir::SymbolId, Ty)> = Vec::new();
        for stmt in Self::all_stmt_refs(mir) {
            let (slot, init) = match stmt {
                Stmt::Decl {
                    slot,
                    init: Some(init),
                    ..
                }
                | Stmt::Assign {
                    target: Place::Slot(slot),
                    op: None,
                    value: init,
                    ..
                } => (*slot, init),
                _ => continue,
            };
            // 注解已经把容器定下来了：初值形态只是同一件事的另一种说法，
            // 而且它常更粗（Map 的 V 一律兜底 Int、空列表没有元素）。不覆盖。
            //
            // `Nullable` 必须在这里一起跳过——这是本任务实测出的第二个丢类型点：
            // `var y: Integer? = 0` 第一遍已经把 `Integer?` 登记进表，而第二遍按
            // 初值 `0` 推出 `Ty::Int`，`set_slot_type` 只拒绝 `Unknown`，
            // 于是可空注解被**初值形态盖掉**，产物又回到 `hi_int y`。
            // 与上面容器那条是同一类「注解被推断覆盖」，只是之前漏了这个形态。
            if let Some(ty) = mir.slot_type(slot) {
                if matches!(ty, Ty::Map(..) | Ty::List(..) | Ty::Nullable(_)) {
                    continue;
                }
            }
            // 内建调用：查共享签名表。
            //
            // **只登记非 Result 的**：`Ty` 表达不了「哪一种 Result」
            // （`hi_result` / `hi_dt_result` / `hi_regex_result` 各不同），
            // 而 `switch Ok(t)` 的载荷类型要靠它区分。强行填 `Named("Result")`
            // 会让 `17-time` 的 `switch` 报「不支持该分支模式」——宁可留空，
            // 让后端按自己的表决定（它本来就知道该用哪个）。
            if let Value::Call {
                callee: crate::ir::Callee::Builtin { owner, name },
                ..
            } = init
            {
                if let Some(ty) = Self::builtin_member_ty(owner, name) {
                    if !matches!(ty, Ty::Named(ref name) if name == "Result") {
                        pending.push((slot, ty));
                    }
                }
                continue;
            }
            // 用户函数调用：返回类型在 `Function::ret` 上，是**已经写在源码里的
            // 事实**（ADR 0039 之后非 void 函数必须有返回标注），不是推断。
            //
            // 缺这一条的代价正是本轮的 C 腿缺陷：读路径 `f().x` 把 `f()` 落进
            // `Sequence.prelude` 的临时槽（`ty: Unknown`），C 侧的
            // `value_is_text` 在发射 prelude **之前**就要判决「`f().x` 是不是文本」，
            // 于是查不到 (`R` 明明就在 `Function::ret` 上）。这与
            // `strictness` 那次「形参类型不在 `slot_types` 里」是同一类缺口：
            // 类型事实存在，只是没被搬进这张表。
            //
            // `void` 不登记：调用没有值，登记进去只会让「把 void 当值用」的路径
            // 得到一个假类型。`Unknown` 由 `set_slot_type` 自己拒绝。
            if let Value::Call {
                callee: crate::ir::Callee::Function { name, .. },
                ..
            } = init
            {
                if let Some(function) = mir.functions.iter().find(|f| &f.name == name) {
                    if !matches!(function.ret, Ty::Unknown | Ty::NoneTy) {
                        pending.push((slot, function.ret.clone()));
                    }
                }
                continue;
            }
            if let Some(ty) = Self::literal_init_ty(init, unions) {
                pending.push((slot, ty));
            }
        }
        for (slot, ty) in pending {
            mir.set_slot_type(slot, ty);
        }
    }

    /// 声明注解里的 `Map` / `List` 类型——元素类型只在这里看得见。
    ///
    /// 只接受「元素类型完全确定」的容器：`Map<Text, List>` 的内层 `List` 没写元素类型，
    /// 那和 `Unknown` 一样说不清；把它塞进 `slot_types` 只会让下游多一份假信息。
    /// 未标注返回的闭包：从体尾值的形状反推**可空**返回类型。
    ///
    /// 只认一条判据：体尾是表达式 `if` / `switch`，且**至少一支是 `null`**。
    /// 那是可空性无需推断的直接证据（写出来了就是写出来了）。
    ///
    /// 其余一律回 `None`，调用方保留 `Ty::Unknown`：给后端留既有规则的余地。
    /// 「两支都是 Integer 就定 Integer」看似合理，却会改变既有产物的宽度
    /// （闭包形参 / 返回在 `Unknown` 时按 `hi_int` 落），那是本任务不该引入的风险。
    ///
    /// 可空内层只收四种标量——与 `declared_nullable_scalar`、
    /// `ir_to_c::optional_scalar`、`ir_to_llvm::optional_scalar` 同一张表。
    fn nullable_ret_from_tail(body: &Block) -> Option<Ty> {
        let tail = body.tail.as_ref()?;
        // 收集两支（switch 是各分支）的值。
        let branches: Vec<&Value> = match tail {
            Value::If {
                then_value,
                else_value,
                ..
            } => vec![then_value, else_value],
            Value::Match { arms, .. } => arms
                .iter()
                .filter_map(|arm| match &arm.body {
                    crate::ir::MatchBody::Value(value) => Some(value),
                    crate::ir::MatchBody::Block(block) => block.tail.as_ref(),
                })
                .collect(),
            _ => return None,
        };
        let has_null = branches
            .iter()
            .any(|value| matches!(value, Value::Literal(crate::ir::Literal::Null)));
        if !has_null {
            return None;
        }
        // 另一支给出载荷类型；全是 null 时说不清，回 None。
        for branch in &branches {
            if matches!(branch, Value::Literal(crate::ir::Literal::Null)) {
                continue;
            }
            let inner = Self::nullable_scalar_ty_of_value(branch)?;
            return Some(Ty::Nullable(Box::new(inner)));
        }
        None
    }

    /// 一个值形态能确定的**可空标量内层类型**（只收 Integer / Text / Number / Boolean）。
    fn nullable_scalar_ty_of_value(value: &Value) -> Option<Ty> {
        match value {
            Value::Literal(crate::ir::Literal::Int(_)) => Some(Ty::Int),
            Value::Literal(crate::ir::Literal::Text(_)) => Some(Ty::Text),
            Value::Literal(crate::ir::Literal::Float(_)) => Some(Ty::Num),
            Value::Literal(crate::ir::Literal::Bool(_)) => Some(Ty::Bool),
            Value::Literal(crate::ir::Literal::Bytes(_)) => Some(Ty::Bytes),
            _ => None,
        }
    }

    /// 声明注解是不是**可空标量**（`Integer?` / `Text?` / `Number?` / `Boolean?`）。
    ///
    /// 返回 `None` 表示「不是这个形态」——记录 / 类 / Json / 列表的可空版本
    /// 在两个原生后端都还没有聚合表示（按内层类型落，`null` 会明确报错），
    /// 把一个它们不认的可空标签塞进 `slot_types` 只会让下游以为「有标签」。
    ///
    /// 与 `ir_to_c::optional_scalar` / `ir_to_llvm::optional_scalar` 是同一张
    /// 四种标量的表；那两处按 C / LLVM 类型名判，这里按 `Ty` 判——**同一条事实的
    /// 两个视角**，不是两份判据（值域必须一致，`lower` 的测试钉住这一点）。
    fn declared_nullable_scalar(ty: &Ty) -> Option<&Ty> {
        let Ty::Nullable(inner) = ty else {
            return None;
        };
        match **inner {
            Ty::Int | Ty::Text | Ty::Num | Ty::Bool | Ty::Bytes => Some(inner),
            // n01：可空标量列表（List<Integer>? / List<Text>?）的可空标签也要
            // 落进 slot_types，否则局部槽 / 可空返回会被初值反推成裸列表。
            // 其余载荷（Number / Boolean / 记录 / 嵌套列表 / Map）不登记，
            // 由两个后端的 reject_unsupported_nullable_containers 明确拒绝。
            Ty::List(ref elem) if matches!(&**elem, Ty::Int | Ty::Text) => Some(inner),
            // n08：可空 Map（Map<Text, V>?，V 为 Integer / Text / Boolean）与 C / LLVM 的
            // optional_scalar 用同一份共享判决（is_supported_nullable_map）。
            Ty::Map(..) if crate::ir_to_c::is_supported_nullable_map(inner) => Some(inner),
            _ => None,
        }
    }

    fn declared_container_ty(ty: &Ty) -> Option<Ty> {
        match ty {
            Ty::Map(..) | Ty::List(..) if Self::fully_known(ty) => Some(ty.clone()),
            _ => None,
        }
    }

    /// 类型树上没有一处是 `Unknown`（含嵌套的容器 / 可空 / Result）。
    fn fully_known(ty: &Ty) -> bool {
        match ty {
            Ty::Unknown => false,
            Ty::List(inner) | Ty::Nullable(inner) => Self::fully_known(inner),
            Ty::Map(key, value) | Ty::Result(key, value) => {
                Self::fully_known(key) && Self::fully_known(value)
            }
            _ => true,
        }
    }

    /// 所有带语句体的位置：函数、类型方法、闭包。
    ///
    /// 槽类型的登记不能只看 `mir.functions`：方法体与闭包体里的 `Decl` 也不在
    /// 任何函数体里，漏掉它们会得到与「顶层 `let` 被提升成 `GlobalVar`」同类的
    /// 空档（方法里的 `let xs: List<Text> = []` 查不到类型）。这里收全，两个
    /// 扫描遍都走同一份清单。
    fn all_bodies(mir: &Mir) -> Vec<&Block> {
        let mut bodies: Vec<&Block> = Vec::with_capacity(
            mir.functions.len()
                + mir.closures.len()
                + mir.types
                    .iter()
                    .map(|layout| layout.methods.len())
                    .sum::<usize>(),
        );
        for function in &mir.functions {
            bodies.push(&function.body);
        }
        for layout in &mir.types {
            for method in &layout.methods {
                bodies.push(&method.body);
            }
        }
        for closure in &mir.closures {
            bodies.push(&closure.body);
        }
        bodies
    }

    /// 所有语句的**引用**（深度优先，含块尾值里嵌的那些）。
    ///
    /// `fill_slot_types` 的两遍扫描都走这里——它以前的写法是「`all_bodies` 的
    /// 每个 body 只看 `body.stmts` 的顶层一条 for」，于是**只扫到第 0 层**。
    /// 命名上区分这两件事：`all_bodies` 回答「有哪些块」，这个回答「有哪些语句」。
    ///
    /// 为什么要扫到这么深：读路径（`f().x`）的临时槽落在 `Value::Sequence.prelude`
    /// 里，`then` 展开、`?x` 传播、宏展开的前导块、值位置块全在同一层之下。
    /// 只扫第 0 层时这些 `Decl` 的注解 / 初值形态一条都登记不进 `slot_types`，
    /// 于是 C 腿的 `place_ctype` 查不到（`print(f().x + 1)` 报
    /// 「无法判断该值的 C 类型」），而 LLVM 腿自己会按发射时登记的表兜过去——
    /// 一条腿过、一条腿不过。
    pub(crate) fn all_stmt_refs(mir: &Mir) -> Vec<&Stmt> {
        let mut out: Vec<&Stmt> = Vec::new();
        for body in Self::all_bodies(mir) {
            Self::collect_block_stmts(body, &mut out);
        }
        out
    }

    /// 一个块里**所有**语句，含嵌套块、分支臂与值里嵌的（深度优先）。
    fn collect_block_stmts<'b>(block: &'b Block, out: &mut Vec<&'b Stmt>) {
        for stmt in &block.stmts {
            out.push(stmt);
            Self::collect_stmt_values(stmt, out);
        }
        // 块尾值也是「声明点可能藏身的地方」：值位置块 / 表达式 switch / 表达式 if
        // 的临时槽都在这里（`let r = { let v = …; v }` 这类形状）。
        if let Some(tail) = &block.tail {
            Self::collect_value_stmts(tail, out);
        }
    }

    /// 一条语句内层嵌着的语句（`if` / 循环 / `switch` 的块，以及各处的值）。
    ///
    /// 这里**必须与 `encode_stmt_names` 一样逐变体列全**，不留 `_ => {}`：
    /// 漏一个变体只是「那一处的槽类型又登记不到」，症状与本次缺陷同形，
    /// 而且不会编译失败、不会被任何测试红出来。
    fn collect_stmt_values<'b>(stmt: &'b Stmt, out: &mut Vec<&'b Stmt>) {
        match stmt {
            Stmt::Decl { init, .. } => {
                if let Some(init) = init {
                    Self::collect_value_stmts(init, out);
                }
            }
            Stmt::Assign { target, value, .. } => {
                Self::collect_place_values(target, out);
                Self::collect_value_stmts(value, out);
            }
            Stmt::Expr(value) => Self::collect_value_stmts(value, out),
            Stmt::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                Self::collect_value_stmts(cond, out);
                Self::collect_block_stmts(then_block, out);
                if let Some(else_block) = else_block {
                    Self::collect_block_stmts(else_block, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                Self::collect_value_stmts(cond, out);
                Self::collect_block_stmts(body, out);
            }
            Stmt::For {
                iterable, body, ..
            } => {
                Self::collect_value_stmts(iterable, out);
                Self::collect_block_stmts(body, out);
            }
            Stmt::Partition {
                iterable,
                parts,
                timeout,
                body,
                ..
            } => {
                Self::collect_value_stmts(iterable, out);
                Self::collect_value_stmts(parts, out);
                if let Some(timeout) = timeout {
                    Self::collect_value_stmts(timeout, out);
                }
                Self::collect_block_stmts(body, out);
            }
            Stmt::Switch {
                scrutinee, arms, ..
            } => {
                Self::collect_value_stmts(scrutinee, out);
                Self::collect_arm_stmts(arms, out);
            }
            Stmt::Block(block) => Self::collect_block_stmts(block, out),
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    Self::collect_value_stmts(value, out);
                }
            }
            Stmt::PropagateIfErr { result, .. } => Self::collect_place_values(result, out),
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    /// `switch` 臂里的语句：块形态递归，值形态继续看值里嵌的。
    fn collect_arm_stmts<'b>(arms: &'b [crate::ir::MatchArm], out: &mut Vec<&'b Stmt>) {
        for arm in arms {
            match &arm.body {
                crate::ir::MatchBody::Block(block) => Self::collect_block_stmts(block, out),
                crate::ir::MatchBody::Value(value) => Self::collect_value_stmts(value, out),
            }
        }
    }

    /// 位置里的语句（`xs[i]` 的下标、`p.x` 的基座、`by ref` 的解引用）。
    fn collect_place_values<'b>(place: &'b Place, out: &mut Vec<&'b Stmt>) {
        match place {
            Place::Slot(_) => {}
            Place::Index(base, index) => {
                Self::collect_place_values(base, out);
                Self::collect_value_stmts(index, out);
            }
            Place::Field(base, _) => Self::collect_place_values(base, out),
            Place::Deref(value) => Self::collect_value_stmts(value, out),
        }
    }

    /// 一个值里嵌着的语句（`Sequence` / `Comptime` 的 prelude 是**语句**，其余是值）。
    fn collect_value_stmts<'b>(value: &'b Value, out: &mut Vec<&'b Stmt>) {
        match value {
            Value::Literal(_)
            | Value::VariantValue(_)
            | Value::Quote { .. }
            // `self` 是叶子：没有内嵌语句。
            | Value::SelfValue
            | Value::Closure { .. } => {}
            Value::Load(place) | Value::Field(place) | Value::Index(place) => {
                Self::collect_place_values(place, out);
            }
            Value::Call { recv, args, .. } => {
                if let Some(recv) = recv {
                    Self::collect_value_stmts(recv, out);
                }
                for argument in args {
                    Self::collect_value_stmts(&argument.value, out);
                }
            }
            Value::Binary { left, right, .. } => {
                Self::collect_value_stmts(left, out);
                Self::collect_value_stmts(right, out);
            }
            Value::Unary { operand, .. } => Self::collect_value_stmts(operand, out),
            Value::List { items, .. } => match items {
                crate::ir::ListInit::Items(values) => {
                    for value in values {
                        Self::collect_value_stmts(value, out);
                    }
                }
                crate::ir::ListInit::Sized(len) => Self::collect_value_stmts(len, out),
                crate::ir::ListInit::Filled { len, value } => {
                    Self::collect_value_stmts(len, out);
                    Self::collect_value_stmts(value, out);
                }
                crate::ir::ListInit::Segmented { len, ops } => {
                    Self::collect_value_stmts(len, out);
                    for op in ops {
                        match op {
                            crate::ir::ListSegment::Fill(value) => {
                                Self::collect_value_stmts(value, out);
                            }
                            crate::ir::ListSegment::Started(values)
                            | crate::ir::ListSegment::Ended(values) => {
                                for value in values {
                                    Self::collect_value_stmts(value, out);
                                }
                            }
                        }
                    }
                }
                crate::ir::ListInit::Holes(items) => {
                    for item in items {
                        if let Some(value) = item {
                            Self::collect_value_stmts(value, out);
                        }
                    }
                }
            },
            Value::Map { entries, .. } => {
                for (key, entry) in entries {
                    Self::collect_value_stmts(key, out);
                    Self::collect_value_stmts(entry, out);
                }
            }
            Value::Tuple { items, .. } => {
                for item in items {
                    Self::collect_value_stmts(item, out);
                }
            }
            Value::If {
                cond,
                then_value,
                else_value,
                ..
            } => {
                Self::collect_value_stmts(cond, out);
                Self::collect_value_stmts(then_value, out);
                Self::collect_value_stmts(else_value, out);
            }
            Value::Match {
                scrutinee, arms, ..
            } => {
                Self::collect_value_stmts(scrutinee, out);
                Self::collect_arm_stmts(arms, out);
            }
            Value::Interpolate { parts, .. } => {
                for part in parts {
                    if let crate::ir::InterpPart::Value(value) = part {
                        Self::collect_value_stmts(value, out);
                    }
                }
            }
            // 这两个变体的 prelude **就是语句**（`then` / `?` / 宏展开 / 值位置块）。
            Value::Sequence { prelude, value, .. }
            | Value::Comptime { prelude, value, .. } => {
                for statement in prelude {
                    out.push(statement);
                    Self::collect_stmt_values(statement, out);
                }
                Self::collect_value_stmts(value, out);
            }
            Value::Assign { target, value, .. } => {
                Self::collect_place_values(target, out);
                Self::collect_value_stmts(value, out);
            }
        }
    }

    /// 初值形态 → 类型；推不出来就 `None`。
    ///
    /// 内建成员调用的返回类型：查 `stdlib_types`（从生成的签名表解析，与后端无关）。
    fn builtin_member_ty(owner: &str, name: &str) -> Option<Ty> {
        crate::stdlib_types::member_return_ty(owner, name)
    }


    fn literal_init_ty(value: &Value, unions: &HashMap<String, String>) -> Option<Ty> {
        match value {
            Value::Literal(Literal::Int(_)) => Some(Ty::Int),
            Value::Literal(Literal::Float(_)) => Some(Ty::Num),
            Value::Literal(Literal::Text(_)) => Some(Ty::Text),
            // 字节串字面量的槽类型就是 `Bytes`（ADR 0044 D2）；两个后端据此选 `hi_bytes`
            Value::Literal(Literal::Bytes(_)) => Some(Ty::Bytes),
            Value::Literal(Literal::Bool(_)) => Some(Ty::Bool),
            // union 变体值（`Attack`）：类型就是声明它的那个 union 别名。
            //
            // 不登记的话，`let a = Attack` 的槽是 `Unknown`，而 `Unknown` 在两侧
            // 都落成整数——后端因此分不出「union 变量」与「整数变量」，
            // `switch 0 { Attack => … }` 会按枚举编号 0 静默命中。
            Value::VariantValue(name) => unions.get(name).map(|union| Ty::Named(union.clone())),
            Value::List { items, .. } => Some(Ty::List(Box::new(match items {
                crate::ir::ListInit::Items(values) => values
                    .first()
                    .and_then(|first| Self::literal_init_ty(first, unions))
                    .unwrap_or(Ty::Int),
                // 段修饰符（0038）今天只承载整数元素：段内元素 / filled 初值在
                // 下降阶段已按「整数元素」校验过，这里不再逐元素猜类型。
                crate::ir::ListInit::Segmented { .. } => Ty::Int,
                _ => Ty::Int,
            }))),
            // V 由 entry **值的形态**定，不再是写死的 Int。
            //
            // 写死 Int 的代价是静默错值：`let m = {"a": "x"}` 被当成 Map<Text, Int>，
            // 生成侧按整数拆箱（C 直接编译不过：pointer/integer mismatch），
            // 而 `let m = {}` 也被当成 Int，`.get` 静默给出 0（解释器给 null）。
            //
            // 三种情形（与 LLVM 侧 map_literal_value_ty 同一立场：宁可报错不猜）：
            // - 空 Map：V 真的无从确定 → Unknown（用到 V 的地方各自明确报错，
            //   不需要 V 的地方——`.length` / `.isEmpty`——照常工作）；
            // - 所有 entry 的值形态一致 → 就是它；
            // - 导不出来（变量 / 调用 / 混合）→ 保持原来的 Int 口径，不在这里
            //   新造一套类型推断，也不静默改成 Unknown 让既有程序失效。
            Value::Map { entries, .. } => {
                let value = if entries.is_empty() {
                    Ty::Unknown
                } else {
                    let kinds: Option<Vec<Ty>> = entries
                        .iter()
                        .map(|(_, entry)| Self::literal_init_ty(entry, unions))
                        .collect();
                    match kinds {
                        Some(kinds) if kinds.windows(2).all(|pair| pair[0] == pair[1]) => {
                            kinds[0].clone()
                        }
                        _ => Ty::Int,
                    }
                };
                Some(Ty::Map(Box::new(Ty::Text), Box::new(value)))
            }
            // 构造调用：类 / 记录都用类型名登记，生成侧再按布局区分。
            Value::Call {
                callee: crate::ir::Callee::Construct(name),
                ..
            } => Some(Ty::Named(name.clone())),
            _ => None,
        }
    }

    /// 尝试把一个节点降成**赋值语句**；不是赋值就返回 `None`。
    ///
    /// `then` 的右侧、以及将来其它「副作用位置」需要这个能力：
    /// 赋值在表达式层是被拒绝的（`lower_value` 明确报错），但 `then` 的右侧
    /// 语义上就是语句。
    fn try_lower_assign_stmt(&mut self, node: &Node) -> R<Option<Stmt>> {
        if node.kind != NodeKind::Binary {
            return Ok(None);
        }
        let op_text = node.text.clone().unwrap_or_default();
        let Some(assign) = Self::assign_op_of(&op_text) else {
            return Ok(None);
        };
        let target = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "赋值缺少目标"))?;
        let value = node
            .children
            .get(1)
            .ok_or_else(|| self.err(node, "赋值缺少右值"))?;
        let place = self.lower_place(target)?;
        let value = self.lower_value(value)?;
        self.note_assignment_binding(&place, assign, &value);
        Ok(Some(Stmt::Assign {
            target: place,
            op: assign,
            value,
            origin: self.origin_of(node),
        }))
    }

    /// `Then`：`A then B` ≡ `{ let __t = A; B; __t }`（0028 / 0033 D6）。
    ///
    /// 值来自**左侧**，副作用来自**右侧**。MIR 里的形状是：先把左侧的值落进一个临时槽，
    /// 再执行右侧（它的值被丢弃），最后读回临时槽。
    ///
    /// 临时槽必须进作用域，否则后端无法为它分配存储；名字用**不会与用户标识符冲突**
    /// 的前缀（用户标识符不能以 `$` 开头），并且**每个 `then` 各有一个**。
    ///
    /// 「各有一个」不是洁癖：临时槽的名字会原样进 C 产物（`$then` 在 clang 里合法），
    /// 同一个函数里两个 `then` 用同一个名字就是同一作用域里两次定义同一个 C 变量：
    /// `R $then = (R){…}; hi_slist $then = …;` → `error: redefinition of '$then'
    /// with a different type`。LLVM 腿看不出来（它自己会给重名的 alloca 改号），
    /// 于是「一条腿过、一条腿不过」——与 2026-11-29 那批兜底缺陷同一种失败形态。
    ///
    /// 编号取**槽 id**（`SymbolId` 本来就全局唯一），不借 `temp_seq`：
    /// 那是 `hi_tN` 的计数器，而且水位会交给生成阶段继续用，借它会把产物里
    /// 所有 `hi_tN` 的编号一起平移。
    fn lower_then(&mut self, node: &Node) -> R<Value> {
        let left = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "then 缺少左侧"))?;
        let right = node
            .children
            .get(1)
            .ok_or_else(|| self.err(node, "then 缺少右侧"))?;
        // 按 0033 D6 展开成「把左值存进临时槽 → 跑右（丢弃其值）→ 取临时槽」。
        // 临时槽的名字用不会与用户标识符冲突的前缀（用户标识符不能以 `$` 开头）。
        let left_value = self.lower_value(left)?;
        let slot = self.declare("$then");
        let temp_name = format!("$then{}", slot.0);
        let mut prelude = vec![Stmt::Decl {
            slot,
            name: temp_name,
            ty: Ty::Unknown,
            mutable: false,
            init: Some(left_value),
            origin: self.origin_of(left),
        }];
        // 右侧是**副作用**：可以是普通表达式，也可以是赋值 / 复合赋值
        // （`xs[count then count += 1]` 里的 `count += 1`）。
        // 赋值在表达式位置会被 lower_value 拒绝，所以这里走语句路径。
        if let Some(assign) = self.try_lower_assign_stmt(right)? {
            prelude.push(assign);
        } else {
            let right_value = self.lower_value(right)?;
            prelude.push(Stmt::Expr(right_value));
        }
        Ok(Value::Sequence {
            prelude,
            value: Box::new(Value::Load(Place::Slot(slot))),
            origin: self.origin_of(node),
        })
    }

    /// `{k: v, ...}`：映射字面量。
    ///
    /// AST 里每个条目是一个 `Binary`，text 为 `:`，children 是键与值。
    fn lower_map(&mut self, node: &Node) -> R<Value> {
        let mut entries = Vec::new();
        for entry in &node.children {
            if entry.kind == NodeKind::Binary && entry.text.as_deref() == Some(":") {
                let key = entry
                    .children
                    .first()
                    .ok_or_else(|| self.err(entry, "映射条目缺少键"))?;
                let value = entry
                    .children
                    .get(1)
                    .ok_or_else(|| self.err(entry, "映射条目缺少值"))?;
                entries.push((self.lower_value(key)?, self.lower_value(value)?));
                continue;
            }
            return Err(self.err(
                entry,
                format!("映射条目形态不支持：{}", entry.kind.as_str()),
            ));
        }
        Ok(Value::Map {
            entries,
            origin: self.origin_of(node),
        })
    }

    /// `(a, b)`：元组构造。
    fn lower_tuple(&mut self, node: &Node) -> R<Value> {
        let mut items = Vec::new();
        for child in &node.children {
            items.push(self.lower_value(child)?);
        }
        Ok(Value::Tuple {
            items,
            origin: self.origin_of(node),
        })
    }
    /// `[ ... n ]` / `[ ... n ] filled with v`：AST 是 `ListFill`。
    ///
    /// `[ ... n ]` 的 children 是长度表达式；`filled with v` 时多一个初值。
    /// 注意判据是**子节点个数**，不是 text——text 里两种形态都含 `...`。
    fn lower_list_fill(&mut self, node: &Node) -> R<Value> {
        // 结构错误（重复 / started 后缀不是列表字面量 / 缺初值）是编译期错误，
        // 必须在任何求值前拒绝——`henosis build` 不看 parse 的 diags（main.rs 的事）。
        if let Some(message) = crate::parser::list_fill_error(node) {
            return Err(self.err(node, message));
        }
        let len = node
            .children
            .first()
            .ok_or_else(|| self.err(node, "[ ... n ] 缺少长度"))?;
        let len = self.lower_value(len)?;
        let origin = self.origin_of(node);
        let tags = crate::parser::list_fill_tags(node);
        if tags.is_empty() {
            return Ok(Value::List {
                items: crate::ir::ListInit::Sized(Box::new(len)),
                origin,
            });
        }
        // 只有 `filled with` 时保持 0028 的既有变体与语义：初值可以是任意
        // **非引用**值（`[ ... n ] filled with false` 得到 Boolean 列表），
        // 不受段修饰符「整数元素」的限制。
        if tags.len() == 1 && tags[0] == "filled" {
            let value_node = node
                .children
                .get(1)
                .ok_or_else(|| self.err(node, "filled with 缺少初值表达式"))?;
            let value = self.lower_value(value_node)?;
            return Ok(Value::List {
                items: crate::ir::ListInit::Filled {
                    len: Box::new(len),
                    value: Box::new(value),
                },
                origin,
            });
        }
        // 按标签收集**有序的写入列表**：ops 的顺序就是源码里的书写顺序，
        // 后写覆盖先写（0038 第二节）。这里绝不能排序或归一化——顺序就是语义，
        // 两个后端与解释器（eval.rs）都按同一个顺序求值与发射。
        //
        // 越界不在这里判：N 可能是运行期值，而且判据是「**这一次写入**是否超过容量」，
        // 两次写入各自合法、加起来超过容量**不是**错误（后写只是为了覆盖先写）。
        // 所以那条检查一律落到运行期，两个后端生成带行号的检查代码。
        let mut ops = Vec::new();
        for (tag, child) in tags.iter().zip(node.children.iter().skip(1)) {
            let op = match *tag {
                "filled" => {
                    let value = self.lower_value(child)?;
                    self.check_segment_element(&value, child)?;
                    crate::ir::ListSegment::Fill(value)
                }
                "started" | "ended" => {
                    let mut values = Vec::new();
                    for item in &child.children {
                        let value = self.lower_value(item)?;
                        self.check_segment_element(&value, item)?;
                        values.push(value);
                    }
                    if *tag == "started" {
                        crate::ir::ListSegment::Started(values)
                    } else {
                        crate::ir::ListSegment::Ended(values)
                    }
                }
                _ => continue,
            };
            ops.push(op);
        }
        Ok(Value::List {
            items: crate::ir::ListInit::Segmented {
                len: Box::new(len),
                ops,
            },
            origin,
        })
    }

    /// 段修饰符目前只承载整数元素（两个后端都落成 `hi_ilist`）。
    ///
    /// 只拒绝「明确不是整数」的字面量形态；表达式 / 变量的类型留给生成侧——
    /// 那里若真不是整数，C / LLVM 会各自明确报错，而不是静默截断。
    fn check_segment_element(&self, value: &Value, node: &Node) -> R<()> {
        match Self::literal_init_ty(value, &self.variant_unions) {
            Some(Ty::Int) | None => Ok(()),
            Some(other) => Err(self.err(
                node,
                format!(
                    "定长列表的段修饰符目前只支持整数元素，这里是 {}",
                    other.describe()
                ),
            )),
        }
    }

    /// `[a, b]` / `[ ... n ]` / `[ ... n ] filled with v` / `[ , , ]`。
    ///
    /// 四种形态分别对应 `ListInit` 的四个变体（见 ir.rs）。
    fn lower_list(&mut self, node: &Node) -> R<Value> {
        // `[ ... n ]`：节点的 text 里带省略号，children 是长度表达式。
        if node.text.as_deref().is_some_and(|text| text.contains("...")) {
            let len = node
                .children
                .first()
                .ok_or_else(|| self.err(node, "[ ... n ] 缺少长度"))?;
            let len = self.lower_value(len)?;
            // `filled with v`：第二个子节点是初值。
            return match node.children.get(1) {
                Some(value) => {
                    let value = self.lower_value(value)?;
                    Ok(Value::List {
                        items: crate::ir::ListInit::Filled {
                            len: Box::new(len),
                            value: Box::new(value),
                        },
                        origin: self.origin_of(node),
                    })
                }
                None => Ok(Value::List {
                    items: crate::ir::ListInit::Sized(Box::new(len)),
                    origin: self.origin_of(node),
                }),
            };
        }
        // `[ , , ]`：空槽列表。判据是**子节点全是 Hole**，不是「没有子节点」——
        // `[ , , ]` 的 children 是三个 `NodeKind::Hole`，原先那个 `children.is_empty()`
        // 分支从来没被走到过（与 `[ ... n ]` 那次同一个形态的错）。
        if !node.children.is_empty()
            && node
                .children
                .iter()
                .all(|child| child.kind == NodeKind::Hole)
        {
            return Ok(Value::List {
                items: crate::ir::ListInit::Holes(vec![None; node.children.len()]),
                origin: self.origin_of(node),
            });
        }
        let mut items = Vec::new();
        for child in &node.children {
            items.push(self.lower_value(child)?);
        }
        Ok(Value::List {
            items: crate::ir::ListInit::Items(items),
            origin: self.origin_of(node),
        })
    }

    /// 把插值字符串拆成 `Value::Interpolate`。
    ///
    /// 规则与 `eval.rs::interpolate` 一致：`\\{` 是字面花括号，`{expr}` 里的表达式
    /// **重新解析**成一个独立的 AST 再下降——这是 0028 的既有口径。
    ///
    /// 文本段在这里**一趟**就地解码（转义表在 `lexer::escape_char`，唯一一份）。
    /// 不走 `lexer::decode_escapes` 是故意的：先解码再拆插值的话，`\\{` 会先变成
    /// `{`，随后被当成插值起点——转义白写。
    fn lower_interpolation(&mut self, text: &str, node: &Node) -> R<Value> {
        let mut parts = Vec::new();
        let mut buffer = String::new();
        let mut chars = text.char_indices().peekable();
        while let Some((_, ch)) = chars.next() {
            match ch {
                '\\' => match chars.next() {
                    Some((_, escaped)) => {
                        buffer.push(crate::lexer::escape_char(escaped).unwrap_or(escaped))
                    }
                    None => buffer.push('\\'),
                },
                '{' => {
                    if !buffer.is_empty() {
                        parts.push(crate::ir::InterpPart::Text(std::mem::take(&mut buffer)));
                    }
                    let mut inner = String::new();
                    let mut closed = false;
                    for (_, inner_ch) in chars.by_ref() {
                        if inner_ch == '}' {
                            closed = true;
                            break;
                        }
                        inner.push(inner_ch);
                    }
                    if !closed {
                        return Err(self.err(node, "插值缺少右花括号"));
                    }
                    // 解析不出表达式的 `{...}`：**与解释器同一个口径**，整段当空文本跳过。
                    //
                    // 解释器（`eval::eval_str`）对空插值与语法错误都返回 `Unit`，
                    // 拼进字符串就是空串。这里以前报错，于是 `"\u{1F600}"`
                    // ——`\u` 不是转义，按「丢反斜杠」变成 `u` 后跟一段插值——
                    // 解释器输出 `u`、两个后端直接编译失败。
                    // 三路的判据必须一致：要么都报错，要么都跳过；基准是解释器，所以跳过。
                    let parsed = crate::parser::parse(&inner);
                    let Some(top) = parsed.root.children.first() else {
                        continue;
                    };
                    // 解析一个表达式得到的是 Module > ExprStmt > <expr>，要剥掉那层包装。
                    let expression = match top.kind {
                        NodeKind::ExprStmt => match top.children.first() {
                            Some(inner) => inner,
                            None => continue,
                        },
                        _ => top,
                    };
                    let value = self.lower_value(expression)?;
                    parts.push(crate::ir::InterpPart::Value(value));
                }
                other => buffer.push(other),
            }
        }
        if !buffer.is_empty() {
            parts.push(crate::ir::InterpPart::Text(buffer));
        }
        Ok(Value::Interpolate {
            parts,
            origin: self.origin_of(node),
        })
    }

    fn lower_literal(&mut self, node: &Node) -> R<Value> {
        let text = node.text.clone().unwrap_or_default();
        // `b"…"`：字节串（ADR 0044 D2）。先于其它分支判：它的定界符也是引号，
        // 落到普通字符串分支会把 `b` 当正文（静默错值）。
        if text.starts_with("b\"") {
            return match crate::lexer::decode_bytes_literal(&text) {
                Ok(bytes) => Ok(Value::Literal(Literal::Bytes(bytes))),
                Err(message) => Err(self.err(node, message)),
            };
        }
        let literal = match text.as_str() {
            "true" => Literal::Bool(true),
            "false" => Literal::Bool(false),
            "null" => Literal::Null,
            _ => {
                // 原始字符串在解析期被改写成 `\u{1}` + 原文（见 parser.rs 的 primary），
                // 所以判据是这个标记，不是源码里的 `r` 前缀。
                if text.starts_with('\u{1}') {
                    // 原始字符串：不插值、不转义（0028 / LEX-08）。
                    Literal::Text(Self::unquote(&text))
                } else if text.starts_with('"') {
                    // 含 `{` 的普通字符串是**插值**：拆成 [文本段, 表达式段, …]。
                    //
                    // 判据看**原文**：`"\{x}"` 解码后是 `{x}`，但它是一段字面花括号。
                    // 先解码再判 `contains('{')` 就等于把转义白写了（解释器侧
                    // `eval::interpolate` 也是按原文判，三路必须同一口径）。
                    let body = crate::lexer::string_body(&text);
                    if crate::lexer::has_interpolation(body) {
                        return self.lower_interpolation(body, node);
                    }
                    Literal::Text(crate::lexer::decode_escapes(body))
                } else if text.starts_with('`') {
                    // 反引号可读数字（`1,000,000`）——先剥壳再走整数解析。
                    match crate::lexer::parse_int_literal(&text) {
                        Some(value) => Literal::Int(value),
                        None => {
                            return Err(self.err(node, format!("无法解析的可读数字 {text}")));
                        }
                    }
                } else if crate::lexer::is_hex_number(&text) {
                    // 十六进制要先于浮点判断：`0xE5` / `0xeb` 都含 e/E，
                    // 按「含 e 就是浮点」会把它当浮点原文交给后端。
                    match crate::lexer::parse_int_literal(&text) {
                        Some(value) => Literal::Int(value),
                        None => {
                            return Err(self.err(node, format!("无法解析的字面量 {text}")));
                        }
                    }
                } else if text.contains('.') || text.contains('e') || text.contains('E') {
                    // 浮点**保留原文**：格式由后端决定（0033 §4.1 点名这是 P2 最容易翻车的一项）。
                    Literal::Float(text.clone())
                } else {
                    match crate::lexer::parse_int_literal(&text) {
                        Some(value) => Literal::Int(value),
                        None => {
                            return Err(self.err(
                                node,
                                format!("无法解析的字面量 {text}"),
                            ));
                        }
                    }
                }
            }
        };
        Ok(Value::Literal(literal))
    }

    /// 去掉字符串字面量的定界符，并**一趟**解码转义。
    ///
    /// 三种形态（0004 / LEX-08）：
    /// - `"..."`：普通字符串，需要还原转义；
    /// - `r"..."` / `r#"..."#`：原始字符串，**不**还原转义；
    /// - 反引号：可读数字（千分位），由 `parse_int` 处理，不走这里。
    ///
    /// 转义表只有一份（`lexer::escape_char`），解码只有一处（`lexer::decode_escapes`）。
    /// 早前这里只还原 `\"` 与 `\\`，其余留给 `lower_interpolation`——于是
    /// **不含 `{` 的字符串根本不经过插值那一步**，`"\ta"` 带着反斜杠一路走到
    /// `escape_c`，被二次转义成字面 `\t`：解释器 2 字节、两个后端 3 字节的静默错值。
    fn unquote(text: &str) -> String {
        // 原始字符串在解析期就被改写成 `\u{1}` + 原文（见 parser.rs 的 primary），
        // 所以这里只需识别那个标记，原文原样返回。
        //
        // **判标记必须在 `trim()` 之前**：原始字符串的语义是「里面有什么就是什么」，
        // 先 trim 会把内容的首尾空格吃掉（`r#"  x  "#` 丢尾部空格，
        // 而解释器保留——静默错值）。普通字符串的 trim 只针对定界符外围，保持原样。
        if let Some(rest) = text.strip_prefix('\u{1}') {
            return rest.to_string();
        }
        crate::lexer::decode_escapes(crate::lexer::string_body(text))
    }

    fn binop_of(text: &str) -> Option<BinOp> {
        match text {
            "+" => Some(BinOp::Add),
            "-" => Some(BinOp::Sub),
            "*" => Some(BinOp::Mul),
            "**" => Some(BinOp::Pow),
            "/" => Some(BinOp::Div),
            "mod" | "%" => Some(BinOp::Mod),
            // 区间运算符：`1...10` 闭区间、`0..n` 半开区间，AST 里都是 Binary。
            "..." => Some(BinOp::Range),
            ".." => Some(BinOp::RangeExclusive),
            "==" => Some(BinOp::Eq),
            "!=" => Some(BinOp::Ne),
            "<" => Some(BinOp::Lt),
            "<=" => Some(BinOp::Le),
            ">" => Some(BinOp::Gt),
            ">=" => Some(BinOp::Ge),
            "and" => Some(BinOp::And),
            "or" => Some(BinOp::Or),
            "is not" => Some(BinOp::IsNot),
            "??" => Some(BinOp::Coalesce),
            _ => None,
        }
    }

    // ---- Place ----

    /// 可寻址位置：`Name` / `Index` / `Member` 三种。
    fn lower_place(&mut self, node: &Node) -> R<Place> {
        match node.kind {
            NodeKind::Name => {
                let name = node
                    .text
                    .clone()
                    .ok_or_else(|| self.err(node, "名字节点缺少文本"))?;
                match self.resolve_and_capture(&name) {
                    Some(slot) => Ok(Place::Slot(slot)),
                    None => Err(self.err(node, format!("未定义的变量 {name}"))),
                }
            }
            NodeKind::Index => {
                let base = node
                    .children
                    .first()
                    .ok_or_else(|| self.err(node, "下标缺少接收者"))?;
                let index = node
                    .children
                    .get(1)
                    .ok_or_else(|| self.err(node, "下标缺少索引"))?;
                Ok(Place::Index(
                    Box::new(self.lower_place(base)?),
                    Box::new(self.lower_value(index)?),
                ))
            }
            NodeKind::Member => {
                // `this.<字段>` 的写位置（`this.x = …`）：落在字段槽上，与裸 `x = …` 同形
                if let Some(slot) = self.this_field_slot(node) {
                    return Ok(Place::Slot(slot));
                }
                let base = node
                    .children
                    .first()
                    .ok_or_else(|| self.err(node, "字段访问缺少接收者"))?;
                // Member 的 text 带前导点（`.x`），字段名要去掉它。
                let field = node
                    .text
                    .clone()
                    .map(|text| text.trim_start_matches('.').to_string())
                    .ok_or_else(|| self.err(node, "字段访问缺少字段名"))?;
                Ok(Place::Field(Box::new(self.lower_place(base)?), field))
            }
            _ => Err(self.err(
                node,
                format!("此构造不能作为赋值目标：{}", node.kind.as_str()),
            )),
        }
    }

    /// 节点起点 token 的原文（`Decl` 的 let / var / const 靠它判断）。
    ///
    /// `node.start` 是 **token 索引**，直接下标取即可（见 `span_of` 的说明）。
    fn keyword_at(&self, index: usize) -> String {
        self.tokens
            .get(index)
            .map(|token| {
                let from = token.start.min(self.src.len());
                let to = token.end.min(self.src.len());
                self.src[from..to].to_string()
            })
            .unwrap_or_default()
    }
}

/// 把 src 下降成 MIR 的便捷入口（单测与将来的调用方共用）。
///
/// **入口处先跑 AST 层的编译期检查**。这些规则原先只写在旧直译后端里
/// （`cbackend::compile` / `llvm::compile` 在生成前各调一次），MIR 路线不跑，
/// 于是同一个程序「旧路径明确报错、新路径静默生成产物」——比两边都不报更糟，
/// 因为用户会以为程序是对的。
///
/// 放在**下降之前**而不是下降之中，有两个理由：
/// 1. 行号：诊断节点带的是 token 索引，入口处手上有 `tokens` 与 `src`，
///    可以直接换算成字节偏移与真实行号；等名字编码到 MIR 之后信息已经丢了。
/// 2. 单一检查点：两个后端拿到的是同一份 MIR，检查在这里做一次即可，
///    不必（也不该）在 `ir_to_c` / `ir_to_llvm` 里各抄一遍。
pub fn lower_source(src: &str) -> R<Mir> {
    let parsed = crate::parser::parse(src);
    // ADR 0041：共享前端糖化。lower 只消费普通 Call，不认识 `|>`。
    let (parsed, pipe_errors) = crate::pipe::sugar_parse(parsed);
    if let Some(error) = pipe_errors.first() {
        return Err(check_error_at(src, &parsed.tokens, error.start, error.message.clone()));
    }
    check_before_lowering(src, &parsed.tokens, &parsed.root)?;
    // 重载名编码要用 AST 上的签名信息（`Overloads` 按节点起始 token 索引），
    // 所以在构造时挂上——与两个原生后端同一份实现，不另造规则。
    let mut lowerer = Lowerer::new_with_root(src, &parsed.tokens, Some(&parsed.root));
    lowerer.lower_module(&parsed.root)
}

/// 下降前必须在 AST 上跑完的编译期规则。
///
/// **判据不在这里**：规则的唯一实现是 `check::pre_lower_errors`（标识符混排 /
/// 分区循环 / 返回类型标注）。这里只保留「跑它 + 把 token 下标换算成行号与字节区间」，
/// 因为入口处手上有 `src` 与 `tokens`，而名字编码到 MIR 之后行号信息已经丢了。
///
/// 为什么不再自己列规则：早前这里是一张独立的「只跑三条」的表，与 `check::check`
/// 形成两个门——`switch` 模式类型只在 `check` 里，`run` / `check` 拒、`build` 接受。
/// 两个门的差集就是两个反向不一致，所以判据必须只有一处。
fn check_before_lowering(src: &str, tokens: &[Token], root: &Node) -> R<()> {
    match crate::check::pre_lower_errors(root).into_iter().next() {
        Some(error) => Err(check_error_at(src, tokens, error.start, error.message)),
        None => Ok(()),
    }
}

/// 把 `check` 模块的 token 索引换算成带行号的 `LowerError`。
///
/// 文案与旧直译后端同形（`第 N 行：…`）——同一个错误不该因为走哪条路径
/// 而换一种说法。`span` 取那个 token 的字节区间，供 LSP / 编辑器划范围。
fn check_error_at(src: &str, tokens: &[Token], index: usize, message: String) -> LowerError {
    let (start, end) = tokens
        .get(index)
        .map(|token| (token.start, token.end))
        .unwrap_or((0, 0));
    let line = src[..start.min(src.len())].matches('\n').count() + 1;
    LowerError {
        message: format!("第 {line} 行：{message}"),
        span: Span::new(start, end),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lower(src: &str) -> Mir {
        lower_source(src).unwrap_or_else(|error| panic!("下降失败: {error}"))
    }

    /// 绕过入口处的检查，直接跑 `Lowerer`：用来钉住「兜底结算」本身的行为。
    ///
    /// ADR 0039 之后，无标注的非 void 函数在 `lower_source` 入口就被拒了，
    /// 所以这些用例不能再走 `lower()`——它们测的是**兜底**（直接调 `Lowerer` 的
    /// 调用方仍在用），不是语言规则。
    fn lower_without_entry_checks(src: &str) -> Mir {
        let parsed = crate::parser::parse(src);
        let mut lowerer = Lowerer::new_with_root(src, &parsed.tokens, Some(&parsed.root));
        lowerer
            .lower_module(&parsed.root)
            .unwrap_or_else(|error| panic!("下降失败: {error}"))
    }

    /// `this.<字段>` 必须与裸字段名落到**同一个槽**：生成阶段再按
    /// `MethodDef.field_refs` 落成 `self.<字段>`，两个后端才都不用认识 `this`。
    #[test]
    fn this_field_access_lowers_like_bare_field() {
        let with_this = lower(
            "class Box(let value: Integer) {\n    fn get() -> Integer => this.value\n}\nprint(Box(value: 1).get())\n",
        );
        let bare = lower(
            "class Box(let value: Integer) {\n    fn get() -> Integer => value\n}\nprint(Box(value: 1).get())\n",
        );
        let method = |mir: &Mir| {
            let layout = mir.types.iter().find(|l| l.name == "Box").expect("Box 布局");
            layout.methods[0].body.clone()
        };
        assert_eq!(
            format!("{:?}", method(&with_this)),
            format!("{:?}", method(&bare)),
            "this.value 与裸 value 的 MIR 必须一样"
        );
    }

    /// Map 字面量的 V 由 **entry 形态**决定，不是写死的 Int。
    ///
    /// 空 Map → `Unknown`：V 真的无从确定，用到 V 的地方（`.get`）各自明确报错；
    /// 不需要 V 的地方（`.length` / `.isEmpty`）照常工作。
    #[test]
    fn map_literal_value_type_comes_from_entries() {
        let mir = lower("let a = {}\nlet b = {\"k\": \"v\"}\nlet c = {\"k\": 1}\n");
        let ty_of = |name: &str| {
            mir.globals
                .iter()
                .find(|global| global.name == name)
                .unwrap_or_else(|| panic!("没有全局 {name}"))
                .ty
                .clone()
        };
        assert_eq!(
            ty_of("a"),
            Ty::Map(Box::new(Ty::Text), Box::new(Ty::Unknown)),
            "空 Map 的 V 必须是无从确定，不能猜成整数"
        );
        assert_eq!(
            ty_of("b"),
            Ty::Map(Box::new(Ty::Text), Box::new(Ty::Text)),
            "文本值 Map 的 V 是 Text（早前写死 Int，生成整数拆箱）"
        );
        assert_eq!(ty_of("c"), Ty::Map(Box::new(Ty::Text), Box::new(Ty::Int)));
    }

    /// 方法体之外没有 `this`：仍然报未定义，不当成隐式接收者。
    #[test]
    fn this_outside_method_still_undefined() {
        let error = lower_source("fn f() -> Integer => this.x\n").expect_err("必须报错");
        assert!(error.message.contains("未定义的变量 this"), "{}", error.message);
    }

    fn only_fn(mir: &Mir) -> &Function {
        assert_eq!(mir.functions.len(), 1, "应当只有一个函数");
        &mir.functions[0]
    }

    #[test]
    fn let_declaration_is_immutable() {
        let mir = lower("fn f() { let a = 1 }");
        let body = &only_fn(&mir).body;
        match &body.stmts[0] {
            Stmt::Decl { mutable, name, .. } => {
                assert_eq!(name, "a");
                assert!(!mutable, "let 必须不可变");
            }
            other => panic!("期望 Decl，得到 {other:?}"),
        }
    }

    #[test]
    fn var_declaration_is_mutable() {
        let mir = lower("fn f() { var a = 1 }");
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Decl { mutable, .. } => assert!(mutable, "var 必须可变"),
            other => panic!("期望 Decl，得到 {other:?}"),
        }
    }

    #[test]
    fn const_declaration_is_immutable() {
        let mir = lower("fn f() { const a = 1 }");
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Decl { mutable, .. } => assert!(!mutable, "const 必须不可变"),
            other => panic!("期望 Decl，得到 {other:?}"),
        }
    }

    #[test]
    fn compound_assignment_keeps_the_operator() {
        let mir = lower("fn f() { var n = 0\n n += 3 }");
        let body = &only_fn(&mir).body;
        match &body.stmts[1] {
            Stmt::Assign { op, .. } => assert_eq!(*op, Some(BinOp::Add)),
            other => panic!("期望 Assign，得到 {other:?}"),
        }
    }

    #[test]
    fn if_with_else_keeps_both_branches() {
        let mir = lower("fn f(a: Integer) -> Integer {\n if a > 0 { 1 } else { 2 }\n }");
        match &only_fn(&mir).body.tail {
            Some(_) => {}
            None => {
                let stmt = &only_fn(&mir).body.stmts[0];
                match stmt {
                    Stmt::If { else_block, .. } => assert!(else_block.is_some(), "else 分支丢了"),
                    other => panic!("期望 If，得到 {other:?}"),
                }
            }
        }
    }

    #[test]
    fn while_loop_has_condition_and_body() {
        let mir = lower("fn f() {\n var n = 0\n while n < 3 { n += 1 }\n }");
        let stmt = &only_fn(&mir).body.stmts[1];
        match stmt {
            Stmt::While { body, .. } => assert_eq!(body.stmts.len(), 1),
            other => panic!("期望 While，得到 {other:?}"),
        }
    }

    #[test]
    fn for_single_binding_has_no_index_slot() {
        let mir = lower("fn f() { for x in [1, 2] { x } }");
        let stmt = &only_fn(&mir).body.stmts[0];
        match stmt {
            Stmt::For { index_slot, .. } => assert!(index_slot.is_none()),
            other => panic!("期望 For，得到 {other:?}"),
        }
    }

    #[test]
    fn for_double_binding_has_index_slot() {
        let mir = lower("fn f() { for i, x in [1, 2] { i } }");
        let stmt = &only_fn(&mir).body.stmts[0];
        match stmt {
            Stmt::For { index_slot, item_slot, .. } => {
                assert_eq!(index_slot.as_ref().map(|(_, name)| name.as_str()), Some("i"));
                assert_eq!(item_slot.1, "x");
            }
            other => panic!("期望 For，得到 {other:?}"),
        }
    }

    #[test]
    fn partition_loop_keeps_part_number_and_item() {
        let mir = lower("fn f() { for i, x in [1, 2] with 2 parts { i } }");
        let stmt = &only_fn(&mir).body.stmts[0];
        match stmt {
            Stmt::Partition { part_slot, item_slot, .. } => {
                assert_eq!(part_slot.1, "i");
                assert_eq!(item_slot.1, "x");
                assert_ne!(part_slot.0, item_slot.0, "段号与元素必须是不同的槽");
            }
            other => panic!("期望 Partition，得到 {other:?}"),
        }
    }

    #[test]
    fn switch_literal_and_bare_variant_are_different_patterns() {
        // 缺陷现场：文本字面量 `"Attack"` 与裸名字 `Attack` 曾经同降成
        // `Pattern::Constant("Attack")`，于是文本主语上的裸名字走了 strcmp，
        // `switch "Attack" { Attack => … }` 静默命中，而解释器比的是
        // `Value::Variant("Attack") != Value::Str("Attack")` → 不命中。
        let mir = lower("type Action = Attack | Defend\nfn f() {\n switch \"Attack\" {\n     \"Attack\" => 1\n     Attack => 2\n     .attack => 3\n     _ => 4\n }\n }");
        let Stmt::Switch { arms, .. } = &only_fn(&mir).body.stmts[0] else {
            panic!("期望 Switch");
        };
        assert_eq!(arms[0].pattern, crate::ir::Pattern::Literal("\"Attack\"".to_string()));
        assert_eq!(
            arms[1].pattern,
            crate::ir::Pattern::Variant { name: "Attack".to_string(), payload: None }
        );
        assert_eq!(arms[2].pattern, crate::ir::Pattern::Constant("attack".to_string()));
        assert_eq!(arms[3].pattern, crate::ir::Pattern::Wildcard);
    }

    #[test]
    fn switch_constant_pattern_is_not_a_binding() {
        let mir = lower("fn f(a: Integer) {\n switch a {\n     .get => 1\n     .post => 2\n }\n }");
        let stmt = &only_fn(&mir).body.stmts[0];
        match stmt {
            Stmt::Switch { arms, .. } => {
                assert_eq!(arms.len(), 2);
                // Pattern 下的 DotName 的 text 是名字本身（不带点）。
                assert_eq!(arms[0].pattern, crate::ir::Pattern::Constant("get".to_string()));
                assert_eq!(arms[1].pattern, crate::ir::Pattern::Constant("post".to_string()));
            }
            other => panic!("期望 Switch，得到 {other:?}"),
        }
    }

    /// `switch` 分支里的载荷绑定是**本分支私有**的，不能泄漏到 switch 之后。
    ///
    /// 缺陷现场：`lower_switch` 的循环里没有 `push_scope` / `pop_scope`，
    /// `lower_pattern` 的 `declare` 直接落在**函数作用域**里。于是
    /// `switch … { Ok(v) => 0 }` 之后的 `v` 被解析成那个载荷槽，而该槽只存在于
    /// switch 内 —— C 报 `use of undeclared identifier 'v'`，而解释器正确找到外层
    /// 的 `v`（三路不一致）。
    ///
    /// 判据放在**作用域**这一层（MIR 里查得到 / 查不到），而不是产物输出上：
    /// 语句 switch 的值分支在当前两个后端都会被 `emit_match_body` 发成 `return`，
    /// 那是另一处既有缺陷，会把这条判据的结果盖住。
    #[test]
    fn switch_payload_binding_does_not_leak_past_the_switch() {
        // 两种绑定形态一起测：`Ok(v)` 的载荷绑定，与裸名字绑定 `n`。
        for src in [
            "fn f() -> Integer {\n var v = 1\n switch Integer.parse(\"1\") {\n     Ok(v) => 0\n     Err(e) => 0\n }\n v\n }",
            "fn f() -> Integer {\n var n = 1\n switch 3 {\n     n => 0\n }\n n\n }",
        ] {
            let mir = lower(src);
            let body = &only_fn(&mir).body;
            let Stmt::Switch { arms, .. } = &body.stmts[1] else {
                panic!("期望 Switch，得到 {:?}", body.stmts[1]);
            };
            let payload_slot = match &arms[0].pattern {
                crate::ir::Pattern::Variant { payload: Some((slot, _)), .. } => *slot,
                crate::ir::Pattern::Bind(slot, _) => *slot,
                other => panic!("期望绑定形态的模式，得到 {other:?}"),
            };
            let Stmt::Expr(Value::Load(crate::ir::Place::Slot(after))) = &body.stmts[2] else {
                panic!("期望 switch 之后的引用落成 Load，得到 {:?}", body.stmts[2]);
            };
            assert_ne!(
                *after, payload_slot,
                "switch 之后的同名引用不能解析到载荷槽 —— 那正是泄漏的现场：{src}"
            );
        }
    }

    /// 分支体**内部**仍然能看见载荷绑定（`Ok(v) => v + 1`）。
    ///
    /// 与上一条是一对：`pop_scope` 太早会让这条红，不 `pop_scope` 会让上一条红。
    /// 两条一起才钉住「作用域从模式开始、到分支体结束」。
    #[test]
    fn switch_payload_binding_is_visible_inside_its_own_arm() {
        let mir = lower(
            "fn f(x: Result<Integer, String>) -> Integer {\n switch x {\n     Ok(v) => v + 1\n     Err(e) => 0\n }\n }",
        );
        let Stmt::Switch { arms, .. } = &only_fn(&mir).body.stmts[0] else {
            panic!("期望 Switch");
        };
        let payload_slot = match &arms[0].pattern {
            crate::ir::Pattern::Variant { payload: Some((slot, name)), .. } => {
                assert_eq!(name, "v");
                *slot
            }
            other => panic!("期望带载荷绑定的 Variant，得到 {other:?}"),
        };
        let crate::ir::MatchBody::Value(value) = &arms[0].body else {
            panic!("期望值形态的分支体");
        };
        let Value::Binary { left, .. } = value else {
            panic!("期望二元运算，得到 {value:?}");
        };
        assert_eq!(
            **left,
            Value::Load(crate::ir::Place::Slot(payload_slot)),
            "分支体里的 v 必须解析到本分支的载荷槽"
        );
    }

    #[test]
    fn nested_block_shadows_outer_binding() {
        let mir = lower("fn f() {\n var a = 1\n if a > 0 { let a = 2 }\n }");
        let outer = &only_fn(&mir).body.stmts[0];
        let inner = &only_fn(&mir).body.stmts[1];
        let outer_slot = match outer {
            Stmt::Decl { slot, .. } => *slot,
            other => panic!("期望 Decl，得到 {other:?}"),
        };
        let inner_slot = match inner {
            Stmt::If { then_block, .. } => match &then_block.stmts[0] {
                Stmt::Decl { slot, .. } => *slot,
                other => panic!("期望内层 Decl，得到 {other:?}"),
            },
            other => panic!("期望 If，得到 {other:?}"),
        };
        assert_ne!(outer_slot, inner_slot, "内层遮蔽必须是新槽");
    }

    #[test]
    fn undefined_variable_is_an_error() {
        let error = lower_source("fn f() -> Integer { missing }").unwrap_err();
        assert!(error.message.contains("未定义的变量"), "{error}");
    }

    #[test]
    fn unimplemented_construct_is_reported_by_name() {
        // 记录构造器目前与普通函数同路（等记录布局那一批再分）；
        // 这里测一个**结构上确实还没接**的：带 `by ref` 修饰但不是调用的表达式。
        let error = lower_source("fn f() -> Integer {\n 1 by ref\n }").unwrap_err();
        assert!(error.message.contains("by ref"), "{error}");
    }

    #[test]
    fn missing_child_is_an_error_not_a_panic() {
        // 缺子节点时报错而不是 panic：`swap() by ref` 里没有参数，by ref 修饰的不是调用。
        let error = lower_source("fn f() {\n 1 by ref\n }").unwrap_err();
        assert!(!error.message.is_empty(), "{error}");
    }


    #[test]
    fn direct_call_becomes_function_callee() {
        let mir = lower("fn f() -> Integer { add(1, 2) }");
        let stmt = &only_fn(&mir).body.stmts[0];
        match stmt {
            Stmt::Expr(Value::Call { callee, recv, args, .. }) => {
                assert_eq!(
                    *callee,
                    crate::ir::Callee::Function { name: "add".to_string(), sig: None }
                );
                assert!(recv.is_none(), "直接调用不该有接收者");
                assert_eq!(args.len(), 2);
            }
            other => panic!("期望 Call，得到 {other:?}"),
        }
    }

    #[test]
    fn method_call_keeps_receiver() {
        let mir = lower("fn f() -> Text { let s = \"abc\"\n s.to(.upper) }");
        let stmt = &only_fn(&mir).body.stmts[1];
        match stmt {
            Stmt::Expr(Value::Call { callee, recv, .. }) => {
                assert_eq!(*callee, crate::ir::Callee::Method("to".to_string()));
                assert!(recv.is_some(), "方法调用必须带接收者");
            }
            other => panic!("期望 Call，得到 {other:?}"),
        }
    }

    #[test]
    fn static_call_on_capitalized_name_is_builtin() {
        let mir = lower("fn f() -> Integer { Math.abs(-7) }");
        let stmt = &only_fn(&mir).body.stmts[0];
        match stmt {
            Stmt::Expr(Value::Call { callee, recv, .. }) => {
                assert_eq!(
                    *callee,
                    crate::ir::Callee::Builtin {
                        owner: "Math".to_string(),
                        name: "abs".to_string(),
                    }
                );
                assert!(recv.is_none(), "内建静态调用不该有接收者");
            }
            other => panic!("期望 Builtin Call，得到 {other:?}"),
        }
    }

    /// `Json.Constants.Null` 的 MIR 表示：**零参内建调用**，不是语言层 null。
    ///
    /// JSON 的 null 是运行时分配的值节点（`hi_json_null_value()`），与表示缺席的
    /// 语言层 `null` 不互相隐式转换（json.md）。折成 `Literal::Null` 会让 C 落成
    /// `0`、LLVM 根本不支持该字面量——那是**静默错值**而不是报错，所以这条测试
    /// 同时钉住「不能折」这个反例。
    #[test]
    fn json_null_becomes_a_zero_arg_builtin_not_a_language_null() {
        let mir = lower("fn f() -> Json { Json.Constants.Null }");
        let stmt = &only_fn(&mir).body.stmts[0];
        match stmt {
            Stmt::Expr(Value::Call { callee, recv, args, .. }) => {
                assert_eq!(
                    *callee,
                    crate::ir::Callee::Builtin {
                        owner: "Json".to_string(),
                        name: "Constants.Null".to_string(),
                    },
                    "Json.Constants.Null 必须降成 Json 内建"
                );
                assert!(recv.is_none(), "常量取值不是方法调用");
                assert!(args.is_empty(), "运行时入口 hi_json_null_value() 是零参");
            }
            other => panic!("期望 Call，得到 {other:?}"),
        }
        // Derive Debug 里语言层 null 的形状是 `Literal(Null)`；这里断言它没出现，
        // 钉住 mircheck 的结论：复用语言层 null 是静默错值（C 落 0 / LLVM 不支持）。
        let dump = format!("{stmt:?}");
        assert!(
            !dump.contains("Literal(Null)"),
            "JSON 的 null 不能复用语言层 null：\n{dump}"
        );
    }

    /// Json 的构造器模式（`JsonObject(fields)` / `JsonArray(items)`）在 MIR 里是
    /// `Pattern::Variant`，不是 `.name` 常量模式——两者在后端的分派方式完全不同
    /// （种类编号比较 vs 文本比较），这里把载荷绑定也钉住。
    #[test]
    fn json_constructor_patterns_lower_to_variant_patterns() {
        let mir = lower(
            "fn f(j: Json) {\n switch j {\n     JsonObject(fields) => 1\n     JsonArray(items) => 2\n     _ => 3\n }\n }",
        );
        let stmt = &only_fn(&mir).body.stmts[0];
        let Stmt::Switch { arms, .. } = stmt else {
            panic!("期望 Switch，得到 {stmt:?}");
        };
        assert_eq!(arms.len(), 3);
        for (index, (variant, binding)) in [("JsonObject", "fields"), ("JsonArray", "items")]
            .into_iter()
            .enumerate()
        {
            match &arms[index].pattern {
                crate::ir::Pattern::Variant { name, payload } => {
                    assert_eq!(name, variant);
                    let (_, bound) = payload
                        .as_ref()
                        .unwrap_or_else(|| panic!("{variant} 必须带载荷绑定"));
                    assert_eq!(bound, binding);
                }
                other => panic!("{variant} 应降成 Variant 模式，得到 {other:?}"),
            }
        }
        assert_eq!(arms[2].pattern, crate::ir::Pattern::Wildcard);
    }

    #[test]
    fn lowercase_receiver_is_a_method_not_a_builtin() {
        // `math` 是小写：按变量解析，找不到就报错，而不是当成内建。
        let error = lower_source("fn f() -> Integer { math.abs(-7) }").unwrap_err();
        assert!(error.message.contains("未定义的变量"), "{error}");
    }

    #[test]
    fn by_ref_argument_is_marked() {
        let mir = lower("fn f() -> None { var a = 1\n swap(a, a) by ref }");
        let _ = mir;
    }

    #[test]
    fn then_desugars_into_sequence_with_temporary_slot() {
        let mir = lower("fn f() -> Integer { let a = (1 then 2)\n a }");
        let stmt = &only_fn(&mir).body.stmts[0];
        match stmt {
            Stmt::Decl { init: Some(Value::Sequence { prelude, value, .. }), .. } => {
                // 第一条是临时槽声明，第二条执行右侧。
                assert_eq!(prelude.len(), 2, "prelude 应当有两条语句");
                assert!(
                    matches!(&prelude[0], Stmt::Decl { name, .. } if name.starts_with("$then")),
                    "第一条必须是临时槽：{:?}",
                    prelude[0]
                );
                // 值来自左侧：读回那个临时槽。
                assert!(
                    matches!(**value, Value::Load(Place::Slot(_))),
                    "Sequence 的值必须读回临时槽"
                );
            }
            other => panic!("期望 Sequence，得到 {other:?}"),
        }
    }

    /// **每个** `then` 各有一个临时槽名——固定名会让同一条 C 函数体里两次定义
    /// 同一个变量。
    ///
    /// 名字原样进 C 产物（`$then` 在 clang 里是合法标识符），所以
    /// `print((R(x: 5) then 1)) print((["a"] then 2))` 曾经生成
    /// `R $then = …; hi_slist $then = …;`，clang 报 `redefinition of '$then'
    /// with a different type`，而 LLVM 腿自己给重名 alloca 改号、照常跑。
    /// 一条腿过一条腿不过——只能靠**下降产物**上的断言钉住，三路对比看不出来。
    #[test]
    fn each_then_gets_its_own_temporary_slot_name() {
        let mir = lower(
            "record R { x: Integer }\nfn f() {\n    print((R(x: 5) then 1))\n    print(([\"a\"] then 2))\n}",
        );
        let body = &only_fn(&mir).body;
        let names: Vec<String> = body
            .stmts
            .iter()
            .filter_map(|stmt| match stmt {
                // 两条都是 `Stmt::Expr(print(…))`：`then` 是 print 的实参。
                Stmt::Expr(Value::Call { args, .. }) => args.first().map(|arg| &arg.value),
                _ => None,
            })
            .filter_map(|value| match value {
                Value::Sequence { prelude, .. } => match prelude.first() {
                    Some(Stmt::Decl { name, .. }) => Some(name.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(names.len(), 2, "两条 print 各带一个 then：{names:?}");
        assert_ne!(
            names[0], names[1],
            "两个 then 的临时槽名不能相同（C 侧会重定义）：{names:?}"
        );
        assert!(
            names.iter().all(|name| name.starts_with("$then")),
            "前缀要保持（用户标识符不能以 $ 开头）：{names:?}"
        );
    }

    /// 读一张**临时值**的字段：这是读，不是赋值目标。
    ///
    /// 以前读与写共用 `lower_place`，`R(x: 5).x` 被判成「此构造不能作为赋值目标」
    /// ——文案没错，但用在了没有赋值的地方。
    #[test]
    fn field_read_on_temporary_is_a_read() {
        let mir = lower("record R { x: Integer }\nprint(R(x: 5).x)");
        let body = &only_fn(&mir).body;
        let Some(Stmt::Expr(Value::Call { args, .. })) = body.stmts.first() else {
            panic!("入口第一条应当是 print：{:?}", body.stmts.first());
        };
        let Some(Value::Sequence { prelude, value, .. }) = args.first().map(|arg| &arg.value) else {
            panic!("基座是临时值时应当先落临时槽");
        };
        assert!(
            matches!(&prelude[0], Stmt::Decl { name, .. } if name.starts_with("hi_t")),
            "第一条必须是临时槽：{:?}",
            prelude[0]
        );
        assert!(
            matches!(
                &**value,
                Value::Field(Place::Field(base, field))
                    if field == "x" && matches!(**base, Place::Slot(_))
            ),
            "值应当是取那个槽的字段：{value:?}"
        );
    }

    /// 写路径**不**吃读路径的放宽：临时值的字段不能赋值。
    ///
    /// 这是读 / 写拆开之后必须保留的拒绝——`R(x: 5).x` 可读，`R(x: 5).x = 1` 不可写。
    #[test]
    fn assignment_to_temporary_field_is_rejected() {
        let error =
            lower_source("record R { x: Integer }\nR(x: 5).x = 1").expect_err("临时值不能赋值");
        assert!(
            error.message.contains("不能作为赋值目标"),
            "写临时值必须明确拒绝：{}",
            error.message
        );
    }

    /// 基座本来就是左值时**不引入**临时槽：既有程序的 MIR 必须逐字节不变。
    #[test]
    fn field_read_on_variable_introduces_no_temporary() {
        let mir = lower("record R { x: Integer }\nfn get(p: R) -> Integer { p.x }");
        let body = &only_fn(&mir).body;
        // 块尾与块内语句两种形态都看：解析器把 `{ p.x }` 归成哪一种不该影响这条断言。
        let mut candidates: Vec<&Value> = Vec::new();
        if let Some(tail) = &body.tail {
            candidates.push(tail);
        }
        for stmt in &body.stmts {
            if let Stmt::Expr(value) = stmt {
                candidates.push(value);
            }
        }
        match candidates.pop() {
            Some(Value::Field(Place::Field(base, field))) if field == "x" => {
                assert!(
                    matches!(**base, Place::Slot(_)),
                    "基座应当是形参槽：{base:?}"
                );
            }
            other => panic!("左值基座应当直接读字段，不该有 Sequence：{other:?}"),
        }
    }

    #[test]
    fn assignment_branch_is_lowered_as_a_value() {
        // `if c then x else x = …`：赋值是**表达式**，必须落在块尾值上（Value::Assign）。
        // 降成 Stmt::Assign 时值当场丢掉——`01-unite` 的 `find` 因此在非根结点返回 0。
        let mir = lower("fn f() -> Integer { var x = 1\n if x == 1 then 100 else x = 200 }");
        let body = &only_fn(&mir).body;
        let Some(Stmt::If { then_block, else_block: Some(else_block), .. }) = body.stmts.last()
        else {
            panic!("函数体最后一条应当是带 else 的 if：{:?}", body.stmts.last());
        };
        assert!(
            matches!(&then_block.tail, Some(Value::Literal(Literal::Int(100)))),
            "then 分支的尾值应当是 100：{:?}",
            then_block.tail
        );
        match &else_block.tail {
            Some(Value::Assign { target, value, .. }) => {
                assert!(matches!(target, Place::Slot(_)), "目标应当是槽：{target:?}");
                assert!(
                    matches!(**value, Value::Literal(Literal::Int(200))),
                    "右值应当是 200：{value:?}"
                );
            }
            other => panic!("else 分支的尾值应当是 Value::Assign：{other:?}"),
        }
    }

    #[test]
    fn assignment_in_value_position_keeps_its_value() {
        // 语句位置的赋值，其**右值**也是值位置：`p = q = 3` 的右值是嵌套的 Value::Assign。
        let mir = lower("fn f() { var p = 0\n var q = 0\n p = q = 3 }");
        let body = &only_fn(&mir).body;
        let Some(Stmt::Assign { value, .. }) = body.stmts.last() else {
            panic!("最后一条应当是赋值语句：{:?}", body.stmts.last());
        };
        assert!(
            matches!(*value, Value::Assign { .. }),
            "右值应当是嵌套的 Value::Assign（`p = q = 3`）：{value:?}"
        );
    }

    #[test]
    fn compound_assignment_in_value_position_is_rejected_loudly() {
        // 复合赋值的值语义是「算完的新值」，两个后端只实现了语句形态：
        // 必须明确报错，不能静默降级成语句（那会把值丢掉——正是本缺陷的成因）。
        let error = match lower_source("fn f() { var x = 1\n print(x += 1) }") {
            Ok(_) => panic!("复合赋值在值位置应当报错"),
            Err(error) => error,
        };
        assert!(
            error.message.contains("复合赋值只允许出现在语句位置"),
            "报错没有说清原因：{}",
            error.message
        );
    }

    #[test]
    fn map_literal_becomes_entries() {
        let mir = lower("fn f() { let m = {1: \"a\", 2: \"b\"} }");
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Decl { init: Some(Value::Map { entries, .. }), .. } => {
                assert_eq!(entries.len(), 2);
                assert_eq!(entries[0].0, Value::Literal(Literal::Int(1)));
                assert_eq!(entries[0].1, Value::Literal(Literal::Text("a".to_string())));
            }
            other => panic!("期望 Map，得到 {other:?}"),
        }
    }

    /// 元组类型标注在 ir::Ty 里没有变体：落 Unknown，不落成假具名类型。
    #[test]
    fn tuple_annotation_lowers_to_unknown_type() {
        let mir = lower("fn f() { let t: (Integer, Text) = (1, \"a\") }");
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Decl { ty, .. } => assert_eq!(*ty, Ty::Unknown),
            other => panic!("期望 Decl，得到 {other:?}"),
        }
    }

    #[test]
    fn tuple_literal_becomes_items() {
        let mir = lower("fn f() { let t = (1, 2) }");
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Decl { init: Some(Value::Tuple { items, .. }), .. } => {
                assert_eq!(items.len(), 2);
            }
            other => panic!("期望 Tuple，得到 {other:?}"),
        }
    }

    #[test]
    fn lambda_becomes_closure_with_params() {
        let mir = lower("fn f() { let g = x => x + 1 }");
        assert_eq!(mir.closures.len(), 1, "应当登记一个闭包");
        let closure = &mir.closures[0];
        assert_eq!(closure.params.len(), 1);
        // params 现在带槽 id：名字在第二个位置。
        assert_eq!(closure.params[0].1, "x");
        assert!(closure.captured.is_empty(), "没有引用外层变量时不该有捕获");
    }

    /// `-> T` 要进 `Closure.ret`：有标注就用标注，不是「按体尾推」。
    ///
    /// 这条在 parser 丢掉返回类型注解时永远不可能成立（`ret` 恒为 `Unknown`）。
    /// 它同时是后端 `closure_declared_rets`（「有标注以标注为准」）的上游事实：
    /// `5882701` 的 U 推断本来就是「有标注走标注、没标注推尾值」，缺的只是这个字段。
    #[test]
    fn lambda_return_annotation_fills_closure_ret() {
        let mir = lower("fn f() { let g = (x: Integer) -> Text { \"n\" } }");
        assert_eq!(mir.closures[0].ret, Ty::Text, "返回类型取自 `-> Text` 注解");
        assert_eq!(mir.closures[0].params[0].2, Ty::Int, "形参类型仍取自形参注解");
        // 可空返回类型也要原样落进 `ret`，且**不能**被当成函数体（`body_for` 的判据）。
        let mir = lower("fn f() { let g = (x: Integer) -> Integer? { x } }");
        assert_eq!(
            mir.closures[0].ret,
            Ty::Nullable(Box::new(Ty::Int)),
            "`-> Integer?` 应当落成可空整数"
        );
        assert!(
            !mir.closures[0].body.stmts.is_empty() || mir.closures[0].body.tail.is_some(),
            "`TypeNullable` 不能被当成函数体"
        );
        // 无标注时保持既有行为：`ret` 仍是 `Unknown`，不替它猜。
        let mir = lower("fn f() { let g = (x: Integer) => x * 2 }");
        assert_eq!(mir.closures[0].ret, Ty::Unknown);
    }

    #[test]
    fn lambda_captures_outer_binding() {
        let mir = lower("fn f() { let base = 10\n let g = x => x + base }");
        assert_eq!(mir.closures.len(), 1);
        let closure = &mir.closures[0];
        assert_eq!(closure.captured.len(), 1, "应当捕获 base 一个槽");
        // 捕获的是 base 的槽，不是 x 的槽。
        let base_slot = match &only_fn(&mir).body.stmts[0] {
            Stmt::Decl { slot, .. } => *slot,
            other => panic!("期望 Decl，得到 {other:?}"),
        };
        assert_eq!(closure.captured[0], base_slot);
    }

    #[test]
    fn lambda_with_block_body_keeps_statements() {
        let mir = lower("fn f() { let g = x => { let y = x * 2\n y + 1 } }");
        let closure = &mir.closures[0];
        assert_eq!(closure.body.stmts.len(), 2, "块体里应当是 let + 表达式语句");
        // 注意：AST 把 `y + 1` 归成 ExprStmt，所以块的尾表达式是 None——
        // 这是解析器的既有行为（块尾只在极少数形态下才产出裸表达式），不是下降丢东西。
        assert!(
            matches!(closure.body.stmts[1], Stmt::Expr(_)),
            "最后一条应当是表达式语句：{:?}",
            closure.body.stmts[1]
        );
    }

    #[test]
    fn lambda_does_not_capture_its_own_params() {
        let mir = lower("fn f() { let g = (a, b) => a + b }");
        let closure = &mir.closures[0];
        assert_eq!(closure.params.len(), 2);
        assert!(closure.captured.is_empty(), "自己的形参不算捕获");
    }

    /// 按**形参名**取一个闭包。
    ///
    /// 不能用下标：`mir.closures` 是按「完成下降」的先后 push 的，内层先于外层，
    /// 下标顺序看起来像源码顺序、实际上反了（嵌套一深就更绕）。
    fn closure_by_param<'a>(mir: &'a Mir, param: &str) -> &'a crate::ir::Closure {
        let mut found = mir
            .closures
            .iter()
            .filter(|closure| closure.params.iter().any(|(_, name, _)| name == param));
        let closure = found
            .next()
            .unwrap_or_else(|| panic!("找不到形参为 {param} 的闭包"));
        assert!(found.next().is_none(), "形参 {param} 出现在多个闭包里，用例不唯一");
        closure
    }

    /// 取函数体里名为 `name` 的那条 `let` 的槽（断言要拿「被捕获的那个槽」）。
    fn decl_slot(mir: &Mir, name: &str) -> SymbolId {
        only_fn(mir)
            .body
            .stmts
            .iter()
            .find_map(|stmt| match stmt {
                Stmt::Decl { slot, name: decl, .. } if decl == name => Some(*slot),
                _ => None,
            })
            .unwrap_or_else(|| panic!("找不到名为 {name} 的声明"))
    }

    #[test]
    fn nested_capture_propagates_to_the_enclosing_lambda() {
        // 0035 D5 / §1.9 F-3：内层捕获的自由变量必须沿 lambda 链**逐层**登记。
        // 只记最内层的话，外层闭包构造时拿不到 base，内层就无从复制它的环境——
        // 0035 的实测报错正是 `Closure { id: ClosureId(1), captured: [], … }`。
        let mir = lower(
            "fn f() -> None {\n let base = 10\n let make = (a) => {\n let inner = (b) => base + a + b\n inner(3) }\n make(1) }",
        );
        let base_slot = decl_slot(&mir, "base");
        let make = closure_by_param(&mir, "a");
        let inner = closure_by_param(&mir, "b");
        let a_slot = make.params[0].0;
        assert_eq!(
            make.captured,
            vec![base_slot],
            "make 必须也记一份 base，否则构造 inner 的环境时取不到它"
        );
        assert!(
            inner.captured.contains(&base_slot) && inner.captured.contains(&a_slot),
            "inner 要捕获 base（f 的局部）与 a（make 的形参），实得 {:?}",
            inner.captured
        );
    }

    #[test]
    fn outer_lambda_does_not_record_its_own_param() {
        // 逐层独立判定：内层捕获的外层形参，对外层自己来说就是「自己的」，
        // 不该进外层的 captured——它生成时就地在自己的帧里。
        let mir = lower(
            "fn f() -> None {\n let make = (a) => {\n let inner = (b) => a + b\n inner(2) }\n make(1) }",
        );
        let make = closure_by_param(&mir, "a");
        let inner = closure_by_param(&mir, "b");
        let a_slot = make.params[0].0;
        assert!(
            make.captured.is_empty(),
            "make 自己的形参不算它的捕获：{:?}",
            make.captured
        );
        assert_eq!(inner.captured, vec![a_slot], "inner 必须捕获 make 的形参 a");
    }

    #[test]
    fn three_level_nesting_records_every_intermediate_lambda() {
        // 判据（0035 D5）的原文形式：一个槽若属于某个外层作用域，它必须出现在
        // 「从该槽所在作用域到使用点之间每一层 lambda」的 captured 里。
        let mir = lower(
            "fn f() -> None {\n let outer = (a) => {\n let mid = (b) => {\n let inner = (c) => a + b + c\n inner(0) }\n mid(1) }\n outer(2) }",
        );
        let outer = closure_by_param(&mir, "a");
        let mid = closure_by_param(&mir, "b");
        let inner = closure_by_param(&mir, "c");
        let a_slot = outer.params[0].0;
        let b_slot = mid.params[0].0;
        assert!(outer.captured.is_empty(), "a 是 outer 的形参：{:?}", outer.captured);
        assert_eq!(mid.captured, vec![a_slot], "mid 必须捕获 a");
        assert!(
            inner.captured.contains(&a_slot) && inner.captured.contains(&b_slot),
            "inner 要同时捕获 a 与 b，实得 {:?}",
            inner.captured
        );
    }

    #[test]
    fn closure_value_and_closure_entry_agree_on_captures() {
        // ir_to_llvm 按 Value::Closure { captured } malloc 环境、逐字段 store，
        // 而 Callee::Closure 走 `Mir::closures[id]`。两份必须是同一份数据。
        let mir = lower(
            "fn f() -> None {\n let base = 10\n let make = (a) => {\n let inner = (x) => x + base\n inner }\n make(1) }",
        );
        let base_slot = decl_slot(&mir, "base");
        let make = closure_by_param(&mir, "a");
        assert_eq!(make.captured, vec![base_slot], "make 要捕获 base");
        let (inner_id, inner_captured) = make
            .body
            .stmts
            .iter()
            .find_map(|stmt| match stmt {
                Stmt::Decl { init: Some(Value::Closure { id, captured, .. }), .. } => {
                    Some((*id, captured.clone()))
                }
                _ => None,
            })
            .expect("make 体里应当有一条构造内层的 Decl");
        let inner = &mir.closures[inner_id.0 as usize];
        assert_eq!(
            inner_captured, inner.captured,
            "同一条闭包在值与闭包表里的 captured 不能有两份"
        );
        assert!(
            inner_captured.contains(&base_slot),
            "内层要捕获 base，实得 {inner_captured:?}"
        );
    }

    #[test]
    fn closure_called_by_name_is_captured_too() {
        // 调用位置也要登记：`Callee::Closure(id)` 只给出「调哪个闭包」，
        // 生成期还得知道「那个闭包值存在环境的哪一格」——否则内层环境里没有它。
        let mir = lower(
            "fn f() -> None {\n let inc = (x) => x + 1\n let make = (a) => {\n let g = (y) => inc(y) + a\n g }\n make(1) }",
        );
        let inc_slot = decl_slot(&mir, "inc");
        let g = closure_by_param(&mir, "y");
        assert!(
            g.captured.contains(&inc_slot),
            "g 按名调用 inc，必须把 inc 的槽登记成捕获，实得 {:?}",
            g.captured
        );
    }

    #[test]
    fn calling_a_plain_function_does_not_create_a_capture() {
        // 普通函数名根本不在作用域里，不该因为一次函数调用就凭空多出捕获。
        let mir = lower(
            "fn add(a: Integer, b: Integer) -> Integer => a + b\nfn f() -> None {\n let make = (a) => {\n let g = (y) => add(y, a)\n g }\n make(1) }",
        );
        let g = closure_by_param(&mir, "y");
        let a_slot = closure_by_param(&mir, "a").params[0].0;
        assert_eq!(
            g.captured,
            vec![a_slot],
            "只该捕获 a（外层 lambda 的形参），不该捕获函数名 add"
        );
    }

    #[test]
    fn repeated_capture_is_recorded_once_per_layer() {
        // 同一个槽在一次 lambda 里用几次都只登记一次（captured 是集合语义）。
        let mir = lower("fn f() -> None {\n let base = 10\n let g = (x) => base + base + x + base\n g(1) }");
        let base_slot = decl_slot(&mir, "base");
        assert_eq!(mir.closures[0].captured, vec![base_slot]);
    }

    #[test]
    fn if_expr_becomes_value_if() {
        let mir = lower("fn f() { let v = if true then 1 else 2 }");
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Decl { init: Some(Value::If { then_value, else_value, .. }), .. } => {
                assert_eq!(**then_value, Value::Literal(Literal::Int(1)));
                assert_eq!(**else_value, Value::Literal(Literal::Int(2)));
            }
            other => panic!("期望 Value::If，得到 {other:?}"),
        }
    }

    #[test]
    fn switch_expr_becomes_value_match() {
        let mir = lower(
            "fn f(n: Integer) -> Text {\n switch n {\n     0 => \"zero\"\n     _ => \"other\"\n }\n }",
        );
        // `switch` 出现在**语句位**时落成 Stmt::Switch（分支体仍是值，见下面的 MatchBody 断言）；
        // Value::Match 只在表达式位（`let v = switch …`）出现。两者共用同一套分支结构。
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Switch { arms, .. } => {
                assert_eq!(arms.len(), 2);
                // 字面量模式落 `Literal`（原文记在 text 里），通配是 Wildcard。
                assert_eq!(arms[0].pattern, crate::ir::Pattern::Literal("0".to_string()));
                assert_eq!(arms[1].pattern, crate::ir::Pattern::Wildcard);
                assert!(matches!(arms[0].body, crate::ir::MatchBody::Value(_)));
            }
            other => panic!("期望 Stmt::Switch，得到 {other:?}"),
        }
    }

    #[test]
    fn switch_in_expression_position_becomes_value_match() {
        let mir = lower(
            "fn f(n: Integer) -> Text {\n let v = switch n {\n     0 => \"zero\"\n     _ => \"other\"\n }\n v\n }",
        );
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Decl { init: Some(Value::Match { arms, .. }), .. } => {
                assert_eq!(arms.len(), 2);
            }
            other => panic!("期望 Value::Match，得到 {other:?}"),
        }
    }

    #[test]
    fn if_expr_without_else_is_an_error() {
        let error = lower_source("fn f() { let v = if true then 1 }").unwrap_err();
        assert!(error.message.contains("else") || error.message.contains("语法"), "{error}");
    }

    /// 表达式 if（`if c then a else b`）写在**函数尾位置**：MIR 里必须既有 else 分支、
    /// 也有块尾值。
    ///
    /// 回归背景（2026-11-28，`examples/bench/light/01-fib.henosis`）：`lower_if` 原先只挑
    /// Block 子节点当分支，表达式 if 的两个分支于是被降成语句——else **整段丢掉**、then 的
    /// 值降成一句 `Stmt::Expr`，函数体尾值为空。两个后端都忠实照 MIR 办事，各补一句默认
    /// `return 0`：合法、可编译、不报错，静默错值（解释器 55，C 0，LLVM 0）。
    #[test]
    fn expression_if_at_function_tail_keeps_both_branches() {
        let mir = lower("fn f(n: Integer) -> Integer {\n    if n < 2 then n else n * 2\n}");
        let body = &only_fn(&mir).body;
        assert!(body.tail.is_none(), "语句 if 不填函数体的尾值");
        let Stmt::If { then_block, else_block, .. } = &body.stmts[0] else {
            panic!("期望 Stmt::If，得到 {:?}", body.stmts[0]);
        };
        assert!(
            then_block.stmts.is_empty(),
            "then 分支是值，不该落成语句：{:?}",
            then_block
        );
        assert!(
            matches!(then_block.tail, Some(Value::Load(_))),
            "then 分支的值必须留在块尾：{:?}",
            then_block
        );
        let else_block = else_block.as_ref().expect("表达式 if 的 else 分支被整段丢掉了");
        assert!(
            matches!(else_block.tail, Some(Value::Binary { .. })),
            "else 分支的值必须留在块尾：{:?}",
            else_block
        );
    }

    /// 分支是**赋值**时也是值（`Value::Assign`）：赋值是表达式，值是赋进去的值。
    ///
    /// 这条以前钉的是**反面**（赋值当语句、块尾为空）——那正是 `01-unite` 的 `find`
    /// 在非根结点静默返回 0 的成因。`Value::Assign` 落地后判据翻正：赋值既执行、
    /// 也留下值，函数体末尾的 `v` 才能读到写回的结果。
    #[test]
    fn expression_if_with_assignment_branches_keeps_them_as_values() {
        let mir = lower(
            "fn f(c: Boolean) -> Integer {\n    var v = 0\n    if c then v = 1 else v = 2\n    v\n}",
        );
        let body = &only_fn(&mir).body;
        let Stmt::If { then_block, else_block, .. } = &body.stmts[1] else {
            panic!("期望 Stmt::If，得到 {:?}", body.stmts[1]);
        };
        for (label, block) in [("then", then_block), ("else", else_block.as_ref().expect("else 丢了"))] {
            assert!(
                block.stmts.is_empty(),
                "{label} 分支是值，不该落成语句：{block:?}"
            );
            assert!(
                matches!(block.tail, Some(Value::Assign { .. })),
                "{label} 分支的赋值必须留在块尾（Value::Assign）：{block:?}"
            );
        }
    }


    /// 回归（task-140）：**块形态的值位置 switch 分支**必须把块尾 Stmt::Expr
    /// 提升成分支值。
    ///
    /// 缺陷背景：lower_block 只把「块尾是裸表达式」当 tail，而解析器把语句位置的
    /// 表达式归成 ExprStmt。lower_value 的 Block 分支自己做过一次提升，
    /// 块形态的 switch 分支却漏了，于是同一份 MIR 两个后端两种结局：
    ///
    /// - C：value_ctype_opt 从块尾值取类型时也走提升，照常输出；
    /// - LLVM：报「值位置 switch 分支 0 没有值（块尾为空；分支里必须给出值）」。
    ///
    /// 提升现在收敛到 lower_block_with_tail 一份，值位置的块与这里都走它。
    #[test]
    fn value_switch_block_arm_keeps_its_tail_as_the_arm_value() {
        let mir = lower(
            "fn f(n: Integer) -> Integer {\n    let v = switch n {\n        1 => {\n            print(\"hi\")\n            5\n        }\n        _ => 7\n    }\n    v\n}",
        );
        let body = &only_fn(&mir).body;
        // 函数体里第一条是声明，初值就是那个 Match。
        let Some(Stmt::Decl { init: Some(Value::Match { arms, .. }), .. }) = body.stmts.first() else {
            panic!("期望 Decl(Match)，得到 {:?}", body.stmts.first());
        };
        let crate::ir::MatchBody::Block(block) = &arms[0].body else {
            panic!("分支体应当是块，得到 {:?}", arms[0].body);
        };
        assert_eq!(block.stmts.len(), 1, "块尾表达式不该留在语句里：{block:?}");
        assert!(
            block.tail.is_some(),
            "块形态的分支缺块尾值——LLVM 会报「分支 0 没有值」：{block:?}"
        );
    }

    /// 与上一条同源：块尾值是**空列表**时同样要提升（task-140 的 panic 形态）。
    #[test]
    fn value_switch_block_arm_tail_empty_list_is_the_arm_value() {
        // 顶层 `let` 不会进 MIR 的函数体，包一层函数才是函数体内的声明。
        let mir = lower(
            "fn f() -> List<Integer> {\n    let v = switch 1 {\n        1 => {\n            print(\"hi\")\n            []\n        }\n        _ => [2]\n    }\n    v\n}",
        );
        let Some(Stmt::Decl { init: Some(Value::Match { arms, .. }), .. }) =
            only_fn(&mir).body.stmts.first()
        else {
            panic!("期望 Decl(Match)");
        };
        let crate::ir::MatchBody::Block(block) = &arms[0].body else {
            panic!("分支体应当是块");
        };
        assert!(block.tail.is_some(), "块尾的空列表没被提升：{block:?}");
    }

    /// **不能改坏**：语句位置的 switch 分支仍然没有尾值（它不是值位置）。
    ///
    /// 收窄改动范围的判据就在这里——lower_block 本身不动，只有值位置那条
    /// 路径做提升；语句位置的分支照旧落成语句。
    #[test]
    fn statement_switch_block_arm_has_no_tail() {
        let mir = lower(
            "fn f(n: Integer) {\n    switch n {\n        1 => {\n            print(\"hi\")\n            5\n        }\n        _ => print(\"x\")\n    }\n}",
        );
        let body = &only_fn(&mir).body;
        let Stmt::Switch { arms, .. } = &body.stmts[0] else {
            panic!("期望 Stmt::Switch，得到 {:?}", body.stmts[0]);
        };
        let crate::ir::MatchBody::Block(block) = &arms[0].body else {
            panic!("分支体应当是块");
        };
        assert!(block.tail.is_none(), "语句位置的分支不该有值：{block:?}");
    }
    /// `else if` 下降成**嵌在 else_block 里的 Stmt::If**（AST 第三子是 If 节点，
    /// `lower_branch` 走「分支体是嵌套语句」那一支）。
    ///
    /// 两个后端都只读 MIR，所以这条形状一变它们才可能受影响；AST 那一层怎么排不关它们的事。
    #[test]
    fn else_if_chain_lowers_to_nested_if_in_else_block() {
        let mir = lower(
            "fn f(a: Integer, b: Integer) -> Integer {
    if a == 1 { 10 } else if b == 1 { 20 } else { 40 }
}",
        );
        let body = &only_fn(&mir).body;
        let Stmt::If { then_block, else_block, .. } = &body.stmts[0] else {
            panic!("期望 Stmt::If，得到 {:?}", body.stmts[0]);
        };
        assert!(!then_block.stmts.is_empty(), "then 是块语句：{then_block:?}");
        let else_block = else_block.as_ref().expect("else 分支丢了");
        // 第三子是 If → 整支落成 else_block 里的一条 Stmt::If（不是块尾值）。
        assert_eq!(else_block.stmts.len(), 1, "else-if 应当是一条语句：{else_block:?}");
        assert!(else_block.tail.is_none(), "语句分支不该有尾值：{else_block:?}");
        let Stmt::If { else_block: inner_else, .. } = &else_block.stmts[0] else {
            panic!("期望 else 里是 Stmt::If，得到 {:?}", else_block.stmts[0]);
        };
        let inner_else = inner_else.as_ref().expect("最末的 else 块丢了");
        assert_eq!(inner_else.tail, None);
        assert_eq!(inner_else.stmts.len(), 1, "最末 else 是一条表达式语句：{inner_else:?}");
    }

    #[test]
    fn record_fields_become_type_layout() {
        let mir = lower("record P {\n x: Integer\n y: Integer\n }");
        assert_eq!(mir.types.len(), 1);
        let layout = &mir.types[0];
        assert_eq!(layout.name, "P");
        assert!(!layout.is_class, "record 不是 class");
        assert_eq!(layout.fields.len(), 2);
        assert_eq!(layout.fields[0].name, "x");
        assert!(!layout.fields[0].mutable, "无 let/var 的字段默认不可变");
    }

    #[test]
    fn class_var_field_is_mutable() {
        let mir = lower("class C(let n: Integer) {\n var count: Integer\n }");
        let layout = &mir.types[0];
        assert!(layout.is_class);
        // 两个字段：头部构造字段 `n` + body 里的 `var count`。
        // 头部字段原先完全没进 fields（AST 里没有对应子节点、text 又只有类名），
        // 这条断言现在同时钉住「头部字段确实被解析出来了」。
        assert_eq!(layout.fields.len(), 2);
        assert_eq!(layout.fields[0].name, "n");
        assert!(!layout.fields[0].mutable, "let 构造字段不可变");
        assert_eq!(layout.fields[1].name, "count");
        assert!(layout.fields[1].mutable, "var 字段必须可变");
    }

    #[test]
    fn record_implements_is_recorded() {
        let mir = lower("record Circle implements Shape {\n r: Number\n }");
        let layout = &mir.types[0];
        assert_eq!(layout.interfaces, vec!["Shape".to_string()]);
    }

    #[test]
    fn top_level_decl_becomes_global() {
        let mir = lower("let top = 42");
        assert_eq!(mir.globals.len(), 1);
        assert_eq!(mir.globals[0].name, "top");
        assert!(!mir.globals[0].mutable);
    }

    #[test]
    fn top_level_statements_become_script_entry() {
        let mir = lower("print(1)");
        assert!(mir.entry.is_some(), "顶层语句应当产生入口");
        let index = mir.entry.unwrap();
        assert_eq!(mir.functions[index].name, "$script");
        assert_eq!(mir.functions[index].body.stmts.len(), 1);
    }


    #[test]
    fn comptime_block_value_is_not_lost_by_pop() {
        // 回归：`if let Some(Stmt::Expr(v)) = stmts.pop()` 会先 pop 再匹配，
        // 不匹配时那条语句就被丢弃——comptime 块的末位语句曾因此消失，尾值取不到。
        let mir = lower("var runs = 0\nlet v = comptime { runs = runs + 1 }");
        let stmts = &only_fn(&mir).body.stmts;
        let last = stmts.last().expect("应当有顶层赋值");
        let _ = last;
        // 顶层是 $script：它的 body 里应当有 runs 的赋值与 v 的赋值。
        let script = mir
            .entry
            .map(|index| &mir.functions[index])
            .expect("顶层语句应当产生 $script");
        let has_comptime = script.body.stmts.iter().any(|stmt| {
            matches!(stmt, Stmt::Assign { value: Value::Comptime { .. }, .. })
        });
        assert!(has_comptime, "comptime 表达式应当作为赋值右值保留：{:?}", script.body.stmts);
    }

    /// 从值里取那个 comptime 的 `cache_id`。
    ///
    /// 两种形态都要认：
    ///
    /// - `let a = comptime { … }`：初值直接就是 `Value::Comptime`；
    /// - `let a = $$m()$$`：宏调用展开成**宏体块**，而块作为值下降成
    ///   `Value::Sequence { prelude, value }`（`lower_value` 的 `NodeKind::Block` 分支），
    ///   comptime 在 `value` 里——多一层壳，不能漏。
    fn comptime_id_of(value: &Value) -> Option<u32> {
        match value {
            Value::Comptime { cache_id, .. } => Some(*cache_id),
            // `inner` 是 `&Box<Value>`；写 `&**inner` 是显式的「Box 解引用再借用」，
            // 不依赖自动解引用，也不碰 `as_ref` 的重载歧义。
            Value::Sequence { value: inner, .. } => comptime_id_of(&**inner),
            _ => None,
        }
    }

    /// 入口里顶层声明（`let` / `var`）的初值——它们的初值都落在 `$script` 的
    /// 一条 `Stmt::Assign` 上（`lower_module` 把顶层全局统一成「登记 + 赋值」）。
    fn script_assign_values<'m>(mir: &'m Mir) -> Vec<&'m Value> {
        let script = &mir.functions[mir.entry.expect("应当有入口")];
        // `let a = …` 是**顶层全局**：初值落在入口的一条 `Stmt::Assign` 上。
        script
            .body
            .stmts
            .iter()
            .filter_map(|stmt| match stmt {
                Stmt::Assign { value, .. } => Some(value),
                _ => None,
            })
            .collect()
    }

    /// ADR 0036 §D1：**宏展开复制出的多个副本视为同一个 comptime 节点**，共享一个 `cache_id`。
    ///
    /// 缺陷原貌：按「遇到顺序」编号（`comptime_seq += 1`），同一个宏被调用两次就得到
    /// `hi_ctdone_1` / `hi_ctdone_2` 两对槽，同一个 comptime 节点被求值两次——
    /// 解释器印 `1 / 1 / 1`，C 与 LLVM 印 `1 / 2 / 2`（2026-12-04 实测）。
    #[test]
    fn macro_comptime_copies_share_one_cache_id() {
        let mir = lower(
            "var n = 0\nmacro m() {\n    comptime { n = n + 1; n }\n}\nlet a = $$m()$$\nlet b = $$m()$$\nprint(a)\nprint(b)\nprint(n)\n",
        );
        let ids: Vec<u32> = script_assign_values(&mir)
            .into_iter()
            .filter_map(|value| comptime_id_of(value))
            .collect();
        assert_eq!(ids.len(), 2, "两处宏调用各展开出一个 comptime：{ids:?}");
        assert_eq!(
            ids[0], ids[1],
            "宏展开的副本必须共享同一个 cache_id（D1）：{ids:?}"
        );
    }

    /// ADR 0036 §D1 的后半句：**两处源码书写即使文本相同也不共享**。
    ///
    /// 与上一条互为反面判据：只钉「宏副本共享」会把「按文本去重」也放过，
    /// 那样这两处会被错误合并成一个槽（解释器印 `1 / 2 / 2`，不是 `1 / 1 / 1`）。
    #[test]
    fn comptime_written_twice_gets_two_cache_ids() {
        let mir = lower(
            "var n = 0\nlet a = comptime { n = n + 1; n }\nlet b = comptime { n = n + 1; n }\nprint(a)\nprint(b)\nprint(n)\n",
        );
        let ids: Vec<u32> = script_assign_values(&mir)
            .into_iter()
            .filter_map(|value| comptime_id_of(value))
            .collect();
        assert_eq!(ids.len(), 2, "两处书写各是一个 comptime 节点：{ids:?}");
        assert_ne!(
            ids[0], ids[1],
            "两处源码书写的 comptime 不能共享 cache_id（D1）：{ids:?}"
        );
    }

    #[test]
    fn names_used_in_functions_sees_call_arguments() {
        // 回归：调用实参也包在 `NodeKind::Param` 里（parser.rs 的 `f(x)` 实参包装）。
        // 统计若整棵 Param 子树跳过，`print(g)` 的 g 就漏掉 —— 两个直译后端因此
        // 不知道要把它提升成模块级变量（C: use of undeclared identifier / LLVM: 未知变量）。
        let root = crate::parser::parse("var g = 7\nfn show() -> Integer { print(g) }\nshow()\n").root;
        let names = names_used_in_functions(&root);
        assert!(names.contains("g"), "实参里的 g 应当算「函数体引用到的名字」：{names:?}");
        // 类型名不是引用：类型名在 Type 节点里，整棵跳过。
        //
        // 形参名**不会**出现在结果里：体里的 `seed` 解析到的是形参槽，不是顶层变量，
        // 按单元排除（见 `collect_names_in_unit`）。
        let root = crate::parser::parse("fn f(seed: Integer) -> Integer { seed + 1 }\nprint(f(1))\n").root;
        let names = names_used_in_functions(&root);
        assert!(!names.contains("Integer"), "类型名不算引用：{names:?}");
    }

    // ---- 形参名按**函数单元**精确排除（59-list-widen 的 `xs` 即此类）----
    //
    // 形参列表就在 `NodeKind::Param` 上，能枚举；块内局部量不能（需要作用域分析，
    // 保守面保留）。四条硬性：只收紧、不漏记、每个单元各自减、lambda 同理。

    /// 硬性 2：形参 `xs` 不是对顶层 `var xs` 的引用——AST 名字扫描必须不记。
    /// MIR 按槽同样不记（`globals_reference_parity` 要求两侧严格相等）。
    #[test]
    fn formal_parameter_is_not_a_reference_to_top_level_variable() {
        let src = "var xs: List<Number> = [1, 2]\nfn g(xs: List<Number>) -> Integer => xs.length\nprint(g(xs))\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(
            !names.contains("xs"),
            "形参名 xs 被当成了顶层变量引用：{names:?}"
        );
        let mir = lower(src);
        assert!(!flag_of(&mir, "xs"), "MIR 也没记 xs，AST 侧必须一致");
    }

    /// 硬性 1：**每个函数各自减自己的形参名**——`usesGlobal` 里的 `n` 是顶层变量，
    /// 必须仍然记。若把全文件的形参名汇总起来统一减，这里就会漏记，
    /// 生成出 `use of undeclared identifier`（多记是假问题，漏记是真 bug）。
    #[test]
    fn parameter_shadowing_is_per_function() {
        let src = "var n = 7\nfn usesGlobal() -> Integer => n\nfn shadow(n: Integer) -> Integer => n\nprint(usesGlobal() + shadow(1))\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(
            names.contains("n"),
            "usesGlobal 里的 n 是顶层变量引用，漏记会让它不被提升：{names:?}"
        );
        let mir = lower(src);
        assert!(flag_of(&mir, "n"), "MIR 侧同样必须记 n");
    }

    /// 硬性 3：函数体里真的引用了顶层变量（没有同名形参）→ 照旧记。
    #[test]
    fn top_level_variable_referenced_from_body_is_recorded() {
        let src = "var total = 42\nfn read() -> Integer => total + 1\nprint(read())\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(names.contains("total"), "函数体里的顶层变量引用不能丢：{names:?}");
        let mir = lower(src);
        assert!(flag_of(&mir, "total"));
    }

    /// 类里有多个方法：形参只遮住**自己那个方法体**。
    /// `byParam` 的形参 `xs` 不该记，`byGlobal` 里真的读顶层 `xs` 必须记。
    #[test]
    fn parameter_shadowing_is_per_method() {
        let src = "var xs = 7\nclass Box(let n: Integer) {\n fn byParam(xs: Integer) -> Integer => xs\n fn byGlobal() -> Integer => xs\n}\nprint(1)\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(
            names.contains("xs"),
            "byGlobal 里的 xs 是顶层变量引用，不能被 byParam 的形参连带减掉：{names:?}"
        );
        let mir = lower(src);
        assert!(flag_of(&mir, "xs"), "MIR 侧记了 xs（byGlobal），AST 侧必须一致");
    }

    /// lambda 同理：只有形参的 lambda 不记；另一个引用顶层变量的 lambda 必须记。
    #[test]
    fn lambda_parameter_shadowing_is_per_lambda() {
        let root = crate::parser::parse("var w = 3\nlet f = (w: Integer) => w + 1\nprint(f(1))\n").root;
        let names = names_used_in_functions(&root);
        assert!(!names.contains("w"), "lambda 形参名不是顶层变量引用：{names:?}");
        let mir = lower("var w = 3\nlet f = (w: Integer) => w + 1\nprint(f(1))\n");
        assert!(!flag_of(&mir, "w"));

        let src = "var v = 3\nlet shadowed = (v: Integer) => v + 1\nlet real = () => v\nprint(shadowed(1) + real())\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(names.contains("v"), "real 这个 lambda 读的是顶层 v：{names:?}");
        let mir = lower(src);
        assert!(flag_of(&mir, "v"));
    }

    // ---- 绑定位置不是引用：`switch` 载荷 / `for` 绑定 / `let` 解构 ----
    //
    // `NodeKind::Pattern` 的三处构造全是**绑定位置**：
    // - `let (a, b) = …`（parser.rs 的 parse_decl）：Pattern 在 Decl 的 children 里，
    //   初值是它的**兄弟**节点；
    // - `for i, x in xs`（parse_for 子句）：Pattern 在 ForClause 里，迭代源与
    //   `with N parts` 的计数也是兄弟节点；
    // - `Ok(v) => …`（parse_switch_body）：Pattern 是 Binary.children[0]，
    //   分支体是 children[1]。
    //
    // MIR 侧这些名字由 `lower_pattern` / `lower_for` 的 `declare` 建成局部槽，
    // 从不记 `referenced_by_function`；AST 侧必须同一口径，否则会多出一条全局声明。
    // 保守多记曾经掩盖过这个洞（多记只多一条声明），但 `globals_reference_parity`
    // 要求两侧**严格相等**，所以这不是可容忍的噪声。

    /// `switch` 的载荷绑定不是对同名顶层变量的引用（含**分支体里**用到它的情形）。
    #[test]
    fn switch_payload_binding_is_not_a_top_level_reference() {
        // 分支体里的 `v` 也是同一个载荷槽——它同样是 Pattern 的兄弟节点，
        // 只跳过 Pattern 子树是不够的，还要让绑定名遮住自己那一支的分支体。
        let src = "var v = 100\nfn f(s: Text) -> Integer {\n switch Integer.parse(s) {\n  Ok(v) => v\n  Err(e) => 0\n }\n}\nprint(f(\"1\"))\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(!names.contains("v"), "switch 载荷绑定 v 被当成了顶层变量引用：{names:?}");
        let mir = lower(src);
        assert!(!flag_of(&mir, "v"), "MIR 也不记 v（它解析到载荷槽）");
    }

    /// `for` 的绑定名不是引用；**迭代源**里的同名名字仍然是。
    #[test]
    fn for_binding_is_not_a_top_level_reference_but_the_iterable_is() {
        // 循环体里的 `i` 解析到绑定槽；迭代表达式 `xs` 在绑定之前求值，是真引用。
        let src = "var i = 9\nvar xs = [1, 2]\nfn h() -> Integer {\n var t = 0\n for i, x in xs {\n  t = t + i + x\n }\n t\n}\nprint(h())\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(!names.contains("i"), "for 绑定名 i 被当成了顶层变量引用：{names:?}");
        assert!(names.contains("xs"), "迭代源 xs 是真引用，不能漏记：{names:?}");
        let mir = lower(src);
        assert!(!flag_of(&mir, "i"), "MIR 也不记 for 绑定名");
        assert!(flag_of(&mir, "xs"), "MIR 记了迭代源 xs");
    }

    /// 绑定名与顶层变量同名时，**语义上不串到顶层**：三路都必须给出 2 而不是 8。
    #[test]
    fn switch_binding_shadowing_a_global_keeps_its_own_value() {
        // 这是本组最关键的判据：如果绑定名被解析成顶层变量，`n + 1` 会读到 7 得 8。
        let src = "var n = 7\nfn f() -> Integer {\n switch Integer.parse(\"1\") {\n  Ok(n) => n + 1\n  Err(e) => 0\n }\n}\nprint(f())\n";
        let mir = lower(src);
        assert!(!flag_of(&mir, "n"));
        // 解释器是语义基准：走的是与两个后端相同的 AST，但按作用域逐层查找绑定。
        let out = crate::eval::run(src).expect("解释器应当能跑").trim().to_string();
        assert_eq!(out, "2", "载荷绑定应当遮蔽顶层 n（7），得到自己的 1 + 1");
    }

    /// `let` 解构里的名字是绑定，不是引用。
    ///
    /// 只钉「模式自身不被当成引用」这一条：体里再用 `a + b` 属于**块内局部量**，
    /// 那一层按设计仍然保守收（见 [`names_used_in_functions`] 的「仍保守」一段），
    /// 所以这里让块尾是 `0`，把两者分开。
    #[test]
    fn let_destructuring_binding_is_not_a_top_level_reference() {
        let src = "var a = 5\nvar b = 5\nfn g() -> Integer {\n let (a, b) = (1, 2)\n 0\n}\nprint(g())\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(!names.contains("a"), "let 解构绑定 a 被当成了顶层变量引用：{names:?}");
        assert!(!names.contains("b"), "let 解构绑定 b 被当成了顶层变量引用：{names:?}");
    }

    /// 绑定之外仍然要收：switch 的被匹配值、其他分支体里的真引用都不能漏。
    #[test]
    fn switch_and_for_still_collect_real_references_outside_bindings() {
        // `Err(e) => v` 里的 v 是真引用（那一支没有绑定 v）；`Integer.parse` 的
        // 被匹配值 `s` 是形参、不记。
        let src = "var v = 7\nfn f(s: Text) -> Integer {\n switch Integer.parse(s) {\n  Ok(e) => 0\n  Err(e) => v\n }\n}\nprint(f(\"1\"))\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(names.contains("v"), "Err 分支体里的 v 是真引用，不能漏记：{names:?}");
        let mir = lower(src);
        assert!(flag_of(&mir, "v"), "MIR 同样记这一处");
        // 没有绑定的分支（`.name` 常量模式）也不该把名字算成绑定。
        let src = "var v = 7\nfn f() -> Integer {\n switch 1 {\n  0 => 0\n  _ => v\n }\n}\nprint(f())\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(names.contains("v"), "通配分支体里的 v 是真引用：{names:?}");
        let mir = lower(src);
        assert!(flag_of(&mir, "v"));
    }

    /// 函数单元里嵌套的 lambda 读到的是**外层形参槽**（闭包按槽捕获），
    /// 不是顶层变量：MIR 解析到形参槽、不记，AST 侧也要跟着排除。
    #[test]
    fn nested_lambda_sees_enclosing_parameter_as_local() {
        let src = "var n = 0\nfn f(n: Integer) -> Integer {\n let g = () => n\n g()\n}\nprint(f(1))\n";
        let root = crate::parser::parse(src).root;
        let names = names_used_in_functions(&root);
        assert!(!names.contains("n"), "内层 lambda 读到的是外层形参 n：{names:?}");
        let mir = lower(src);
        assert!(!flag_of(&mir, "n"));
    }

    #[test]
    fn float_literal_keeps_its_source_text() {
        // 块体里 `1.5` 是 ExprStmt（语句），不是块尾表达式——AST 就是这么给的。
        let mir = lower("fn f() -> Number { 1.5 }");
        let stmt = &only_fn(&mir).body.stmts[0];
        match stmt {
            Stmt::Expr(Value::Literal(Literal::Float(text))) => assert_eq!(text, "1.5"),
            other => panic!("期望浮点字面量，得到 {other:?}"),
        }
    }

    // ---- Decimal 与 Number 同一语义（0004「类型」的简写表）----
    //
    // 不映射时 `Decimal` 落到 `Ty::Named`，下游按整数取字段：`record P { w: Decimal }`
    // 的 `1.5` 会静默变成 `1`。这是**错值**不是报错，所以必须有单测钉住。

    #[test]
    fn decimal_record_field_annotation_is_number() {
        let mir = lower("record P {\n w: Decimal\n }");
        assert_eq!(
            mir.types[0].fields[0].ty,
            Ty::Num,
            "Decimal 应与 Number 同降成 Ty::Num"
        );
    }

    #[test]
    fn decimal_class_header_field_annotation_is_number() {
        // 类头构造字段只有源码文本（AST 里没有对应子节点），走 `ty_of_text`；
        // 与记录字段的 `ty_of_annotation` 必须同一判据。
        let mir = lower("class C(let w: Decimal) {\n }");
        assert_eq!(
            mir.types[0].fields[0].ty,
            Ty::Num,
            "类头字段与记录字段同一判据"
        );
    }

    // ---- 类头字段与记录字段的**类型判据必须同一份**（静默错值族）----
    //
    // 缺陷现场：`class Box(let label: Text)` 的 `label` 是 `Text` 还是 `String`
    // 决定后端能不能编过。以前 `ty_of_name` 的手写表里只有 `String`，
    // `Text` 落到 `Ty::Named("Text")` → 下游按未知具名类型当整数 →
    // 字段是 `hi_int` 而构造塞的是 `const char*`。

    #[test]
    fn class_header_field_text_is_text() {
        let mir = lower("class Box(let label: Text) {\n }");
        assert_eq!(mir.types[0].fields[0].ty, Ty::Text, "类头字段的 Text 不能落成具名类型");
    }

    #[test]
    fn class_header_field_identical_to_record_field() {
        // 同一段类型文本，类头字段与记录字段必须得到同一个 `Ty`。
        for (text, expected) in [
            ("Text", Ty::Text),
            ("Integer", Ty::Int),
            ("Number", Ty::Num),
            ("Boolean", Ty::Bool),
            ("List<Integer>", Ty::List(Box::new(Ty::Int))),
            ("Text?", Ty::Nullable(Box::new(Ty::Text))),
        ] {
            let class = lower(&format!("class C(let f: {text}) {{\n }}"));
            let record = lower(&format!("record R {{ f: {text} }}"));
            assert_eq!(class.types[0].fields[0].ty, expected, "类头字段 {text}");
            assert_eq!(
                class.types[0].fields[0].ty, record.types[0].fields[0].ty,
                "{text} 在类头与记录上必须同一判据"
            );
        }
    }

    #[test]
    fn class_header_field_with_generic_comma_stays_one_field() {
        // `Map<Text, Integer>` 的逗号不是字段分隔符。
        let mir = lower("class C(let m: Map<Text, Integer>, let n: Integer) {\n }");
        assert_eq!(mir.types[0].fields.len(), 2, "泛型里的逗号不该切出第三个字段");
        assert_eq!(
            mir.types[0].fields[0].ty,
            Ty::Map(Box::new(Ty::Text), Box::new(Ty::Int)),
            "Map 的类型参数必须完整解析"
        );
    }

    // ---- 原始字符串的首尾空格 ----

    #[test]
    fn raw_string_literal_keeps_surrounding_spaces() {
        // `unquote` 曾在判 `\u{1}` 标记之前就 `trim()`，尾部空格被吃掉：
        // 解释器输出 `[  x  ]`，C 输出 `[  x]`——静默错值。
        let mir = lower("fn f() -> Text { r#\"  x  \"# }");
        // 块体里的表达式是 ExprStmt（语句），不是块尾表达式（与上面浮点字面量同一形态）。
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Expr(Value::Literal(Literal::Text(text))) => {
                assert_eq!(text, "  x  ", "原始字符串「里面有什么就是什么」，首尾空格不能被 trim");
            }
            other => panic!("期望 Text 字面量，得到 {other:?}"),
        }
    }

    #[test]
    fn raw_string_for_json_position_stays_seven_chars() {
        // `Json.parse(r#"{\"id\": \"#)` 的错误位置 = 内容长度。被 trim 吃掉尾部空格时
        // 长度从 7 变 6，原生后端报的位置就比解释器少 1——症状看起来在 JSON，根因在 unquote。
        let mir = lower("fn f() -> Text { r#\"{\"id\": \"# }");
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Expr(Value::Literal(Literal::Text(text))) => {
                assert_eq!(text.len(), 7, "内容必须一个字符都不少：{text:?}");
            }
            other => panic!("期望 Text 字面量，得到 {other:?}"),
        }
    }

    #[test]
    fn plain_string_literal_keeps_interior_spaces() {
        // 普通字符串的 trim 只针对定界符外围，内容里的空格一个都不能少。
        let mir = lower("fn f() -> Text { \"  x  \" }");
        match &only_fn(&mir).body.stmts[0] {
            Stmt::Expr(Value::Literal(Literal::Text(text))) => assert_eq!(text, "  x  "),
            other => panic!("期望 Text 字面量，得到 {other:?}"),
        }
    }

    // ---- slot_types：声明注解是事实，初值形态不能盖掉它 ----
    //
    // 这一组钉住 `fill_slot_types` 的**顺序**：先登记 `Decl.ty` 里的 Map / List
    // 元素类型，再用初值形态补空。反过来的话，Map 的 V 会被 `literal_init_ty`
    // 硬编码的 `Int` 盖掉（下游只能回到 AST 的 `Decl.ty` 重建 V）。

    fn map_slot_type_expect(src: &str, key: Ty, value: Ty) {
        let mir = lower(src);
        let slot = decl_slot(&mir, "a");
        assert_eq!(
            mir.slot_type(slot),
            Some(&Ty::Map(Box::new(key), Box::new(value))),
            "注解里的 Map 元素类型必须留在 slot_types：{src}"
        );
    }

    #[test]
    fn map_slot_type_keeps_declared_boolean_value() {
        map_slot_type_expect(
            "fn f() { let a: Map<Text, Boolean> = { \"y\": true } }",
            Ty::Text,
            Ty::Bool,
        );
    }

    #[test]
    fn map_slot_type_keeps_declared_number_value() {
        map_slot_type_expect(
            "fn f() { let a: Map<Text, Number> = { \"y\": 1.5 } }",
            Ty::Text,
            Ty::Num,
        );
    }

    #[test]
    fn map_slot_type_keeps_declared_text_value() {
        map_slot_type_expect(
            "fn f() { let a: Map<Text, Text> = { \"y\": \"z\" } }",
            Ty::Text,
            Ty::Text,
        );
    }

    #[test]
    fn list_slot_type_keeps_declared_element_type() {
        let mir = lower("fn f() { let a: List<Text> = [\"x\", \"y\"] }");
        let slot = decl_slot(&mir, "a");
        assert_eq!(
            mir.slot_type(slot),
            Some(&Ty::List(Box::new(Ty::Text))),
            "List 的元素类型必须来自注解"
        );
    }

    #[test]
    fn empty_list_slot_type_still_keeps_declared_element_type() {
        // 空列表没有元素可看，`literal_init_ty` 只会兜底 `List<Int>`——
        // 元素类型必须完全来自注解，否则 `let xs: List<Text> = []` 会被当成整数列表。
        let mir = lower("fn f() { let a: List<Text> = [] }");
        let slot = decl_slot(&mir, "a");
        assert_eq!(
            mir.slot_type(slot),
            Some(&Ty::List(Box::new(Ty::Text))),
            "空列表的元素类型也必须来自注解"
        );
    }

    #[test]
    fn later_map_assignment_does_not_undo_declared_value_type() {
        // 声明之后的赋值也是按初值形态登记类型的——它同样不能反过来盖掉注解。
        let mir = lower(
            "fn f() {\n var a: Map<Text, Boolean> = { \"y\": true }\n a = { \"n\": false }\n }",
        );
        let slot = decl_slot(&mir, "a");
        assert_eq!(
            mir.slot_type(slot),
            Some(&Ty::Map(Box::new(Ty::Text), Box::new(Ty::Bool))),
            "后续赋值不该把注解定的 V 改回 Int"
        );
    }

    #[test]
    fn top_level_map_keeps_declared_value_type() {
        // 顶层 `let` 被提升成 GlobalVar：Decl 不在任何函数体里（入口里只有一条
        // 赋值），注解只在 GlobalVar.ty 里。只扫函数体的版本会在这里退化成
        // Map(Text, Int)。
        let mir = lower("let a: Map<Text, Boolean> = { \"y\": true }");
        assert_eq!(mir.globals.len(), 1, "顶层 let 应当进 globals");
        let slot = mir.globals[0].slot;
        assert_eq!(
            mir.slot_type(slot),
            Some(&Ty::Map(Box::new(Ty::Text), Box::new(Ty::Bool))),
            "顶层 Map 的 V 必须来自 GlobalVar.ty"
        );
    }

    #[test]
    fn top_level_list_keeps_declared_element_type() {
        let mir = lower("let xs: List<Text> = []");
        assert_eq!(mir.globals.len(), 1);
        let slot = mir.globals[0].slot;
        assert_eq!(
            mir.slot_type(slot),
            Some(&Ty::List(Box::new(Ty::Text))),
            "顶层空列表的元素类型必须来自 GlobalVar.ty"
        );
    }

    #[test]
    fn method_body_map_keeps_declared_value_type() {
        // 方法体不在 mir.functions 里，原先整个漏扫。
        let mir = lower(
            "class C {\n fn m() -> None { let a: Map<Text, Boolean> = { \"y\": true } }\n }",
        );
        let method = &mir.types[0].methods[0];
        let slot = match &method.body.stmts[0] {
            Stmt::Decl { slot, .. } => *slot,
            other => panic!("期望 Decl，得到 {other:?}"),
        };
        assert_eq!(
            mir.slot_type(slot),
            Some(&Ty::Map(Box::new(Ty::Text), Box::new(Ty::Bool))),
            "方法体里的 Map V 也必须保留注解"
        );
    }

    // ---- 本轮四条缺口的回归 ----

    /// 顶层列表字面量**没有注解**时，类型必须落到 `GlobalVar.ty` 上。
    ///
    /// 缺陷原貌（`native_parity::primes_like_program_runs_three_way`）：`var primes = [ ... n ]`
    /// 的 `GlobalVar.ty` 留在 `Unknown`，C 侧按 `ctype(Unknown)=hi_int` 发
    /// `static hi_int primes;`，于是函数体里的 `primes.items[j]` 报
    /// 「member reference base type 'hi_int' is not a structure or union」。
    /// 与 `746bd9d`/`adf6f00` 同一类，但那两条修的是**有注解**时的丢失。
    #[test]
    fn unannotated_global_list_infers_element_type() {
        let mir = lower("var primes = [ ... 4 ]\nfn first() -> Integer { primes[0] }\nfirst()");
        assert_eq!(mir.globals.len(), 1);
        let slot = mir.globals[0].slot;
        assert_eq!(
            mir.globals[0].ty,
            Ty::List(Box::new(Ty::Int)),
            "无注解的顶层列表必须按初值形态补出 List(Int)"
        );
        assert_eq!(
            mir.slot_type(slot),
            Some(&Ty::List(Box::new(Ty::Int))),
            "槽类型也要是列表，否则 .items 仍然会退化成整数"
        );
    }

    /// 同一个空档的另一面：无注解的文本全局同样不能留 `Unknown`。
    #[test]
    fn unannotated_global_text_infers_text() {
        let mir = lower("let greeting = \"hi\"\nfn show() -> None { write(greeting) }\nshow()");
        assert_eq!(mir.globals[0].ty, Ty::Text);
    }

    /// 初值形态看不出类型的（调用 / 闭包）保持 `Unknown`，不在下降阶段猜。
    #[test]
    fn unannotated_global_with_call_initializer_stays_unknown() {
        let mir = lower("fn f() -> Integer { 1 }\nlet g = f()");
        assert_eq!(mir.globals[0].ty, Ty::Unknown);
    }

    /// `comptime { return 7 }`：解释器把块内 return 当块值（eval.rs 的
    /// `Flow::Return(v) => v`），所以 MIR 里应当是「没有前导语句、值就是 7」。
    #[test]
    fn comptime_block_tail_return_is_the_block_value() {
        let mir = lower("let k = comptime {\n    return 7\n}\nprint(k)");
        let entry = &mir.functions[mir.entry.expect("应当有入口")];
        let value = match &entry.body.stmts[0] {
            Stmt::Assign { value, .. } => value,
            other => panic!("期望入口的第一条是赋值，得到 {other:?}"),
        };
        match value {
            Value::Comptime {
                prelude, value, ..
            } => {
                assert!(prelude.is_empty(), "return 不该留在前导语句里：{prelude:?}");
                assert_eq!(**value, Value::Literal(Literal::Int(7)));
            }
            other => panic!("期望 Comptime，得到 {other:?}"),
        }
    }

    /// 语句 switch 的分支体可以是表达式位的 `return`。
    ///
    /// 缺陷原貌（`native_parity::return_statement_runs_three_way` 的
    /// `A => return 10`）：分支体走了 `lower_value`，而值层没有 return 的载体，
    /// 直接报「return 只允许出现在语句位置」。
    #[test]
    fn return_in_switch_arm_lowers_to_a_block() {
        let mir = lower(
            "type Kind = A | B\nfn pick(k: Kind) -> Integer {\n    switch k {\n        A => return 10\n        _ => 20\n    }\n}\npick(A)",
        );
        let pick = mir
            .functions
            .iter()
            .find(|function| function.name == "pick")
            .expect("没有 pick");
        let switch = match &pick.body.stmts[0] {
            Stmt::Switch { arms, .. } => arms,
            other => panic!("期望 Switch，得到 {other:?}"),
        };
        match &switch[0].body {
            crate::ir::MatchBody::Block(block) => match block.stmts.first() {
                Some(Stmt::Return {
                    value: Some(Value::Literal(Literal::Int(10))),
                    ..
                }) => {}
                other => panic!("期望 Block 里的 Return(10)，得到 {other:?}"),
            },
            other => panic!("return 分支应当降成块形态，得到 {other:?}"),
        }
    }

    /// 无返回标注的函数链：返回类型必须**一次结算**，与定义顺序无关。
    ///
    /// `fn a() { b() }` 的签名取决于后定义的 `b` 是不是 None。旧直译踩过这个坑
    /// （`8883c97`：原型算一次、定义再算一次，C 侧 `conflicting types`）。
    #[test]
    fn unannotated_void_chain_settles_to_none() {
        let mir = lower(
            "fn a() {\n    b()\n}\nfn b() {\n    print(1)\n}\nfn c() {\n    a()\n}\nc()",
        );
        for name in ["a", "b", "c"] {
            let function = mir
                .functions
                .iter()
                .find(|function| function.name == name)
                .unwrap_or_else(|| panic!("没有 {name}"));
            assert_eq!(function.ret, Ty::NoneTy, "{name} 应当结算成 None（void）");
        }
    }

    /// 有尾值但没标注的函数仍旧按 `Text`（旧路径的默认返回类型是 `const char*`）。
    ///
    /// 0039 之后 `lower_source` 会先拒掉这种函数，所以这里走**绕过入口检查**的
    /// `lower_without_entry_checks`：测的是兜底结算本身，不是语言规则。
    #[test]
    fn unannotated_text_tail_stays_text() {
        let mir = lower_without_entry_checks("fn text() {\n    \"hi\"\n}\nprint(text())");
        let function = mir
            .functions
            .iter()
            .find(|function| function.name == "text")
            .expect("没有 text");
        assert_eq!(function.ret, Ty::Text);
    }

    /// 互相调用（`a` 尾调 `b`、`b` 尾调 `a`）收敛到「都不是 void」，
    /// 与旧路径的顺序结算结果一致。
    #[test]
    fn unannotated_mutual_chain_does_not_flip_to_void() {
        let mir = lower_without_entry_checks("fn a() {\n    b()\n}\nfn b() {\n    a()\n}\na()");
        for name in ["a", "b"] {
            let function = mir
                .functions
                .iter()
                .find(|function| function.name == name)
                .expect("缺少函数");
            assert_eq!(function.ret, Ty::Text, "{name} 不应当被提升成 void");
        }
    }

    #[test]
    fn closure_body_list_keeps_declared_element_type() {
        // 闭包体同样不在 mir.functions 里。
        let mir = lower("fn f() {\n let g = (x) => {\n let a: List<Text> = []\n x }\n }");
        let closure = &mir.closures[0];
        let slot = match &closure.body.stmts[0] {
            Stmt::Decl { slot, .. } => *slot,
            other => panic!("期望 Decl，得到 {other:?}"),
        };
        assert_eq!(
            mir.slot_type(slot),
            Some(&Ty::List(Box::new(Ty::Text))),
            "闭包体里的 List 元素类型也必须保留注解"
        );
    }

    // ---- 名字编码（0033 D5）：Stmt / Value / Place / Pattern 必须逐一枚举 ----
    //
    // `c6c2ce1` 用 `_ => {}` 兜底，`Stmt::Return` 与 `Stmt::PropagateIfErr` 被静默跳过：
    // `fn is-even(n) { return is-odd(n - 1) }` 的调用点保留原始名，声明却编码成 `is_odd`，
    // `ir_to_llvm` 报「未知函数 `is-odd`」。下面几条钉住「每一处都编码」。

    #[test]
    fn return_call_site_is_encoded_like_its_declaration() {
        let src = "fn is-even(n: Integer) -> Boolean {\n if n == 0 { return true }\n return is-odd(n - 1)\n}\n\nfn is-odd(n: Integer) -> Boolean {\n if n == 0 { return false }\n return is-even(n - 1)\n}\n\nprint(is-even(6))\n";
        let mir = lower(src);
        // 声明侧编码：`is-even` → `is_even`。
        let is_even = mir
            .functions
            .iter()
            .find(|function| function.name == "is_even")
            .expect("函数声明没有被编码成 is_even");
        // 调用侧（在 `Stmt::Return` 里）必须是同一个名字。
        let returned = is_even
            .body
            .stmts
            .iter()
            .find_map(|stmt| match stmt {
                Stmt::Return { value, .. } => Some(value),
                _ => None,
            })
            .expect("is_even 应当有顶层 Return");
        match returned {
            Some(Value::Call {
                callee: crate::ir::Callee::Function { name, .. },
                ..
            }) => assert_eq!(name, "is_odd", "Return 里的调用点没被编码：{name}"),
            other => panic!("期望 Return 里的函数调用，得到 {other:?}"),
        }
    }

    #[test]
    fn question_mark_propagation_is_encoded() {
        // `Stmt::PropagateIfErr` 是 `expr?` 的唯一载体：它的分支曾被 `_ => {}` 跳过。
        // 这里只要不 panic、名字编码到位就够（Place 是槽，名字在声明处编码）。
        let src = "fn parse-number(raw: String) -> Result<Integer, String> {\n if raw == \"bad\" {\n Err(\"no\")\n } else {\n Ok(7)\n }\n}\n\nfn doubled(raw: String) -> Result<Integer, String> {\n let value = parse-number(raw)?\n Ok(value * 2)\n}\n\nprint(doubled(\"ok\"))\n";
        let mir = lower(src);
        assert!(mir.functions.iter().any(|function| function.name == "parse_number"));
        let doubled = mir
            .functions
            .iter()
            .find(|function| function.name == "doubled")
            .expect("没有 doubled");
        // `?` 展开成「声明临时槽 + PropagateIfErr + 取字段」的 Sequence。
        let has_propagate = format!("{:?}", doubled.body).contains("PropagateIfErr");
        assert!(has_propagate, "`?` 没有下降成 PropagateIfErr");
    }

    #[test]
    fn field_names_in_places_are_encoded_once() {
        // 布局里的字段名与 `Place::Field` 里的字段名必须走**同一次**映射，
        // 否则 `first_name` 在布局里是 `first__name`、在访问点上还是 `first_name`。
        let mir = lower(
            "record R { first_name: Text }\nfn get(r: R) -> Text { r.first_name }\nfn set(r: R) { r.first_name = \"x\" }\n",
        );
        let layout = mir.types.iter().find(|layout| layout.name == "R").expect("没有 R");
        assert_eq!(layout.fields[0].name, "first__name", "布局字段名应编码一次");
        let get = mir.functions.iter().find(|function| function.name == "get").expect("没有 get");
        // 块体里的裸表达式是 `ExprStmt`（语句），不是块尾表达式。
        match get.body.stmts.first() {
            Some(Stmt::Expr(Value::Field(Place::Field(_, name)))) => {
                assert_eq!(name, &"first__name".to_string(), "读取点没编码：{name}")
            }
            other => panic!("期望 Field 读取，得到 {other:?}"),
        }
        let set = mir.functions.iter().find(|function| function.name == "set").expect("没有 set");
        match set.body.stmts.first() {
            Some(Stmt::Assign { target: Place::Field(_, name), .. }) => {
                assert_eq!(name, &"first__name".to_string(), "赋值目标没编码：{name}")
            }
            other => panic!("期望字段赋值，得到 {other:?}"),
        }
    }

    // ---- extend 到类的字段登记（类头部构造字段不在 type-body 里） ----

    #[test]
    fn extend_on_class_sees_constructor_fields() {
        // 回归：`class C(let value: Integer)` 的字段只存在于源码切片里（AST 没有子节点）。
        // 预扫 `type_fields` 只看了 type-body，于是 `extend C { fn show() => g + value }`
        // 里的裸 `value` 报「未定义的变量 value」——同样写法的 `extend Tag`（记录）却能过。
        let src = "var g = 7\nclass C(let value: Integer) {}\nextend C {\n fn show() -> Integer => g + value\n}\nlet c = C(value: 5)\nprint(c.show())\n";
        let mir = lower(src);
        let layout = mir.types.iter().find(|layout| layout.name == "C").expect("没有 C");
        let method = layout.methods.iter().find(|method| method.name == "show").expect("没有 show");
        assert!(
            method.field_refs.iter().any(|(_, name)| name == "value"),
            "extend 方法没登记类的头部字段：{:?}",
            method.field_refs
        );
    }

    #[test]
    fn class_without_constructor_does_not_invent_fields() {
        // 头部字段只看第一个 `{` 之前：类体里方法的 `fn show(n: Integer)` 不是构造字段。
        let mir = lower("class D {\n fn show(n: Integer) -> Integer => n\n}\nprint(1)");
        let layout = mir.types.iter().find(|layout| layout.name == "D").expect("没有 D");
        assert!(layout.fields.is_empty(), "方法形参被当成了构造字段：{:?}", layout.fields);
    }

    // ---- GlobalVar.referenced_by_function：方法体与闭包体都算 ----

    fn flag_of(mir: &Mir, name: &str) -> bool {
        mir.globals
            .iter()
            .find(|global| global.name == name)
            .unwrap_or_else(|| panic!("没有顶层变量 {name}"))
            .referenced_by_function
    }

    #[test]
    fn global_used_only_from_method_is_marked_referenced() {
        // `a8301f7` 的注释说的是「函数体」，实现只在 `lower_fn` 里加减 `in_function`，
        // 于是方法体（`TypeLayout::methods`）里引用的 `g` 不被提升：
        // `ir_to_c` 生成 `use of undeclared identifier 'g'`。
        let mir = lower("var g = 7\nclass D(let n: Integer) {\n fn show() -> Integer => n + g\n}\nlet d = D(n: 1)\nprint(d.show())\n");
        assert!(flag_of(&mir, "g"), "类方法里的引用必须让 g 提升成 static");
    }

    #[test]
    fn global_used_only_from_extend_on_class_is_marked_referenced() {
        let mir = lower("var g = 7\nclass C(let value: Integer) {}\nextend C {\n fn show() -> Integer => g + value\n}\nprint(1)\n");
        assert!(flag_of(&mir, "g"));
    }

    #[test]
    fn global_used_only_from_lambda_is_marked_referenced() {
        // lambda 体进 `mir.closures`，也不在 `mir.functions` 里。
        let src = "var g = 7\nlet f = () => g\nprint(f())\n";
        let mir = lower(src);
        assert!(flag_of(&mir, "g"), "lambda 体里的引用必须让 g 提升成 static");
        // 与 AST 名字扫描（两个直译后端用的那份）必须一致：顶层 lambda 体也要算。
        let parsed = crate::parser::parse(src);
        assert!(
            names_used_in_functions(&parsed.root).contains("g"),
            "AST 名字扫描漏了顶层 lambda 体"
        );
    }

    #[test]
    fn top_level_statement_reference_does_not_hoist() {
        // 顶层语句活在入口（`$script`）里，与顶层变量同一个栈帧：不提升。
        // 反过来（把顶层语句也当函数体）会让每个顶层变量都被自己的声明统计进去。
        let mir = lower("var g = 10\nprint(g)\n");
        assert!(!flag_of(&mir, "g"));
    }

    #[test]
    fn ast_scan_and_mir_flags_agree_on_methods_and_closures() {
        // 两处统计（AST 名字扫描 / MIR 按槽）必须对同一批用例给出一致的结论。
        // `tests/globals_reference_parity.rs` 在 examples 上守同一条线，这里补上
        // 方法体与闭包体这两种「不在 mir.functions 里的体」。
        let sources = [
            "var g = 7\nfn show() -> Integer => g\nshow()",
            "var g = 7\nclass D(let n: Integer) {\n fn show() -> Integer => n + g\n}\nprint(1)",
            "var g = 7\nrecord R { x: Integer }\nextend R { fn show() -> Integer => x + g }\nprint(1)",
            "var g = 7\nclass C(let value: Integer) {}\nextend C { fn show() -> Integer => g + value }\nprint(1)",
            "var g = 7\nlet f = () => g\nprint(f())",
            "var g = 7\nfn h() -> Integer {\n let f = () => g\n f()\n}\nprint(h())",
            "var g = 7\nclass D {\n fn show() -> Integer {\n let f = () => g\n f()\n }\n}\nprint(1)",
            "var g = 7\nprint(g)",
        ];
        for src in sources {
            let parsed = crate::parser::parse(src);
            let ast = names_used_in_functions(&parsed.root);
            let mir = lower(src);
            let from_ast: HashSet<&str> = mir
                .globals
                .iter()
                .filter(|global| ast.contains(&global.name))
                .map(|global| global.name.as_str())
                .collect();
            let from_mir: HashSet<&str> = mir
                .globals
                .iter()
                .filter(|global| global.referenced_by_function)
                .map(|global| global.name.as_str())
                .collect();
            assert_eq!(from_ast, from_mir, "两处统计不一致：{src}");
        }
    }

    // ---- 函数当值（`let f = add`，路线 A：零捕获包装闭包）----

    /// `let f = add` 产出一个零捕获闭包：形参 / 返回类型取自声明，体是一次普通调用。
    #[test]
    fn function_name_becomes_a_zero_capture_closure() {
        let mir = lower("fn add(a: Integer, b: Integer) -> Integer => a + b\nlet f = add\n");
        assert_eq!(mir.closures.len(), 1, "应当登记一个包装闭包");
        let closure = &mir.closures[0];
        assert!(closure.captured.is_empty(), "函数值不捕获任何外层槽");
        assert_eq!(closure.params.len(), 2);
        assert_eq!(closure.params[0].2, Ty::Int, "形参类型取自声明，不能是 Unknown");
        assert_eq!(closure.params[1].2, Ty::Int);
        assert_eq!(closure.ret, Ty::Int, "返回类型取自声明");
        match closure.body.tail.as_ref() {
            Some(Value::Call {
                callee: crate::ir::Callee::Function { name, .. },
                args,
                ..
            }) => {
                assert_eq!(name, "add");
                // 包装体把闭包的形参原样转给函数：`(a, b) => add(a, b)`
                for (index, arg) in args.iter().enumerate() {
                    assert_eq!(
                        arg.value,
                        Value::Load(Place::Slot(closure.params[index].0)),
                        "第 {index} 个实参应当读包装闭包的形参槽"
                    );
                }
            }
            other => panic!("包装体应当是一次函数调用，得到 {other:?}"),
        }
    }

    /// 同一个函数在多处当值时复用**同一个**包装闭包（形状只由签名决定）。
    #[test]
    fn repeated_function_value_reuses_one_closure() {
        let mir = lower("fn add(a: Integer, b: Integer) -> Integer => a + b\nlet f = add\nlet g = add\n");
        assert_eq!(mir.closures.len(), 1, "复用同一个包装，不该每处新建");
    }

    /// 调用点识别成闭包调用，并带着**自己的槽**（别名语义靠它）。
    ///
    /// `let g = f` 是值拷贝：`g` 有自己的槽，调用点必须读 `g` 的槽，
    /// 否则 `f` 之后被重新赋值时 `g(1)` 会调错实例（F-3 的同一件事）。
    #[test]
    fn function_value_call_uses_the_binding_slot() {
        let mir = lower(
            "fn add(a: Integer, b: Integer) -> Integer => a + b\nlet f = add\nlet g = f\nprint(g(1, 2))\n",
        );
        assert_eq!(mir.closures.len(), 1, "包装闭包只有一份");
        let entry = &mir.functions[mir.entry.expect("应当有入口")].body;
        // 入口前两条是 `let f` / `let g` 的赋值；`g` 的槽就是别名自己的槽。
        let g_slot = match entry.stmts.get(1) {
            Some(Stmt::Assign {
                target: Place::Slot(slot),
                ..
            }) => *slot,
            other => panic!("第二条语句应当是 let g 的赋值，得到 {other:?}"),
        };
        let call = entry
            .stmts
            .iter()
            .find_map(|stmt| match stmt {
                Stmt::Expr(Value::Call { args, .. }) => args.first(),
                _ => None,
            })
            .and_then(|arg| match &arg.value {
                Value::Call {
                    callee: crate::ir::Callee::Closure { id, slot },
                    ..
                } => Some((*slot, *id)),
                _ => None,
            })
            .expect("print 的实参应当降成闭包调用");
        assert_eq!(call.0, g_slot, "调用点必须读别名 g 自己的槽");
        assert_eq!(call.1, crate::ir::ClosureId(0), "函数值只应有一个包装闭包");
    }

    /// 负向：元数不符在**下降期**就报，文案用源码里的函数名，不是 `hi_lam_N`。
    #[test]
    fn function_value_call_reports_the_source_arity() {
        let error = lower_source("fn add(a: Integer, b: Integer) -> Integer => a + b\nlet f = add\nf(1)\n")
            .expect_err("元数不符必须报错");
        // 文案来自 `check::align_message`（三处共用一份），不再是各写一句。
        assert!(error.message.contains("add 实参过少"), "{}", error.message);
        assert!(error.message.contains("至少需要 2 个"), "{}", error.message);
        assert!(!error.message.contains("hi_lam"), "{}", error.message);
    }

    /// 负向：重载函数当值没有实参可供决议，明确拒绝。
    #[test]
    fn overloaded_function_as_value_is_rejected() {
        let error = lower_source(
            "fn g(a: Integer) -> Integer => a\nfn g(a: Text) -> Text => a\nlet f = g\n",
        )
        .expect_err("重载函数当值必须报错");
        assert!(error.message.contains("多个重载"), "{}", error.message);
    }

    /// 负向：入口 `main` 没有独立函数体，不能当值。
    #[test]
    fn entry_main_as_value_is_rejected() {
        let error = lower_source("fn main() -> Integer => 0\nlet f = main\n").expect_err("入口 main 不能当值");
        assert!(error.message.contains("入口函数 main"), "{}", error.message);
    }

    /// 负向：函数值不能作实参（语言还没有函数类型，三路会分裂）。
    #[test]
    fn function_value_as_argument_is_rejected() {
        let error = lower_source(
            "fn inc(x: Integer) -> Integer => x + 1\nlet xs = [1, 2]\nprint(xs.map(inc))\n",
        )
        .expect_err("函数值作实参必须报错");
        assert!(error.message.contains("不能作实参"), "{}", error.message);
    }
}
