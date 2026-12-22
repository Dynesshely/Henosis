//! 树遍历解释器（阶段 1 起步）。范围与偏离见 docs/decisions/0006-interpreter-plan.md。

use crate::lexer::Token;
use crate::parser::{Node, NodeKind, parse};
use crate::value::Value;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct RuntimeError {
    pub line: usize,
    pub message: String,
}

type R<T> = Result<T, RuntimeError>;

enum Flow {
    Value(Value),
    Return(Value),
    Break,
    Continue,
}

#[derive(Clone)]
struct ClosureDef {
    params: Vec<String>,
    body: Node,
    env: Vec<Scope>,
}

// 宏展开的语法改写（形参替换 + 卫生性改名）只有一份实现，在 meta.rs：
// 解释器与 C / LLVM 两个原生后端都用它，避免展开口径漂移（见 0027）。
/// 收集「自己直接声明了变量」的块。其余块不建作用域——空作用域对语义没有影响，
/// 但每轮循环都建一个就是纯开销。
fn blocks_with_bindings(root: &Node) -> std::collections::HashSet<usize> {
    let mut out = std::collections::HashSet::new();
    fn declares(node: &Node) -> bool {
        node.children.iter().any(|child| {
            if child.kind == NodeKind::Decl {
                return true;
            }
            if child.kind == NodeKind::Block
            {
                // 嵌套块自己管自己
                return false;
            }
            declares(child)
        })
    }
    fn walk(node: &Node, out: &mut std::collections::HashSet<usize>) {
        if matches!(node.kind, NodeKind::Block | NodeKind::ExprStmt) && declares(node) {
            out.insert(node.start);
        }
        for child in &node.children {
            walk(child, out);
        }
    }
    walk(root, &mut out);
    out
}
/// 名字驻留：同一个名字只分配一次 `Arc<str>`，绑定与查找都不再分配。
///
/// 池仍然是 thread_local（0031 P2 第 3 步只换句柄类型，不动分配策略）：
/// 每个线程一份池，同一线程内同名拿到的是同一个 `Arc`，跨线程则可能不同。
/// 这**不影响值相等**——`Arc<str>` 的 `PartialEq` 按内容比，与 `Rc<str>` 一致；
/// 也**没人依赖指针相等**（全仓库没有 `Rc::ptr_eq` / `Arc::ptr_eq` / `as_ptr` 比较），
/// 所以跨线程重驻留得到不同句柄是安全的。
fn rent(name: &str) -> std::sync::Arc<str> {
    thread_local! {
        static POOL: std::cell::RefCell<HashMap<String, std::sync::Arc<str>>> =
            std::cell::RefCell::new(HashMap::new());
    }
    POOL.with(|pool| {
        let mut pool = pool.borrow_mut();
        if let Some(existing) = pool.get(name) {
            return existing.clone();
        }
        let fresh: std::sync::Arc<str> = std::sync::Arc::from(name);
        pool.insert(name.to_string(), fresh.clone());
        fresh
    })
}

/// 从若干具名绑定造一个作用域。
fn scope_from(pairs: Vec<(String, Binding)>) -> Scope {
    let mut scope = Scope::default();
    for (name, binding) in pairs {
        scope.insert(rent(&name), binding);
    }
    scope
}
/// 一个作用域。变量少（通常个位数），线性扫描比哈希更快；
/// 名字用 `Arc<str>` 驻留，绑定与查找都不再分配。
struct Scope {
    entries: Vec<(std::sync::Arc<str>, Binding)>,
}

impl Default for Scope {
    fn default() -> Self {
        Scope { entries: Vec::new() }
    }
}

impl Clone for Scope {
    fn clone(&self) -> Self {
        Scope {
            entries: self.entries.clone(),
        }
    }
}

impl Scope {
    fn get(&self, name: &str) -> Option<&Binding> {
        self.entries
            .iter()
            .rev()
            .find(|(key, _)| &**key == name)
            .map(|(_, binding)| binding)
    }

    fn get_mut(&mut self, name: &str) -> Option<&mut Binding> {
        self.entries
            .iter_mut()
            .rev()
            .find(|(key, _)| &**key == name)
            .map(|(_, binding)| binding)
    }

    fn insert(&mut self, name: std::sync::Arc<str>, binding: Binding) {
        if let Some(slot) = self
            .entries
            .iter_mut()
            .rev()
            .find(|(key, _)| *key == name)
        {
            slot.1 = binding;
            return;
        }
        self.entries.push((name, binding));
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}
#[derive(Clone)]
struct Binding {
    value: Value,
    mutable: bool,
}

pub struct Interp<'a> {
    src: &'a str,
    tokens: &'a [Token],
    /// 整份程序（糖化后）的 AST 根：宏展开后再糖化时要用它找用户类型方法。
    program_root: &'a Node,
    /// 函数名 → 各条声明（签名, 声明节点），按源码顺序。同名多条即重载；
    /// 单条时保持原有行为（不尝试决议）。
    ///
    /// **这一批「声明表」（fns / classes / records / …）在 fork 时按值克隆**，
    /// 不是 `Arc` 共享。代价是 O(声明数) 而不是 O(1)，收益是每个段拿到的是
    /// 独立 AST 副本（`Node` 里有 `Vec<Node>`，`Arc` 会让 fork 与只读访达之间
    /// 多一层间接，而对段内热路径没有可见收益）。实测口径见报告：4 段 CPU-bound
    /// 程序里这一步是微秒级，与毫秒级的段内计算相比可忽略。
    fns: HashMap<String, Vec<(crate::overload::Signature, Node)>>,
    /// 与 check / 后端共用的静态类型推导：重载调用先确认实参静态类型可知，
    /// 这样「未标注变量」在解释器里也会得到与编译路径一模一样的报错。
    ///
    /// 用 `Arc` 而不是裸值：并行分区（0031 P2）里每个段线程一个子解释器，
    /// 它们**只读**这张表（`arg_types` 只要 `&self`），没有理由各克隆一份。
    typer: std::sync::Arc<crate::check::CallTyper>,
    records: HashMap<String, Vec<String>>,
    variants: std::collections::HashSet<String>,
    closures: Vec<ClosureDef>,
    regexes: Vec<crate::regexrt::Regex>,
    iters: Vec<crate::iter::Iter>,
    classes: HashMap<String, HashMap<String, Node>>,
    /// 类名 → [(字段名, 声明类型)]
    class_field_types: HashMap<String, Vec<(String, String)>>,
    /// 类名 → **自己声明的**构造字段（头部构造字段 + 类体字段）。
    ///
    /// 与 `class_field_types` 分开记：那张表只有**头部构造字段**的类型
    /// （`inherit_fields` 按它检查父类字段），这里还带上类体字段——类体字段
    /// 不在头部文本里，只能从 type-body 的 `Field` / `Decl` 取
    /// （见 `class_construct_order`）。
    ///
    /// **父类字段不在这张表里**：实例化的落位顺序是
    /// `class_layout_fields`（祖先在前、后代在后，同名只留祖先那一格），
    /// 与 `Mir::layout_fields` / `lower` 的 `construct_fields` 同一份规则。
    class_construct_fields: HashMap<String, Vec<(String, String)>>,
    /// 接口的默认方法
    interfaces: HashMap<String, HashMap<String, Node>>,
    /// 类 → 实现的接口
    implements: HashMap<String, Vec<String>>,
    /// 类 → 父类名（单继承：`extends` 只取第一个类型名）。
    ///
    /// 方法决议沿它上溯（见 Interp::method_chain）。**不另立一张方法表**：
    /// 继承来的方法与接口默认实现由同一个 find_method 决议，只是查找范围从
    /// 「一个类型」扩成「这条链」。
    extends: HashMap<String, String>,
    /// extend 块给已有类型追加的方法
    extensions: HashMap<String, HashMap<String, Node>>,
    /// `?` 遇到 Err 时设置的提前返回
    early_return: Option<Value>,
    scopes: Vec<Scope>,
    /// 空作用域池：块进出不再分配
    scope_pool: Vec<Scope>,
    /// 需要建作用域的块（按节点起点）
    scoped_blocks: std::collections::HashSet<usize>,
    /// 最内层作用域的命中缓存：(名字, 条目下标)
    last_hit: Option<(std::sync::Arc<str>, usize)>,
    /// 正在求值 comptime 块（块内禁止 IO）
    in_comptime: bool,
    /// 闭包执行时，捕获环境占的作用域层数；用于拒绝「改外层 var」
    closure_env_depth: Option<usize>,
    /// comptime 块的结果缓存（按节点起点）。
    ///
    /// `Arc<Mutex<…>>`：并行分区（0031 P2）里各段的子解释器**共享同一份**缓存。
    /// 不共享的话，同一个 comptime 块会在每个段里各求值一次——那与
    /// `--jobs=1` 下「整份程序只求值一次」的既有语义（0036 D4）不一致。
    /// 热点只在 comptime 块本身，不进任何循环，锁的开销与此无关。
    comptime_cache: std::sync::Arc<std::sync::Mutex<HashMap<usize, Value>>>,
    /// 具名宏：名字 → 声明节点
    macros: HashMap<String, Node>,
    /// 宏展开的序号（用于给宏体局部变量改名）
    expansion_seq: u64,
    /// 当前正在执行的分区循环层数：> 0 时说明在段内（0031 D7.2 的嵌套限制）
    partition_depth: usize,
    /// 当前正在执行的方法所属的**类型名**（栈）。
    ///
    /// `super.m()` 要跳过自己、从父类开始找（见 `find_method_on_parent`），
    /// 而「自己是谁」只有调用点知道——`call_method` 把 owner 压进来，结束时弹出。
    /// 方法里再调方法时内层有自己的 owner，栈保证外层恢复后仍然正确。
    method_owner: Vec<String>,
    /// 「`super` 该从哪一层的父类开始找」（栈，与 `method_owner` 同层）。
    ///
    /// 与 `method_owner` 分开是因为它们是**两件事**：
    ///
    /// - `method_owner` 是**接收者声明的类型**，裸方法名按它做虚派发（`this.greet()`）；
    /// - 这一层是**当前方法体的出处**，`super` 从它的父类开始找。
    ///
    /// 普通调用两者相同。只有 `super.m()` 会把它们分开：接收者仍是子类实例
    /// （所以父类方法体里的裸名调用照样虚派发到子类覆盖的那一份，与 Java /
    /// Kotlin 一致），而「跳过这一层」的起点是那个父类。
    ///
    /// 混用一个栈的后果是实测过的：`S extends Base`、`Base implements I`，
    /// `viaDefault() => super.twice()`（`twice` 是 `I` 的默认方法、体内裸调 `greet()`）
    /// 在解释器给出 `base/base`，两个后端给出 `s(base)/s(base)`——两种跑法两种输出。
    method_layer: Vec<String>,
    /// 当前方法调用的接收者字段（栈，与 `method_owner` 同层）。
    ///
    /// `super.m()` 必须把**同一份**字段交给父类的方法：父类方法体里读的 `name`
    /// 就是子类实例上的那个 `name`，而不是一份空表。
    method_receiver: Vec<Vec<(String, Value)>>,
    /// 当前正在执行的方法体登记过的字段名（0006 的「方法体内字段直接可见（隐式 this）」）。
    ///
    /// `this` 不是变量——任何作用域都没绑过它——唯一成立的形态是方法体里的
    /// `this.<字段>`。这里只需要名字：字段值本来就以同名的绑定躺在方法作用域里，
    /// 所以 `this.x` 与裸 `x` 落到同一个绑定。方法体之外这个表是空的。
    method_fields: Vec<String>,
    /// 当前展开深度
    expand_depth: u32,
    out: String,
    /// **非分区执行**的累计步数（全局预算，见 `tick`）。
    ///
    /// 分区循环的段内步数**不**计入这里：每一段有自己的预算 `part_steps`
    /// （0031 D9.3）。把段步数合并回这个计数器是行不通的——见 `tick` 的注释。
    steps: usize,
    /// **当前分区段**的累计步数（段独立预算，0031 D9.3）。
    ///
    /// 只在 `partition_depth > 0` 时累加；每段开始清零，离开分区循环后归零。
    part_steps: usize,
    /// 当前表达式的期望类型（来自 let / var / const 的标注）。
    ///
    /// 只有 `Json.parse(s)` 会读它：「目标类型由接收端标注给出」。
    /// 求值完初始化表达式后必须恢复，不能让标注泄漏到后续语句。
    expected: Option<ExpectedType>,
    /// 记录名 → [(字段名, 声明类型文本)]，供 `Json.parse` 按目标记录逐字段转换。
    record_field_types: HashMap<String, Vec<(String, String)>>,
    /// `Log.attach` 注册的写入器，按注册顺序调用（见 log.md）。
    ///
    /// 只属于当前解释器实例：级别是进程级全局量，写入器不是——测试并行跑时
    /// 某个用例注册的 sink 不该出现在另一个用例的输出里。
    log_sinks: Vec<Value>,
    /// 分区循环的并行度（0031 P2 的有界线程池大小），默认 1 = 顺序执行。
    ///
    /// 由命令行 `--jobs=N` 经 run_with_jobs 灌进来；`eval::run` / 测试 /
    /// 其它直接调用方一律是 1，所以它们的执行路径与 P1 逐字节一致。
    /// 它只影响**分区循环**：非分区代码永远是单线程。
    jobs: usize,
    /// 当前分区循环的**总时间预算**（0031 D6）：绝对截止时刻，由循环头的
    /// `timeout: Duration` 算出，`None` = 不设预算。
    ///
    /// - 只在 `timeout:` 出现时才被置上，**离开循环即恢复为原值**；绝大多数程序
    ///   永远是 `None`，所以 `tick()` 那条 `if let Some(..)` 分支恒为假、
    ///   连一次 `Instant::now()` 都不发生——非 timeout 程序的每拍与改造前同价。
    /// - `Instant` 是 `Copy`：`--jobs>1` 时直接抄进每个段子解释器
    ///   （`fork_for_partition`），各段因此看到**同一个绝对截止时刻**。
    partition_deadline: Option<std::time::Instant>,
}

/// 注释里的类型，供 `Json.parse` 做目标类型转换（不做完整类型检查）。
#[derive(Debug, Clone, PartialEq)]
pub enum ExpectedType {
    Named(String),
    Generic(String, Vec<ExpectedType>),
    Nullable(Box<ExpectedType>),
}

impl ExpectedType {
    fn from_node(node: &Node) -> ExpectedType {
        match node.kind {
            NodeKind::Type => {
                let base = node.text.clone().unwrap_or_default();
                if node.children.is_empty() {
                    ExpectedType::Named(base)
                } else {
                    ExpectedType::Generic(
                        base,
                        node.children.iter().map(ExpectedType::from_node).collect(),
                    )
                }
            }
            NodeKind::TypeNullable => node
                .children
                .first()
                .map(|inner| ExpectedType::Nullable(Box::new(ExpectedType::from_node(inner))))
                .unwrap_or(ExpectedType::Named("Unknown".into())),
            NodeKind::DecoratedType => node
                .children
                .first()
                .map(ExpectedType::from_node)
                .unwrap_or(ExpectedType::Named("Unknown".into())),
            _ => ExpectedType::Named("Unknown".into()),
        }
    }

    fn annotation_of(node: &Node) -> Option<ExpectedType> {
        node.children
            .iter()
            .find(|c| {
                matches!(
                    c.kind,
                    NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                )
            })
            .map(ExpectedType::from_node)
    }
}

fn type_text_of(node: &Node) -> Option<String> {
    match node.kind {
        NodeKind::Type => {
            let base = node.text.clone()?;
            if node.children.is_empty() {
                Some(base)
            } else {
                let args: Vec<String> = node.children.iter().filter_map(type_text_of).collect();
                Some(format!("{base}<{}>", args.join(", ")))
            }
        }
        NodeKind::TypeNullable => {
            let inner = node.children.first().and_then(type_text_of)?;
            Some(format!("{inner}?"))
        }
        NodeKind::DecoratedType => node.children.first().and_then(type_text_of),
        _ => None,
    }
}

/// 步数上限，**按段独立计量**（0031 D9.3）。
///
/// 非分区执行：整个程序共用 `Interp::steps` 一个计数器，超限即报
/// 「执行步数超限（疑似死循环）」——与改造前完全一致。
/// 分区循环：每一段从零开始计 `Interp::part_steps`，**段与段之间不累加**。
/// 所以「4 段 × 每段 300 万步」不再因为总步数 1200 万而误判死循环，
/// 而单段真要转到 500 万步以上仍会被抓住。
/// 这条区分只是统计口径，不改变任何一条既有诊断的文案与出现条件。
const STEP_LIMIT: usize = 5_000_000;

// 编译期证明：并行分区要在 `std::thread::scope` 的段线程里持有 `Interp<'a>`，
// 而这要求它 `Send`。`Interp` 的字段里唯一不是「显然 Send」的是这两类共享句柄：
// `Arc<CallTyper>`（段线程只读）与 `Arc<Mutex<comptime 缓存>>`。
// 前者由 `CallTyper` 自身保证（它的字段全是 HashMap / HashSet / String / Vty），
// 后者由 `Mutex` 保证。这条断言把 `CallTyper` 也钉进「必须 Send + Sync」，
// 将来它若加了 `Rc` 字段，线程池这边会立刻编译失败而不是运行期出诡异行为。
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<crate::check::CallTyper>();
};

/// 分区段线程的栈大小，与命令行解释器线程的 `EVAL_STACK_SIZE`（main.rs）同一口径。
///
/// 解释器是深度递归的树遍历器：新建的 OS 线程默认只有 2 MiB（Rust 的
/// `thread::Builder` 不继承 `RUST_MIN_STACK` 之外任何父线程设置），
/// 而 `bench/heavy/01-fib.henosis` 这种递归段在 2 MiB 上会直接栈溢出。
/// 段线程与主解释器线程必须同样深，否则 `--jobs>1` 会在一部分程序上崩溃。
const PARTITION_STACK_SIZE: usize = 8 * 1024 * 1024;

/// 实际生效的步数上限（单段 / 非分区执行各自独立套用这个上限）。
/// 基准脚本与长跑程序可以用 HENOSIS_STEP_LIMIT 放宽；
/// 默认仍是 STEP_LIMIT，死循环照样会被抓住。
fn step_limit() -> usize {
    // 每个 tick 都会走到这里：环境变量只读一次，缓存起来。
    // （曾经每步都调用 env::var，光这一项就让解释器慢了一倍多。）
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("HENOSIS_STEP_LIMIT")
            .ok()
            .and_then(|text| text.parse::<usize>().ok())
            .unwrap_or(STEP_LIMIT)
    })
}

/// 分区循环的被切分序列（0031 D7.1）。
///
/// 区间不能先展开成一百万个 Value 再切分，所以区间只存端点与长度；
/// 其它可迭代值本来就是现成的 Vec。
enum PartSource {
    Items(Vec<(Option<usize>, Value)>),
    Range { lo: i128, len: usize },
}

impl PartSource {
    fn len(&self) -> usize {
        match self {
            PartSource::Items(items) => items.len(),
            PartSource::Range { len, .. } => *len,
        }
    }

    fn value_at(&self, offset: usize) -> Value {
        match self {
            PartSource::Items(items) => items[offset].1.clone(),
            PartSource::Range { lo, .. } => Value::Int(lo + offset as i128),
        }
    }
}

/// 切分规则（0004:41-42 / 0031 D7.1）：连续切分，**余数归靠前的段**。
///
/// 7 个元素切 3 段 → 各 3 / 2 / 2；N ≥ len 时前 len 段各 1 个，其余是空段。
/// 返回每段的 (起点, 长度)；N 必须 ≥ 1（调用方先校验）。
fn partition_bounds(len: usize, parts: usize) -> Vec<(usize, usize)> {
    let base = len / parts;
    let extra = len % parts;
    let mut out = Vec::with_capacity(parts);
    let mut cursor = 0usize;
    for part in 0..parts {
        let size = base + usize::from(part < extra);
        out.push((cursor, size));
        cursor += size;
    }
    out
}

/// 测试产物的种类。
#[derive(Debug, Clone, PartialEq)]
pub enum TestKind {
    Plain,
    Property,
    Snapshot,
}

#[derive(Debug, Clone)]
pub struct TestOutcome {
    pub name: String,
    pub kind: TestKind,
    pub error: Option<RuntimeError>,
    /// 快照测试的实际输出（用于写回 .snap）
    pub snapshot: Option<String>,
}

/// 运行文件里的所有测试块（test / snapshot）。
pub fn run_tests(src: &str) -> R<Vec<TestOutcome>> {
    run_tests_units(&[(String::new(), src.to_string())])
}

/// 带依赖图的测试执行：依赖模块只准备声明，测试块全部来自入口模块（最后一项）。
///
/// 早前 `test` 逐文件独立解释，`import` 进来的函数一律「未定义」——含 import 的文件无法测试。
pub fn run_tests_units(units: &[(String, String)]) -> R<Vec<TestOutcome>> {
    let Some((_, src)) = units.last() else {
        return Ok(Vec::new());
    };
    let parsed = parse(src);
    if let Some(diag) = parsed.diags.first() {
        return Err(RuntimeError {
            line: line_of(src, diag.start),
            message: format!("语法错误: {}", diag.message),
        });
    }
    let parsed = {
        let (parsed, pipe_errors) = crate::pipe::sugar_parse(parsed);
        if let Some(error) = pipe_errors.first() {
            let byte = parsed.tokens.get(error.start).map(|t| t.start).unwrap_or(0);
            return Err(RuntimeError { line: line_of(src, byte), message: error.message.clone() });
        }
        parsed
    };
    let mut interp = Interp::new(src, &parsed);
    for (_, unit) in units {
        let unit_parsed = parse(unit);
        if let Some(diag) = unit_parsed.diags.first() {
            return Err(RuntimeError {
                line: line_of(unit, diag.start),
                message: format!("语法错误: {}", diag.message),
            });
        }
        let (unit_parsed, pipe_errors) = crate::pipe::sugar_parse(unit_parsed);
        if let Some(error) = pipe_errors.first() {
            let byte = unit_parsed.tokens.get(error.start).map(|t| t.start).unwrap_or(0);
            return Err(RuntimeError { line: line_of(unit, byte), message: error.message.clone() });
        }
        interp.prepare(&unit_parsed.root);
    }

    let mut outcomes = Vec::new();
    for item in &parsed.root.children {
        if item.kind != NodeKind::Test {
            continue;
        }
        let raw_name = item.text.clone().unwrap_or_default();
        let name = raw_name.trim_matches('"').to_string();
        let is_snapshot = parsed
            .tokens
            .get(item.start)
            .map(|t| src[t.start.min(src.len())..t.end.min(src.len())].to_string())
            .as_deref()
            == Some("snapshot");

        interp.scopes = vec![Scope::default()];
        interp.early_return = None;
        interp.out.clear();

        let body = item
            .children
            .iter()
            .find(|c| c.kind == NodeKind::Block);

        // property(...)：块内唯一的调用
        let property_closure = body.and_then(|body| {
            body.children.iter().find_map(|stmt| {
                stmt.children
                    .first()
                    .filter(|call| call.kind == NodeKind::Call)
                    .filter(|call| {
                        call.children
                            .first()
                            .and_then(|c| c.text.as_deref())
                            == Some("property")
                    })
                    .and_then(|call| {
                        call.children
                            .iter()
                            .skip(1)
                            .find(|c| c.kind == NodeKind::Param)
                            .and_then(|p| p.children.first().cloned())
                    })
                    .filter(|lambda| lambda.kind == NodeKind::Lambda)
            })
        });

        if let Some(lambda) = property_closure {
            let outcome = interp.run_property(&name, &lambda);
            outcomes.push(outcome);
            continue;
        }

        // 参数化：`test "name" for [ (field: value), … ] { … }`（docs/stdlib/std/test.md）。
        // 每条记录的字段成为同名绑定，块对每条各跑一次；第一条失败即整条用例失败。
        // 参数化只发生在 test 上（parser 只在 test 头里收这条语法），snapshot 的
        // `List` 子节点不存在，所以这里 `None` 就退回原来的单次执行。
        let rows = item.children.iter().find(|c| c.kind == NodeKind::List);
        let result = match (rows, body) {
            (Some(rows), Some(body)) => interp.run_test_rows(rows, body),
            _ => match body {
                Some(body) => interp.exec_stmt(body).map(|_| ()),
                None => Ok(()),
            },
        };
        let snapshot = if is_snapshot && result.is_ok() {
            Some(interp.out.clone())
        } else {
            None
        };
        outcomes.push(TestOutcome {
            name,
            kind: if is_snapshot {
                TestKind::Snapshot
            } else {
                TestKind::Plain
            },
            error: result.err(),
            snapshot,
        });
    }
    Ok(outcomes)
}

/// 执行多模块程序：依赖模块只跑声明，入口模块跑全部语句。
///
/// 并行度默认 1，与 [`run`] 同一口径；命令行经 [`run_modules_with_jobs`] 传入。
pub fn run_modules(units: &[(String, String)]) -> R<String> {
    run_modules_with_jobs(units, 1)
}

/// 带并行度的多模块执行（见 [`run_with_jobs`]）。
pub fn run_modules_with_jobs(units: &[(String, String)], jobs: usize) -> R<String> {
    let Some((_, entry)) = units.last() else {
        return Ok(String::new());
    };
    let parsed_entry = parse(entry);
    if let Some(diag) = parsed_entry.diags.first() {
        return Err(RuntimeError {
            line: line_of(entry, diag.start),
            message: format!("语法错误: {}", diag.message),
        });
    }
    // 与单文件路径同一口径：分区循环的编译期规则在 run 上也生效
    if let Some(error) = crate::check::partition_errors(&parsed_entry.root).first() {
        let byte = parsed_entry
            .tokens
            .get(error.start)
            .map(|t| t.start)
            .unwrap_or(0);
        return Err(RuntimeError {
            line: line_of(entry, byte),
            message: error.message.clone(),
        });
    }
    if let Some(error) = crate::check::tuple_errors(&parsed_entry.root).first() {
        let byte = parsed_entry
            .tokens
            .get(error.start)
            .map(|t| t.start)
            .unwrap_or(0);
        return Err(RuntimeError {
            line: line_of(entry, byte),
            message: error.message.clone(),
        });
    }
    let (parsed_entry, pipe_errors) = crate::pipe::sugar_parse(parsed_entry);
    if let Some(error) = pipe_errors.first() {
        let byte = parsed_entry.tokens.get(error.start).map(|t| t.start).unwrap_or(0);
        return Err(RuntimeError { line: line_of(entry, byte), message: error.message.clone() });
    }
    let mut interp = Interp::new(entry, &parsed_entry);
    interp.jobs = jobs.max(1);
    for (_, src) in units {
        let parsed = parse(src);
        if let Some(diag) = parsed.diags.first() {
            return Err(RuntimeError {
                line: line_of(src, diag.start),
                message: format!("语法错误: {}", diag.message),
            });
        }
        let (parsed, pipe_errors) = crate::pipe::sugar_parse(parsed);
        if let Some(error) = pipe_errors.first() {
            let byte = parsed.tokens.get(error.start).map(|t| t.start).unwrap_or(0);
            return Err(RuntimeError { line: line_of(src, byte), message: error.message.clone() });
        }
        interp.prepare(&parsed.root);
    }
    for item in &parsed_entry.root.children {
        if matches!(
            item.kind,
            NodeKind::Fn
                | NodeKind::Record
                | NodeKind::Class
                | NodeKind::Interface
                | NodeKind::Test
                | NodeKind::Extend
                | NodeKind::TypeAlias
                | NodeKind::DecorationSet
        ) {
            continue;
        }
        match interp.exec_stmt(item)? {
            Flow::Value(_) | Flow::Continue => {}
            Flow::Return(v) => return Ok(format!("{}{}", interp.out, v)),
            Flow::Break => return Err(interp.err(item.start, "break 出现在循环之外")),
        }
    }
    // 入口约定与单文件路径**必须一致**：定义了 main 就调用它。
    // 早前这里漏了这一步，多文件 + fn main() 会静默不执行、还返回 0——
    // 那是比崩溃更坏的失败：看起来跑成功了。
    interp.run_entry_main()?;
    Ok(interp.out)
}

/// 解释器入口（默认并行度 1，与 P1 逐字节一致）。
///
/// 并行度**不进语法**（0031 D2）：它只经 [`run_with_jobs`] 从命令行进来，
/// 库调用方 / 测试 / 两个原生后端一律走这条路径。
pub fn run(src: &str) -> R<String> {
    run_with_jobs(src, 1)
}

/// 带并行度的解释器入口：`jobs > 1` 时分区循环走 [`Interp::run_partition_parallel`]
/// 的有界线程池，其余部分与非分区程序**完全不受影响**（仍是单线程）。
///
/// `jobs == 1` 时与 [`run`] 走同一条代码路径，输出逐字节相同。
pub fn run_with_jobs(src: &str, jobs: usize) -> R<String> {
    let parsed = parse(src);
    if let Some(diag) = parsed.diags.first() {
        return Err(RuntimeError {
            line: line_of(src, diag.start),
            message: format!("语法错误: {}", diag.message),
        });
    }
    // 解析不出来的语句在运行期会被静默跳过——宁可拒绝执行，也不装作跑过了
    if let Some((line, text)) = crate::parser::first_opaque(src, &parsed) {
        return Err(RuntimeError {
            line,
            message: format!(
                "这里还不支持的语法，整条语句会被静默跳过，因此拒绝执行：{}",
                text.trim()
            ),
        });
    }
    // 分区循环的编译期规则（0031 D7.2）在 run 路径上也要生效：
    // lint 不是必跑步骤，不能指望用户先跑一遍。
    if let Some(error) = crate::check::partition_errors(&parsed.root).first() {
        let byte = parsed
            .tokens
            .get(error.start)
            .map(|t| t.start)
            .unwrap_or(0);
        return Err(RuntimeError {
            line: line_of(src, byte),
            message: error.message.clone(),
        });
    }
    // 元组解构的编译期规则（0004「元组」）：个数不匹配要在**运行前**报出来，
    // 不能等右值求完了才在绑定阶段发现（那时副作用已经发生了）。
    if let Some(error) = crate::check::tuple_errors(&parsed.root).first() {
        let byte = parsed
            .tokens
            .get(error.start)
            .map(|t| t.start)
            .unwrap_or(0);
        return Err(RuntimeError {
            line: line_of(src, byte),
            message: error.message.clone(),
        });
    }
    // ADR 0041：管道在共享前端糖化成普通 Call，解释器只见到普通调用。
    let (parsed, pipe_errors) = crate::pipe::sugar_parse(parsed);
    if let Some(error) = pipe_errors.first() {
        let byte = parsed.tokens.get(error.start).map(|t| t.start).unwrap_or(0);
        return Err(RuntimeError { line: line_of(src, byte), message: error.message.clone() });
    }
    let mut interp = Interp::new(src, &parsed);
    interp.jobs = jobs.max(1);
    interp.prepare(&parsed.root);
    for item in &parsed.root.children {
        if matches!(
            item.kind,
            NodeKind::Fn
                | NodeKind::Record
                | NodeKind::Class
                | NodeKind::Interface
                | NodeKind::Test
                | NodeKind::Extend
                | NodeKind::TypeAlias
                | NodeKind::DecorationSet
        ) {
            continue;
        }
        match interp.exec_stmt(item)? {
            Flow::Value(_) | Flow::Continue => {}
            Flow::Return(v) => return Ok(format!("{}{}", interp.out, v)),
            Flow::Break => return Err(interp.err(item.start, "break 出现在循环之外")),
        }
    }
    interp.run_entry_main()?;
    Ok(interp.out)
}


/// 解析类头部的构造字段：class X(let a: T, ...)。
///
/// 解析器把整体文本记在 Class 节点上，这里按需切出括号里的 let name: Type。
///
/// 只看**第一个 `{` 之前**：类体里的方法也有括号（`fn show(n: Integer)`），
/// 整段切片找第一个 `(` 会把方法形参当成构造字段（`class A { fn name() }`
/// 曾因此多出一个名字叫 `name` 的假字段）。这与下降阶段 `class_header_fields`
/// 的取法一致（`lower.rs`）。
pub fn class_fields(
    src: &str,
    tokens: &[crate::lexer::Token],
    node: &Node,
) -> Vec<(String, String)> {
    let start = tokens.get(node.start).map(|t| t.start).unwrap_or(0);
    let end = tokens
        .get(node.end.saturating_sub(1))
        .map(|t| t.end)
        .unwrap_or(start);
    let text = &src[start.min(src.len())..end.min(src.len())];
    let header = match text.find('{') {
        Some(brace) => &text[..brace],
        None => text,
    };
    let Some(open) = header.find('(') else {
        return Vec::new();
    };
    let mut depth = 0i32;
    let mut close = None;
    for (offset, ch) in header[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(close) = close else {
        return Vec::new();
    };
    let inner = &header[open + 1..close];
    let mut fields = Vec::new();
    // 按**顶层**逗号切分：`Map<Text, Integer>` 里的逗号不是字段分隔符。
    // 以前直接 `split(',')`，`class C(let m: Map<Text, Integer>)` 被切成两段，
    // 第二段被当成一个名字叫 `Integer` 的字段——位置实参于是整体错位（第一个
    // 实参落到 `m`，第二个落到假字段上，真正的第二个字段什么都拿不到）。
    for piece in split_header_commas(inner) {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        let rest = match piece.strip_prefix("var ") {
            Some(rest) => rest,
            None => piece.strip_prefix("let ").unwrap_or(piece),
        };
        let (name, ty) = match rest.split_once(':') {
            Some((name, ty)) => (name.trim(), ty.trim()),
            None => (rest.trim(), "Integer"),
        };
        if name.is_empty() {
            continue;
        }
        fields.push((name.to_string(), ty.to_string()));
    }
    fields
}

/// 类头构造字段按**顶层**逗号切段（`let a: Text, var b: Integer`）。
///
/// `<>` / `()` / `[]` 里的逗号不是字段分隔符，与 `lower::split_header_fields`
/// 同一套判据：两处必须切出同样的段，否则字段顺序先漂移，位置实参再跟着错位。
fn split_header_commas(text: &str) -> Vec<&str> {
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

/// 类实例的**构造字段顺序**：头部构造字段在前、类体字段（`Field` / `Decl`）在后。
///
/// 这就是两个原生后端的 `TypeLayout.fields` 顺序，也是下降阶段
/// `Lowerer::construct_fields` 预扫出来的那份顺序（`lower.rs`：先
/// `class_header_fields`，再按 type-body 里的 `Field` / `Decl` 顺序追加）。
/// 位置实参按这个顺序落位（`ir_to_c` 的 `layout.get(index)` /
/// `ir_to_llvm` 的 `layout.fields[index]`）。
///
/// 为什么没有直接复用 `Lowerer::construct_fields`：
///
/// 1. 它是 `Lowerer` 的**私有字段**（`HashMap<String, Vec<String>>`），只在
///    `lower()` 内部预扫时填好，解释器手里没有 `Lowerer`；
/// 2. 那份预扫还只记字段名、不记声明类型，而解释器给缺字段补零值时要类型。
///
/// 所以这里按同一份顺序重算一遍。判据不靠注释靠用例：
/// `tests/class_construct_args.rs` 的三路对拍里，位置实参 / 乱序命名 /
/// 位置+命名混用全部要求解释器与两个后端逐字节一致——两边顺序一旦漂移，
/// 那几条立刻红。
fn class_construct_order(
    src: &str,
    tokens: &[crate::lexer::Token],
    node: &Node,
) -> Vec<(String, String)> {
    let mut fields = class_fields(src, tokens, node);
    if let Some(body) = node
        .children
        .iter()
        .find(|child| child.kind == NodeKind::Block)
    {
        for entry in &body.children {
            if !matches!(entry.kind, NodeKind::Field | NodeKind::Decl) {
                continue;
            }
            let Some(name) = entry.text.clone() else {
                continue;
            };
            let ty = entry
                .children
                .iter()
                .find(|child| {
                    matches!(
                        child.kind,
                        NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                    )
                })
                .and_then(type_text_of)
                .unwrap_or_default();
            fields.push((name, ty));
        }
    }
    fields
}

/// 声明类型的**零值**：构造只给了一部分字段时，其余字段在两个原生后端里是零初始化
/// （C 的 designated initializer 缺项 / LLVM 的 `zeroinitializer`），所以
/// `P(1)` 的 `showY()` 读回 `0`，**不是报错**。
///
/// 解释器必须给同一个值，否则三路在第一行就分叉（`print(null)` 是 `null`）。
/// 类 / 记录 / 可空这些类型没有「零」，按 `null`。
fn zero_of_declared(ty: &str) -> Value {
    match ty {
        "Integer" | "integer" | "int" => Value::Int(0),
        "Number" | "number" | "Decimal" | "decimal" => Value::Float(0.0),
        "Boolean" | "boolean" | "bool" => Value::Bool(false),
        "Text" | "text" | "String" | "string" => Value::Str(String::new()),
        _ => Value::Null,
    }
}

/// union 变体：`type Action = Attack | Defend | UsePotion` 的成员可直接当值用。
fn collect_variants(node: &Node, out: &mut std::collections::HashSet<String>) {
    if node.kind == NodeKind::UnionType {
        for child in &node.children {
            if let Some(name) = &child.text {
                if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                    out.insert(name.clone());
                }
            }
        }
    }
    for child in &node.children {
        collect_variants(child, out);
    }
}

/// 记录的字段可能直接挂在 Record 下，也可能挂在它的 Block 里。
fn collect_fields(node: &Node) -> Vec<String> {
    let mut fields = Vec::new();
    for child in &node.children {
        if child.kind == NodeKind::Field {
            if let Some(name) = &child.text {
                fields.push(name.clone());
            }
        }
        if child.kind == NodeKind::Block {
            for item in &child.children {
                if item.kind == NodeKind::Field {
                    if let Some(name) = &item.text {
                        fields.push(name.clone());
                    }
                }
            }
        }
    }
    fields
}

/// 记录字段的声明类型（缺标注时为空串），供 `Json.parse` 按目标记录转换。
fn collect_field_types(node: &Node) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    let mut push = |item: &Node| {
        if item.kind != NodeKind::Field {
            return;
        }
        let Some(name) = &item.text else {
            return;
        };
        let ty = item
            .children
            .iter()
            .find(|c| {
                matches!(
                    c.kind,
                    NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                )
            })
            .and_then(type_text_of)
            .unwrap_or_default();
        fields.push((name.clone(), ty));
    };
    for child in &node.children {
        push(child);
        if child.kind == NodeKind::Block {
            for item in &child.children {
                push(item);
            }
        }
    }
    fields
}

/// 供 C 后端复用：函数体是最后一个非形参、非返回类型的子节点。
pub fn body_for(node: &Node) -> Option<&Node> {
    body_of(node)
}

/// 函数/方法/lambda 的函数体：最后一个不是形参、也不是返回类型的子节点。
fn body_of(node: &Node) -> Option<&Node> {
    node.children.iter().rev().find(|c| {
        !matches!(
            c.kind,
            NodeKind::Param | NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
        )
    })
}

fn line_of(src: &str, byte: usize) -> usize {
    src[..byte.min(src.len())].matches('\n').count() + 1
}

/// 运行期 Value -> 重载决议用的类型类别。
///
/// 规则与静态侧一致：Integer 只有 Int，浮点只有 Number，不做隐式提升；
/// 容器按元素类别推断（元素不统一就是 Unknown）。数组 / 闭包等无法用签名表达的值
/// 返回 Unknown，于是会得到「第 N 个实参的类型无法确定」——与静态侧同一条文案。
fn sig_type_of_value(value: &Value) -> crate::overload::SigType {
    use crate::overload::SigType;
    match value {
        Value::Null | Value::Unit => SigType::NoneTy,
        Value::Bool(_) => SigType::Bool,
        Value::Int(_) => SigType::Int,
        Value::Float(_) => SigType::Num,
        Value::Str(_) => SigType::Text,
        // 字节串（ADR 0044 D2）：与静态侧 `Vty::Bytes` 一一对应，参与重载决议
        Value::Bytes(_) => SigType::Bytes,
        Value::List(shared) => {
            // 快照（arc 级浅拷贝），锁在语句结束就释放：common_value_type 会对元素递归。
            let items: Vec<Value> = crate::value::lock_list(shared).clone();
            SigType::List(Box::new(common_value_type(items.iter())))
        }
        Value::Map(entries) => SigType::Map(
            Box::new(common_value_type(entries.iter().map(|(key, _)| key))),
            Box::new(common_value_type(entries.iter().map(|(_, value)| value))),
        ),
        Value::Record { name, .. } => SigType::Named(name.clone()),
        Value::Variant(name) => SigType::Named(name.clone()),
        Value::Json(_) => SigType::Named("Json".to_string()),
        Value::JsonError(_) => SigType::Named("JsonError".to_string()),
        Value::Ok(inner) => SigType::Result(
            Box::new(sig_type_of_value(inner)),
            Box::new(SigType::Unknown),
        ),
        Value::Err(inner) => SigType::Result(
            Box::new(SigType::Unknown),
            Box::new(sig_type_of_value(inner)),
        ),
        Value::Closure(_)
        | Value::Regex(_)
        | Value::Iter(_)
        | Value::Fn(_)
        | Value::Ast(_)
        | Value::Cell(_) => SigType::Unknown,
        // 重载签名里没有元组类型（`(Integer, Integer)` 还没进 SigType），
        // 所以元组实参和闭包同一档：类型无法确定，按 Unknown 放行（不误报）。
        Value::Tuple(_) => SigType::Unknown,
    }
}

/// JSON 节点的中文种类名，用于形状错误的文案。
fn json_kind_name(json: &crate::json::Json) -> &'static str {
    match json {
        crate::json::Json::Null => "null",
        crate::json::Json::Bool(_) => "布尔值",
        crate::json::Json::Num(_) => "数字",
        crate::json::Json::Str(_) => "字符串",
        crate::json::Json::Arr(_) => "数组",
        crate::json::Json::Obj(_) => "对象",
    }
}

/// 标注文本 → 期望类型（只覆盖 `Json.parse` 用得到的形状）。
fn expected_type_from_text(text: &str) -> ExpectedType {
    let text = text.trim();
    if text.is_empty() {
        return ExpectedType::Named("Unknown".into());
    }
    if let Some(inner) = text.strip_suffix('?') {
        return ExpectedType::Nullable(Box::new(expected_type_from_text(inner)));
    }
    if let Some(open) = text.find('<') {
        if text.ends_with('>') {
            let base = text[..open].trim();
            let inner = &text[open + 1..text.len() - 1];
            return ExpectedType::Generic(
                base.to_string(),
                split_type_args(inner)
                    .iter()
                    .map(|part| expected_type_from_text(part))
                    .collect(),
            );
        }
    }
    ExpectedType::Named(text.to_string())
}

/// 按顶层逗号切分类型实参，忽略嵌套尖括号里的逗号。
fn split_type_args(text: &str) -> Vec<String> {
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

/// `JsonNumber(n)` 解构出的载荷：统一是 Decimal（Float）。
///
/// JSON 数字不区分 Integer / Decimal（见 json.md「待定」）；无类型树里一律按
/// Decimal 绑定，三路才有一致的静态类型（C / LLVM 的数字只有一种宽类型）。
fn number_value(n: f64) -> Value {
    Value::Float(n)
}

/// 一组值的共同类型；空集合或类型不统一时返回 Unknown。
fn common_value_type<'a>(mut items: impl Iterator<Item = &'a Value>) -> crate::overload::SigType {
    let Some(first) = items.next() else {
        return crate::overload::SigType::Unknown;
    };
    let first = sig_type_of_value(first);
    for item in items {
        if sig_type_of_value(item) != first {
            return crate::overload::SigType::Unknown;
        }
    }
    first
}

impl<'a> Interp<'a> {
    fn new(src: &'a str, parsed: &'a crate::parser::ParseResult) -> Self {
        Interp {
            src,
            tokens: &parsed.tokens,
            program_root: &parsed.root,
            fns: HashMap::new(),
            typer: std::sync::Arc::new(crate::check::CallTyper::new(&parsed.root)),
            // MapEntry 是内建记录：entries() 的产物、Map.from 的入参（见 map.md）。
            records: HashMap::from([(
                "MapEntry".to_string(),
                vec!["key".to_string(), "value".to_string()],
            )]),
            variants: std::collections::HashSet::new(),
            closures: Vec::new(),
        regexes: Vec::new(),
        iters: Vec::new(),
            classes: HashMap::new(),
            class_field_types: HashMap::new(),
            class_construct_fields: HashMap::new(),
            interfaces: HashMap::new(),
            implements: HashMap::new(),
            extends: HashMap::new(),
            extensions: HashMap::new(),
            early_return: None,
            scopes: vec![Scope::default()],
            scope_pool: Vec::new(),
            scoped_blocks: blocks_with_bindings(&parsed.root),
            last_hit: None,
            in_comptime: false,
            closure_env_depth: None,
            comptime_cache: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
            macros: HashMap::new(),
            expansion_seq: 0,
            partition_depth: 0,
            method_fields: Vec::new(),
            method_owner: Vec::new(),
            method_layer: Vec::new(),
            method_receiver: Vec::new(),
            expand_depth: 0,
            out: String::new(),
            steps: 0,
            part_steps: 0,
            expected: None,
            record_field_types: HashMap::new(),
            log_sinks: Vec::new(),
            jobs: 1,
            partition_deadline: None,
        }
    }

    /// 登记顶层声明（函数、记录、类、接口、extend、union 变体），允许前向引用。
    fn prepare(&mut self, root: &Node) {
        // Json 是内建的封闭 union（见 docs/stdlib/core/json.md）：六个变体名
        // 必须先于用户声明登记，switch 才能把它们当变体模式而不是绑定。
        for name in [
            "JsonNull",
            "JsonBool",
            "JsonNumber",
            "JsonString",
            "JsonArray",
            "JsonObject",
        ] {
            self.variants.insert(name.to_string());
        }
        for item in &root.children {
            // 具名宏：comptime 块没有名字，不是宏（见 0026）
            if item.kind == NodeKind::Macro {
                if let Some(name) = &item.text {
                    self.macros.insert(name.clone(), item.clone());
                }
            }
            if item.kind == NodeKind::Fn {
                if let Some(name) = &item.text {
                    let signature = crate::overload::signature_of(item);
                    // 0004：首字母折叠后同名即同一符号。声明名保留在 Signature 里，
                    // 解释器不需要 mangling（按声明顺序取函数体）。
                    self.fns
                        .entry(crate::overload::canonical_fn_name(name))
                        .or_default()
                        .push((signature, item.clone()));
                }
            }
            collect_variants(item, &mut self.variants);
            if item.kind == NodeKind::Interface {
                if let Some(name) = &item.text {
                    let mut methods = HashMap::new();
                    for child in &item.children {
                        if child.kind == NodeKind::Block {
                            for member in &child.children {
                                if member.kind == NodeKind::Fn {
                                    if let Some(method) = &member.text {
                                        methods.insert(
                                            crate::overload::canonical_fn_name(method),
                                            member.clone(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    self.interfaces.insert(name.clone(), methods);
                }
            }
            if item.kind == NodeKind::Extend {
                if let Some(name) = &item.text {
                    let entry = self.extensions.entry(name.clone()).or_default();
                    for child in &item.children {
                        if child.kind == NodeKind::Block {
                            for member in &child.children {
                                if member.kind == NodeKind::Fn {
                                    if let Some(method) = &member.text {
                                        entry.insert(
                                            crate::overload::canonical_fn_name(method),
                                            member.clone(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if item.kind == NodeKind::Class {
                if let Some(name) = &item.text {
                    self.class_field_types
                        .insert(name.clone(), class_fields(self.src, self.tokens, item));
                    // 构造字段顺序必须**预扫**：类可以声明在构造之后（「构造在前、
                    // 类在后面」的源码合法），实例化时再扫就晚了。与 lower 的
                    // construct_fields 同名同义，两边顺序由三路用例钉住。
                    self.class_construct_fields
                        .insert(name.clone(), class_construct_order(self.src, self.tokens, item));
                    let mut methods = HashMap::new();
                    for child in &item.children {
                        if child.kind == NodeKind::Block {
                            for member in &child.children {
                                if member.kind == NodeKind::Fn {
                                    if let Some(method) = &member.text {
                                        self.classes
                                            .entry(name.clone())
                                            .or_default()
                                            .insert(
                                                crate::overload::canonical_fn_name(method),
                                                member.clone(),
                                            );
                                    }
                                }
                            }
                        }
                    }
                    let implemented: Vec<String> = item
                        .children
                        .iter()
                        .filter(|c| c.kind == NodeKind::Implements)
                        .flat_map(|c| c.children.iter())
                        .filter_map(|t| t.text.clone())
                        .collect();
                    if !implemented.is_empty() {
                        self.implements.insert(name.clone(), implemented);
                    }
                    // 单继承：`extends` 子节点下只取**第一个**类型名（多于一个时报错，
                    // 见 method_chain 的注释）。父类的构造实参不在这里记——
                    // 它们在实例化时按子类构造字段一并求值（见 eval_construct）。
                    if let Some(base) = item
                        .children
                        .iter()
                        .find(|c| c.kind == NodeKind::Extends)
                        .and_then(|c| c.children.first())
                        .and_then(|t| t.text.clone())
                    {
                        self.extends.insert(name.clone(), base);
                    }
                    self.classes.entry(name.clone()).or_insert(methods);
                }
            }
            if item.kind == NodeKind::Record {
                if let Some(name) = &item.text {
                    let fields = collect_fields(item);
                    self.records.insert(name.clone(), fields);
                    self.record_field_types
                        .insert(name.clone(), collect_field_types(item));
                }
            }
        }
    }

    /// 段修饰符（0038）的元素只支持整数：两个原生后端都落成整数列表，
    /// 解释器若接受文本 / 布尔，三路就会在**同一份源码**上给出不同结果。
    fn segment_element(value: Value, start: usize, interp: &Self) -> R<Value> {
        if matches!(value, Value::Int(_)) {
            Ok(value)
        } else {
            Err(interp.err(start, "定长列表的段修饰符目前只支持整数元素"))
        }
    }

    fn err(&self, start: usize, message: impl Into<String>) -> RuntimeError {
        // start 是 token 下标，转成字节偏移再算行号
        let byte = self
            .tokens
            .get(start)
            .map(|t| t.start)
            .unwrap_or_else(|| self.tokens.last().map(|t| t.start).unwrap_or(0));
        RuntimeError {
            line: line_of(self.src, byte),
            message: message.into(),
        }
    }

    /// 记一步并检查预算。**两套互不累加的计数器**（0031 D9.3）：
    ///
    /// - 段外（`partition_depth == 0`）：计 `steps`，与改造前那一个全局 `usize` 完全同义；
    /// - 段内（`partition_depth > 0`）：计 `part_steps`，**每段从零开始**（见 run_partition）。
    ///
    /// 为什么不是"段步数合并回全局"：`4 parts × 每段 300 万步` 合计 1200 万，
    /// 任何跨段累加的量都会在 1200 万处重新误报死循环——那正是本次要修掉的东西；
    /// 反过来，把段步数回灌 `steps` 也会让**后续的非分区代码**替前面所有段还账，
    /// 于是"今天能跑完的程序"变成"今天报错"。两套计数器各自独立，才同时满足
    /// 「非分区逐个字节不变」与「每段独立预算」。
    /// 这也与 P2 的目标形态一致：并行时段跑在各自线程、各自一个解释器实例上，
    /// 本来就不存在"把各段步数合并成一个总数"这件事。
    ///
    /// 报错文案、行号（0）与判定边界（> step_limit()）保持原样。
    fn tick(&mut self) -> R<()> {
        // 0031 D6：分区循环的**总预算**（不是分阶段预算）。取「设了 timeout 才有这一支」
        // 的形状：`None` 时不调用 `Instant::now()`，非 timeout 程序的热路径零成本。
        // 取消点就放在这里，与「执行步数超限」同一处、同一形状（line: 0 的运行期致命错误）。
        if let Some(deadline) = self.partition_deadline
            && std::time::Instant::now() >= deadline
        {
            return Err(RuntimeError {
                line: 0,
                message: "分区循环超时（见 0031 D6）".into(),
            });
        }
        // 两套计数器互不累加，各自套用同一个 step_limit()。
        let over = if self.partition_depth > 0 {
            self.part_steps += 1;
            self.part_steps > step_limit()
        } else {
            self.steps += 1;
            self.steps > step_limit()
        };
        if over {
            return Err(RuntimeError {
                line: 0,
                message: "执行步数超限（疑似死循环）".into(),
            });
        }
        Ok(())
    }

    /// 进入作用域：优先复用池里的空作用域，避免每轮循环都分配。
    fn push_scope(&mut self) {
        let mut scope = self.scope_pool.pop().unwrap_or_default();
        scope.clear();
        self.scopes.push(scope);
    }

    /// 用一组绑定进入作用域（switch 分支的模式绑定用）。
    fn push_scope_with(&mut self, pairs: Vec<(String, Binding)>) {
        self.scopes.push(scope_from(pairs));
    }

    /// 离开作用域：清空后归还池里。
    fn pop_scope(&mut self) {
        if let Some(mut scope) = self.scopes.pop() {
            scope.clear();
            if self.scope_pool.len() < 64 {
                self.scope_pool.push(scope);
            }
        }
    }

    fn lookup(&self, name: &str) -> Option<Value> {
        for scope in self.scopes.iter().rev() {
            if let Some(b) = scope.get(name) {
                return Some(b.value.clone());
            }
        }
        None
    }

    /// 带缓存的读取：命中过的最内层变量直接取下标，不再扫名字。
    fn lookup_cached(&mut self, name: &str) -> Option<Value> {
        if let Some((cached, index)) = &self.last_hit {
            if &**cached == name {
                if let Some(scope) = self.scopes.last() {
                    if let Some((key, binding)) = scope.entries.get(*index) {
                        if &**key == name {
                            return Some(binding.value.clone());
                        }
                    }
                }
            }
        }
        let hit = {
            let mut found = None;
            if let Some(scope) = self.scopes.last() {
                if let Some(index) = scope
                    .entries
                    .iter()
                    .rposition(|(key, _)| &**key == name)
                {
                    found = Some((scope.entries[index].0.clone(), index, scope.entries[index].1.value.clone()));
                }
            }
            found
        };
        if let Some((key, index, value)) = hit {
            self.last_hit = Some((key, index));
            return Some(value);
        }
        self.lookup(name)
    }

    fn assign(&mut self, name: &str, value: Value, start: usize) -> R<()> {
        for (index, scope) in self.scopes.iter_mut().enumerate().rev() {
            if let Some(b) = scope.get_mut(name) {
                // 闭包按值捕获环境，改它只会改副本——静默无效比报错更糟
                if let Some(depth) = self.closure_env_depth {
                    if index < depth {
                        return Err(self.err(
                            start,
                            format!("闭包不能修改外层绑定 {name}；要共享状态请用 Cell"),
                        ));
                    }
                }
                if !b.mutable {
                    return Err(self.err(start, format!("{name} 是不可变绑定")));
                }
                b.value = value;
                return Ok(());
            }
        }
        Err(self.err(start, format!("未定义的变量 {name}")))
    }

    fn bind(&mut self, name: &str, value: Value, mutable: bool) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(rent(name), Binding { value, mutable });
        }
    }

    /// 解构绑定：把一个值按模式拆开，逐个写进当前作用域（见 0004「元组」）。
    ///
    /// 最简单的层级结构：Pattern 包装 → Tuple → 元素（Name / 嵌套 Tuple / `_`）。
    /// 元素个数不匹配在**编译期**就该被 check 报掉；这里是运行期兜底（右值来自
    /// 函数调用时长度只有运行期才知道），必须是明确错误而不是静默截断。
    fn bind_pattern(
        &mut self,
        pattern: &Node,
        value: Value,
        mutable: bool,
        start: usize,
    ) -> R<()> {
        match pattern.kind {
            // Pattern 只是包装一层，真正形态在子节点
            NodeKind::Pattern => match pattern.children.first() {
                Some(inner) => {
                    let inner = inner.clone();
                    self.bind_pattern(&inner, value, mutable, start)
                }
                None => Err(self.err(start, "解构模式为空")),
            },
            NodeKind::Wildcard => Ok(()),
            NodeKind::Name => {
                let name = pattern.text.clone().unwrap_or_default();
                self.bind(&name, value, mutable);
                Ok(())
            }
            NodeKind::Tuple => {
                let Value::Tuple(items) = value else {
                    return Err(self.err(
                        start,
                        format!(
                            "元组解构的右值必须是元组，得到 {value}（写成 (a, b) = … 时右侧必须是元组）"
                        ),
                    ));
                };
                let expected = pattern.children.len();
                if items.len() != expected {
                    return Err(self.err(
                        start,
                        format!(
                            "元组解构的元素个数不匹配：模式期望 {expected} 个，右值给出 {} 个",
                            items.len()
                        ),
                    ));
                }
                let elements = pattern.children.clone();
                for (element, item) in elements.iter().zip(items) {
                    self.bind_pattern(element, item, mutable, start)?;
                }
                Ok(())
            }
            // 字面量模式 / 调用模式在第一阶段没有定义：明确拒绝，不静默跳过
            other => Err(self.err(
                start,
                format!("解构模式只支持名字与嵌套元组，这里是 {}", other.as_str()),
            )),
        }
    }

    /// `$name(args)$` 的展开：形参换成实参语法，宏体局部改名（见 0027）。
    fn expand_macro(&mut self, node: &Node) -> R<Value> {
        if self.expand_depth >= crate::meta::MACRO_MAX_DEPTH {
            return Err(self.err(node.start, crate::meta::macro_depth_message()));
        }
        let (name, actual) = crate::meta::macro_call_parts(node)
            .map_err(|message| self.err(node.start, message))?;
        let Some(def) = self.macros.get(&name).cloned() else {
            return Err(self.err(node.start, format!("未定义的宏 {name}")));
        };
        // 形参替换 + 宏体局部改名（共享规则见 meta.rs）
        self.expansion_seq += 1;
        let expanded = crate::meta::expand(&def, &actual, &format!("${}", self.expansion_seq))
            .map_err(|message| self.err(node.start, message))?;
        // ADR 0041 §8.6：宏展开产出的 `|>` 必须再经过同一糖化路径；类型 / 导入别名
        // 上下文取**整个程序**，展开片段自己看不到顶层类型与 import。
        let (expanded, pipe_errors) =
            crate::pipe::sugar_with_program(&expanded, self.program_root, &crate::symbols::SymbolTable::default());
        if let Some(error) = pipe_errors.first() {
            return Err(self.err(error.start, error.message.clone()));
        }
        self.expand_depth += 1;
        let result = self.exec_stmt(&expanded);
        self.expand_depth -= 1;
        match result? {
            Flow::Value(value) => Ok(value),
            Flow::Return(value) => {
                self.early_return = Some(value.clone());
                Ok(value)
            }
            Flow::Break | Flow::Continue => Ok(Value::Unit),
        }
    }
    /// comptime 块的求值：按节点缓存，块内禁止 IO（见 0026）。
    fn eval_comptime(&mut self, node: &Node) -> R<Value> {
        // 哈希只持有极短时间：查到就 clone 出去，锁不跨语句（与 value.rs 的
        // lock_list / lock_cell 同一个纪律）。
        if let Some(cached) = self.cached_comptime(node.start) {
            return Ok(cached);
        }
        let saved = self.in_comptime;
        self.in_comptime = true;
        let result = node
            .children
            .iter()
            .find(|c| matches!(c.kind, NodeKind::Block | NodeKind::ExprStmt))
            .map(|body| self.exec_stmt(body))
            .unwrap_or(Ok(Flow::Value(Value::Unit)));
        self.in_comptime = saved;
        let value = match result? {
            Flow::Value(v) => v,
            Flow::Return(v) => v,
            Flow::Break | Flow::Continue => Value::Unit,
        };
        self.cache_comptime(node.start, value.clone());
        Ok(value)
    }
    /// comptime 块内禁止 IO（见 0026）。
    fn forbid_io_in_comptime(&self, start: usize, what: &str) -> R<()> {
        if self.in_comptime {
            return Err(self.err(
                start,
                format!("comptime 块内不能执行 IO：{what}（见 0026）"),
            ));
        }
        Ok(())
    }
    fn exec_stmt(&mut self, node: &Node) -> R<Flow> {
        self.tick()?;
        match node.kind {
            // 解构声明 `var (a, b) = (1, 2)`：先求一次右值，再逐个绑定
            NodeKind::Decl if node.text.is_none() => {
                let pattern = node
                    .children
                    .iter()
                    .find(|c| c.kind == NodeKind::Pattern)
                    .ok_or_else(|| self.err(node.start, "解构声明缺少模式"))?;
                let keyword = self
                    .tokens
                    .get(node.start)
                    .map(|t| t.text(self.src).to_string())
                    .unwrap_or_default();
                let mutable = keyword == "var";
                let value_node = node.children.iter().rev().find(|c| {
                    !matches!(
                        c.kind,
                        NodeKind::Pattern
                            | NodeKind::Type
                            | NodeKind::TypeNullable
                            | NodeKind::DecoratedType
                    )
                });
                let value = match value_node {
                    Some(expr) => self.eval(expr)?,
                    // 没有初值的解构声明没有意义（解构就是把右值拆开）
                    None => {
                        return Err(self.err(node.start, "解构声明缺少初值（右边必须是元组）"))
                    }
                };
                self.bind_pattern(pattern, value, mutable, node.start)?;
                Ok(Flow::Value(Value::Unit))
            }
            NodeKind::Decl => {
                let name = node.text.clone().unwrap_or_default();
                let keyword = self
                    .tokens
                    .get(node.start)
                    .map(|t| t.text(self.src).to_string())
                    .unwrap_or_default();
                let mutable = keyword == "var";
                let value = match node.children.last() {
                    Some(last)
                        if !matches!(
                            last.kind,
                            NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                        ) =>
                    {
                        // 标注是 `Json.parse` 的目标类型来源；只作用于这一个表达式。
                        let saved = self.expected.take();
                        self.expected = ExpectedType::annotation_of(node);
                        let result = self.eval(last);
                        self.expected = saved;
                        result?
                    }
                    _ => Value::Null,
                };
                self.bind(&name, value, mutable);
                Ok(Flow::Value(Value::Unit))
            }
            NodeKind::ExprStmt if node.text.as_deref() == Some("break") => Ok(Flow::Break),
            NodeKind::ExprStmt if node.text.as_deref() == Some("continue") => Ok(Flow::Continue),
            NodeKind::ExprStmt => match node.children.first() {
                Some(expr) => {
                    if let NodeKind::Unary = expr.kind {
                        if expr.text.as_deref() == Some("return") {
                            let value = match expr.children.first() {
                                Some(inner) => self.eval(inner)?,
                                None => Value::Unit,
                            };
                            return Ok(Flow::Return(value));
                        }
                    }
                    Ok(Flow::Value(self.eval(expr)?))
                }
                None => Ok(Flow::Value(Value::Unit)),
            },
            NodeKind::Block => self.exec_block(node),
            NodeKind::Switch => self.eval_switch(node).map(Flow::Value),
            NodeKind::If => self.exec_if(node),
            NodeKind::While => self.exec_while(node),
            // comptime { ... }：同一次运行内只求值一次，块内禁止 IO（见 0026）
            NodeKind::Macro if node.text.is_none() => {
                let value = self.eval_comptime(node)?;
                Ok(Flow::Value(value))
            }
            NodeKind::Macro => Ok(Flow::Value(Value::Unit)),
            NodeKind::For => self.exec_for(node),
            // `view` 是保留语法：不能像普通声明那样静默跳过。
            NodeKind::View => Err(self.err(node.start, crate::check::RESERVED_VIEW_MESSAGE)),
            // 声明类节点在解释器里没有运行时效果，直接跳过
            NodeKind::Fn
            | NodeKind::Class
            | NodeKind::Interface
            | NodeKind::Record
            | NodeKind::TypeAlias
            | NodeKind::Import
            | NodeKind::Test
            | NodeKind::Namespace
            | NodeKind::Using
            | NodeKind::Extend
            | NodeKind::DecorationSet
            | NodeKind::Transaction => Ok(Flow::Value(Value::Unit)),
            // 其余节点按表达式求值（switch 分支体可能是裸表达式）
            _ => self.eval(node).map(Flow::Value),
        }
    }

    fn exec_block(&mut self, node: &Node) -> R<Flow> {
        // 没有声明的块不需要作用域：空作用域对语义无影响，但每轮循环都是一笔分配
        if !self.scoped_blocks.contains(&node.start) {
            let mut last = Value::Unit;
            for stmt in &node.children {
                if let Some(value) = self.early_return.take() {
                    return Ok(Flow::Return(value));
                }
                match self.exec_stmt(stmt)? {
                    Flow::Value(v) => last = v,
                    Flow::Return(v) => return Ok(Flow::Return(v)),
                    Flow::Break => return Ok(Flow::Break),
                    Flow::Continue => return Ok(Flow::Continue),
                }
            }
            // `?` 在最后一条语句里短路（例如 `x? |> f`）：early_return 必须在这里
            // 结账成 Flow::Return，不能泄漏给调用方的下一个求值点。
            if let Some(value) = self.early_return.take() {
                return Ok(Flow::Return(value));
            }
            return Ok(Flow::Value(last));
        }
        self.push_scope();
        let mut last = Value::Unit;
        for stmt in &node.children {
            if let Some(value) = self.early_return.take() {
                self.pop_scope();
                return Ok(Flow::Return(value));
            }
            match self.exec_stmt(stmt) {
                Ok(Flow::Value(v)) => last = v,
                Ok(Flow::Return(v)) => {
                    self.pop_scope();
                    return Ok(Flow::Return(v));
                }
                Ok(Flow::Break) => {
                    self.pop_scope();
                    return Ok(Flow::Break);
                }
                Ok(Flow::Continue) => {
                    self.pop_scope();
                    return Ok(Flow::Continue);
                }
                Err(e) => {
                    self.pop_scope();
                    return Err(e);
                }
            }
        }
        self.pop_scope();
        if let Some(value) = self.early_return.take() {
            return Ok(Flow::Return(value));
        }
        Ok(Flow::Value(last))
    }

    fn eval_switch(&mut self, node: &Node) -> R<Value> {
        // 外层标注（如 `let tree: Json = switch ...`）只作用于被匹配值，
        // 不能泄漏到分支体里——分支体里的 `Json.parse` 可能期望别的目标类型。
        let saved = self.expected.take();
        let scrutinee = match node.children.first() {
            Some(s) => {
                self.expected = saved.clone();
                let value = self.eval(s);
                self.expected = saved;
                value?
            }
            None => return Ok(Value::Unit),
        };
        let Some(body) = node.children.iter().find(|c| c.kind == NodeKind::Block) else {
            return Err(self.err(node.start, "switch 缺少分支"));
        };
        for arm in &body.children {
            if arm.kind != NodeKind::Binary || arm.children.len() < 2 {
                continue;
            }
            let pattern = &arm.children[0];
            if let Some(bindings) = self.match_pattern(pattern, &scrutinee)? {
                self.push_scope_with(bindings.into_iter().collect());
                let result = self.exec_stmt(&arm.children[1]);
                self.pop_scope();
                return match result? {
                    Flow::Value(v) => Ok(v),
                    Flow::Return(v) => Ok(v),
                    _ => Ok(Value::Unit),
                };
            }
        }
        Err(self.err(node.start, "switch 没有匹配到任何分支"))
    }

    fn match_pattern(
        &mut self,
        pattern: &Node,
        value: &Value,
    ) -> R<Option<HashMap<String, Binding>>> {
        match pattern.kind {
            NodeKind::Wildcard => return Ok(Some(HashMap::new())),
            NodeKind::Pattern => {
                let children: Vec<&Node> = pattern.children.iter().collect();
                if children.len() > 1 {
                    // 元组模式：按位置匹配列表
                    // 快照：下面是逐层递归 match_pattern，不能持锁。
                    let Some(items) = value.as_list() else {
                        return Ok(None);
                    };
                    if items.len() != children.len() {
                        return Ok(None);
                    }
                    let mut bindings = HashMap::new();
                    for (child, item) in children.iter().zip(items.iter()) {
                        match self.match_pattern(child, item)? {
                            Some(more) => bindings.extend(more),
                            None => return Ok(None),
                        }
                    }
                    return Ok(Some(bindings));
                }
                let Some(inner) = pattern.children.first() else {
                    return Ok(Some(HashMap::new()));
                };
                return self.match_pattern(inner, value);
            }
            NodeKind::Name => {
                let name = pattern.text.clone().unwrap_or_default();
                if name == "JsonNull" {
                    return Ok(match value {
                        Value::Json(tree) if matches!(**tree, crate::json::Json::Null) => {
                            Some(HashMap::new())
                        }
                        _ => None,
                    });
                }
                if self.variants.contains(&name) {
                    return Ok(if *value == Value::Variant(name) {
                        Some(HashMap::new())
                    } else {
                        None
                    });
                }
                // 小写名字视为绑定
                let mut bindings = HashMap::new();
                bindings.insert(
                    name,
                    Binding {
                        value: value.clone(),
                        mutable: false,
                    },
                );
                Ok(Some(bindings))
            }
            NodeKind::DotName => {
                // 模式位置的 `.name` 是**常量模式**，不是绑定：它比较的对象就是
                // DotName 表达式的值（去前导点的文本，`.debug` ⇒ `"debug"`）。
                // 未登记的成员也照样按常量比较，不要求先登记成变体（见 0004）。
                let name = pattern.text.clone().unwrap_or_default();
                Ok(if *value == Value::Str(name) {
                    Some(HashMap::new())
                } else {
                    None
                })
            }
            NodeKind::Call => {
                let callee = pattern.children.first().map(|c| c.text.clone().unwrap_or_default());
                let payload = pattern
                    .children
                    .iter()
                    .skip(1)
                    .find(|c| c.kind == NodeKind::Param)
                    .and_then(|p| p.children.first());
                let Some(payload_pattern) = payload else {
                    return Ok(None);
                };
                let inner = match (callee.as_deref(), value) {
                    (Some("Ok"), Value::Ok(inner)) => inner.as_ref().clone(),
                    (Some("Err"), Value::Err(inner)) => inner.as_ref().clone(),
                    // Json 的封闭 union：解构出的载荷是该节点（容器即其载荷）。
                    (Some("JsonBool"), Value::Json(tree)) => match **tree {
                        crate::json::Json::Bool(b) => Value::Bool(b),
                        _ => return Ok(None),
                    },
                    (Some("JsonNumber"), Value::Json(tree)) => match **tree {
                        crate::json::Json::Num(n) => number_value(n),
                        _ => return Ok(None),
                    },
                    (Some("JsonString"), Value::Json(tree)) => match &**tree {
                        crate::json::Json::Str(s) => Value::Str(s.clone()),
                        _ => return Ok(None),
                    },
                    (Some("JsonObject"), Value::Json(tree))
                        if matches!(**tree, crate::json::Json::Obj(_)) =>
                    {
                        value.clone()
                    }
                    (Some("JsonArray"), Value::Json(tree))
                        if matches!(**tree, crate::json::Json::Arr(_)) =>
                    {
                        value.clone()
                    }
                    _ => return Ok(None),
                };
                return self.match_pattern(payload_pattern, &inner);
            }
            NodeKind::Literal => {
                let literal = self.literal(pattern)?;
                Ok(if literal == *value {
                    Some(HashMap::new())
                } else {
                    None
                })
            }
            // 字节串模式：按**内容**比较（与 `==` 同口径，见 ADR 0044 D1）
            NodeKind::BytesLiteral => {
                let literal = self.bytes_literal(pattern)?;
                Ok(if literal == *value {
                    Some(HashMap::new())
                } else {
                    None
                })
            }
            _ => Ok(None),
        }
    }

    fn exec_if(&mut self, node: &Node) -> R<Flow> {
        let cond = match node.children.first() {
            Some(c) => c,
            None => return Ok(Flow::Value(Value::Unit)),
        };
        let cond_value = self.eval(cond)?;
        let taken = cond_value.truthy().ok_or_else(|| self.err(cond.start, "if 条件不是布尔值"))?;
        let branches: Vec<&Node> = node.children.iter().skip(1).collect();
        // then 分支是第一个非条件子节点，else 是第二个
        if taken {
            if let Some(then_branch) = branches.first() {
                return self.exec_stmt(then_branch);
            }
            Ok(Flow::Value(Value::Unit))
        } else if let Some(else_branch) = branches.get(1) {
            self.exec_stmt(else_branch)
        } else {
            Ok(Flow::Value(Value::Unit))
        }
    }

    fn exec_while(&mut self, node: &Node) -> R<Flow> {
        let Some(cond) = node.children.first() else {
            return Ok(Flow::Value(Value::Unit));
        };
        let Some(body) = node.children.last() else {
            return Ok(Flow::Value(Value::Unit));
        };
        while self.eval(cond)?.truthy().unwrap_or(false) {
            self.tick()?;
            match self.exec_stmt(body)? {
                Flow::Return(v) => return Ok(Flow::Return(v)),
                Flow::Break => break,
                _ => {}
            }
        }
        Ok(Flow::Value(Value::Unit))
    }

    fn exec_for(&mut self, node: &Node) -> R<Flow> {
        let clauses: Vec<&Node> = node
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::ForClause)
            .collect();
        let body = node
            .children
            .iter()
            .find(|c| c.kind == NodeKind::Block || c.kind == NodeKind::ExprStmt);
        if clauses.is_empty() {
            return Ok(Flow::Value(Value::Unit));
        }
        self.run_clauses(&clauses, 0, body)
    }

    fn run_clauses(&mut self, clauses: &[&Node], index: usize, body: Option<&Node>) -> R<Flow> {
        let clause = clauses[index];
        let pattern = match clause.children.first() {
            Some(p) if p.kind == NodeKind::Pattern => p,
            _ => return Ok(Flow::Value(Value::Unit)),
        };
        let iterable = match clause.children.get(1) {
            Some(i) => i,
            None => return Ok(Flow::Value(Value::Unit)),
        };
        // 分区循环：`for i, x in E with N parts`（0004:38-42 / 0005:83 / 0031 D7.1）。
        // 必须先于"区间热路径"判定：分区循环要按段切分，不能走单计数器的普通迭代。
        if let Some(partition) = clause.children.iter().find(|c| c.kind == NodeKind::Partition) {
            return self.run_partition(partition, iterable, pattern, clauses, index, body);
        }
        // 区间是热路径：不能把 0..1000000 展开成一百万个 Value 再遍历
        if let Some((lo, end)) = self.range_bounds(iterable)? {
            let bindings: Vec<String> = pattern
                .children
                .iter()
                .filter_map(|c| c.text.clone())
                .collect();
            let name = match bindings.as_slice() {
                [single] => single.clone(),
                _ => return self.run_range_with_items(lo, end, &bindings, clauses, index, body),
            };
            self.push_scope();
            let mut result = Flow::Value(Value::Unit);
            let mut counter = lo;
            // 驻留名只取一次：每轮都查一次 thread-local 哈希表是笔冤枉钱
            let interned = rent(&name);
            'outer: while counter < end {
                self.tick()?;
                {
                    let scope = self.scopes.last_mut().unwrap();
                    scope.insert(
                        interned.clone(),
                        Binding { value: Value::Int(counter as i128), mutable: false },
                    );
                }
                let step = if index + 1 < clauses.len() {
                    self.run_clauses(clauses, index + 1, body)?
                } else if let Some(b) = body {
                    self.exec_stmt(b)?
                } else {
                    Flow::Value(Value::Unit)
                };
                match step {
                    Flow::Return(v) => {
                        result = Flow::Return(v);
                        break 'outer;
                    }
                    Flow::Break => {
                        result = Flow::Value(Value::Unit);
                        break 'outer;
                    }
                    Flow::Value(_) | Flow::Continue => {}
                }
                counter += 1;
            }
            self.pop_scope();
            return Ok(result);
        }

        let items: Vec<(Option<usize>, Value)> = self.iterable(iterable)?;
        let bindings: Vec<String> = pattern
            .children
            .iter()
            .filter_map(|c| c.text.clone())
            .collect();

        self.push_scope();
        let mut result = Flow::Value(Value::Unit);
        'outer: for (idx, value) in items {
            self.tick()?;
            {
                let scope = self.scopes.last_mut().unwrap();
                if bindings.len() >= 2 {
                    scope.insert(
                        rent(&bindings[0]),
                        Binding { value: Value::Int(idx.unwrap_or(0) as i128), mutable: false },
                    );
                    scope.insert(rent(&bindings[1]), Binding { value, mutable: false });
                } else if let Some(name) = bindings.first() {
                    scope.insert(rent(name), Binding { value, mutable: false });
                }
            }
            let step = if index + 1 < clauses.len() {
                self.run_clauses(clauses, index + 1, body)?
            } else if let Some(b) = body {
                self.exec_stmt(b)?
            } else {
                Flow::Value(Value::Unit)
            };
            match step {
                Flow::Return(v) => {
                    result = Flow::Return(v);
                    break 'outer;
                }
                Flow::Break => {
                    result = Flow::Value(Value::Unit);
                    break 'outer;
                }
                Flow::Continue => continue,
                Flow::Value(_) => {}
            }
        }
        self.pop_scope();
        Ok(result)
    }

    /// 分区循环：`for i, x in E with N parts { … }`（0004:38-42 / 0005:83 / 0031 D7.1）。
    ///
    /// P1 只做语义、不引入并行（0031 D2）：段按段号**升序**顺序执行，段内保持原顺序。
    /// 段号从 0 开始；每一段是一个子作用域，`i` 是段号、`x` 是当前元素。
    fn run_partition(
        &mut self,
        partition: &Node,
        iterable: &Node,
        pattern: &Node,
        clauses: &[&Node],
        index: usize,
        body: Option<&Node>,
    ) -> R<Flow> {
        // 0031 D7.2：嵌套分区是编译期错误（check_partitions 报）。解释器仍然守住
        // 这条不变量——lint 没跑不等于可以静默做一件没有定义的事。
        if self.partition_depth > 0 {
            return Err(self.err(
                partition.start,
                "分区循环不能嵌套（见 0031 D7.2）",
            ));
        }
        let count_node = match partition.children.first() {
            Some(node) => node,
            None => return Err(self.err(partition.start, "with 之后缺少分区数")),
        };
        // 求值顺序：迭代表达式在 `with` 之前（0028 的"文本顺序 = 执行顺序"），
        // 所以先求 E、再求分区数。
        // 区间走端点（不展开），其它可迭代值走现成的序列
        let source = match self.range_bounds(iterable)? {
            Some((lo, end)) => {
                let len = if end > lo { (end - lo) as usize } else { 0 };
                PartSource::Range { lo, len }
            }
            None => PartSource::Items(self.iterable(iterable)?),
        };
        // 分区数是运行期表达式（`with n + 1 parts`）。字面量常量由 check 做编译期诊断；
        // 这里兜住动态算出 0 / 负数的情形，绝不允许静默退化成整循环。
        let parts = match self.eval(count_node)? {
            Value::Int(n) if n >= 1 => n as usize,
            // 文案与两个原生后端逐字节一致（三路 stderr 应当对得上）
            Value::Int(_) => {
                return Err(self.err(partition.start, "分区数必须 ≥ 1（见 0031）"))
            }
            other => {
                return Err(self.err(
                    partition.start,
                    format!("分区数必须是整数（见 0031），得到 {other}"),
                ))
            }
        };
        // 0031 D6：`timeout:` 是**整个循环的总预算**（与 0030 D7 的 fetch 同口径，
        // 不拆阶段）。求值顺序与文本顺序一致：E → N → timeout。
        //
        // 只有 `Some` 才动 `partition_deadline`——不带 timeout 的程序一个字节、
        // 一拍 tick 都不变（P2 第 4 步的硬约束）。
        let deadline = match partition.children.get(1) {
            Some(node) => {
                let value = self.eval(node)?;
                match &value {
                    Value::Record { name, .. } if name == "Duration" => {
                        let millis = match Self::field(&value, "millis") {
                            Value::Int(millis) => millis,
                            // 理论上进不来：duration_value 只有这一个字段且恒为整数。
                            _ => 0,
                        };
                        // 非正预算 = 预算已经用光（`Duration.seconds(0)` 同理），
                        // 第一拍 tick 就报超时；不静默当成「无预算」。
                        //
                        // 上限取 100 年：`Instant + Duration` 溢出会 panic，而几百年
                        // 的预算在语义上等于「永不超时」，夹紧只是把溢出变成无操作。
                        const MAX_TIMEOUT_MS: i128 = 100 * 365 * 24 * 60 * 60 * 1000;
                        let millis = millis.clamp(0, MAX_TIMEOUT_MS);
                        Some(
                            std::time::Instant::now()
                                + std::time::Duration::from_millis(millis as u64),
                        )
                    }
                    // 编译器通常已在 check 里拒掉；运行期兜底，绝不把非 Duration
                    // 静默当成 0（那会让本该有保护的循环变成立刻或永不超时）。
                    other => {
                        return Err(self.err(
                            node.start,
                            format!("分区循环的 timeout 必须是 Duration（见 0031 D6），得到 {other}"),
                        ))
                    }
                }
            }
            None => None,
        };
        let previous_deadline = self.partition_deadline;
        if let Some(deadline) = deadline {
            self.partition_deadline = Some(deadline);
        }
        let bindings: Vec<String> = pattern
            .children
            .iter()
            .filter_map(|c| c.text.clone())
            .collect();
        let bounds = partition_bounds(source.len(), parts);
        // 0031 P2 第 4 步：`--jobs>1` 且有不止一个段时走**有界线程池**。
        //
        // `jobs == 1`（默认值，也是所有测试 / `build` / 库调用方的路径）**不进这个
        // 分支**：下面的顺序循环与 P1 逐字节一致——这是 P2 的硬约束，不是尽量。
        // `parts == 1` 也没有并行的意义（一个段），同样留在顺序路径上。
        if self.jobs > 1 && parts > 1 {
            let result = self.run_partition_parallel(
                partition,
                &source,
                &bindings,
                clauses,
                index,
                body,
                bounds,
            );
            // 并行路径的段线程各自 fork 时抄走了同一个 deadline（见 fork_for_partition）；
            // 主实例这里把它恢复，避免预算泄漏到循环之后的非分区代码。
            self.partition_deadline = previous_deadline;
            return result;
        }
        // 段独立预算（0031 D9.3）：每段一个从零开始的计数器，段与段之间**不累加**，
        // 也不合并回全局的 `steps`——理由见 `tick()` 的注释。
        // 段内调用的函数同样计入当前段的预算（分区期间 partition_depth > 0）。
        let outer_depth = self.partition_depth;
        self.partition_depth = outer_depth + 1;
        self.push_scope();
        for (part, (start, size)) in bounds.into_iter().enumerate() {
            // 进入新的一段：预算清零。空段（len(E) < N 的靠后段）也清零，
            // 免得上一段剩下的余量被下一段继承（那等于又变回共享计数器）。
            self.part_steps = 0;
            // 空段（len(E) < N 时的靠后段）不执行循环体
            for offset in start..start + size {
                self.tick()?;
                {
                    let scope = self.scopes.last_mut().unwrap();
                    if bindings.len() >= 2 {
                        scope.insert(
                            rent(&bindings[0]),
                            Binding { value: Value::Int(part as i128), mutable: false },
                        );
                        scope.insert(
                            rent(&bindings[1]),
                            Binding { value: source.value_at(offset), mutable: false },
                        );
                    } else if let Some(name) = bindings.first() {
                        scope.insert(
                            rent(name),
                            Binding { value: source.value_at(offset), mutable: false },
                        );
                    }
                }
                let step = if index + 1 < clauses.len() {
                    self.run_clauses(clauses, index + 1, body)?
                } else if let Some(b) = body {
                    self.exec_stmt(b)?
                } else {
                    Flow::Value(Value::Unit)
                };
                match step {
                    // 0031 D7.2：分区体内的 return 也是编译期错误（check 报）。解释器
                    // 不退化成"提前离开整循环"——那等于在顺序执行下假装它有意义。
                    Flow::Return(_) => {
                        self.pop_scope();
                        self.partition_depth = outer_depth;
                        return Err(self.err(
                            body.map(|b| b.start).unwrap_or(partition.start),
                            "分区循环体内不能使用 return（见 0031 D7.2）：要提前结束就用 continue，或用分区序号索引的容器带出结果",
                        ));
                    }
                    // 0031 D7.2：分区体内的 break 是编译期错误（check 报）。这里也绝不
                    // 退化成"整循环 break"——那是此前最危险的静默假象。
                    Flow::Break => {
                        self.pop_scope();
                        self.partition_depth = outer_depth;
                        return Err(self.err(
                            body.map(|b| b.start).unwrap_or(partition.start),
                            "分区循环体内不能使用 break（见 0031 D7.2）；改用 continue 或提前 if",
                        ));
                    }
                    Flow::Value(_) | Flow::Continue => {}
                }
                // `?` 的短路走 early_return（见 eval 的 Postfix）；在段内同样没有可传播的目标
                if self.early_return.take().is_some() {
                    self.pop_scope();
                    self.partition_depth = outer_depth;
                    return Err(self.err(
                        body.map(|b| b.start).unwrap_or(partition.start),
                        "分区循环体内不能使用 ? 传播（见 0031 D7.2）：段内没有可传播的目标",
                    ));
                }
            }
        }
        self.pop_scope();
        self.partition_depth = outer_depth;
        // 离开分区循环：段预算废掉，后面的非分区代码回到全局计数器。
        // （前面几条错误返回路径不在这里清，因为它们都以 `return Err` 结束本次执行；
        //  照同一格式在每处补一句只会增加遗漏的机会。）
        self.part_steps = 0;
        // 0031 D6：离开分区循环，总预算随之作废（`previous_deadline` 在嵌套禁止的
        // 前提下恒为 None，仍按通用写法恢复，免得将来放开嵌套时留个洞）。
        self.partition_deadline = previous_deadline;
        // 段内没有可带出的值：结果只能通过以分区序号索引的容器 / Cell 带出（0031 D4）
        Ok(Flow::Value(Value::Unit))
    }

    /// comptime 缓存的一次查询（锁只在这一条语句里活着）。
    fn cached_comptime(&self, start: usize) -> Option<Value> {
        let cache = self.comptime_cache.lock().unwrap_or_else(|p| p.into_inner());
        cache.get(&start).cloned()
    }

    /// comptime 缓存的一次写入。
    fn cache_comptime(&self, start: usize, value: Value) {
        let mut cache = self.comptime_cache.lock().unwrap_or_else(|p| p.into_inner());
        cache.insert(start, value);
    }

    /// 从当前实例 fork 一个**段专用**的子解释器（0031 P2 第 4 步）。
    ///
    /// 为什么不是 `Interp::new(src, parsed)`：`new` 需要整棵 `ParseResult`，
    /// 而这里只拿得到已经登记好的表 + `&'a str` / `&'a [Token]`（两者都是 Copy 的
    /// 借用，直接抄进来即可，生命周期 `'a` 不变）。重新 `prepare` 一遍等于把整棵树
    /// 再走一次，纯浪费。
    ///
    /// 共享 / 私有分成三类，0031 D8.2a 的取舍写在下面：
    ///
    /// | 字段 | 处置 |
    /// |---|---|
    /// | 声明表（fns / classes / records / …） | **克隆**：只读的 AST 副本，无锁、无竞争 |
    /// | `typer` / `comptime_cache` | **`Arc` 共享**：只读 / 需要「整份程序只求值一次」 |
    /// | `scopes` | **克隆**（`Value` 的 `Arc` 句柄按引用共享，见 D7.3 (a) 做法） |
    /// | `closures` / `regexes` / `iters` | 克隆**前缀**：`Value::Closure(usize)` 等存的是下标，
    ///   不继承前缀的话段内调用外层闭包会报「无效的闭包」 |
    /// | `out` / `steps` / `part_steps` / 方法栈 | 每段私有，从零开始 |
    ///
    /// 段内新建的闭包 / 正则 / 迭代器**不回灌**主实例：D7.3 不允许把闭包这类
    /// 值跨段带出，回灌只会把子解释器的局部下标泄漏给主实例。
    fn fork_for_partition(&self, depth: usize) -> Interp<'a> {
        Interp {
            src: self.src,
            tokens: self.tokens,
            program_root: self.program_root,
            fns: self.fns.clone(),
            typer: std::sync::Arc::clone(&self.typer),
            records: self.records.clone(),
            variants: self.variants.clone(),
            // 前缀继承：下标必须跨实例可解释（见上面表格）
            closures: self.closures.clone(),
            regexes: self.regexes.clone(),
            iters: self.iters.clone(),
            classes: self.classes.clone(),
            class_field_types: self.class_field_types.clone(),
            class_construct_fields: self.class_construct_fields.clone(),
            interfaces: self.interfaces.clone(),
            implements: self.implements.clone(),
            extends: self.extends.clone(),
            extensions: self.extensions.clone(),
            early_return: None,
            // 捕获绑定：整体快照。`Value` 里的 List / Cell 是 `Arc` 句柄，
            // 所以这里复制的是**引用**，不是内容——正是 D7.3 要的 `sum[i]` / `Cell` 共享。
            scopes: self.scopes.clone(),
            scope_pool: Vec::new(),
            scoped_blocks: self.scoped_blocks.clone(),
            last_hit: None,
            in_comptime: false,
            closure_env_depth: None,
            comptime_cache: std::sync::Arc::clone(&self.comptime_cache),
            macros: self.macros.clone(),
            // 宏改名的序号与 hygiene 只在本段的局部名字里生效；段与段之间不共享
            // 作用域，所以各段从 0 开始不会撞名。
            expansion_seq: 0,
            partition_depth: depth,
            method_owner: Vec::new(),
            method_layer: Vec::new(),
            method_receiver: Vec::new(),
            method_fields: Vec::new(),
            expand_depth: 0,
            out: String::new(),
            steps: 0,
            part_steps: 0,
            expected: None,
            record_field_types: self.record_field_types.clone(),
            log_sinks: self.log_sinks.clone(),
            jobs: 1,
            // 0031 D6：总预算是**绝对时刻**，段线程必须看到同一个点（不是各自重新计时），
            // 所以直接抄 `Copy` 的 `Option<Instant>`，不按段重置。
            partition_deadline: self.partition_deadline,
        }
    }

    /// 有界线程池版的 `run_partition`（0031 P2 第 4 步）。
    ///
    /// 有界 = **每段一个线程、上限 `jobs`**，本循环内即起即收（`std::thread::scope`），
    /// 不跨分区循环复用、不引第三方线程池。段数 ≤ `self.jobs` 时就是 `parts` 个线程；
    /// 段数更多时按 `jobs` 分批（本版一次只跑 `jobs` 个，剩下的接上）。
    ///
    /// 三条 P1 禁令（`return` / `break` / `?`）在**写回之前**检查：段返回 Err 时
    /// 主实例的 `out` 与共享容器都没有被碰过——绝不能出现「报错了但 sum 改了一半」。
    fn run_partition_parallel(
        &mut self,
        partition: &Node,
        source: &PartSource,
        bindings: &[String],
        clauses: &[&Node],
        index: usize,
        body: Option<&Node>,
        bounds: Vec<(usize, usize)>,
    ) -> R<Flow> {
        // 这条分支只在 `partition_depth == 0` 时进入（嵌套分区是 check 的编译期错误，
        // 解释器也在 run_partition 入口守住），所以 `outer_depth` 恒为 0；仍按通用写法。
        let outer_depth = self.partition_depth;
        let depth = outer_depth + 1;
        let limit = self.jobs.max(1);
        // 段内报错的位置：与顺序版 `body.map(|b| b.start).unwrap_or(partition.start)`
        // 同一口径（循环体有块就用块的起点，否则退回 `with N parts` 那个节点）。
        let fallback_start = partition.start;
        // 每段的输出按**段号顺序**拼接：并行只改变「什么时候算完」，不改变
        // 「输出怎么写」。所以 `--jobs>1` 的输出与 `--jobs=1` 逐字节相同，
        // 比 0031:390 原来的「顺序不作保证」更强、也更有用（可复现优于不保证）。
        let mut outs: Vec<String> = vec![String::new(); bounds.len()];
        let mut first_error: Option<(usize, RuntimeError)> = None;
        // 分批：一次最多 limit 个线程在跑。
        let mut cursor = 0usize;
        while cursor < bounds.len() && first_error.is_none() {
            let end = (cursor + limit).min(bounds.len());
            // 先把这一批的子解释器**在主线程里**全部 fork 好：`fork_for_partition`
            // 要 `&self`，而下面 scope 的闭包是 `move` 的（它得整体接管 forks），
            // 不能在闭包里再回头借 `self`。
            let forks: Vec<(usize, usize, usize, Interp<'a>)> = (cursor..end)
                .map(|part| {
                    let (start, size) = bounds[part];
                    (part, start, size, self.fork_for_partition(depth))
                })
                .collect();
            // `results` 由 scope 闭包**返回**：闭包是 `move` 的，写进外部变量需要额外
            // 的共享句柄，不如让闭包的返回值直接带出来（也顺手保证「scope 结束后才读」）。
            let results: Vec<(usize, SegmentOutcome)> = {
                // `move` 闭包接管的都是 Copy 的借用 / 小标量（`forks` 是唯一被移走的
                // 有所有权的东西），`self` 不在其中——上面已经把需要的一切都取好了。
                std::thread::scope(move |scope| {
                    let mut results: Vec<(usize, SegmentOutcome)> =
                        Vec::with_capacity(forks.len());
                    let mut handles = Vec::with_capacity(forks.len());
                    for (part, start, size, mut sub) in forks {
                        // 用 Builder 而不是 scope.spawn：两件事都要显式给——
                        // 1) **栈大小**：解释器是深度递归的树遍历器，测试线程与
                        //    命令行解释器线程都是 8 MiB（main.rs 的 EVAL_STACK_SIZE），
                        //    新线程默认只有 2 MiB，递归型段会直接栈溢出；
                        // 2) 可失败的创建：线程数真的耗尽时返回 Err，而不是 panic
                        //    把整个 scope unwinding 掉、连带丢掉其它段的结果。
                        match std::thread::Builder::new()
                            .name(format!("henosis-part-{part}"))
                            .stack_size(PARTITION_STACK_SIZE)
                            .spawn_scoped(scope, move || {
                                let outcome = exec_partition_segment(
                                    &mut sub, part, start, size, source, bindings, clauses,
                                    index, body, fallback_start,
                                );
                                (part, outcome)
                            })
                        {
                            Ok(handle) => handles.push((part, handle)),
                            Err(error) => results.push((
                                part,
                                SegmentOutcome {
                                    out: String::new(),
                                    error: Some(RuntimeError {
                                        line: 0,
                                        message: format!("无法创建分区段线程: {error}"),
                                    }),
                                },
                            )),
                        }
                    }
                    for (spawned_part, handle) in handles {
                        match handle.join() {
                            Ok((part, outcome)) => results.push((part, outcome)),
                            // 段线程 panic：不吞、不伪装成正常退出（与 main.rs 对
                            // 解释器线程的口径一致）。这里转成运行期错误，让所有
                            // 段都 join 完再统一返回，而不是让 scope unwinding 把
                            // 其它段的结果一起丢掉。段号用**真正启动的那个**，
                            // 这样失败时的错误选段（取最小段号）仍然准确。
                            Err(_) => results.push((
                                spawned_part,
                                SegmentOutcome {
                                    out: String::new(),
                                    error: Some(RuntimeError {
                                        line: 0,
                                        message: "分区段执行时解释器内部 panic".into(),
                                    }),
                                },
                            )),
                        }
                    }
                    results
                })
            };
            // 收集本批结果：输出一律按段号落位（失败段的半截输出也算），
            // 错误则按段号取**第一个**——与 `--jobs=1` 的顺序版报同一个段、同一句话。
            for (part, outcome) in results {
                if let Some(slot) = outs.get_mut(part) {
                    *slot = outcome.out;
                }
                if let Some(error) = outcome.error {
                    let replace = match &first_error {
                        Some((existing, _)) => part < *existing,
                        None => true,
                    };
                    if replace {
                        first_error = Some((part, error));
                    }
                }
            }
            cursor = end;
        }
        // 有段失败：**不拼接任何输出**，直接返回该错误。
        //
        // 为什么不必对齐「失败段之前那些段的输出」：`eval::run` 在 Err 分支里丢弃
        // `interp.out`（main.rs 只把错误打到 stderr），所以顺序版段内失败时那些
        // 半截输出同样到不了 stdout。两边「都看不见」才是逐字节一致。
        if let Some((_, error)) = first_error {
            self.partition_depth = outer_depth;
            self.part_steps = 0;
            return Err(error);
        }
        // 全部成功：按**段号升序**接回主实例。并行只改变「什么时候算完」，
        // 不改变「输出怎么写」——所以 `--jobs=4` 的 stdout 与 `--jobs=1` 逐字节相同。
        for text in outs {
            self.out.push_str(&text);
        }
        self.partition_depth = outer_depth;
        self.part_steps = 0;
        Ok(Flow::Value(Value::Unit))
    }
}

/// 一段的执行结果：本段产生的输出 + 有没有出错。
///
/// 用 `Outcome<…>` 的形状而不是 `Result<String, RuntimeError>`：出错时**段号与
/// 输出都要保留**（调用方要按段号挑「最小的那个错误」，与 `--jobs=1` 报同一段）。
/// 失败段的输出最终会被整体丢弃（`run` 的错误路径本来就看不见 stdout），
/// 但保留它让这里不必为「成功 / 失败」写两条拼接路径。
struct SegmentOutcome {
    out: String,
    error: Option<RuntimeError>,
}

/// 执行分区循环的一整段（`--jobs>1` 的并行路径，0031 P2 第 4 步）。
///
/// `sub` 是 [`Interp::fork_for_partition`] 出来的段专用实例，捕获绑定已经灌好。
///
/// 与 P1 顺序版的对应关系逐条对齐：
///
/// - 段内顺序、`tick` 计数、`part_steps` 归零口径都相同；
/// - 三条 0031 D7.2 禁令（`return` / `break` / `?`）**一遇到就停**，
///   而不是等整段跑完——顺序版也是这么做的，两种执行器因此报同一个段、同一句话；
/// - 循环体不存在时（`for i, x in E with N parts` 没有块）与顺序版一样不出值；
/// - 出错时**已经产生的输出照样带回去**（见 [`SegmentOutcome`]）。
fn exec_partition_segment<'a>(
    sub: &mut Interp<'a>,
    part: usize,
    start: usize,
    size: usize,
    source: &PartSource,
    bindings: &[String],
    clauses: &[&Node],
    index: usize,
    body: Option<&Node>,
    fallback_start: usize,
) -> SegmentOutcome {
    let result = exec_partition_segment_inner(
        sub, part, start, size, source, bindings, clauses, index, body, fallback_start,
    );
    // 输出**先取出**再决定成败：失败段那半截输出同样要按段号顺序出现在结果里。
    let out = std::mem::take(&mut sub.out);
    SegmentOutcome { out, error: result.err() }
}

/// `exec_partition_segment` 的本体：可以自由用 `?` 早返回，输出由外层收。
fn exec_partition_segment_inner<'a>(
    sub: &mut Interp<'a>,
    part: usize,
    start: usize,
    size: usize,
    source: &PartSource,
    bindings: &[String],
    clauses: &[&Node],
    index: usize,
    body: Option<&Node>,
    fallback_start: usize,
) -> R<()> {
    // 段内预算从零开始（0031 D9.3）：每段一个独立计数器，段与段不累加。
    sub.part_steps = 0;
    sub.push_scope();
    let forbidden_start = body.map(|b| b.start).unwrap_or(fallback_start);
    for offset in start..start + size {
        sub.tick()?;
        {
            let scope = sub.scopes.last_mut().unwrap();
            if bindings.len() >= 2 {
                scope.insert(
                    rent(&bindings[0]),
                    Binding { value: Value::Int(part as i128), mutable: false },
                );
                scope.insert(
                    rent(&bindings[1]),
                    Binding { value: source.value_at(offset), mutable: false },
                );
            } else if let Some(name) = bindings.first() {
                scope.insert(
                    rent(name),
                    Binding { value: source.value_at(offset), mutable: false },
                );
            }
        }
        let step = if index + 1 < clauses.len() {
            sub.run_clauses(clauses, index + 1, body)?
        } else if let Some(b) = body {
            sub.exec_stmt(b)?
        } else {
            Flow::Value(Value::Unit)
        };
        match step {
            // 0031 D7.2：分区体内的 return / break 是编译期错误（check 报）。
            // 解释器在这里守住同一条线——文案与顺序版**逐字相同**。
            Flow::Return(_) => {
                return Err(sub.err(
                    forbidden_start,
                    "分区循环体内不能使用 return（见 0031 D7.2）：要提前结束就用 continue，或用分区序号索引的容器带出结果",
                ));
            }
            Flow::Break => {
                return Err(sub.err(
                    forbidden_start,
                    "分区循环体内不能使用 break（见 0031 D7.2）；改用 continue 或提前 if",
                ));
            }
            Flow::Value(_) | Flow::Continue => {}
        }
        // `?` 的短路走 early_return：段内同样没有可传播的目标。
        if sub.early_return.take().is_some() {
            return Err(sub.err(
                forbidden_start,
                "分区循环体内不能使用 ? 传播（见 0031 D7.2）：段内没有可传播的目标",
            ));
        }
    }
    // 段结束：作用域不必还池（子解释器随线程一起丢弃）。
    sub.pop_scope();
    Ok(())
}

// 段执行的两个自由函数（`exec_partition_segment*`）与 `SegmentOutcome` 定义在
// impl 块之外：它们是**线程入口**，不碰 `&mut self` 之外的任何实例状态，
// 放在 impl 里只会让「它是不是方法」这一点含糊。impl 在下面重新打开——
// 与 `struct ParentMethod` 夹在两个 impl 之间是同一个写法。
impl<'a> Interp<'a> {
    /// 若迭代表达式是 `a..b` / `a...b`，返回半开区间端点；否则 None。
    fn node_span(node: &Node) -> usize {
        node.start
    }

    /// 多绑定的区间迭代：`for i, x in 0..n` 的序号来自分区，不能走计数器快路。
    fn run_range_with_items(
        &mut self,
        lo: i128,
        end: i128,
        bindings: &[String],
        clauses: &[&Node],
        index: usize,
        body: Option<&Node>,
    ) -> R<Flow> {
        let items: Vec<(Option<usize>, Value)> = (lo..end)
            .enumerate()
            .map(|(i, value)| (Some(i), Value::Int(value)))
            .collect();
        self.push_scope();
        let mut result = Flow::Value(Value::Unit);
        'outer: for (idx, value) in items {
            self.tick()?;
            {
                let scope = self.scopes.last_mut().unwrap();
                if bindings.len() >= 2 {
                    scope.insert(
                        rent(&bindings[0]),
                        Binding { value: Value::Int(idx.unwrap_or(0) as i128), mutable: false },
                    );
                    scope.insert(rent(&bindings[1]), Binding { value, mutable: false });
                } else if let Some(name) = bindings.first() {
                    scope.insert(rent(name), Binding { value, mutable: false });
                }
            }
            let step = if index + 1 < clauses.len() {
                self.run_clauses(clauses, index + 1, body)?
            } else if let Some(b) = body {
                self.exec_stmt(b)?
            } else {
                Flow::Value(Value::Unit)
            };
            match step {
                Flow::Return(v) => {
                    result = Flow::Return(v);
                    break 'outer;
                }
                Flow::Break => {
                    result = Flow::Value(Value::Unit);
                    break 'outer;
                }
                Flow::Value(_) | Flow::Continue => {}
            }
        }
        self.pop_scope();
        Ok(result)
    }

    /// 区间端点的求值（不展开成列表）。
    fn range_bounds(&mut self, node: &Node) -> R<Option<(i128, i128)>> {
        if node.kind != NodeKind::Binary {
            return Ok(None);
        }
        if !matches!(node.text.as_deref(), Some("..") | Some("...")) {
            return Ok(None);
        }
        let lo = self.eval(&node.children[0])?;
        let hi = self.eval(&node.children[1])?;
        let (Value::Int(lo), Value::Int(hi)) = (lo, hi) else {
            return Err(self.err(node.start, "区间端点必须是整数"));
        };
        let end = if node.text.as_deref() == Some("...") {
            hi + 1
        } else {
            hi
        };
        Ok(Some((lo, end)))
    }

    fn iterable(&mut self, node: &Node) -> R<Vec<(Option<usize>, Value)>> {
        if node.kind == NodeKind::Binary {
            match node.text.as_deref() {
                Some("..") | Some("...") => {
                    let lo = self.eval(&node.children[0])?;
                    let hi = self.eval(&node.children[1])?;
                    let (Value::Int(lo), Value::Int(hi)) = (lo, hi) else {
                        return Err(self.err(node.start, "区间端点必须是整数"));
                    };
                    let inclusive = node.text.as_deref() == Some("...");
                    let end = if inclusive { hi + 1 } else { hi };
                    let mut items = Vec::new();
                    let mut i = lo;
                    while i < end {
                        items.push((None, Value::Int(i)));
                        i += 1;
                    }
                    return Ok(items);
                }
                _ => {}
            }
        }
        match self.eval(node)? {
            Value::Iter(index) => {
                let items = self.drain_iter(index, node.start)?;
                Ok(items
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (Some(i), v))
                    .collect())
            }
            Value::List(shared) => {
                // 快照先落地，锁不跨语句（后面还要逐元素构造枚举对）。
                // 这里 scrutinee 是**求值出来的 owned Value**，所以取 `&shared`。
                let items: Vec<Value> = crate::value::lock_list(&shared).clone();
                Ok(items
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (Some(i), v))
                    .collect())
            }
            Value::Str(s) => Ok(s
                .chars()
                .enumerate()
                .map(|(i, c)| (Some(i), Value::Str(c.to_string())))
                .collect()),
            _ => Err(self.err(node.start, "for 的迭代表达式不是可迭代值")),
        }
    }

    fn eval(&mut self, node: &Node) -> R<Value> {
        self.tick()?;
        match node.kind {
            NodeKind::Literal => self.literal(node),
            // 字节串字面量（ADR 0044 D2）：`b"…"` → `Value::Bytes`
            NodeKind::BytesLiteral => self.bytes_literal(node),
            NodeKind::Name => {
                let name = node.text.clone().unwrap_or_default();
                if matches!(name.as_str(), "true" | "false" | "null") {
                    return Ok(match name.as_str() {
                        "true" => Value::Bool(true),
                        "false" => Value::Bool(false),
                        _ => Value::Null,
                    });
                }
                if let Some(value) = self.lookup(&name) {
                    return Ok(value);
                }
                if self.variants.contains(&name) {
                    return Ok(Value::Variant(name));
                }
                // 函数当值：`let f = add`。与下降路径同一套拒绝规则（重载 / 入口 main）。
                if let Some(value) = self.function_value(&name, node.start)? {
                    return Ok(value);
                }
                Err(self.err(node.start, format!("未定义的变量 {name}")))
            }
            NodeKind::Unary => self.eval_unary(node),
            NodeKind::Binary => self.eval_binary(node),
            NodeKind::SwitchExpr | NodeKind::Switch => self.eval_switch(node),
            NodeKind::IfExpr => self.exec_if(node).map(|flow| match flow {
                Flow::Value(v) => v,
                Flow::Return(v) => v,
                _ => Value::Unit,
            }),
            NodeKind::Map => {
                let mut entries = Vec::new();
                for child in &node.children {
                    if child.kind == NodeKind::Binary && child.children.len() == 2 {
                        let key = self.eval(&child.children[0])?;
                        let value = self.eval(&child.children[1])?;
                        entries.push((key, value));
                    }
                }
                Ok(Value::Map(entries))
            }
            NodeKind::ListFill => {
                // 结构错误（重复 / started 后缀不是列表字面量 / 缺初值）是编译期错误，
                // 解释器同样要在求值前拒绝（`henosis run` 也不看 parse 的 diags）。
                if let Some(message) = crate::parser::list_fill_error(node) {
                    return Err(self.err(node.start, message));
                }
                let length = match node.children.first() {
                    Some(child) => self.eval(child)?,
                    None => {
                        return Err(self.err(node.start, "定长列表缺少长度表达式"))
                    }
                };
                let count = match length {
                    Value::Int(n) if n >= 0 => n as usize,
                    Value::Int(n) => {
                        return Err(self.err(node.start, format!("定长列表长度不能为负: {n}")))
                    }
                    other => {
                        return Err(self.err(
                            node.start,
                            format!("定长列表长度必须是整数，得到 {other}"),
                        ))
                    }
                };
                // 段修饰符（0038）：filled / started / ended。判据是 node.text 的标签表，
                // 与 children[1..] 一一对应（parser::list_fill_tags）。
                let tags = crate::parser::list_fill_tags(node);
                if tags.is_empty() {
                    // 元素类型未知时按 Integer 的零值填充（见 0004「定长空列表」）
                    return Ok(Value::list(vec![Value::Int(0); count]));
                }
                // 只有 `filled with` 时保持 0028 的既有语义：初值可以是任意
                // **非引用**值（Boolean 列表也在用这条），不受段修饰符的整数限制。
                if tags.len() == 1 && tags[0] == "filled" {
                    let Some(seed_node) = node.children.get(1) else {
                        return Err(self.err(node.start, "filled with 缺少初值表达式"));
                    };
                    let seed = self.eval(seed_node)?;
                    if matches!(seed, Value::List(_) | Value::Map(_) | Value::Record { .. }) {
                        return Err(self.err(
                            seed_node.start,
                            "filled with 的初值是引用类型，所有槽会共享同一个对象；\n                                     需要独立副本请写 filled with <值>.clone()".to_string(),
                        ));
                    }
                    return Ok(Value::list(vec![seed; count]));
                }
                // 段修饰符（0038）：按**书写顺序**依次执行每个修饰符，后写覆盖先写
                // （ADR 第二节）。带副作用的元素表达式因此按源码顺序求值——这也是
                // 两个后端的发射顺序，三路的副作用次序相同。
                //
                // 边界判据是「**这一次写入**是否超过容量」：两次写入各自不越界、
                // 加起来超过容量**不是**错误（后写只是为了覆盖先写，见 ADR 第三节）。
                // 必须带行号——报错位置是列表起点所在行（node.start），与两个后端
                // 生成的 hi_runtime_error(line, …) 同口径。
                let mut items = vec![Value::Int(0); count];
                for (tag, child) in tags.iter().zip(node.children.iter().skip(1)) {
                    match *tag {
                        "filled" => {
                            let seed = self.eval(child)?;
                            if matches!(seed, Value::List(_) | Value::Map(_) | Value::Record { .. })
                            {
                                return Err(self.err(
                                    child.start,
                                    "filled with 的初值是引用类型，所有槽会共享同一个对象；\n                                     需要独立副本请写 filled with <值>.clone()".to_string(),
                                ));
                            }
                            let seed = Self::segment_element(seed, child.start, self)?;
                            // 全填：顺序模型下它执行时不知道后面还有没有
                            // started / ended，所以只能是不依赖上下文的「全填」。
                            for slot in items.iter_mut() {
                                *slot = seed.clone();
                            }
                        }
                        "started" | "ended" => {
                            let mut values = Vec::new();
                            for item in &child.children {
                                let value = self.eval(item)?;
                                let value = Self::segment_element(value, item.start, self)?;
                                values.push(value);
                            }
                            if values.len() > count {
                                return Err(self.err(
                                    node.start,
                                    format!("定长列表的 {tag} with 写入超过容量"),
                                ));
                            }
                            if *tag == "started" {
                                for (index, value) in values.into_iter().enumerate() {
                                    items[index] = value;
                                }
                            } else {
                                let offset = count - values.len();
                                for (index, value) in values.into_iter().enumerate() {
                                    items[offset + index] = value;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Ok(Value::list(items))
            }
            NodeKind::List => {
                // 空槽 = 元素类型的零值（0004:46 / SYN-19）：Integer→0、Number→0.0、
                // Boolean→false、Text→""、可空类型→null。元素类型先从同组其它元素看，
                // 看不出来时按 Integer 的零值填（与定长列表 [ ... n ] 同一条兜底，
                // 0004:45）。早前这里一律填 null，于是 0005:85 的 `sum[i] += x`
                // 直接报「+ 需要数值或字符串」——空槽在算术里根本用不了。
                // 求值仍然严格按文本顺序左到右（0028），空槽只是占位、没有副作用，
                // 所以先按序求出非空槽元素，再据此决定零值，最后插回原位。
                let mut evaluated: Vec<Option<Value>> = Vec::with_capacity(node.children.len());
                let mut zero: Option<Value> = None;
                for child in &node.children {
                    if child.kind == NodeKind::Hole {
                        evaluated.push(None);
                        continue;
                    }
                    let value = self.eval(child)?;
                    zero.get_or_insert_with(|| match &value {
                        Value::Int(_) => Value::Int(0),
                        Value::Float(_) => Value::Float(0.0),
                        Value::Bool(_) => Value::Bool(false),
                        Value::Str(_) => Value::Str(String::new()),
                        // 其余类型（列表 / 记录 / Map / 闭包…）没有有意义的零值，
                        // 按 0004:45 的兜底走 Integer 的零值
                        _ => Value::Int(0),
                    });
                    evaluated.push(Some(value));
                }
                let zero = zero.unwrap_or(Value::Int(0));
                Ok(Value::list(
                    evaluated.into_iter().map(|slot| slot.unwrap_or_else(|| zero.clone())).collect(),
                ))
            }
            // 表达式层的 `then`（见 0028「二·补」）：
            //   A then B  ≡  { let __t = A; B; __t }
            // 即求左并把值留住 → 执行右（值丢弃、副作用生效）→ 返回左的值。
            // 铁律是左先于右；右侧的值在这里立刻 drop（Rc 归零即释放），左值继续带着走。
            NodeKind::Then => {
                let left = node
                    .children
                    .first()
                    .ok_or_else(|| self.err(node.start, "then 缺少左操作数"))?;
                let right = node
                    .children
                    .get(1)
                    .ok_or_else(|| self.err(node.start, "then 缺少右操作数"))?;
                let value = self.eval(left)?;
                drop(self.eval(right)?);
                Ok(value)
            }
            // `expect error { … }`：块内必须抛错（docs/stdlib/std/test.md）。
            //
            // 「抛错」两条判据：解释器抛 `RuntimeError`，或块的值是 `Err`——后者是
            // `Integer.parse("zz")` 这类 Result 错误值，它不会自己中断执行，但在
            // 「期望出错」这个语义下它就是错误。通过返回 Unit；没抛错则本次求值本身
            // 失败，于是 `henosis test` 天然把它计入该用例的失败数（那一层只看 Err）。
            NodeKind::Expect => {
                let Some(block) = node.children.first() else {
                    return Err(self.err(node.start, "expect error 缺少块"));
                };
                if block.kind != NodeKind::Block {
                    return Err(self.err(
                        node.start,
                        "expect error 后面必须是 { … } 块（docs/stdlib/std/test.md）",
                    ));
                }
                // 吞掉块内错误 = 通过。但作用域必须回到进入前：`exec_for` 等循环在
                // 错误路径上靠 `?` 早退，push 出去的作用域不会自己弹出。
                let saved_depth = self.scopes.len();
                let saved_early = self.early_return.take();
                let result = self.exec_stmt(block);
                self.scopes.truncate(saved_depth);
                self.early_return = saved_early;
                match result {
                    Err(_) => Ok(Value::Unit),
                    Ok(Flow::Return(Value::Err(_))) => Ok(Value::Unit),
                    Ok(Flow::Value(Value::Err(_))) => Ok(Value::Unit),
                    Ok(_) => Err(self.err(
                        node.start,
                        "expect error 失败：块内没有抛出错误（期望抛错，实际正常结束）",
                    )),
                }
            }
            NodeKind::Index => {
                // 解释器**永远不 panic**：解析器给什么形状的树都要能处理。
                // 下标节点约定是「接收者 + 索引」两个子节点，但**解析失败**时
                // （典型是索引表达式解析不出来）解析器仍会造出一个只有接收者的
                // `Index`——这里若直接 `children[1]` 就是越界 panic
                // （`index out of bounds: the len is 1 but the index is 1`），
                // 解释器线程整个死掉。改成明确报错：形状不对是**运行期错误**，
                // 不是进程崩。
                let target = node
                    .children
                    .first()
                    .ok_or_else(|| self.err(node.start, "下标缺少接收者"))?;
                let index = node
                    .children
                    .get(1)
                    .ok_or_else(|| self.err(node.start, "下标缺少索引"))?;
                let target = self.eval(target)?;
                let index = self.eval(index)?;
                match (target, index) {
                    (Value::List(shared), Value::Int(i)) => {
                        // 只取一格，但同样让锁在语句内结束（clone 出的元素可能被再打印）。
                        let found = crate::value::lock_list(&shared).get(i as usize).cloned();
                        found.ok_or_else(|| self.err(node.start, format!("下标越界: {i}")))
                    }
                    // 元组下标：负下标与越界都是**运行时错误**，绝不返回 null
                    // （元组长度的意义在类型里，越界就是写错了）
                    (Value::Tuple(items), Value::Int(i)) => {
                        if i < 0 {
                            return Err(self.err(
                                node.start,
                                format!("元组下标越界: {i}（元组长度 {}）", items.len()),
                            ));
                        }
                        items.get(i as usize).cloned().ok_or_else(|| {
                            self.err(
                                node.start,
                                format!("元组下标越界: {i}（元组长度 {}）", items.len()),
                            )
                        })
                    }
                    // 元组不可变：读可以，写必须是明确错误（见 0004「元组」）
                    (Value::Tuple(_), other) => Err(self.err(
                        node.start,
                        format!("元组下标必须是整数，得到 {other}"),
                    )),
                    // 字节串下标：`b[i]` 取第 i 个字节，返回 Integer（0–255）。
                    // 越界 / 负下标是**运行期错误**（带行号，与 List 同口径，见 ADR 0044 D1）。
                    (Value::Bytes(bytes), Value::Int(i)) => {
                        if i < 0 || i as usize >= bytes.len() {
                            return Err(self.err(
                                node.start,
                                format!("字节下标越界: {i}（长度 {}）", bytes.len()),
                            ));
                        }
                        Ok(Value::Int(bytes[i as usize] as i128))
                    }
                    (Value::Bytes(_), other) => Err(self.err(
                        node.start,
                        format!("字节下标必须是整数，得到 {other}"),
                    )),
                    _ => Err(self.err(node.start, "只支持列表下标")),
                }
            }
            // `(a, b)` 构造元组：逐元素求值，左到右（与 List 同一求值顺序，见 0028）
            NodeKind::Tuple => {
                let mut items = Vec::with_capacity(node.children.len());
                for child in &node.children {
                    items.push(self.eval(child)?);
                }
                Ok(Value::Tuple(items))
            }
            NodeKind::Call => self.eval_call(node),
            NodeKind::DotName => Ok(Value::Str(node.text.clone().unwrap_or_default())),
            NodeKind::Postfix => {
                let inner = match node.children.first() {
                    Some(c) => self.eval(c)?,
                    None => return Ok(Value::Unit),
                };
                match inner {
                    Value::Ok(v) => Ok(*v),
                    Value::Err(e) => {
                        self.early_return = Some(Value::Err(e));
                        Ok(Value::Unit)
                    }
                    Value::Null => {
                        self.early_return = Some(Value::Null);
                        Ok(Value::Unit)
                    }
                    other => Ok(other),
                }
            }
            NodeKind::Member => self.member_property(node),
            // $name(args)$：宏调用（见 0027）
            NodeKind::MacroCall => self.expand_macro(node),
            // comptime { ... } 作为表达式（见 0026）
            NodeKind::Macro if node.text.is_none() => self.eval_comptime(node),
            // quote { ... }：产出语法片段的源码文本（见 0026）
            NodeKind::Quote => {
                let block = node
                    .children
                    .first()
                    .ok_or_else(|| self.err(node.start, "quote 缺少内容"))?;
                // 渲染规则只有一份：C / LLVM 后端调用同一个函数（见 meta.rs）
                let inner = crate::meta::quote_text(self.src, self.tokens, block);
                Ok(Value::Ast(inner.to_string()))
            }
            NodeKind::Lambda => {
                let params = node
                    .children
                    .iter()
                    .filter(|c| c.kind == NodeKind::Param)
                    .filter_map(|p| p.text.clone())
                    .collect();
                let body = match body_of(node) {
                    Some(b) => b.clone(),
                    None => return Err(self.err(node.start, "lambda 缺少函数体")),
                };
                self.closures.push(ClosureDef {
                    params,
                    body,
                    env: self.scopes.clone(),
                });
                Ok(Value::Closure(self.closures.len() - 1))
            }
            _ => Err(self.err(node.start, "该表达式在解释器中尚未实现")),
        }
    }

    fn literal(&mut self, node: &Node) -> R<Value> {
        let mut text = node.text.clone().unwrap_or_default();
        // 原始字符串：\u{1} 前缀标记，不做转义与插值
        if let Some(rest) = text.strip_prefix('\u{1}') {
            return Ok(Value::Str(rest.to_string()));
        }
        match text.as_str() {
            "true" => return Ok(Value::Bool(true)),
            "false" => return Ok(Value::Bool(false)),
            "null" => return Ok(Value::Null),
            _ => {}
        }
        if text.starts_with('"') {
            // 定界符与转义只有一份实现（`lexer::string_body` / `lexer::decode_escapes`），
            // MIR 下降走的是同一条路——以前这里 `trim_end_matches('"')` 会把
            // `"a\""` 的两个引号一起剥掉，末尾变成孤立反斜杠。
            //
            // 有没有插值看**原文**：`"\{x}"` 解码后是 `{x}`，但它是字面花括号。
            let body = crate::lexer::string_body(&text);
            if crate::lexer::has_interpolation(body) {
                return self.interpolate(body, node.start);
            }
            return Ok(Value::Str(crate::lexer::decode_escapes(body)));
        }
        let cleaned = crate::lexer::clean_number_literal(&text);
        // 十六进制与十进制都走 lexer::parse_int_literal（与 lower.rs 同一份口径）。
        // 早前这里各写一份：十六进制分支把小写 b 当单位后缀 `replace` 掉
        // （`0xab` 于是算成 10 而不是 171），而 lower.rs 干脆不认十六进制。
        if crate::lexer::is_hex_number(&text) {
            return crate::lexer::parse_int_literal(&text)
                .map(Value::Int)
                .ok_or_else(|| self.err(node.start, format!("无法解析整数 {text}")));
        }
        if cleaned.contains('.') || cleaned.contains('e') || cleaned.contains('E') {
            return cleaned
                .parse::<f64>()
                .map(Value::Float)
                .map_err(|_| self.err(node.start, format!("无法解析数值 {text}")));
        }
        crate::lexer::parse_int_literal(&text)
            .map(Value::Int)
            .ok_or_else(|| self.err(node.start, format!("无法解析整数 {text}")))
    }

    /// 字节串字面量 → `Value::Bytes`。
    ///
    /// 解码只有一份实现（`lexer::decode_bytes_literal`）：解释器与两个后端必须给出
    /// 同一串字节，非法转义在三路里都是同一个错误（ADR 0044 D2）。
    fn bytes_literal(&mut self, node: &Node) -> R<Value> {
        let text = node.text.clone().unwrap_or_default();
        match crate::lexer::decode_bytes_literal(&text) {
            Ok(bytes) => Ok(Value::Bytes(std::sync::Arc::from(bytes))),
            Err(message) => Err(self.err(node.start, message)),
        }
    }

    fn interpolate(&mut self, text: &str, start: usize) -> R<Value> {
        let mut out = String::new();
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            match chars[i] {
                '\\' if i + 1 < chars.len() => {
                    // 转义表只有一份（`lexer::escape_char`）：补上 `\r`，`\{` / `\}` 也归它。
                    // 早前这里是手写的三支，`\r` 落在 `other => other` 上——
                    // `"a\rb"` 在解释器里是字母 r，而两个后端是回车。
                    out.push(crate::lexer::escape_char(chars[i + 1]).unwrap_or(chars[i + 1]));
                    i += 2;
                }
                '{' => {
                    let mut j = i + 1;
                    let mut inner = String::new();
                    while j < chars.len() && chars[j] != '}' {
                        inner.push(chars[j]);
                        j += 1;
                    }
                    let value = self.eval_str(&inner, start)?;
                    out.push_str(&value.to_string());
                    i = j + 1;
                }
                c => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        Ok(Value::Str(out))
    }

    fn eval_str(&mut self, expr: &str, start: usize) -> R<Value> {
        let parsed = parse(expr);
        if let Some(diag) = parsed.diags.first() {
            return Err(self.err(start, format!("插值表达式有语法错误: {}", diag.message)));
        }
        let Some(first) = parsed.root.children.first() else {
            return Ok(Value::Unit);
        };
        match first.kind {
            NodeKind::ExprStmt => {
                if let Some(inner) = first.children.first() {
                    self.eval(inner)
                } else {
                    Ok(Value::Unit)
                }
            }
            _ => Err(self.err(start, "插值里只能是表达式")),
        }
    }

    fn eval_unary(&mut self, node: &Node) -> R<Value> {
        let op = node.text.clone().unwrap_or_default();
        let value = match node.children.first() {
            Some(inner) => self.eval(inner)?,
            None => Value::Unit,
        };
        match op.as_str() {
            "-" => match value {
                Value::Int(i) => Ok(Value::Int(-i)),
                Value::Float(f) => Ok(Value::Float(-f)),
                _ => Err(self.err(node.start, "一元 - 需要数值")),
            },
            // 只有 `not`：`!` 不是语言的一部分（0028 §三逻辑族没有符号别名），
            // 解析器已在 `unary` 里明确拒绝。这里留一臂 `!` 只会让「解释器比语言宽」
            // 死灰复燃——那正是本轮修掉的那个缺口。
            "not" => match value.truthy() {
                Some(b) => Ok(Value::Bool(!b)),
                None => Err(self.err(node.start, "not 需要布尔值")),
            },
            "~" | "bitnot" => match value {
                Value::Int(i) => Ok(Value::Int(!i)),
                _ => Err(self.err(node.start, "bitnot 需要整数")),
            },
            "assert" => {
                if value.truthy() == Some(true) {
                    Ok(value)
                } else {
                    Err(self.err(node.start, "断言失败"))
                }
            }
            "return" => Ok(value),
            other => Err(self.err(node.start, format!("未知一元运算符 {other}"))),
        }
    }

    fn eval_binary(&mut self, node: &Node) -> R<Value> {
        let op = node.text.clone().unwrap_or_default();
        // 赋值类是右结合的，且左侧不求值
        if matches!(op.as_str(), "=" | "+=" | "-=" | "*=" | "/=" | "%=") {
            return self.eval_assign(node, &op);
        }
        // 短路
        match op.as_str() {
            "and" => {
                let lhs = self.eval(&node.children[0])?;
                if lhs.truthy() == Some(false) {
                    return Ok(Value::Bool(false));
                }
                let rhs = self.eval(&node.children[1])?;
                return Ok(Value::Bool(rhs.truthy().unwrap_or(false)));
            }
            "or" => {
                let lhs = self.eval(&node.children[0])?;
                if lhs.truthy() == Some(true) {
                    return Ok(Value::Bool(true));
                }
                let rhs = self.eval(&node.children[1])?;
                return Ok(Value::Bool(rhs.truthy().unwrap_or(false)));
            }
            // 异或：不求值顺序有副作用问题，但不短路
            "xor" => {
                let lhs = self.eval(&node.children[0])?;
                let rhs = self.eval(&node.children[1])?;
                let (Some(a), Some(b)) = (lhs.truthy(), rhs.truthy()) else {
                    return Err(self.err(node.start, "xor 需要布尔操作数"));
                };
                return Ok(Value::Bool(a != b));
            }
            // 位运算：只接受整数
            "|" | "bitor" | "^" | "bitxor" | "&" | "bitand" | "<<" | "bitshl" | ">>" | "bitshr"
            | "mod" => {
                let lhs = self.eval(&node.children[0])?;
                let rhs = self.eval(&node.children[1])?;
                let (Value::Int(a), Value::Int(b)) = (&lhs, &rhs) else {
                    return Err(self.err(node.start, format!("{op} 需要整数操作数")));
                };
                let (a, b) = (*a, *b);
                let value = match op.as_str() {
                    "|" | "bitor" => a | b,
                    "^" | "bitxor" => a ^ b,
                    "&" | "bitand" => a & b,
                    "<<" | "bitshl" => {
                        if !(0..128).contains(&b) {
                            return Err(self.err(node.start, "移位次数必须在 0..128"));
                        }
                        a << b
                    }
                    ">>" | "bitshr" => {
                        if !(0..128).contains(&b) {
                            return Err(self.err(node.start, "移位次数必须在 0..128"));
                        }
                        a >> b
                    }
                    _ => {
                        if b == 0 {
                            return Err(self.err(node.start, "mod 的除数为 0"));
                        }
                        a % b
                    }
                };
                return Ok(Value::Int(value));
            }
            "when" => {
                // 后置 when：`stmt when cond` 是单语句 if 的糖
                let cond = self.eval(&node.children[1])?;
                if cond.truthy() != Some(true) {
                    return Ok(Value::Unit);
                }
                return self.eval(&node.children[0]);
            }
            "??" => {
                let lhs = self.eval(&node.children[0])?;
                if lhs == Value::Null {
                    return self.eval(&node.children[1]);
                }
                return Ok(lhs);
            }
            _ => {}
        }
        let lhs = self.eval(&node.children[0])?;
        let rhs = self.eval(&node.children[1])?;
        match op.as_str() {
            "is" => Ok(Value::Bool(lhs == rhs)),
            "is not" => Ok(Value::Bool(lhs != rhs)),
            "==" => Ok(Value::Bool(lhs == rhs)),
            "!=" => Ok(Value::Bool(lhs != rhs)),
            "<" | "<=" | ">" | ">=" => compare(&lhs, &rhs, &op, self, node.start),
            "+" => add(&lhs, &rhs, self, node.start),
            "-" | "*" | "/" | "%" | "**" => arith(&lhs, &rhs, &op, self, node.start),
            other => Err(self.err(node.start, format!("未知二元运算符 {other}"))),
        }
    }


    /// 入口约定：文件里定义了 `main` 就调用它（见 0004「省略关键字只允许用于 main」）。
    fn run_entry_main(&mut self) -> R<()> {
        let Some(main) = self
            .fns
            .get("main")
            .and_then(|declarations| declarations.first())
            .map(|(_, node)| node.clone())
        else {
            return Ok(());
        };
        if main.children.iter().any(|c| c.kind == NodeKind::Param) {
            return Err(self.err(
                main.start,
                "main 不能有形参（命令行参数另有约定，尚未实现）",
            ));
        }
        let Some(body) = body_of(&main) else {
            return Ok(());
        };
        self.push_scope();
        let result = self.exec_stmt(&body);
        self.pop_scope();
        match result {
            Ok(Flow::Return(_)) | Ok(_) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn eval_assign(&mut self, node: &Node, op: &str) -> R<Value> {
        let target = &node.children[0];
        // 索引赋值：xs[i] = v —— 只改变元素内容，不改变绑定
        if target.kind == NodeKind::Index {
            return self.eval_index_assign(node, target, op);
        }
        if target.kind != NodeKind::Name {
            return Err(self.err(
                node.start,
                "赋值目标只能是变量或列表元素（xs[i]）",
            ));
        }
        let name = target.text.as_deref().unwrap_or_default();
        let rhs = self.eval(&node.children[1])?;
        let value = if op == "=" {
            rhs
        } else {
            let current = self
                .lookup_cached(name)
                .ok_or_else(|| self.err(node.start, format!("未定义的变量 {name}")))?;
            let bin = &op[..op.len() - 1];
            match bin {
                "+" => add(&current, &rhs, self, node.start)?,
                "-" | "*" | "/" | "%" => arith(&current, &rhs, bin, self, node.start)?,
                _ => return Err(self.err(node.start, "未知复合赋值")),
            }
        };
        self.assign(name, value.clone(), node.start)?;
        Ok(value)
    }

    /// 索引赋值：只替换元素，绑定本身仍然遵守 let / var。
    fn eval_index_assign(&mut self, node: &Node, target: &Node, op: &str) -> R<Value> {
        let Some(base_node) = target.children.first() else {
            return Err(self.err(node.start, "下标赋值缺少目标"));
        };
        if base_node.kind != NodeKind::Name {
            return Err(self.err(
                node.start,
                "下标赋值只支持「变量[下标]」形式",
            ));
        }
        let name = base_node.text.clone().unwrap_or_default();
        let Some(index_node) = target.children.get(1) else {
            return Err(self.err(node.start, "下标赋值缺少下标"));
        };
        let index_value = self.eval(index_node)?;
        let Value::Int(index) = index_value else {
            return Err(self.err(node.start, "下标必须是整数"));
        };
        let rhs = self.eval(&node.children[1])?;

        let Some(target) = self.lookup(&name) else {
            return Err(self.err(node.start, format!("未定义的变量 {name}")));
        };
        // 元组不可变：`t[0] = 9` 必须是明确错误，而不是「不是列表」这种含糊说法。
        // 判定必须早于下面的 as_list 探测，否则会落到「不是列表或下标越界」。
        if matches!(target, Value::Tuple(_)) {
            return Err(self.err(
                node.start,
                format!("元组不可变，不能写 {name}[{index}]（见 0004「元组」）"),
            ));
        }
        // **只取一个元素，不克隆整表**。
        //
        // 这里以前写的是 `value.as_list()` —— 换成 `Arc<Mutex>` 之后，`as_list()`
        // 返回 owned `Vec<Value>`（快照），于是 `xs[i] = v` 每次写都**克隆整个列表**。
        // `examples/bench/heavy/03-list.henosis`（500 万元素、50 万次下标写）因此从
        // 「撞步数上限」退化到「算不完」——**性能退化不会让测试失败，只会让测试挂住**，
        // 这是最难察觉的一类回归。
        //
        // 锁内只做一次 `get(i).cloned()`：守卫活不过这条语句，也满足「不得持锁重入」。
        let Some(current) = self.lookup(&name).and_then(|value| {
            let Value::List(shared) = &value else {
                return None;
            };
            let items = crate::value::lock_list(shared);
            items.get(index.max(0) as usize).cloned()
        }) else {
            return Err(self.err(
                node.start,
                format!("{name} 不是列表或下标越界: {index}"),
            ));
        };
        if index < 0 {
            return Err(self.err(node.start, format!("下标越界: {index}")));
        }
        let value = if op == "=" {
            rhs
        } else {
            let bin = &op[..op.len() - 1];
            match bin {
                "+" => add(&current, &rhs, self, node.start)?,
                "-" | "*" | "/" | "%" => arith(&current, &rhs, bin, self, node.start)?,
                _ => return Err(self.err(node.start, "未知复合赋值")),
            }
        };
        // 列表是共享引用：直接改内容，所有别名都能看到
        //
        // **锁只活这一条语句**：右侧 `rhs` 在 2905 行就已经求值完（复合赋值也已在
        // 上面用 `current` 算好），锁内只剩一次写入；`drop` 把守卫显式收在最窄的
        // 作用域里，之后不会再有对同一列表的加锁动作。
        let Some(mut items) = target.as_list_mut() else {
            return Err(self.err(
                node.start,
                format!("{name} 不是列表，不能用下标赋值"),
            ));
        };
        items[index as usize] = value.clone();
        drop(items);
        Ok(value)
    }

    fn eval_call(&mut self, node: &Node) -> R<Value> {
        let callee = match node.children.first() {
            Some(c) => c,
            None => return Err(self.err(node.start, "调用缺少被调者")),
        };
        // `super.m(...)`：**必须在求值接收者之前拦截**——`super` 不是变量，
        // 走普通成员调用会在 `eval(Name super)` 处报「未定义的变量 super」。
        if callee.kind == NodeKind::Member {
            if let Some(base) = callee.children.first() {
                if base.kind == NodeKind::Name && base.text.as_deref() == Some("super") {
                    let label = callee.text.clone().unwrap_or_default();
                    let method_name = crate::overload::canonical_fn_name(
                        label.trim_start_matches("?.").trim_start_matches('.'),
                    );
                    return self.call_super(node, &method_name, &label);
                }
            }
        }
        if callee.kind == NodeKind::Member {
            // Type.member(...) —— 接收者是类型名时不求值，改为内建调用 "Type.member"
            if let Some(inner) = callee.children.first() {
                if inner.kind == NodeKind::Name {
                    let base = inner.text.clone().unwrap_or_default();
                    let label = callee.text.clone().unwrap_or_default();
                    // 调用点的成员名参与首字母折叠；命名空间段（base）保持原样。
                    let member = crate::overload::canonical_fn_name(
                        label.trim_start_matches("?.").trim_start_matches('.'),
                    );
                    let qualified = format!("{base}.{member}");
                    // Duration.of 只收命名实参：这里必须按参数名装配，走不到 args 列表
                    // （args 只有值、没有名字）。
                    if qualified == "Duration.of" {
                        return self.duration_of_call(node);
                    }
                    // Logger（Log.bind 的产物）的 .log 有命名实参 level: / fields:，
                    // 必须在实参列表被求值成"只有值"之前按参数名装配（见 log.md 函数表）。
                    if member == "log" && !self.classes.contains_key("Logger") {
                        if let Some(Value::Record { name, fields }) = self.lookup(&base) {
                            if name == "Logger" {
                                let bound = fields
                                    .iter()
                                    .find(|(field, _)| field == "fields")
                                    .map(|(_, value)| value.clone())
                                    .unwrap_or(Value::Map(Vec::new()));
                                return self.logger_log(node, &bound);
                            }
                        }
                    }
                    // **接收者是值时必须先求接收者，再从左到右求显式实参**（ADR 0041 §5.1）。
                    // 早前这里先求 args、后求 `self.eval(inner)`：`xs.get(arg())` 里
                    // arg() 改了 xs 之后才取接收者，解释器给出新值，C / LLVM 给出旧值。
                    // 类型名 / 标准库门面没有绑定，继续走下面的静态分支。
                    let receiver_first = self.lookup(&base).is_some();
                    let receiver = if receiver_first {
                        let value = self.eval(inner)?;
                        if self.early_return.is_some() {
                            return Ok(Value::Unit);
                        }
                        Some(value)
                    } else {
                        None
                    };
                    let mut args = Vec::new();
                    for arg in node.children.iter().skip(1) {
                        if arg.kind == NodeKind::Param {
                            if let Some(value) = arg.children.first() {
                                args.push(self.eval(value)?);
                                // `?` 在实参里短路：不再调用外层函数，early_return 留给语句边界。
                                if self.early_return.is_some() {
                                    return Ok(Value::Unit);
                                }
                            }
                        }
                    }
                    self.reject_fn_value_args(&args, node.start)?;
                    if let Some(receiver) = receiver {
                        if let Value::Record { name: type_name, fields } = &receiver {
                            if let Some(method) = self.find_method(type_name, &member) {
                                let fields = fields.clone();
                                // owner 是**接收者声明的类型**（实例上的 name），不是方法定义处：
                                // 继承来的方法执行时 `super` 要跳过的是「调用者看到的这一层」。
                                let owner = type_name.clone();
                                return self.call_method(&owner, &method, fields, args, node.start);
                            }
                        }
                        return match self.call_builtin(&receiver, &member, &args, node.start)? {
                            Some(v) => Ok(v),
                            None => Err(self.err(node.start, format!("未实现的方法 {label}"))),
                        };
                    }
                    match self.call_global(&qualified, &args, node.start)? {
                        Some(v) => return Ok(v),
                        None => {}
                    }
                    // 落到普通成员调用：先查类方法，再查内建
                    let receiver = self.eval(inner)?;
                    if self.early_return.is_some() {
                        return Ok(Value::Unit);
                    }
                    if let Value::Record { name: type_name, fields } = &receiver {
                        if let Some(method) = self.find_method(type_name, &member) {
                            let fields = fields.clone();
                            let owner = type_name.clone();
                            return self.call_method(&owner, &method, fields, args, node.start);
                        }
                    }
                    return match self.call_builtin(&receiver, &member, &args, node.start)? {
                        Some(v) => Ok(v),
                        None => Err(self.err(node.start, format!("未实现的方法 {label}"))),
                    };
                }
            }
            let receiver = match callee.children.first() {
                Some(r) => self.eval(r)?,
                None => return Err(self.err(node.start, "成员调用缺少接收者")),
            };
            if self.early_return.is_some() {
                return Ok(Value::Unit);
            }
            let label = callee.text.clone().unwrap_or_default();
            let name = crate::overload::canonical_fn_name(
                label.trim_start_matches("?.").trim_start_matches('.'),
            );
            // Logger（Log.bind 的产物）的 .log 有命名实参 level: / fields:，
            // 必须在实参列表被求值成"只有值"之前按参数名装配（见 log.md 函数表）。
            if let Value::Record { name: type_name, fields: state } = &receiver {
                if type_name == "Logger" && name == "log" && !self.classes.contains_key("Logger") {
                    let bound = state
                        .iter()
                        .find(|(field, _)| field == "fields")
                        .map(|(_, value)| value.clone())
                        .unwrap_or(Value::Map(Vec::new()));
                    return self.logger_log(node, &bound);
                }
            }
            let mut args = Vec::new();
            for arg in node.children.iter().skip(1) {
                if arg.kind == NodeKind::Param {
                    if let Some(value) = arg.children.first() {
                        args.push(self.eval(value)?);
                        if self.early_return.is_some() {
                            return Ok(Value::Unit);
                        }
                    }
                }
            }
            self.reject_fn_value_args(&args, node.start)?;
            if let Value::Record { name: type_name, fields } = &receiver {
                if let Some(method) = self.find_method(type_name, &name) {
                    let fields = fields.clone();
                    let owner = type_name.clone();
                    return self.call_method(&owner, &method, fields, args, node.start);
                }
            }
            return match self.call_builtin(&receiver, &name, &args, node.start)? {
                Some(v) => Ok(v),
                None => Err(self.err(node.start, format!("未实现的方法 {label}"))),
            };
        }
        if callee.kind != NodeKind::Name {
            return Err(self.err(node.start, "目前只支持按名调用"));
        }
        let name = callee.text.clone().unwrap_or_default();
        // Type.member(...) 形式：把接收者名字并进被调者名
        let name = match callee.children.first() {
            Some(inner) if inner.kind == NodeKind::Name => {
                let base = inner.text.clone().unwrap_or_default();
                if self.classes.contains_key(&base) || self.records.contains_key(&base) {
                    name
                } else {
                    format!("{base}.{name}")
                }
            }
            _ => name,
        };
        // 函数值调用：`let f = add` 之后 `f(1, 2)` 应该与 `add(1, 2)` 完全同一条路径。
        // 把被调名换成函数值里记下的那个名字，后面的构造器 / 内建 / 用户函数分派
        // 就都原样生效——这也是 `Value::Fn` 里存名字而不是存函数体的原因。
        let name = match self.lookup(&name) {
            Some(Value::Fn(target)) => target,
            _ => name,
        };
        // 内建 net 记录（Url / Header / Request / Response / Tls / NetError）的构造：
        // 按字段名装配，缺字段为 null（0030 D5.1）。用户声明同名 record 时让位。
        if let Some(fields) = crate::net::constructor_fields(&name) {
            if !self.records.contains_key(&name) && !self.classes.contains_key(&name) {
                // 重复命名实参：与原生后端同一判据（check::align_args 的 Duplicate）拒绝。
                // 不再「全部求值后取第一个」——那样被丢弃实参的副作用次数三路不一致
                // （net-review B2）。
                let mut seen: Vec<&str> = Vec::new();
                for arg in node.children.iter().skip(1) {
                    if arg.kind != NodeKind::Param {
                        continue;
                    }
                    let Some(field) = arg.text.as_deref() else {
                        continue;
                    };
                    if seen.contains(&field) {
                        return Err(self.err(
                            arg.start,
                            crate::check::align_message(
                                &name,
                                &crate::check::AlignError::Duplicate(field.to_string()),
                            ),
                        ));
                    }
                    seen.push(field);
                }
                let mut values: Vec<(String, Value)> = Vec::new();
                for arg in node.children.iter().skip(1) {
                    if arg.kind != NodeKind::Param {
                        continue;
                    }
                    let Some(field) = arg.text.clone() else {
                        continue;
                    };
                    if !fields.contains(&field.as_str()) {
                        return Err(self.err(arg.start, format!("{name} 没有字段 {field}")));
                    }
                    let value = match arg.children.first() {
                        Some(expr) => self.eval(expr)?,
                        None => Value::Null,
                    };
                    values.push((field, value));
                }
                return Ok(crate::net::construct(&name, &values));
            }
        }
        // 实参**只在这里求值一次**：类与 record 的构造分支直接消费这批值。
        //
        // 以前两个构造分支各自又跑了一遍 `self.eval(expr)`，带副作用的构造实参
        // 于是在解释器里执行两次（`P(next())` 的自增跑两回），而两个原生后端
        // 只执行一次——又一处「三路在同一份源码上不同结果」。
        //
        // 没有表达式的 `Param`（正常语法构造不出）按 null 占位，保证下标与
        // `arg_nodes` 一一对应：构造分支要用位置索引去查这些值。
        let arg_nodes: Vec<&Node> = node
            .children
            .iter()
            .skip(1)
            .filter(|arg| arg.kind == NodeKind::Param)
            .collect();
        let mut args: Vec<Value> = Vec::with_capacity(arg_nodes.len());
        for arg in &arg_nodes {
            args.push(match arg.children.first() {
                Some(expr) => self.eval(expr)?,
                None => Value::Null,
            });
            // `x? |> f` 糖化成 `f(x?)`：实参里的 `?` 短路后不得再调用 f。
            if self.early_return.is_some() {
                return Ok(Value::Unit);
            }
        }
        if let Some(methods) = self.classes.get(&name).cloned() {
            // 构造实参按**声明顺序的字段**落位：位置实参填下一个未占用的字段、
            // 命名实参按名字落位，两者可以混用。
            //
            // 判据是 `check::align_args` —— 函数调用（同文件 `call_user_fn`）与
            // 下降阶段（`lower.rs` 给两个原生后端重排构造实参）用的是**同一份**。
            //
            // 以前这里把每个实参的 `arg.text` 直接当字段名：位置实参根本没有名字，
            // 于是造出一个名字为空串的字段，方法体读 `x` 报「未定义的变量 x」——
            // 而两个后端在同一份源码上给 `1` / `2`。**「解释器是语义基准」的前提
            // 在这里反过来被破坏了**：留着它，修好之后有人会以为是两个后端错了。
            // 落位顺序是**父类链的字段在前、自己的字段在后**（同名只留祖先那一格），
            // 与 `Mir::layout_fields` 同一份规则——两个后端按这份顺序发结构体。
            let order = self.class_layout_fields(&name);
            // 「自己声明的字段」才允许缺实参补零；继承字段缺实参要走 `inherit_fields`
            // 的明确报错（parser 把 `extends Base(...)` 的实参整个丢掉，补零就会把
            // `age: 3` 静默吞成 0——那正是那条用例在防的静默错值）。
            let own_names: std::collections::HashSet<String> = self
                .class_construct_fields
                .get(&name)
                .map(|own| own.iter().map(|(field, _)| field.clone()).collect())
                .unwrap_or_default();
            let arg_names: Vec<Option<&str>> =
                arg_nodes.iter().map(|arg| arg.text.as_deref()).collect();
            // 构造字段没有默认值：没给的字段在两个后端里都是**零初始化**，所以
            // `required` 是 0、每个格子都当「有默认值」——缺的格子走
            // `zero_of_declared`，而不是 `AlignError::TooFew`。
            // （写成 required = total 会把 `P(x: 1)` 这种只给一部分字段的既有写法
            // 变成 TooFew 报错；那条语义不归这次修复改。）
            let signature = crate::check::Signature {
                required: 0,
                total: order.len(),
                names: order.iter().map(|(field, _)| field.clone()).collect(),
                has_default: vec![true; order.len()],
            };
            let slots = match crate::check::align_args(&signature, &arg_names) {
                Ok(slots) => slots,
                Err(error) => {
                    return Err(self.err(node.start, crate::check::align_message(&name, &error)));
                }
            };
            let mut fields: Vec<(String, Value)> = Vec::with_capacity(order.len());
            for (index, (field, ty)) in order.iter().enumerate() {
                match slots[index] {
                    // 类型标注优先：声明为 Number / Decimal 的字段用浮点承载
                    Some(position) => fields.push((
                        field.clone(),
                        Self::coerce_declared(args[position].clone(), ty),
                    )),
                    // 自己声明的字段：缺实参按声明类型补零（两个后端零初始化）。
                    None if own_names.contains(field) => {
                        fields.push((field.clone(), zero_of_declared(ty)));
                    }
                    // 继承字段：不补零，缺实参由 `inherit_fields` 明确报错。
                    None => {}
                }
            }
            let _ = methods;
            // 父类字段：`class Dog(...) extends Animal(name: name)` 的父类构造字段
            // 按父类链**从最上层往下**补齐——子类同名实参覆盖父类的（见 inherit_fields）。
            let fields = self.inherit_fields(&name, fields)?;
            return Ok(Value::Record { name, fields });
        }

        if let Some(field_names) = self.records.get(&name).cloned() {
            let mut values: HashMap<String, Value> = HashMap::new();
            let mut positional: Vec<Value> = Vec::new();
            // 消费上面**已经求值**的 args：这里再 `self.eval` 一遍会让构造实参的
            // 副作用执行两次（与两个后端不一致，见上面实参求值处的注释）。
            for (arg, value) in arg_nodes.iter().zip(args.iter()) {
                match &arg.text {
                    Some(field) => {
                        if !field_names.contains(field) {
                            return Err(self.err(arg.start, format!("{name} 没有字段 {field}")));
                        }
                        values.insert(field.clone(), value.clone());
                    }
                    None => positional.push(value.clone()),
                }
            }
            let mut fields = Vec::new();
            for (i, field) in field_names.iter().enumerate() {
                let value = values
                    .remove(field)
                    .or_else(|| positional.get(i).cloned())
                    .unwrap_or(Value::Null);
                fields.push((field.clone(), value));
            }
            return Ok(Value::Record { name, fields });
        }

        if let Some(value) = self.call_global(&name, &args, node.start)? {
            return Ok(value);
        }
        match name.as_str() {
            // 显式数值转换：只允许精确可表示（见 0028）
            "Integer" => {
                let arg = args.first().cloned().unwrap_or(Value::Unit);
                return match arg {
                    Value::Int(i) => Ok(Value::Int(i)),
                    Value::Float(f) => {
                        if f.fract() == 0.0 && f.is_finite() && f.abs() < 1e38 {
                            Ok(Value::Int(f as i128))
                        } else {
                            Err(self.err(
                                node.start,
                                format!("Integer({f}) 不能精确表示为整数；要截断请用 .to(.integer)"),
                            ))
                        }
                    }
                    other => Err(self.err(
                        node.start,
                        format!("Integer(...) 需要数值，得到 {other}"),
                    )),
                };
            }
            "Number" => {
                let arg = args.first().cloned().unwrap_or(Value::Unit);
                return match arg {
                    Value::Int(i) => Ok(Value::Float(i as f64)),
                    Value::Float(f) => Ok(Value::Float(f)),
                    other => Err(self.err(
                        node.start,
                        format!("Number(...) 需要数值，得到 {other}"),
                    )),
                };
            }
            "Cell" => {
                let inner = args.into_iter().next().unwrap_or(Value::Unit);
                return Ok(Value::Cell(std::sync::Arc::new(std::sync::Mutex::new(inner))));
            }
            "Ok" => return Ok(Value::Ok(Box::new(args.into_iter().next().unwrap_or(Value::Unit)))),
            "Err" => return Ok(Value::Err(Box::new(args.into_iter().next().unwrap_or(Value::Unit)))),
            "print" | "write" => {
                self.forbid_io_in_comptime(node.start, &name)?;
                for value in &args {
                    let text = value.to_string();
                    self.out.push_str(&text);
                }
                if name == "print" {
                    self.out.push('\n');
                }
                return Ok(Value::Unit);
            }
            _ => {}
        }
        if let Some(Value::Closure(index)) = self.lookup(&name) {
            return self.call_closure(index, args, node.start);
        }
        // 重载：按运行期 Value 的类别决议签名（规则与静态侧一致：只做精确匹配，
        // 不做隐式提升）。同名只有一条声明时保持原行为，不引入新的拒绝。
        let lookup = crate::overload::canonical_fn_name(&name);
        // 方法体里的**裸方法名**：`fn twice() => "{greet()} {greet()}"`。
        //
        // 顶层函数优先（顺序见下面 `self.fns` 那一段），没有同名顶层函数时回退到
        // 当前接收者类型的方法决议。回退放在这里、而不是复用后面对顶层函数那一整段：
        // 形参对齐 / 默认值那套对方法是另一条路（方法走 `call_method`，要绑字段、
        // 要压 `super` 的 owner 栈），两者共用会把两条路搅在一起。
        if !self.fns.contains_key(&lookup) {
            if let Some(value) = self.call_method_by_bare_name(node.start, &name, &args)? {
                return Ok(value);
            }
        }
        let index = {
            let Some(declarations) = self.fns.get(&lookup) else {
                return Err(self.err(node.start, format!("未定义的函数 {name}")));
            };
            if declarations.len() == 1 {
                0usize
            } else {
                let signatures: Vec<crate::overload::Signature> = declarations
                    .iter()
                    .map(|(signature, _)| signature.clone())
                    .collect();
                // 静态类型推不出来的实参，解释器也必须拒绝：否则同一程序
                // 在 run 与 build 下结论不同。文案与 check / 后端完全一致。
                let static_types = self.typer.arg_types(node);
                if static_types.iter().any(|ty| !ty.is_known()) {
                    let error = crate::overload::resolve(&signatures, &static_types)
                        .expect_err("含未知实参的决议必然报未知实参");
                    return Err(self.err(node.start, error.to_string()));
                }
                // 类型可知时按运行期 Value 的类别决议（与静态规则同一套精确匹配）。
                let arg_types: Vec<crate::overload::SigType> =
                    args.iter().map(sig_type_of_value).collect();
                match crate::overload::resolve(&signatures, &arg_types) {
                    Ok(index) => index,
                    Err(error) => return Err(self.err(node.start, error.to_string())),
                }
            }
        };
        let f = self
            .fns
            .get(&lookup)
            .and_then(|declarations| declarations.get(index))
            .map(|(_, node)| node.clone())
            .unwrap_or_else(|| unreachable!("决议出的重载下标必然存在"));
        // 形参契约（必填 / 总数 / 名字 / 有没有默认值）只有 `check::signature_of`
        // 一份实现；实参怎么落到形参上也只由 `check::align_args` 判定。
        let param_nodes: Vec<&Node> = f
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .collect();
        let params: Vec<String> = param_nodes.iter().filter_map(|p| p.text.clone()).collect();
        let signature = crate::check::signature_of(&f);
        let arg_names: Vec<Option<&str>> = node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param && !c.children.is_empty())
            .map(|c| c.text.as_deref())
            .collect();
        if arg_names.len() != args.len() {
            return Err(self.err(node.start, format!("{name} 的实参形状无法对齐")));
        }
        let slots = match crate::check::align_args(&signature, &arg_names) {
            Ok(slots) => slots,
            Err(error) => {
                return Err(self.err(node.start, crate::check::align_message(&name, &error)));
            }
        };
        // 默认值在**调用点**求值：必须在 `push_scope` 之前，那时作用域还是调用方的。
        // 引用了本函数形参的默认值没有任何可读的绑定（会读到调用方的同名变量），
        // 明确报错——三路同一句文案。
        let mut bound: Vec<(String, Value)> = Vec::with_capacity(slots.len());
        for (index, slot) in slots.iter().enumerate() {
            let value = match slot {
                Some(arg) => args[*arg].clone(),
                None => {
                    let default = param_nodes
                        .get(index)
                        .and_then(|param| {
                            param
                                .children
                                .iter()
                                .find(|c| c.kind == NodeKind::DefaultValue)
                        })
                        .and_then(|default| default.children.first())
                        .ok_or_else(|| {
                            self.err(
                                node.start,
                                format!(
                                    "{name} 的第 {} 个形参没有默认值，却没有对应实参",
                                    index + 1
                                ),
                            )
                        })?;
                    let param_names = crate::check::param_names_of(&f);
                    if let Some(param) = crate::check::expr_citing_param(default, &param_names) {
                        return Err(self.err(
                            default.start,
                            crate::check::default_param_message(&name, &param),
                        ));
                    }
                    self.eval(default)?
                }
            };
            bound.push((params[index].clone(), value));
        }
        self.push_scope();
        for (param, value) in bound {
            self.bind(&param, value, true);
        }
        let body = body_of(&f);
        let mut result = Value::Unit;
        if let Some(body) = body {
            match self.exec_stmt(body)? {
                Flow::Return(v) => result = v,
                Flow::Value(v) => result = v,
                Flow::Break => {
                    self.pop_scope();
                    return Err(self.err(node.start, "break 出现在函数体之外"));
                }
                Flow::Continue => {}
            }
        }
        self.pop_scope();
        Ok(result)
    }
}

/// `find_method_on_parent` 的结果：方法节点 + **它声明在哪个类型上**。
///
/// 第二个字段是 `super` 调用之后的 `method_layer`：方法体里再写 `super` 时，
/// 「跳过这一层」要从**它真正的出处**开始，而不是从「子类的直接父类」开始。
///
/// 取值域跨了「类」与「接口」两类，这是有意的：
///
/// - 类方法 / extend 方法 → 那个**祖先类**的名字；
/// - 接口默认方法 → 那个**接口**的名字。接口不在 `extends` 链上，从它往上找
///   必定找不到（`extends_chain` 只给 `[自己]`、去头后为空），于是接口默认方法体里
///   写 `super.m()` 会明确报「父类链上没有方法」，而不会绕回实现类造成递归。
///   （静态检查 `check.rs` 也拒绝那种写法，这里是解释器侧的同一条边界。）
struct ParentMethod {
    node: Node,
    declared_in: String,
}

impl<'a> Interp<'a> {
    fn member_property(&mut self, node: &Node) -> R<Value> {
        // `this.<字段>`：0006「方法体内字段直接可见（隐式 this）」的显式写法。
        //
        // `this` **不是变量**：任何作用域都没绑过它（全仓库也查不到第二处 `this`），
        // 唯一成立的形态就是方法体里的字段访问。字段值本来就以同名的绑定躺在
        // 方法作用域里，所以 `this.x` 与裸 `x` 读到同一个绑定；判据是本次方法调用
        // 登记的字段清单（`method_fields`），方法体外/非字段名一律报「未定义的变量 this」——
        // 早前这里干脆什么都不认，`this.name` 直接是「未定义的变量 this」。
        if let Some(base) = node.children.first() {
            if base.kind == NodeKind::Name && base.text.as_deref() == Some("this") {
                let field = node
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.')
                    .to_string();
                if self.method_fields.iter().any(|name| *name == field) {
                    if let Some(value) = self.lookup(&field) {
                        return Ok(value);
                    }
                }
                return Err(self.err(
                    node.start,
                    format!(
                        "未定义的变量 this（`this.{field}` 只在方法体内、且 {field} 是该方法的类型字段时成立）"
                    ),
                ));
            }
        }
        // 只读常量命名空间：Math.Constants.Pi / Math.Constants.E /
        // Integer.Constants.Max / Integer.Constants.Min
        if let Some(path) = crate::parser::member_path(node) {
            if path == "Math.Constants"
                || path == "Integer.Constants"
                || path == "Time.Constants"
                || path == "Json.Constants"
            {
                return Err(self.err(
                    node.start,
                    format!("{path} 是只读命名空间，不能单独取值"),
                ));
            }
            // JSON 的 null 是一个**值**，与语言层表示缺席的 null 不同（见 json.md）。
            if path == "Json.Constants.Null" {
                return Ok(Value::json(crate::json::Json::Null));
            }
            if let Some(value) = math_constant(&path) {
                return Ok(Value::Float(value));
            }
            if let Some(value) = integer_constant(&path) {
                return Ok(Value::Int(value));
            }
            if let Some(value) = crate::time::time_constant(&path) {
                return Ok(Value::Str(value.to_string()));
            }
        }
        let receiver = match node.children.first() {
            Some(r) => self.eval(r)?,
            None => return Err(self.err(node.start, "成员访问缺少接收者")),
        };
        let label = node.text.clone().unwrap_or_default();
        let name = label.trim_start_matches("?.").trim_start_matches('.');
        match (&receiver, name) {
            (Value::Record { name: type_name, fields }, field_name) => {
                if let Some((_, value)) = fields.iter().find(|(f, _)| f == field_name) {
                    return Ok(value.clone());
                }
                // Header.length：条目数（0030 D4.2：遍历用 h.entries 或 .length）
                if type_name == "Header" && field_name == "length" {
                    if let Some(length) = crate::net::header_length(&receiver) {
                        return Ok(Value::Int(length));
                    }
                }
                // t.zone：IANA 名回名字；固定偏移构造的**没有名字**，回其偏移文本
                // （"+08:00" / "UTC"），不编造一个假区域名（见 time.md 函数表）
                if type_name == "DateTime" && field_name == "zone" {
                    if let Some(name) = crate::time::zone_name_of(&receiver) {
                        return Ok(Value::Str(name.to_string()));
                    }
                    let offset = match Self::field(&receiver, "offsetMinutes") {
                        Value::Int(v) => i64::try_from(v).unwrap_or(0),
                        _ => 0,
                    };
                    return Ok(Value::Str(crate::time::zone_text(offset)));
                }
                // t.unix：**派生属性**（不是存储字段），自 epoch 的整秒（见 time.md）
                if type_name == "DateTime" && field_name == "unix" {
                    let millis = match Self::field(&receiver, "unixMillis") {
                        Value::Int(v) => v,
                        _ => 0,
                    };
                    return Ok(Value::Int(
                        crate::time::unix_seconds(i64::try_from(millis).unwrap_or(0)) as i128,
                    ));
                }
                Err(self.err(node.start, format!("没有字段 {field_name}")))
            }
            (Value::List(shared), "length") => Ok(Value::Int(crate::value::lock_list(&shared).len() as i128)),
            // 元组长度与 List / Map 同口径：元素个数
            (Value::Tuple(items), "length") => Ok(Value::Int(items.len() as i128)),
            (Value::Cell(inner), "value") => Ok(crate::value::lock_cell(&inner).clone()),
            (Value::Map(entries), "length") => Ok(Value::Int(entries.len() as i128)),
            (Value::Map(entries), key) => entries
                .iter()
                .find(|(k, _)| k.to_string() == key)
                .map(|(_, v)| v.clone())
                .ok_or_else(|| self.err(node.start, format!("没有键 {key}"))),
            // 文本没有 `.length`：`text.md` 只登记了 `count(.inGrapheme|.inByte|.inCodePoint)`。
            // 以前这里给 `s.chars().count()`（code point 数）——既不是字节数也不是
            // grapheme 数，是文档之外的第四种语义。明确拒绝，与 check / 两个后端同一句话。
            (Value::Str(_), "length") => {
                Err(self.err(node.start, crate::check::TEXT_LENGTH_MESSAGE))
            }
            // 文本没有 `.isEmpty`：`text.md` 没有登记（只有 `count(.in*)`），
            // `isEmpty` 只挂在 List / Map 的 `Countable` 契约上。
            // 与 `.length` 同一类：不是「没实现」，是语言没定义（见 `TEXT_ISEMPTY_MESSAGE`）。
            (Value::Str(_), "isEmpty") => {
                Err(self.err(node.start, crate::check::TEXT_ISEMPTY_MESSAGE))
            }
            // Bytes.length：**字节数**（ADR 0044 D1；Countable 属性，与 List / Map 同名同形）
            (Value::Bytes(bytes), "length") => Ok(Value::Int(bytes.len() as i128)),
            // Json.length：非容器为 0（数组 / 对象的元素数）
            (Value::Json(tree), "length") => Ok(Value::Int(crate::json::length(tree) as i128)),
            // JsonError 的字段：path 是 JSON Pointer（"" 表示根），position 是解析位置
            (Value::JsonError(info), "path") => Ok(Value::Str(info.path.clone())),
            (Value::JsonError(info), "position") => Ok(match info.position {
                Some(position) => Value::Int(position as i128),
                None => Value::Null,
            }),
            _ => Err(self.err(node.start, format!("未实现的成员 {label}"))),
        }
    }

    /// 一个类的**构造字段落位顺序**：父类链的字段在前、自己的字段在后。
    ///
    /// 与 `Mir::layout_fields`（`ir.rs`）**同一份规则**：`extends_chain` 是
    /// 「自己在前、祖先后」，翻转成「祖先在前」逐层合并，**同名只保留祖先那一格**
    /// （`class Dog(let name: Text) extends Animal(name: name)` 只有一个 `name`，
    /// 位置由祖先定）。两个原生后端的结构体就按这份顺序发字段，位置实参也按它落位。
    ///
    /// 为什么必须在解释器里再实现一遍：`Mir::layout_fields` 是 `Mir` 的方法，
    /// 而解释器手里只有 AST（`eval` 不经过 `lower`）。判据由三路用例钉住
    /// （`native_parity` 的 `inherited_fields_*` 与 `class_construct_args`）。
    fn class_layout_fields(&self, name: &str) -> Vec<(String, String)> {
        let mut merged: Vec<(String, String)> = Vec::new();
        let mut chain = self.extends_chain(name);
        if !chain.is_empty() {
            chain.remove(0);
        }
        chain.reverse();
        let own_scope = name.to_string();
        for scope in chain.iter().chain(std::iter::once(&own_scope)) {
            let Some(own) = self.class_construct_fields.get(scope) else {
                continue;
            };
            for (field, ty) in own {
                if merged.iter().any(|(known, _)| known == field) {
                    continue;
                }
                merged.push((field.clone(), ty.clone()));
            }
        }
        merged
    }

    /// 父类构造字段：`class Dog(let name: Text) extends Animal(name: name)` 的 `name` 要能被
    /// 继承来的 `describe()` 读到。
    ///
    /// 父类构造字段（`class Animal(let name: Text)`）不在子类 AST 里，只存在于**父类**的
    /// `class_fields`（源码切片）。所以实例化时沿 `extends` 链**从最上层往下**，把每层的
    /// 构造字段补进实例字段表：已经有的不动（子类的实参优先，`extends Animal(name: name)`
    /// 的 `name` 正是子类同名实参），缺的补 `null` 并按父类声明类型做数值承载。
    ///
    /// 限制（已知，写在注释里而不是假装支持）：parser 目前把 `extends Base(...)` 的实参整个
    /// 丢掉，只留下 `Type Base`（见 `parser::parse_stmt` 里 `Extends` 的分支）。于是「父类字段
    /// 与子类实参**不同名**」的重命名构造（`extends Animal(nickname: name)`）落不下来——
    /// 同名对齐覆盖了现有全部示例与验收用例，重命名要等 parser 把实参留下再补。
    fn inherit_fields(&mut self, name: &str, mut fields: Vec<(String, Value)>) -> R<Vec<(String, Value)>> {
        let mut ancestors = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut current = self.extends.get(name).cloned();
        while let Some(base) = current {
            if !seen.insert(base.clone()) {
                break;
            }
            current = self.extends.get(&base).cloned();
            ancestors.push(base);
        }
        ancestors.reverse();
        for base in ancestors {
            let declared = self
                .class_field_types
                .get(&base)
                .cloned()
                .unwrap_or_default();
            for (field, _ty) in declared {
                if fields.iter().any(|(known, _)| *known == field) {
                    continue;
                }
                // **不要静默补 null**：以前这里补 null，`class Dog(let name: Text)
                // extends Animal(name: name, age: 3)` 里父类的 `age` 会变成 null，
                // 子类方法读它得到 null——而两个原生后端在同一份源码上明确拒绝
                // （「未定义的变量 age」）。宁可三路都报错，也不要 run 给错值。
                //
                // 根因在 parser：`extends Base(...)` 的实参被整个丢掉，只剩类型名，
                // 所以「父类字段与子类实参不同名」的对齐无从做起。同名对齐
                // （`extends Animal(name: name)`）能过，其余明确报错。
                return Err(self.err(
                    0,
                    format!(
                        "父类 {base} 的构造字段 {field} 没有对应实参：extends 的构造实参目前只按**同名**字段对齐（`extends {base}({field}: …)` 里的实参还没被解析器保留下来）",
                    ),
                ));
            }
        }
        Ok(fields)
    }

    /// 按声明类型调整字段值的承载形态：声明为 `Number` / `Decimal` 的字段用浮点承载。
    fn coerce_declared(value: Value, ty: &str) -> Value {
        match (value, ty) {
            (Value::Int(n), "Number" | "number" | "Decimal" | "decimal") => Value::Float(n as f64),
            (value, _) => value,
        }
    }

    /// `type_name` 自己 + 它的 `extends` 链（父、祖父……**不含**接口）。
    ///
    /// 环保护由 `seen` 负责：写错成 `class A extends B` / `class B extends A` 时会停下来，
    /// 而不是让方法决议无限上溯。
    fn extends_chain(&self, type_name: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut current = Some(type_name.to_string());
        while let Some(name) = current {
            if !seen.insert(name.clone()) {
                break;
            }
            current = self.extends.get(&name).cloned();
            chain.push(name);
        }
        chain
    }

    /// 方法决议：**全仓唯一一处**（`implements` 的接口默认实现早就走这里）。
    ///
    /// 查找范围按优先级：自己 → 父类链 → 每个类型的 `extend` 块 → 每个类型的
    /// `implements` 接口默认实现。继承来的方法与接口默认实现共用这条决议，
    /// 不给继承另写一套——两套决议迟早漂移成「`implements` 能过、`extends` 不能」。
    fn find_method(&self, type_name: &str, method: &str) -> Option<Node> {
        let chain = self.extends_chain(type_name);
        for name in &chain {
            if let Some(found) = self.classes.get(name).and_then(|m| m.get(method)) {
                return Some(found.clone());
            }
        }
        // extend 块与接口默认实现同样按链查：父类身上的 `extend` 与 `implements`
        // 对子类实例一样成立（子类就是父类，只是多几个字段）。
        for name in &chain {
            if let Some(found) = self.extensions.get(name).and_then(|m| m.get(method)) {
                return Some(found.clone());
            }
        }
        for name in &chain {
            let Some(list) = self.implements.get(name) else {
                continue;
            };
            for interface in list {
                if let Some(found) = self.interfaces.get(interface).and_then(|m| m.get(method)) {
                    // 只取有默认实现的方法（除形参与返回类型外还有别的子节点）
                    let has_body = found.children.iter().any(|c| {
                        !matches!(
                            c.kind,
                            NodeKind::Param
                                | NodeKind::Type
                                | NodeKind::TypeNullable
                                | NodeKind::DecoratedType
                        )
                    });
                    if has_body {
                        return Some(found.clone());
                    }
                }
            }
        }
        None
    }

    /// 调用一个方法。`owner` 是**接收者声明的类型名**（不是方法实际定义在谁身上）。
    ///
    /// 这个区分是 `super` 的全部关键：`Dog` 的 `describe` 里写 `super.describe()`，
    /// 要的是「从 `Animal` 往上找 `describe`」，而不是「从 `Dog` 再找一遍我自己的」。
    /// owner 压进 `method_owner` 栈，`super` 从栈顶取它再跳过一层。
    /// `super.m(args)`：跳过**当前这一层**，从父类开始找同名方法。
    ///
    /// 与 `find_method` 是同一套决议，只是起点往后挪一位——不是另写一份。
    /// 「当前这一层」取 `method_owner` 栈顶（`call_method` 压入的接收者类型），
    /// 字段取同层 `method_receiver`（父类方法体读的 `name` 必须是实例上的那个）。
    ///
    /// 方法体之外写 `super` 没有「上一层」可言，明确报错而不是退化成读全局。
    fn call_super(&mut self, node: &Node, method_name: &str, label: &str) -> R<Value> {
        // 「跳过这一层」的起点取 `method_layer`（当前方法体的出处），不是
        // `method_owner`（接收者的类型）。两者只在嵌套 `super` 时不同。
        let Some(owner) = self.method_layer.last().cloned() else {
            return Err(self.err(
                node.start,
                "super 只在方法体内成立（它指的是当前类型从它继承来的那一层）",
            ));
        };
        let Some(found) = self.find_method_on_parent(&owner, method_name) else {
            return Err(self.err(
                node.start,
                format!("父类链上没有方法 {label}（super 从 {owner} 的父类开始找）"),
            ));
        };
        let method = found.node;
        let fields = self.method_receiver.last().cloned().unwrap_or_default();
        let mut args = Vec::new();
        for arg in node.children.iter().skip(1) {
            if arg.kind == NodeKind::Param {
                if let Some(value) = arg.children.first() {
                    args.push(self.eval(value)?);
                }
            }
        }
        // 接收者**不变**（还是这个实例、这个类型）：父类方法体里的裸名调用因此照样
        // 虚派发到子类覆盖的那一份，与 Java / Kotlin 一致。
        //
        // 变的是 `layer`——`super` 接下来从哪一层往上找。类方法落点取那个**父类**；
        // 接口默认方法落点没有「父类」可言（接口不在 extends 链上），取接口本身：
        // 那里再写 `super` 会报「父类链上没有方法」，而不是指回实现类（递归）。
        let receiver_owner = self
            .method_owner
            .last()
            .cloned()
            .unwrap_or_else(|| owner.clone());
        // `layer` 取方法**声明处**的类型，不是「子类的直接父类」。
        //
        // 两者在「方法声明在祖父类上、直接父类没有」时不同：取直接父类会让祖父方法体
        // 里的 `super.m()` 指回自己（无限递归）；取声明处才继续往上走。
        // 接口默认方法同理：声明处是接口，从接口往上找为空——那里的 `super` 明确报错，
        // 与静态检查 `check.rs` 拒绝「接口方法体里写 super」是同一条边界。
        self.call_method_in_layer(
            &receiver_owner,
            &found.declared_in,
            &method,
            fields,
            args,
            node.start,
        )
    }

    /// 方法体里的**裸方法名调用**（`fn twice() => "{greet()}"`）决议到方法。
    ///
    /// 判据**不在这里另写一份**：接收者类型取 `method_owner` 栈顶——那正是
    /// `call_method` 压进去的「接收者声明的类型」，也就是成员调用 `a.m()` 交给
    /// `find_method` 的那个 `type_name`。于是「接口默认方法里调本接口方法」与
    /// 「普通类的方法之间互调」走的是**同一条**决议（自己 → 父类链 → extend →
    /// 接口默认实现），没有第二条「方法体专用」的查找顺序。
    ///
    /// 动态派发是这条判据的副产品、不是额外逻辑：`Sub().twice()` 里 `call_method`
    /// 压的 owner 是**接收者实例的类型** `Sub`（不是方法定义处的 `Greeter`），
    /// 所以 `twice` 体的 `greet()` 先命中 `Sub::greet`——与 Java / Kotlin 的
    /// default method 一致。接口自己那份 `greet` 只在实现类没有覆盖时才胜出。
    ///
    /// 方法体之外（`method_owner` 为空）返回 `None`，调用点照旧报「未定义的函数」：
    /// 顶层作用域里的裸名就是顶层函数，不因为某个类里有同名方法就改变含义。
    fn call_method_by_bare_name(
        &mut self,
        start: usize,
        name: &str,
        args: &[Value],
    ) -> R<Option<Value>> {
        let Some(owner) = self.method_owner.last().cloned() else {
            return Ok(None);
        };
        let Some(method) = self.find_method(&owner, name) else {
            return Ok(None);
        };
        // 接收者字段取同层 `method_receiver`：裸名调用的接收者就是 `this`。
        let fields = self.method_receiver.last().cloned().unwrap_or_default();
        self.call_method(&owner, &method, fields, args.to_vec(), start).map(Some)
    }


    /// 从 `type_name` 的**父类**开始沿链找方法（跳过自己）。`super` 专用。
    ///
    /// 三轮，与 `lower::super_target_of` / `Mir::super_target` 同一顺序：
    /// 父类链上的类方法 → extend 追加的方法 → 链上每个类型的 `implements`
    /// （只认有默认实现的接口方法）。
    fn find_method_on_parent(&self, type_name: &str, method: &str) -> Option<ParentMethod> {
        let mut chain = self.extends_chain(type_name);
        if !chain.is_empty() {
            chain.remove(0);
        }
        for name in &chain {
            if let Some(found) = self.classes.get(name).and_then(|m| m.get(method)) {
                return Some(ParentMethod {
                    node: found.clone(),
                    declared_in: name.clone(),
                });
            }
        }
        for name in &chain {
            if let Some(found) = self.extensions.get(name).and_then(|m| m.get(method)) {
                return Some(ParentMethod {
                    node: found.clone(),
                    declared_in: name.clone(),
                });
            }
        }
        for name in &chain {
            let Some(list) = self.implements.get(name) else {
                continue;
            };
            for interface in list {
                if let Some(found) = self.interfaces.get(interface).and_then(|m| m.get(method)) {
                    let has_body = found.children.iter().any(|c| {
                        !matches!(
                            c.kind,
                            NodeKind::Param
                                | NodeKind::Type
                                | NodeKind::TypeNullable
                                | NodeKind::DecoratedType
                        )
                    });
                    if has_body {
                        return Some(ParentMethod {
                            node: found.clone(),
                            // 接口默认方法：`layer` 取**接口名**。接口不在 extends 链上，
                            // 从它往上找必定为空——接口默认方法体里的 `super` 因此
                            // 明确报错而不是绕回实现类（与 check.rs 同一条边界）。
                            declared_in: interface.clone(),
                        });
                    }
                }
            }
        }
        None
    }

    fn call_method(
        &mut self,
        owner: &str,
        method: &Node,
        fields: Vec<(String, Value)>,
        args: Vec<Value>,
        start: usize,
    ) -> R<Value> {
        self.call_method_in_layer(owner, owner, method, fields, args, start)
    }

    /// `call_method` 的**分层**形态：`owner` 是接收者类型（裸名虚派发用），
    /// `layer` 是这段方法体的出处（`super` 跳过的起点）。普通调用两者相同。
    ///
    /// 只有 `super.m()` 需要把两者分开。理由见 `method_layer` 的注释：它们是两件事，
    /// 混用会让「`super` 进去之后体里再裸调本类型方法」在两种跑法下给出不同结果。
    fn call_method_in_layer(
        &mut self,
        owner: &str,
        layer: &str,
        method: &Node,
        fields: Vec<(String, Value)>,
        args: Vec<Value>,
        start: usize,
    ) -> R<Value> {
        let params: Vec<String> = method
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .filter_map(|p| p.text.clone())
            .collect();
        if args.len() > params.len() {
            return Err(self.err(start, "方法实参过多"));
        }
        self.push_scope();
        // 方法体里 `this.<字段>` 只认这一次调用登记的字段名（见 member_property）。
        // 必须成对还原：方法里再调方法时，内层结束后外层还要能读自己的字段。
        let saved_fields = std::mem::replace(
            &mut self.method_fields,
            fields.iter().map(|(name, _)| name.clone()).collect(),
        );
        // `super` 要的两样东西：自己是谁（跳过它）、以及把同一份字段交给父类方法。
        //
        // `method_owner` 收**接收者类型**（裸名虚派发的起点），`method_layer` 收
        // 这个方法体的出处（`super` 跳过的起点）。普通调用两者相同。
        self.method_owner.push(owner.to_string());
        self.method_layer.push(layer.to_string());
        self.method_receiver.push(fields.clone());
        for (name, value) in &fields {
            self.bind(name, value.clone(), false);
        }
        for (param, value) in params.iter().zip(args) {
            self.bind(param, value, true);
        }
        let body = body_of(method);
        let result = match body {
            Some(body) => match self.exec_stmt(body) {
                Ok(Flow::Return(v)) | Ok(Flow::Value(v)) => Ok(v),
                Ok(_) => Ok(Value::Unit),
                Err(e) => Err(e),
            },
            None => Ok(Value::Unit),
        };
        self.method_owner.pop();
        self.method_layer.pop();
        self.method_receiver.pop();
        self.method_fields = saved_fields;
        self.pop_scope();
        result
    }

    /// 函数值不能作实参——与下降路径（`lower::lower_call`）同一拒绝规则。
    ///
    /// 解释器本可以把它当普通值往下传，但两件事会立刻分裂：原生后端没有函数类型
    /// （形参在 MIR 里是整数），迭代器的回调位置也只认 lambda（`Step::Map(usize)`）。
    /// 与其让 `run` 报「map 需要 lambda」而 `build` 报别的，不如在三路都明确拒绝。
    fn reject_fn_value_args(&self, args: &[Value], start: usize) -> R<()> {
        for arg in args {
            if let Value::Fn(name) = arg {
                return Err(self.err(
                    start,
                    format!("函数 {name} 的值暂时不能作实参（语言还没有函数类型；先在函数里按名调用）"),
                ));
            }
        }
        Ok(())
    }

    /// 值位置的 `Name` 不是变量时，它是不是一个**顶层用户函数**？是就产出函数值。
    ///
    /// `Value::Fn(名字)` 早就是这个语义的载体（`value.rs` 里早有变体与 `<fn name>`
    /// 的打印），只是一直没有构造点——`let f = add` 以前直接落到「未定义的变量 add」。
    /// 这里只负责**构造**：调用点把名字换回去走同一条分派（见 `eval_call` 的注释）。
    ///
    /// 与下降路径（`lower::lower_function_value`）同一套拒绝规则，否则同一程序在
    /// `run` 与 `build` 下结论不同：
    /// - 重载函数当值：没有实参可供决议形状；
    /// - 入口 `main`（无参）：它的体被内联进入口，没有可调用的独立实体；
    /// - `by ref` 形参：函数值经闭包 / 值拷贝传递，地址语义透传不过去。
    fn function_value(&self, name: &str, start: usize) -> R<Option<Value>> {
        let key = crate::overload::canonical_fn_name(name);
        let Some(declarations) = self.fns.get(&key) else {
            return Ok(None);
        };
        if declarations.len() > 1 {
            return Err(self.err(
                start,
                format!("函数 {name} 有多个重载，函数值无法确定重载形状（暂不支持重载函数当值）"),
            ));
        }
        let (signature, declaration) = &declarations[0];
        let params: Vec<&Node> = declaration
            .children
            .iter()
            .filter(|child| child.kind == NodeKind::Param)
            .collect();
        if declaration.text.as_deref() == Some("main") && params.is_empty() {
            return Err(self.err(
                start,
                format!("入口函数 {name} 不能当值引用（它的函数体会内联进入口，没有可调用的独立函数）"),
            ));
        }
        if params.iter().any(|param| {
            param
                .children
                .iter()
                .any(|child| child.kind == NodeKind::With && child.text.as_deref() == Some("by ref"))
        }) {
            return Err(self.err(
                start,
                format!("函数 {name} 有 by ref 形参，暂时不能当值引用（闭包按值传参）"),
            ));
        }
        Ok(Some(Value::Fn(signature.name.clone())))
    }

    /// 调用闭包：上下文换成捕获环境，调用结束**无论成败**都要还原。
    ///
    /// 这里有两条必须成对的状态：
    ///
    /// - `scopes`：换成闭包定义点的环境快照；
    /// - `closure_env_depth`：本次调用里「捕获环境占了几层」的边界，赋值时按
    ///   `index < depth` 拒绝改写外层绑定（0035 D3）。
    ///
    /// 两者都只在这一次调用期间有效，因此**必须在返回之前还原**。早前只还原了
    /// `scopes`，`closure_env_depth` 取出后就不管了——于是首次调用闭包之后，
    /// **闭包外面**的普通赋值也被当成「闭包改外层绑定」（0035 §1.9 F-1）。
    ///
    /// 还原写在这一层线性代码里，闭包体的执行被推到 `exec_closure_body`：后者
    /// 可以带着错误提前返回（`?` / `return Err`），但只要它返回，这一层就一定会
    /// 走到还原——不会出现「错误分支漏还原」的路径。
    fn call_closure(&mut self, index: usize, args: Vec<Value>, start: usize) -> R<Value> {
        let Some(def) = self.closures.get(index) else {
            return Err(self.err(start, "无效的闭包"));
        };
        if args.len() != def.params.len() {
            return Err(self.err(
                start,
                format!("lambda 需要 {} 个实参，实际 {}", def.params.len(), args.len()),
            ));
        }
        let params = def.params.clone();
        let body = def.body.clone();
        let env = def.env.clone();

        let saved = std::mem::replace(&mut self.scopes, env);
        let env_depth = self.scopes.len();
        let previous_depth = self.closure_env_depth.replace(env_depth);
        let result = self.exec_closure_body(&params, &body, args);
        // 先还原作用域栈、再还原深度：两者合起来才构成本次调用的完整上下文
        self.scopes = saved;
        self.closure_env_depth = previous_depth;
        result
    }

    /// 闭包体的执行（形参绑定 + 解释体）。
    ///
    /// 只负责执行，**不负责保存/还原上下文**——那是 `call_closure` 的事，
    /// 所以这里可以放心地用早返回（`?`）表达失败。
    fn exec_closure_body(&mut self, params: &[String], body: &Node, args: Vec<Value>) -> R<Value> {
        self.push_scope();
        for (param, value) in params.iter().zip(args) {
            self.bind(param, value, true);
        }
        match self.exec_stmt(body) {
            Ok(Flow::Return(v)) | Ok(Flow::Value(v)) => Ok(v),
            Ok(_) => Ok(Value::Unit),
            Err(e) => Err(e),
        }
    }

}
impl<'a> Interp<'a> {
    /// 内建自由函数（含 Type.member 形式）。未命中返回 None。
    /// `Logger.log(message, level: .info, fields: {})`：固定字段先写、调用字段可覆盖。
    ///
    /// 命名实参在语法树上是带文本的 Param，这里按名字取值而不是按位置——
    /// `checkout.log("x", fields: {...})` 省略 level 时位置会错位。
    fn logger_log(&mut self, node: &Node, bound: &Value) -> R<Value> {
        let mut message = Value::Unit;
        let mut level = "info".to_string();
        let mut call_fields = Value::Map(Vec::new());
        let mut has_message = false;
        for param in node.children.iter().skip(1) {
            if param.kind != NodeKind::Param {
                continue;
            }
            let Some(expr) = param.children.first() else {
                continue;
            };
            match param.text.as_deref() {
                Some("level") => level = crate::log::level_text(&self.eval(expr)?),
                Some("fields") => call_fields = self.eval(expr)?,
                Some("message") | None => {
                    message = self.eval(expr)?;
                    has_message = true;
                }
                Some(other) => {
                    return Err(self.err(
                        param.start,
                        format!("Logger.log 没有参数 {other}（只有 message / level / fields）"),
                    ))
                }
            }
        }
        if !has_message {
            return Err(self.err(node.start, "Logger.log 需要 message"));
        }
        let merged = crate::log::merge_fields(bound, &call_fields);
        self.emit_log(&level, &message, &merged, node.start)
    }

    /// 一条日志的落地：先过阈值，再交给所有已注册的 sink，最后是控制台（stderr）。
    ///
    /// 阈值判断在构造 `LogEntry` **之前**：被过滤的记录不付字段构造的代价
    /// （见 0015「低于阈值的记录在格式化之前就被丢弃」）。
    fn emit_log(
        &mut self,
        level: &str,
        message: &Value,
        fields: &Value,
        start: usize,
    ) -> R<Value> {
        if crate::log::level_index(level).is_none() {
            return Err(self.err(
                start,
                format!("未知日志级别 {level}（可用: {}）", crate::log::level_list()),
            ));
        }
        if !crate::log::enabled(level) {
            return Ok(Value::Unit);
        }
        if !self.log_sinks.is_empty() {
            let entry = crate::log::entry_value(level, message, fields);
            let sinks = self.log_sinks.clone();
            for sink in sinks {
                if let Value::Record { name, fields: state } = &sink {
                    if let Some(method) = self.find_method(name, "emit") {
                        let owner = name.clone();
                        self.call_method(&owner, &method, state.clone(), vec![entry.clone()], start)?;
                    }
                }
            }
        }
        crate::log::write_console(level, message, fields);
        Ok(Value::Unit)
    }

    fn call_global(&mut self, name: &str, args: &[Value], start: usize) -> R<Option<Value>> {
        let first = args.first().cloned().unwrap_or(Value::Null);
        let number = |v: &Value| -> Option<f64> {
            match v {
                Value::Int(i) => Some(*i as f64),
                Value::Float(f) => Some(*f),
                _ => None,
            }
        };
        let int = |v: &Value| -> Option<i128> {
            match v {
                Value::Int(i) => Some(*i),
                _ => None,
            }
        };
        let text_arg = |v: &Value| -> String {
            match v {
                Value::Str(s) => s.trim().to_string(),
                other => other.to_string(),
            }
        };
        // net 的静态入口：Url.parse / Url.join / fetch 与过渡别名 Net.*（0030 D1/D3）。
        // 用户自己声明了 fetch(...) 时让位（与自由函数 log 同一口径）。
        if !(name == "fetch" && self.fns.contains_key("fetch")) {
            if let Some(result) = crate::net::static_method(name, args) {
                return match result {
                    Ok(value) => Ok(Some(value)),
                    Err(message) => Err(self.err(start, message)),
                };
            }
        }
        let value = match name {
            // Bytes 的构造入口（ADR 0044 D2）：一律 `Result<Bytes, Text>`。
            //
            // 三个入口的语义都在下面的自由函数里（`bytes_from_hex` 一族），
            // C 运行时的同名入口逐字复刻同一套判据与文案——**不许静默退化**成
            // `List<Integer>`（ADR 0044 D8 的破坏性迁移口只有 `toList` / `fromList`）。
            "Bytes.fromHex" | "Bytes.fromBase64" | "Bytes.fromList" => {
                let parsed = match name {
                    "Bytes.fromHex" => match &first {
                        Value::Str(text) => bytes_from_hex(text),
                        _ => return Err(self.err(start, "Bytes.fromHex 需要文本实参")),
                    },
                    "Bytes.fromBase64" => match &first {
                        Value::Str(text) => bytes_from_base64(text),
                        _ => return Err(self.err(start, "Bytes.fromBase64 需要文本实参")),
                    },
                    // 迁移口：`Bytes.fromList(List<Integer>)`，逐个校验 0..255。
                    _ => match first.as_list() {
                        Some(items) => bytes_from_values(&items),
                        None => return Err(self.err(start, "Bytes.fromList 需要 List<Integer>")),
                    },
                };
                match parsed {
                    Ok(bytes) => Value::Ok(Box::new(Value::Bytes(Arc::from(bytes)))),
                    Err(message) => Value::Err(Box::new(Value::Str(message))),
                }
            }
            "Integer.parse" => match text_arg(&first).parse::<i128>() {
                Ok(v) => Value::Ok(Box::new(Value::Int(v))),
                Err(_) => Value::Err(Box::new(Value::Str(format!("无法解析整数: {}", text_arg(&first))))),
            },
            "Number.parse" => match text_arg(&first).parse::<f64>() {
                Ok(v) => Value::Ok(Box::new(Value::Float(v))),
                Err(_) => Value::Err(Box::new(Value::Str(format!("无法解析数值: {}", text_arg(&first))))),
            },
            "Integer.tryParse" => match text_arg(&first).parse::<i128>() {
                Ok(v) => Value::Int(v),
                Err(_) => Value::Null,
            },
            "Number.tryParse" => match text_arg(&first).parse::<f64>() {
                Ok(v) => Value::Float(v),
                Err(_) => Value::Null,
            },
            "Math.abs" => match &first {
                Value::Int(v) => Value::Int(v.abs()),
                Value::Float(v) => Value::Float(v.abs()),
                _ => return Err(self.err(start, "Math.abs 需要数值")),
            },
            "Math.sign" => match &first {
                Value::Int(v) => Value::Int(math_sign_int(*v)),
                Value::Float(v) => Value::Int(if *v > 0.0 {
                    1
                } else if *v < 0.0 {
                    -1
                } else {
                    0
                }),
                _ => return Err(self.err(start, "Math.sign 需要数值")),
            },
            "Math.round" => match &first {
                Value::Int(v) => Value::Int(*v),
                Value::Float(v) => Value::Int(v.round() as i128),
                _ => return Err(self.err(start, "Math.round 需要数值")),
            },
            "Math.floor" => match &first {
                Value::Int(v) => Value::Int(*v),
                Value::Float(v) => Value::Int(v.floor() as i128),
                _ => return Err(self.err(start, "Math.floor 需要数值")),
            },
            "Math.ceil" => match &first {
                Value::Int(v) => Value::Int(*v),
                Value::Float(v) => Value::Int(v.ceil() as i128),
                _ => return Err(self.err(start, "Math.ceil 需要数值")),
            },
            "Math.trunc" => match &first {
                Value::Int(v) => Value::Int(*v),
                Value::Float(v) => Value::Int(v.trunc() as i128),
                _ => return Err(self.err(start, "Math.trunc 需要数值")),
            },
            "Math.max" | "Math.min" => {
                // 只接受两个标量；聚合在 iter / list（见 math.md 边界）
                if args.len() != 2 {
                    return Err(self.err(start, "Math.max/min 需要两个数值"));
                }
                let want_max = name.ends_with("max");
                match (&args[0], &args[1]) {
                    (Value::Int(a), Value::Int(b)) => Value::Int(
                        if (want_max && a >= b) || (!want_max && a <= b) {
                            *a
                        } else {
                            *b
                        },
                    ),
                    _ => {
                        let (Some(a), Some(b)) = (number(&args[0]), number(&args[1])) else {
                            return Err(self.err(start, "Math.max/min 需要数值"));
                        };
                        Value::Float(if (want_max && a >= b) || (!want_max && a <= b) {
                            a
                        } else {
                            b
                        })
                    }
                }
            }
            "Math.clamp" => {
                let (Some(x), Some(lo), Some(hi)) = (
                    args.first().and_then(&number),
                    args.get(1).and_then(&number),
                    args.get(2).and_then(&number),
                ) else {
                    return Err(self.err(start, "Math.clamp 需要三个数值"));
                };
                if lo > hi {
                    return Err(self.err(start, "clamp 的下界不能大于上界"));
                }
                match (args.first(), args.get(1), args.get(2)) {
                    (Some(Value::Int(x)), Some(Value::Int(lo)), Some(Value::Int(hi))) => {
                        Value::Int((*x).clamp(*lo, *hi))
                    }
                    _ => Value::Float(x.clamp(lo, hi)),
                }
            }
            "Math.sqrt" => {
                let Some(x) = args.first().and_then(&number) else {
                    return Err(self.err(start, "Math.sqrt 需要数值"));
                };
                if x < 0.0 {
                    Value::Err(Box::new(Value::Str("Math.sqrt 的参数不能为负".into())))
                } else {
                    Value::Ok(Box::new(Value::Float(x.sqrt())))
                }
            }
            "Math.isqrt" => {
                let Some(n) = args.first().and_then(&int) else {
                    return Err(self.err(start, "Math.isqrt 需要整数"));
                };
                if n < 0 {
                    Value::Err(Box::new(Value::Str("Math.isqrt 的参数不能为负".into())))
                } else {
                    Value::Ok(Box::new(Value::Int(math_isqrt(n))))
                }
            }
            "Math.gcd" | "Math.lcm" => {
                let (Some(a), Some(b)) = (args.first().and_then(&int), args.get(1).and_then(&int))
                else {
                    return Err(self.err(start, "Math.gcd/lcm 需要两个整数"));
                };
                if name.ends_with("gcd") {
                    Value::Int(math_gcd(a, b))
                } else {
                    match math_lcm(a, b) {
                        Ok(value) => Value::Int(value),
                        Err(error) => return Err(self.err(start, error)),
                    }
                }
            }
            "Math.factorial" => {
                let Some(n) = args.first().and_then(&int) else {
                    return Err(self.err(start, "Math.factorial 需要整数"));
                };
                match math_factorial(n) {
                    Ok(value) => Value::Ok(Box::new(Value::Int(value))),
                    Err(error) => Value::Err(Box::new(Value::Str(error))),
                }
            }
            "Math.binomial" => {
                let Some(n) = args.first().and_then(&int) else {
                    return Err(self.err(start, "Math.binomial 需要整数"));
                };
                let k = args.get(1).and_then(&int).unwrap_or(0);
                match math_binomial(n, k) {
                    Ok(value) => Value::Ok(Box::new(Value::Int(value))),
                    Err(error) => Value::Err(Box::new(Value::Str(error))),
                }
            }
            "Math.powMod" => {
                let (Some(base), Some(exp), Some(modulus)) = (
                    args.first().and_then(&int),
                    args.get(1).and_then(&int),
                    args.get(2).and_then(&int),
                ) else {
                    return Err(self.err(start, "Math.powMod 需要三个整数"));
                };
                match math_pow_mod(base, exp, modulus) {
                    Ok(value) => Value::Ok(Box::new(Value::Int(value))),
                    Err(error) => Value::Err(Box::new(Value::Str(error))),
                }
            }
            "Math.isPrime" => {
                let Some(n) = args.first().and_then(&int) else {
                    return Err(self.err(start, "Math.isPrime 需要整数"));
                };
                Value::Bool(math_is_prime(n))
            }
            "Math.primes" => {
                let Some(limit) = args.first().and_then(&int) else {
                    return Err(self.err(start, "Math.primes 需要整数"));
                };
                let items: Vec<Value> = math_primes_below(limit)
                    .into_iter()
                    .map(Value::Int)
                    .collect();
                self.iters.push(crate::iter::Iter::from_list(items));
                Value::Iter(self.iters.len() - 1)
            }
            "Fs.read" => crate::fs::read(&first),
            "Fs.write" => {
                let second = args.get(1).cloned().unwrap_or(Value::Null);
                crate::fs::write(&first, &second)
            }
            "Fs.append" => {
                let second = args.get(1).cloned().unwrap_or(Value::Null);
                crate::fs::append(&first, &second)
            }
            "Fs.exists" => crate::fs::exists(&first),
            "Fs.isFile" => crate::fs::is_file(&first),
            "Fs.isDirectory" => crate::fs::is_directory(&first),
            "Fs.remove" => crate::fs::remove(&first),
            "Fs.list" => crate::fs::list(&first),
            "Fs.mkdir" => crate::fs::mkdir(&first),
            "Fs.join" => {
                let second = args.get(1).cloned().unwrap_or(Value::Null);
                crate::fs::join(&first, &second)
            }
            "Fs.basename" => crate::fs::basename(&first),
            "Fs.dirname" => crate::fs::dirname(&first),
            "Fs.extension" => crate::fs::extension(&first),
            "Fs.currentDirectory" => crate::fs::current_directory(),
            // ---- 本批补的 7 个成员（只有解释器；两个原生后端见 ir_to_c / ir_to_llvm 的
            // 「尚未支持内建调用」兜底，会明确报错而不是静默错值）----
            "Fs.stat" => crate::fs::stat(&first),
            "Fs.removeAll" => crate::fs::remove_all(&first),
            "Fs.move" => {
                let second = args.get(1).cloned().unwrap_or(Value::Null);
                crate::fs::move_path(&first, &second)
            }
            "Fs.walk" => {
                // depth 缺省 = 不限深度（与文档的 depth = 1 有意偏离，见 fs.rs 头注释）
                let second = args.get(1).cloned().unwrap_or(Value::Null);
                crate::fs::walk(&first, &second)
            }
            "Fs.readBytes" => crate::fs::read_bytes(&first),
            "Fs.writeBytes" => {
                let second = args.get(1).cloned().unwrap_or(Value::Null);
                crate::fs::write_bytes(&first, &second)
            }
            // `Fs.open` 文档承诺返回 `Result<File, FsError>`，但 `File`（有界缓冲的
            // 流式句柄）在语言里没有 `Value` 变体、也没有 close()/read() 这些成员。
            // 这里**硬报错**而不是返回 `Value::Err(...)`：Err 是**值**，在语句位置会被
            // 静默丢弃（见 eval 对 `Log.setLevel` 的同一条注释），而且它的载荷是
            // `Text` 而不是 FsError（没有 e.message()）——用户按 Result 契约写
            // `switch` 只会得到「没有成员 message」。硬报错把缺口直接摆在调用点。
            "Fs.open" => {
                return Err(self.err(
                    start,
                    "Fs.open 尚未实现：File（有界缓冲的流式句柄）还缺 Value 变体与 close()/read()/write() 成员；大文件请先用 Fs.read / Fs.readBytes 整读",
                ))
            }
            "Process.args" => crate::process::args(),
            "Process.get" => crate::process::get(&first),
            "Process.set" => {
                let second = args.get(1).cloned().unwrap_or(Value::Null);
                crate::process::set(&first, &second)
            }
            "Process.environment" => crate::process::environment(),
            "Process.exit" => crate::process::exit(&first),
            "Process.run" => {
                let second = args.get(1).cloned().unwrap_or(Value::Null);
                crate::process::run(&first, &second)
            }
            "Process.platform" => crate::process::platform(),
            "Process.architecture" => crate::process::architecture(),
            // 未知级别是**调用错误**，不是可被语句位置静默丢弃的 Err：
            // 签名是 -> None（见 log.md 函数表），返回 Err 只会让 setLevel(.trace)
            // 这种拼错的名字悄悄无效（见 0015「未知级别」）。
            "Log.setLevel" => {
                let level = args.first().map(crate::log::level_text).unwrap_or_default();
                crate::log::set_level(&level).map_err(|e| self.err(start, e))?;
                Value::Unit
            }
            "Log.level" => Value::Str(crate::log::current_level().to_string()),
            // Log.bind(fields) -> Logger：固定字段先写、调用字段可覆盖（见 log.md）。
            "Log.bind" => {
                let fields = match &first {
                    Value::Map(_) => first.clone(),
                    Value::Unit | Value::Null => Value::Map(Vec::new()),
                    _ => return Err(self.err(start, "Log.bind 需要字段表 Map<String, Json>")),
                };
                Value::Record {
                    name: "Logger".to_string(),
                    fields: vec![("fields".to_string(), fields)],
                }
            }
            // Log.attach(w)：写入器是实现了 emit(e: LogEntry) 的对象，按注册顺序调用。
            "Log.attach" => {
                let ok = match &first {
                    Value::Record { name, .. } => self.find_method(name, "emit").is_some(),
                    _ => false,
                };
                if !ok {
                    return Err(self.err(
                        start,
                        "Log.attach 需要一个实现了 emit(e: LogEntry) 的 LogSink",
                    ));
                }
                self.log_sinks.push(first.clone());
                Value::Unit
            }
            // 0015 的四条便捷入口：位置实参 (message, fields)，级别由名字决定。
            "Log.debug" => {
                let fields = args.get(1).cloned().unwrap_or(Value::Unit);
                return self.emit_log("debug", &first, &fields, start).map(Some);
            }
            "Log.info" => {
                let fields = args.get(1).cloned().unwrap_or(Value::Unit);
                return self.emit_log("info", &first, &fields, start).map(Some);
            }
            "Log.warn" => {
                let fields = args.get(1).cloned().unwrap_or(Value::Unit);
                return self.emit_log("warn", &first, &fields, start).map(Some);
            }
            "Log.error" => {
                let fields = args.get(1).cloned().unwrap_or(Value::Unit);
                return self.emit_log("error", &first, &fields, start).map(Some);
            }
            "Log.write" => {
                eprintln!("{}", first);
                Value::Unit
            }
            // 自由函数 log(message, level = .info, fields = {})：与 Log.* 同一条实现
            // （见 log.md「入口」）。级别缺省 info，字段缺省空表。
            // 用户自己声明了 log(...) 时让位：内建不能遮蔽同名用户函数。
            "log" if self.fns.contains_key("log") => return Ok(None),
            "log" => {
                let level = args
                    .get(1)
                    .map(crate::log::level_text)
                    .unwrap_or_else(|| "info".to_string());
                let fields = args
                    .get(2)
                    .cloned()
                    .filter(|value| !matches!(value, Value::Unit))
                    .unwrap_or(Value::Map(Vec::new()));
                return self.emit_log(&level, &first, &fields, start).map(Some);
            }
            // DateTime.* 是文档里的正式 API；Time.* 是同义的兼容别名（见 time.md「别名」）。
            "Time.now" | "DateTime.now" => {
                let offset = match args.first() {
                    Some(Value::Int(m)) => *m as i64,
                    _ => 0,
                };
                // DateTime.now() 的偏移恒为 0（UTC）；Time.now(offset) 是带偏移的低层形式。
                crate::time::now_value(offset)
            }
            "Time.parse" | "DateTime.parse" => {
                let text = match args.first() {
                    Some(Value::Str(s)) => s.clone(),
                    _ => return Err(self.err(start, format!("{name} 需要字符串"))),
                };
                match crate::time::parse_iso(&text) {
                    Some((millis, offset)) => {
                        Value::Ok(Box::new(crate::time::datetime_value(millis, offset)))
                    }
                    None => Value::Err(Box::new(Value::Str(format!("无法解析时间: {text}")))),
                }
            }
            "Time.fromMillis" => {
                let millis = match args.first() {
                    Some(Value::Int(v)) => *v as i64,
                    _ => 0,
                };
                let offset = match args.get(1) {
                    Some(Value::Int(v)) => *v as i64,
                    _ => 0,
                };
                crate::time::datetime_value(millis, offset)
            }
            "Time.fromUnix" | "DateTime.fromUnix" => {
                let seconds = match args.first() {
                    Some(Value::Int(v)) => *v,
                    Some(Value::Float(v)) => *v as i128,
                    _ => return Err(self.err(start, format!("{name} 需要秒数"))),
                };
                let Some(millis) = seconds.checked_mul(1000) else {
                    return Err(self.err(start, format!("{name} 的秒数超出范围")));
                };
                let Ok(millis) = i64::try_from(millis) else {
                    return Err(self.err(start, format!("{name} 的秒数超出范围")));
                };
                crate::time::datetime_value(millis, 0)
            }
            "Time.duration" => {
                let unit = match args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "ms",
                };
                let amount = match args.get(1) {
                    Some(Value::Int(v)) => *v as i64,
                    Some(Value::Float(v)) => *v as i64,
                    _ => 0,
                };
                let Some(millis) = crate::time::duration_millis(unit, amount) else {
                    return Err(self.err(start, "Time.duration 的单位只能是 ms/s/m/h/d"));
                };
                crate::time::duration_value(millis)
            }
            // 单位对形式之外的构造：Duration.seconds(n) ≡ Duration.of(seconds: n) ≡ Time.duration("s", n)
            "Duration.seconds" => {
                let seconds = match args.first() {
                    Some(Value::Int(v)) => *v as i128,
                    Some(Value::Float(v)) => *v as i128,
                    _ => return Err(self.err(start, "Duration.seconds 需要秒数")),
                };
                let Some(millis) = seconds.checked_mul(1000) else {
                    return Err(self.err(start, "Duration.seconds 的秒数超出范围"));
                };
                let Ok(millis) = i64::try_from(millis) else {
                    return Err(self.err(start, "Duration.seconds 的秒数超出范围"));
                };
                crate::time::duration_value(millis)
            }
            // Duration.parse："P1DT2H" 这样的 ISO-8601 duration 子集（见 time.md）
            "Duration.parse" => {
                let text = match args.first() {
                    Some(Value::Str(s)) => s.clone(),
                    _ => return Err(self.err(start, "Duration.parse 需要字符串")),
                };
                match crate::time::parse_iso_duration(&text) {
                    Ok(millis) => Value::Ok(Box::new(crate::time::duration_value(millis))),
                    Err(message) => Value::Err(Box::new(Value::Str(message))),
                }
            }
            // List<MapEntry<K, V>> -> Map<K, V>：重复键后者胜（见 map.md 函数表）。
            "Map.from" => {
                let Some(Value::List(items)) = args.first() else {
                    return Err(self.err(start, "Map.from 需要一个 MapEntry 列表"));
                };
                // `args.first()` 借出的是 `&Value`，模式里的 `items` 是 `&Arc<..>`。
                let items: Vec<Value> = crate::value::lock_list(items).clone();
                let mut out: Vec<(Value, Value)> = Vec::new();
                for item in items {
                    let Value::Record { name, fields } = &item else {
                        return Err(self.err(start, "Map.from 的元素必须是 MapEntry"));
                    };
                    if name != "MapEntry" {
                        return Err(self.err(start, "Map.from 的元素必须是 MapEntry"));
                    }
                    let field = |want: &str| {
                        fields
                            .iter()
                            .find(|(f, _)| f == want)
                            .map(|(_, v)| v.clone())
                            .unwrap_or(Value::Null)
                    };
                    let key = field("key");
                    let value = field("value");
                    // 后来者胜：旧键原位删除，新值追加到末尾。
                    out.retain(|(existing, _)| *existing != key);
                    out.push((key, value));
                }
                Value::Map(out)
            }
            "Log.enabled" => {
                let level = match args.first() {
                    Some(Value::Str(s)) => s.clone(),
                    Some(other) => other.to_string(),
                    None => return Err(self.err(start, "Log.enabled 需要级别名")),
                };
                Value::Bool(crate::log::enabled(&level))
            }
            "Iter.repeat" => {
                self.iters.push(crate::iter::Iter::repeat(first.clone()));
                Value::Iter(self.iters.len() - 1)
            }
            "Regex.compile" => {
                let pattern = match args.first() {
                    Some(Value::Str(s)) => s.clone(),
                    _ => return Err(self.err(start, "Regex.compile 需要字符串")),
                };
                match crate::regexrt::compile(&pattern) {
                    Ok(re) => {
                        self.regexes.push(re);
                        Value::Ok(Box::new(Value::Regex(self.regexes.len() - 1)))
                    }
                    Err(e) => Value::Err(Box::new(Value::Str(e))),
                }
            }
            "Regex.escape" => Value::Str(crate::regexrt::escape(&text_arg(&first))),
            "Json.parse" => {
                let text = match args.first() {
                    Some(Value::Str(s)) => s.clone(),
                    Some(other) => other.to_string(),
                    None => return Err(self.err(start, "Json.parse 需要字符串")),
                };
                match self.parse_json(&text) {
                    Ok(value) => value,
                    Err(info) => Value::Err(Box::new(Value::JsonError(std::sync::Arc::new(info)))),
                }
            }
            "Json.of" => match crate::json::from_value(&first) {
                Ok(tree) => Value::json(tree),
                // of 的签名不是 Result：无法表示的值是调用错误，不是数据错误。
                Err(info) => return Err(self.err(start, info.message)),
            },
            "Json.serialize" => {
                let indent = match args.get(1) {
                    Some(Value::Int(n)) if *n >= 0 => *n as usize,
                    Some(Value::Int(_)) => {
                        return Err(self.err(start, "Json.serialize 的 indent 不能为负数"))
                    }
                    Some(_) => {
                        return Err(self.err(start, "Json.serialize 的 indent 必须是整数"))
                    }
                    None => 0,
                };
                let built = match &first {
                    Value::Json(tree) => Ok((**tree).clone()),
                    other => crate::json::from_value(other),
                };
                match built {
                    Ok(tree) => Value::Ok(Box::new(Value::Str(
                        crate::json::render_indented(&tree, indent),
                    ))),
                    Err(info) => Value::Err(Box::new(Value::JsonError(std::sync::Arc::new(info)))),
                }
            }
            "Json.equal" => {
                let (Some(a), Some(b)) = (args.first(), args.get(1)) else {
                    return Err(self.err(start, "Json.equal 需要两个 Json"));
                };
                match (a, b) {
                    (Value::Json(x), Value::Json(y)) => Value::Bool(crate::json::equal(x, y)),
                    _ => return Err(self.err(start, "Json.equal 需要两个 Json")),
                }
            }
            // 兼容旧名：文本 → Json 树 → 紧凑 JSON 文本
            "Json.stringify" => {
                match &first {
                    Value::Json(tree) => Value::Ok(Box::new(Value::Str(crate::json::render(tree)))),
                    other => match crate::json::value_to_text(other) {
                        Ok(text) => Value::Ok(Box::new(Value::Str(text))),
                        Err(e) => Value::Err(Box::new(Value::Str(e))),
                    },
                }
            }
            "Math.pow" => {
                let base = number(&first);
                let exp = args.get(1).and_then(number);
                match (base, exp) {
                    (Some(b), Some(e)) => Value::Float(b.powf(e)),
                    _ => return Err(self.err(start, "Math.pow 需要两个数值")),
                }
            }
            "Text.join" => {
                let sep = match args.first() {
                    Some(Value::Str(s)) => s.clone(),
                    _ => return Err(self.err(start, "Text.join 需要分隔符")),
                };
                let mut parts = Vec::new();
                for value in args.iter().skip(1) {
                    match value {
                        Value::List(shared) => {
                            // 快照先落地：`to_string` 是递归 Display，不能在持锁的迭代器里做。
                            let items: Vec<Value> = crate::value::lock_list(shared).clone();
                            parts.extend(items.iter().map(|v| v.to_string()))
                        }
                        other => parts.push(other.to_string()),
                    }
                }
                Value::Str(parts.join(&sep))
            }
            // assertNear(actual, expected, tolerance = 1e-9) -> None
            // （docs/stdlib/std/test.md 函数表：浮点比较，避免精确相等）。
            //
            // 失败**必须**走 Err，不能只 print 一行：`henosis test` 的失败数就是
            // 「test 块有没有 Err」的计数（main.rs 的 outcome.error），print 不算数。
            // 用户自己声明了 assertNear(...) 时让位（与自由函数 log 同一口径）。
            "assertNear" if self.fns.contains_key("assertNear") => return Ok(None),
            "assertNear" => {
                let (Some(actual), Some(expected)) =
                    (args.first().and_then(&number), args.get(1).and_then(&number))
                else {
                    return Err(self.err(
                        start,
                        "assertNear 需要三个数值：actual, expected, tolerance",
                    ));
                };
                let tolerance = match args.get(2) {
                    Some(value) => match number(value) {
                        Some(t) => t,
                        None => {
                            return Err(self.err(start, "assertNear 的 tolerance 必须是数值"))
                        }
                    },
                    // 文档给的是默认值 1e-9；缺省实参走这一格（解析器不管默认值）
                    None => 1e-9,
                };
                if tolerance < 0.0 || tolerance.is_nan() {
                    return Err(self.err(start, "assertNear 的 tolerance 不能为负"));
                }
                let diff = (actual - expected).abs();
                if diff <= tolerance {
                    Value::Unit
                } else {
                    let message = format!(
                        "assertNear 失败：实际 actual = {actual}，期望 expected = {expected}，容差 tolerance = {tolerance}（|actual - expected| = {diff}）"
                    );
                    return Err(self.err(start, message));
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    fn regex_of(&self, index: usize) -> Option<&crate::regexrt::Regex> {
        self.regexes.get(index)
    }

    fn is_response(value: &Value) -> bool {
        // HttpResponse 是 P1 之前的旧形状（0030 D1：过渡别名也返回同一个 Response）
        matches!(value, Value::Record { name, .. } if name == "HttpResponse" || name == "Response")
    }

    fn is_datetime(value: &Value) -> bool {
        matches!(value, Value::Record { name, .. } if name == "DateTime")
    }

    fn is_duration(value: &Value) -> bool {
        matches!(value, Value::Record { name, .. } if name == "Duration")
    }

    fn field(value: &Value, name: &str) -> Value {
        match value {
            Value::Record { fields, .. } => fields
                .iter()
                .find(|(f, _)| f == name)
                .map(|(_, v)| v.clone())
                .unwrap_or(Value::Null),
            _ => Value::Null,
        }
    }

    fn call_datetime(
        &mut self,
        receiver: &Value,
        name: &str,
        args: &[Value],
        start: usize,
    ) -> R<Option<Value>> {
        let millis = match Self::field(receiver, "unixMillis") {
            Value::Int(v) => v,
            _ => return Ok(None),
        };
        let offset = match Self::field(receiver, "offsetMinutes") {
            Value::Int(v) => v,
            _ => 0i128,
        };
        Ok(Some(match name {
            // toIso(zulu: Boolean = false)：true 时 UTC 写 Z（记号 XXX）
            "toIso" => {
                let zulu = match args.first() {
                    None => false,
                    Some(Value::Bool(value)) => *value,
                    Some(_) => return Err(self.err(start, "toIso 的参数必须是 Boolean")),
                };
                Value::Str(crate::time::iso_string_with_zulu(millis, offset, zulu))
            }
            "toDate" => Value::Str(crate::time::date_string(millis, offset)),
            "toTime" => Value::Str(crate::time::time_string(millis, offset)),
            "year" => Value::Int(crate::time::parts_of_i128(millis, offset).year as i128),
            "month" => Value::Int(crate::time::parts_of_i128(millis, offset).month as i128),
            "day" => Value::Int(crate::time::parts_of_i128(millis, offset).day as i128),
            "hour" => Value::Int(crate::time::parts_of_i128(millis, offset).hour as i128),
            "minute" => Value::Int(crate::time::parts_of_i128(millis, offset).minute as i128),
            "second" => Value::Int(crate::time::parts_of_i128(millis, offset).second as i128),
            "weekday" => Value::Int(crate::time::parts_of_i128(millis, offset).weekday as i128),
            "unixMillis" => Value::Int(millis),
            "add" => {
                let delta = match args.first() {
                    Some(v) if Self::is_duration(v) => match Self::field(v, "millis") {
                        Value::Int(d) => d,
                        _ => 0,
                    },
                    _ => return Err(self.err(start, "add 需要 Duration")),
                };
                // 带区域名的 DateTime 按 tzdata 在新瞬时重新求偏移（跨夏令时不留过期偏移）
                crate::time::datetime_shifted(receiver, (millis + delta) as i64)
            }
            "until" => {
                let other = match args.first() {
                    Some(v) if Self::is_datetime(v) => match Self::field(v, "unixMillis") {
                        Value::Int(d) => d,
                        _ => 0,
                    },
                    _ => return Err(self.err(start, "until 需要 DateTime")),
                };
                crate::time::duration_value((other - millis) as i64)
            }
            "inZone" => {
                let new_offset = match args.first() {
                    Some(Value::Int(v)) => *v,
                    _ => return Err(self.err(start, "inZone 需要分钟偏移")),
                };
                crate::time::datetime_value(millis as i64, new_offset as i64)
            }
            // t.at(zone)：换呈现偏移，瞬时不变（见 time.md 函数表）
            // 固定偏移（"UTC" / "+08:00"）直接用；IANA 名按 tzdata 在**这个瞬时**求偏移（含夏令时）。
            "at" => {
                let zone = match args.first() {
                    Some(Value::Str(text)) => text.clone(),
                    _ => return Err(self.err(start, "at 需要时区名")),
                };
                match crate::time::resolve_zone(&zone, millis as i64) {
                    Ok(resolved) => match resolved.name {
                        // 固定偏移构造的没有名字；IANA 名记住区域名，供 t.zone 回名
                        Some(name) => crate::time::datetime_value_with_zone(
                            millis as i64,
                            resolved.offset_minutes,
                            Some(name),
                        ),
                        None => crate::time::datetime_value(millis as i64, resolved.offset_minutes),
                    },
                    Err(message) => return Err(self.err(start, message)),
                }
            }
            // t.part(.year)：闭合选项集，按当前偏移读日历字段（见 time.md 函数表）
            "part" => {
                let field = match args.first() {
                    Some(Value::Str(text)) => text.trim_start_matches('.').to_string(),
                    _ => return Err(self.err(start, "part 需要 .year / .month / .day / .hour / .minute / .second / .weekday")),
                };
                let Some(code) = part_code(&field) else {
                    return Err(self.err(
                        start,
                        format!("part 不认识 .{field}（只支持 .year / .month / .day / .hour / .minute / .second / .weekday）"),
                    ));
                };
                match crate::time::part_by_code(millis as i64, offset as i64, code) {
                    Some(value) => Value::Int(value as i128),
                    None => return Err(self.err(start, format!("part 不认识 .{field}"))),
                }
            }
            // t.truncate(.day)：截断到单位边界，**偏移不变**（见 time.md 边界）
            "truncate" => {
                let unit = match args.first() {
                    Some(Value::Str(text)) => text.trim_start_matches('.').to_string(),
                    _ => return Err(self.err(start, "truncate 需要 .day / .hour / .minute / .second")),
                };
                let Some(code) = crate::time::truncate_unit_code(&unit) else {
                    return Err(self.err(
                        start,
                        format!("truncate 不认识 .{unit}（只支持 .day / .hour / .minute / .second）"),
                    ));
                };
                let Some(truncated) = crate::time::truncate_millis(millis as i64, offset as i64, code)
                else {
                    return Err(self.err(start, "truncate 的结果超出范围"));
                };
                // 固定偏移不变；带区域名的按 tzdata 在结果瞬时重新求偏移
                crate::time::datetime_shifted(receiver, truncated)
            }
            // t.unix：自 epoch 的整秒（属性，不带括号；属性读取见 member_property）
            "unix" => Value::Int(crate::time::unix_seconds(millis as i64) as i128),
            // t.format(pattern)：CLDR / .NET 记号的唯一实现（见 strfmt.rs）
            "format" => {
                let pattern = match args.first() {
                    Some(Value::Str(text)) => text.clone(),
                    _ => return Err(self.err(start, "format 需要 pattern 字符串")),
                };
                match crate::strfmt::format_pattern(millis as i64, offset as i64, &pattern) {
                    Ok(text) => Value::Str(text),
                    Err(message) => return Err(self.err(start, message)),
                }
            }
            _ => return Ok(None),
        }))
    }

    fn call_duration(
        &mut self,
        receiver: &Value,
        name: &str,
        args: &[Value],
        start: usize,
    ) -> R<Option<Value>> {
        let millis = match Self::field(receiver, "millis") {
            Value::Int(v) => v,
            _ => return Ok(None),
        };
        Ok(Some(match name {
            "toMillis" => Value::Int(millis),
            "toSeconds" => Value::Float(millis as f64 / 1000.0),
            "toMinutes" => Value::Float(millis as f64 / 60_000.0),
            "toHours" => Value::Float(millis as f64 / 3_600_000.0),
            "toDays" => Value::Float(millis as f64 / 86_400_000.0),
            "isNegative" => Value::Bool(millis < 0),
            // d.to(.milliseconds)：换算为整数单位，**向零截断**（见 time.md）
            "to" => {
                let unit = match args.first() {
                    Some(Value::Str(text)) => text.trim_start_matches('.').to_string(),
                    _ => return Err(self.err(start, "to 需要 .milliseconds / .seconds / .minutes / .hours / .days")),
                };
                let Some(code) = crate::time::duration_option_code(&unit) else {
                    return Err(self.err(
                        start,
                        format!("to 不认识 .{unit}（只支持 .milliseconds / .seconds / .minutes / .hours / .days）"),
                    ));
                };
                match crate::time::duration_to_unit(millis as i64, code) {
                    Some(value) => Value::Int(value as i128),
                    None => return Err(self.err(start, "to 的结果超出范围")),
                }
            }
            _ => return Ok(None),
        }))
    }

    /// `Duration.of(days:hours:minutes:seconds:)`：命名实参构造，缺省为 0。
    ///
    /// 名字是函数的一部分（与 `add` / `until` 的实参名同一条约定），因此这里
    /// 读节点的 `Param.text` 而不是通用 `args` 列表——后者已经把名字丢掉了。
    fn duration_of_call(&mut self, node: &Node) -> R<Value> {
        let mut days = 0i64;
        let mut hours = 0i64;
        let mut minutes = 0i64;
        let mut seconds = 0i64;
        for param in node.children.iter().skip(1) {
            if param.kind != NodeKind::Param {
                continue;
            }
            let field = param.text.clone().unwrap_or_default();
            let value = match param.children.first() {
                Some(expr) => self.eval(expr)?,
                None => continue,
            };
            let amount = match value {
                Value::Int(v) => i64::try_from(v)
                    .map_err(|_| self.err(node.start, format!("Duration.of 的 {field} 超出范围")))?,
                Value::Float(v) => v as i64,
                _ => {
                    return Err(self.err(
                        node.start,
                        format!("Duration.of 的 {field} 需要整数"),
                    ))
                }
            };
            match field.as_str() {
                "days" => days = amount,
                "hours" => hours = amount,
                "minutes" => minutes = amount,
                "seconds" => seconds = amount,
                other => {
                    return Err(self.err(
                        node.start,
                        format!("Duration.of 没有参数 {other}（只有 days / hours / minutes / seconds）"),
                    ))
                }
            }
        }
        match crate::time::duration_of(days, hours, minutes, seconds) {
            Some(millis) => Ok(crate::time::duration_value(millis)),
            None => Err(self.err(node.start, "Duration.of 的结果超出范围")),
        }
    }

    fn call_iter(
        &mut self,
        index: usize,
        name: &str,
        args: &[Value],
        start: usize,
    ) -> R<Option<Value>> {
        use crate::iter::Step;
        let Some(base) = self.iters.get(index).cloned() else {
            return Err(self.err(start, "无效的迭代器"));
        };
        let step_of = |value: &Value| -> R<usize> {
            match value {
                Value::Closure(c) => Ok(*c),
                _ => Err(RuntimeError { line: 0, message: "需要 lambda".into() }),
            }
        };
        let next = |interp: &mut Self, step: Step| {
            interp.iters.push(base.clone().with_step(step));
            Value::Iter(interp.iters.len() - 1)
        };
        Ok(Some(match name {
            "map" => next(self, Step::Map(step_of(&args[0])?)),
            "filter" => next(self, Step::Filter(step_of(&args[0])?)),
            "takeWhile" => next(self, Step::TakeWhile(step_of(&args[0])?)),
            "take" => match args.first() {
                Some(Value::Int(n)) => next(self, Step::Take((*n).max(0) as usize)),
                _ => return Err(self.err(start, "take 需要整数")),
            },
            "drop" => match args.first() {
                Some(Value::Int(n)) => next(self, Step::Skip((*n).max(0) as usize)),
                _ => return Err(self.err(start, "drop 需要整数")),
            },
            "chunk" => match args.first() {
                Some(Value::Int(n)) => next(self, Step::Chunk((*n).max(1) as usize)),
                _ => return Err(self.err(start, "chunk 需要整数")),
            },
            "to" => {
                let mode = match args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "list",
                };
                if mode != "list" {
                    return Err(self.err(start, "Iter.to 目前只支持 .list"));
                }
                let items = self.drain_iter(index, start)?;
                Value::list(items)
            }
            // 终结子（`iter.md:26-30`）：消费整条管道后聚合。与 List 的同名成员
            // 共用 `aggregate_terminal`，空集语义因此不可能两套。
            "sum" | "product" | "min" | "max" | "mean" => {
                let items = self.drain_iter(index, start)?;
                self.aggregate_terminal(name, &items, start)?
            }
            // `iter.md:9` 的终端 `fold`：与 `list.fold` 同名同义。
            // 缺这一条时 `xs.iter().fold(...)` 在解释器报「未实现的方法 .fold」，
            // 而后端早已能跑——正是「后端有、基准没有」那类反向缺陷。
            "fold" => {
                let mut acc = args.first().cloned().unwrap_or(Value::Null);
                let Some(Value::Closure(closure)) = args.get(1) else {
                    return Err(self.err(start, "fold 需要初始值与 lambda"));
                };
                let closure = *closure;
                let items = self.drain_iter(index, start)?;
                for item in items {
                    acc = self.call_closure(closure, vec![acc, item], start)?;
                }
                acc
            }
            _ => return Ok(None),
        }))
    }

    /// 对 lambda 的每个整数参数跑遍 [-100, 100]，全部为真才算通过。
    fn run_property(&mut self, name: &str, lambda: &Node) -> TestOutcome {
        let params: Vec<String> = lambda
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .filter_map(|p| p.text.clone())
            .collect();
        let Some(body) = body_of(lambda) else {
            return TestOutcome {
                name: name.to_string(),
                kind: TestKind::Property,
                error: Some(RuntimeError {
                    line: 0,
                    message: "property 缺少函数体".into(),
                }),
                snapshot: None,
            };
        };

        let bound = 100i128;
        let cases: u64 = match params.len() {
            0 => 1,
            1 => (bound * 2 + 1) as u64,
            _ => 2000,
        };
        for index in 0..cases {
            let mut args = Vec::new();
            for slot in 0..params.len() {
                let value = if slot == 0 {
                    (index as i128 % (bound * 2 + 1)) - bound
                } else {
                    (index as i128 * 7 + 3) % (bound * 2 + 1) - bound
                };
                args.push(Value::Int(value));
            }
            self.scopes = vec![Scope::default()];
            self.push_scope();
            for (param, value) in params.iter().zip(args.iter()) {
                self.bind(param, value.clone(), true);
            }
            let result = self.exec_stmt(&body);
            self.pop_scope();
            match result {
                // property 的表达式体为布尔：假即反例
                Ok(Flow::Value(Value::Bool(false))) => {
                    return TestOutcome {
                        name: name.to_string(),
                        kind: TestKind::Property,
                        error: Some(RuntimeError {
                            line: 0,
                            message: format!("反例: {}", args
                                .iter()
                                .map(|v| v.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")),
                        }),
                        snapshot: None,
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    return TestOutcome {
                        name: name.to_string(),
                        kind: TestKind::Property,
                        error: Some(error),
                        snapshot: None,
                    }
                }
            }
        }
        TestOutcome {
            name: name.to_string(),
            kind: TestKind::Property,
            error: None,
            snapshot: None,
        }
    }

    /// 参数化用例：`test "name" for [ (field: value), … ] { … }`（docs/stdlib/std/test.md）。
    ///
    /// `rows` 是 parser 收下的 `List`（每条一个 `Map`，键是 `DotName`）：这里只取
    /// 字段名与值表达式，**逐条**先求值该条记录、再把它绑进新作用域跑一遍块。
    /// 逐条求值（而不是先整体求值列表）保证副作用顺序与书写顺序一致，也让一条记录
    /// 引用上一条的结果这种事不会悄悄发生（每条都在自己的作用域里）。
    fn run_test_rows(&mut self, rows: &Node, body: &Node) -> R<()> {
        if rows.children.is_empty() {
            return Err(self.err(
                rows.start,
                "test for 的记录列表为空：至少需要一条 (field: value)",
            ));
        }
        for (index, row) in rows.children.iter().enumerate() {
            if row.kind != NodeKind::Map {
                return Err(self.err(row.start, "test for 的每一条必须是 (field: value, …)"));
            }
            let mut bindings: Vec<(String, Binding)> = Vec::new();
            for field in &row.children {
                if field.kind != NodeKind::Binary || field.children.len() < 2 {
                    return Err(self.err(field.start, "test for 的记录字段缺少值表达式"));
                }
                let key = &field.children[0];
                let Some(name) = key.text.clone().filter(|name| !name.is_empty()) else {
                    return Err(self.err(field.start, "test for 的记录字段名必须是标识符"));
                };
                let value = self.eval(&field.children[1])?;
                bindings.push((name, Binding { value, mutable: false }));
            }
            self.push_scope_with(bindings);
            let result = self.exec_stmt(body);
            self.pop_scope();
            if let Err(error) = result {
                // 带上第几条记录（1 起）：只报一条断言失败的话看不出是哪组数据
                return Err(RuntimeError {
                    line: error.line,
                    message: format!("参数化第 {} 条记录失败：{}", index + 1, error.message),
                });
            }
        }
        Ok(())
    }

    /// 聚合终结子：`sum` / `product` / `min` / `max` / `mean`。
    ///
    /// `iter.md:26-30` 把它们定义在 `Iter` 上，`list.md` 提供同名便捷形态。
    /// 两处共用这一份实现——各写一遍必然分叉，而「物化后再聚合」与「直接聚合」
    /// 必须是同一批值。空集语义按文档：`sum -> 0`（幺元）、`product -> 1`（幺元）、
    /// `min` / `max` / `mean -> null`。
    fn aggregate_terminal(&self, name: &str, items: &[Value], start: usize) -> R<Value> {
        match name {
            "sum" => {
                let mut int_total: i128 = 0;
                let mut float_total: f64 = 0.0;
                let mut is_float = false;
                for item in items {
                    match item {
                        Value::Int(i) => {
                            int_total += *i;
                            float_total += *i as f64;
                        }
                        Value::Float(f) => {
                            is_float = true;
                            float_total += *f;
                        }
                        _ => return Err(self.err(start, "sum 需要数值列表".to_string())),
                    }
                }
                Ok(if is_float {
                    Value::Float(float_total)
                } else {
                    Value::Int(int_total)
                })
            }
            "product" => {
                let mut total: i128 = 1;
                for item in items {
                    match item {
                        Value::Int(i) => total *= *i,
                        _ => return Err(self.err(start, "product 需要整数列表".to_string())),
                    }
                }
                Ok(Value::Int(total))
            }
            "mean" => {
                if items.is_empty() {
                    return Ok(Value::Null);
                }
                let mut total = 0.0;
                for item in items {
                    match item {
                        Value::Int(i) => total += *i as f64,
                        Value::Float(f) => total += f,
                        _ => return Err(self.err(start, "mean 需要数值列表".to_string())),
                    }
                }
                Ok(Value::Float(total / items.len() as f64))
            }
            "min" | "max" => {
                if items.is_empty() {
                    return Ok(Value::Null);
                }
                let mut best = items[0].clone();
                for item in items.iter().skip(1) {
                    let replace = match (name, item, &best) {
                        ("min", Value::Int(a), Value::Int(b)) => a < b,
                        ("max", Value::Int(a), Value::Int(b)) => a > b,
                        ("min", Value::Float(a), Value::Float(b)) => a < b,
                        ("max", Value::Float(a), Value::Float(b)) => a > b,
                        ("min", Value::Str(a), Value::Str(b)) => a < b,
                        ("max", Value::Str(a), Value::Str(b)) => a > b,
                        _ => return Err(self.err(start, "min/max 需要同类型列表".to_string())),
                    };
                    if replace {
                        best = item.clone();
                    }
                }
                Ok(best)
            }
            other => Err(self.err(start, format!("{other} 不是聚合终结子"))),
        }
    }

    fn drain_iter(&mut self, index: usize, start: usize) -> R<Vec<Value>> {
        let Some(iter) = self.iters.get(index).cloned() else {
            return Err(self.err(start, "无效的迭代器"));
        };
        let mut out: Vec<Value> = Vec::new();
        let mut pending: Vec<Value> = Vec::new();
        let mut taken = 0usize;
        let mut skipped = 0usize;
        let mut cursor = 0usize;

        loop {
            let next = match &iter.source {
                crate::iter::Source::List(items) => items.get(cursor).cloned(),
                crate::iter::Source::Repeat(value) => Some(value.clone()),
            };
            let Some(mut value) = next else { break };
            cursor += 1;

            let mut keep = true;
            let mut stop = false;
            for step in &iter.steps {
                use crate::iter::Step;
                match step {
                    Step::Skip(n) => {
                        if skipped < *n {
                            skipped += 1;
                            keep = false;
                        }
                    }
                    Step::Take(n) => {
                        if taken >= *n {
                            stop = true;
                            break;
                        }
                    }
                    Step::Map(closure) => {
                        value = self.call_closure(*closure, vec![value], start)?;
                    }
                    Step::Filter(closure) => {
                        let verdict = self.call_closure(*closure, vec![value.clone()], start)?;
                        if verdict.truthy() != Some(true) {
                            keep = false;
                            break;
                        }
                    }
                    Step::TakeWhile(closure) => {
                        let verdict = self.call_closure(*closure, vec![value.clone()], start)?;
                        if verdict.truthy() != Some(true) {
                            stop = true;
                            break;
                        }
                    }
                    Step::Chunk(size) => {
                        pending.push(value.clone());
                        if pending.len() == *size {
                            out.push(Value::list(std::mem::take(&mut pending)));
                        }
                        keep = false;
                        break;
                    }
                }
            }
            if stop {
                break;
            }
            if keep {
                taken += 1;
                out.push(value);
            }
        }
        if !pending.is_empty() {
            out.push(Value::list(pending));
        }
        Ok(out)
    }

    /// `Json.parse` 的完整语义：先解析成树，再按期望类型（来自 `let` 标注）转换。
    ///
    /// 没有目标标注时得到无类型树（`Ok(Json)`）；目标类型写 `Json` 也是树。
    fn parse_json(&self, text: &str) -> Result<Value, crate::json::JsonErrorInfo> {
        let tree = crate::json::parse_strict(text)
            .map_err(|error| crate::json::JsonErrorInfo::parse(error.position, error.message))?;
        let Some(expected) = self.expected.clone() else {
            return Ok(Value::Ok(Box::new(Value::json(tree))));
        };
        let target = match &expected {
            ExpectedType::Named(name) if name == "Json" => {
                return Ok(Value::Ok(Box::new(Value::json(tree))));
            }
            // Result<T, E>：目标类型是 T；Json.parse 本身已经返回 Result。
            ExpectedType::Generic(base, args) if base == "Result" && !args.is_empty() => {
                args[0].clone()
            }
            other => other.clone(),
        };
        if matches!(&target, ExpectedType::Named(name) if name == "Json") {
            return Ok(Value::Ok(Box::new(Value::json(tree))));
        }
        let value = self.json_to_expected(&tree, &target, "")?;
        Ok(Value::Ok(Box::new(value)))
    }

    /// Json 树 → 目标类型的语言值；失败是 `ShapeError`（带 JSON Pointer）。
    fn json_to_expected(
        &self,
        tree: &crate::json::Json,
        expected: &ExpectedType,
        path: &str,
    ) -> Result<Value, crate::json::JsonErrorInfo> {
        use crate::json::Json;
        let mismatch = |want: &str, got: &Json| {
            crate::json::JsonErrorInfo::shape(
                path,
                format!("期望{want}，实际是{}", json_kind_name(got)),
            )
        };
        match expected {
            ExpectedType::Nullable(inner) => {
                if matches!(tree, Json::Null) {
                    return Ok(Value::Null);
                }
                self.json_to_expected(tree, inner, path)
            }
            ExpectedType::Named(name) => match name.as_str() {
                "Json" => Ok(Value::json(tree.clone())),
                "String" | "Text" => match tree {
                    Json::Str(text) => Ok(Value::Str(text.clone())),
                    other => Err(mismatch("字符串", other)),
                },
                "Integer" => match tree {
                    Json::Num(n) if n.fract() == 0.0 && n.is_finite() && n.abs() < 9e15 => {
                        Ok(Value::Int(*n as i128))
                    }
                    other => Err(mismatch("整数", other)),
                },
                "Number" | "Decimal" => match tree {
                    Json::Num(n) => Ok(Value::Float(*n)),
                    other => Err(mismatch("数字", other)),
                },
                "Boolean" | "Bool" => match tree {
                    Json::Bool(b) => Ok(Value::Bool(*b)),
                    other => Err(mismatch("布尔值", other)),
                },
                // 没有类型实参的 List / Map：元素保留成 Json 树。
                "List" | "Array" => match tree {
                    Json::Arr(items) => Ok(Value::list(
                        items.iter().map(|item| Value::json(item.clone())).collect(),
                    )),
                    other => Err(mismatch("数组", other)),
                },
                "Map" => match tree {
                    Json::Obj(items) => Ok(Value::Map(
                        items
                            .iter()
                            .map(|(key, value)| {
                                (Value::Str(key.clone()), Value::json(value.clone()))
                            })
                            .collect(),
                    )),
                    other => Err(mismatch("对象", other)),
                },
                record if self.records.contains_key(record) => {
                    let Json::Obj(items) = tree else {
                        return Err(mismatch("对象", tree));
                    };
                    let field_types = self
                        .record_field_types
                        .get(record)
                        .cloned()
                        .unwrap_or_default();
                    let mut fields = Vec::with_capacity(field_types.len());
                    for (field, ty) in field_types {
                        let field_path = crate::json::push_pointer(path, &field);
                        let declared = expected_type_from_text(&ty);
                        let found = items.iter().find(|(key, _)| *key == field);
                        let value = match found {
                            Some((_, value)) => {
                                self.json_to_expected(value, &declared, &field_path)?
                            }
                            None if matches!(declared, ExpectedType::Nullable(_)) => Value::Null,
                            None => {
                                return Err(crate::json::JsonErrorInfo::shape(
                                    field_path,
                                    format!("缺少字段 {field}"),
                                ));
                            }
                        };
                        fields.push((field, value));
                    }
                    Ok(Value::Record {
                        name: record.to_string(),
                        fields,
                    })
                }
                other => Err(crate::json::JsonErrorInfo::shape(
                    path,
                    format!("Json.parse 不支持的目标类型 {other}"),
                )),
            },
            ExpectedType::Generic(base, args) if base == "List" => match tree {
                Json::Arr(items) => {
                    let mut out = Vec::with_capacity(items.len());
                    for (index, item) in items.iter().enumerate() {
                        let item_path = crate::json::push_pointer(path, &index.to_string());
                        let inner = args.first().cloned().unwrap_or(ExpectedType::Named("Json".into()));
                        out.push(self.json_to_expected(item, &inner, &item_path)?);
                    }
                    Ok(Value::list(out))
                }
                other => Err(mismatch("数组", other)),
            },
            ExpectedType::Generic(base, args) if base == "Map" => match tree {
                Json::Obj(items) => {
                    let inner = args.get(1).cloned().unwrap_or(ExpectedType::Named("Json".into()));
                    let mut out = Vec::with_capacity(items.len());
                    for (key, item) in items {
                        let item_path = crate::json::push_pointer(path, key);
                        out.push((
                            Value::Str(key.clone()),
                            self.json_to_expected(item, &inner, &item_path)?,
                        ));
                    }
                    Ok(Value::Map(out))
                }
                other => Err(mismatch("对象", other)),
            },
            ExpectedType::Generic(base, _) => Err(crate::json::JsonErrorInfo::shape(
                path,
                format!("Json.parse 不支持的目标类型 {base}"),
            )),
        }
    }

    fn call_builtin(
        &mut self,
        receiver: &Value,
        name: &str,
        args: &[Value],
        start: usize,
    ) -> R<Option<Value>> {
        let bad = |interp: &Interp, msg: &str| interp.err(start, msg.to_string());
        if Self::is_response(receiver) {
            if name == "isOk" {
                let status = match Self::field(receiver, "status") {
                    Value::Int(v) => v,
                    _ => 0,
                };
                return Ok(Some(Value::Bool(status >= 200 && status < 300)));
            }
        }
        // net 的实例方法：Url / Header / Response / NetError（0030 D3.4 / D4.2 / D5.2 / D2）
        if let Some(result) = crate::net::method(receiver, name, args) {
            return match result {
                Ok(value) => Ok(Some(value)),
                Err(message) => Err(self.err(start, message)),
            };
        }
        if let Value::Iter(index) = receiver {
            if let Some(value) = self.call_iter(*index, name, args, start)? {
                return Ok(Some(value));
            }
        }
        if Self::is_datetime(receiver) {
            if let Some(value) = self.call_datetime(receiver, name, args, start)? {
                return Ok(Some(value));
            }
        }
        if Self::is_duration(receiver) {
            if let Some(value) = self.call_duration(receiver, name, args, start)? {
                return Ok(Some(value));
            }
        }
        // LogEntry.format()：人读单行（见 log.md 函数表）
        if name == "format" {
            if matches!(receiver, Value::Record { name, .. } if name == "LogEntry") {
                return Ok(Some(Value::Str(crate::log::format_entry(receiver))));
            }
        }
        match receiver {
            // 列表方法都是只读的：先取一份元素快照，避免与闭包调用时的借用冲突
            Value::List(shared) => {
                let items: Vec<Value> = crate::value::lock_list(shared).clone();
                match name {
                "isEmpty" => Ok(Some(Value::Bool(items.is_empty()))),
                // 显式深拷贝：列表默认共享，独立副本只能靠 clone（见 0003）
                "clone" => Ok(Some(Value::list(
                    items.iter().map(|v| v.deep_clone()).collect(),
                ))),
                "get" => {
                    let index = match args.first() {
                        Some(Value::Int(i)) => *i,
                        _ => return Err(bad(self, "get 需要整数下标")),
                    };
                    Ok(Some(if index < 0 || index as usize >= items.len() {
                        Value::Null
                    } else {
                        items[index as usize].clone()
                    }))
                }
                "slice" => {
                    let from = arg_int(args, 0).unwrap_or(0).max(0) as usize;
                    let to = arg_int(args, 1).unwrap_or(items.len() as i128).max(0) as usize;
                    let to = to.min(items.len());
                    let from = from.min(to);
                    Ok(Some(Value::list(items[from..to].to_vec())))
                }
                "concat" => match args.first() {
                    Some(Value::List(other)) => {
                        let mut out = items.clone();
                        // 快照先落地（与其它点同形），锁不跨语句。
                        let extra: Vec<Value> = crate::value::lock_list(other).clone();
                        out.extend(extra);
                        Ok(Some(Value::list(out)))
                    }
                    _ => Err(bad(self, "concat 需要列表")),
                },
                "join" => {
                    let sep = match args.first() {
                        Some(Value::Str(s)) => s.clone(),
                        _ => return Err(bad(self, "join 需要字符串分隔符")),
                    };
                    let parts: Vec<String> = items.iter().map(|v| v.to_string()).collect();
                    Ok(Some(Value::Str(parts.join(&sep))))
                }
                // 聚合终结子：List 与 Iter 共用同一份实现（见 aggregate_terminal），
                // 否则「物化后再聚合」与「直接聚合」会给出两套语义。
                "sum" | "product" | "min" | "max" | "mean" => {
                    Ok(Some(self.aggregate_terminal(name, &items, start)?))
                }
                "contains" => {
                    let needle = args.first().cloned().unwrap_or(Value::Null);
                    Ok(Some(Value::Bool(items.iter().any(|v| *v == needle))))
                }
                "iter" => {
                    self.iters.push(crate::iter::Iter::from_list(items.clone()));
                    Ok(Some(Value::Iter(self.iters.len() - 1)))
                }
                "map" => {
                    let Some(Value::Closure(index)) = args.first() else {
                        return Err(bad(self, "map 需要 lambda"));
                    };
                    let index = *index;
                    let mut out = Vec::with_capacity(items.len());
                    for item in items.clone() {
                        out.push(self.call_closure(index, vec![item], start)?);
                    }
                    Ok(Some(Value::list(out)))
                }
                "filter" => {
                    let Some(Value::Closure(index)) = args.first() else {
                        return Err(bad(self, "filter 需要 lambda"));
                    };
                    let index = *index;
                    let mut out = Vec::new();
                    for item in items.clone() {
                        let keep = self.call_closure(index, vec![item.clone()], start)?;
                        if keep.truthy() == Some(true) {
                            out.push(item);
                        }
                    }
                    Ok(Some(Value::list(out)))
                }
                "fold" => {
                    let mut acc = args.first().cloned().unwrap_or(Value::Null);
                    let Some(Value::Closure(index)) = args.get(1) else {
                        return Err(bad(self, "fold 需要初始值与 lambda"));
                    };
                    let index = *index;
                    for item in items.clone() {
                        acc = self.call_closure(index, vec![acc, item], start)?;
                    }
                    Ok(Some(acc))
                }
                "sorted" => {
                    let mut out = items.clone();
                    let mut error = None;
                    out.sort_by(|a, b| match (a, b) {
                        (Value::Int(x), Value::Int(y)) => x.cmp(y),
                        (Value::Float(x), Value::Float(y)) => {
                            x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal)
                        }
                        (Value::Str(x), Value::Str(y)) => x.cmp(y),
                        _ => {
                            error = Some("sorted 需要同类型元素");
                            std::cmp::Ordering::Equal
                        }
                    });
                    if let Some(msg) = error {
                        return Err(bad(self, msg));
                    }
                    Ok(Some(Value::list(out)))
                }
                "distinct" => {
                    let mut out: Vec<Value> = Vec::new();
                    for item in &items {
                        if !out.contains(item) {
                            out.push(item.clone());
                        }
                    }
                    Ok(Some(Value::list(out)))
                }
                // LINQ 风格的 take/drop：不足 / 超出都不报错。
                // 这两个是 List 上的方法（Iter 上的同名方法在别处），语义一致：
                // take(n) 取前 n 个，drop(n) 跳过前 n 个。
                "take" => {
                    let Some(n) = arg_int(args, 0) else {
                        return Err(bad(self, "take 需要整数实参"));
                    };
                    Ok(Some(Value::list(items.iter().take(n.max(0) as usize).cloned().collect())))
                }
                "drop" => {
                    let Some(n) = arg_int(args, 0) else {
                        return Err(bad(self, "drop 需要整数实参"));
                    };
                    Ok(Some(Value::list(items.iter().skip(n.max(0) as usize).cloned().collect())))
                }
                _ => Ok(None),
                }
            }
            Value::Int(value) => match name {
                "abs" => Ok(Some(Value::Int(value.abs()))),
                "sign" => Ok(Some(Value::Int(math_sign_int(*value)))),
                "gcd" => {
                    let Some(other) = arg_int(args, 0) else {
                        return Err(bad(self, "gcd 需要整数实参"));
                    };
                    Ok(Some(Value::Int(math_gcd(*value, other))))
                }
                "lcm" => {
                    let Some(other) = arg_int(args, 0) else {
                        return Err(bad(self, "lcm 需要整数实参"));
                    };
                    match math_lcm(*value, other) {
                        Ok(result) => Ok(Some(Value::Int(result))),
                        Err(error) => Err(bad(self, &error)),
                    }
                }
                "pow" => {
                    let Some(exponent) = arg_int(args, 0) else {
                        return Err(bad(self, "pow 需要整数实参"));
                    };
                    match math_int_pow(*value, exponent) {
                        Ok(result) => Ok(Some(Value::Int(result))),
                        Err(error) => Err(bad(self, &error)),
                    }
                }
                "clamp" => {
                    let (Some(lo), Some(hi)) = (arg_int(args, 0), arg_int(args, 1)) else {
                        return Err(bad(self, "clamp 需要两个整数实参"));
                    };
                    if lo > hi {
                        return Err(bad(self, "clamp 的下界不能大于上界"));
                    }
                    Ok(Some(Value::Int((*value).clamp(lo, hi))))
                }
                "isEven" => Ok(Some(Value::Bool(value % 2 == 0))),
                "isOdd" => Ok(Some(Value::Bool(value % 2 != 0))),
                _ => Ok(None),
            },
            Value::Float(value) => match name {
                "abs" => Ok(Some(Value::Float(value.abs()))),
                "floor" => Ok(Some(Value::Int(value.floor() as i128))),
                "ceil" => Ok(Some(Value::Int(value.ceil() as i128))),
                "round" => Ok(Some(Value::Int(value.round() as i128))),
                "trunc" => Ok(Some(Value::Int(value.trunc() as i128))),
                "sqrt" => {
                    if *value < 0.0 {
                        Ok(Some(Value::Err(Box::new(Value::Str(
                            "Math.sqrt 的参数不能为负".into(),
                        )))))
                    } else {
                        Ok(Some(Value::Ok(Box::new(Value::Float(value.sqrt())))))
                    }
                }
                _ => Ok(None),
            },
            Value::Cell(inner) => match name {
                // advance(.after) = 先取当前值再推进；advance(.before) = 先推进再取
                "advance" => {
                    let mode = match args.first() {
                        Some(Value::Str(text)) => text.trim_start_matches('.').to_string(),
                        _ => return Err(bad(self, "advance 需要 .after 或 .before")),
                    };
                    let step = match args.get(1) {
                        Some(Value::Int(n)) => *n,
                        Some(_) => return Err(bad(self, "advance 的步长必须是整数")),
                        None => 1,
                    };
                    // **单锁读-改-写**（0031 D8.1 / C6）：早先是「lock→clone→lock→写」
                    // 两把独立的锁，单线程下无碍，跨段并发时会丢更新
                    // （两段同时读到同一个旧值，后写的覆盖先写的）。
                    // 现在整段读改写只持一次锁，中间没有第二个加锁动作，
                    // 也不会重入（`Value::Int` 的算术不碰这把锁）。
                    let mut guard = crate::value::lock_cell(inner);
                    // 借匹配而不是 `let ... = *guard`：从 MutexGuard 的 deref
                    // 位置上**移动**值不是合法操作（Value 不是 Copy）。
                    let value = match &*guard {
                        Value::Int(current) => *current,
                        _ => return Err(bad(self, "advance 需要整数单元")),
                    };
                    let next = value + step;
                    // 从这里到 match 结束都**只有一次加锁**：读、算、写都在同一把锁里。
                    // guard 在三个分支里都自然析构（没有显式 drop），语义等价。
                    match mode.as_str() {
                        "after" => {
                            *guard = Value::Int(next);
                            Ok(Some(Value::Int(value)))
                        }
                        "before" => {
                            *guard = Value::Int(next);
                            Ok(Some(Value::Int(next)))
                        }
                        other => Err(self.err(start, format!("advance 不认识 .{other}"))),
                    }
                }
                "jump" => {
                    let value = args.first().cloned().unwrap_or(Value::Int(0));
                    *crate::value::lock_cell(inner) = value;
                    Ok(Some(Value::Unit))
                }
                _ => Ok(None),
            },
            Value::Map(entries) => match name {
                "isEmpty" => Ok(Some(Value::Bool(entries.is_empty()))),
                "get" => {
                    let key = args.first().cloned().unwrap_or(Value::Null);
                    Ok(Some(
                        entries
                            .iter()
                            .find(|(k, _)| *k == key)
                            .map(|(_, v)| v.clone())
                            .unwrap_or(Value::Null),
                    ))
                }
                "keys" => Ok(Some(Value::list(entries.iter().map(|(k, _)| k.clone()).collect()))),
                "values" => Ok(Some(Value::list(entries.iter().map(|(_, v)| v.clone()).collect()))),
                // List 到 Map 的唯一入口是 Map.from；这是 Map 到 List 的唯一出口。
                "entries" => Ok(Some(Value::list(
                    entries
                        .iter()
                        .map(|(k, v)| Value::Record {
                            name: "MapEntry".to_string(),
                            fields: vec![("key".to_string(), k.clone()), ("value".to_string(), v.clone())],
                        })
                        .collect(),
                ))),
                // 文档名是 has；contains 是早期实现的别名，保留以不打断既有程序。
                "has" | "contains" => {
                    let key = args.first().cloned().unwrap_or(Value::Null);
                    Ok(Some(Value::Bool(entries.iter().any(|(k, _)| *k == key))))
                }
                // 更新一律返回新 Map，原值不动（见 map.md）
                "set" => {
                    let key = args.first().cloned().unwrap_or(Value::Null);
                    let value = args.get(1).cloned().unwrap_or(Value::Null);
                    let mut out = entries.clone();
                    match out.iter().position(|(k, _)| *k == key) {
                        Some(index) => out[index].1 = value,
                        None => out.push((key, value)),
                    }
                    Ok(Some(Value::Map(out)))
                }
                "remove" => {
                    let key = args.first().cloned().unwrap_or(Value::Null);
                    let out: Vec<(Value, Value)> =
                        entries.iter().filter(|(k, _)| *k != key).cloned().collect();
                    Ok(Some(Value::Map(out)))
                }
                // 与列表的 map / filter 同一条限制：实参必须是 lambda（不是具名函数）
                "mapValues" => {
                    let Some(Value::Closure(index)) = args.first() else {
                        return Err(bad(self, "mapValues 需要一个 lambda 实参"));
                    };
                    let index = *index;
                    let mut out: Vec<(Value, Value)> = Vec::with_capacity(entries.len());
                    for (key, value) in entries.iter() {
                        let mapped = self.call_closure(index, vec![value.clone()], start)?;
                        out.push((key.clone(), mapped));
                    }
                    Ok(Some(Value::Map(out)))
                }
                _ => Ok(None),
            },
            // Json 的成员：at 是唯一的寻址入口；长度与 isEmpty 与 Countable 一致。
            Value::Json(tree) => match name {
                "at" => {
                    let path = match args.first() {
                        Some(Value::Str(text)) => text.clone(),
                        Some(other) => return Err(bad(self, &format!("at 需要字符串路径，得到 {other}"))),
                        None => return Err(bad(self, "at 需要字符串路径")),
                    };
                    Ok(Some(match crate::json::pointer(tree, &path) {
                        Some(found) => Value::json(found.clone()),
                        None => Value::Null,
                    }))
                }
                "length" => Ok(Some(Value::Int(crate::json::length(tree) as i128))),
                "isEmpty" => Ok(Some(Value::Bool(crate::json::length(tree) == 0))),
                _ => Ok(None),
            },
            Value::JsonError(info) => match name {
                "message" => Ok(Some(Value::Str(info.message.clone()))),
                _ => Ok(None),
            },
            Value::Regex(index) => {
                let Some(re) = self.regex_of(*index).cloned() else {
                    return Err(bad(self, "无效的正则对象"));
                };
                let text = match args.first() {
                    Some(Value::Str(s)) => s.clone(),
                    _ => return Err(bad(self, "正则方法需要字符串实参")),
                };
                match name {
                    "isMatch" => Ok(Some(Value::Bool(re.is_match(&text)))),
                    "find" => Ok(Some(match re.find(&text) {
                        Some(m) => Value::Str(m),
                        None => Value::Null,
                    })),
                    "findAll" => Ok(Some(Value::list(
                        re.find_all(&text).into_iter().map(Value::Str).collect(),
                    ))),
                    "replace" => {
                        let with = match args.get(1) {
                            Some(Value::Str(s)) => s.clone(),
                            _ => return Err(bad(self, "replace 需要替换文本")),
                        };
                        Ok(Some(Value::Str(re.replace_all(&text, &with))))
                    }
                    "split" => Ok(Some(Value::list(
                        re.split(&text).into_iter().map(Value::Str).collect(),
                    ))),
                    _ => Ok(None),
                }
            }
            // ---- Bytes（ADR 0044 P0 的最小方法集）----
            //
            // 契约：不可变、每个变换返回新值；\`slice\` 复制一份（零拷贝留待流式阶段）。
            // hex / base64 / toList / fromList 本期**明确报未实现**，不静默退化成 List。
            Value::Bytes(bytes) => match name {
                "isEmpty" => Ok(Some(Value::Bool(bytes.is_empty()))),
                "length" => Ok(Some(Value::Int(bytes.len() as i128))),
                "get" => {
                    let index = match args.first() {
                        Some(Value::Int(i)) => *i,
                        _ => return Err(bad(self, "get 需要整数下标")),
                    };
                    Ok(Some(if index < 0 || index as usize >= bytes.len() {
                        Value::Null
                    } else {
                        Value::Int(bytes[index as usize] as i128)
                    }))
                }
                "slice" => {
                    let from = arg_int(args, 0).unwrap_or(0).max(0) as usize;
                    let to = arg_int(args, 1).unwrap_or(bytes.len() as i128).max(0) as usize;
                    let to = to.min(bytes.len());
                    let from = from.min(to);
                    Ok(Some(Value::Bytes(Arc::from(&bytes[from..to]))))
                }
                "concat" => match args.first() {
                    Some(Value::Bytes(other)) => {
                        let mut out = Vec::with_capacity(bytes.len() + other.len());
                        out.extend_from_slice(bytes);
                        out.extend_from_slice(other);
                        Ok(Some(Value::Bytes(Arc::from(out))))
                    }
                    _ => Err(bad(self, "concat 需要 Bytes")),
                },
                // 严格 UTF-8 解码：非法序列返回 Err，绝不做替换字符解码（ADR 0044 D1 / D7）。
                "text" => Ok(Some(match std::str::from_utf8(bytes) {
                    Ok(text) => Value::Ok(Box::new(Value::Str(text.to_string()))),
                    Err(error) => Value::Err(Box::new(Value::Str(format!(
                        "Bytes.text()：不是合法的 UTF-8（第 {} 个字节起）",
                        error.valid_up_to()
                    )))),
                })),
                // 不可变值的 clone 就是身份复制（ADR 0044 D1）
                "clone" => Ok(Some(receiver.clone())),
                // `b.to(.hex)` / `b.to(.base64)`（ADR 0044 D2）：选项名与
                // `Text.to(.upper)` 同一种写法（IR 里是去点号的 Text）。
                "to" => {
                    let option = match args.first() {
                        Some(Value::Str(option)) => option.trim_start_matches('.').to_string(),
                        _ => return Err(bad(self, "to 需要 .hex / .base64 之类的选项")),
                    };
                    match option.as_str() {
                        "hex" => Ok(Some(Value::Str(bytes_to_hex(bytes)))),
                        "base64" => Ok(Some(Value::Str(bytes_to_base64(bytes)))),
                        other => Err(bad(
                            self,
                            &format!("Bytes.to 不认识 .{other}（只支持 .hex / .base64）"),
                        )),
                    }
                }
                // 迁移口：`b.toList() -> List<Integer>`，显式 O(n)（ADR 0044 D2 / D8）。
                "toList" => Ok(Some(Value::list(
                    bytes.iter().map(|byte| Value::Int(*byte as i128)).collect(),
                ))),
                _ => Ok(None),
            },
            Value::Str(text) => match name {
                // 文本**没有** `.isEmpty()`：`isEmpty` 只在 List / Map 的
                // `Countable` 契约上（`list.md:17` / `map.md:22`），`text.md` 没有登记。
                // 以前这里给 `text.is_empty()`——那是文档之外的一种语义，与
                // `Text.length`（code point 数）同类。见 `TEXT_ISEMPTY_MESSAGE`。
                "isEmpty" => Err(bad(self, crate::check::TEXT_ISEMPTY_MESSAGE)),
                "count" => {
                    let unit = match args.first() {
                        Some(Value::Str(u)) => u.as_str(),
                        _ => "inGrapheme",
                    };
                    let n = if unit == "inByte" {
                        text.len()
                    } else {
                        // 近似：grapheme 统一按 char 计（无 unicode 依赖，已记录偏离）
                        text.chars().count()
                    };
                    Ok(Some(Value::Int(n as i128)))
                }
                "to" => {
                    let mode = match args.first() {
                        Some(Value::Str(m)) => m.as_str(),
                        _ => return Err(bad(self, "to 需要 .upper / .lower 之类的选项")),
                    };
                    Ok(Some(Value::Str(match mode {
                        "upper" => text.to_uppercase(),
                        "lower" => text.to_lowercase(),
                        _ => return Err(bad(self, "未知的大小写选项")),
                    })))
                }
                "trim" => Ok(Some(Value::Str(text.trim().to_string()))),
                "split" => {
                    let sep = match args.first() {
                        Some(Value::Str(s)) => s.clone(),
                        _ => return Err(bad(self, "split 需要字符串分隔符")),
                    };
                    let parts: Vec<Value> = if sep.is_empty() {
                        text.chars().map(|c| Value::Str(c.to_string())).collect()
                    } else {
                        text.split(&sep).map(|s| Value::Str(s.to_string())).collect()
                    };
                    Ok(Some(Value::list(parts)))
                }
                "replace" => {
                    let (old, new) = match (args.first(), args.get(1)) {
                        (Some(Value::Str(o)), Some(Value::Str(n))) => (o.clone(), n.clone()),
                        _ => return Err(bad(self, "replace 需要两个字符串")),
                    };
                    Ok(Some(Value::Str(text.replace(&old, &new))))
                }
                "startsWith" | "endsWith" | "contains" => {
                    let needle = match args.first() {
                        Some(Value::Str(s)) => s.clone(),
                        _ => return Err(bad(self, "需要字符串参数")),
                    };
                    let hit = match name {
                        "startsWith" => text.starts_with(&needle),
                        "endsWith" => text.ends_with(&needle),
                        _ => text.contains(&needle),
                    };
                    Ok(Some(Value::Bool(hit)))
                }
                "indexOf" => {
                    let needle = match args.first() {
                        Some(Value::Str(s)) => s.clone(),
                        _ => return Err(bad(self, "indexOf 需要字符串")),
                    };
                    Ok(Some(match text.find(&needle) {
                        Some(byte) => Value::Int(text[..byte].chars().count() as i128),
                        None => Value::Null,
                    }))
                }
                "grapheme" => {
                    let index = arg_int(args, 0).unwrap_or(0);
                    Ok(Some(match text.chars().nth(index.max(0) as usize) {
                        Some(c) => Value::Str(c.to_string()),
                        None => Value::Str(String::new()),
                    }))
                }
                "slice" => {
                    let chars: Vec<char> = text.chars().collect();
                    let from = arg_int(args, 0).unwrap_or(0).max(0) as usize;
                    let to = arg_int(args, 1).unwrap_or(chars.len() as i128).max(0) as usize;
                    let to = to.min(chars.len());
                    let from = from.min(to);
                    Ok(Some(Value::Str(chars[from..to].iter().collect())))
                }
                "padStart" | "padEnd" => {
                    let width = arg_int(args, 0).unwrap_or(0).max(0) as usize;
                    let fill = match args.get(1) {
                        Some(Value::Str(s)) => s.clone(),
                        _ => " ".to_string(),
                    };
                    let fill_char = fill.chars().next().unwrap_or(' ');
                    let current = text.chars().count();
                    if current >= width {
                        return Ok(Some(Value::Str(text.clone())));
                    }
                    let pad: String = std::iter::repeat(fill_char).take(width - current).collect();
                    Ok(Some(Value::Str(if name == "padStart" {
                        format!("{pad}{text}")
                    } else {
                        format!("{text}{pad}")
                    })))
                }
                // 错误载荷取值：`Err(e)` 绑定的载荷当前统一是 Text，
                // `e.message()` 因此是恒等取值（内建错误没有独立的错误对象）。
                "message" => Ok(Some(Value::Str(text.clone()))),
                // Text → Bytes 的唯一入口：按 UTF-8 编码，**全函数**（ADR 0044 D2）。
                // 反向只走 `b.text()`（严格解码，失败是 Err）。
                "bytes" => Ok(Some(Value::Bytes(Arc::from(text.as_bytes())))),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }
}

/// `t.part(.year)` 的选项名 → ABI 编号（`crate::time::PART_*`）。
fn part_code(field: &str) -> Option<i32> {
    match field {
        "year" => Some(crate::time::PART_YEAR),
        "month" => Some(crate::time::PART_MONTH),
        "day" => Some(crate::time::PART_DAY),
        "hour" => Some(crate::time::PART_HOUR),
        "minute" => Some(crate::time::PART_MINUTE),
        "second" => Some(crate::time::PART_SECOND),
        "weekday" => Some(crate::time::PART_WEEKDAY),
        _ => None,
    }
}

/* ---- Bytes 的文本编码（ADR 0044 D2）----
 *
 * 这三对入口（hex / base64 / List<Integer>）在解释器里是**权威实现**：
 * C 运行时（`cbackend_runtime.c` 的 `hi_bytes_from_*_ptr` / `hi_bytes_to_*_fields`）
 * 逐字复刻同一套判据，连错误文案都是同一句——三路对拍以这里为准。
 *
 * 规则（ADR 0044 D2 / D7）：
 *   - `fromHex` 只收偶数个十六进制数字，大小写都认；
 *   - `fromBase64` 是 RFC 4648 标准字母表、要求补位、拒绝非规范的多余位；
 *   - `fromList` 逐个校验 0..255；
 *   - `to(.hex)` 小写、无分隔、无前缀；`to(.base64)` 标准字母表、带补位；
 *   - 非法输入一律 `Err(Text)`，**绝不**返回截断 / 替换过的字节。
 */
fn bytes_hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn bytes_from_hex(text: &str) -> Result<Vec<u8>, String> {
    let raw = text.as_bytes();
    if raw.len() % 2 != 0 {
        return Err(format!(
            "Bytes.fromHex：十六进制数字的个数必须是偶数（实际 {}）",
            raw.len()
        ));
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    let mut index = 0;
    while index < raw.len() {
        // 报**第一个**非法字节的位置（ADR 0044 D7），与 C 侧逐字一致。
        let Some(high) = bytes_hex_digit(raw[index]) else {
            return Err(format!("Bytes.fromHex：第 {index} 个字节不是十六进制数字"));
        };
        let Some(low) = bytes_hex_digit(raw[index + 1]) else {
            return Err(format!(
                "Bytes.fromHex：第 {} 个字节不是十六进制数字",
                index + 1
            ));
        };
        out.push((high << 4) | low);
        index += 2;
    }
    Ok(out)
}

fn bytes_base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn bytes_from_base64(text: &str) -> Result<Vec<u8>, String> {
    let raw = text.as_bytes();
    let size = raw.len();
    if size % 4 != 0 {
        return Err(format!(
            "Bytes.fromBase64：Base64 文本长度必须是 4 的倍数（实际 {size}）"
        ));
    }
    if size == 0 {
        return Ok(Vec::new());
    }
    // 补位只能是**末尾连续**的一段、且最多两个：先数出长度再逐字节校验。
    // 不先定形状的话，`"ab=c"`（'=' 在倒数第二位、末位却是数据）会被当成 pad=1
    // 去查多余位，报出一句与事实无关的文案——C 侧是同一份判据。
    let mut pad = 0usize;
    while pad < size && raw[size - 1 - pad] == b'=' {
        pad += 1;
    }
    if pad > 2 {
        return Err(format!(
            "Bytes.fromBase64：第 {} 个字节的 '=' 不在补位位置",
            size - pad
        ));
    }
    for (index, byte) in raw.iter().enumerate() {
        if *byte == b'=' {
            if index < size - pad {
                return Err(format!(
                    "Bytes.fromBase64：第 {index} 个字节的 '=' 不在补位位置"
                ));
            }
            continue;
        }
        if bytes_base64_value(*byte).is_none() {
            return Err(format!("Bytes.fromBase64：第 {index} 个字节不是 Base64 字符"));
        }
    }
    // 补位前多余位必须为 0（RFC 4648 §3.5 的规范形式；Rust 的 base64 严格模式同口径）。
    if pad == 2 {
        let value = bytes_base64_value(raw[size - 3]).unwrap_or(0);
        if value & 0x0f != 0 {
            return Err("Bytes.fromBase64：末尾补位的多余位不为 0".to_string());
        }
    } else if pad == 1 {
        let value = bytes_base64_value(raw[size - 2]).unwrap_or(0);
        if value & 0x03 != 0 {
            return Err("Bytes.fromBase64：末尾补位的多余位不为 0".to_string());
        }
    }
    let mut out = Vec::with_capacity(size / 4 * 3);
    let mut group = 0;
    while group < size {
        // '=' 在上一轮已经限定只能是最后两个位置，这里按模型字母表补 0 即可。
        let v0 = bytes_base64_value(raw[group]).unwrap_or(0) as u32;
        let v1 = bytes_base64_value(raw[group + 1]).unwrap_or(0) as u32;
        let v2 = bytes_base64_value(raw[group + 2]).unwrap_or(0) as u32;
        let v3 = bytes_base64_value(raw[group + 3]).unwrap_or(0) as u32;
        out.push(((v0 << 2) | (v1 >> 4)) as u8);
        out.push((((v1 & 0x0f) << 4) | (v2 >> 2)) as u8);
        out.push((((v2 & 0x03) << 6) | v3) as u8);
        group += 4;
    }
    out.truncate(size / 4 * 3 - pad);
    Ok(out)
}

/// `Bytes.fromList(xs: List<Integer>)`：逐个校验 0..255（ADR 0044 D2 的迁移口）。
fn bytes_from_values(items: &[Value]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match item {
            Value::Int(value) if (0..=255).contains(value) => out.push(*value as u8),
            Value::Int(value) => {
                return Err(format!(
                    "Bytes.fromList：第 {index} 个元素 {value} 不在 0-255 范围内"
                ))
            }
            // 只有解释器能走到这里（原生的 `hi_ilist` 元素一定是整数）。
            _ => return Err(format!("Bytes.fromList：第 {index} 个元素不是整数")),
        }
    }
    Ok(out)
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn bytes_to_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    let mut index = 0;
    while index + 3 <= bytes.len() {
        let block = ((bytes[index] as u32) << 16)
            | ((bytes[index + 1] as u32) << 8)
            | (bytes[index + 2] as u32);
        out.push(TABLE[((block >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((block >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((block >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(block & 0x3f) as usize] as char);
        index += 3;
    }
    match bytes.len() - index {
        1 => {
            let block = (bytes[index] as u32) << 16;
            out.push(TABLE[((block >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((block >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let block = ((bytes[index] as u32) << 16) | ((bytes[index + 1] as u32) << 8);
            out.push(TABLE[((block >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((block >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((block >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

fn arg_int(args: &[Value], index: usize) -> Option<i128> {
    match args.get(index) {
        Some(Value::Int(i)) => Some(*i),
        _ => None,
    }
}

fn add(lhs: &Value, rhs: &Value, interp: &Interp, start: usize) -> R<Value> {
    match (lhs, rhs) {
        (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a + b)),
        (Value::Float(a), Value::Float(b)) => Ok(Value::Float(a + b)),
        (Value::Int(a), Value::Float(b)) => Ok(Value::Float(*a as f64 + b)),
        (Value::Float(a), Value::Int(b)) => Ok(Value::Float(a + *b as f64)),
        (Value::Str(a), Value::Str(b)) => Ok(Value::Str(format!("{a}{b}"))),
        (Value::Str(a), other) => Ok(Value::Str(format!("{a}{other}"))),
        (other, Value::Str(b)) => Ok(Value::Str(format!("{other}{b}"))),
        _ => Err(interp.err(start, "+ 需要数值或字符串")),
    }
}

fn arith(lhs: &Value, rhs: &Value, op: &str, interp: &Interp, start: usize) -> R<Value> {
    let to_float = |v: &Value| -> Option<f64> {
        match v {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    };
    if let (Value::Int(a), Value::Int(b)) = (lhs, rhs) {
        let (a, b) = (*a, *b);
        return match op {
            "-" => Ok(Value::Int(a - b)),
            "*" => Ok(Value::Int(a * b)),
            "/" => {
                if b == 0 {
                    Err(interp.err(start, "除零"))
                } else {
                    Ok(Value::Int(a / b))
                }
            }
            "%" => {
                if b == 0 {
                    Err(interp.err(start, "取模零"))
                } else {
                    Ok(Value::Int(a % b))
                }
            }
            "**" => {
                if b < 0 || b > 63 {
                    Err(interp.err(start, "指数超出解释器支持范围"))
                } else {
                    Ok(Value::Int(a.pow(b as u32)))
                }
            }
            _ => Err(interp.err(start, format!("未知运算符 {op}"))),
        };
    }
    match (to_float(lhs), to_float(rhs)) {
        (Some(a), Some(b)) => match op {
            "-" => Ok(Value::Float(a - b)),
            "*" => Ok(Value::Float(a * b)),
            "/" => Ok(Value::Float(a / b)),
            "%" => Ok(Value::Float(a % b)),
            "**" => Ok(Value::Float(a.powf(b))),
            _ => Err(interp.err(start, format!("未知运算符 {op}"))),
        },
        _ => Err(interp.err(start, format!("{op} 需要数值"))),
    }
}

fn compare(lhs: &Value, rhs: &Value, op: &str, interp: &Interp, start: usize) -> R<Value> {
    let ord = match (lhs, rhs) {
        (Value::Int(a), Value::Int(b)) => a.partial_cmp(b),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
        (Value::Int(a), Value::Float(b)) => (*a as f64).partial_cmp(b),
        (Value::Float(a), Value::Int(b)) => a.partial_cmp(&(*b as f64)),
        (Value::Str(a), Value::Str(b)) => a.partial_cmp(b),
        _ => return Err(interp.err(start, "比较需要同类型数值或字符串")),
    };
    let Some(ord) = ord else {
        return Ok(Value::Bool(false));
    };
    use std::cmp::Ordering::*;
    Ok(Value::Bool(match op {
        "<" => ord == Less,
        "<=" => ord != Greater,
        ">" => ord == Greater,
        _ => ord != Less,
    }))
}

/// `Math.Constants` 只读命名空间的常量值。
///
/// 两个后端从这个函数取同一个 `f64`，避免三处各自写一份字面量。
pub fn math_constant(path: &str) -> Option<f64> {
    match path {
        "Math.Constants.Pi" => Some(std::f64::consts::PI),
        "Math.Constants.E" => Some(std::f64::consts::E),
        _ => None,
    }
}

/// `Integer.Constants` 只读命名空间的常量值。
///
/// 宽度取 **`i64` 的边界**，不是解释器内部的 `i128`：两个后端的 `hi_int` 就是
/// `i64`，常量必须在三路输出一致。解释器内部仍能算更大的数，
/// 但 `Integer.Constants.Max` 的含义是「原生后端的上界」。
pub fn integer_constant(path: &str) -> Option<i128> {
    match path {
        "Integer.Constants.Max" => Some(i64::MAX as i128),
        "Integer.Constants.Min" => Some(i64::MIN as i128),
        _ => None,
    }
}

/// 整数结果的上限：两个后端的 `hi_int` 是 `i64`，解释器是 `i128`。
/// 数论函数需要跨三路一致，因此这里主动收敛到 `i64` 并报错，而不是让解释器继续算。
const MATH_INT_MAX: i128 = i64::MAX as i128;
const MATH_INT_MIN: i128 = i64::MIN as i128;

fn math_fits_int(value: i128) -> bool {
    (MATH_INT_MIN..=MATH_INT_MAX).contains(&value)
}

fn math_sign_int(value: i128) -> i128 {
    if value > 0 {
        1
    } else if value < 0 {
        -1
    } else {
        0
    }
}

fn math_gcd(a: i128, b: i128) -> i128 {
    let mut a = a.unsigned_abs();
    let mut b = b.unsigned_abs();
    while b != 0 {
        let rest = a % b;
        a = b;
        b = rest;
    }
    a as i128
}

fn math_lcm(a: i128, b: i128) -> Result<i128, String> {
    if a == 0 || b == 0 {
        return Ok(0);
    }
    let gcd = math_gcd(a, b);
    let product = (a / gcd).checked_mul(b).map(i128::abs);
    match product {
        Some(value) if math_fits_int(value) => Ok(value),
        _ => Err("Math.lcm 结果超出整数范围".to_string()),
    }
}

fn math_isqrt(n: i128) -> i128 {
    if n < 2 {
        return n.max(0);
    }
    let mut x = (n as f64).sqrt() as i128;
    if x < 1 {
        x = 1;
    }
    // 牛顿迭代，最后两次调整兜住浮点误差
    loop {
        let next = (x + n / x) / 2;
        if next >= x {
            break;
        }
        x = next;
    }
    while x > n / x {
        x -= 1;
    }
    while (x + 1) <= n / (x + 1) {
        x += 1;
    }
    x
}

fn math_factorial(n: i128) -> Result<i128, String> {
    if n < 0 {
        return Err("Math.factorial 的参数不能为负".to_string());
    }
    let mut acc: i128 = 1;
    let mut i: i128 = 2;
    while i <= n {
        acc *= i;
        if !math_fits_int(acc) {
            return Err("Math.factorial 结果超出整数范围".to_string());
        }
        i += 1;
    }
    Ok(acc)
}

fn math_binomial(n: i128, k: i128) -> Result<i128, String> {
    if n < 0 {
        return Err("Math.binomial 的参数不能为负".to_string());
    }
    // k 越界（含负数）按组合数定义取 0
    if k < 0 || k > n {
        return Ok(0);
    }
    let k = k.min(n - k);
    let mut result: i128 = 1;
    let mut i: i128 = 1;
    while i <= k {
        let Some(product) = result.checked_mul(n - k + i) else {
            return Err("Math.binomial 结果超出整数范围".to_string());
        };
        result = product / i;
        if !math_fits_int(result) {
            return Err("Math.binomial 结果超出整数范围".to_string());
        }
        i += 1;
    }
    Ok(result)
}

fn math_pow_mod(base: i128, exp: i128, modulus: i128) -> Result<i128, String> {
    if modulus == 0 {
        return Err("Math.powMod 的模数不能为 0".to_string());
    }
    if exp < 0 {
        return Err("Math.powMod 的指数不能为负".to_string());
    }
    let m = modulus.unsigned_abs();
    let mut acc: u128 = 1 % m;
    let mut factor: u128 = base.rem_euclid(modulus) as u128;
    let mut power = exp as u128;
    while power > 0 {
        if power & 1 == 1 {
            acc = acc * factor % m;
        }
        factor = factor * factor % m;
        power >>= 1;
    }
    Ok(acc as i128)
}

fn math_is_prime(n: i128) -> bool {
    if n < 2 {
        return false;
    }
    if n % 2 == 0 {
        return n == 2;
    }
    if n % 3 == 0 {
        return n == 3;
    }
    let mut i: i128 = 5;
    while i <= n / i {
        if n % i == 0 || n % (i + 2) == 0 {
            return false;
        }
        i += 6;
    }
    true
}

fn math_primes_below(limit: i128) -> Vec<i128> {
    let mut out = Vec::new();
    let mut n: i128 = 2;
    while n < limit {
        if math_is_prime(n) {
            out.push(n);
        }
        n += 1;
    }
    out
}

fn math_int_pow(base: i128, exp: i128) -> Result<i128, String> {
    if exp < 0 {
        return Err("pow 的指数不能为负".to_string());
    }
    let Ok(power) = u32::try_from(exp) else {
        return Err("pow 的结果超出整数范围".to_string());
    };
    match base.checked_pow(power) {
        Some(value) if math_fits_int(value) => Ok(value),
        _ => Err("pow 的结果超出整数范围".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(src: &str) -> String {
        run(src).unwrap_or_else(|e| panic!("第 {} 行: {}", e.line, e.message))
    }

    #[test]
    fn arithmetic_precedence() {
        assert_eq!(out("print(2 * 3 + 4)"), "10\n");
        assert_eq!(out("print(2 ** 3 ** 2)"), "512\n");
    }

    #[test]
    fn math_library_semantics() {
        // 常量（只读二级命名空间）
        assert_eq!(
            out("print(Math.Constants.Pi)"),
            "3.141592653589793\n"
        );
        assert_eq!(out("print(Math.Constants.E)"), "2.718281828459045\n");
        // Integer.Constants：宽度按 i64（两个后端的 hi_int），解释器内部是 i128
        assert_eq!(out("print(Integer.Constants.Max)"), "9223372036854775807\n");
        assert_eq!(out("print(Integer.Constants.Min)"), "-9223372036854775808\n");
        // 标量函数
        assert_eq!(out("print(Math.abs(-7))"), "7\n");
        assert_eq!(out("print(Math.abs(-7.5))"), "7.5\n");
        assert_eq!(out("print(Math.sign(-3))"), "-1\n");
        assert_eq!(out("print(Math.sign(0.0))"), "0\n");
        assert_eq!(out("print(Math.min(3, 9))"), "3\n");
        assert_eq!(out("print(Math.max(9, 3.5))"), "9.0\n");
        assert_eq!(out("print(Math.clamp(5, 1, 3))"), "3\n");
        assert_eq!(out("print(Math.clamp(5.5, 1.0, 3.0))"), "3.0\n");
        assert_eq!(out("print(Math.floor(2.6))"), "2\n");
        assert_eq!(out("print(Math.ceil(2.2))"), "3\n");
        assert_eq!(out("print(Math.round(-2.5))"), "-3\n");
        assert_eq!(out("print(Math.trunc(-2.5))"), "-2\n");
        // Result 形式的标量函数
        assert_eq!(out("print(Math.sqrt(9.0))"), "Ok(3.0)\n");
        assert_eq!(
            out("print(Math.sqrt(-1.0))"),
            "Err(Math.sqrt 的参数不能为负)\n"
        );
        assert_eq!(out("print(Math.pow(2, 10))"), "1024.0\n");
        assert_eq!(out("print(Math.isqrt(17))"), "Ok(4)\n");
        assert_eq!(
            out("print(Math.isqrt(-1))"),
            "Err(Math.isqrt 的参数不能为负)\n"
        );
        // 数论
        assert_eq!(out("print(Math.gcd(-12, 18))"), "6\n");
        assert_eq!(out("print(Math.lcm(4, 6))"), "12\n");
        assert_eq!(out("print(Math.factorial(5))"), "Ok(120)\n");
        assert_eq!(
            out("print(Math.factorial(-1))"),
            "Err(Math.factorial 的参数不能为负)\n"
        );
        assert_eq!(out("print(Math.binomial(5, 2))"), "Ok(10)\n");
        assert_eq!(out("print(Math.binomial(5, 9))"), "Ok(0)\n");
        assert_eq!(out("print(Math.powMod(2, 10, 1000))"), "Ok(24)\n");
        assert_eq!(
            out("print(Math.powMod(2, 10, 0))"),
            "Err(Math.powMod 的模数不能为 0)\n"
        );
        assert_eq!(out("print(Math.isPrime(97))"), "true\n");
        assert_eq!(out("print(Math.isPrime(1))"), "false\n");
        assert_eq!(
            out("let ps = Math.primes(10)\nfor p in ps { print(p) }"),
            "2\n3\n5\n7\n"
        );
        // 实例方法：静态形式的等价写法
        assert_eq!(out("print((-7).abs())"), "7\n");
        assert_eq!(out("print((-7).sign())"), "-1\n");
        assert_eq!(out("print((-7).gcd(21))"), "7\n");
        assert_eq!(out("print((-7).lcm(21))"), "21\n");
        assert_eq!(out("print((-2).pow(3))"), "-8\n");
        assert_eq!(out("print((4).isEven())"), "true\n");
        assert_eq!(out("print((3).isOdd())"), "true\n");
        assert_eq!(out("print((5).clamp(1, 3))"), "3\n");
        assert_eq!(out("print((2.6).abs())"), "2.6\n");
        assert_eq!(out("print((2.6).floor())"), "2\n");
        assert_eq!(out("print((2.6).ceil())"), "3\n");
        assert_eq!(out("print((-2.5).round())"), "-3\n");
        assert_eq!(out("print((-2.5).trunc())"), "-2\n");
        assert_eq!(
            out("print((-1.0).sqrt())"),
            "Err(Math.sqrt 的参数不能为负)\n"
        );
    }

    #[test]
    fn math_runtime_errors_match_the_contract() {
        // 非 Result 签名：参数非法是运行时错误（带行号）
        let error = run("print(Math.clamp(5, 9, 3))").unwrap_err();
        assert_eq!(error.line, 1);
        assert_eq!(error.message, "clamp 的下界不能大于上界");
        let error = run("let n = 2\nprint(n.pow(-1))").unwrap_err();
        assert_eq!(error.line, 2);
        assert_eq!(error.message, "pow 的指数不能为负");
        // 只读命名空间不能整体取值
        let error = run("print(Math.Constants)").unwrap_err();
        assert_eq!(error.message, "Math.Constants 是只读命名空间，不能单独取值");
        let error = run("print(Integer.Constants)").unwrap_err();
        assert_eq!(
            error.message,
            "Integer.Constants 是只读命名空间，不能单独取值"
        );
    }

    #[test]
    fn error_payload_message_is_the_payload_text() {
        // 内建错误载荷统一是 Text：`e.message()` 取回载荷本身
        assert_eq!(
            out("switch Math.factorial(-1) {\n    Ok(v) => print(v)\n    Err(e) => print(e.message())\n}"),
            "Math.factorial 的参数不能为负\n"
        );
        assert_eq!(
            out("switch Math.sqrt(-1.0) {\n    Ok(v) => print(v)\n    Err(e) => print(e.message())\n}"),
            "Math.sqrt 的参数不能为负\n"
        );
    }

    #[test]
    fn user_error_class_message_is_dispatched() {
        // 语言里没有内建的 Error 子类；用户 `class ... implements Error` 的
        // `message()` 走普通方法分派（解释器路径）。
        let src = "interface Error {\n    fn message() -> String\n}\n\
                   class IoError(let path: String) implements Error {\n\
                   \x20   fn message() -> String => \"io failed: {path}\"\n}\n\
                   switch Err(IoError(path: \"/tmp/x\")) {\n    Ok(v) => print(v)\n    Err(e) => print(e.message())\n}";
        assert_eq!(out(src), "io failed: /tmp/x\n");
    }

    #[test]
    fn null_coalescing() {
        assert_eq!(out("let x = null\nprint(x ?? 7)"), "7\n");
    }

    #[test]
    fn string_interpolation() {
        assert_eq!(out("let n = 2\nprint(\"n={n}\")"), "n=2\n");
    }

    #[test]
    fn immutable_binding_cannot_be_reassigned() {
        assert!(run("let a = 1\na = 2\n").is_err());
        assert!(run("var a = 1\na = 2\nprint(a)").is_ok());
    }

    #[test]
    fn overloads_resolve_by_runtime_value_kind() {
        let src = "fn show(value: Integer) -> Integer => value + 1\nfn show(value: Text) -> Text => value\nfn show(a: Integer, b: Integer) -> Integer => a * 10 + b\nprint(show(1))\nprint(show(\"hello\"))\nprint(show(2, 3))\n";
        assert_eq!(out(src), "2\nhello\n23\n");
    }

    #[test]
    fn overload_does_not_widen_int_to_number() {
        let src = "fn f(x: Number) -> Number => x\nfn f(x: Text) -> Text => x\nprint(f(1))\n";
        let error = run(src).unwrap_err();
        assert!(
            error.message.contains("找不到匹配的重载") && error.message.contains("f(Number)"),
            "{}",
            error.message
        );
    }

    #[test]
    fn overload_reports_unknown_runtime_argument() {
        let src = "fn f(x: Integer) -> Integer => x\nfn f(x: Text) -> Text => x\nlet fnValue = (n: Integer) => n\nprint(f(fnValue))\n";
        let error = run(src).unwrap_err();
        assert!(
            error.message.contains("第 1 个实参的类型无法确定"),
            "{}",
            error.message
        );
    }

    #[test]
    fn division_by_zero_is_runtime_error() {
        let err = run("print(1 / 0)").unwrap_err();
        assert!(err.message.contains("除零"), "{}", err.message);
    }

    #[test]
    fn property_passes_for_commutative_add() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\ntest \"commutative\" {\n    property((a: Integer, b: Integer) => add(a, b) == add(b, a))\n}\n";
        let outcomes = run_tests(src).unwrap();
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].error.is_none());
        assert_eq!(outcomes[0].kind, TestKind::Property);
    }

    #[test]
    fn property_catches_counterexample() {
        let src = "fn sub(a: Integer, b: Integer) -> Integer => a - b\ntest \"commutative\" {\n    property((a: Integer, b: Integer) => sub(a, b) == sub(b, a))\n}\n";
        let outcomes = run_tests(src).unwrap();
        assert!(outcomes[0].error.is_some());
    }

    #[test]
    fn snapshot_captures_output() {
        let src = "snapshot \"greeting\" {\n    print(\"hi\")\n}\n";
        let outcomes = run_tests(src).unwrap();
        assert_eq!(outcomes[0].kind, TestKind::Snapshot);
        assert_eq!(outcomes[0].snapshot.as_deref(), Some("hi\n"));
    }

    #[test]
    fn lists_share_by_reference() {
        let src = "let r = [1, 2]\nlet t = r\nt[0] = 7\nprint(r)\nprint(t)\n";
        assert_eq!(out(src), "[7, 2]\n[7, 2]\n");
    }

    #[test]
    fn clone_makes_an_independent_copy() {
        let src = "let r = [1, 2]\nlet t = r.clone()\nt[0] = 7\nprint(r)\nprint(t)\n";
        assert_eq!(out(src), "[1, 2]\n[7, 2]\n");
    }

    #[test]
    fn clone_is_deep() {
        let src = "let inner = [1]\nlet outer = [inner]\nlet copy = outer.clone()\ninner[0] = 9\nprint(inner)\nprint(copy)\n";
        assert_eq!(out(src), "[9]\n[[1]]\n");
    }

    #[test]
    fn assignment_expression_yields_value() {
        let src = "var a = 0\nprint(a = 5)\nprint(a)\nvar b = 1\nprint(b += 4)\n";
        assert_eq!(out(src), "5\n5\n5\n");
    }

    #[test]
    fn index_assignment_expression_yields_value() {
        let src = "let xs = [0, 0]\nprint(xs[1] = 9)\nprint(xs)\n";
        assert_eq!(out(src), "9\n[0, 9]\n");
    }

    #[test]
    fn chained_assignment_is_right_associative() {
        let src = "var p = 0\nvar q = 0\nprint(p = q = 3)\nprint(p)\nprint(q)\n";
        assert_eq!(out(src), "3\n3\n3\n");
    }

    #[test]
    fn assignment_as_tail_expression_returns_value() {
        let src = "fn f() -> int {\n    var x = 1\n    if x == 1 then 100 else x = 200\n}\nprint(f())\n";
        assert_eq!(out(src), "100\n");
    }

    #[test]
    fn fixed_length_list_initializes_zeros() {
        let src = "let n = 3\nlet xs = [ ... n ]\nprint(xs)\nprint(xs.length)\n";
        assert_eq!(out(src), "[0, 0, 0]\n3\n");
    }

    #[test]
    fn index_assignment_mutates_in_place() {
        let src = "let xs = [ ... 3 ]\nxs[1] = 7\nprint(xs)\n";
        assert_eq!(out(src), "[0, 7, 0]\n");
    }

    #[test]
    fn postfix_when_guards_statement() {
        let src = "var ok = true\nprint(\"a\") when ok\nprint(\"b\") when false\n";
        assert_eq!(out(src), "a\n");
    }

    #[test]
    fn fixed_length_list_rejects_negative() {
        let src = "let n = 0 - 1\nlet xs = [ ... n ]\nprint(xs)\n";
        assert!(run(src).is_err());
    }

    #[test]
    fn lazy_iterator_chains() {
        let src = "let xs = [1, 2, 3, 4]\nprint(xs.iter().map(x => x * 2).to(.list))\nprint(xs.iter().filter(x => x > 2).to(.list))\nprint(Iter.repeat(1).take(2).to(.list))\n";
        assert_eq!(out(src), "[2, 4, 6, 8]\n[3, 4]\n[1, 1]\n");
    }

    #[test]
    fn lazy_iterator_in_for() {
        let src = "for b in [1, 2, 3].iter().chunk(2) {\n    print(b)\n}\n";
        assert_eq!(out(src), "[1, 2]\n[3]\n");
    }

    #[test]
    fn log_level_filters() {
        let _guard = crate::log::TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let src = "Log.setLevel(\"error\")\nLog.info(\"dropped\")\nprint(Log.level())\n";
        assert_eq!(out(src), "error\n");
    }

    #[test]
    fn datetime_static_api_works_and_time_aliases_agree() {
        // 文档 API 是 DateTime.*；Time.* 是同义别名（见 docs/stdlib/core/time.md）
        let from_unix = "let t = DateTime.fromUnix(1795368605)\nprint(t.toIso())\nprint(t.offsetMinutes)\n";
        let via_alias = "let t = Time.fromUnix(1795368605)\nprint(t.toIso())\nprint(t.offsetMinutes)\n";
        assert_eq!(out(from_unix), "2026-11-22T17:30:05.000+00:00\n0\n");
        assert_eq!(out(via_alias), out(from_unix));
        // now() 的偏移恒为 0（UTC）
        let now = "let t = DateTime.now()\nprint(t.offsetMinutes)\nprint(t.unixMillis > 0)\n";
        assert_eq!(out(now), "0\ntrue\n");
        // parse 返回 Result，Time.parse 与之等价
        let parse = "switch DateTime.parse(\"2026-11-23T01:30:05+08:00\") { Ok(t) => print(t.toIso()) Err(e) => print(e.message()) }\n";
        let parse_alias = "switch Time.parse(\"2026-11-23T01:30:05+08:00\") { Ok(t) => print(t.toIso()) Err(e) => print(e.message()) }\n";
        assert_eq!(out(parse), "2026-11-23T01:30:05.000+08:00\n");
        assert_eq!(out(parse_alias), out(parse));
    }

    #[test]
    fn time_constants_are_iso_patterns() {
        // 常量取值与 toIso() / toDate() 的输出形状自洽（见 time.md 占位符表）
        let src = "print(Time.Constants.Iso8601)\nprint(Time.Constants.IsoDate)\n";
        assert_eq!(
            out(src),
            format!("{}\n{}\n", crate::time::ISO_8601_PATTERN, crate::time::ISO_DATE_PATTERN)
        );
        let error = run("print(Time.Constants)").unwrap_err();
        assert_eq!(error.message, "Time.Constants 是只读命名空间，不能单独取值");
    }

    #[test]
    fn map_entries_and_from_roundtrip() {
        let src = "let m = { \"a\": 1, \"b\": 2 }\nlet es = m.entries()\nprint(es)\nprint(es.length)\nlet back = Map.from(es)\nprint(back)\nfor e in es { print(\"{e.key}={e.value}\") }\n";
        assert_eq!(
            out(src),
            "[MapEntry { key: a, value: 1 }, MapEntry { key: b, value: 2 }]\n2\n{a: 1, b: 2}\na=1\nb=2\n"
        );
    }

    #[test]
    fn map_from_duplicate_keys_keep_the_last_value() {
        // 重复键后者胜（map.md 函数表）
        let src = "let es = [MapEntry(key: \"x\", value: 1), MapEntry(key: \"y\", value: 9), MapEntry(key: \"x\", value: 2)]\nlet m = Map.from(es)\nprint(m)\nprint(m.get(\"x\"))\nprint(m.length)\n";
        assert_eq!(out(src), "{y: 9, x: 2}\n2\n2\n");
    }

    #[test]
    fn map_has_set_remove_return_new_maps() {
        // 更新一律返回新 Map，原值保持可用（map.md「入口」第 4 条）
        let src = r#"let m = { "a": 1, "b": 2 }
print(m.has(key: "a"))
print(m.has(key: "z"))
print(m.set(key: "b", value: 9))
print(m)
print(m.set(key: "c", value: 3))
print(m.remove(key: "a"))
print(m)
print(m.remove(key: "zzz"))
"#;
        assert_eq!(
            out(src),
            "true\nfalse\n{a: 1, b: 9}\n{a: 1, b: 2}\n{a: 1, b: 2, c: 3}\n{b: 2}\n{a: 1, b: 2}\n{a: 1, b: 2}\n"
        );
    }

    #[test]
    fn map_contains_is_an_alias_of_has() {
        let with_contains = r#"let m = { "a": 1 }
print(m.contains(key: "a"))
"#;
        let with_has = r#"let m = { "a": 1 }
print(m.has(key: "a"))
"#;
        assert_eq!(out(with_contains), out(with_has));
    }

    #[test]
    fn map_map_values_keeps_keys_and_changes_values() {
        let src = r#"let m = { "a": 1, "b": 2 }
print(m.mapValues(v => v * 10))
print(m)
print(m.mapValues(v => v > 1))
"#;
        assert_eq!(out(src), "{a: 10, b: 20}\n{a: 1, b: 2}\n{a: false, b: true}\n");
    }

    #[test]
    fn map_values_by_value_kind() {
        // 值可以是任意标量 / 记录（四条路径必须一致，见 map.md）
        let src = r#"record User {
  name: Text
}
let texts: Map<Text, Text> = { "a": "x" }
let nums: Map<Text, Number> = { "n": 1.5 }
let flags: Map<Text, Boolean> = { "f": true }
let users: Map<Text, User> = { "u": User(name: "ada") }
print(texts)
print(nums)
print(flags)
print(users)
print(texts.values())
print(nums.get(key: "n") ?? 0.0)
print(flags.get(key: "f") ?? false)
print(users.get(key: "u") ?? User(name: "none"))
"#;
        assert_eq!(
            out(src),
            "{a: x}\n{n: 1.5}\n{f: true}\n{u: User { name: ada }}\n[x]\n1.5\ntrue\nUser { name: ada }\n"
        );
    }

    #[test]
    fn map_entries_roundtrip_keeps_value_kinds() {
        let src = r#"let m: Map<Text, Number> = { "a": 1.5, "b": 2.5 }
let back = Map.from(m.entries())
print(back)
print(back.get(key: "b") ?? 0.0)
"#;
        assert_eq!(out(src), "{a: 1.5, b: 2.5}\n2.5\n");
    }


    #[test]
    fn log_bind_derived_logger_merges_fields() {
        let _guard = crate::log::TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 固定字段先写、调用字段同名覆盖；Logger 记录只有 fields 一个字段
        let src = r#"let checkout = Log.bind({ "module": "checkout", "order": "A-1" })
let bound: Map<Text, Text> = checkout.fields
print(bound.get(key: "module") ?? "")
"#;
        assert_eq!(out(src), "checkout
");
        // 日志写 stderr，不进 stdout
        let src = r#"Log.setLevel("info")
let checkout = Log.bind({ "module": "checkout" })
checkout.log("paid", fields: { "amount": "42" })
print("ok")
"#;
        assert_eq!(out(src), "ok
");
        crate::log::set_level("info");
    }

    #[test]
    fn log_attach_sink_receives_entry() {
        let _guard = crate::log::TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let src = r#"interface LogSink {
    fn emit(e: LogEntry) -> None
}

class Collector implements LogSink {
    fn emit(e: LogEntry) => print("{e.level}:{e.message}")
}

Log.setLevel(.info)
Log.attach(Collector())
Log.warn("hello")
"#;
        assert_eq!(out(src), "warn:hello
");
        crate::log::set_level("info");
    }

    #[test]
    fn log_attach_rejects_non_sink() {
        let error = run("Log.attach(1)\n").unwrap_err();
        assert!(error.message.contains("LogSink"), "{}", error.message);
    }

    #[test]
    fn log_free_function_matches_level_calls() {
        let _guard = crate::log::TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 自由函数与 Log.<level> 同一条实现：只差级别由实参给
        crate::log::set_level("debug");
        assert_eq!(out(r#"log("hello", .info, { "module": "checkout" })"#), "");
        crate::log::set_level("info");
    }

    #[test]
    fn log_set_level_trace_opens_debug_and_trace() {
        let _guard = crate::log::TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let src = "Log.setLevel(.info)\nprint(Log.enabled(.debug))\nLog.setLevel(.trace)\nprint(Log.enabled(.trace))\nprint(Log.enabled(.debug))\nprint(Log.level())\n";
        assert_eq!(out(src), "false\ntrue\ntrue\ntrace\n");
        crate::log::set_level("info");
    }

    #[test]
    fn log_set_level_unknown_level_is_a_runtime_error() {
        let _guard = crate::log::TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 签名是 -> None：未知级别必须是硬错误，而不是被语句位置静默丢弃的 Err
        let error = run("Log.setLevel(.nope)\nprint(\"after\")\n").unwrap_err();
        assert_eq!(
            error.message,
            "未知日志级别 nope（可用: trace/debug/info/warn/error）"
        );
        crate::log::set_level("info");
    }

    #[test]
    fn log_entry_format_is_readable() {
        // 日志级别是**进程级全局量**：其它 log 测试会改它。本测试断言的是
        // 「info 级别的条目能被 emit」，必须与改级别的测试串行——
        // 原先漏了这把锁，是既有的 flaky（并行跑全量时偶发失败）。
        let _guard = crate::log::TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let src = r#"interface LogSink {
    fn emit(e: LogEntry) -> None
}

class Printer implements LogSink {
    fn emit(e: LogEntry) => print(e.format())
}

Log.setLevel(.info)
Log.attach(Printer())
Log.info("paid", { "amount": "42" })
"#;
        assert_eq!(out(src), "level=info msg=paid amount=42
");
        crate::log::set_level("info");
    }

    #[test]
    fn log_enabled_follows_the_threshold() {
        // 级别是进程级全局量：与本文件里改级别的测试串行，避免两次调用之间被抬高阈值
        let _guard = crate::log::TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // error 是最高档：无论当前阈值是多少都必须输出，因此这条断言与并发测试无关
        assert_eq!(out("print(Log.enabled(.error))\n"), "true\n");
        // 未知级别一律 false（签名返回 Boolean，没有第三态）
        assert_eq!(out("print(Log.enabled(.nope))\n"), "false\n");
        // 当前阈值自身必然"已启用"
        assert_eq!(
            out("let l = Log.level()\nprint(Log.enabled(l))\n"),
            "true\n"
        );
    }

    /// 0031 D6：分区循环头的 `timeout:` 是**整个循环的总预算**，超时即取消，
    /// 且是**运行时致命错误**（与「执行步数超限」同形：`line` 报 0），不是 Result。
    #[test]
    fn partition_timeout_cancels_with_a_runtime_error() {
        // 预算足够：照常跑完，输出一个元素都不少。
        let ok = "for i, x in [1, 2, 3] with 3 parts timeout: Duration.seconds(5) {\n    print(x)\n}\n";
        assert_eq!(out(ok), "1\n2\n3\n");
        // 预算用光：报超时，且**不把已完成的段带出**（run 的 Err 路径丢弃 out）。
        let slow = "var n = 0\nfor i, x in 0..20000000 with 2 parts timeout: Duration.seconds(0) {\n    n += 1\n}\nprint(n)\n";
        let error = run(slow).expect_err("0 预算必须立刻超时");
        assert_eq!(error.line, 0, "超时与步数超限同形：line 报 0");
        assert!(error.message.contains("分区循环超时"), "{}", error.message);
        assert!(error.message.contains("0031"), "{}", error.message);
    }

    /// `--jobs>1` 与 `--jobs=1` 对**同一个** deadline 达成同一结论（段线程抄到的是绝对值）。
    #[test]
    fn partition_timeout_is_seen_by_every_segment_thread() {
        let slow = "var n = 0\nfor i, x in 0..20000000 with 4 parts timeout: Duration.seconds(0) {\n    n += 1\n}\nprint(n)\n";
        for jobs in [1usize, 2, 4] {
            let error = run_with_jobs(slow, jobs).expect_err("jobs={jobs} 也必须超时");
            assert!(error.message.contains("分区循环超时"), "jobs={jobs}: {}", error.message);
        }
    }

    /// 静态类型不对时 check 层就拒（不走到解释器）；运行期兜底同样不许静默当成 0。
    #[test]
    fn partition_timeout_requires_a_duration() {
        let bad = "for i, x in [1, 2] with 2 parts timeout: 5 {\n    print(i)\n}\n";
        let errors = crate::check::partition_errors(&crate::parser::parse(bad).root);
        assert!(
            errors.iter().any(|e| e.message.contains("timeout 必须是 Duration")),
            "{errors:?}"
        );
    }

    #[test]
    fn duration_seconds_builds_millis() {
        // Duration.seconds(n) 与 Time.duration("s", n) 是同一语义（见 time.md）
        let seconds = "let d = Duration.seconds(90)\nprint(d)\nprint(d.toMillis())\n";
        let unit_pair = "let d = Time.duration(\"s\", 90)\nprint(d)\nprint(d.toMillis())\n";
        assert_eq!(out(seconds), "Duration { millis: 90000 }\n90000\n");
        assert_eq!(out(unit_pair), out(seconds));
    }

    #[test]
    fn raw_strings_are_not_interpreted() {
        // 插值与转义在原始字符串里都不生效
        assert_eq!(out("print(r\"{x}\")"), "{x}\n");
        assert_eq!(out("print(r\"a\\\\nb\")"), "a\\\\nb\n");
    }

    #[test]
    fn raw_string_holds_json() {
        // Henosis 源码：let wire = r#"{"a": 1}"#
        let quote = char::from(34);
        let src = format!("let wire = r#\"{{{quote}a{quote}: 1}}\"#\nprint(wire)\n");
        assert_eq!(out(&src), "{\"a\": 1}\n");
    }

    #[test]
    fn fs_functions_return_results() {
        // 测试进程的工作目录是 crate 根，用临时目录避免相对路径歧义
        let dir = std::env::temp_dir().join("henosis-eval-fs");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt").to_string_lossy().replace('\\', "/");
        let src = format!(
            "switch Fs.write(\"{file}\", \"abc\") {{\n    Ok(_) => print(\"w\")\n    Err(e) => print(\"e\")\n}}\nswitch Fs.read(\"{file}\") {{\n    Ok(t) => print(t)\n    Err(e) => print(\"e\")\n}}\n"
        );
        assert_eq!(out(&src), "w\nabc\n");
    }

    #[test]
    fn process_platform_is_string() {
        let src = "print(Process.platform())\n";
        let value = out(src);
        assert!(value.trim().len() > 2, "{value}");
    }

    #[test]
    fn datetime_is_a_record_with_methods() {
        let src = "let t = Time.fromMillis(0, 0)\nprint(t.year())\nprint(t.toIso())\nprint(t.weekday())\n";
        assert_eq!(out(src), "1970\n1970-01-01T00:00:00.000+00:00\n4\n");
    }

    #[test]
    fn duration_arithmetic() {
        let src = "let t = Time.fromMillis(0, 0)\nlet later = t.add(Time.duration(\"h\", 2))\nprint(t.until(later).toMinutes())\n";
        assert_eq!(out(src), "120.0\n");
    }

    #[test]
    fn regex_methods() {
        let src = "fn use() -> None {\n    switch Regex.compile(\"\\\\d+\") {\n        Ok(re) => {\n            print(re.isMatch(\"a1\"))\n            print(re.findAll(\"a1 b22\"))\n        }\n        Err(e) => print(\"bad\")\n    }\n}\n\nuse()\n";
        assert_eq!(out(src), "true\n[1, 22]\n");
    }

    #[test]
    fn json_roundtrip_through_runtime() {
        // Henosis 源码：let wire = "\{\"a\":1}"
        let src = concat!(
            "let wire = ",
            "\"",
            "\\{",
            "\\\"a\\\":1}",
            "\"",
            "\nswitch Json.parse(wire) {\n    Ok(doc) => print(Json.stringify(doc))\n    Err(e) => print(\"bad\")\n}\n"
        );
        // stringify 返回 Ok(文本)，与 0010 的约定一致
        assert_eq!(out(src), "Ok({\"a\":1})\n");
    }

    #[test]
    fn json_tree_union_pointers_and_equal() {
        let src = concat!(
            "record Order {\n    id: String\n    total: Decimal\n}\n",
            "let order = Order(id: \"A-1\", total: 12.5)\n",
            "let wire = switch Json.serialize(order, indent: 2) {\n",
            "    Ok(t) => t\n    Err(e) => \"ERR\"\n}\n",
            "let tree: Json = switch Json.parse(wire) {\n",
            "    Ok(j) => j\n    Err(e) => Json.Constants.Null\n}\n",
            "print(Json.equal(tree, Json.of(order)))\n",
            "print(Json.equal(tree, tree))\n",
            "print(tree.length)\n",
            "let total = tree.at(\"/total\") ?? Json.Constants.Null\n",
            "print(total)\n",
            "print(tree.at(\"/nope\") ?? Json.Constants.Null)\n",
            "let shape = switch tree {\n",
            "    JsonObject(fields) => \"{fields.length} keys\"\n",
            "    JsonArray(items) => \"{items.length} items\"\n",
            "    _ => \"scalar\"\n}\n",
            "print(shape)\n"
        );
        assert_eq!(
            out(src),
            "true\ntrue\n2\n12.5\nnull\n2 keys\n"
        );
    }

    #[test]
    fn json_errors_carry_path_and_position() {
        // 解析错误：path 为空字符串，position 是字符下标
        let src = concat!(
            "let bad: Result<Json, JsonError> = Json.parse(\"\\{x\")\n",
            "let why = switch bad {\n",
            "    Ok(j) => \"ok\"\n",
            "    Err(e) => \"[{e.path}] {e.position}\"\n}\n",
            "print(why)\n"
        );
        assert_eq!(out(src), "[] 1\n");
        // 形状错误：path 指向出错字段，position 为 null
        let shape = concat!(
            "record Order {\n    id: String\n}\n",
            "let wrong: Result<Order, JsonError> = Json.parse(\"\\{\\\"id\\\": 3}\")\n",
            "let why = switch wrong {\n",
            "    Ok(o) => \"ok\"\n",
            "    Err(e) => \"[{e.path}] {e.position}\"\n}\n",
            "print(why)\n"
        );
        assert_eq!(out(shape), "[/id] null\n");
    }

    #[test]
    fn map_literal_and_methods() {
        let src = "let m = { \"a\": 1, \"b\": 2 }\nprint(m.length)\nprint(m.get(\"a\"))\nprint(m.get(\"z\") ?? 0)\n";
        assert_eq!(out(src), "2\n1\n0\n");
    }

    #[test]
    fn switching_on_break_and_continue() {
        let src = "var total = 0\nfor n in 1...10 {\n    if n > 3 {\n        break\n    }\n    total += n\n}\nprint(total)\n";
        assert_eq!(out(src), "6\n");
    }

    #[test]
    fn test_blocks_report_pass_and_fail() {
        let src = "test \"ok\" {\n    assert 1 + 1 == 2\n}\ntest \"bad\" {\n    assert 1 == 2\n}\n";
        let outcomes = run_tests(src).unwrap();
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes[0].error.is_none());
        assert!(outcomes[1].error.is_some());
    }

    #[test]
    fn assert_binds_the_whole_expression() {
        assert_eq!(out("assert 1 + 1 == 2\nprint(\"ok\")"), "ok\n");
        assert!(run("assert 1 + 1 == 3\n").is_err());
    }

    /// 继承的方法决议：子类没声明的方法沿 `extends` 链向上找；
    /// 子类覆盖了的方法仍走自己的（`Woof` 而不是 `...`）。
    ///
    /// 父类构造字段（`Animal(let name: Text)` 的 `name`）由实例化时的
    /// `inherit_fields` 补齐，所以父类方法体里的裸 `name` 读得到。
    #[test]
    fn inherited_methods_resolve_up_the_extends_chain() {
        let src = "class Animal(let name: Text) {\n    fn speak() -> Text => \"...\"\n    fn describe() -> Text => \"I am \" + name\n}\nclass Dog(let name: Text) extends Animal(name: name) {\n    fn speak() -> Text => \"Woof\"\n}\nprint(Dog(name: \"Rex\").speak())\nprint(Dog(name: \"Rex\").describe())\n";
        assert_eq!(out(src), "Woof\nI am Rex\n");
    }

    /// **变量持有实例**时必须与内联写法同结论：`let b = B()` 之后 `b.name()` 走的是
    /// 普通成员调用（Packet 2762 那条），不是 `Type.member` 形式。
    ///
    /// 这条回归真正坏在 check 侧而不是解释器侧：`check::build_types` 当时把 `implements`
    /// 与 `extend` 的方法合进了 TypeInfo，唯独漏了 `extends`，于是 check 先报
    /// 「类型 B 没有成员 name」，run 根本轮不到。
    #[test]
    fn inherited_methods_resolve_on_a_variable_holding_the_instance() {
        let src = "class A {\n    fn name() -> Text => \"A\"\n}\nclass B extends A {\n    fn mid() -> Text => \"B\"\n}\nlet b = B()\nprint(b.name())\nprint(b.mid())\n";
        assert_eq!(out(src), "A\nB\n");
    }

    /// 三层 + 变量持有：祖父层 / 父层 / 自己三种来源都要在链上找到。
    #[test]
    fn inherited_methods_cover_three_levels_through_a_variable() {
        let src = "class A {\n    fn name() -> Text => \"A\"\n}\nclass B extends A {\n    fn mid() -> Text => \"B\"\n}\nclass C extends B {\n    fn low() -> Text => \"C\"\n}\nlet c = C()\nprint(c.name())\nprint(c.mid())\nprint(c.low())\n";
        assert_eq!(out(src), "A\nB\nC\n");
    }

    /// `super.m()` 跳过自己、从父类开始找；父类方法体读到的字段是**同一份实例字段**
    /// （`describe` 里的 `name` 就是子类构造时传的那个 `name`）。
    #[test]
    fn super_calls_the_parent_implementation_with_the_same_fields() {
        let src = "class Animal(let name: Text) {\n    fn describe() -> Text => \"I am \" + name\n}\nclass Dog(let name: Text) extends Animal(name: name) {\n    fn describe() -> Text => \"Dog: \" + super.describe()\n}\nprint(Dog(name: \"Rex\").describe())\n";
        assert_eq!(out(src), "Dog: I am Rex\n");
    }

    /// 三层都覆盖 `describe` 时，每层的 `super` 只能看到**紧邻的上一层**：
    /// `C(B(A))`。父类方法体里的 `super` 继续往上走，而不是指回自己（递归）。
    #[test]
    fn super_walks_one_level_at_a_time() {
        let src = "class A {\n    fn describe() -> Text => \"A\"\n}\nclass B extends A {\n    fn describe() -> Text => \"B(\" + super.describe() + \")\"\n}\nclass C extends B {\n    fn describe() -> Text => \"C(\" + super.describe() + \")\"\n}\nprint(C().describe())\n";
        assert_eq!(out(src), "C(B(A))\n");
    }

    /// 负向：父链上没有的方法必须明确报错，不能因为跳过自己就静默放过。
    #[test]
    fn super_reports_a_missing_parent_method() {
        let src = "class A {\n    fn hi() -> Text => \"A.hi\"\n}\nclass B extends A {\n    fn call() -> Text => super.nope()\n}\nprint(B().call())\n";
        let error = crate::eval::run(src).expect_err("父链上没有的方法必须报错");
        assert!(
            error.message.contains("父类链上没有方法"),
            "文案应当指出 super 从父类开始找，实得：{}",
            error.message
        );
    }

    /// 负向：方法体之外的 `super` 没有「上一层」可言，必须报错而不是退化成读全局。
    #[test]
    fn super_outside_a_method_is_an_error() {
        let error = crate::eval::run("fn f() -> Text => super.describe()\nprint(f())\n")
            .expect_err("方法体外的 super 必须报错");
        assert!(
            error.message.contains("super 只在方法体内成立"),
            "实得：{}",
            error.message
        );
    }

    /// 父类身上的 `extend` 块对子类实例同样成立（子类就是父类，只是多几个字段）。
    #[test]
    fn extensions_on_the_parent_apply_to_the_child() {
        let src = "class A {\n    fn name() -> Text => \"A\"\n}\nextend A {\n    fn hi() -> Text => \"hi\"\n}\nclass B extends A {\n    fn mid() -> Text => \"B\"\n}\nlet b = B()\nprint(b.hi())\nprint(b.mid())\n";
        assert_eq!(out(src), "hi\nB\n");
    }

    /// 祖父层的方法一样能找到：链是遍历的，不是只看一层父类。
    #[test]
    fn inherited_methods_reach_grandparents() {
        let src = "class A(let tag: Text) {\n    fn who() -> Text => \"A:\" + tag\n}\nclass B(let tag: Text) extends A(tag: tag) {\n    fn mid() -> Text => \"B\"\n}\nclass C(let tag: Text) extends B(tag: tag) {\n    fn leaf() -> Text => \"C\"\n}\nlet c = C(tag: \"x\")\nprint(c.who())\nprint(c.mid())\nprint(c.leaf())\n";
        assert_eq!(out(src), "A:x\nB\nC\n");
    }

    /// 负向：父类的构造字段没有同名实参时**明确报错**，不静默补 null。
    ///
    /// 以前这里补 `null`：`class Dog(let name) extends Animal(name: name, age: 3)`
    /// 里父类的 `age` 落成 null，子类方法读到 null——而两个原生后端在同一份源码上
    /// 明确拒绝（「未定义的变量 age」）。三路必须同一结论：都拒绝。
    ///
    /// 根因在 parser：`extends Base(...)` 的实参被整个丢掉，只剩类型名，
    /// 所以只有**同名对齐**能做，其余要等 parser 把实参留下来。
    #[test]
    fn parent_constructor_field_without_argument_is_an_error() {
        let src = "class Animal(let name: Text, let age: Integer) {\n    fn ageOf() -> Integer => age\n}\nclass Dog(let name: Text) extends Animal(name: name, age: 3) {\n    fn own() -> Text => \"own:\" + name\n}\nprint(Dog(name: \"Rex\").own())\n";
        let error = crate::eval::run(src).expect_err("父类字段缺实参必须报错");
        assert!(
            error.message.contains("没有对应实参"),
            "应当指出父类字段缺实参，实得：{}",
            error.message
        );
    }

    /// 负向：继承链上不存在的方法仍然必须报「未实现的方法」，
    /// 不能因为加了链查找就一律放过。
    #[test]
    fn unknown_method_after_inheritance_still_errors() {
        let src = "class Animal(let name: Text) {\n    fn speak() -> Text => \"...\"\n}\nclass Dog(let name: Text) extends Animal(name: name) {\n    fn bark() -> Text => \"Woof\"\n}\nprint(Dog(name: \"Rex\").fly())\n";
        let error = crate::eval::run(src).expect_err("不存在的方法必须报错");
        assert!(
            error.message.contains("未实现的方法"),
            "文案应当是「未实现的方法」，实得：{}",
            error.message
        );
    }

    #[test]
    fn interface_default_and_extend_methods() {
        let src = "interface Shape {\n    fn describe() -> String => \"shape\"\n}\nclass Circle(let r: Integer) implements Shape {\n    fn area() -> Integer => r * r\n}\nextend Circle {\n    fn twice() -> Integer => 2\n}\nlet c = Circle(r: 3)\nprint(c.describe())\nprint(c.area())\nprint(c.twice())\n";
        assert_eq!(out(src), "shape\n9\n2\n");
    }

    /// 接口默认方法里写**裸方法名**：决议到同接口的默认方法，实现类覆盖则调实现类那份。
    ///
    /// 缺陷原貌（2026-11-30）：`twice()` 里的 `greet()` 被当成顶层函数，
    /// 在 `eval_call` 的 `self.fns` 查表处报「未定义的函数 greet」——而 `greet`
    /// 就写在同一个接口的第 2 行。普通类内部的互调同样如此（见下一条），
    /// 接口只是把缺口暴露得最明显的地方。
    ///
    /// 判据复用 `find_method`：接收者类型取 `method_owner` 栈顶，即 `call_method`
    /// 压进去的**接收者实例类型**。所以动态派发是这条判据的副产品——
    /// `Sub().twice()` 压的是 `Sub`，`greet()` 先命中 `Sub::greet`（Java / Kotlin 语义）。
    #[test]
    fn interface_default_method_calls_sibling_method_by_bare_name() {
        let src = "interface Greeter {\n    fn greet() -> Text => \"hello\"\n    fn twice() -> Text => \"{greet()} {greet()}\"\n}\nclass Sub implements Greeter {\n    fn greet() -> Text => \"sub\"\n}\nprint(Sub().twice())\n";
        // 实现类覆盖了 `greet`：动态派发到 `Sub::greet`，与 Java / Kotlin 的 default method 一致。
        assert_eq!(out(src), "sub sub\n");
    }

    /// 实现类**没有**覆盖时，裸名落回接口自己的默认实现。
    #[test]
    fn interface_default_method_bare_call_falls_back_to_the_default() {
        let src = "interface Greeter {\n    fn greet() -> Text => \"hello\"\n    fn twice() -> Text => \"{greet()} {greet()}\"\n}\nclass Plain implements Greeter {\n}\nprint(Plain().twice())\n";
        assert_eq!(out(src), "hello hello\n");
    }

    /// 普通类的方法之间互调同一判据：不是给接口开的特例。
    #[test]
    fn class_method_calls_sibling_method_by_bare_name() {
        let src = "class A {\n    fn greet() -> Text => \"hi\"\n    fn twice() -> Text => \"{greet()}!\"\n}\nprint(A().twice())\n";
        assert_eq!(out(src), "hi!\n");
    }

    /// **顶层函数优先**：同名顶层函数存在时，裸名仍然是那个函数。
    ///
    /// 这条钉住「不给既有程序改语义」——方法体里的裸名以前解析到顶层函数，
    /// 加了方法回退之后不能反把既有调用抢走。
    #[test]
    fn bare_name_prefers_a_top_level_function_over_a_method() {
        let src = "fn greet() -> Text => \"top\"\nclass A {\n    fn greet() -> Text => \"hi\"\n    fn twice() -> Text => \"{greet()}!\"\n}\nprint(A().twice())\n";
        assert_eq!(out(src), "top!\n");
    }

    /// 方法体**之外**的裸名照旧是顶层函数：方法体里的同名方法不影响顶层作用域。
    #[test]
    fn bare_name_outside_a_method_still_reports_an_undefined_function() {
        let src = "class A {\n    fn greet() -> Text => \"hi\"\n}\ngreet()\n";
        let error = run(src).expect_err("顶层裸名不该找到方法");
        assert!(
            error.message.contains("未定义的函数 greet"),
            "实得：{}",
            error.message
        );
    }

    /// 构造的**位置实参按声明顺序**绑定字段：`P(1, 2)` → `x = 1, y = 2`。
    ///
    /// 缺陷原貌（2026-11-30）：解释器把每个实参的 `text` 当字段名，而位置实参
    /// 没有名字，于是造出一个名字为空串的字段；方法体读 `x` 报「未定义的变量 x」。
    /// 两个原生后端在同一份源码上给 `1` / `2`——**三路的语义基准在这里反过来
    /// 错了一路**，留着它最危险的地方是修好之后有人会以为该改后端。
    #[test]
    fn class_positional_arguments_bind_fields_in_declaration_order() {
        let src = "class P(let x: Integer, let y: Integer) {\n    fn showX() -> Integer => x\n    fn showY() -> Integer => y\n}\nlet a = P(1, 2)\nprint(a.showX())\nprint(a.showY())\n";
        assert_eq!(out(src), "1\n2\n");
    }

    /// 命名实参按**名字**落位：顺序写反也一样。
    ///
    /// `P(y: 2, x: 1)` 是 `clsinherit` 刚给两个后端修对的形态，这里钉住解释器
    /// 不要被「按位置绑定」的改动写坏。
    #[test]
    fn class_named_arguments_bind_by_name_even_out_of_order() {
        let src = "class P(let x: Integer, let y: Integer) {\n    fn showX() -> Integer => x\n    fn showY() -> Integer => y\n}\nlet a = P(y: 2, x: 1)\nprint(a.showX())\nprint(a.showY())\n";
        assert_eq!(out(src), "1\n2\n");
        let ordered = "class P(let x: Integer, let y: Integer) {\n    fn showX() -> Integer => x\n    fn showY() -> Integer => y\n}\nlet a = P(x: 1, y: 2)\nprint(a.showX())\nprint(a.showY())\n";
        assert_eq!(out(ordered), "1\n2\n");
    }

    /// 位置 + 命名**混用**：位置实参填下一个未占用的字段。
    ///
    /// 语言定义里没写这条；判据按两个后端今天的行为定（`P(1, y: 2)` → `1` / `2`），
    /// 解释器跟上，三路一致。
    #[test]
    fn class_positional_and_named_arguments_mix() {
        let src = "class P(let x: Integer, let y: Integer) {\n    fn showX() -> Integer => x\n    fn showY() -> Integer => y\n}\nlet a = P(1, y: 2)\nprint(a.showX())\nprint(a.showY())\n";
        assert_eq!(out(src), "1\n2\n");
    }

    /// 缺字段的构造是**零初始化**，不是报错：两个后端的构造器都按字段布局落零
    /// （`P(1)` 的 `y` 是 `0`），解释器给同一个值。
    #[test]
    fn class_missing_constructor_fields_are_zero_initialized() {
        let src = "class P(let x: Integer, let y: Integer) {\n    fn showX() -> Integer => x\n    fn showY() -> Integer => y\n}\nlet a = P(1)\nprint(a.showX())\nprint(a.showY())\nlet b = P(y: 2)\nprint(b.showX())\nprint(b.showY())\n";
        assert_eq!(out(src), "1\n0\n0\n2\n");
    }

    /// 零值按**声明类型**给：Text 是空串、Boolean 是 false、Number 是 0.0
    /// —— 与两个后端缺字段时的输出一致（`print` 不能出现 `null`）。
    #[test]
    fn class_missing_fields_use_the_declared_types_zero() {
        let src = "class Q(let t: Text, let b: Boolean, let n: Number) {\n    fn text() -> Text => t\n    fn flag() -> Boolean => b\n    fn num() -> Number => n\n}\nlet q = Q()\nprint(\"[\" + q.text() + \"]\")\nprint(q.flag())\nprint(q.num())\n";
        assert_eq!(out(src), "[]\nfalse\n0.0\n");
    }

    /// 类体字段也参与构造顺序：头部构造字段在前、类体字段在后（`TypeLayout.fields` 同）。
    #[test]
    fn class_body_fields_come_after_header_fields() {
        let src = "class C(let head: Integer) {\n    body: Integer\n    fn showHead() -> Integer => head\n    fn showBody() -> Integer => body\n}\nlet c = C(1, 2)\nprint(c.showHead())\nprint(c.showBody())\n";
        assert_eq!(out(src), "1\n2\n");
    }

    /// 负向：实参多于字段必须明确报错（两个后端也在生成阶段拒绝）。
    #[test]
    fn class_too_many_constructor_arguments_is_an_error() {
        let error = crate::eval::run(
            "class P(let x: Integer, let y: Integer) {\n    fn showX() -> Integer => x\n}\nlet a = P(1, 2, 3)\nprint(a.showX())\n",
        )
        .expect_err("多余实参必须报错");
        assert!(
            error.message.contains("实参过多"),
            "文案应当指出实参过多，实得：{}",
            error.message
        );
    }

    /// 负向：命名实参的名字不是构造字段时明确报错，不静默造出一个不存在的字段。
    #[test]
    fn class_unknown_constructor_field_is_an_error() {
        let error = crate::eval::run(
            "class P(let x: Integer) {\n    fn showX() -> Integer => x\n}\nlet a = P(z: 1)\nprint(a.showX())\n",
        )
        .expect_err("未知构造字段必须报错");
        assert!(
            error.message.contains("没有名为 z"),
            "文案应当指出没有这个形参，实得：{}",
            error.message
        );
    }

    /// 构造实参只求值**一次**。
    ///
    /// 解释器的类 / record 分支以前各自又跑了一遍 `self.eval(expr)`：`P(bump())`
    /// 里 `bump` 执行两次、计数器变成 2，而两个原生后端只执行一次。
    #[test]
    fn class_constructor_arguments_are_evaluated_once() {
        let src = "var n = 0\nclass P(let x: Integer) {\n    fn show() -> Integer => x\n}\nfn bump() -> Integer {\n    n += 1\n    n\n}\nlet p = P(bump())\nprint(p.show())\nprint(n)\n";
        assert_eq!(out(src), "1\n1\n");
    }

    /// 构造实参按**文本出现顺序**从左到右求值（0028:103-117「所有子表达式一律
    /// 按文本出现顺序从左到右求值，不留给实现自由」），不因为要按字段名重排
    /// 就改掉求值次序。
    ///
    /// 注意：两个原生后端在 `lower` 把构造实参重排成字段顺序后求值，乱序命名
    /// 实参的**副作用次序**因此是字段顺序（LLVM 实测 `eval a` 先于 `eval b`），
    /// 与 0028 的规则相反。那不在本次改动的边界内（`lower.rs` / 两个后端），
    /// 这里先把解释器按文档钉住。
    #[test]
    fn class_constructor_arguments_evaluate_left_to_right() {
        let src = "class P(let a: Integer, let b: Integer) {\n    fn showA() -> Integer => a\n    fn showB() -> Integer => b\n}\nfn t(tag: Text, v: Integer) -> Integer {\n    print(\"eval \" + tag)\n    v\n}\nlet p = P(b: t(\"b\", 2), a: t(\"a\", 1))\nprint(p.showA())\nprint(p.showB())\n";
        assert_eq!(out(src), "eval b\neval a\n1\n2\n");
    }

    /// record 构造同理：实参只求值一次。
    #[test]
    fn record_constructor_arguments_are_evaluated_once() {
        let src = "var n = 0\nrecord R { x: Integer }\nfn bump() -> Integer {\n    n += 1\n    n\n}\nlet r = R(x: bump())\nprint(r.x)\nprint(n)\n";
        assert_eq!(out(src), "1\n1\n");
    }

    /// 负向：同一个字段给了两次（位置 + 命名撞上）必须报错，不静默取一个。
    #[test]
    fn class_duplicate_constructor_field_is_an_error() {
        let error = crate::eval::run(
            "class P(let x: Integer, let y: Integer) {\n    fn showX() -> Integer => x\n}\nlet a = P(1, x: 2)\nprint(a.showX())\n",
        )
        .expect_err("重复赋值必须报错");
        assert!(
            error.message.contains("被赋值了两次"),
            "文案应当指出重复赋值，实得：{}",
            error.message
        );
    }

    #[test]
    fn question_propagates_err() {
        let src = "fn inner() -> Result<Integer, String> {\n    Err(\"boom\")\n}\nfn outer() -> Result<Integer, String> {\n    let v = inner()?\n    Ok(v + 1)\n}\nprint(outer())\n";
        assert_eq!(out(src), "Err(boom)\n");
    }

    #[test]
    fn question_unwraps_ok() {
        let src = "fn inner() -> Result<Integer, String> {\n    Ok(41)\n}\nfn outer() -> Result<Integer, String> {\n    let v = inner()?\n    Ok(v + 1)\n}\nprint(outer())\n";
        assert_eq!(out(src), "Ok(42)\n");
    }

    #[test]
    fn switch_matches_result_patterns() {
        let src = "print(\"x\")\nswitch Ok(3) {\n    Ok(v) => print(\"ok {v}\")\n    Err(e) => print(\"err\")\n}\n";
        assert_eq!(out(src), "x\nok 3\n");
    }

    #[test]
    fn class_method_dispatch() {
        let src = "class Box(let value: Integer) {\n    fn doubled() -> Integer => value * 2\n}\nlet b = Box(value: 5)\nprint(b.doubled())\n";
        assert_eq!(out(src), "10\n");
    }

    /// `this.<字段>` 是 0006「方法体内字段直接可见（隐式 this）」的显式写法：
    /// 与裸字段名读到同一个绑定（类方法与 extend 方法都一样）。
    #[test]
    fn this_is_the_explicit_spelling_of_implicit_field_access() {
        let src = "class Point(let x: Integer, let y: Integer) {\n    fn sum() -> Integer => this.x + this.y\n}\nextend Point {\n    fn viaThis() -> Integer => this.x * this.y\n}\nlet p = Point(x: 2, y: 3)\nprint(p.sum())\nprint(p.viaThis())\n";
        assert_eq!(out(src), "5\n6\n");
    }

    /// `this` 不是变量：方法体之外、或者名字不是该类型的字段时，仍然报错，
    /// 不会悄悄读到同名的全局变量。
    #[test]
    fn this_outside_method_or_non_field_still_errors() {
        let outside = crate::eval::run("let x = 1\nfn f() -> Integer => this.x\nf()\n");
        assert!(outside.is_err(), "方法体外的 this 必须报错");
        let non_field = crate::eval::run(
            "class Box(let value: Integer) {\n    fn bad() -> Integer => this.nope\n}\nprint(Box(value: 1).bad())\n",
        );
        assert!(non_field.is_err(), "非字段名必须报错，不能退化成读全局");
    }

    #[test]
    fn switch_matches_variants() {
        let src = "type Action = Attack | Defend\nfn f(a: Action) -> String {\n    switch a {\n        Attack => \"a\"\n        _ => \"b\"\n    }\n}\nprint(f(Attack))\nprint(f(Defend))\n";
        assert_eq!(out(src), "a\nb\n");
    }

    /// 模式位置的 `.name` 是常量模式：与 DotName 表达式的值比较，不是绑定。
    #[test]
    fn switch_dot_name_is_constant_pattern() {
        let src = r#"fn classify(m) -> Text {
    switch m {
        .get => "get"
        .post => "post"
        _ => "other"
    }
}
print(classify(.get))
print(classify(.post))
print(classify(.dns))
"#;
        assert_eq!(out(src), "get\npost\nother\n");
        // switch .get { .get => … }：主语与模式取同一个值
        assert_eq!(
            out(r#"switch .get {
    .get => print("G")
    _ => print("other")
}
"#),
            "G\n"
        );
    }

    #[test]
    fn lambda_and_higher_order_methods() {
        assert_eq!(out("print([1, 2, 3].map(x => x * 2))"), "[2, 4, 6]\n");
        assert_eq!(out("print([1, 2, 3, 4].filter(x => x % 2 == 0))"), "[2, 4]\n");
        assert_eq!(out("print([1, 2, 3].fold(0, (a, b) => a + b))"), "6\n");
    }

    #[test]
    fn closure_snapshots_outer_binding() {
        let src = "var n = 1\nlet f = x => x + n\nprint(f(10))\n";
        assert_eq!(out(src), "11\n");
    }

    #[test]
    fn record_construction_and_field_access() {
        let src = "record Point {\n    x: Integer\n    y: Integer\n}\nlet p = Point(x: 3, y: 4)\nprint(p.x + p.y)\n";
        assert_eq!(out(src), "7\n");
    }

    #[test]
    fn unknown_record_field_is_runtime_error() {
        let src = "record Point {\n    x: Integer\n}\nlet p = Point(x: 1)\nprint(p.z)\n";
        let err = run(src).unwrap_err();
        assert!(err.message.contains("z"), "{}", err.message);
    }

    #[test]
    fn recursion_returns_value() {
        assert_eq!(
            out("fn f(n: Integer) -> Integer {\n    if n < 2 {\n        n\n    } else {\n        f(n - 1) + f(n - 2)\n    }\n}\nprint(f(7))"),
            "13\n"
        );
    }

    #[test]
    fn quote_yields_source_text() {
        assert_eq!(out("print(quote { a + b })\n"), "a + b\n");
    }

    #[test]
    fn comptime_evaluates_to_a_value() {
        assert_eq!(out("let t = comptime { 3 * 4 }\nprint(t)\n"), "12\n");
    }

    #[test]
    fn comptime_runs_only_once() {
        let src = "var n = 0\nfor i in 0..3 {\n    let v = comptime { n = n + 1 }\n    print(v)\n}\nprint(n)\n";
        assert_eq!(out(src), "1\n1\n1\n1\n");
    }

    #[test]
    fn comptime_rejects_io() {
        let err = run("comptime { print(1) }\n").unwrap_err();
        assert!(err.message.contains("comptime 块内不能执行 IO"), "{}", err.message);
    }


    #[test]
    fn macro_substitutes_arguments() {
        let src = "macro twice(expr) {\n    expr + expr\n}\nprint($$twice(3)$$)\n";
        assert_eq!(out(src), "6\n");
    }

    #[test]
    fn macro_locals_do_not_capture_arguments() {
        // 宏体里的 let tmp 会被改名，实参的 tmp 保持指向调用点
        let src = "macro m(expr) {\n    let tmp = 1\n    expr + expr + tmp\n}\nlet tmp = 100\nprint($$m(tmp)$$)\n";
        assert_eq!(out(src), "201\n");
    }

    #[test]
    fn macro_arguments_are_evaluated_per_use() {
        let src = concat!(
            "macro twice(c) {\n    c + c\n}\n",
            "var n = 0\nfn bump() -> Integer {\n    n = n + 1\n    n\n}\n",
            "print($$twice(bump())$$)\nprint(n)\n"
        );
        assert_eq!(out(src), "3\n2\n");
    }

    #[test]
    fn macro_reports_argument_count_mismatch() {
        let err = run("macro one(a) {\n    a\n}\nprint($$one(1, 2)$$)\n").unwrap_err();
        assert!(err.message.contains("需要 1 个参数"), "{}", err.message);
    }

    #[test]
    fn macro_reports_unknown_name() {
        let err = run("print($$nope(1)$$)\n").unwrap_err();
        assert!(err.message.contains("未定义的宏"), "{}", err.message);
    }

    #[test]
    fn macro_expansion_is_depth_limited() {
        let err = run("macro loop() {\n    $$loop()$$\n}\nprint($$loop()$$)\n").unwrap_err();
        assert!(err.message.contains("宏展开超过"), "{}", err.message);
    }


    #[test]
    fn when_guard_skips_the_whole_statement() {
        // when 是单句 if 的语法糖：条件为假时整条语句不执行，
        // 而不是把右值变成 Unit 再赋值（见 0028）
        assert_eq!(out("var x = 5\nx = 9 when false\nprint(x)\n"), "5\n");
        let src = "var a = [ ... 3 ]\na[0] = 9 when false\nprint(a)\n";
        assert_eq!(out(src), "[0, 0, 0]\n");
    }

    #[test]
    fn break_and_continue_respect_their_guard() {
        let src = "for i in 0..5 {\n    print(i)\n    break when i == 2\n}\n";
        assert_eq!(out(src), "0\n1\n2\n");
        let src = "for i in 0..5 {\n    continue when i % 2 == 1\n    print(i)\n}\n";
        assert_eq!(out(src), "0\n2\n4\n");
    }

    #[test]
    fn then_sequences_statements_in_one_scope() {
        assert_eq!(out("print(1) then print(2)\n"), "1\n2\n");
        // 整条链是一个隐式块：n 出块即失效
        let err = run("var n = 1 then while n < 3 {\n    n += 1\n}\nprint(n)\n");
        assert!(err.is_err(), "n 不该泄漏到块外");
    }

    #[test]
    fn bitwise_binds_tighter_than_comparison() {
        // a & b == c 读作 (a & b) == c —— 有意避开 C 的那个坑
        assert_eq!(out("print(6 & 3 == 2)\n"), "true\n");
        assert_eq!(out("print(1 + 2 & 6)\n"), "2\n");
        assert_eq!(out("print(7 mod 3)  then print(1 << 4)\n"), "1\n16\n");
    }

    #[test]
    fn opaque_statements_are_refused() {
        // 解析不出来的语句在运行期会被静默跳过，所以宁可拒绝执行
        let err = run("print(1 @ 2)\n").unwrap_err();
        assert!(err.message.contains("不支持的语法"), "{}", err.message);
    }


    #[test]
    fn filled_with_gives_every_slot_the_seed() {
        assert_eq!(out("print([ ... 3 ] filled with 7)\n"), "[7, 7, 7]\n");
        assert_eq!(out("print([ ... 2 ] filled with false)\n"), "[false, false]\n");
    }

    #[test]
    fn filled_with_refuses_reference_values() {
        let err = run("print([ ... 2 ] filled with [0])\n").unwrap_err();
        assert!(err.message.contains("引用类型"), "{}", err.message);
    }

    /// 段修饰符（0038 修订）：一串按**书写顺序**执行的写入，后写覆盖先写。
    ///
    /// 修饰符可任意排序、可重复——不是「归一化成 started / fill / ended 三段」。
    #[test]
    fn list_segments_run_in_written_order() {
        // 用户给的例子：filled 全填，两次 started 依次覆盖前 3 / 前 2 个槽。
        assert_eq!(
            out("print([ ... 5 ] filled with 0 started with [1, 2, 3] started with [4, 5])\n"),
            "[4, 5, 3, 0, 0]\n"
        );
        // filled 写在后面 → 全填，把前面的段整个盖掉。
        assert_eq!(
            out("print([ ... 5 ] started with [1, 2, 3] filled with 0)\n"),
            "[0, 0, 0, 0, 0]\n"
        );
        // ended 重复：后者覆盖末两位（保持列表顺序）。
        assert_eq!(
            out("print([ ... 5 ] ended with [1, 2] ended with [8, 9])\n"),
            "[0, 0, 0, 8, 9]\n"
        );
        // 三段任意顺序：后面的 filled 全填后，前面写过的都看不见了。
        assert_eq!(
            out("print([ ... 7 ] ended with [5, 6, 7] started with [1, 2, 3] filled with 0)\n"),
            "[0, 0, 0, 0, 0, 0, 0]\n"
        );
        // 没写 filled 时，没被写到的槽保持零值。
        assert_eq!(
            out("print([ ... 5 ] started with [1, 2, 3] ended with [7, 8] started with [3])\n"),
            "[3, 2, 3, 7, 8]\n"
        );
    }

    /// 越界判据是「**这一次写入**是否超过容量」（0038 第三节），不是段总长。
    #[test]
    fn list_segment_single_write_overflow_is_a_runtime_error() {
        let err = run("let n = 3\nlet bad = [ ... n ] started with [1, 2, 3, 4]\nprint(bad)\n")
            .unwrap_err();
        assert_eq!(err.line, 2, "报错行号应当取列表所在行");
        assert!(err.message.contains("写入超过容量"), "{}", err.message);
        // 两次写入各自合法、合计超过容量**不是**错误（后写只是覆盖先写）。
        assert_eq!(
            out("let n = 3\nprint([ ... n ] started with [1, 2] ended with [3, 4])\n"),
            "[1, 3, 4]\n"
        );
    }

    #[test]
    fn numeric_conversions_are_exact_only() {
        assert_eq!(out("print(Integer(1e7))\n"), "10000000\n");
        let err = run("print(Integer(1.5))\n").unwrap_err();
        assert!(err.message.contains("不能精确表示"), "{}", err.message);
    }


    #[test]
    fn cell_advances_in_both_directions() {
        let src = concat!(
            "let i = Cell(0)\n",
            "print(i.advance(.after))\n",   // 先用后改 → 0\n",
            "print(i.value)\n",             // 1\n",
            "print(i.advance(.before))\n"   // 先改后用 → 2\n"
        );
        assert_eq!(out(src), "0\n1\n2\n");
    }

    /// 表达式层 `then`（0028「二·补」）：`A then B ≡ { let __t = A; B; __t }`，
    /// 值取**左侧**，右侧只作副作用（Kotlin 的 `also`）。
    #[test]
    fn expression_then_keeps_left_value_and_runs_right_first() {
        assert_eq!(out("print(1 then 2)"), "1\n");
        // 右侧先执行（打印先发生），值取左侧
        assert_eq!(out("print((1 then print(\"x\")))"), "x\n1\n");
        // 链式：a then b then c ≡ { let t = a; b; c; t }，值取最左
        assert_eq!(out("print((1 then 2 then 3))"), "1\n");
        assert_eq!(
            out("print((print(\"c1\") then print(\"c2\")) then print(\"c3\"))"),
            "c1\nc2\nc3\n\n"
        );
        // 下标：i++ 写法 —— 下标取旧值，右侧才自增
        assert_eq!(
            out("var i = 0\nvar xs = [0, 0, 0]\nxs[i then i += 1] = 9\nprint(i)\nprint(xs[0])\nprint(xs[1])\n"),
            "1\n9\n0\n"
        );
        // 下标：++i 写法 —— 先自增，下标取新值
        assert_eq!(
            out("var i = 0\nvar xs = [0, 0, 0]\nxs[i += 1 then i] = 9\nprint(i)\nprint(xs[0])\nprint(xs[1])\n"),
            "1\n0\n9\n"
        );
        // 左侧求值先于右侧
        assert_eq!(
            out("var xs = [0, 0, 0]\nxs[1] = (5 then print(\"value\"))\nprint(xs[1])\n"),
            "value\n5\n"
        );
    }

    /// 语句层 `then` 仍然是隐式块：`var n = ... then while ...` 的 n 留在块内，
    /// 循环初始化归循环（init 归循环，见 0028 §二）。
    #[test]
    fn statement_then_still_builds_an_implicit_block() {
        assert_eq!(
            out("var n = 1 then while n < 3 { n += 1 } then print(n)\n"),
            "3\n"
        );
        // n 的作用域就是这一对，块外不可见
        let err = run("var n = 1 then while n < 3 { n += 1 }\nprint(n)\n").unwrap_err();
        assert!(err.message.contains("未定义的变量 n"), "{}", err.message);
    }

    #[test]
    fn closures_cannot_write_outer_bindings() {
        let src = "var c = 0\nlet f = () => {\n    c = c + 1\n    c\n}\nprint(f())\n";
        let err = run(src).unwrap_err();
        assert!(err.message.contains("请用 Cell"), "{}", err.message);
        // 文案是 0035 D3 的裁决（以及 0031 SEM-03 的正解提示），后端要逐字对齐
        assert_eq!(
            err.message, "闭包不能修改外层绑定 c；要共享状态请用 Cell",
            "D3 的错误文案变了"
        );
    }

    /// 0035 §1.9 F-1 / p3c：**闭包外面**的赋值不能被闭包规则挡住。
    ///
    /// 判据是「调用一次闭包之后，外层的 var 仍然可写」。F-1 时 `closure_env_depth`
    /// 首调用后永久生效，第二条赋值就被误判成「闭包改外层绑定」。
    #[test]
    fn closure_call_does_not_leak_the_write_barrier() {
        let src = "var n = 0\nlet f = () => 1\nprint(f())\nn = n + 1\nprint(n)\n";
        assert_eq!(out(src), "1\n1\n");
        // 闭包自己的形参照常可写：屏障只覆盖「捕获环境里的槽」
        let src = "let f = (a: Integer) => {\n    var b = a\n    b = b + 1\n    b\n}\nprint(f(1))\nprint(f(2))\n";
        assert_eq!(out(src), "2\n3\n");
    }

    /// 0035 §1.9 F-1 / p3g：函数内定义闭包后，改**本函数的局部变量**也不能被挡住。
    #[test]
    fn closure_call_does_not_block_the_enclosing_function_locals() {
        let src = "fn add() -> Integer {\n    var n = 0\n    let f = () => 1\n    print(f())\n    n = n + 1\n    n\n}\nprint(add())\n";
        assert_eq!(out(src), "1\n1\n");
    }

    /// 恢复必须发生在**错误路径**上：闭包体内报错之后，外层的赋值仍应正常。
    ///
    /// 这正是 F-1 的修法不能写成「正常路径末尾才还原」的原因——解释器有 `?`
    /// 早返回，漏掉错误分支就等于没修。
    #[test]
    fn closure_error_path_also_restores_the_write_barrier() {
        let src = "test \"closure write is rejected\" {\n    var c = 0\n    let f = () => { c = c + 1 }\n    f()\n}\ntest \"outer write after that failure\" {\n    var n = 0\n    n = n + 1\n    print(n)\n}\n";
        let outcomes = run_tests(src).unwrap();
        assert_eq!(outcomes.len(), 2);
        assert!(
            outcomes[0]
                .error
                .as_ref()
                .is_some_and(|e| e.message.contains("闭包不能修改外层绑定 c")),
            "D3 规则没守住：{:?}",
            outcomes[0].error
        );
        assert!(
            outcomes[1].error.is_none(),
            "上一条的闭包调用污染了闭包外的赋值：{:?}",
            outcomes[1].error
        );
    }


    // ---- 分区循环（for i, x in E with N parts）：0004:38-42 / 0005:83 / 0031 D7 ----

    /// 切分规则：连续切分、余数归靠前的段（0004:41-42 / 0031 D7.1）。
    #[test]
    fn partition_bounds_puts_remainder_on_the_front() {
        assert_eq!(partition_bounds(7, 3), vec![(0, 3), (3, 2), (5, 2)]);
        assert_eq!(partition_bounds(9, 3), vec![(0, 3), (3, 3), (6, 3)]);
        assert_eq!(partition_bounds(1, 4), vec![(0, 1), (1, 0), (1, 0), (1, 0)]);
        assert_eq!(partition_bounds(0, 3), vec![(0, 0), (0, 0), (0, 0)]);
        assert_eq!(partition_bounds(5, 1), vec![(0, 5)]);
        // 每段长度加起来恰好是 len：每元素恰一次
        let bounds = partition_bounds(23, 7);
        assert_eq!(bounds.iter().map(|(_, size)| size).sum::<usize>(), 23);
    }

    /// 7 个元素切 3 段：i 是**段号**（不是元素下标），x 仍是当前元素。
    #[test]
    fn partition_index_is_the_part_number() {
        let src = "let xs = [10, 20, 30, 40, 50, 60, 70]\nfor i, x in xs with 3 parts { print(\"{i}={x}\") }\n";
        assert_eq!(out(src), "0=10\n0=20\n0=30\n1=40\n1=50\n2=60\n2=70\n");
    }

    /// 0005:85 的原始示例（与 demos/02 同形）：空槽列表做预分配容器，
    /// 以分区序号索引带出结果 → [6, 15, 24]。
    #[test]
    fn partition_official_sum_example() {
        let src = "let arr = [1, 2, 3, 4, 5, 6, 7, 8, 9]\nlet sum = [ , , ]\nfor i, x in arr with 3 parts {\n    sum[i] += x\n}\nprint(sum)\n";
        assert_eq!(out(src), "[6, 15, 24]\n");
    }

    /// N=1 等价于普通循环；N=len 时每段一个元素；N>len 时靠后的段是空段。
    #[test]
    fn partition_boundary_matrix() {
        let xs = "let xs = [1, 2, 3, 4, 5]\n";
        assert_eq!(
            out(&format!("{xs}for i, x in xs with 1 parts {{ print(\"{{i}}={{x}}\") }}")),
            "0=1\n0=2\n0=3\n0=4\n0=5\n"
        );
        assert_eq!(
            out(&format!("{xs}for i, x in xs with 5 parts {{ print(\"{{i}}={{x}}\") }}")),
            "0=1\n1=2\n2=3\n3=4\n4=5\n"
        );
        // N > len：超出元素数的段不执行循环体（不是越界、也不是补空元素）
        assert_eq!(
            out(&format!("{xs}for i, x in xs with 9 parts {{ print(\"{{i}}={{x}}\") }}")),
            "0=1\n1=2\n2=3\n3=4\n4=5\n"
        );
        // 空列表：一次都不执行
        assert_eq!(
            out("let xs = [ ... 0 ]\nfor i, x in xs with 3 parts { print(\"{i}\") }\nprint(\"done\")"),
            "done\n"
        );
    }

    /// 区间迭代同规则：x 是元素值、i 是段号。
    #[test]
    fn partition_range_uses_part_numbers_too() {
        assert_eq!(
            out("for i, x in 0..7 with 3 parts { print(\"{i}={x}\") }"),
            "0=0\n0=1\n0=2\n1=3\n1=4\n2=5\n2=6\n"
        );
    }

    /// N ≥ 1：运行期兜底（动态算出的 0 / 负数绝不静默退化成整循环）。
    #[test]
    fn partition_count_must_be_positive() {
        let error = run("let xs = [1, 2]\nfor i, x in xs with 0 parts { print(\"{i}\") }\n").unwrap_err();
        assert!(error.message.contains("分区数必须 ≥ 1"), "{}", error.message);
        let error = run("let n = -2\nlet xs = [1, 2]\nfor i, x in xs with n parts { print(\"{i}\") }\n").unwrap_err();
        assert!(error.message.contains("分区数必须 ≥ 1"), "{}", error.message);
    }

    /// 控制流限制（0031 D7.2）：分区体内 break / return / 嵌套分区都拒绝。
    #[test]
    fn partition_body_rejects_break_return_question_and_nesting() {
        let error = run("let xs = [1, 2]\nfor i, x in xs with 2 parts { break }\n").unwrap_err();
        assert!(error.message.contains("不能使用 break"), "{}", error.message);

        let error = run("fn f(xs: List<Integer>) -> Integer {\n    for i, x in xs with 2 parts { return x }\n    0\n}\nprint(f([1, 2]))\n").unwrap_err();
        assert!(error.message.contains("不能使用 return"), "{}", error.message);

        let error = run("let xs = [1, 2]\nfor i, x in xs with 2 parts {\n    for j, y in xs with 2 parts { print(\"{j}\") }\n}\n").unwrap_err();
        assert!(error.message.contains("分区循环不能嵌套"), "{}", error.message);
    }


    /// 空槽列表 [ , , ] 的值是元素类型的零值（0004:46 / SYN-19），不是 null：
    /// 0005:85 的 sum[i] += x 依赖这一点。
    #[test]
    fn hole_slots_are_element_type_zero_values() {
        assert_eq!(out("let a = [ 1, , 3 ]\nprint(a)\n"), "[1, 0, 3]\n");
        assert_eq!(out("let a = [ 1.5, , ]\nprint(a)\n"), "[1.5, 0.0, 0.0]\n");
        assert_eq!(out("let a = [ true, , ]\nprint(a)\n"), "[true, false, false]\n");
        assert_eq!(out("let a = [ \"x\", , ]\nprint(a)\n"), "[x, , ]\n");
        // 看不出来元素类型时按 Integer 的零值（与 [ ... n ] 同一条兜底）
        assert_eq!(out("let a = [ , , ]\nprint(a)\n"), "[0, 0, 0]\n");
    }

    /// 分区循环写在函数里、N 来自参数（动态值）时同样成立。
    #[test]
    fn partition_inside_function_with_dynamic_count() {
        let src = "fn sums(xs: List<Integer>, n: Integer) -> List<Integer> {\n    var out = [ ... n ]\n    for i, x in xs with n parts {\n        out[i] += x\n    }\n    out\n}\nprint(sums([1, 2, 3, 4, 5, 6, 7], 3))\n";
        assert_eq!(out(src), "[6, 9, 13]\n");
    }

    // ---- 元组（0004「元组」）：第一阶段只有解释器实现 ----

    /// 构造 + 打印：`(1, 2)` 与 List 的 `[1, 2]` 必须看起来不一样。
    #[test]
    fn tuple_construction_and_display() {
        assert_eq!(out("let t = (1, 2)\nprint(t)\n"), "(1, 2)\n");
        assert_eq!(out("print((\"a\", true, 1.5))\n"), "(a, true, 1.5)\n");
        assert_eq!(out("print([1, 2])\n"), "[1, 2]\n");
    }

    /// 整数下标读第 N 个元素；异构元组的每个位置保留自己的类型。
    #[test]
    fn tuple_index_reads_by_position() {
        assert_eq!(out("let t = (1, 2)\nprint(t[0])\nprint(t[1])\n"), "1\n2\n");
        let src = "let t = (\"x\", 2, true)\nprint(t[0])\nprint(t[1] + 1)\nprint(t[2])\n";
        assert_eq!(out(src), "x\n3\ntrue\n");
    }

    /// 越界（含负下标）是**运行时错误**，绝不返回 null。
    #[test]
    fn tuple_index_out_of_range_is_an_error() {
        let error = run("let t = (1, 2)\nprint(t[5])\n").unwrap_err();
        assert_eq!(error.line, 2);
        assert!(error.message.contains("元组下标越界: 5"), "{}", error.message);
        assert!(error.message.contains("元组长度 2"), "{}", error.message);
        let error = run("let t = (1, 2)\nprint(t[-1])\n").unwrap_err();
        assert!(error.message.contains("元组下标越界: -1"), "{}", error.message);
        // 非整数下标同样是明确错误
        let error = run("let t = (1, 2)\nprint(t[\"a\"])\n").unwrap_err();
        assert!(error.message.contains("元组下标必须是整数"), "{}", error.message);
    }

    /// `t.length` 与 List / Map 同口径：元素个数。
    #[test]
    fn tuple_length_matches_list_semantics() {
        assert_eq!(out("let t = (1, 2, 3)\nprint(t.length)\n"), "3\n");
        // 注意：`()` 与 `(1,)` 都不是元组（前者是空分组、后者按尾随逗号读到 `1`），
        // 因此长度的下限在这里没有用例——单元素元组的写法第一阶段还没定义。
    }

    /// 相等逐元素比较（与 List 同口径）；跨类型不等而不是报错。
    #[test]
    fn tuple_equality_is_elementwise() {
        assert_eq!(out("print((1, 2) == (1, 2))\n"), "true\n");
        assert_eq!(out("print((1, 2) == (1, 3))\n"), "false\n");
        assert_eq!(out("print((1, 2) != (1, 2))\n"), "false\n");
        assert_eq!(out("print((1, 2) == [1, 2])\n"), "false\n");
        // 嵌套元组也逐层比较
        assert_eq!(out("print((1, (2, 3)) == (1, (2, 3)))\n"), "true\n");
    }

    /// `var (a, b) = …`：两个名字都进当前作用域，且都可重新赋值。
    #[test]
    fn destructuring_var_binds_both_names() {
        assert_eq!(out("var (a, b) = (1, 2)\nprint(a)\nprint(b)\n"), "1\n2\n");
        assert_eq!(out("var (a, b) = (1, 2)\nb = 7\nprint(a + b)\n"), "8\n");
        // 右值来自函数调用时长度只有运行期才知道：同样成立
        assert_eq!(
            out("fn pair() {\n    (3, 4)\n}\nvar (a, b) = pair()\nprint(a * b)\n"),
            "12\n"
        );
    }

    /// `let (x, y) = …`：解构出来的名字与普通 let 一样不可变。
    #[test]
    fn destructuring_let_bindings_are_immutable() {
        assert_eq!(out("let (x, y) = (1, 2)\nprint(x + y)\n"), "3\n");
        let error = run("let (x, y) = (1, 2)\nx = 3\n").unwrap_err();
        assert_eq!(error.message, "x 是不可变绑定");
    }

    /// 元素个数不匹配是**编译期**错误（run 在求值前就拦下来），文案指出期望与实给。
    #[test]
    fn destructuring_count_mismatch_is_a_compile_time_error() {
        let error = run("var (a, b) = (1, 2, 3)\n").unwrap_err();
        assert_eq!(error.line, 1);
        assert!(
            error.message.contains("元组解构的元素个数不匹配：模式期望 2 个，右值给出 3 个"),
            "{}",
            error.message
        );
        // 少给也一样
        let error = run("var (a, b, c) = (1, 2)\n").unwrap_err();
        assert!(error.message.contains("模式期望 3 个，右值给出 2 个"), "{}", error.message);
        // 右值根本不是元组：运行期明确错误（静态看不出来，不猜）
        let error = run("var (a, b) = 5\n").unwrap_err();
        assert!(error.message.contains("右值必须是元组"), "{}", error.message);
    }

    /// 元组不可变：`t[0] = 9` 是明确错误，文案说清是「元组不可变」而不是「不是列表」。
    #[test]
    fn tuple_elements_are_immutable() {
        let error = run("let t = (1, 2)\nt[0] = 9\n").unwrap_err();
        assert_eq!(error.line, 2);
        assert!(error.message.contains("元组不可变"), "{}", error.message);
        assert!(error.message.contains("t[0]"), "{}", error.message);
        // 复合赋值同样拒绝
        let error = run("var t = (1, 2)\nt[0] += 9\n").unwrap_err();
        assert!(error.message.contains("元组不可变"), "{}", error.message);
    }

    /// 嵌套解构：第一阶段**做了**，逐层拆开（见 0004「元组」）。
    #[test]
    fn nested_destructuring_unpacks_each_level() {
        let src = "var (a, (b, c)) = (1, (2, 3))\nprint(a)\nprint(b)\nprint(c)\n";
        assert_eq!(out(src), "1\n2\n3\n");
        // 内层个数不匹配同样在编译期拦下
        let error = run("var (a, (b, c)) = (1, (2, 3, 4))\n").unwrap_err();
        assert!(error.message.contains("元素个数不匹配"), "{}", error.message);
    }

    /// 类型标注：第一阶段**不做**，但必须明确报错（不是静默丢掉标注）。
    #[test]
    fn destructuring_type_annotation_is_rejected_explicitly() {
        let parsed = parse("let (a, b): (Integer, Integer) = (1, 2)\n");
        let message = parsed
            .diags
            .iter()
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(message.contains("元组解构的显式类型标注尚未支持"), "{message}");
        // run 会把解析诊断报成语法错误，而不是跑出一个「看起来成功」的结果
        let error = run("let (a, b): (Integer, Integer) = (1, 2)\n").unwrap_err();
        assert!(error.message.contains("语法错误"), "{}", error.message);
        assert!(error.message.contains("尚未支持"), "{}", error.message);
    }

    /// 元组作为返回值现在有类型可写：`fn pair() -> (Integer, Integer)` 能解析、能跑。
    ///
    /// 类型标注的**解析与检查**在 check 层（`let t: (A, B) = …` 的逐元素比较）；
    /// build 侧仍然不支持元组值（`ir_to_c 尚未支持值：Tuple`），那是独立的一步。
    #[test]
    fn tuple_return_annotation_parses_and_runs() {
        let parsed = parse("fn pair() -> (Integer, Integer) {
    (1, 2)
}
");
        let message = parsed
            .diags
            .iter()
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!message.contains("元组类型 (A, B) 尚未支持"), "{message}");
        assert_eq!(
            out("fn pair() -> (Integer, Integer) {
    (1, 2)
}
print(pair()[0])
"),
            "1\n"
        );
    }

    /// 元组可以装进 List、可以作为函数体尾值（无标注时两侧都不需要类型名）。
    #[test]
    fn tuple_is_a_first_class_value_where_no_annotation_is_needed() {
        assert_eq!(out("let ps = [(1, 2), (3, 4)]\nprint(ps[1][0])\n"), "3\n");
        assert_eq!(
            out("fn pair() {\n    (7, 8)\n}\nlet t = pair()\nprint(t[0] + t[1])\n"),
            "15\n"
        );
        // 解构函数的返回值
        assert_eq!(
            out("fn pair() {\n    (7, 8)\n}\nvar (a, b) = pair()\nprint(a)\nprint(b)\n"),
            "7\n8\n"
        );
    }

    /// continue 合法：只放弃当前元素，其它元素照常处理。
    #[test]
    fn partition_body_allows_continue() {
        let src = "let xs = [1, 2, 3, 4]\nfor i, x in xs with 2 parts {\n    continue when x % 2 == 0\n    print(\"{i}:{x}\")\n}\n";
        assert_eq!(out(src), "0:1\n1:3\n");
    }


    /// `else if` 多路分支：**分支归属**必须正确，不能全走第一支。
    ///
    /// 这里连四层：`if a { 1 } else if b { 2 } else if c { 3 } else { 4 }`。
    /// 以前 `else if` 根本解析不出来（`if` 是语句不是表达式），四层只可能是四个独立 if
    /// 全走第一支；现在第三子是 If 节点，归属由每一层自己的条件决定。
    #[test]
    fn else_if_chain_picks_the_right_branch() {
        let src = "fn pick(a: Integer, b: Integer, c: Integer, d: Integer) -> Integer {
    if a == 1 { 10 } else if b == 1 { 20 } else if c == 1 { 30 } else { 40 }
}
print(pick(1, 0, 0, 0))
print(pick(0, 1, 0, 0))
print(pick(0, 0, 1, 0))
print(pick(0, 0, 0, 1))
print(pick(0, 0, 0, 0))
";
        assert_eq!(out(src), "10\n20\n30\n40\n40\n");
    }

    /// `else if` 与「`else` 里嵌 `if`」两种写法等价——正是这两种写法曾经一个能跑一个不能。
    #[test]
    fn else_if_matches_the_nested_form() {
        let via_else_if = "fn kind(n: Integer) -> Text {
    if n < 0 { \"neg\" } else if n == 0 { \"zero\" } else { \"pos\" }
}
print(kind(-1))
print(kind(0))
print(kind(1))
";
        let via_nested = "fn kind(n: Integer) -> Text {
    if n < 0 { \"neg\" } else {
        if n == 0 { \"zero\" } else { \"pos\" }
    }
}
print(kind(-1))
print(kind(0))
print(kind(1))
";
        assert_eq!(out(via_else_if), "neg\nzero\npos\n");
        assert_eq!(out(via_else_if), out(via_nested));
    }

    // ---- 函数当值（`let f = add`，见 task-82）----

    /// 基本形态：函数当值之后按名字调用，与直接调用同一结果。
    #[test]
    fn function_name_is_a_first_class_value() {
        assert_eq!(
            out("fn add(a: Integer, b: Integer) -> Integer => a + b\nlet f = add\nprint(f(1, 2))\n"),
            "3\n"
        );
    }

    /// 别名是值拷贝：`f` 换了函数，`g` 仍是赋值那一刻的那一个。
    #[test]
    fn function_value_alias_keeps_its_own_target() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nfn sub(a: Integer, b: Integer) -> Integer => a - b\nvar f = add\nlet g = f\nf = sub\nprint(g(5, 2))\nprint(f(5, 2))\n";
        assert_eq!(out(src), "7\n3\n");
    }

    /// 函数体里取用函数值、以及 Text 形参 / 返回值都照常工作。
    #[test]
    fn function_values_work_inside_functions_and_with_text() {
        assert_eq!(
            out("fn add(a: Integer, b: Integer) -> Integer => a + b\nfn useIt(x: Integer) -> Integer {\n    let f = add\n    f(x, x)\n}\nprint(useIt(21))\n"),
            "42\n"
        );
        assert_eq!(
            out("fn greet(name: Text) -> Text => name\nlet f = greet\nlet g = f\nprint(g(\"ada\"))\n"),
            "ada\n"
        );
    }

    /// 负向：元数不符的报错用源码里的函数名。
    #[test]
    fn function_value_arity_error_names_the_function() {
        let error = run("fn add(a: Integer, b: Integer) -> Integer => a + b\nlet f = add\nf(1)\n")
            .expect_err("元数不符必须报错");
        // 文案来自 `check::align_message`（三处共用一份），不再是各写一句。
        assert!(error.message.contains("add 实参过少"), "{}", error.message);
        assert!(error.message.contains("至少需要 2 个"), "{}", error.message);
    }

    /// 负向：重载 / 入口 main / 作实参三种「当值」都在求值期明确拒绝。
    #[test]
    fn function_values_reject_what_the_language_cannot_represent() {
        let overloaded = run("fn g(a: Integer) -> Integer => a\nfn g(a: Text) -> Text => a\nlet f = g\n")
            .expect_err("重载函数当值必须报错");
        assert!(overloaded.message.contains("多个重载"), "{}", overloaded.message);
        let entry = run("fn main() -> Integer => 0\nlet f = main\n").expect_err("入口 main 不能当值");
        assert!(entry.message.contains("入口函数 main"), "{}", entry.message);
        let argument = run("fn inc(x: Integer) -> Integer => x + 1\nlet xs = [1]\nprint(xs.map(inc))\n")
            .expect_err("函数值作实参必须报错");
        assert!(argument.message.contains("不能作实参"), "{}", argument.message);
    }

    /// 回归（task-140）：解释器**永远不 panic**，即使解析器给出形状不对的 `Index`。
    ///
    /// 缺陷原形（修复前）：
    ///
    /// ```text
    /// thread 'henosis-eval' panicked at eval.rs:2395:53:
    /// index out of bounds: the len is 1 but the index is 1
    /// ```
    ///
    /// 解析器在「下标表达式解析不出来」时仍会造 `Index`，只是没有第二个子节点；
    /// `children[1]` 于是越界，解释器线程整个死掉。这里从**树形**直接复现那种形状——
    /// 不依赖解析器还能不能被诱导出它（那条路已经修了），防线要独立成立。
    #[test]
    fn index_with_malformed_shape_reports_instead_of_panicking() {
        // 用字面量取下标：不依赖任何变量绑定，`eval` 直接算得出来。
        let src = "print([1, 2][0])\n";
        let parsed = parse(src);
        assert!(parsed.diags.is_empty(), "{:?}", parsed.diags);
        // 找到那个正常的 Index 节点，然后把索引子节点摘掉——模拟解析失败时的树形。
        fn find_index(node: &Node) -> Option<&Node> {
            if node.kind == NodeKind::Index {
                return Some(node);
            }
            node.children.iter().find_map(find_index)
        }
        let index = find_index(&parsed.root).expect("没找到 Index 节点").clone();
        let mut broken = index.clone();
        broken.children.truncate(1);
        assert_eq!(broken.children.len(), 1, "构造失败：Index 应当只剩接收者");

        // 直接对一个「只有接收者」的 Index 求值：必须得到**错误**，而不是 panic。
        // 这条同时钉住空形状与文案（旧代码在这里 `children[1]` 越界，整个线程死掉）。
        let mut interp = Interp::new(src, &parsed);
        interp.prepare(&parsed.root);
        let error = interp
            .eval(&broken)
            .expect_err("形状不完整的 Index 必须报错，不能求值成功");
        assert!(
            error.message.contains("下标缺少索引"),
            "措辞应当指明缺的是索引，实际：{}",
            error.message
        );

        // 反向：原来的正常 Index 仍然算得出值（防线没有把正常路径一起拦掉）。
        let value = interp.eval(&index).expect("正常下标应当照常求值");
        assert_eq!(format!("{value}"), "1");
    }

    // ---- `|>` 管道（ADR 0041）：求值顺序、一次求值、闭包、可空/Result ----

    #[test]
    fn pipe_evaluates_left_to_right_and_once() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nfn twice(x: Integer) -> Integer {\n    print(\"twice\")\n    x * 2\n}\nfn arg() -> Integer {\n    print(\"arg\")\n    10\n}\nprint(5 |> twice |> add(arg()))\n";
        assert_eq!(out(src), "twice\narg\n20\n");
        let src = "fn id(x: Integer) -> Integer {\n    print(\"id\")\n    x\n}\nfn lhs() -> Integer {\n    print(\"lhs\")\n    5\n}\nprint(lhs() |> id)\n";
        assert_eq!(out(src), "lhs\nid\n5\n");
    }

    #[test]
    fn pipe_nested_rhs_argument_evaluates_after_left() {
        let src = "fn g(y: Integer) -> Integer {\n    print(\"g\")\n    y + 1\n}\nfn f(x: Integer, y: Integer) -> Integer => x + y\nfn lhs() -> Integer {\n    print(\"lhs\")\n    5\n}\nprint(lhs() |> f(3 |> g))\n";
        assert_eq!(out(src), "lhs\ng\n9\n");
    }

    #[test]
    fn pipe_works_with_closure_bindings_and_user_methods() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nlet g = add\nprint(5 |> g(2))\n";
        assert_eq!(out(src), "7\n");
        let src = "fn twice(x: Integer) -> Integer => x * 2\nlet g = twice\nprint(5 |> g)\n";
        assert_eq!(out(src), "10\n");
        let src = "class Box(let v: Integer) {\n    fn add(k: Integer) -> Integer => v + k\n}\nlet b = Box(v: 5)\nprint(b |> Box.add(2))\n";
        assert_eq!(out(src), "7\n");
    }

    #[test]
    fn pipe_question_before_step_is_rejected_in_frontend() {
        // C / LLVM 目前只支持语句级 `?`；前端明确拒绝管道 LHS 的 `?`，
        // 不让它走到 codegen 才失败（ADR 0041 §5.2 已修订）。
        let src = "fn get(flag: Boolean) -> Integer? {\n    if flag then 7 else null\n}\nfn bump(x: Integer) -> Integer => x + 1\nfn go(flag: Boolean) -> Integer? {\n    let x = get(flag)? |> bump\n    x\n}\nprint(go(true))\n";
        let error = run(src).expect_err("LHS ? 必须在前端拒绝");
        assert!(error.message.contains("左侧"), "{}", error.message);
    }

    #[test]
    fn pipe_parenthesised_question_propagates_result() {
        let src = "fn maybe(flag: Boolean) -> Result<Integer, Text> {\n    if flag then Ok(7) else Err(\"no\")\n}\nfn bump(x: Integer) -> Result<Integer, Text> => Ok(x + 1)\nfn go(flag: Boolean) -> Result<Integer, Text> {\n    let r = maybe(flag)?\n    let v = (r |> bump)?\n    Ok(v)\n}\nprint(go(true))\nprint(go(false))\n";
        assert_eq!(out(src), "Ok(8)\nErr(no)\n");
    }

    #[test]
    fn pipe_receiver_is_evaluated_before_explicit_arguments() {
        let src = "var xs = [1, 2]\nfn arg() -> Integer {\n    xs = [3, 4]\n    0\n}\nprint(xs |> List.get(arg()))\nprint(xs.get(arg()))\n";
        assert_eq!(out(src), "1\n3\n");
    }

    #[test]
    fn pipe_macro_template_instances_use_full_program_context() {
        let src = "macro distinctit(e) {\n    e |> List.distinct\n}\nprint($$distinctit([1, 2, 2])$$)\n";
        assert_eq!(out(src), "[1, 2]\n");
        let src = "class Box(let v: Integer) {\n    fn add(k: Integer) -> Integer => v + k\n}\nmacro boxadd(e) {\n    e |> Box.add(2)\n}\nprint($$boxadd(Box(v: 5))$$)\n";
        assert_eq!(out(src), "7\n");
    }

    #[test]
    fn pipe_null_coalescing_after_parenthesised_pipe() {
        let src = "let xs: List<Integer> = [1, 2]\nprint((xs |> List.get(9)) ?? 0)\nprint((xs |> List.get(0)) ?? 0)\n";
        assert_eq!(out(src), "0\n1\n");
    }

    #[test]
    fn pipe_lambda_argument_can_itself_pipe() {
        let src = "fn twice(x: Integer) -> Integer => x * 2\nprint([1, 2, 3] |> List.map(v => v |> twice))\n";
        assert_eq!(out(src), "[2, 4, 6]\n");
    }

    #[test]
    fn pipe_produced_by_a_macro_expansion_is_sugared_too() {
        let src = "fn add(a: Integer, b: Integer) -> Integer => a + b\nmacro plus3(e) {\n    e |> add(3)\n}\nprint($$plus3(4)$$)\n";
        assert_eq!(out(src), "7\n");
    }
}
