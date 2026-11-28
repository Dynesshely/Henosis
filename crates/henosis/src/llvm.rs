//! LLVM IR 后端：直接生成 .ll 文本（见 docs/decisions/0019-llvm-backend.md）。
//!
//! 设计：每个变量一个 alloca，读写走 load/store，因此不需要手写 phi。
//! 运行时复用 C 后端的 cbackend_runtime.c，保证打印语义逐字节一致。

use crate::check::CallTyper;
use crate::overload::Overloads;
use crate::parser::{Node, NodeKind};
use std::collections::HashMap;
use std::collections::HashSet;
use std::fmt::Write as _;

const LLVM_TYPES_PRELUDE: &str = r#"
%hi_result = type { i32, i64, i8*, i8* }
; 第 4 个槽 obj：Ok(记录) 指向堆上记录实例，Err(JsonError) 指向 hi_json_error。
; 两种用途由静态类型区分，运行时不需要额外标签。
%hi_fresult = type { i32, double, i8* }
%hi_opt_int = type { i32, i64 }
"#;

pub struct Llvm<'a> {
    src: &'a str,
    tokens: &'a [crate::lexer::Token],
    /// 顶层函数的声明表：重载时定义与调用点都用 mangling 后的名字
    overloads: Overloads,
    /// 实参静态类型推导（与 check 同一套规则）
    typer: CallTyper,
    buf: String,
    /// 变量名 → 栈槽（%slot.N，类型为 i64）
    slots: HashMap<String, String>,
    /// 字符串常量池
    strings: Vec<(String, String)>,
    /// 字符串变量名集合
    str_vars: HashSet<String>,
    /// 浮点变量名集合
    float_vars: HashSet<String>,
    /// 布尔变量名集合。
    ///
    /// 布尔在 IR 里的宽度固定是 **i32**（运行时 `hi_print_bool(i32)`），而
    /// 「写」侧（emit_decl 按表达式类型建槽）与「读」侧（emit_expr 的 Name
    /// 分支按集合选宽度）必须查**同一份登记**：只在一侧兜底的后果是同一个槽
    /// 「写 4 字节、读 8 字节」。opaque pointer 下 clang 不校验 pointee，于是
    /// 能编译，而 -O2 的常量折叠会把错误藏起来（见 0034 §6.1 第四例）。
    bool_vars: HashSet<String>,
    /// 变量名 → 它**当前装的**是不是布尔语义（true = 布尔，false = 整数）。
    ///
    /// 与 `bool_vars` 是两件事：`bool_vars` 管**槽的宽度**（声明时定死，3754d41），
    /// 这里管**值怎么说**（随赋值变）。解释器的变量是动态类型——
    /// `var c = false` 之后 `c = 5`，`print(c)` 就该是 `5`——而槽的宽度不能跟着换
    /// （换槽等于换变量：分支没走到的那一侧、循环上一轮写过的路径都会读到旧槽）。
    /// 所以宽度按声明、语义按赋值，打印器在两者都查得到的地方选：
    /// 槽是 i64 但语义是布尔时，先 trunc 成 i32 再走 `hi_print_bool`。
    ///
    /// C 后端（`15b870e`）用的是同一套办法：Boolean 与 Integer 在 C 里都是整数表示，
    /// 只有打印分派要按「此刻装的是什么」选 `hi_print_bool` / `hi_print_int`。
    value_kinds: HashMap<String, bool>,
    counter: usize,
    indent: usize,
    fns: HashSet<String>,
    variants: Vec<String>,
    union_types: HashSet<String>,
    fn_ret: HashMap<String, String>,
    fn_params: HashMap<String, Vec<String>>,
    records: HashMap<String, Vec<(String, String)>>,
    record_vars: HashMap<String, String>,
    /// 变量名 → 元素记录名（List<Record>，IR 里是 %hi_rlist）
    record_lists: HashMap<String, String>,
    /// 函数名 → 返回的记录列表的元素记录名
    fn_rlist_returns: HashMap<String, String>,
    lists: HashSet<String>,
    /// 变量名 → 是字符串列表
    str_lists: HashSet<String>,
    /// 变量名 → 是字符串键映射
    maps: HashSet<String>,
    /// 变量名 → Map 的 V（LLVM 值类型）；键固定 i8*（见 map.md 的键限制）
    map_values: HashMap<String, String>,
    /// 变量名 → MapEntry 列表（%hi_entries，见 map.md）
    entry_lists: HashSet<String>,
    /// 变量名 → MapEntry 列表的 V
    entry_values: HashMap<String, String>,
    /// 变量名 → 值槽列表（%hi_vlist）的元素类型（double / i32）
    vlists: HashMap<String, String>,
    /// 函数名 → 返回的 Map 的 V
    fn_map_values: HashMap<String, String>,
    /// 值打印器：V → 生成的函数名（每个 V 一份）
    val_printers: HashMap<String, String>,
    /// 已生成的值打印器定义
    val_printer_defs: Vec<String>,
    /// 变量名 → 是共享单元（%hi_cell*）
    cells: HashSet<String>,
    /// 变量名 → 是 DateTime 值（%hi_datetime）
    datetime_vars: HashSet<String>,
    /// 变量名 → 是 Duration 值（%hi_duration）
    duration_vars: HashSet<String>,
    /// 变量名 → 是 Result<DateTime, TimeError>
    dt_result_vars: HashSet<String>,
    arrays: Vec<(String, Vec<String>)>,
    /// 当前函数的返回类型
    ret_ty: String,
    /// 类名 → [(字段名, LLVM 类型)]
    classes: HashMap<String, Vec<(String, String)>>,
    /// 类名 → [(方法名, 节点)]
    class_methods: HashMap<String, Vec<(String, Node)>>,
    /// 变量名 → 类名
    class_vars: HashMap<String, String>,
    /// (类名, 方法名) → LLVM 返回类型
    method_returns: HashMap<(String, String), String>,
    /// (类名, 方法名) → [LLVM 形参类型]
    method_params: HashMap<(String, String), Vec<String>>,
    /// 接口名 → [(方法名, 节点)]
    interfaces: HashMap<String, Vec<(String, Node)>>,
    /// 类名 → 实现的接口
    class_implements: HashMap<String, Vec<String>>,
    /// lambda：绑定名 → 全局函数名
    lambdas: HashMap<String, String>,
    /// 已生成的 lambda 函数定义
    lambda_defs: Vec<String>,
    /// 记录名 → extend 加上的方法
    extend_methods: HashMap<String, Vec<(String, Node)>>,
    /// 是否用到原生正则 / JSON 模块（决定是否声明 native 适配层符号）
    used_native: bool,
    /// 变量名 → 是已编译的正则句柄（%hi_regex*）
    regex_vars: HashSet<String>,
    /// 变量名 → 是 JSON 值句柄（%hi_json*）
    json_vars: HashSet<String>,
    /// 变量名 → 是 Result<regex, String>
    regex_result_vars: HashSet<String>,
    /// 变量名 → 是 Result<JSON 值, String>
    json_result_vars: HashSet<String>,
    /// 变量名 → 是 Result<String, JsonError>（Json.serialize 的产物）
    json_str_result_vars: HashSet<String>,
    /// 变量名 → 是 JSON 错误对象（switch 的 Err(e) 绑定）
    json_error_vars: HashSet<String>,
    /// 变量名 → Result 的记录载荷（Ok 侧记录名）
    record_result_vars: HashMap<String, String>,
    /// 记录载荷的 Result 变量里，Err 侧是不是 JsonError
    record_result_errors: HashSet<String>,
    /// 标量载荷的 Result 变量（let r = Integer.parse(...) 这类）
    plain_result_vars: HashSet<String>,
    /// 记录名 → 每个字段是否可空（Json.parse 的目标记录用）
    record_nullable: HashMap<String, Vec<bool>>,
    /// 记录名 → 每个字段的声明类型文本（Json.parse 只接受标量字段）
    record_field_types: HashMap<String, Vec<String>>,
    /// 当前函数入口块里待发射的 alloca（循环内的临时量必须放这里，否则每轮涨栈）
    entry_allocas: Vec<String>,
    /// 本函数已经用掉的本地槽名：同名变量在不同作用域重新声明时不能再撞名，
    /// 否则 .ll 会报 "multiple definition of local value named 'i.slot'"。
    slot_names: HashSet<String>,
    /// 顶层 let/var 提升出的 internal global：变量名 → 全局符号（如 @g_primes.slot）。
    globals: HashMap<String, String>,
    /// 全局符号定义（源序）：(符号, LLVM 类型)。
    global_defs: Vec<(String, String)>,
    /// comptime 块的静态缓存：(符号, LLVM 类型)，排在 global_defs 之后输出。
    comptime_globals: Vec<(String, String)>,
    /// comptime 块的序号：每个块一组唯一的全局符号
    comptime_seq: usize,
    /// 具名宏定义：名字 → 宏节点（生成期展开，见 0027）
    macro_defs: HashMap<String, Node>,
    /// 宏展开序号：每次展开给宏体局部名一个唯一后缀
    macro_seq: usize,
    /// 宏展开层数（自递归宏的上限，与解释器一致）
    expand_depth: u32,
    /// 正在生成 comptime 块：此时展开出的 IO 调用也要拒绝
    in_comptime: bool,
    /// 全局变量的类型登记：进入函数体清空变量表之后按它重建。
    global_regs: Vec<GlobalReg>,
    /// 被函数体引用到的顶层变量名：只有这些需要提升成全局。
    exported: HashSet<String>,
    /// 顶层 `let` / `var` 声明的名字：提升成全局的候选集（循环绑定不在其中）。
    declared_top_level: HashSet<String>,
    /// 循环的跳转目标：break / continue 各一层。
    break_labels: Vec<String>,
    continue_labels: Vec<String>,
    /// 当前块已经以 br / ret 结束：下一条指令前要补一个死块标签。
    terminated: bool,
    /// 上一行刚写过标签：再写标签会造出一个空块（IR 不允许），要先补 br。
    last_was_label: bool,
}

/// 全局变量在变量类型表里的登记种类（进入函数体后按它重建）。
///
/// 生成函数体时变量表会被清空，而全局变量在函数里同样要能查到类型，
/// 否则 primes[i] / xs.length 这类引用会落成错误的 LLVM 类型。
struct GlobalReg {
    name: String,
    tag: &'static str,
    value: Option<String>,
}

/// 待生成「接收者方法」时的目标：目标类型决定产物符号的形状。
///
/// - `Extend`：extend 加在**记录**上的方法 → `hi_ext_Record_m`
/// - `Class`：类自己的方法 / extend 加在类上的方法 / 接口默认方法 → `hi_cls_Class_m`
enum MethodOwner {
    Extend(String),
    Class(String),
}

pub fn compile(src: &str) -> Result<String, String> {
    let mut parsed = crate::parser::parse(src);
    if let Some(diag) = parsed.diags.first() {
        return Err(format!("语法错误: {}", diag.message));
    }
    // 与 C 后端同一套标识符编码（见 names.rs），产物符号才对得上。
    crate::names::encode_tree(&mut parsed.root)?;
    // 不透明区间在生成时会被静默丢掉——拒绝生成，而不是产出少了一段的程序
    if let Some((line, text)) = crate::parser::first_opaque(src, &parsed) {
        return Err(format!(
            "第 {line} 行是不支持的语法（{}），生成的产物会少一段，因此拒绝生成",
            text.trim()
        ));
    }
    if let Some(error) = crate::check::partition_errors(&parsed.root).first() {
        let byte = parsed.tokens.get(error.start).map(|t| t.start).unwrap_or(0);
        let line = src[..byte.min(src.len())].matches('\n').count() + 1;
        return Err(format!("第 {line} 行：{}", error.message));
    }
    // 元组解构的编译期规则（0004「元组」）：元组本身在两后端都没有实现，
    // 但「个数不匹配」是更靠前的错误，先报它，用户才能一次改到位。
    if let Some(error) = crate::check::tuple_errors(&parsed.root).first() {
        let byte = parsed.tokens.get(error.start).map(|t| t.start).unwrap_or(0);
        let line = src[..byte.min(src.len())].matches('\n').count() + 1;
        return Err(format!("第 {line} 行：{}", error.message));
    }
    let mut backend = Llvm {
        src,
        tokens: &parsed.tokens,
        overloads: Overloads::from_root(&parsed.root),
        typer: CallTyper::new(&parsed.root),
        buf: String::new(),
        slots: HashMap::new(),
        strings: Vec::new(),
        str_vars: HashSet::new(),
        float_vars: HashSet::new(),
        bool_vars: HashSet::new(),
        value_kinds: HashMap::new(),
        counter: 0,
        indent: 0,
        fns: HashSet::new(),
        variants: Vec::new(),
        union_types: HashSet::new(),
        fn_ret: HashMap::new(),
        fn_params: HashMap::new(),
        records: HashMap::new(),
        record_vars: HashMap::new(),
        record_lists: HashMap::new(),
        fn_rlist_returns: HashMap::new(),
        lists: HashSet::new(),
        str_lists: HashSet::new(),
        maps: HashSet::new(),
        map_values: HashMap::new(),
        entry_lists: HashSet::new(),
        entry_values: HashMap::new(),
        vlists: HashMap::new(),
        fn_map_values: HashMap::new(),
        val_printers: HashMap::new(),
        val_printer_defs: Vec::new(),
        cells: HashSet::new(),
        datetime_vars: HashSet::new(),
        duration_vars: HashSet::new(),
        dt_result_vars: HashSet::new(),
        arrays: Vec::new(),
        ret_ty: "void".to_string(),
        classes: HashMap::new(),
        class_methods: HashMap::new(),
        class_vars: HashMap::new(),
        method_returns: HashMap::new(),
        method_params: HashMap::new(),
        interfaces: HashMap::new(),
        class_implements: HashMap::new(),
        lambdas: HashMap::new(),
        lambda_defs: Vec::new(),
        extend_methods: HashMap::new(),
        used_native: false,
        regex_vars: HashSet::new(),
        json_vars: HashSet::new(),
        regex_result_vars: HashSet::new(),
        json_result_vars: HashSet::new(),
        json_str_result_vars: HashSet::new(),
        json_error_vars: HashSet::new(),
        record_result_vars: HashMap::new(),
        record_result_errors: HashSet::new(),
        plain_result_vars: HashSet::new(),
        record_nullable: HashMap::new(),
        record_field_types: HashMap::new(),
        entry_allocas: Vec::new(),
        slot_names: HashSet::new(),
        globals: HashMap::new(),
        global_defs: Vec::new(),
        comptime_globals: Vec::new(),
        comptime_seq: 0,
        macro_defs: HashMap::new(),
        macro_seq: 0,
        expand_depth: 0,
        in_comptime: false,
        global_regs: Vec::new(),
        exported: HashSet::new(),
        declared_top_level: HashSet::new(),
        break_labels: Vec::new(),
        continue_labels: Vec::new(),
        terminated: false,
        last_was_label: false,
    };
    backend.emit_program(&parsed.root)?;
    Ok(backend.finish())
}

/// 分区循环的元素来源（LLVM 后端 P1：整数列表与区间，见 0031 D7.1）。
enum PartitionElement {
    Range { from: String },
    IntList { items: String },
}

impl<'a> Llvm<'a> {
    fn text(&self, index: usize) -> &'a str {
        match self.tokens.get(index) {
            Some(token) => &self.src[token.start.min(self.src.len())..token.end.min(self.src.len())],
            None => "",
        }
    }

    fn fresh(&mut self) -> String {
        self.counter += 1;
        format!("%t{}", self.counter)
    }

    /// token 下标 → 源码行号（运行时错误必须与解释器 stderr 完全一致）。
    fn token_line(&self, start: usize) -> usize {
        let byte = self
            .tokens
            .get(start)
            .map(|token| token.start)
            .unwrap_or(0)
            .min(self.src.len());
        self.src[..byte].bytes().filter(|b| *b == b'\n').count() + 1
    }

    fn line(&mut self, text: String) {
        // 上一个块已经 br / ret 结束（break / continue 之后）：下一条指令前
        // 必须补一个死块标签，否则 IR 里会出现"终结指令后面还有指令"。
        let is_label = text.trim_end().ends_with(':');
        if self.terminated {
            if is_label {
                self.terminated = false;
            } else {
                let dead = self.fresh_label("dead");
                let pad = "  ".repeat(self.indent);
                let _ = writeln!(self.buf, "{pad}{dead}:");
                self.terminated = false;
            }
        }
        // 两个标签挨在一起 = 空块，IR 不允许：给前一个块补一条跳转。
        if is_label && self.last_was_label {
            let pad = "  ".repeat(self.indent);
            let _ = writeln!(self.buf, "{pad}br label %{}", text.trim_end().trim_end_matches(':'));
        } else if !is_label && self.last_was_label && text.trim_start().starts_with('}') {
            // 函数结束时最后留下一个空块：补 unreachable 收尾
            let pad = "  ".repeat(self.indent);
            let _ = writeln!(self.buf, "{pad}unreachable");
        }
        self.last_was_label = is_label;
        let pad = "  ".repeat(self.indent);
        let _ = writeln!(self.buf, "{pad}{text}");
    }

    /// 本函数内唯一的本地槽名（默认后缀 .slot）。
    ///
    /// 同名变量在不同作用域重新声明（两个 for i in ...、两块里各有一个 let x）时，
    /// 第一次仍然是 %name.slot，之后依次是 %name.slot.1、%name.slot.2……
    fn slot_name(&mut self, base: &str) -> String {
        self.slot_name_tagged(base, "slot")
    }

    /// 带自定义后缀的槽名（.slot / .result / .i / .chunk.counter ...）。
    fn slot_name_tagged(&mut self, base: &str, tag: &str) -> String {
        let stem = format!("%{base}.{tag}");
        if self.slot_names.insert(stem.clone()) {
            return stem;
        }
        loop {
            self.counter += 1;
            let candidate = format!("{stem}.{}", self.counter);
            if self.slot_names.insert(candidate.clone()) {
                return candidate;
            }
        }
    }

    /// 下标表达式统一提升成 i64（列表下标是有符号 64 位）。
    fn emit_index_expr(&mut self, node: &Node) -> Result<String, String> {
        let (value, ty) = self.emit_expr(node)?;
        if ty == "i64" {
            Ok(value)
        } else {
            self.widen(&value, &ty, "i64")
        }
    }

    /// 列表第 index 个元素的地址（%hi_ilist / %hi_slist / %hi_rlist 共用）。
    ///
    /// 三个结构体的布局都是 { i64 长度, 元素指针* }，因此取第 1 个字段再 GEP 即可，
    /// 与 C 后端的 xs.items[i] 完全对应（同样不做越界检查）。
    fn list_element_ptr(
        &mut self,
        list_ty: &str,
        slot: &str,
        index: &str,
        element_ty: &str,
    ) -> String {
        let items_ty = match list_ty {
            "%hi_slist" | "%hi_rlist" => "i8*",
            _ => "i64",
        };
        let items_ptr = self.fresh();
        self.line(format!(
            "{items_ptr} = getelementptr {list_ty}, {list_ty}* {slot}, i32 0, i32 1"
        ));
        let items = self.fresh();
        let ptr_ty = format!("{items_ty}*");
        self.line(format!("{items} = load {ptr_ty}, {ptr_ty}* {items_ptr}"));
        let element_ptr = self.fresh();
        self.line(format!(
            "{element_ptr} = getelementptr {element_ty}, {element_ty}* {items}, i64 {index}"
        ));
        element_ptr
    }

    /// 在函数入口块分配栈槽。循环体 / 分支体里的临时量必须走这里，
    /// 否则每执行到那一行就再要一块栈（--opt=0 下会 0xC00000FD）。
    fn entry_alloca(&mut self, ty: &str) -> String {
        let name = self.fresh();
        self.entry_alloca_named(&name, ty);
        name
    }

    /// 用**指定槽名**在入口块分配：具名局部量（%x.slot）也会被放进入口块，
    /// 好让 IR 里所有 alloca 都只出现在 `entry:`（见 crate 里 "alloca 只在入口块" 的断言）。
    fn entry_alloca_named(&mut self, slot: &str, ty: &str) {
        self.entry_allocas.push(format!("{slot} = alloca {ty}"));
    }

    /// 入口块里给具名局部变量开一个槽：槽名按 slot_name 唯一化，和就地 alloca 时一致。
    fn entry_slot(&mut self, base: &str, ty: &str) -> String {
        let slot = self.slot_name(base);
        self.entry_alloca_named(&slot, ty);
        slot
    }

    /// 同上，但用自定义后缀（.chunk.counter / .i.slot / .result ...）。
    fn entry_slot_tagged(&mut self, base: &str, tag: &str, ty: &str) -> String {
        let slot = self.slot_name_tagged(base, tag);
        self.entry_alloca_named(&slot, ty);
        slot
    }

    /// 把栈上临时缓冲里的文本拷进运行时的轮转池，返回池里的稳定指针。
    ///
    /// 入口块的临时缓冲是**整个函数共用一块**：toIso() / t.zone / Time.parse 的
    /// 错误文本都在同一块里，如果直接把 %buffer 当结果返回，函数里两次取值会互相覆盖
    /// （C 后端的 hi_time_format 用 static pool[8] 逐次轮转，就是为避开这一点）。
    /// 这里用同一个 hi_fmt 池（128 槽）拷一份，语义与 C 后端一致。
    fn copy_to_format_pool(&mut self, text: &str) -> String {
        let slot = self.fresh();
        self.line(format!("{slot} = call i8* @hi_fmt_begin()"));
        self.line(format!("call void @hi_fmt_str(i8* {slot}, i8* {text})"));
        slot
    }

    /// 把入口 alloca 文本插到 `entry:` 之后（值打印器直接拼 define，走这里）。
    fn insert_entry_allocas(def: String, entry: &str) -> String {
        if entry.is_empty() {
            return def;
        }
        let label = "  entry:\n";
        let Some(at) = def.find(label) else {
            return def;
        };
        let split = at + label.len();
        let mut out = String::with_capacity(def.len() + entry.len());
        out.push_str(&def[..split]);
        out.push_str(entry);
        out.push_str(&def[split..]);
        out
    }

    /// 取出当前函数累积的入口 alloca 文本（插在 `entry:` 之后）。
    fn take_entry_allocas(&mut self) -> String {
        let mut out = String::new();
        for line in self.entry_allocas.drain(..) {
            let _ = writeln!(out, "  {line}");
        }
        out
    }

    fn string_constant(&mut self, text: &str) -> (String, usize) {
        for (existing, name) in &self.strings {
            if existing == text {
                let len = text.as_bytes().len() + 1;
                return (name.clone(), len);
            }
        }
        let name = format!("@.str.{}", self.strings.len());
        self.strings
            .push((text.to_string(), name.clone()));
        let len = text.as_bytes().len() + 1;
        (name, len)
    }

    /// 字符串常量的 i8* 指针（常量池 + 一次 GEP）。
    fn string_pointer(&mut self, text: &str) -> String {
        let (name, len) = self.string_constant(text);
        let pointer = self.fresh();
        self.line(format!(
            "{pointer} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"
        ));
        pointer
    }

    /// 把 extend 方法按目标类型分派：加在**类**上的并进 `class_methods`，
    /// 加在**记录**上的留在 `extend_methods`（`hi_ext_Record_m`）。
    ///
    /// 旧实现在收集阶段把两种目标都塞进 `extend_methods`，于是类上的 extend 会按
    /// 记录扩展生成 `define i64 @hi_ext_C_show(%C* %self)`——类在 IR 里是
    /// `%hi_cls_C`，`%C` 根本不存在（clang 直接「use of undefined type」）。
    ///
    /// 目标既不是类也不是记录（写错名字）时按 C 后端的同一口径丢弃，不产出坏 IR。
    fn resolve_extends(&mut self) {
        let targets: Vec<String> = self.extend_methods.keys().cloned().collect();
        for target in targets {
            let Some(methods) = self.extend_methods.remove(&target) else {
                continue;
            };
            if self.classes.contains_key(&target) {
                let table = self.class_methods.entry(target).or_default();
                for (method, node) in methods {
                    if !table
                        .iter()
                        .any(|(declared, _)| crate::overload::same_fn_name(declared, &method))
                    {
                        table.push((method, node));
                    }
                }
            } else if self.records.contains_key(&target) {
                let table = self.extend_methods.entry(target).or_default();
                table.extend(methods);
            }
        }
    }

    fn emit_program(&mut self, root: &Node) -> Result<(), String> {
        // MapEntry 是内建记录（见 map.md）：只有程序真的用到 entries / Map.from /
        // MapEntry 时才登记，避免给每个程序都塞一个用不到的 %MapEntry 类型。
        if !self.records.contains_key("MapEntry")
            && (self.src.contains("MapEntry")
                || self.src.contains("entries(")
                || self.src.contains("Map.from"))
        {
            self.records.insert(
                "MapEntry".to_string(),
                vec![
                    ("key".to_string(), "i8*".to_string()),
                    ("value".to_string(), "%hi_val".to_string()),
                ],
            );
        }
        for item in &root.children {
            // 具名宏：comptime 块没有名字，不是宏（与解释器 prepare 同口径）
            if item.kind == NodeKind::Macro {
                if let Some(name) = &item.text {
                    if !name.is_empty() {
                        self.macro_defs
                            .entry(name.clone())
                            .or_insert_with(|| item.clone());
                    }
                }
            }
            if item.kind == NodeKind::Fn {
                if let Some(name) = &item.text {
                    self.fns.insert(name.clone());
                }
            }
            if item.kind == NodeKind::Record {
                if let Some(name) = &item.text {
                    let mut fields: Vec<(String, String)> = Vec::new();
                    let mut nullable: Vec<bool> = Vec::new();
                    let mut field_types: Vec<String> = Vec::new();
                    collect_record_fields(item, &mut fields, &mut nullable, &mut field_types);
                    if !fields.is_empty() {
                        self.records.insert(name.clone(), fields);
                        self.record_nullable.insert(name.clone(), nullable);
                        self.record_field_types.insert(name.clone(), field_types);
                    }
                }
            }
            if item.kind == NodeKind::Interface {
                if let Some(name) = &item.text {
                    let mut methods: Vec<(String, Node)> = Vec::new();
                    for child in &item.children {
                        if child.kind == NodeKind::Block {
                            for member in &child.children {
                                if member.kind == NodeKind::Fn {
                                    if let Some(method) = &member.text {
                                        methods.push((method.clone(), member.clone()));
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
                    let mut methods: Vec<(String, Node)> = Vec::new();
                    for child in &item.children {
                        if child.kind == NodeKind::Block {
                            for member in &child.children {
                                if member.kind == NodeKind::Fn {
                                    if let Some(method) = &member.text {
                                        methods.push((method.clone(), member.clone()));
                                    }
                                }
                            }
                        }
                    }
                    self.extend_methods.insert(name.clone(), methods);
                }
            }
            if item.kind == NodeKind::Class {
                if let Some(name) = &item.text {
                    let fields: Vec<(String, String)> =
                        crate::eval::class_fields(self.src, self.tokens, item)
                            .into_iter()
                            .map(|(field, ty)| (field, llvm_type_of(&ty).to_string()))
                            .collect();
                    let mut methods: Vec<(String, Node)> = Vec::new();
                    for child in &item.children {
                        if child.kind == NodeKind::Block {
                            for member in &child.children {
                                if member.kind == NodeKind::Fn {
                                    if let Some(method) = &member.text {
                                        methods.push((method.clone(), member.clone()));
                                    }
                                }
                            }
                        }
                    }
                    self.classes.insert(name.clone(), fields);
                    self.class_methods.insert(name.clone(), methods);
                    let implemented: Vec<String> = item
                        .children
                        .iter()
                        .filter(|c| c.kind == NodeKind::Implements)
                        .flat_map(|c| c.children.iter())
                        .filter_map(|t| t.text.clone())
                        .collect();
                    if !implemented.is_empty() {
                        self.class_implements.insert(name.clone(), implemented);
                    }
                }
            }
            if item.kind == NodeKind::TypeAlias {
                collect_variants(item, &mut self.variants);
                if item.children.iter().any(|c| c.kind == NodeKind::UnionType) {
                    let name = self.text(item.start + 1).to_string();
                    if !name.is_empty() {
                        self.union_types.insert(name);
                    }
                }
            }
        }
        // 所有类型已登记：把 extend 方法分派到目标类型的方法表。
        self.resolve_extends();
        // 先登记所有函数签名（union 类型集合也在此前已确定）。
        // 重载时按 mangling 后的名字登记，调用点决议后按同一名字查表。
        for item in &root.children {
            if item.kind == NodeKind::Fn && item.text.is_some() {
                let target = self.definition_name(item);
                let ret = self.return_ty(item);
                let params: Vec<String> = item
                    .children
                    .iter()
                    .filter(|c| c.kind == NodeKind::Param)
                    .map(|p| self.param_ty(p))
                    .collect();
                self.fn_ret.insert(target.clone(), ret.clone());
                self.fn_params.insert(target.clone(), params);
                if ret == "%hi_rlist" {
                    if let Some(record) = Self::return_type_node_of(item)
                        .and_then(|annotation| self.record_element_of_annotation(annotation))
                    {
                        self.fn_rlist_returns.insert(target.clone(), record);
                    }
                }
                if ret == "%hi_map" {
                    if let Some(value) = Self::return_type_node_of(item)
                        .and_then(|annotation| self.map_value_of_annotation(annotation))
                    {
                        self.fn_map_values.insert(target, value);
                    }
                }
            }
        }
        // 类方法：先登记返回类型，再逐个生成
        let mut class_names: Vec<String> = self.classes.keys().cloned().collect();
        class_names.sort();
        for name in &class_names {
            let methods = self.class_methods.get(name).cloned().unwrap_or_default();
            for (method, node) in &methods {
                let key = crate::overload::canonical_fn_name(method);
                self.method_returns
                    .insert((name.clone(), key.clone()), self.return_ty(node));
                let params: Vec<String> = node
                    .children
                    .iter()
                    .filter(|c| c.kind == NodeKind::Param)
                    .map(|p| self.param_ty(p))
                    .collect();
                self.method_params.insert((name.clone(), key), params);
            }
        }
        // extend 方法：只对 record 生效
        let mut extend_names: Vec<String> = self.extend_methods.keys().cloned().collect();
        extend_names.sort();
        for record in &extend_names {
            let methods = self.extend_methods[record].clone();
            for (method, node) in &methods {
                let key = crate::overload::canonical_fn_name(method);
                self.method_returns
                    .insert((record.clone(), key.clone()), self.return_ty(node));
                let params: Vec<String> = node
                    .children
                    .iter()
                    .filter(|c| c.kind == NodeKind::Param)
                    .map(|p| self.param_ty(p))
                    .collect();
                self.method_params.insert((record.clone(), key), params);
            }
        }
        // 方法体一律**延后到 emit_main 之后**生成（见下方的 method_jobs 执行点）：
        // 方法体里读顶层变量时，槽是在 emit_main（入口语句）里提升成
        // internal global 并登记进 self.globals 的。旧实现先于 emit_main 生成
        // 方法体，于是 `return g;` 里的 g 查不到，直接报「未知变量 g」
        // ——C 侧是同一根因的另一种表现（static 声明排在方法定义之后）。
        let mut methods_text = String::new();
        let mut method_jobs: Vec<(MethodOwner, String, Node)> = Vec::new();
        for record in &extend_names {
            let methods = self.extend_methods[record].clone();
            for (method, node) in &methods {
                method_jobs.push((
                    MethodOwner::Extend(record.clone()),
                    method.clone(),
                    node.clone(),
                ));
            }
        }
        // 接口默认方法：为每个实现类各生成一份（类自己实现的优先）
        let mut interface_names: Vec<String> = self.interfaces.keys().cloned().collect();
        interface_names.sort();
        for interface in &interface_names {
            let methods = self.interfaces[interface].clone();
            let mut implementors: Vec<String> = self
                .class_implements
                .iter()
                .filter(|(_, list)| list.contains(interface))
                .map(|(name, _)| name.clone())
                .collect();
            implementors.sort();
            for class in &implementors {
                let own: Vec<String> = self
                    .class_methods
                    .get(class)
                    .map(|list| list.iter().map(|(m, _)| m.clone()).collect())
                    .unwrap_or_default();
                for (method, node) in &methods {
                    if own
                        .iter()
                        .any(|m| crate::overload::same_fn_name(m, method))
                    {
                        continue;
                    }
                    let key = crate::overload::canonical_fn_name(method);
                    self.method_returns
                        .insert((class.clone(), key.clone()), self.return_ty(node));
                    let params: Vec<String> = node
                        .children
                        .iter()
                        .filter(|c| c.kind == NodeKind::Param)
                        .map(|p| self.param_ty(p))
                        .collect();
                    self.method_params.insert((class.clone(), key), params);
                    method_jobs.push((
                        MethodOwner::Class(class.clone()),
                        method.clone(),
                        node.clone(),
                    ));
                }
            }
        }
        for name in &class_names {
            let methods = self.class_methods.get(name).cloned().unwrap_or_default();
            for (method, node) in &methods {
                method_jobs.push((
                    MethodOwner::Class(name.clone()),
                    method.clone(),
                    node.clone(),
                ));
            }
        }

        // 顶层变量只有被函数体引用时才提升成模块级 internal global。
        self.exported = crate::lower::names_used_in_functions(root);
        self.declared_top_level = root
            .children
            .iter()
            .filter(|item| item.kind == NodeKind::Decl)
            .filter_map(|item| item.text.clone())
            .collect();
        // 先生成入口函数：顶层声明在这里提升成全局，之后生成函数体时才查得到它们的类型。
        let saved = std::mem::take(&mut self.buf);
        self.emit_main(root)?;
        let main_body = self.buf.clone();
        self.buf = saved;
        // 全局槽已登记（self.globals 在 emit_main 里填充）：现在才能生成方法体。
        for (owner, method, node) in &method_jobs {
            let saved = std::mem::take(&mut self.buf);
            match owner {
                MethodOwner::Extend(record) => {
                    self.emit_receiver_method(record, true, method, node)?
                }
                MethodOwner::Class(class) => self.emit_class_method(class, method, node)?,
            }
            methods_text.push_str(&self.buf);
            self.buf = saved;
        }
        // 再生成函数体（用户 main 已经内联进入口，不再单独生成）。
        let user_main = Self::user_main(root);
        let user_main_start = user_main.as_ref().map(|node| node.start);
        let mut functions = String::new();
        for item in &root.children {
            if item.kind == NodeKind::Fn && Some(item.start) != user_main_start {
                let saved = std::mem::take(&mut self.buf);
                self.emit_fn(item)?;
                functions.push_str(&self.buf);
                self.buf = saved;
            }
        }

        let mut out = String::new();
        out.push_str(LLVM_TYPES_PRELUDE);
        out.push('\n');
        out.push_str("%hi_ilist = type { i64, i64* }\n");
        out.push_str("%hi_slist = type { i64, i8** }\n");
        out.push_str("%hi_rlist = type { i64, i8** }\n");
        // Map 的值槽（见 docs/stdlib/core/map.md）：标签 + 三个载荷字段，
        // 与运行时 C 里的 hi_val 逐字段一致（i64 / i64 / double / i8*）。
        out.push_str("%hi_val = type { i64, i64, double, i8* }\n");
        out.push_str("%hi_map = type { i64, i8**, %hi_val* }\n");
        // List<MapEntry<K, V>>（entries() 的产物）：与 hi_map 同形状，语义是列表
        out.push_str("%hi_entries = type { i64, i8**, %hi_val* }\n");
        out.push_str("%hi_opt_str = type { i32, i8* }\n");
        out.push_str("%hi_str_result = type { i32, i8*, i8* }\n");
        out.push_str("%hi_slist_result = type { i32, %hi_slist, i8* }\n");
        out.push_str("%hi_cell = type { i64 }\n");
        out.push_str("%hi_datetime = type { i64, i64 }\n");
        out.push_str("%hi_duration = type { i64 }\n");
        // 值槽列表（List<Number> / List<Boolean>）：元素是 %hi_val，
        // 标签由生成代码按元素静态类型读写（与 Map 的值槽同一套规则）。
        out.push_str("%hi_vlist = type { i64, %hi_val* }\n");
        out.push_str("%hi_dt_result = type { i32, %hi_datetime, i8* }\n");
        // Regex / JSON：句柄在 IR 里是真正的"不透明指针"，C 侧只用 hi_regex* / hi_json*。
        out.push_str("%hi_regex = type opaque\n");
        out.push_str("%hi_json = type opaque\n");
        out.push_str("%hi_regex_result = type { i32, %hi_regex*, i8* }\n");
        // Json 的两种 Result：默认带 path / position（e.path / e.position）
        out.push_str("%hi_json_result = type { i32, %hi_json*, i8*, i8*, i64, i32 }\n");
        out.push_str("%hi_json_str_result = type { i32, i8*, i8*, i8*, i64, i32 }\n");
        out.push_str("%hi_json_error = type { i8*, i8*, i64, i32 }\n");
        out.push_str("declare %hi_cell* @hi_cell_new(i64)\n");
        out.push_str("declare i64 @hi_cell_after(%hi_cell*, i64)\n");
        out.push_str("declare i64 @hi_cell_before(%hi_cell*, i64)\n");
        out.push_str("declare i64 @hi_cell_jump(%hi_cell*, i64)\n");
        out.push_str("declare void @hi_print_map_fields(i64, i8**, %hi_val*, void (i8*)*)\n");
        out.push_str("declare void @hi_print_entries_fields(i64, i8**, %hi_val*, void (i8*)*)\n");
        out.push_str("declare void @hi_map_from_entries_ptr(i64, i8**, %hi_val*, i64*, i8***, %hi_val**)\n");
        // 值槽的搬运与拆箱：标量入参 + 指针出参，不按值传结构体（见 0019）
        out.push_str("declare %hi_val* @hi_vals(i64)\n");
        out.push_str("declare i64 @hi_val_int_of(%hi_val*)\n");
        out.push_str("declare i64 @hi_val_bool_of(%hi_val*)\n");
        out.push_str("declare double @hi_val_float_of(%hi_val*)\n");
        out.push_str("declare i8* @hi_val_text_of(%hi_val*)\n");
        out.push_str("declare i8* @hi_val_obj_of(%hi_val*)\n");
        out.push_str("declare void @hi_print_val_any(%hi_val*)\n");
        out.push_str("declare i64 @hi_map_has(i64, i8**, i8*)\n");
        out.push_str("declare void @hi_map_set_ptr(i64, i8**, %hi_val*, i8*, %hi_val*, i64*, i8***, %hi_val**)\n");
        out.push_str("declare void @hi_map_remove_ptr(i64, i8**, %hi_val*, i8*, i64*, i8***, %hi_val**)\n");
        out.push_str("declare %hi_val* @hi_map_map_values(i64, %hi_val*, void (%hi_val*, %hi_val*)*)\n");
        out.push_str("declare void @hi_map_values_ints(i64, %hi_val*, i64**)\n");
        out.push_str("declare void @hi_map_values_texts(i64, %hi_val*, i8***)\n");
        out.push_str("declare void @hi_map_values_objs(i64, %hi_val*, i8***)\n");
        out.push_str("declare i8* @hi_record_box(i64, i8*)\n");
        out.push_str("declare i64 @hi_time_unix_millis(i64)\n");
        out.push_str("declare i32 @hi_log_enabled(i8*)\n");
    out.push_str("declare void @hi_log_set_level_at(i8*, i64)\n");
        out.push_str("declare i8** @hi_map_keys_ptr(i64, i8**)\n");
        out.push_str("declare i64 @hi_map_try_get_ptr(i64, i8**, %hi_val*, i8*, %hi_val*)\n");
        out.push_str("declare void @hi_print_slist_fields(i64, i8**)\n");
        out.push_str("declare i8** @hi_str_split_ptr(i64, i8*, i8*, i64*)\n");
        out.push_str("declare i8** @hi_slist_sorted(i64, i8**)\n");
        out.push_str("declare i8* @hi_slist_join(i64, i8**, i8*)\n");
        out.push_str("declare i8** @hi_slist_clone(i64, i8**)\n");
        out.push_str("declare i8* @hi_str_upper(i8*)\n");
        out.push_str("declare i8* @hi_str_lower(i8*)\n");
        out.push_str("declare void @hi_print_ilist(i64, i64*)\n");
        for name in &class_names {
            let fields = &self.classes[name];
            if fields.is_empty() {
                let _ = writeln!(out, "%hi_cls_{name} = type {{ i8 }}");
            } else {
                let types: Vec<String> = fields.iter().map(|(_, t)| t.clone()).collect();
                let _ = writeln!(out, "%hi_cls_{name} = type {{ {} }}", types.join(", "));
            }
        }
        let mut record_names: Vec<String> = self.records.keys().cloned().collect();
        record_names.sort();
        for name in &record_names {
            let fields = &self.records[name];
            let types: Vec<String> = fields.iter().map(|(_, t)| t.clone()).collect();
            let _ = writeln!(out, "%{name} = type {{ {} }}", types.join(", "));
        }
        // 记录值槽缺失时的零值（拆箱用 select 挑选，避免解引用 null）
        for name in &record_names {
            let _ = writeln!(
                out,
                "@.hi_zero_{name} = private constant %{name} zeroinitializer"
            );
        }
        for (index, name) in self.variants.iter().enumerate() {
            let _ = writeln!(out, "@{name} = private constant i64 {index}");
        }
        for (name, values) in &self.arrays {
            let count = values.len();
            // 字符串数组的元素已经是 "i8* @.str.N" 形式，整数数组是纯数字
            let is_str = values.iter().any(|v| v.starts_with("i8*"));
            if is_str {
                let _ = writeln!(
                    out,
                    "{name} = private global [{count} x i8*] [{}]",
                    values.join(", ")
                );
            } else {
                let elements: Vec<String> =
                    values.iter().map(|v| format!("i64 {v}")).collect();
                let _ = writeln!(
                    out,
                    "{name} = private global [{count} x i64] [{}]",
                    elements.join(", ")
                );
            }
        }
        let _ = &self.variants;
        out.push('\n');
        out.push_str("declare void @hi_print_int(i64);\n");
        out.push_str("declare void @hi_print_bool(i32);\n");
        out.push_str("declare void @hi_print_float(double);\n");
        out.push_str("declare void @hi_print_str(i8*);\n");
        out.push_str("declare void @hi_nl();\n");
        out.push_str("declare void @hi_init();\n");
        out.push_str("declare i8* @malloc(i64);\n");
        out.push_str("declare i64* @hi_list_zeroed(i64);\n");
        out.push_str("declare i64* @hi_list_filled(i64, i64);\n");
        out.push_str("declare i64* @hi_list_clone(i64, i64*);\n");
        out.push_str("declare i64* @hi_list_map(i64, i64*, i64 (i64)*, i64*);\n");
        out.push_str("declare i64* @hi_list_sorted(i64, i64*);\n");
        out.push_str("declare i64* @hi_list_take_ptr(i64, i64*, i64, i64*);\n");
        out.push_str("declare i64* @hi_list_drop_ptr(i64, i64*, i64, i64*);\n");
        out.push_str("declare i64* @hi_list_repeat_ptr(i64, i64, i64*);\n");
        out.push_str("declare i64 @hi_list_sum(i64, i64*);\n");
        out.push_str("declare i8* @hi_list_join(i64, i64*, i8*);\n");
        out.push_str("declare i64* @hi_list_filter(i64, i64*, i64 (i64)*, i64*);\n");
        out.push_str("declare i64 @hi_list_fold_fields(i64, i64*, i64, i64 (i64, i64)*);\n");
        out.push_str("declare void @hi_print_ilist_fields(i64, i64*);\n");
        out.push_str("declare i32 @strcmp(i8*, i8*);\n");
        out.push_str("declare void @hi_print_result_fields(i32, i64, i8*);\n");
        out.push_str("declare void @hi_print_opt_int_fields(i32, i64);\n");
        out.push_str("declare void @hi_print_opt_str_fields(i32, i8*);\n");
        out.push_str("declare void @hi_print_str_result_fields(i32, i8*, i8*);\n");
        out.push_str("declare void @hi_print_slist_result_fields(i32, i64, i8**, i8*);\n");
        out.push_str("declare void @hi_env_get_ptr(i8*, i32*, i8**);\n");
        out.push_str("declare void @hi_fs_read_ptr(i8*, i32*, i8**, i8**);\n");
        out.push_str("declare void @hi_fs_write_ptr(i8*, i8*, i32*, i8**);\n");
        out.push_str("declare void @hi_fs_append_ptr(i8*, i8*, i32*, i8**);\n");
        out.push_str("declare void @hi_fs_mkdir_ptr(i8*, i32*, i8**);\n");
        out.push_str("declare void @hi_fs_remove_ptr(i8*, i32*, i8**);\n");
        out.push_str("declare void @hi_fs_list_ptr(i8*, i32*, i64*, i8***, i8**);\n");
        out.push_str("declare i32 @hi_fs_exists(i8*);\n");
        out.push_str("declare i32 @hi_fs_is_file(i8*);\n");
        out.push_str("declare i32 @hi_fs_is_directory(i8*);\n");
        out.push_str("declare i8* @hi_fs_join(i8*, i8*);\n");
        out.push_str("declare i8* @hi_fs_basename(i8*);\n");
        out.push_str("declare i8* @hi_fs_dirname(i8*);\n");
        out.push_str("declare i8* @hi_fs_extension(i8*);\n");
        out.push_str("declare i8* @hi_fs_current_directory();\n");
        out.push_str("declare i8* @hi_platform();\n");
        out.push_str("declare i8* @hi_log_level();\n");
        out.push_str("declare void @hi_log_set_level_ptr(i8*, i32*, i8**);\n");
        out.push_str("declare i64 @hi_log_write(i8*, i8*, i64, i8**, i8**);\n");
        out.push_str("declare i8* @hi_text_int(i64);\n");
        out.push_str("declare i8* @hi_text_float(double);\n");
        out.push_str("declare void @hi_parse_int_result_ptr(i8*, i32*, i64*, i8**);\n");
        out.push_str("declare void @hi_parse_int_opt_ptr(i8*, i32*, i64*);\n");
        out.push_str("declare i64 @hi_math_abs_int(i64);\n");
        out.push_str("declare double @hi_math_abs_float(double);\n");
        out.push_str("declare i64 @hi_math_round_float(double);\n");
        out.push_str("declare i64 @hi_math_sign_int(i64);\n");
        out.push_str("declare i64 @hi_math_sign_float(double);\n");
        out.push_str("declare i64 @hi_math_floor_float(double);\n");
        out.push_str("declare i64 @hi_math_ceil_float(double);\n");
        out.push_str("declare i64 @hi_math_trunc_float(double);\n");
        out.push_str("declare i64 @hi_math_clamp_int(i64, i64, i64, i64);\n");
        out.push_str("declare double @hi_math_clamp_float(double, double, double, i64);\n");
        out.push_str("declare void @hi_math_sqrt_ptr(double, i32*, double*, i8**);\n");
        out.push_str("declare void @hi_math_isqrt_ptr(i64, i32*, i64*, i8**);\n");
        out.push_str("declare i64 @hi_math_gcd(i64, i64);\n");
        out.push_str("declare i64 @hi_math_lcm(i64, i64, i64);\n");
        out.push_str("declare void @hi_math_factorial_ptr(i64, i32*, i64*, i8**);\n");
        out.push_str("declare void @hi_math_binomial_ptr(i64, i64, i32*, i64*, i8**);\n");
        out.push_str("declare void @hi_math_pow_mod_ptr(i64, i64, i64, i32*, i64*, i8**);\n");
        out.push_str("declare i64 @hi_math_is_prime(i64);\n");
        out.push_str("declare i64* @hi_math_primes_ptr(i64, i64*);\n");
        out.push_str("declare i64 @hi_math_pow_int(i64, i64, i64);\n");
        out.push_str("declare void @hi_runtime_error(i64, i8*);\n");
        out.push_str("declare void @hi_print_fresult_fields(i32, double, i8*);\n");
        out.push_str("declare double @pow(double, double);\n");
        out.push_str("declare i64 @strlen(i8*);\n");
        out.push_str("declare i32 @rt_time_parse(i8*, i64, i64*, i64*, i8*, i64);\n");
        out.push_str("declare i32 @rt_time_now(i64, i64*, i64*);\n");
        out.push_str("declare i64 @rt_time_format(i64, i64, i32, i8*, i64);\n");
        out.push_str("declare i64 @rt_time_part(i64, i64, i32);\n");
        out.push_str("declare i32 @rt_time_add(i64, i64, i64*);\n");
        out.push_str("declare i32 @rt_time_until(i64, i64, i64*);\n");
        out.push_str("declare i32 @rt_time_duration(i32, i64, i64*);\n");
        out.push_str("declare i64 @rt_time_format_pattern(i64, i64, i8*, i64, i8*, i64);\n");
        out.push_str("declare i32 @rt_time_truncate(i64, i64, i32, i64*);\n");
        out.push_str("declare i32 @rt_time_zone_offset(i8*, i64, i64*, i8*, i64);\n");
        out.push_str("declare i64 @rt_time_zone_offset_or_fail(i8*, i64);\n");
        out.push_str("declare i64 @rt_time_zone_text(i64, i8*, i64);\n");
        out.push_str("declare i32 @rt_time_duration_of(i64, i64, i64, i64, i64*);\n");
        out.push_str("declare i32 @rt_time_parse_duration(i8*, i64, i64*, i8*, i64);\n");
        out.push_str("declare i32 @rt_time_duration_to(i64, i32, i64*);\n");
        out.push_str("declare void @hi_map_values_slots(i64, %hi_val*, %hi_val**);\n");
        out.push_str("declare void @hi_print_vlist_fields(i64, %hi_val*, void (i8*)*);\n");
        out.push_str("declare void @hi_print_datetime_fields(i64, i64);\n");
        out.push_str("declare void @hi_print_duration_fields(i64);\n");
        out.push_str("declare void @hi_print_dt_result_fields(i32, i64, i64, i8*);\n");
        if self.used_native {
            // cbackend_native.c：正则 / JSON 的适配层（只在用到时参与链接）
            out.push_str("declare void @hi_regex_compile_ptr(i8*, i32*, %hi_regex**, i8**);\n");
            out.push_str("declare i32 @hi_regex_is_match_text(%hi_regex*, i8*);\n");
            out.push_str("declare void @hi_regex_find_all_ptr(%hi_regex*, i8*, i64*, i8***);\n");
            out.push_str("declare i8* @hi_regex_replace_text(%hi_regex*, i8*, i8*);\n");
            out.push_str("declare void @hi_json_parse_ptr(i8*, i32*, %hi_json**, i8**, i8**, i64*, i32*);\n");
            out.push_str("declare void @hi_json_stringify_ptr(%hi_json*, i32*, i8**, i8**);\n");
            out.push_str("declare void @hi_print_json_result_fields(i32, %hi_json*, i8*);\n");
            out.push_str("declare void @hi_print_json_str_result_fields(i32, i8*, i8*);\n");
            out.push_str("declare void @hi_print_json_value(%hi_json*);\n");
            out.push_str("declare i64 @hi_json_kind_value(%hi_json*);\n");
            out.push_str("declare i64 @hi_json_length_value(%hi_json*);\n");
            out.push_str("declare %hi_json* @hi_json_at_text(%hi_json*, i8*);\n");
            out.push_str("declare %hi_json* @hi_json_null_value();\n");
            out.push_str("declare %hi_json* @hi_json_clone_value(%hi_json*);\n");
            out.push_str("declare i8* @hi_json_str_text(%hi_json*);\n");
            out.push_str("declare i8* @hi_json_display_text(%hi_json*);\n");
            out.push_str("declare i32 @hi_json_bool_value(%hi_json*);\n");
            out.push_str("declare double @hi_json_float_value(%hi_json*);\n");
            out.push_str("declare %hi_json* @hi_json_new_object(i64);\n");
            out.push_str("declare %hi_json* @hi_json_new_int(i64);\n");
            out.push_str("declare %hi_json* @hi_json_new_float(double);\n");
            out.push_str("declare %hi_json* @hi_json_new_str(i8*);\n");
            out.push_str("declare %hi_json* @hi_json_new_bool(i32);\n");
            out.push_str("declare %hi_json* @hi_json_new_null();\n");
            out.push_str("declare void @hi_json_object_set(%hi_json*, i64, i8*, %hi_json*);\n");
            out.push_str("declare i32 @hi_json_equal_value(%hi_json*, %hi_json*);\n");
            out.push_str("declare void @hi_json_serialize_ptr(%hi_json*, i64, i32*, i8**, i8**, i8**, i64*, i32*);\n");
            out.push_str("declare void @hi_json_serialize_unsupported_ptr(i32*, i8**, i8**, i8**, i64*, i32*, i8*);\n");
    // 带目标记录的 Json.parse：逐字段取值 + 记录 / 错误对象的堆存储（见 cbackend_native.c）
    out.push_str("declare i32 @hi_json_field_int(%hi_json*, i8*, i32, i64*, i8**, i8**);\n");
    out.push_str("declare i32 @hi_json_field_float(%hi_json*, i8*, i32, double*, i8**, i8**);\n");
    out.push_str("declare i32 @hi_json_field_bool(%hi_json*, i8*, i32, i32*, i8**, i8**);\n");
    out.push_str("declare i32 @hi_json_field_string(%hi_json*, i8*, i32, i8**, i8**, i8**);\n");
    out.push_str("declare i8* @hi_json_error_new(i8*, i8*, i64, i32);\n");
    out.push_str("declare i8* @hi_result_record_box(i8*, i64);\n");
            out.push_str("declare i64 @hi_native_mark();\n");
            out.push_str("declare void @hi_native_release(i64);\n");
        }
        out.push_str("declare i8* @hi_fmt_begin();\n");
        out.push_str("declare void @hi_fmt_str(i8*, i8*);\n");
        out.push_str("declare void @hi_fmt_opt_int(i8*, i32, i64);\n");
        out.push_str("declare void @hi_fmt_int(i8*, i64);\n");
        // 布尔的值位置插值：与 hi_print_bool 同一套文本（true / false）。缺了它，
        // `let s = "{a}"`（a 是 Boolean）会按整数插值成 1 / 0——与 `print(a)` 分裂。
        out.push_str("declare void @hi_fmt_bool(i8*, i32);\n");
        out.push_str("declare void @hi_fmt_float(i8*, double);\n");
        out.push_str("declare void @hi_fmt_ilist(i8*, i64, i64*);\n");
        out.push('\n');
        for (text, name) in &self.strings {
            let escaped = c_escape(text);
            let len = text.as_bytes().len() + 1;
            let _ = writeln!(out, "{name} = private constant [{len} x i8] c\"{escaped}\"");
        }
        out.push('\n');
        // 顶层变量的全局存储：internal 表示不导出符号，zeroinitializer 由入口函数赋值
        for (symbol, ty) in &self.global_defs {
            let _ = writeln!(out, "{symbol} = internal global {ty} zeroinitializer");
        }
        // comptime 的静态缓存：i1 done + 值槽，语义与 C 后端的函数内静态变量一致
        for (symbol, ty) in &self.comptime_globals {
            let _ = writeln!(out, "{symbol} = internal global {ty} zeroinitializer");
        }
        for def in std::mem::take(&mut self.lambda_defs) {
            out.push_str(&def);
        }
        for def in std::mem::take(&mut self.val_printer_defs) {
            out.push_str(&def);
            out.push('\n');
        }
        out.push_str(&methods_text);
        out.push_str(&functions);
        out.push_str(&main_body);
        self.buf = out;
        Ok(())
    }

    fn emit_main(&mut self, root: &Node) -> Result<(), String> {
        self.reset_var_types();
        self.entry_allocas.clear();
        self.ret_ty = "void".to_string();
        let mut body = String::new();
        std::mem::swap(&mut self.buf, &mut body);
        self.indent = 1;
        for item in &root.children {
            if matches!(
                item.kind,
                NodeKind::Fn
                | NodeKind::TypeAlias
                | NodeKind::Import
                | NodeKind::Record
                | NodeKind::Namespace
                | NodeKind::Using
            ) {
                continue;
            }
            self.emit_stmt(item)?;
        }
        // 用户写的 main：解释器在顶层语句之后调用它，这里内联进入口函数。
        if let Some(main) = Self::user_main(root) {
            self.emit_user_main(&main)?;
        }
        self.line("ret i32 0".to_string());
        let mut body = std::mem::replace(&mut self.buf, body);
        // 顶层变量的栈槽现在由 entry_alloca 排进入口块，而引用它的 load/store 在 body 里：
        // 两段都要过一遍全局提升（否则 @main 里会留下一个指向已删栈槽的引用）。
        let entry = self.take_entry_allocas();
        let (entry, mut body) = self.hoist_globals(entry, body);
        // 用户 main 里显式 return 的值：截断成 i32 作进程退出码
        body = self.rewrite_returns(body);
        let mut out = String::new();
        out.push_str("define i32 @main() {\n");
        out.push_str("entry:\n");
        out.push_str(&entry);
        out.push_str("  call void @hi_init()\n");
        out.push_str(&body);
        out.push_str("}\n");
        self.buf = out;
        Ok(())
    }

    /// 把入口函数里顶层变量的栈槽提升成模块级 internal global。
    ///
    /// 顶层 var primes = ... 原本只是 @main 里的一个 alloca；函数体里也要能引用它，
    /// 所以改成模块级全局，并把入口函数里对它的 load/store 换成全局符号。
    fn hoist_globals(&mut self, entry: String, body: String) -> (String, String) {
        // 只提升**声明出来的**顶层名字（`let` / `var` 的 Decl）。
        //
        // 早前直接用 exported（= 函数体里引用过的所有名字），于是循环绑定 `for i, x in xs`
        // 里的 `i` / `x` 也被当成"顶层变量"提升成模块级 global：同一个入口函数里
        // 两个循环用同一个绑定名，就会生成两条 `@g_i.slot` 定义（clang: redefinition）。
        // 循环绑定是段内 / 迭代内的局部量，本来就不该有跨调用生命周期。
        let mut names: Vec<String> = self
            .exported
            .iter()
            .filter(|name| self.declared_top_level.contains(*name))
            .cloned()
            .collect();
        names.sort();
        let (mut entry, mut hoisted) = Self::strip_top_level_allocas(entry, &names);
        let (body, more) = Self::strip_top_level_allocas(body, &names);
        hoisted.extend(more);
        let mut body = body;
        for (name, slot, ty) in hoisted {
            let symbol = format!("@g_{name}.slot");
            entry = replace_symbol(&entry, &slot, &symbol);
            body = replace_symbol(&body, &slot, &symbol);
            self.global_defs.push((symbol.clone(), ty));
            self.globals.insert(name.clone(), symbol);
            self.capture_global_reg(&name);
        }
        (entry, body)
    }

    /// 从一段 IR 文本里摘掉顶层变量的栈槽 alloca，返回 (剩下的文本, [(名字, 槽, 类型)])。
    fn strip_top_level_allocas(
        text: String,
        names: &[String],
    ) -> (String, Vec<(String, String, String)>) {
        let mut out = String::new();
        let mut hoisted: Vec<(String, String, String)> = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            let mut keep = true;
            for name in names {
                let prefix = format!("%{name}.slot");
                if !trimmed.starts_with(&prefix) {
                    continue;
                }
                let Some(at) = trimmed.find(" = alloca ") else {
                    continue;
                };
                let slot = trimmed[..at].trim().to_string();
                let ty = trimmed[at + " = alloca ".len()..].trim().to_string();
                hoisted.push((name.clone(), slot, ty));
                keep = false;
                break;
            }
            if keep {
                out.push_str(line);
                out.push('\n');
            }
        }
        (out, hoisted)
    }

    /// 用户写的 main（无参）。重载表取第一条声明，与解释器的 run_entry_main 一致。
    fn user_main(root: &Node) -> Option<Node> {
        root.children
            .iter()
            .find(|item| {
                item.kind == NodeKind::Fn
                    && item.text.as_deref() == Some("main")
                    && !item.children.iter().any(|c| c.kind == NodeKind::Param)
            })
            .cloned()
    }

    /// 把用户 main 的函数体内联进入口。
    ///
    /// - main()             → 执行完落到入口末尾的 ret i32 0；
    /// - main() -> Integer  → 函数体的值截断成 i32 作退出码（与 C 后端同一口径；
    ///   解释器目前忽略这个返回值）。
    fn emit_user_main(&mut self, node: &Node) -> Result<(), String> {
        let body = crate::eval::body_for(node)
            .ok_or_else(|| "main 缺少函数体".to_string())?
            .clone();
        let ret = self.return_ty(node);
        if ret == "i64" && self.union_types.is_empty() {
            self.emit_body(&body, "i64")?;
        } else {
            self.emit_body(&body, "void")?;
        }
        Ok(())
    }

    /// 入口函数里的 ret 统一改成 i32（define i32 @main 的返回类型）。
    fn rewrite_returns(&mut self, body: String) -> String {
        let mut out = String::new();
        for line in body.lines() {
            let trimmed = line.trim();
            if let Some(operand) = trimmed.strip_prefix("ret i64 ") {
                let value = self.fresh();
                let trunc = self.fresh();
                out.push_str(&format!("  {value} = trunc i64 {operand} to i32\n"));
                out.push_str(&format!("  {trunc} = add i32 {value}, 0\n"));
                out.push_str(&format!("  ret i32 {trunc}\n"));
                continue;
            }
            if trimmed == "ret void" {
                out.push_str("  ret i32 0\n");
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
        out
    }
}
impl<'a> Llvm<'a> {
    /// 生成"接收者方法"：类方法 / extend 方法 / 接口默认方法共用。
    ///
    /// - is_record = true  → @hi_ext_{Record}_{method}(%{Record}* %self, ...)
    /// - is_record = false → @hi_cls_{Class}_{method}(%hi_cls_{Class}* %self, ...)
    fn emit_receiver_method(
        &mut self,
        owner: &str,
        is_record: bool,
        method: &str,
        node: &Node,
    ) -> Result<(), String> {
        let (record, prefix, fields) = if is_record {
            (
                owner.to_string(),
                format!("hi_ext_{owner}"),
                self.records.get(owner).cloned().unwrap_or_default(),
            )
        } else {
            (
                format!("hi_cls_{owner}"),
                format!("hi_cls_{owner}"),
                self.classes.get(owner).cloned().unwrap_or_default(),
            )
        };
        let ret = self
            .method_returns
            .get(&(owner.to_string(), method.to_string()))
            .cloned()
            .unwrap_or_else(|| "i64".to_string());
        self.reset_var_types();
        self.entry_allocas.clear();
        self.ret_ty = ret.clone();
        self.indent = 1;

        let mut head = String::new();
        let mut params = vec![format!("%{record}* %self")];
        let mut param_tys: Vec<(String, String)> = Vec::new();
        for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
            let name = param.text.clone().unwrap_or_default();
            let llvm_ty = self.param_ty(param);
            param_tys.push((name.clone(), llvm_ty.clone()));
            params.push(format!("{llvm_ty} %{name}.arg"));
        }
        let _ = writeln!(head, "define {ret} @{prefix}_{method}({}) {{", params.join(", "));
        head.push_str("entry:\n");
        for (index, (field, ty)) in fields.iter().enumerate() {
            let field_ptr = self.fresh();
            let _ = writeln!(
                head,
                "  {field_ptr} = getelementptr %{record}, %{record}* %self, i32 0, i32 {index}"
            );
            let field_value = self.fresh();
            let _ = writeln!(head, "  {field_value} = load {ty}, {ty}* {field_ptr}");
            let slot = self.slot_name(&field);
            let _ = writeln!(head, "  {slot} = alloca {ty}");
            let _ = writeln!(head, "  store {ty} {field_value}, {ty}* {slot}");
            self.slots.insert(field.clone(), slot);
            if ty == "i8*" {
                self.str_vars.insert(field.clone());
            } else if ty == "double" {
                self.float_vars.insert(field.clone());
            } else if ty == "i32" {
                // Boolean 字段的槽是 i32：不登记的话方法体里读它就会按 i64 读
                self.bool_vars.insert(field.clone());
            }
        }
        for (name, llvm_ty) in &param_tys {
            self.bind_param(&mut head, name, llvm_ty);
        }
        self.register_rlist_params(node);

        let saved = std::mem::take(&mut self.buf);
        if let Some(body) = crate::eval::body_for(node) {
            self.emit_body(body, &ret)?;
        } else {
            self.line(format!("ret {ret} {}", self.zero_of(&ret)));
        }
        let body_text = std::mem::replace(&mut self.buf, saved);
        let entry = self.take_entry_allocas();
        let mut out = std::mem::take(&mut self.buf);
        out.push_str(&head);
        out.push_str(&entry);
        out.push_str(&body_text);
        out.push_str("}\n\n");
        self.buf = out;
        Ok(())
    }

    /// 类方法：define %ret @hi_cls_X_m(%hi_cls_X* %self, ...)。
    fn emit_class_method(
        &mut self,
        class: &str,
        method: &str,
        node: &Node,
    ) -> Result<(), String> {
        let record = format!("hi_cls_{class}");
        let fields = self.classes.get(class).cloned().unwrap_or_default();
        let ret = self
            .method_returns
            .get(&(class.to_string(), method.to_string()))
            .cloned()
            .unwrap_or_else(|| "i64".to_string());
        self.reset_var_types();
        self.entry_allocas.clear();
        self.ret_ty = ret.clone();
        self.indent = 1;

        let mut head = String::new();
        let mut params = vec![format!("%{record}* %self")];
        let mut param_tys: Vec<(String, String)> = Vec::new();
        for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
            let name = param.text.clone().unwrap_or_default();
            let llvm_ty = self.param_ty(param);
            param_tys.push((name.clone(), llvm_ty.clone()));
            params.push(format!("{llvm_ty} %{name}.arg"));
        }
        let _ = writeln!(
            head,
            "define {ret} @{record}_{method}({}) {{",
            params.join(", ")
        );
        head.push_str("entry:\n");
        for (index, (field, ty)) in fields.iter().enumerate() {
            let field_ptr = self.fresh();
            let _ = writeln!(
                head,
                "  {field_ptr} = getelementptr %{record}, %{record}* %self, i32 0, i32 {index}"
            );
            let field_value = self.fresh();
            let _ = writeln!(head, "  {field_value} = load {ty}, {ty}* {field_ptr}");
            let slot = self.slot_name(&field);
            let _ = writeln!(head, "  {slot} = alloca {ty}");
            let _ = writeln!(head, "  store {ty} {field_value}, {ty}* {slot}");
            self.slots.insert(field.clone(), slot);
            if ty == "i8*" {
                self.str_vars.insert(field.clone());
            } else if ty == "double" {
                self.float_vars.insert(field.clone());
            } else if ty == "i32" {
                // Boolean 字段的槽是 i32：不登记的话方法体里读它就会按 i64 读
                self.bool_vars.insert(field.clone());
            }
        }
        for (name, llvm_ty) in &param_tys {
            self.bind_param(&mut head, name, llvm_ty);
        }
        self.register_rlist_params(node);

        let saved = std::mem::take(&mut self.buf);
        if let Some(body) = crate::eval::body_for(node) {
            self.emit_body(body, &ret)?;
        } else {
            self.line(format!("ret {ret} {}", self.zero_of(&ret)));
        }
        let body_text = std::mem::replace(&mut self.buf, saved);
        let entry = self.take_entry_allocas();
        let mut out = std::mem::take(&mut self.buf);
        out.push_str(&head);
        out.push_str(&entry);
        out.push_str(&body_text);
        out.push_str("}\n\n");
        self.buf = out;
        Ok(())
    }

    /// 把非捕获 lambda 编译成全局函数，返回函数名（见 0023）。
    /// 列表字面量的元素是否全是字符串（决定用 hi_slist 还是 hi_ilist）。
    /// 轻量类型探测：只看名字与字面量，不做代码生成。
    /// 内建静态方法（Integer / Math 的纯函数）。None 表示不是内建。
    fn emit_static_call(
        &mut self,
        qualified: &str,
        node: &Node,
    ) -> Result<Option<(String, String)>, String> {
        if !matches!(
            qualified,
            "Integer.parse"
                | "Integer.tryParse"
                | "Math.abs"
                | "Math.sign"
                | "Math.round"
                | "Math.floor"
                | "Math.ceil"
                | "Math.trunc"
                | "Math.max"
                | "Math.min"
                | "Math.clamp"
                | "Math.sqrt"
                | "Math.pow"
                | "Math.isqrt"
                | "Math.gcd"
                | "Math.lcm"
                | "Math.factorial"
                | "Math.binomial"
                | "Math.powMod"
                | "Math.isPrime"
                | "Math.primes"
                | "Fs.read"
                | "Fs.write"
                | "Fs.append"
                | "Fs.exists"
                | "Fs.isFile"
                | "Fs.isDirectory"
                | "Fs.remove"
                | "Fs.list"
                | "Fs.mkdir"
                | "Fs.join"
                | "Fs.basename"
                | "Fs.dirname"
                | "Fs.extension"
                | "Fs.currentDirectory"
                | "Process.get"
                | "Process.platform"
                | "Process.architecture"
                | "Log.setLevel"
                | "Log.level"
                | "Log.enabled"
                | "Log.debug"
                | "Log.info"
                | "Log.warn"
                | "Log.error"
                | "Time.parse"
                | "Time.now"
                | "Time.duration"
                | "Time.fromUnix"
                | "DateTime.now"
                | "DateTime.parse"
                | "DateTime.fromUnix"
                | "Duration.seconds"
                | "Duration.of"
                | "Duration.parse"
                | "Map.from"
                | "Regex.compile"
                | "Json.parse"
                | "Json.of"
                | "Json.serialize"
                | "Json.equal"
                | "Json.stringify"
        ) {
            return Ok(None);
        }
        let params: Vec<&Node> = node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .collect();
        let first_expr = params.first().and_then(|p| p.children.first());
        match qualified {
            "Regex.compile" => {
                let Some(expr) = first_expr else {
                    return Err("Regex.compile 需要字符串实参".into());
                };
                let (arg, arg_ty) = self.emit_expr(expr)?;
                if arg_ty != "i8*" {
                    return Err("LLVM 后端 Regex.compile 需要字符串实参".into());
                }
                self.used_native = true;
                let flag = self.entry_alloca("i32");
                self.line(format!("store i32 0, i32* {flag}"));
                let value = self.entry_alloca("%hi_regex*");
                self.line(format!("store %hi_regex* null, %hi_regex** {value}"));
                let error = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {error}"));
                self.line(format!(
                    "call void @hi_regex_compile_ptr(i8* {arg}, i32* {flag}, %hi_regex** {value}, i8** {error})"
                ));
                let is_err = self.fresh();
                self.line(format!("{is_err} = load i32, i32* {flag}"));
                let handle = self.fresh();
                self.line(format!("{handle} = load %hi_regex*, %hi_regex** {value}"));
                let message = self.fresh();
                self.line(format!("{message} = load i8*, i8** {error}"));
                let part = self.fresh();
                self.line(format!(
                    "{part} = insertvalue %hi_regex_result zeroinitializer, i32 {is_err}, 0"
                ));
                let with_value = self.fresh();
                self.line(format!(
                    "{with_value} = insertvalue %hi_regex_result {part}, %hi_regex* {handle}, 1"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_regex_result {with_value}, i8* {message}, 2"
                ));
                Ok(Some((complete, "%hi_regex_result".to_string())))
            }
            "Json.parse" => {
                let Some(expr) = first_expr else {
                    return Err("Json.parse 需要字符串实参".into());
                };
                let (arg, arg_ty) = self.emit_expr(expr)?;
                if arg_ty != "i8*" {
                    return Err("LLVM 后端 Json.parse 需要字符串实参".into());
                }
                self.used_native = true;
                let flag = self.entry_alloca("i32");
                self.line(format!("store i32 0, i32* {flag}"));
                let value = self.entry_alloca("%hi_json*");
                self.line(format!("store %hi_json* null, %hi_json** {value}"));
                let error = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {error}"));
                let path = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {path}"));
                let position = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {position}"));
                let has_position = self.entry_alloca("i32");
                self.line(format!("store i32 0, i32* {has_position}"));
                self.line(format!(
                    "call void @hi_json_parse_ptr(i8* {arg}, i32* {flag}, %hi_json** {value}, i8** {error}, i8** {path}, i64* {position}, i32* {has_position})"
                ));
                let is_err = self.fresh();
                self.line(format!("{is_err} = load i32, i32* {flag}"));
                let handle = self.fresh();
                self.line(format!("{handle} = load %hi_json*, %hi_json** {value}"));
                let message = self.fresh();
                self.line(format!("{message} = load i8*, i8** {error}"));
                let path_value = self.fresh();
                self.line(format!("{path_value} = load i8*, i8** {path}"));
                let position_value = self.fresh();
                self.line(format!("{position_value} = load i64, i64* {position}"));
                let has_value = self.fresh();
                self.line(format!("{has_value} = load i32, i32* {has_position}"));
                let mut current = self.fresh();
                self.line(format!(
                    "{current} = insertvalue %hi_json_result zeroinitializer, i32 {is_err}, 0"
                ));
                for (index, (ty, value)) in [
                    ("%hi_json*", handle.clone()),
                    ("i8*", message.clone()),
                    ("i8*", path_value.clone()),
                    ("i64", position_value.clone()),
                    ("i32", has_value.clone()),
                ]
                .iter()
                .enumerate()
                {
                    let next = self.fresh();
                    self.line(format!(
                        "{next} = insertvalue %hi_json_result {current}, {ty} {value}, {}",
                        index + 1
                    ));
                    current = next;
                }
                Ok(Some((current, "%hi_json_result".to_string())))
            }
            "Json.of" => {
                let Some(expr) = first_expr else {
                    return Err("Json.of 需要一个值".into());
                };
                let (value, ty) = self.emit_expr(expr)?;
                let tree = self.build_json_tree(&value, &ty)?;
                Ok(Some((tree, "%hi_json*".to_string())))
            }
            "Json.serialize" => {
                let Some(expr) = first_expr else {
                    return Err("Json.serialize 需要一个值".into());
                };
                let (value, ty) = self.emit_expr(expr)?;
                self.used_native = true;
                let indent = match params.get(1).and_then(|p| p.children.first()) {
                    Some(expr) => {
                        let (code, code_ty) = self.emit_expr(expr)?;
                        if code_ty == "double" {
                            let cast = self.fresh();
                            self.line(format!("{cast} = fptosi double {code} to i64"));
                            cast
                        } else {
                            code
                        }
                    }
                    None => "0".to_string(),
                };
                let flag = self.entry_alloca("i32");
                self.line(format!("store i32 0, i32* {flag}"));
                let text = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {text}"));
                let error = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {error}"));
                let path = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {path}"));
                let position = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {position}"));
                let has_position = self.entry_alloca("i32");
                self.line(format!("store i32 0, i32* {has_position}"));
                // 不可序列化的静态类型：运行时 Err，文案与解释器一致
                let unsupported = match ty.as_str() {
                    "%hi_regex*" => Some("正则对象不能序列化为 JSON"),
                    _ => None,
                };
                if let Some(message) = unsupported {
                    let (name, len) = self.string_constant(message);
                    let pointer = self.fresh();
                    self.line(format!(
                        "{pointer} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"
                    ));
                    self.line(format!(
                        "call void @hi_json_serialize_unsupported_ptr(i32* {flag}, i8** {text}, i8** {error}, i8** {path}, i64* {position}, i32* {has_position}, i8* {pointer})"
                    ));
                } else {
                    let tree = self.build_json_tree(&value, &ty)?;
                    self.line(format!(
                        "call void @hi_json_serialize_ptr(%hi_json* {tree}, i64 {indent}, i32* {flag}, i8** {text}, i8** {error}, i8** {path}, i64* {position}, i32* {has_position})"
                    ));
                }
                let is_err = self.fresh();
                self.line(format!("{is_err} = load i32, i32* {flag}"));
                let rendered = self.fresh();
                self.line(format!("{rendered} = load i8*, i8** {text}"));
                let message = self.fresh();
                self.line(format!("{message} = load i8*, i8** {error}"));
                let path_value = self.fresh();
                self.line(format!("{path_value} = load i8*, i8** {path}"));
                let position_value = self.fresh();
                self.line(format!("{position_value} = load i64, i64* {position}"));
                let has_value = self.fresh();
                self.line(format!("{has_value} = load i32, i32* {has_position}"));
                let mut current = self.fresh();
                self.line(format!(
                    "{current} = insertvalue %hi_json_str_result zeroinitializer, i32 {is_err}, 0"
                ));
                for (index, (field_ty, field)) in [
                    ("i8*", rendered.clone()),
                    ("i8*", message.clone()),
                    ("i8*", path_value.clone()),
                    ("i64", position_value.clone()),
                    ("i32", has_value.clone()),
                ]
                .iter()
                .enumerate()
                {
                    let next = self.fresh();
                    self.line(format!(
                        "{next} = insertvalue %hi_json_str_result {current}, {field_ty} {field}, {}",
                        index + 1
                    ));
                    current = next;
                }
                Ok(Some((current, "%hi_json_str_result".to_string())))
            }
            "Json.equal" => {
                let Some(left) = first_expr else {
                    return Err("Json.equal 需要两个 Json".into());
                };
                let Some(right) = params.get(1).and_then(|p| p.children.first()) else {
                    return Err("Json.equal 需要两个 Json".into());
                };
                let (left, left_ty) = self.emit_expr(left)?;
                let (right, right_ty) = self.emit_expr(right)?;
                if left_ty != "%hi_json*" || right_ty != "%hi_json*" {
                    return Err("Json.equal 的两个实参都必须是 Json".into());
                }
                self.used_native = true;
                let result = self.fresh();
                self.line(format!(
                    "{result} = call i32 @hi_json_equal_value(%hi_json* {left}, %hi_json* {right})"
                ));
                Ok(Some((result, "i32".to_string())))
            }
            "Json.stringify" => {
                let Some(expr) = first_expr else {
                    return Err("Json.stringify 需要一个值".into());
                };
                let (value, value_ty) = self.emit_expr(expr)?;
                if value_ty != "%hi_json*" {
                    return Err(
                        "LLVM 后端的 Json.stringify 只支持 Json.parse 的产物（动态值没有静态类型）"
                            .into(),
                    );
                }
                self.used_native = true;
                let flag = self.entry_alloca("i32");
                self.line(format!("store i32 0, i32* {flag}"));
                let text = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {text}"));
                let error = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {error}"));
                self.line(format!(
                    "call void @hi_json_stringify_ptr(%hi_json* {value}, i32* {flag}, i8** {text}, i8** {error})"
                ));
                let is_err = self.fresh();
                self.line(format!("{is_err} = load i32, i32* {flag}"));
                let rendered = self.fresh();
                self.line(format!("{rendered} = load i8*, i8** {text}"));
                let message = self.fresh();
                self.line(format!("{message} = load i8*, i8** {error}"));
                let part = self.fresh();
                self.line(format!(
                    "{part} = insertvalue %hi_str_result zeroinitializer, i32 {is_err}, 0"
                ));
                let with_value = self.fresh();
                self.line(format!(
                    "{with_value} = insertvalue %hi_str_result {part}, i8* {rendered}, 1"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_str_result {with_value}, i8* {message}, 2"
                ));
                Ok(Some((complete, "%hi_str_result".to_string())))
            }
            "Time.parse" | "DateTime.parse" => {
                let Some(expr) = first_expr else {
                    return Err(format!("{qualified} 需要字符串实参"));
                };
                let (arg, arg_ty) = self.emit_expr(expr)?;
                if arg_ty != "i8*" {
                    return Err("LLVM 后端 Time.parse 需要字符串实参".into());
                }
                let len = self.fresh();
                self.line(format!("{len} = call i64 @strlen(i8* {arg})"));
                let millis = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {millis}"));
                let offset = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {offset}"));
                let err_buf = self.entry_alloca("[256 x i8]");
                let err_ptr = self.fresh();
                self.line(format!(
                    "{err_ptr} = getelementptr inbounds [256 x i8], [256 x i8]* {err_buf}, i64 0, i64 0"
                ));
                self.line(format!("store i8 0, i8* {err_ptr}"));
                let flag = self.fresh();
                self.line(format!(
                    "{flag} = call i32 @rt_time_parse(i8* {arg}, i64 {len}, i64* {millis}, i64* {offset}, i8* {err_ptr}, i64 256)"
                ));
                // 错误文本要先拷贝进轮转池：err_ptr 是整个函数共用的一块栈缓冲，
                // 同一个函数里第二次 parse 会把它覆盖掉（Err 载荷的生命周期跨语句）。
                let err_text = self.copy_to_format_pool(&err_ptr);
                let loaded_millis = self.fresh();
                self.line(format!("{loaded_millis} = load i64, i64* {millis}"));
                let loaded_offset = self.fresh();
                self.line(format!("{loaded_offset} = load i64, i64* {offset}"));
                let failed = self.fresh();
                self.line(format!("{failed} = icmp eq i32 {flag}, 0"));
                let is_err = self.fresh();
                self.line(format!("{is_err} = zext i1 {failed} to i32"));
                let datetime = self.build_datetime(&loaded_millis, &loaded_offset);
                let with_flag = self.fresh();
                self.line(format!(
                    "{with_flag} = insertvalue %hi_dt_result zeroinitializer, i32 {is_err}, 0"
                ));
                let with_value = self.fresh();
                self.line(format!(
                    "{with_value} = insertvalue %hi_dt_result {with_flag}, %hi_datetime {datetime}, 1"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_dt_result {with_value}, i8* {err_text}, 2"
                ));
                Ok(Some((complete, "%hi_dt_result".to_string())))
            }
            "Time.now" | "DateTime.now" => {
                let offset_value = match first_expr {
                    Some(expr) => {
                        let (value, ty) = self.emit_expr(expr)?;
                        if ty != "i64" {
                            self.widen(&value, &ty, "i64")?
                        } else {
                            value
                        }
                    }
                    None => "0".to_string(),
                };
                let millis = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {millis}"));
                let offset = self.entry_alloca("i64");
                self.line(format!("store i64 {offset_value}, i64* {offset}"));
                let flag = self.fresh();
                self.line(format!(
                    "{flag} = call i32 @rt_time_now(i64 {offset_value}, i64* {millis}, i64* {offset})"
                ));
                let loaded_millis = self.fresh();
                self.line(format!("{loaded_millis} = load i64, i64* {millis}"));
                let loaded_offset = self.fresh();
                self.line(format!("{loaded_offset} = load i64, i64* {offset}"));
                let datetime = self.build_datetime(&loaded_millis, &loaded_offset);
                Ok(Some((datetime, "%hi_datetime".to_string())))
            }
            // 秒 → 毫秒：越界由运行时统一失败（与解释器同一口径）
            "Time.fromUnix" | "DateTime.fromUnix" | "Duration.seconds" => {
                let Some(expr) = first_expr else {
                    return Err(format!("{qualified} 需要秒数"));
                };
                let (arg, arg_ty) = self.emit_expr(expr)?;
                let arg = if arg_ty != "i64" {
                    self.widen(&arg, &arg_ty, "i64")?
                } else {
                    arg
                };
                let millis = self.fresh();
                self.line(format!("{millis} = call i64 @hi_time_unix_millis(i64 {arg})"));
                if qualified == "Duration.seconds" {
                    let duration = self.build_duration(&millis);
                    Ok(Some((duration, "%hi_duration".to_string())))
                } else {
                    // 偏移恒为 0（UTC）：DateTime.fromUnix / Time.fromUnix
                    let datetime = self.build_datetime(&millis, "0");
                    Ok(Some((datetime, "%hi_datetime".to_string())))
                }
            }
            // Duration.of(days:hours:minutes:seconds:)：命名实参，缺省为 0
            "Duration.of" => {
                let mut values: [String; 4] = [
                    "0".to_string(),
                    "0".to_string(),
                    "0".to_string(),
                    "0".to_string(),
                ];
                for param in node
                    .children
                    .iter()
                    .skip(1)
                    .filter(|c| c.kind == NodeKind::Param)
                {
                    let Some(expr) = param.children.first() else {
                        continue;
                    };
                    let (rendered, ty) = self.emit_expr(expr)?;
                    let rendered = if ty != "i64" {
                        self.widen(&rendered, &ty, "i64")?
                    } else {
                        rendered
                    };
                    let slot = match param.text.as_deref() {
                        Some("days") => 0,
                        Some("hours") => 1,
                        Some("minutes") => 2,
                        Some("seconds") => 3,
                        other => {
                            return Err(format!(
                                "Duration.of 没有参数 {}（只有 days / hours / minutes / seconds）",
                                other.unwrap_or("")
                            ))
                        }
                    };
                    values[slot] = rendered;
                }
                let out = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {out}"));
                let flag = self.fresh();
                self.line(format!(
                    "{flag} = call i32 @rt_time_duration_of(i64 {}, i64 {}, i64 {}, i64 {}, i64* {out})",
                    values[0], values[1], values[2], values[3]
                ));
                let loaded = self.fresh();
                self.line(format!("{loaded} = load i64, i64* {out}"));
                Ok(Some((self.build_duration(&loaded), "%hi_duration".to_string())))
            }
            // Duration.parse：Result<Duration, TimeError>，载荷是 i64 毫秒
            "Duration.parse" => {
                let Some(expr) = first_expr else {
                    return Err("Duration.parse 需要字符串实参".into());
                };
                let (arg, arg_ty) = self.emit_expr(expr)?;
                if arg_ty != "i8*" {
                    return Err("LLVM 后端 Duration.parse 需要字符串实参".into());
                }
                let len = self.fresh();
                self.line(format!("{len} = call i64 @strlen(i8* {arg})"));
                let millis = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {millis}"));
                let err_buf = self.entry_alloca("[256 x i8]");
                let err_ptr = self.fresh();
                self.line(format!(
                    "{err_ptr} = getelementptr inbounds [256 x i8], [256 x i8]* {err_buf}, i64 0, i64 0"
                ));
                self.line(format!("store i8 0, i8* {err_ptr}"));
                let flag = self.fresh();
                self.line(format!(
                    "{flag} = call i32 @rt_time_parse_duration(i8* {arg}, i64 {len}, i64* {millis}, i8* {err_ptr}, i64 256)"
                ));
                let err_text = self.copy_to_format_pool(&err_ptr);
                let loaded = self.fresh();
                self.line(format!("{loaded} = load i64, i64* {millis}"));
                let failed = self.fresh();
                self.line(format!("{failed} = icmp eq i32 {flag}, 0"));
                let is_err = self.fresh();
                self.line(format!("{is_err} = zext i1 {failed} to i32"));
                let a = self.fresh();
                self.line(format!("{a} = insertvalue %hi_result zeroinitializer, i32 {is_err}, 0"));
                let b = self.fresh();
                self.line(format!("{b} = insertvalue %hi_result {a}, i64 {loaded}, 1"));
                let c = self.fresh();
                self.line(format!("{c} = insertvalue %hi_result {b}, i8* {err_text}, 2"));
                Ok(Some((c, "%hi_result".to_string())))
            }
            "Log.enabled" => {
                let Some(expr) = first_expr else {
                    return Err("Log.enabled 需要级别名".into());
                };
                let level = match expr.kind {
                    NodeKind::DotName => expr.text.clone().unwrap_or_default(),
                    NodeKind::Literal => expr
                        .text
                        .clone()
                        .unwrap_or_default()
                        .trim_matches('"')
                        .to_string(),
                    _ => {
                        return Err(
                            "LLVM 后端的 Log.enabled 只接受 .level 或字符串字面量".into()
                        )
                    }
                };
                let (name, len) = self.string_constant(&level);
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"
                ));
                let out = self.fresh();
                self.line(format!("{out} = call i32 @hi_log_enabled(i8* {pointer})"));
                Ok(Some((out, "i32".to_string())))
            }
            "Map.from" => {
                let Some(expr) = first_expr else {
                    return Err("Map.from 需要 MapEntry 列表".into());
                };
                if self.expr_type_of(expr) != "%hi_entries" {
                    return Err(
                        "LLVM 后端的 Map.from 只接受 m.entries() 或 [MapEntry(...)] 字面量"
                            .into(),
                    );
                }
                let (entries, _) = self.emit_expr(expr)?;
                let holder = self.entry_alloca("%hi_entries");
                self.line(format!("store %hi_entries {entries}, %hi_entries* {holder}"));
                let len_ptr = self.fresh();
                self.line(format!(
                    "{len_ptr} = getelementptr %hi_entries, %hi_entries* {holder}, i32 0, i32 0"
                ));
                let len_value = self.fresh();
                self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
                let keys_ptr = self.fresh();
                self.line(format!(
                    "{keys_ptr} = getelementptr %hi_entries, %hi_entries* {holder}, i32 0, i32 1"
                ));
                let keys = self.fresh();
                self.line(format!("{keys} = load i8**, i8*** {keys_ptr}"));
                let values_ptr = self.fresh();
                self.line(format!(
                    "{values_ptr} = getelementptr %hi_entries, %hi_entries* {holder}, i32 0, i32 2"
                ));
                let values = self.fresh();
                self.line(format!("{values} = load %hi_val*, %hi_val** {values_ptr}"));
                let out_len = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {out_len}"));
                let out_keys = self.entry_alloca("i8**");
                self.line(format!("store i8** null, i8*** {out_keys}"));
                let out_values = self.entry_alloca("%hi_val*");
                self.line(format!("store %hi_val* null, %hi_val** {out_values}"));
                self.line(format!(
                    "call void @hi_map_from_entries_ptr(i64 {len_value}, i8** {keys}, %hi_val* {values}, i64* {out_len}, i8*** {out_keys}, %hi_val** {out_values})"
                ));
                let n = self.fresh();
                self.line(format!("{n} = load i64, i64* {out_len}"));
                let k = self.fresh();
                self.line(format!("{k} = load i8**, i8*** {out_keys}"));
                let v = self.fresh();
                self.line(format!("{v} = load %hi_val*, %hi_val** {out_values}"));
                let with_len = self.fresh();
                self.line(format!("{with_len} = insertvalue %hi_map undef, i64 {n}, 0"));
                let with_keys = self.fresh();
                self.line(format!(
                    "{with_keys} = insertvalue %hi_map {with_len}, i8** {k}, 1"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_map {with_keys}, i64* {v}, 2"
                ));
                Ok(Some((complete, "%hi_map".to_string())))
            }
            "Time.duration" => {
                let Some(unit_expr) = first_expr else {
                    return Err("Time.duration 需要单位".into());
                };
                if unit_expr.kind != NodeKind::Literal {
                    return Err("LLVM 后端的 Time.duration 单位必须是字符串字面量".into());
                }
                let unit_text = unit_expr.text.clone().unwrap_or_default();
                let unit = unit_text.trim_start_matches('"').trim_end_matches('"');
                let Some(code) = crate::time::duration_unit_code(unit) else {
                    return Err("Time.duration 的单位只能是 ms/s/m/h/d".into());
                };
                let amount = match params.get(1).and_then(|p| p.children.first()) {
                    Some(expr) => {
                        let (value, ty) = self.emit_expr(expr)?;
                        if ty != "i64" {
                            self.widen(&value, &ty, "i64")?
                        } else {
                            value
                        }
                    }
                    None => "0".to_string(),
                };
                let out = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {out}"));
                let flag = self.fresh();
                self.line(format!(
                    "{flag} = call i32 @rt_time_duration(i32 {code}, i64 {amount}, i64* {out})"
                ));
                let loaded = self.fresh();
                self.line(format!("{loaded} = load i64, i64* {out}"));
                let duration = self.build_duration(&loaded);
                Ok(Some((duration, "%hi_duration".to_string())))
            }
            "Integer.parse" => {
                let Some(expr) = first_expr else {
                    return Err("Integer.parse 需要实参".into());
                };
                let (arg, arg_ty) = self.emit_expr(expr)?;
                if arg_ty != "i8*" {
                    return Err("LLVM 后端 Integer.parse 需要字符串实参".into());
                }
                let flag = self.entry_alloca("i32");
                self.line(format!("store i32 0, i32* {flag}"));
                let value = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {value}"));
                let error = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {error}"));
                self.line(format!(
                    "call void @hi_parse_int_result_ptr(i8* {arg}, i32* {flag}, i64* {value}, i8** {error})"
                ));
                let loaded_flag = self.fresh();
                self.line(format!("{loaded_flag} = load i32, i32* {flag}"));
                let loaded_value = self.fresh();
                self.line(format!("{loaded_value} = load i64, i64* {value}"));
                let loaded_error = self.fresh();
                self.line(format!("{loaded_error} = load i8*, i8** {error}"));
                let with_flag = self.fresh();
                self.line(format!(
                    "{with_flag} = insertvalue %hi_result zeroinitializer, i32 {loaded_flag}, 0"
                ));
                let with_value = self.fresh();
                self.line(format!(
                    "{with_value} = insertvalue %hi_result {with_flag}, i64 {loaded_value}, 1"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_result {with_value}, i8* {loaded_error}, 2"
                ));
                Ok(Some((complete, "%hi_result".to_string())))
            }
            "Integer.tryParse" => {
                let Some(expr) = first_expr else {
                    return Err("Integer.tryParse 需要实参".into());
                };
                let (arg, arg_ty) = self.emit_expr(expr)?;
                if arg_ty != "i8*" {
                    return Err("LLVM 后端 Integer.tryParse 需要字符串实参".into());
                }
                let has = self.entry_alloca("i32");
                self.line(format!("store i32 0, i32* {has}"));
                let value = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {value}"));
                self.line(format!(
                    "call void @hi_parse_int_opt_ptr(i8* {arg}, i32* {has}, i64* {value})"
                ));
                let loaded_has = self.fresh();
                self.line(format!("{loaded_has} = load i32, i32* {has}"));
                let loaded_value = self.fresh();
                self.line(format!("{loaded_value} = load i64, i64* {value}"));
                let with_has = self.fresh();
                self.line(format!(
                    "{with_has} = insertvalue %hi_opt_int zeroinitializer, i32 {loaded_has}, 0"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_opt_int {with_has}, i64 {loaded_value}, 1"
                ));
                Ok(Some((complete, "%hi_opt_int".to_string())))
            }
            "Math.abs" => {
                let Some(expr) = first_expr else {
                    return Err("Math.abs 需要数值".into());
                };
                let (arg, ty) = self.emit_expr(expr)?;
                match ty.as_str() {
                    "i64" => {
                        let out = self.fresh();
                        self.line(format!("{out} = call i64 @hi_math_abs_int(i64 {arg})"));
                        Ok(Some((out, "i64".to_string())))
                    }
                    "double" => {
                        let out = self.fresh();
                        self.line(format!(
                            "{out} = call double @hi_math_abs_float(double {arg})"
                        ));
                        Ok(Some((out, "double".to_string())))
                    }
                    _ => Err("LLVM 后端 Math.abs 需要数值".into()),
                }
            }
            "Math.round" => {
                let Some(expr) = first_expr else {
                    return Err("Math.round 需要数值".into());
                };
                let (arg, ty) = self.emit_expr(expr)?;
                match ty.as_str() {
                    "i64" => Ok(Some((arg, "i64".to_string()))),
                    "double" => {
                        let out = self.fresh();
                        self.line(format!(
                            "{out} = call i64 @hi_math_round_float(double {arg})"
                        ));
                        Ok(Some((out, "i64".to_string())))
                    }
                    _ => Err("LLVM 后端 Math.round 需要数值".into()),
                }
            }
            "Math.max" | "Math.min" => {
                // 两个标量；混合类型提升成 double（聚合在 list / iter）
                let nodes: Vec<&Node> = params
                    .iter()
                    .filter_map(|p| p.children.first())
                    .collect();
                if nodes.len() != 2 {
                    return Err("Math.max/min 需要两个数值".into());
                }
                let mut float = false;
                for expr in &nodes {
                    match self.expr_type_of(expr).as_str() {
                        "i64" => {}
                        "double" => float = true,
                        _ => return Err("LLVM 后端 Math.max/min 需要数值".into()),
                    }
                }
                let common = if float { "double" } else { "i64" };
                let a = self.emit_numeric_arg(nodes[0], common)?;
                let b = self.emit_numeric_arg(nodes[1], common)?;
                let (compare, pick) = match (qualified == "Math.max", float) {
                    (true, true) => ("fcmp oge", "select"),
                    (true, false) => ("icmp sge", "select"),
                    (false, true) => ("fcmp ole", "select"),
                    (false, false) => ("icmp sle", "select"),
                };
                let hit = self.fresh();
                self.line(format!("{hit} = {compare} {common} {a}, {b}"));
                let out = self.fresh();
                self.line(format!(
                    "{out} = {pick} i1 {hit}, {common} {a}, {common} {b}"
                ));
                Ok(Some((out, common.to_string())))
            }
            "Math.sign" => {
                let Some(expr) = first_expr else {
                    return Err("Math.sign 需要数值".into());
                };
                let ty = self.expr_type_of(expr);
                let arg = self.emit_numeric_arg(expr, &ty)?;
                let call = if ty == "double" {
                    "hi_math_sign_float"
                } else {
                    "hi_math_sign_int"
                };
                let out = self.fresh();
                self.line(format!("{out} = call i64 @{call}({ty} {arg})"));
                Ok(Some((out, "i64".to_string())))
            }
            "Math.floor" | "Math.ceil" | "Math.trunc" => {
                let Some(expr) = first_expr else {
                    return Err(format!("{qualified} 需要数值"));
                };
                let ty = self.expr_type_of(expr);
                if ty == "double" {
                    let arg = self.emit_numeric_arg(expr, "double")?;
                    let runtime = match qualified {
                        "Math.floor" => "hi_math_floor_float",
                        "Math.ceil" => "hi_math_ceil_float",
                        _ => "hi_math_trunc_float",
                    };
                    let out = self.fresh();
                    self.line(format!("{out} = call i64 @{runtime}(double {arg})"));
                    Ok(Some((out, "i64".to_string())))
                } else {
                    let arg = self.emit_numeric_arg(expr, "i64")?;
                    Ok(Some((arg, "i64".to_string())))
                }
            }
            "Math.clamp" => {
                let (Some(x), Some(lo), Some(hi)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                    params.get(2).and_then(|p| p.children.first()),
                ) else {
                    return Err("Math.clamp 需要三个数值".into());
                };
                let float = [x, lo, hi]
                    .iter()
                    .any(|expr| self.expr_type_of(expr) == "double");
                let common = if float { "double" } else { "i64" };
                let x = self.emit_numeric_arg(x, common)?;
                let lo = self.emit_numeric_arg(lo, common)?;
                let hi = self.emit_numeric_arg(hi, common)?;
                let line = self.token_line(node.start);
                let out = self.fresh();
                let runtime = if float {
                    self.line(format!(
                        "{out} = call double @hi_math_clamp_float(double {x}, double {lo}, double {hi}, i64 {line})"
                    ));
                    "double"
                } else {
                    self.line(format!(
                        "{out} = call i64 @hi_math_clamp_int(i64 {x}, i64 {lo}, i64 {hi}, i64 {line})"
                    ));
                    "i64"
                };
                Ok(Some((out, runtime.to_string())))
            }
            "Math.sqrt" => {
                let Some(expr) = first_expr else {
                    return Err("Math.sqrt 需要数值".into());
                };
                let arg = self.emit_numeric_arg(expr, "double")?;
                let (flag, _value, error) = self.alloc_three();
                let value = self.entry_alloca("double");
                self.line(format!("store double 0.0, double* {value}"));
                self.line(format!(
                    "call void @hi_math_sqrt_ptr(double {arg}, i32* {flag}, double* {value}, i8** {error})"
                ));
                let complete = self.build_float_result(&flag, &value, &error);
                Ok(Some((complete, "%hi_fresult".to_string())))
            }
            "Math.pow" => {
                let (Some(base), Some(exp)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                ) else {
                    return Err("Math.pow 需要两个数值".into());
                };
                let base = self.emit_numeric_arg(base, "double")?;
                let exp = self.emit_numeric_arg(exp, "double")?;
                let out = self.fresh();
                self.line(format!("{out} = call double @pow(double {base}, double {exp})"));
                Ok(Some((out, "double".to_string())))
            }
            "Math.isqrt" => {
                let Some(expr) = first_expr else {
                    return Err("Math.isqrt 需要整数".into());
                };
                let arg = self.emit_numeric_arg(expr, "i64")?;
                let (flag, value, error) = self.alloc_three();
                self.line(format!(
                    "call void @hi_math_isqrt_ptr(i64 {arg}, i32* {flag}, i64* {value}, i8** {error})"
                ));
                let complete = self.build_int_result(&flag, &value, &error);
                Ok(Some((complete, "%hi_result".to_string())))
            }
            "Math.gcd" | "Math.lcm" => {
                let (Some(a), Some(b)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                ) else {
                    return Err("Math.gcd/lcm 需要两个整数".into());
                };
                let a = self.emit_numeric_arg(a, "i64")?;
                let b = self.emit_numeric_arg(b, "i64")?;
                let out = self.fresh();
                if qualified == "Math.gcd" {
                    self.line(format!("{out} = call i64 @hi_math_gcd(i64 {a}, i64 {b})"));
                } else {
                    let line = self.token_line(node.start);
                    self.line(format!(
                        "{out} = call i64 @hi_math_lcm(i64 {a}, i64 {b}, i64 {line})"
                    ));
                }
                Ok(Some((out, "i64".to_string())))
            }
            "Math.factorial" => {
                let Some(expr) = first_expr else {
                    return Err("Math.factorial 需要整数".into());
                };
                let arg = self.emit_numeric_arg(expr, "i64")?;
                let (flag, value, error) = self.alloc_three();
                self.line(format!(
                    "call void @hi_math_factorial_ptr(i64 {arg}, i32* {flag}, i64* {value}, i8** {error})"
                ));
                let complete = self.build_int_result(&flag, &value, &error);
                Ok(Some((complete, "%hi_result".to_string())))
            }
            "Math.binomial" => {
                let (Some(n), Some(k)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                ) else {
                    return Err("Math.binomial 需要整数".into());
                };
                let n = self.emit_numeric_arg(n, "i64")?;
                let k = self.emit_numeric_arg(k, "i64")?;
                let (flag, value, error) = self.alloc_three();
                self.line(format!(
                    "call void @hi_math_binomial_ptr(i64 {n}, i64 {k}, i32* {flag}, i64* {value}, i8** {error})"
                ));
                let complete = self.build_int_result(&flag, &value, &error);
                Ok(Some((complete, "%hi_result".to_string())))
            }
            "Math.powMod" => {
                let (Some(base), Some(exp), Some(modulus)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                    params.get(2).and_then(|p| p.children.first()),
                ) else {
                    return Err("Math.powMod 需要三个整数".into());
                };
                let base = self.emit_numeric_arg(base, "i64")?;
                let exp = self.emit_numeric_arg(exp, "i64")?;
                let modulus = self.emit_numeric_arg(modulus, "i64")?;
                let (flag, value, error) = self.alloc_three();
                self.line(format!(
                    "call void @hi_math_pow_mod_ptr(i64 {base}, i64 {exp}, i64 {modulus}, i32* {flag}, i64* {value}, i8** {error})"
                ));
                let complete = self.build_int_result(&flag, &value, &error);
                Ok(Some((complete, "%hi_result".to_string())))
            }
            "Math.isPrime" => {
                let Some(expr) = first_expr else {
                    return Err("Math.isPrime 需要整数".into());
                };
                let arg = self.emit_numeric_arg(expr, "i64")?;
                let raw = self.fresh();
                self.line(format!("{raw} = call i64 @hi_math_is_prime(i64 {arg})"));
                let flag = self.fresh();
                self.line(format!("{flag} = icmp ne i64 {raw}, 0"));
                let out = self.fresh();
                self.line(format!("{out} = zext i1 {flag} to i32"));
                Ok(Some((out, "i32".to_string())))
            }
            "Math.primes" => {
                let Some(expr) = first_expr else {
                    return Err("Math.primes 需要整数".into());
                };
                let arg = self.emit_numeric_arg(expr, "i64")?;
                let len = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {len}"));
                let items = self.fresh();
                self.line(format!(
                    "{items} = call i64* @hi_math_primes_ptr(i64 {arg}, i64* {len})"
                ));
                let loaded_len = self.fresh();
                self.line(format!("{loaded_len} = load i64, i64* {len}"));
                let with_len = self.fresh();
                self.line(format!(
                    "{with_len} = insertvalue %hi_ilist undef, i64 {loaded_len}, 0"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_ilist {with_len}, i64* {items}, 1"
                ));
                Ok(Some((complete, "%hi_ilist".to_string())))
            }
            "Fs.read" => {
                let Some(expr) = first_expr else {
                    return Err("Fs.read 需要路径字符串".into());
                };
                let (arg, ty) = self.emit_expr(expr)?;
                if ty != "i8*" {
                    return Err("LLVM 后端 Fs.read 需要字符串实参".into());
                }
                let (flag, value, error) = self.alloc_three();
                self.line(format!(
                    "call void @hi_fs_read_ptr(i8* {arg}, i32* {flag}, i8** {value}, i8** {error})"
                ));
                let complete = self.build_str_result(&flag, &value, &error);
                Ok(Some((complete, "%hi_str_result".to_string())))
            }
            "Fs.write" | "Fs.append" => {
                let (Some(path), Some(text)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                ) else {
                    return Err(format!("{qualified} 需要路径与文本"));
                };
                let (path, path_ty) = self.emit_expr(path)?;
                let (text, text_ty) = self.emit_expr(text)?;
                if path_ty != "i8*" || text_ty != "i8*" {
                    return Err(format!("LLVM 后端 {qualified} 需要字符串实参"));
                }
                let (flag, _value, error) = self.alloc_three();
                let call = if qualified == "Fs.write" {
                    "hi_fs_write_ptr"
                } else {
                    "hi_fs_append_ptr"
                };
                self.line(format!(
                    "call void @{call}(i8* {path}, i8* {text}, i32* {flag}, i8** {error})"
                ));
                let complete = self.build_unit_result(&flag, &error);
                Ok(Some((complete, "%hi_result".to_string())))
            }
            "Fs.mkdir" | "Fs.remove" => {
                let Some(path) = first_expr else {
                    return Err(format!("{qualified} 需要路径"));
                };
                let (path, path_ty) = self.emit_expr(path)?;
                if path_ty != "i8*" {
                    return Err(format!("LLVM 后端 {qualified} 需要字符串实参"));
                }
                let (flag, _value, error) = self.alloc_three();
                let call = if qualified == "Fs.mkdir" {
                    "hi_fs_mkdir_ptr"
                } else {
                    "hi_fs_remove_ptr"
                };
                self.line(format!(
                    "call void @{call}(i8* {path}, i32* {flag}, i8** {error})"
                ));
                let complete = self.build_unit_result(&flag, &error);
                Ok(Some((complete, "%hi_result".to_string())))
            }
            "Fs.exists" | "Fs.isFile" | "Fs.isDirectory" => {
                let Some(path) = first_expr else {
                    return Err(format!("{qualified} 需要路径"));
                };
                let (path, path_ty) = self.emit_expr(path)?;
                if path_ty != "i8*" {
                    return Err(format!("LLVM 后端 {qualified} 需要字符串实参"));
                }
                let call = match qualified {
                    "Fs.exists" => "hi_fs_exists",
                    "Fs.isFile" => "hi_fs_is_file",
                    _ => "hi_fs_is_directory",
                };
                let out = self.fresh();
                self.line(format!("{out} = call i32 @{call}(i8* {path})"));
                Ok(Some((out, "i32".to_string())))
            }
            "Fs.list" => {
                let Some(path) = first_expr else {
                    return Err("Fs.list 需要路径".into());
                };
                let (path, path_ty) = self.emit_expr(path)?;
                if path_ty != "i8*" {
                    return Err("LLVM 后端 Fs.list 需要字符串实参".into());
                }
                let flag = self.entry_alloca("i32");
                self.line(format!("store i32 0, i32* {flag}"));
                let len = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {len}"));
                let items = self.entry_alloca("i8**");
                self.line(format!("store i8** null, i8*** {items}"));
                let error = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {error}"));
                self.line(format!(
                    "call void @hi_fs_list_ptr(i8* {path}, i32* {flag}, i64* {len}, i8*** {items}, i8** {error})"
                ));
                let complete = self.build_slist_result(&flag, &len, &items, &error);
                Ok(Some((complete, "%hi_slist_result".to_string())))
            }
            "Fs.basename" | "Fs.dirname" | "Fs.extension" | "Fs.currentDirectory" => {
                let call = match qualified {
                    "Fs.basename" => "hi_fs_basename",
                    "Fs.dirname" => "hi_fs_dirname",
                    "Fs.extension" => "hi_fs_extension",
                    _ => "hi_fs_current_directory",
                };
                if qualified == "Fs.currentDirectory" {
                    let out = self.fresh();
                    self.line(format!("{out} = call i8* @{call}()"));
                    return Ok(Some((out, "i8*".to_string())));
                }
                let Some(path) = first_expr else {
                    return Err(format!("{qualified} 需要路径"));
                };
                let (path, path_ty) = self.emit_expr(path)?;
                if path_ty != "i8*" {
                    return Err(format!("LLVM 后端 {qualified} 需要字符串实参"));
                }
                let out = self.fresh();
                self.line(format!("{out} = call i8* @{call}(i8* {path})"));
                Ok(Some((out, "i8*".to_string())))
            }
            "Fs.join" => {
                let (Some(a), Some(b)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                ) else {
                    return Err("Fs.join 需要两个字符串".into());
                };
                let (a, a_ty) = self.emit_expr(a)?;
                let (b, b_ty) = self.emit_expr(b)?;
                if a_ty != "i8*" || b_ty != "i8*" {
                    return Err("LLVM 后端 Fs.join 需要字符串实参".into());
                }
                let out = self.fresh();
                self.line(format!("{out} = call i8* @hi_fs_join(i8* {a}, i8* {b})"));
                Ok(Some((out, "i8*".to_string())))
            }
            "Process.platform" => {
                let out = self.fresh();
                self.line(format!("{out} = call i8* @hi_platform()"));
                Ok(Some((out, "i8*".to_string())))
            }
            "Process.architecture" => {
                let (name, _) = self.string_constant(std::env::consts::ARCH);
                Ok(Some((name, "i8*".to_string())))
            }
            "Process.get" => {
                let Some(name) = first_expr else {
                    return Err("Process.get 需要变量名".into());
                };
                let (name, name_ty) = self.emit_expr(name)?;
                if name_ty != "i8*" {
                    return Err("LLVM 后端 Process.get 需要字符串实参".into());
                }
                let has = self.entry_alloca("i32");
                self.line(format!("store i32 0, i32* {has}"));
                let value = self.entry_alloca("i8*");
                self.line(format!("store i8* null, i8** {value}"));
                self.line(format!(
                    "call void @hi_env_get_ptr(i8* {name}, i32* {has}, i8** {value})"
                ));
                let loaded_has = self.fresh();
                self.line(format!("{loaded_has} = load i32, i32* {has}"));
                let loaded_value = self.fresh();
                self.line(format!("{loaded_value} = load i8*, i8** {value}"));
                let with_has = self.fresh();
                self.line(format!(
                    "{with_has} = insertvalue %hi_opt_str undef, i32 {loaded_has}, 0"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_opt_str {with_has}, i8* {loaded_value}, 1"
                ));
                Ok(Some((complete, "%hi_opt_str".to_string())))
            }
            "Log.level" => {
                let out = self.fresh();
                self.line(format!("{out} = call i8* @hi_log_level()"));
                Ok(Some((out, "i8*".to_string())))
            }
            // 签名是 -> None：未知级别只能在语句位置抛运行时错误，
            // 返回 Err 会被丢掉、让 setLevel(.nope) 悄悄无效（见 0015「未知级别」）。
            "Log.setLevel" => {
                let Some(name) = first_expr else {
                    return Err("Log.setLevel 需要级别名".into());
                };
                let (name, name_ty) = self.emit_expr(name)?;
                if name_ty != "i8*" {
                    return Err("LLVM 后端 Log.setLevel 需要字符串实参".into());
                }
                let line = self.token_line(node.start);
                self.line(format!(
                    "call void @hi_log_set_level_at(i8* {name}, i64 {line})"
                ));
                Ok(Some(("0".to_string(), "void".to_string())))
            }
            "Log.debug" | "Log.info" | "Log.warn" | "Log.error" => {
                let level = qualified.trim_start_matches("Log.");
                let message = match first_expr {
                    Some(expr) => {
                        let (value, ty) = self.emit_expr(expr)?;
                        if ty != "i8*" {
                            return Err("LLVM 后端 Log 的消息需要字符串".into());
                        }
                        value
                    }
                    None => "null".to_string(),
                };
                let fields = params.get(1).and_then(|p| p.children.first());
                Ok(Some(self.emit_log_write_parts(level, message, fields)?))
            }
            // Logger 是「固定字段 + log 方法」的派生值，LogSink 是动态派发对象：
            // 两者都依赖解释器的记录/接口表示，原生后端没有对应物（见 log.md「原生后端边界」）。
            "Log.bind" | "Log.attach" => Err(crate::cbackend::unsupported_log_api(
                "LLVM 后端",
                qualified.trim_start_matches("Log."),
            )),
            _ => Ok(None),
        }
    }

    /// 一条日志的 IR：级别名是**生成期常量**，消息与字段在运行期求值。
    fn emit_log_write_parts(
        &mut self,
        level: &str,
        message: String,
        fields: Option<&Node>,
    ) -> Result<(String, String), String> {
        let (level_name, _) = self.string_constant(level);
        let mut count = 0usize;
        let mut keys_ptr = "null".to_string();
        let mut values_ptr = "null".to_string();
        if let Some(fields) = fields {
            if fields.kind == NodeKind::Map {
                let mut keys = Vec::new();
                let mut values = Vec::new();
                for entry in &fields.children {
                    if entry.kind != NodeKind::Binary || entry.children.len() < 2 {
                        continue;
                    }
                    let (key, key_ty) = self.emit_expr(&entry.children[0])?;
                    if key_ty != "i8*" {
                        return Err("LLVM 后端 Log 的字段名需要字符串".into());
                    }
                    let (value, ty) = self.emit_expr(&entry.children[1])?;
                    let rendered = match ty.as_str() {
                        "i8*" => value,
                        "double" => {
                            let out = self.fresh();
                            self.line(format!(
                                "{out} = call i8* @hi_text_float(double {value})"
                            ));
                            out
                        }
                        // Json 字段值按人读文本渲染（与解释器 Value::Json Display 一致）
                        "%hi_json*" => {
                            let out = self.fresh();
                            self.line(format!(
                                "{out} = call i8* @hi_json_display_text(%hi_json* {value})"
                            ));
                            out
                        }
                        _ => {
                            let widened = if ty != "i64" {
                                self.widen(&value, &ty, "i64")?
                            } else {
                                value
                            };
                            let out = self.fresh();
                            self.line(format!(
                                "{out} = call i8* @hi_text_int(i64 {widened})"
                            ));
                            out
                        }
                    };
                    keys.push(key);
                    values.push(rendered);
                }
                count = keys.len();
                if count > 0 {
                    keys_ptr = self.stack_str_array(&keys);
                    values_ptr = self.stack_str_array(&values);
                }
            }
        }
        let out = self.fresh();
        self.line(format!(
            "{out} = call i64 @hi_log_write(i8* {level_name}, i8* {message}, i64 {count}, i8** {keys_ptr}, i8** {values_ptr})"
        ));
        Ok((out, "i64".to_string()))
    }

    /// 自由函数 `log(message, level = .info, fields = {})`：级别是第 2 个实参。
    ///
    /// 与 `Log.<level>` 共用同一条落地；级别必须是字面量（`.info` / `"info"`），
    /// 原生后端在生成期就把级别名写进 IR。
    fn emit_log_free(&mut self, node: &Node) -> Result<(String, String), String> {
        let params: Vec<&Node> = node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .collect();
        let level = match params.get(1).and_then(|p| p.children.first()) {
            Some(expr) => Self::log_level_literal(expr).ok_or_else(|| {
                "LLVM 后端的自由函数 log 只接受字面量级别（.info 或 \"info\"）".to_string()
            })?,
            None => "info".to_string(),
        };
        let message = match params.first().and_then(|p| p.children.first()) {
            Some(expr) => {
                let (value, ty) = self.emit_expr(expr)?;
                if ty != "i8*" {
                    return Err("LLVM 后端 Log 的消息需要字符串".into());
                }
                value
            }
            None => "null".to_string(),
        };
        let fields = params.get(2).and_then(|p| p.children.first());
        self.emit_log_write_parts(&level, message, fields)
    }

    /// 级别实参的字面形态：`.info`（DotName）或 `"info"`（字符串字面量）。
    fn log_level_literal(expr: &Node) -> Option<String> {
        match expr.kind {
            NodeKind::DotName => expr.text.clone(),
            NodeKind::Literal => expr
                .text
                .clone()
                .map(|text| text.trim_matches('"').to_string()),
            _ => None,
        }
    }

    /// 从 `%hi_datetime` 值里取 (millis, offset)。
    fn datetime_parts(&mut self, value: &str) -> (String, String) {
        let holder = self.entry_alloca("%hi_datetime");
        self.line(format!("store %hi_datetime {value}, %hi_datetime* {holder}"));
        let millis_ptr = self.fresh();
        self.line(format!(
            "{millis_ptr} = getelementptr %hi_datetime, %hi_datetime* {holder}, i32 0, i32 0"
        ));
        let millis = self.fresh();
        self.line(format!("{millis} = load i64, i64* {millis_ptr}"));
        let offset_ptr = self.fresh();
        self.line(format!(
            "{offset_ptr} = getelementptr %hi_datetime, %hi_datetime* {holder}, i32 0, i32 1"
        ));
        let offset = self.fresh();
        self.line(format!("{offset} = load i64, i64* {offset_ptr}"));
        (millis, offset)
    }

    fn build_datetime(&mut self, millis: &str, offset: &str) -> String {
        let first = self.fresh();
        self.line(format!("{first} = insertvalue %hi_datetime undef, i64 {millis}, 0"));
        let complete = self.fresh();
        self.line(format!("{complete} = insertvalue %hi_datetime {first}, i64 {offset}, 1"));
        complete
    }

    fn build_duration(&mut self, millis: &str) -> String {
        let complete = self.fresh();
        self.line(format!("{complete} = insertvalue %hi_duration undef, i64 {millis}, 0"));
        complete
    }

    fn duration_millis(&mut self, value: &str) -> String {
        let holder = self.entry_alloca("%hi_duration");
        self.line(format!("store %hi_duration {value}, %hi_duration* {holder}"));
        let ptr = self.fresh();
        self.line(format!(
            "{ptr} = getelementptr %hi_duration, %hi_duration* {holder}, i32 0, i32 0"
        ));
        let millis = self.fresh();
        self.line(format!("{millis} = load i64, i64* {ptr}"));
        millis
    }

    fn datetime_part(&mut self, millis: &str, offset: &str, part: i32) -> String {
        let out = self.fresh();
        self.line(format!(
            "{out} = call i64 @rt_time_part(i64 {millis}, i64 {offset}, i32 {part})"
        ));
        out
    }

    /// 取方法的**选项名实参**（`.year` 这类 DotName）：选项是闭合集合的名字，
    /// 不能当普通表达式求值，因此单独从节点文本里读。
    fn option_name(&self, node: &Node, method: &str) -> Result<String, String> {
        let option = node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .filter_map(|p| p.children.first())
            .filter_map(|expr| expr.text.clone())
            .next()
            .ok_or_else(|| format!("{method} 需要一个选项实参（如 .day）"))?;
        Ok(option
            .trim_start_matches('.')
            .trim_start_matches('?')
            .to_string())
    }

    fn emit_datetime_method(
        &mut self,
        receiver: &Node,
        method: &str,
        node: &Node,
    ) -> Result<(String, String), String> {
        let (value, _) = self.emit_expr(receiver)?;
        let (millis, offset) = self.datetime_parts(&value);
        let param = |index: usize| {
            node.children
                .iter()
                .skip(1)
                .filter(|c| c.kind == NodeKind::Param)
                .filter_map(|p| p.children.first())
                .nth(index)
        };
        match method {
            // toIso(zulu: Boolean = false)：zulu 为真时走 FORMAT_ISO_Z（UTC 写 Z）
            "toIso" => {
                let kind = match param(0) {
                    Some(expr) => {
                        let (value, ty) = self.emit_expr(expr)?;
                        let value = if ty == "i32" {
                            value
                        } else {
                            self.widen(&value, &ty, "i32")?
                        };
                        let nonzero = self.fresh();
                        self.line(format!("{nonzero} = icmp ne i32 {value}, 0"));
                        let selected = self.fresh();
                        self.line(format!(
                            "{selected} = select i1 {nonzero}, i32 {}, i32 {}",
                            crate::time::FORMAT_ISO_Z,
                            crate::time::FORMAT_ISO
                        ));
                        selected
                    }
                    None => crate::time::FORMAT_ISO.to_string(),
                };
                let buffer = self.entry_alloca("[64 x i8]");
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr inbounds [64 x i8], [64 x i8]* {buffer}, i64 0, i64 0"
                ));
                let written = self.fresh();
                self.line(format!(
                    "{written} = call i64 @rt_time_format(i64 {millis}, i64 {offset}, i32 {kind}, i8* {pointer}, i64 64)"
                ));
                let _ = written;
                let text = self.copy_to_format_pool(&pointer);
                Ok((text, "i8*".to_string()))
            }
            "toDate" | "toTime" => {
                let kind = match method {
                    "toDate" => crate::time::FORMAT_DATE,
                    _ => crate::time::FORMAT_TIME,
                };
                let buffer = self.entry_alloca("[64 x i8]");
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr inbounds [64 x i8], [64 x i8]* {buffer}, i64 0, i64 0"
                ));
                let written = self.fresh();
                self.line(format!(
                    "{written} = call i64 @rt_time_format(i64 {millis}, i64 {offset}, i32 {kind}, i8* {pointer}, i64 64)"
                ));
                let _ = written;
                let text = self.copy_to_format_pool(&pointer);
                Ok((text, "i8*".to_string()))
            }
            "year" => Ok((
                self.datetime_part(&millis, &offset, crate::time::PART_YEAR),
                "i64".to_string(),
            )),
            "month" => Ok((
                self.datetime_part(&millis, &offset, crate::time::PART_MONTH),
                "i64".to_string(),
            )),
            "day" => Ok((
                self.datetime_part(&millis, &offset, crate::time::PART_DAY),
                "i64".to_string(),
            )),
            "hour" => Ok((
                self.datetime_part(&millis, &offset, crate::time::PART_HOUR),
                "i64".to_string(),
            )),
            "minute" => Ok((
                self.datetime_part(&millis, &offset, crate::time::PART_MINUTE),
                "i64".to_string(),
            )),
            "second" => Ok((
                self.datetime_part(&millis, &offset, crate::time::PART_SECOND),
                "i64".to_string(),
            )),
            "weekday" => Ok((
                self.datetime_part(&millis, &offset, crate::time::PART_WEEKDAY),
                "i64".to_string(),
            )),
            "unixMillis" => Ok((millis, "i64".to_string())),
            // t.unix：整秒属性（不带括号）
            "unix" => {
                let secs = self.fresh();
                self.line(format!(
                    "{secs} = sdiv i64 {millis}, 1000"
                ));
                let negative = self.fresh();
                self.line(format!("{negative} = icmp slt i64 {millis}, 0"));
                let remainder = self.fresh();
                self.line(format!("{remainder} = srem i64 {millis}, 1000"));
                let adjust = self.fresh();
                self.line(format!("{adjust} = icmp ne i64 {remainder}, 0"));
                let both = self.fresh();
                self.line(format!("{both} = and i1 {negative}, {adjust}"));
                let delta = self.fresh();
                self.line(format!("{delta} = select i1 {both}, i64 -1, i64 0"));
                let out = self.fresh();
                self.line(format!("{out} = add i64 {secs}, {delta}"));
                Ok((out, "i64".to_string()))
            }
            // t.part(.field)：选项名 → ABI 编号
            "part" => {
                let option = self.option_name(node, method)?;
                let code = match option.as_str() {
                    "year" => crate::time::PART_YEAR,
                    "month" => crate::time::PART_MONTH,
                    "day" => crate::time::PART_DAY,
                    "hour" => crate::time::PART_HOUR,
                    "minute" => crate::time::PART_MINUTE,
                    "second" => crate::time::PART_SECOND,
                    "weekday" => crate::time::PART_WEEKDAY,
                    other => {
                        return Err(format!(
                            "part 不认识 .{other}（只支持 .year / .month / .day / .hour / .minute / .second / .weekday）"
                        ))
                    }
                };
                Ok((
                    self.datetime_part(&millis, &offset, code),
                    "i64".to_string(),
                ))
            }
            // t.truncate(.unit)：截断到单位边界，偏移不变
            "truncate" => {
                let option = self.option_name(node, method)?;
                let Some(unit) = crate::time::truncate_unit_code(&option) else {
                    return Err(format!(
                        "truncate 不认识 .{option}（只支持 .day / .hour / .minute / .second）"
                    ));
                };
                let out = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {out}"));
                let flag = self.fresh();
                self.line(format!(
                    "{flag} = call i32 @rt_time_truncate(i64 {millis}, i64 {offset}, i32 {unit}, i64* {out})"
                ));
                let loaded = self.fresh();
                self.line(format!("{loaded} = load i64, i64* {out}"));
                Ok((
                    self.build_datetime(&loaded, &offset),
                    "%hi_datetime".to_string(),
                ))
            }
            // value.format(pattern)：pattern 是运行时字符串，交给同一份记号实现
            "format" => {
                let Some(arg) = param(0) else {
                    return Err("DateTime.format 需要 pattern 字符串".into());
                };
                let (pattern, pattern_ty) = self.emit_expr(arg)?;
                if pattern_ty != "i8*" {
                    return Err("DateTime.format 需要 pattern 字符串".into());
                }
                let len = self.fresh();
                self.line(format!("{len} = call i64 @strlen(i8* {pattern})"));
                let buffer = self.entry_alloca("[256 x i8]");
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr inbounds [256 x i8], [256 x i8]* {buffer}, i64 0, i64 0"
                ));
                let written = self.fresh();
                self.line(format!(
                    "{written} = call i64 @rt_time_format_pattern(i64 {millis}, i64 {offset}, i8* {pattern}, i64 {len}, i8* {pointer}, i64 256)"
                ));
                let _ = written;
                let text = self.copy_to_format_pool(&pointer);
                Ok((text, "i8*".to_string()))
            }
            "add" => {
                let Some(arg) = param(0) else {
                    return Err("DateTime.add 需要 Duration".into());
                };
                let (delta_value, delta_ty) = self.emit_expr(arg)?;
                if delta_ty != "%hi_duration" {
                    return Err("DateTime.add 需要 Duration".into());
                }
                let delta = self.duration_millis(&delta_value);
                let out = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {out}"));
                let flag = self.fresh();
                self.line(format!(
                    "{flag} = call i32 @rt_time_add(i64 {millis}, i64 {delta}, i64* {out})"
                ));
                let loaded = self.fresh();
                self.line(format!("{loaded} = load i64, i64* {out}"));
                Ok((self.build_datetime(&loaded, &offset), "%hi_datetime".to_string()))
            }
            "until" => {
                let Some(arg) = param(0) else {
                    return Err("DateTime.until 需要 DateTime".into());
                };
                let (other_value, other_ty) = self.emit_expr(arg)?;
                if other_ty != "%hi_datetime" {
                    return Err("DateTime.until 需要 DateTime".into());
                }
                let (other_millis, _other_offset) = self.datetime_parts(&other_value);
                let out = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {out}"));
                let flag = self.fresh();
                self.line(format!(
                    "{flag} = call i32 @rt_time_until(i64 {millis}, i64 {other_millis}, i64* {out})"
                ));
                let loaded = self.fresh();
                self.line(format!("{loaded} = load i64, i64* {out}"));
                Ok((self.build_duration(&loaded), "%hi_duration".to_string()))
            }
            // t.at(zone)：瞬时不变，只换呈现偏移。
            // 原生后端只支持固定偏移（"+08:00" / "UTC"）；IANA 名由运行时明确报错并终止，
            // 失败**不会**退回成 0 分钟（那就等于静默当成 UTC）。
            "at" => {
                let Some(arg) = param(0) else {
                    return Err("DateTime.at 需要时区名".into());
                };
                let (zone, zone_ty) = self.emit_expr(arg)?;
                if zone_ty != "i8*" {
                    return Err("DateTime.at 需要时区名".into());
                }
                let len = self.fresh();
                self.line(format!("{len} = call i64 @strlen(i8* {zone})"));
                let minutes = self.fresh();
                self.line(format!(
                    "{minutes} = call i64 @rt_time_zone_offset_or_fail(i8* {zone}, i64 {len})"
                ));
                Ok((
                    self.build_datetime(&millis, &minutes),
                    "%hi_datetime".to_string(),
                ))
            }
            "inZone" => {
                let Some(arg) = param(0) else {
                    return Err("DateTime.inZone 需要分钟偏移".into());
                };
                let (zone_value, zone_ty) = self.emit_expr(arg)?;
                let zone = if zone_ty != "i64" {
                    self.widen(&zone_value, &zone_ty, "i64")?
                } else {
                    zone_value
                };
                Ok((self.build_datetime(&millis, &zone), "%hi_datetime".to_string()))
            }
            other => Err(format!("LLVM 后端不支持的 DateTime 方法 {other}")),
        }
    }

    fn emit_duration_method(
        &mut self,
        receiver: &Node,
        method: &str,
        node: &Node,
    ) -> Result<(String, String), String> {
        let (value, _) = self.emit_expr(receiver)?;
        let millis = self.duration_millis(&value);
        match method {
            "toMillis" => Ok((millis, "i64".to_string())),
            // d.to(.milliseconds)：向零截断到整数单位
            "to" => {
                let option = self.option_name(node, method)?;
                let Some(unit) = crate::time::duration_option_code(&option) else {
                    return Err(format!(
                        "to 不认识 .{option}（只支持 .milliseconds / .seconds / .minutes / .hours / .days）"
                    ));
                };
                let out = self.entry_alloca("i64");
                self.line(format!("store i64 0, i64* {out}"));
                let flag = self.fresh();
                self.line(format!(
                    "{flag} = call i32 @rt_time_duration_to(i64 {millis}, i32 {unit}, i64* {out})"
                ));
                let loaded = self.fresh();
                self.line(format!("{loaded} = load i64, i64* {out}"));
                Ok((loaded, "i64".to_string()))
            }
            "toSeconds" => self.duration_divisor(millis, "1.000000e+03"),
            "toMinutes" => self.duration_divisor(millis, "6.000000e+04"),
            "toHours" => self.duration_divisor(millis, "3.600000e+06"),
            "toDays" => self.duration_divisor(millis, "8.640000e+07"),
            other => Err(format!("LLVM 后端不支持的 Duration 方法 {other}")),
        }
    }

    fn duration_divisor(
        &mut self,
        millis: String,
        divisor: &str,
    ) -> Result<(String, String), String> {
        let as_float = self.fresh();
        self.line(format!("{as_float} = sitofp i64 {millis} to double"));
        let out = self.fresh();
        self.line(format!("{out} = fdiv double {as_float}, {divisor}"));
        Ok((out, "double".to_string()))
    }

    /// 为带出参的运行时调用分配 flag/value/error 三个槽。
    fn alloc_three(&mut self) -> (String, String, String) {
        let flag = self.entry_alloca("i32");
        self.line(format!("store i32 0, i32* {flag}"));
        let value = self.entry_alloca("i64");
        self.line(format!("store i64 0, i64* {value}"));
        let error = self.entry_alloca("i8*");
        self.line(format!("store i8* null, i8** {error}"));
        (flag, value, error)
    }

    fn build_unit_result(&mut self, flag: &str, error: &str) -> String {
        let loaded_flag = self.fresh();
        self.line(format!("{loaded_flag} = load i32, i32* {flag}"));
        let loaded_error = self.fresh();
        self.line(format!("{loaded_error} = load i8*, i8** {error}"));
        let with_flag = self.fresh();
        self.line(format!(
            "{with_flag} = insertvalue %hi_result undef, i32 {loaded_flag}, 0"
        ));
        let with_value = self.fresh();
        self.line(format!(
            "{with_value} = insertvalue %hi_result {with_flag}, i64 0, 1"
        ));
        let complete = self.fresh();
        self.line(format!(
            "{complete} = insertvalue %hi_result {with_value}, i8* {loaded_error}, 2"
        ));
        complete
    }

    fn build_str_result(&mut self, flag: &str, value: &str, error: &str) -> String {
        let loaded_flag = self.fresh();
        self.line(format!("{loaded_flag} = load i32, i32* {flag}"));
        let loaded_value = self.fresh();
        self.line(format!("{loaded_value} = load i8*, i8** {value}"));
        let loaded_error = self.fresh();
        self.line(format!("{loaded_error} = load i8*, i8** {error}"));
        let with_flag = self.fresh();
        self.line(format!(
            "{with_flag} = insertvalue %hi_str_result undef, i32 {loaded_flag}, 0"
        ));
        let with_value = self.fresh();
        self.line(format!(
            "{with_value} = insertvalue %hi_str_result {with_flag}, i8* {loaded_value}, 1"
        ));
        let complete = self.fresh();
        self.line(format!(
            "{complete} = insertvalue %hi_str_result {with_value}, i8* {loaded_error}, 2"
        ));
        complete
    }

    /// Result<Integer, MathError>
    fn build_int_result(&mut self, flag: &str, value: &str, error: &str) -> String {
        let loaded_flag = self.fresh();
        self.line(format!("{loaded_flag} = load i32, i32* {flag}"));
        let loaded_value = self.fresh();
        self.line(format!("{loaded_value} = load i64, i64* {value}"));
        let loaded_error = self.fresh();
        self.line(format!("{loaded_error} = load i8*, i8** {error}"));
        let with_flag = self.fresh();
        self.line(format!(
            "{with_flag} = insertvalue %hi_result undef, i32 {loaded_flag}, 0"
        ));
        let with_value = self.fresh();
        self.line(format!(
            "{with_value} = insertvalue %hi_result {with_flag}, i64 {loaded_value}, 1"
        ));
        let complete = self.fresh();
        self.line(format!(
            "{complete} = insertvalue %hi_result {with_value}, i8* {loaded_error}, 2"
        ));
        complete
    }

    /// Result<Number, MathError>
    fn build_float_result(&mut self, flag: &str, value: &str, error: &str) -> String {
        let loaded_flag = self.fresh();
        self.line(format!("{loaded_flag} = load i32, i32* {flag}"));
        let loaded_value = self.fresh();
        self.line(format!("{loaded_value} = load double, double* {value}"));
        let loaded_error = self.fresh();
        self.line(format!("{loaded_error} = load i8*, i8** {error}"));
        let with_flag = self.fresh();
        self.line(format!(
            "{with_flag} = insertvalue %hi_fresult undef, i32 {loaded_flag}, 0"
        ));
        let with_value = self.fresh();
        self.line(format!(
            "{with_value} = insertvalue %hi_fresult {with_flag}, double {loaded_value}, 1"
        ));
        let complete = self.fresh();
        self.line(format!(
            "{complete} = insertvalue %hi_fresult {with_value}, i8* {loaded_error}, 2"
        ));
        complete
    }

    fn build_slist_result(
        &mut self,
        flag: &str,
        len: &str,
        items: &str,
        error: &str,
    ) -> String {
        let loaded_flag = self.fresh();
        self.line(format!("{loaded_flag} = load i32, i32* {flag}"));
        let loaded_len = self.fresh();
        self.line(format!("{loaded_len} = load i64, i64* {len}"));
        let loaded_items = self.fresh();
        self.line(format!("{loaded_items} = load i8**, i8*** {items}"));
        let loaded_error = self.fresh();
        self.line(format!("{loaded_error} = load i8*, i8** {error}"));
        let with_len = self.fresh();
        self.line(format!(
            "{with_len} = insertvalue %hi_slist undef, i64 {loaded_len}, 0"
        ));
        let list = self.fresh();
        self.line(format!(
            "{list} = insertvalue %hi_slist {with_len}, i8** {loaded_items}, 1"
        ));
        let with_flag = self.fresh();
        self.line(format!(
            "{with_flag} = insertvalue %hi_slist_result undef, i32 {loaded_flag}, 0"
        ));
        let with_value = self.fresh();
        self.line(format!(
            "{with_value} = insertvalue %hi_slist_result {with_flag}, %hi_slist {list}, 1"
        ));
        let complete = self.fresh();
        self.line(format!(
            "{complete} = insertvalue %hi_slist_result {with_value}, i8* {loaded_error}, 2"
        ));
        complete
    }

    /// 在栈上分配 [n x i8*] 并逐项存储，返回数组起始指针。
    fn stack_str_array(&mut self, values: &[String]) -> String {
        let count = values.len();
        let array = self.entry_alloca(&format!("[{count} x i8*]"));
        for (index, value) in values.iter().enumerate() {
            let pointer = self.fresh();
            self.line(format!(
                "{pointer} = getelementptr inbounds [{count} x i8*], [{count} x i8*]* {array}, i64 0, i64 {index}"
            ));
            self.line(format!("store i8* {value}, i8** {pointer}"));
        }
        let start = self.fresh();
        self.line(format!(
            "{start} = getelementptr inbounds [{count} x i8*], [{count} x i8*]* {array}, i64 0, i64 0"
        ));
        start
    }

    fn expr_type_of(&self, node: &Node) -> String {
        match node.kind {
            NodeKind::Literal => {
                let text = node.text.clone().unwrap_or_default();
                if text.starts_with('"') || text.starts_with('\u{1}') {
                    "i8*".to_string()
                } else if text.contains('.') {
                    "double".to_string()
                } else {
                    "i64".to_string()
                }
            }
            // 列表字面量在 LLVM 里恒为 %hi_ilist（emit_expr 的 List 分支就是这么建的）：
            // 不声明的话 `[1, 2, 3].take(2)` 这类「字面量直接调方法」会落到类方法分派、
            // 报「无法确定  的类」（接收者没有名字）。
            // 例外：`[MapEntry(...), ...]` 是 %hi_entries，必须让下面的专用分支先认出来。
            NodeKind::List if !Self::is_mapentry_list(node) => "%hi_ilist".to_string(),
            // 表达式 if：结果类型取 then / else 分支的静态类型
            NodeKind::IfExpr => node
                .children
                .get(2)
                .or_else(|| node.children.get(1))
                .map(|branch| self.expr_type_of(branch))
                .unwrap_or_else(|| "i64".to_string()),
            NodeKind::Name => {
                let name = node.text.clone().unwrap_or_default();
                if let Some(record) = self.record_vars.get(&name) {
                    return format!("%{record}*");
                }
                if let Some(class) = self.class_vars.get(&name) {
                    return format!("%hi_cls_{class}*");
                }
                if self.record_lists.contains_key(&name) {
                    return "%hi_rlist".to_string();
                }
                if self.entry_lists.contains(&name) {
                    return "%hi_entries".to_string();
                }
                if self.vlists.contains_key(&name) {
                    return "%hi_vlist".to_string();
                }
                if self.datetime_vars.contains(&name) {
                    "%hi_datetime".to_string()
                } else if self.duration_vars.contains(&name) {
                    "%hi_duration".to_string()
                } else if self.dt_result_vars.contains(&name) {
                    "%hi_dt_result".to_string()
                } else if self.str_vars.contains(&name) {
                    "i8*".to_string()
                } else if self.float_vars.contains(&name) {
                    "double".to_string()
                } else if self.bool_vars.contains(&name) {
                    "i32".to_string()
                } else if self.lists.contains(&name) {
                    "%hi_ilist".to_string()
                } else if self.str_lists.contains(&name) {
                    "%hi_slist".to_string()
                } else if self.maps.contains(&name) {
                    "%hi_map".to_string()
                } else if self.cells.contains(&name) {
                    "%hi_cell*".to_string()
                } else if self.regex_vars.contains(&name) {
                    "%hi_regex*".to_string()
                } else if self.json_vars.contains(&name) {
                    "%hi_json*".to_string()
                } else if self.regex_result_vars.contains(&name) {
                    "%hi_regex_result".to_string()
                } else if self.json_result_vars.contains(&name) {
                    "%hi_json_result".to_string()
                } else if self.json_str_result_vars.contains(&name) {
                    "%hi_json_str_result".to_string()
                } else if self.json_error_vars.contains(&name) {
                    "%hi_json_error".to_string()
                } else if self.record_result_vars.contains_key(&name)
                    || self.plain_result_vars.contains(&name)
                {
                    "%hi_result".to_string()
                } else {
                    "i64".to_string()
                }
            }
            NodeKind::Unary => {
                // 一元 +/- 保持操作数的数值类型；其余（not 等）是布尔
                let op = node.text.clone().unwrap_or_default();
                if matches!(op.as_str(), "-" | "+") {
                    node.children
                        .first()
                        .map(|inner| self.expr_type_of(inner))
                        .unwrap_or_else(|| "i64".to_string())
                } else {
                    "i32".to_string()
                }
            }
            NodeKind::Binary => {
                let op = node.text.clone().unwrap_or_default();
                if matches!(
                    op.as_str(),
                    "==" | "!=" | "<" | "<=" | ">" | ">=" | "and" | "or" | "xor" | "is"
                        | "is not"
                ) {
                    "i32".to_string()
                } else if op == "??" {
                    // 非空左值原样取左：结果类型与左值一致（Json? / 可空类型）
                    node.children
                        .first()
                        .map(|left| self.expr_type_of(left))
                        .unwrap_or_else(|| "i64".to_string())
                } else {
                    // 算术：任一侧是 double 就按浮点（与 emit_binary 的实际产物一致）
                    let float = node
                        .children
                        .iter()
                        .any(|child| self.expr_type_of(child) == "double");
                    if float {
                        "double".to_string()
                    } else {
                        "i64".to_string()
                    }
                }
            }
            NodeKind::Call => {
                if let Some(qualified) = call_qualified(node) {
                    // **优先查共享事实源**（`docs/stdlib` 的签名），再翻译成 LLVM 表示。
                    //
                    // 这个分支与下面的手写表并存一段时间：新分支覆盖的项会先返回，
                    // 手写表里对应的行随之失效。等 `shared_source_covers_handwritten_table`
                    // 证明两者对全部条目一致后，再删手写表。
                    if let Some(llvm_ty) = shared_builtin_llvm_type(&qualified) {
                        return llvm_ty;
                    }
                    match qualified.as_str() {
                        "Fs.join" | "Fs.basename" | "Fs.dirname" | "Fs.extension"
                        | "Fs.currentDirectory" => return "i8*".to_string(),
                        "Process.platform" | "Process.architecture" => {
                            return "i8*".to_string()
                        }
                        "Process.get" => return "%hi_opt_str".to_string(),
                        "Log.setLevel" => return "void".to_string(),
                        "Log.level" => return "i8*".to_string(),
                        "Time.fromUnix" | "DateTime.fromUnix" => {
                            return "%hi_datetime".to_string()
                        }
                        "Log.enabled" => return "i32".to_string(),
                        "Json.stringify" => return "%hi_str_result".to_string(),
                        "Time.duration" => return "%hi_duration".to_string(),
                        "Log.debug" | "Log.info" | "Log.warn" | "Log.error" => {
                            return "i64".to_string()
                        }
                        "Math.abs" => {
                            let arg = node
                                .children
                                .iter()
                                .skip(1)
                                .filter(|c| c.kind == NodeKind::Param)
                                .filter_map(|p| p.children.first())
                                .next();
                            if let Some(arg) = arg {
                                return self.expr_type_of(arg);
                            }
                        }
                        "Math.max" | "Math.min" | "Math.clamp" => {
                            let float = node
                                .children
                                .iter()
                                .skip(1)
                                .filter(|c| c.kind == NodeKind::Param)
                                .filter_map(|p| p.children.first())
                                .any(|e| self.expr_type_of(e) == "double");
                            return if float { "double" } else { "i64" }.to_string();
                        }
                        "Math.pow" => return "double".to_string(),
                        "Math.sqrt" => return "%hi_fresult".to_string(),
                        "Math.isqrt" | "Math.factorial" | "Math.binomial" | "Math.powMod" => {
                            return "%hi_result".to_string()
                        }
                        "Math.isPrime" => return "i32".to_string(),
                        "Math.primes" => return "%hi_ilist".to_string(),
                        _ => {}
                    }
                }
                // 方法调用的结果类型：链式调用要靠它继续分派
                let Some(callee) = node.children.first() else {
                    return "i64".to_string();
                };
                if callee.kind == NodeKind::Name
                    && callee.text.as_deref() == Some("Cell")
                {
                    return "%hi_cell*".to_string();
                }
                if callee.kind != NodeKind::Member {
                    return "i64".to_string();
                }
                let method = crate::overload::canonical_fn_name(
                    callee
                        .text
                        .clone()
                        .unwrap_or_default()
                        .trim_start_matches("?.")
                        .trim_start_matches('.'),
                );
                let receiver_ty = callee
                    .children
                    .first()
                    .map(|r| self.expr_type_of(r))
                    .unwrap_or_else(|| "i64".to_string());
                // Map 的成员：返回值一半由 V 的静态类型决定（见 map.md）
                if receiver_ty == "%hi_map" {
                    let receiver = callee.children.first();
                    let value_ty = receiver.and_then(|receiver| self.map_value_llvm(receiver));
                    match method.as_str() {
                        "get" => {
                            if let Some(value_ty) = value_ty.clone() {
                                return value_ty;
                            }
                        }
                        "has" | "contains" | "isEmpty" => return "i32".to_string(),
                        "set" | "remove" | "mapValues" => return "%hi_map".to_string(),
                        "values" => {
                            return match value_ty.as_deref() {
                                Some("i8*") => "%hi_slist",
                                Some("i64") => "%hi_ilist",
                                Some(other) if self.records.contains_key(other.trim_start_matches('%')) => {
                                    "%hi_rlist"
                                }
                                Some("double") | Some("i32") => "%hi_vlist",
                                _ => "%hi_ilist",
                            }
                            .to_string()
                        }
                        _ => {}
                    }
                }
                match (receiver_ty.as_str(), method.as_str()) {
                    ("i64", "abs" | "sign" | "gcd" | "lcm" | "pow" | "clamp") => {
                        "i64".to_string()
                    }
                    ("i64", "isEven" | "isOdd") => "i32".to_string(),
                    ("double", "abs" | "floor" | "ceil" | "round" | "trunc") => {
                        if method == "abs" {
                            "double".to_string()
                        } else {
                            "i64".to_string()
                        }
                    }
                    ("double", "sqrt") => "%hi_fresult".to_string(),
                    ("%hi_ilist", "iter" | "take" | "drop") => "%hi_ilist".to_string(),
                    ("%hi_ilist", "to") => "%hi_ilist".to_string(),
                    (_, "repeat") => "%hi_ilist".to_string(),
                    (_, "to") => {
                        // to(.list) 收在列表；to(.upper/.lower) 是字符串变换
                        let label = node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                            .filter_map(|p| p.children.first())
                            .filter_map(|e| e.text.clone())
                            .next()
                            .unwrap_or_default();
                        let label = label.trim_start_matches('.').to_string();
                        if label == "list" {
                            "%hi_ilist".to_string()
                        } else {
                            "i8*".to_string()
                        }
                    }
                    ("%hi_map", "keys") => "%hi_slist".to_string(),
                    ("%hi_map", "entries") => "%hi_entries".to_string(),
                    ("%hi_entries", "length") => "i64".to_string(),
                    ("%hi_map", "get") => "i64".to_string(),
                    ("%hi_map", "length") => "i64".to_string(),
                    ("i8*", "split") => "%hi_slist".to_string(),
                    // 错误载荷取值：Err(e) 绑定的 e 是 i8*，message() 取回自身
                    ("i8*", "message") => "i8*".to_string(),
                    ("%hi_slist", "sorted") | ("%hi_slist", "clone") => "%hi_slist".to_string(),
                    ("%hi_slist", "join") => "i8*".to_string(),
                    ("%hi_ilist", "sorted") | ("%hi_ilist", "clone") => "%hi_ilist".to_string(),
                    ("%hi_ilist", "map") | ("%hi_ilist", "filter") => "%hi_ilist".to_string(),
                    ("%hi_ilist", "join") => "i8*".to_string(),
                    ("%hi_ilist", "sum") | ("%hi_ilist", "fold") => "i64".to_string(),
                    ("%hi_ilist", "length") => "i64".to_string(),
                    ("%hi_datetime", "toIso") | ("%hi_datetime", "toDate")
                    | ("%hi_datetime", "toTime") | ("%hi_datetime", "format") => {
                        "i8*".to_string()
                    }
                    ("%hi_datetime", "add") | ("%hi_datetime", "inZone")
                    | ("%hi_datetime", "at") | ("%hi_datetime", "truncate") => {
                        "%hi_datetime".to_string()
                    }
                    ("%hi_datetime", "until") => "%hi_duration".to_string(),
                    ("%hi_datetime", _) => "i64".to_string(),
                    ("%hi_duration", "toSeconds") | ("%hi_duration", "toMinutes")
                    | ("%hi_duration", "toHours") | ("%hi_duration", "toDays") => {
                        "double".to_string()
                    }
                    ("%hi_duration", _) => "i64".to_string(),
                    ("%hi_regex*", "isMatch") => "i32".to_string(),
                    ("%hi_regex*", "findAll") => "%hi_slist".to_string(),
                    ("%hi_regex*", "replace") => "i8*".to_string(),
                    ("%hi_json*", "at") => "%hi_json*".to_string(),
                    ("%hi_json*", "length") => "i64".to_string(),
                    ("%hi_json*", "isEmpty") => "i32".to_string(),
                    ("%hi_json_error", "message") => "i8*".to_string(),
                    ("%hi_json_error", "path") => "i8*".to_string(),
                    ("%hi_json_error", "position") => "%hi_opt_int".to_string(),
                    _ => "i64".to_string(),
                }
            }
            // [MapEntry(...), ...] → %hi_entries（见 map.md）
            NodeKind::List if Self::is_mapentry_list(node) => "%hi_entries".to_string(),
            NodeKind::Index => {
                let base = node.children.first().map(|c| self.expr_type_of(c));
                match base.as_deref() {
                    Some("%hi_slist") => "i8*".to_string(),
                    Some("%hi_ilist") => "i64".to_string(),
                    Some("%hi_rlist") => {
                        let name = node
                            .children
                            .first()
                            .and_then(|c| c.text.clone())
                            .unwrap_or_default();
                        self.record_lists
                            .get(&name)
                            .map(|record| format!("%{record}*"))
                            .unwrap_or_else(|| "i64".to_string())
                    }
                    _ => "i64".to_string(),
                }
            }
            NodeKind::Member => {
                if let Some(path) = crate::parser::member_path(node) {
                    if crate::eval::math_constant(&path).is_some() {
                        return "double".to_string();
                    }
                    if crate::eval::integer_constant(&path).is_some() {
                        return "i64".to_string();
                    }
                    if crate::time::time_constant(&path).is_some() {
                        return "i8*".to_string();
                    }
                    if path == "Json.Constants.Null" {
                        return "%hi_json*".to_string();
                    }
                }
                let label = node.text.clone().unwrap_or_default();
                let field = label.trim_start_matches("?.").trim_start_matches('.');
                if field == "length" {
                    return "i64".to_string();
                }
                let base_ty = node
                    .children
                    .first()
                    .map(|inner| self.expr_type_of(inner))
                    .unwrap_or_default();
                if base_ty == "%hi_json_error" {
                    return match field {
                        "path" | "message" => "i8*",
                        "position" => "%hi_opt_int",
                        _ => "i64",
                    }
                    .to_string();
                }
                // t.zone：固定偏移构造的没有名字，返回偏移文本（i8*）
                if base_ty == "%hi_datetime" && field == "zone" {
                    return "i8*".to_string();
                }
                // 记录字段：接收者可能是 %User（值）或 %User*（指针），两种都要认
                let record_name = base_ty.trim_start_matches('%').trim_end_matches('*');
                if !record_name.is_empty() {
                    if record_name == "MapEntry" && field == "value" {
                        if let Some(value_ty) = node
                            .children
                            .first()
                            .and_then(|inner| inner.text.clone())
                            .and_then(|name| self.entry_values.get(&name).cloned())
                        {
                            return value_ty;
                        }
                    }
                    if let Some(fields) = self.records.get(record_name) {
                        if let Some((_, ty)) = fields.iter().find(|(f, _)| f == field) {
                            return ty.clone();
                        }
                    }
                }
                "i64".to_string()
            }
            // quote { ... } 的产物是源码文本（i8*）
            NodeKind::Quote => "i8*".to_string(),
            // 宏调用：按展开后的块尾表达式定型
            NodeKind::MacroCall => self
                .macro_call_type(node)
                .unwrap_or_else(|| "i64".to_string()),
            // comptime { ... } 的类型就是块尾表达式的类型（与解释器取块值一致）
            NodeKind::Macro if node.text.is_none() => node
                .children
                .first()
                .and_then(crate::meta::block_value_node)
                .map(|tail| self.expr_type_of(tail))
                .unwrap_or_else(|| "i64".to_string()),
            // 表达式层 `then`：结果类型取**左侧**（值取左，见 0028「二·补」）
            NodeKind::Then => node
                .children
                .first()
                .map(|left| self.expr_type_of(left))
                .unwrap_or_else(|| "i64".to_string()),
            // switch 表达式：结果类型取首个分支的尾表达式；尾是 Ok/Err 绑定时按 Result 定
            NodeKind::SwitchExpr => {
                let subject = node.children.first();
                let subject_ty = subject
                    .map(|subject| self.expr_type_of(subject))
                    .unwrap_or_default();
                let arm = node
                    .children
                    .iter()
                    .find(|c| c.kind == NodeKind::Block)
                    .and_then(|body| {
                        body.children
                            .iter()
                            .find(|arm| arm.kind == NodeKind::Binary && arm.children.len() >= 2)
                    });
                if let Some(arm) = arm {
                    if let Some(tail) = crate::cbackend::switch_arm_value(&arm.children[1]) {
                        if tail.kind == NodeKind::Name {
                            if let Some(binding) = crate::cbackend::switch_binding_name(&arm.children[0]) {
                                if tail.text.as_deref() == Some(binding.as_str()) {
                                    if let Some(ty) = result_payload_type(&subject_ty) {
                                        return ty.to_string();
                                    }
                                    // Duration.parse 的 Ok 载荷在 switch 里绑成 Duration
                                    if subject.is_some_and(Self::is_duration_parse) {
                                        return "%hi_duration".to_string();
                                    }
                                    // 记录载荷：结果类型就是注解里的记录
                                    if let Some(record) =
                                        subject.and_then(|s| self.record_result_of(s))
                                    {
                                        return format!("%{record}");
                                    }
                                }
                            }
                        }
                        return self.expr_type_of(tail);
                    }
                }
                "i64".to_string()
            }
            _ => "i64".to_string(),
        }
    }

    fn children_are_all_strings(&self, node: &Node) -> bool {
        node.children.iter().all(|child| {
            let text = child.text.clone().unwrap_or_default();
            child.kind == NodeKind::Literal
                && (text.starts_with('"') || text.starts_with('\u{1}'))
        })
    }

    fn emit_lambda(&mut self, node: &Node) -> Result<String, String> {
        self.emit_lambda_typed(node, None, None)
    }

    /// lambda 的形参类型 / 返回类型可以由调用点指定（mapValues 需要）。
    fn emit_lambda_typed(
        &mut self,
        node: &Node,
        expected_params: Option<&[String]>,
        expected_ret: Option<&str>,
    ) -> Result<String, String> {
        let params: Vec<&Node> = node
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .collect();
        let body = crate::eval::body_for(node)
            .ok_or_else(|| "lambda 缺少函数体".to_string())?;

        // 捕获检查
        let mut referenced: Vec<String> = Vec::new();
        crate::lower::collect_referenced_names(&body, &mut referenced);
        let allowed: Vec<String> = params.iter().filter_map(|p| p.text.clone()).collect();
        for name in referenced {
            if allowed.contains(&name) {
                continue;
            }
            if self.has_fn(&name)
                || self.classes.contains_key(&name)
                || self.records.contains_key(&name)
                || name == "print"
                || name == "true"
                || name == "false"
            {
                continue;
            }
            return Err(format!(
                "LLVM 后端暂不支持捕获环境的 lambda（引用了 {name}；见 0023）"
            ));
        }

        let name = format!("hi_lam_{}", self.lambda_defs.len());
        let param_types: Vec<String> = match expected_params {
            Some(expected) => expected.to_vec(),
            None => params
                .iter()
                .map(|p| {
                    let annotated = p
                        .children
                        .iter()
                        .any(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable));
                    if annotated {
                        llvm_type_of(
                            &p.children
                                .iter()
                                .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable))
                                .and_then(|c| c.text.clone())
                                .unwrap_or_else(|| "Integer".to_string()),
                        )
                        .to_string()
                    } else {
                        "i64".to_string()
                    }
                })
                .collect(),
        };
        let annotated_ret = node
            .children
            .iter()
            .rev()
            .any(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable));
        let ret = if let Some(expected) = expected_ret {
            expected.to_string()
        } else if annotated_ret {
            self.return_ty(node)
        } else {
            "i64".to_string()
        };

        // 保存外层作用域：lambda 有独立的 slots / 变量集合，生成完要还原
        let saved_slots = std::mem::take(&mut self.slots);
        let saved_strs = std::mem::take(&mut self.str_vars);
        let saved_floats = std::mem::take(&mut self.float_vars);
        let saved_bools = std::mem::take(&mut self.bool_vars);
        let saved_records = std::mem::take(&mut self.record_vars);
        let saved_ret = std::mem::replace(&mut self.ret_ty, ret.clone());
        let saved_indent = self.indent;
        let saved_entry = std::mem::take(&mut self.entry_allocas);
        self.indent = 1;

        let mut head = String::new();
        let signature: Vec<String> = params
            .iter()
            .zip(param_types.iter())
            .map(|(p, ty)| format!("{ty} %{}.arg", p.text.clone().unwrap_or_default()))
            .collect();
        let _ = writeln!(head, "define {ret} @{name}({}) {{", signature.join(", "));
        head.push_str("entry:\n");
        for (p, ty) in params.iter().zip(param_types.iter()) {
            let param = p.text.clone().unwrap_or_default();
            // 记录形参按指针传入（与函数形参同一口径），栈槽就是实参寄存器
            if let Some(record) = ty.strip_prefix('%').and_then(|r| r.strip_suffix('*')) {
                if self.records.contains_key(record) {
                    self.slots.insert(param.clone(), format!("%{param}.arg"));
                    self.record_vars.insert(param, record.to_string());
                    continue;
                }
            }
            let slot = self.slot_name(&param);
            let _ = writeln!(head, "  {slot} = alloca {ty}");
            let _ = writeln!(head, "  store {ty} %{param}.arg, {ty}* {slot}");
            self.slots.insert(param.clone(), slot);
            if ty == "i8*" {
                self.str_vars.insert(param);
            } else if ty == "double" {
                self.float_vars.insert(param);
            } else if ty == "i32" {
                self.bool_vars.insert(param);
            }
        }

        // 外层 buf 必须原样保留：lambda 体写进临时缓冲，拼好后放进 lambda_defs
        let saved = std::mem::take(&mut self.buf);
        let result = self.emit_body(body, &ret);
        let body_text = std::mem::replace(&mut self.buf, saved);
        let entry = self.take_entry_allocas();
        // 还原外层作用域
        self.slots = saved_slots;
        self.str_vars = saved_strs;
        self.float_vars = saved_floats;
        self.bool_vars = saved_bools;
        self.record_vars = saved_records;
        self.ret_ty = saved_ret;
        self.indent = saved_indent;
        self.entry_allocas = saved_entry;
        result?;
        let mut def = String::new();
        def.push_str(&head);
        def.push_str(&entry);
        def.push_str(&body_text);
        def.push_str("}\n\n");
        self.lambda_defs.push(def);
        Ok(name)
    }

    /// 某条函数声明在产物里的名字：重载时是 mangling 后的唯一名字，单条声明就是原名。
    fn definition_name(&self, node: &Node) -> String {
        self.overloads
            .declaration_name(node.start)
            .map(|name| name.to_string())
            .or_else(|| node.text.clone())
            .unwrap_or_default()
    }

    /// 调用点决议出的函数名。非重载直接原名；重载决议失败就是编译错误，
    /// 文案与 check / 解释器来自同一份 overload::ResolveError。
    fn call_target(&self, name: &str, call: &Node) -> Result<String, String> {
        // 非重载也可能被折叠名调用：resolve_call 会翻回声明名；只有真正的重载
        // 才消费实参类型（非重载不会因为实参未知而报错）。
        let arg_types = self.typer.arg_types(call);
        self.overloads
            .resolve_call(name, &arg_types)
            .map_err(|error| error.to_string())
    }

    /// 函数集合只登记声明名；调用点可能写折叠后的另一种写法。
    fn has_fn(&self, name: &str) -> bool {
        self.fns.contains(name)
            || crate::overload::fold_first_case(name)
                .is_some_and(|folded| self.fns.contains(&folded))
    }

    /// 方法调用点可以写折叠后的名字，但产物里的符号必须用声明处的名字。
    fn declared_method_name(&self, class: &str, method: &str) -> String {
        if let Some(methods) = self.class_methods.get(class) {
            if let Some(name) = crate::overload::declared_fn_name(
                methods.iter().map(|(name, _)| name.as_str()),
                method,
            ) {
                return name.to_string();
            }
        }
        if let Some(interfaces) = self.class_implements.get(class) {
            for interface in interfaces {
                if let Some(methods) = self.interfaces.get(interface) {
                    if let Some(name) = crate::overload::declared_fn_name(
                        methods.iter().map(|(name, _)| name.as_str()),
                        method,
                    ) {
                        return name.to_string();
                    }
                }
            }
        }
        method.to_string()
    }

    fn declared_extend_name(&self, record: &str, method: &str) -> String {
        self.extend_methods
            .get(record)
            .and_then(|methods| {
                crate::overload::declared_fn_name(
                    methods.iter().map(|(name, _)| name.as_str()),
                    method,
                )
            })
            .map(|name| name.to_string())
            .unwrap_or_else(|| method.to_string())
    }

    fn emit_fn(&mut self, node: &Node) -> Result<(), String> {
        let name = self.definition_name(node);
        self.reset_var_types();
        let mut params: Vec<(String, String)> = Vec::new();
        for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
            let param_name = param.text.clone().unwrap_or_default();
            let ty = self.param_ty(param);
            params.push((param_name, ty));
        }
        // 记录载荷只在 let 标注处解析：返回 Result<记录, ...> 的函数暂不支持
        if let Some(annotation) = Self::return_type_node_of(node) {
            if annotation.text.as_deref() == Some("Result") {
                let ok = annotation
                    .children
                    .first()
                    .and_then(|ty| ty.text.clone())
                    .unwrap_or_default();
                if self.records.contains_key(&ok) {
                    return Err(format!(
                        "LLVM 后端暂不支持返回 Result<{ok}, ...>：记录载荷只在 let 标注处落地（见 docs/stdlib/core/json.md「原生后端边界」）"
                    ));
                }
            }
        }
        let ret = self.return_ty(node);
        self.entry_allocas.clear();
        self.ret_ty = ret.clone();
        self.indent = 1;

        let mut head = String::new();
        let signature: Vec<String> = params
            .iter()
            .map(|(n, t)| format!("{t} %{n}.arg"))
            .collect();
        let _ = writeln!(
            head,
            "define {ret} @{name}({}) {{",
            signature.join(", ")
        );
        head.push_str("entry:\n");

        for (param, ty) in &params {
            self.bind_param(&mut head, param, ty);
        }
        self.register_rlist_params(node);

        let saved = std::mem::take(&mut self.buf);
        if let Some(body) = crate::eval::body_for(node) {
            self.emit_body(body, &ret)?;
        } else {
            self.line(format!("ret {ret} {}", self.zero_of(&ret)));
        }
        let body_text = std::mem::replace(&mut self.buf, saved);
        let entry = self.take_entry_allocas();
        let mut out = std::mem::take(&mut self.buf);
        out.push_str(&head);
        out.push_str(&entry);
        out.push_str(&body_text);
        out.push_str("}\n\n");
        self.buf = out;
        Ok(())
    }

    fn zero_of(&self, ty: &str) -> String {
        match ty {
            "void" => String::new(),
            "double" => "0.0".to_string(),
            "i8*" => "null".to_string(),
            other if other.starts_with('%') => "zeroinitializer".to_string(),
            _ => "0".to_string(),
        }
    }

    /// `List<T>` 注解的元素 LLVM 类型（`%hi_vlist` 用它判断 Number / Boolean）。
    fn list_element_of_annotation(&self, annotation: &Node) -> Option<String> {
        if annotation.kind == NodeKind::TypeNullable {
            return annotation
                .children
                .first()
                .and_then(|inner| self.list_element_of_annotation(inner));
        }
        if annotation.text.as_deref() != Some("List") {
            return None;
        }
        let element = annotation.children.first()?;
        Some(self.llvm_value_type_of_annotation(element))
    }

    fn type_node_of(node: &Node) -> Option<&Node> {
        node.children
            .iter()
            .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable))
    }

    fn return_type_node_of(node: &Node) -> Option<&Node> {
        node.children
            .iter()
            .rev()
            .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable))
    }

    /// 类型注解 → LLVM 值类型（返回位置）。
    /// record / class 按值返回，因此这里是 %User / %hi_cls_X，不带指针。
    fn llvm_value_type_of_annotation(&self, annotation: &Node) -> String {
        // T? 在原生后端就按 T 表示（null 本身两边都还不支持）
        if annotation.kind == NodeKind::TypeNullable {
            if let Some(inner) = annotation.children.iter().find(|c| c.kind == NodeKind::Type) {
                return self.llvm_value_type_of_annotation(inner);
            }
        }
        let name = annotation
            .text
            .clone()
            .unwrap_or_default()
            .trim_end_matches('?')
            .to_string();
        if name == "List" {
            let Some(element) = annotation.children.first() else {
                return "%hi_ilist".to_string();
            };
            let element_name = element.text.clone().unwrap_or_default();
            if self.records.contains_key(&element_name) {
                return "%hi_rlist".to_string();
            }
            let element_ty = self.llvm_value_type_of_annotation(element);
            return if element_ty == "i8*" {
                "%hi_slist".to_string()
            } else if element_ty == "double" || element_ty == "i32" {
                // Number / Boolean 没有强类型列表（见 map.md「原生后端边界」）
                "%hi_vlist".to_string()
            } else {
                "%hi_ilist".to_string()
            };
        }
        if name == "Map" {
            return "%hi_map".to_string();
        }
        if self.records.contains_key(&name) {
            return format!("%{name}");
        }
        if self.classes.contains_key(&name) {
            return format!("%hi_cls_{name}");
        }
        llvm_type_of(&name).to_string()
    }

    /// 类型注解 → LLVM 形参类型。record / class 以指针传递（避免整体拷贝）。
    fn llvm_param_type_of_annotation(&self, annotation: &Node) -> String {
        if annotation.kind == NodeKind::TypeNullable {
            if let Some(inner) = annotation.children.iter().find(|c| c.kind == NodeKind::Type) {
                return self.llvm_param_type_of_annotation(inner);
            }
        }
        let name = annotation
            .text
            .clone()
            .unwrap_or_default()
            .trim_end_matches('?')
            .to_string();
        if self.records.contains_key(&name) {
            return format!("%{name}*");
        }
        if self.classes.contains_key(&name) {
            return format!("%hi_cls_{name}*");
        }
        self.llvm_value_type_of_annotation(annotation)
    }

    /// `List<Record>` 注解的元素记录名。
    fn record_element_of_annotation(&self, annotation: &Node) -> Option<String> {
        if annotation.kind == NodeKind::TypeNullable {
            return annotation
                .children
                .first()
                .and_then(|inner| self.record_element_of_annotation(inner));
        }
        if annotation.text.as_deref() != Some("List") {
            return None;
        }
        let element = annotation.children.first()?;
        let name = element.text.clone()?;
        if self.records.contains_key(&name) {
            Some(name)
        } else {
            None
        }
    }

    /// [MapEntry(...), ...]：List<MapEntry<K, V>> 的字面量形式（见 map.md）。
    fn is_mapentry_list(node: &Node) -> bool {
        node.kind == NodeKind::List
            && !node.children.is_empty()
            && node.children.iter().all(|child| {
                child.kind == NodeKind::Call
                    && child
                        .children
                        .first()
                        .and_then(|c| c.text.as_deref())
                        .is_some_and(|name| name == "MapEntry")
            })
    }

    /// 表达式本身是记录列表时，返回元素记录名。
    fn record_element_of_expr(&self, node: &Node) -> Option<String> {
        if node.kind != NodeKind::List || node.children.is_empty() {
            return None;
        }
        let first = node.children.first()?;
        let name = if first.kind == NodeKind::Call {
            first.children.first().and_then(|c| c.text.clone())
        } else if first.kind == NodeKind::Name {
            first.text.clone()
        } else {
            None
        }?;
        if self.records.contains_key(&name) {
            Some(name)
        } else {
            None
        }
    }

    // ---- Map 的值槽（见 docs/stdlib/core/map.md）----

    /// `Map<K, V>` 注解里的 V（LLVM 值类型）。
    fn map_value_of_annotation(&self, annotation: &Node) -> Option<String> {
        if annotation.kind == NodeKind::TypeNullable {
            return annotation
                .children
                .first()
                .and_then(|inner| self.map_value_of_annotation(inner));
        }
        if annotation.text.as_deref() != Some("Map") {
            return None;
        }
        let value = annotation.children.get(1)?;
        // Json 在 IR 里是 %hi_json*（llvm_type_of 会把未知名字退化成 i8*）
        if value.text.as_deref() == Some("Json") {
            return Some("%hi_json*".to_string());
        }
        Some(self.llvm_value_type_of_annotation(value))
    }

    /// `List<MapEntry<K, V>>` 注解里的 V。
    fn entry_value_of_annotation(&self, annotation: &Node) -> Option<String> {
        if annotation.kind == NodeKind::TypeNullable {
            return annotation
                .children
                .first()
                .and_then(|inner| self.entry_value_of_annotation(inner));
        }
        if annotation.text.as_deref() != Some("List") {
            return None;
        }
        let element = annotation.children.first()?;
        if element.text.as_deref() != Some("MapEntry") {
            return None;
        }
        Some(self.llvm_value_type_of_annotation(element.children.get(1)?))
    }

    fn member_method_name(callee: &Node) -> String {
        crate::overload::canonical_fn_name(
            callee
                .text
                .clone()
                .unwrap_or_default()
                .trim_start_matches("?.")
                .trim_start_matches('.'),
        )
    }

    /// 表达式是 Map 时它的 V（LLVM 值类型）。拿不到就 None。
    fn map_value_llvm(&self, node: &Node) -> Option<String> {
        match node.kind {
            NodeKind::Name => self.map_values.get(node.text.as_deref()?).cloned(),
            NodeKind::Map => {
                let first = node.children.first()?;
                let ty = self.expr_type_of(first.children.get(1)?);
                for entry in &node.children {
                    if self.expr_type_of(entry.children.get(1)?) != ty {
                        return None;
                    }
                }
                Some(ty)
            }
            NodeKind::Call => {
                let callee = node.children.first()?;
                if Self::member_method_name(callee) == "Map.from"
                    || call_qualified(node).as_deref() == Some("Map.from")
                {
                    let entries = node
                        .children
                        .iter()
                        .skip(1)
                        .find(|c| c.kind == NodeKind::Param)
                        .and_then(|p| p.children.first())?;
                    return self.entry_value_llvm(entries);
                }
                // 用户函数返回 Map：V 来自它的返回标注（登记签名时已填进 fn_map_values）。
                //
                // 与 C 后端那一处同一条缺陷：少了这一格，`print(make())` 拿不到 V，
                // 打印回调传 null，运行时按 "null" 落地。载荷本身没丢——
                // `make().length` / `make().keys()` 都是对的。
                if callee.kind == NodeKind::Name {
                    let name = callee.text.clone()?;
                    let target = self.call_target(&name, node).unwrap_or(name);
                    return self.fn_map_values.get(&target).cloned();
                }
                if callee.kind != NodeKind::Member {
                    return None;
                }
                if matches!(
                    Self::member_method_name(callee).as_str(),
                    "set" | "remove"
                ) {
                    return self.map_value_llvm(callee.children.first()?);
                }
                None
            }
            _ => None,
        }
    }

    /// 表达式是 MapEntry 列表时它的 V。
    fn entry_value_llvm(&self, node: &Node) -> Option<String> {
        match node.kind {
            NodeKind::Name => self.entry_values.get(node.text.as_deref()?).cloned(),
            NodeKind::Call => {
                let callee = node.children.first()?;
                if Self::member_method_name(callee) != "entries" {
                    return None;
                }
                self.map_value_llvm(callee.children.first()?)
            }
            NodeKind::List if Self::is_mapentry_list(node) => {
                let first = node.children.first()?;
                let params: Vec<&Node> = first
                    .children
                    .iter()
                    .skip(1)
                    .filter(|c| c.kind == NodeKind::Param)
                    .collect();
                let value = params
                    .iter()
                    .find(|p| p.text.as_deref() == Some("value"))
                    .or_else(|| params.get(1))?;
                Some(self.expr_type_of(value.children.first()?))
            }
            _ => None,
        }
    }

    /// 同 map_value_llvm，但能处理 mapValues（需要把接收者的 V 当形参类型推断）。
    fn map_value_llvm_typed(&mut self, node: &Node) -> Option<String> {
        if node.kind == NodeKind::Call {
            let callee = node.children.first()?;
            if Self::member_method_name(callee) == "mapValues" {
                let value_ty = self.map_value_llvm(callee.children.first()?)?;
                let lambda = node
                    .children
                    .iter()
                    .skip(1)
                    .filter(|c| c.kind == NodeKind::Param)
                    .filter_map(|p| p.children.first())
                    .next()?;
                return Some(self.lambda_return_typed(lambda, &[value_ty]));
            }
        }
        self.map_value_llvm(node)
    }

    /// lambda 的返回类型：有标注用标注，没有就按尾表达式推断（形参类型已知）。
    fn lambda_return_typed(&mut self, node: &Node, param_types: &[String]) -> String {
        let annotated = node
            .children
            .iter()
            .rev()
            .any(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable));
        if annotated {
            return self.return_ty(node);
        }
        let saved_strs = std::mem::take(&mut self.str_vars);
        let saved_floats = std::mem::take(&mut self.float_vars);
        let saved_bools = std::mem::take(&mut self.bool_vars);
        let saved_records = std::mem::take(&mut self.record_vars);
        let params: Vec<String> = node
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .filter_map(|p| p.text.clone())
            .collect();
        for (index, name) in params.iter().enumerate() {
            let ty = param_types.get(index).cloned().unwrap_or_else(|| "i64".to_string());
            match ty.as_str() {
                "i8*" => {
                    self.str_vars.insert(name.clone());
                }
                "double" => {
                    self.float_vars.insert(name.clone());
                }
                "i32" => {
                    self.bool_vars.insert(name.clone());
                }
                other if other.starts_with('%') => {
                    self.record_vars
                        .insert(name.clone(), other.trim_start_matches('%').to_string());
                }
                // 整数是默认情形，不需要登记
                _ => {}
            }
        }
        let ret = match crate::eval::body_for(node) {
            Some(body) => {
                let tail = match body.kind {
                    NodeKind::Block => body
                        .children
                        .last()
                        .and_then(|stmt| stmt.children.first())
                        .unwrap_or(body),
                    _ => body,
                };
                // 恒等 lambda（v => v）：返回类型就是形参类型
                if let Some(name) = tail.text.clone() {
                    if let Some(index) =
                        params.iter().position(|param| param == &name)
                    {
                        if let Some(ty) = param_types.get(index) {
                            return ty.clone();
                        }
                    }
                }
                self.expr_type_of(tail)
            }
            None => "i64".to_string(),
        };
        self.str_vars = saved_strs;
        self.float_vars = saved_floats;
        self.bool_vars = saved_bools;
        self.record_vars = saved_records;
        ret
    }

    /// 取 %hi_vlist 的第 index 个字段（形状与 %hi_map 前两个字段相同）。
    fn vlist_field(&mut self, holder: &str, index: usize, ty: &str) -> String {
        let ptr = self.fresh();
        self.line(format!(
            "{ptr} = getelementptr %hi_vlist, %hi_vlist* {holder}, i32 0, i32 {index}"
        ));
        let out = self.fresh();
        self.line(format!("{out} = load {ty}, {ty}* {ptr}"));
        out
    }

    /// 值槽列表的元素类型（变量登记或 values() 的 V）。
    fn vlist_element_of(&mut self, node: &Node) -> Option<String> {
        if let NodeKind::Name = node.kind {
            let name = node.text.clone()?;
            return self.vlists.get(&name).cloned().filter(|v| !v.is_empty());
        }
        if node.kind != NodeKind::Call {
            return None;
        }
        let callee = node.children.first()?;
        if Self::member_method_name(callee) != "values" {
            return None;
        }
        self.map_value_llvm_typed(callee.children.first()?)
            .filter(|element| element == "double" || element == "i32")
    }

    /// 取 %hi_map 的第 index 个字段。
    fn map_field(&mut self, holder: &str, index: usize, ty: &str) -> String {
        let ptr = self.fresh();
        self.line(format!(
            "{ptr} = getelementptr %hi_map, %hi_map* {holder}, i32 0, i32 {index}"
        ));
        let out = self.fresh();
        self.line(format!("{out} = load {ty}, {ty}* {ptr}"));
        out
    }

    fn nth_arg(&mut self, node: &Node, index: usize) -> Result<(String, String), String> {
        let expr = node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .filter_map(|p| p.children.first())
            .nth(index)
            .ok_or_else(|| "缺少实参".to_string())?;
        self.emit_expr(expr)
    }

    fn first_arg(&mut self, node: &Node) -> Result<(String, String), String> {
        self.nth_arg(node, 0)
    }

    fn second_arg(&mut self, node: &Node) -> Result<(String, String), String> {
        self.nth_arg(node, 1)
    }

    fn require_map_value(&self, value: Option<&str>, method: &str) -> Result<String, String> {
        value.map(|value| value.to_string()).ok_or_else(|| {
            format!(
                "LLVM 后端无法确定映射的值类型（.{method} 需要 Map<Text, V> 的 V）：\
                 请给变量写上 Map<Text, V> 标注"
            )
        })
    }

    /// 把 set / remove 的三个出参组装成 %hi_map。
    fn build_map(
        &mut self,
        out_len: &str,
        out_keys: &str,
        out_values: &str,
    ) -> Result<(String, String), String> {
        let n = self.fresh();
        self.line(format!("{n} = load i64, i64* {out_len}"));
        let k = self.fresh();
        self.line(format!("{k} = load i8**, i8*** {out_keys}"));
        let v = self.fresh();
        self.line(format!("{v} = load %hi_val*, %hi_val** {out_values}"));
        let with_len = self.fresh();
        self.line(format!("{with_len} = insertvalue %hi_map undef, i64 {n}, 0"));
        let with_keys = self.fresh();
        self.line(format!(
            "{with_keys} = insertvalue %hi_map {with_len}, i8** {k}, 1"
        ));
        let complete = self.fresh();
        self.line(format!(
            "{complete} = insertvalue %hi_map {with_keys}, %hi_val* {v}, 2"
        ));
        Ok((complete, "%hi_map".to_string()))
    }

    /// values()：按 V 取一份快照。只有有对应列表类型的 V 才提供（见 map.md）。
    fn emit_map_values(
        &mut self,
        value_ty: &str,
        len_value: &str,
        values: &str,
    ) -> Result<(String, String), String> {
        // Number / Boolean 没有强类型列表：走带标签的值槽列表 %hi_vlist，
        // 元素就是 Map 里那份 %hi_val，打印与下标都按值槽标签处理。
        if value_ty == "double" || value_ty == "i32" {
            let out_ptr = self.entry_alloca("%hi_val*");
            self.line(format!("store %hi_val* null, %hi_val** {out_ptr}"));
            self.line(format!(
                "call void @hi_map_values_slots(i64 {len_value}, %hi_val* {values}, %hi_val** {out_ptr})"
            ));
            let items = self.fresh();
            self.line(format!("{items} = load %hi_val*, %hi_val** {out_ptr}"));
            let with_len = self.fresh();
            self.line(format!(
                "{with_len} = insertvalue %hi_vlist undef, i64 {len_value}, 0"
            ));
            let complete = self.fresh();
            self.line(format!(
                "{complete} = insertvalue %hi_vlist {with_len}, %hi_val* {items}, 1"
            ));
            return Ok((complete, "%hi_vlist".to_string()));
        }
        let (list_ty, elem_ty, runtime) = match value_ty {
            "i64" => ("%hi_ilist", "i64*", "hi_map_values_ints"),
            "i8*" => ("%hi_slist", "i8**", "hi_map_values_texts"),
            other if self.records.contains_key(other.trim_start_matches('%')) => {
                ("%hi_rlist", "i8**", "hi_map_values_objs")
            }
            other => {
                return Err(format!(
                    "LLVM 后端暂不支持 Map<Text, {other}>.values()：\
                     Json 没有对应的列表类型（见 map.md「原生后端边界」）"
                ))
            }
        };
        let out_ptr = self.entry_alloca(elem_ty);
        self.line(format!("store {elem_ty} null, {elem_ty}* {out_ptr}"));
        self.line(format!(
            "call void @{runtime}(i64 {len_value}, %hi_val* {values}, {elem_ty}* {out_ptr})"
        ));
        let items = self.fresh();
        self.line(format!("{items} = load {elem_ty}, {elem_ty}* {out_ptr}"));
        let with_len = self.fresh();
        self.line(format!(
            "{with_len} = insertvalue {list_ty} undef, i64 {len_value}, 0"
        ));
        let complete = self.fresh();
        self.line(format!(
            "{complete} = insertvalue {list_ty} {with_len}, {elem_ty} {items}, 1"
        ));
        Ok((complete, list_ty.to_string()))
    }

    /// lambda 是不是「把形参原样返回」（v => v）。
    fn lambda_is_identity(node: &Node) -> bool {
        let params: Vec<String> = node
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .filter_map(|p| p.text.clone())
            .collect();
        let Some(body) = crate::eval::body_for(node) else {
            return false;
        };
        let tail = match body.kind {
            NodeKind::Block => body
                .children
                .last()
                .and_then(|stmt| stmt.children.first())
                .unwrap_or(body),
            _ => body,
        };
        matches!(tail.kind, NodeKind::Name)
            && tail.text.as_ref().is_some_and(|name| params.first() == Some(name))
    }

    /// mapValues 的桥接函数：%hi_val → 拆成 V → 调 lambda → 装成 V2 的槽。
    fn emit_map_values_bridge(
        &mut self,
        node: &Node,
        value_ty: &str,
    ) -> Result<String, String> {
        let name = format!("hi_lamv_{}", self.lambda_defs.len());
        // 恒等（v => v）：直接搬运值槽
        if Self::lambda_is_identity(node) {
            let mut def = String::new();
            def.push_str(&format!(
                "define void @{name}(%hi_val* %out, %hi_val* %in) {{\nentry:\n"
            ));
            let value = self.fresh();
            def.push_str(&format!("  {value} = load %hi_val, %hi_val* %in\n"));
            def.push_str(&format!("  store %hi_val {value}, %hi_val* %out\n"));
            def.push_str("  ret void\n}\n\n");
            self.lambda_defs.push(def);
            return Ok(name);
        }
        let new_ret = self.lambda_return_typed(node, &[value_ty.to_string()]);
        let param_ty = if self.records.contains_key(value_ty.trim_start_matches('%')) {
            format!("{value_ty}*")
        } else {
            value_ty.to_string()
        };
        let inner = self.emit_lambda_typed(node, Some(&[param_ty.clone()]), Some(&new_ret))?;
        let name = format!("hi_lamv_{}", self.lambda_defs.len());
        let in_ptr = "%in".to_string();

        let saved = std::mem::take(&mut self.buf);
        let saved_indent = self.indent;
        let saved_allocas = std::mem::take(&mut self.entry_allocas);
        self.indent = 1;
        self.buf.clear();
        let (unboxed, _) = self.load_slot(value_ty, &in_ptr)?;
        // 记录形参在 lambda 里按指针接收（与函数形参同一口径）；其余按值
        let argument = if self.records.contains_key(value_ty.trim_start_matches('%')) {
            let slot = self.entry_alloca(value_ty);
            self.line(format!("store {value_ty} {unboxed}, {value_ty}* {slot}"));
            slot
        } else {
            unboxed
        };
        let called = self.fresh();
        self.line(format!(
            "{called} = call {new_ret} @{inner}({param_ty} {argument})"
        ));
        let boxed = self.box_value(&new_ret, &called)?;
        self.line(format!("store %hi_val {boxed}, %hi_val* %out"));
        self.line("ret void".to_string());
        let body = std::mem::replace(&mut self.buf, saved);
        let allocas = self.take_entry_allocas();
        self.indent = saved_indent;
        self.entry_allocas = saved_allocas;

        let mut def = String::new();
        // 出参 + 入参指针：Windows x64 上按值传 32 字节结构体的约定在
        // C 与手写 IR 之间不一致（见 0019），所以桥接函数只用指针。
        def.push_str(&format!(
            "define void @{name}(%hi_val* %out, %hi_val* %in) {{\nentry:\n"
        ));
        def.push_str(&allocas);
        def.push_str(&body);
        def.push_str("}\n\n");
        self.lambda_defs.push(def);
        Ok(name)
    }

    /// 把值按 V 的静态类型装进 %hi_val（SSA 值）。
    fn box_value(&mut self, ty: &str, value: &str) -> Result<String, String> {
        let (kind, field_i, field_f, field_p) = match ty {
            "i64" => ("1", value.to_string(), "0.0".to_string(), "null".to_string()),
            "double" => ("2", "0".to_string(), value.to_string(), "null".to_string()),
            "i32" => {
                let widened = self.widen(value, "i32", "i64")?;
                ("3", widened, "0.0".to_string(), "null".to_string())
            }
            "i8*" => ("4", "0".to_string(), "0.0".to_string(), value.to_string()),
            "%hi_json*" => (
                "6",
                "0".to_string(),
                "0.0".to_string(),
                self.cast(value, "%hi_json*", "i8*")?,
            ),
            other if self.records.contains_key(other.trim_start_matches('%')) => {
                let record = other.trim_start_matches('%').to_string();
                let slot = self.entry_alloca(other);
                self.line(format!("store {other} {value}, {other}* {slot}"));
                let raw = self.cast(&slot, &format!("{other}*"), "i8*")?;
                let size_ptr = self.fresh();
                self.line(format!(
                    "{size_ptr} = getelementptr %{record}, %{record}* null, i32 1"
                ));
                let size = self.fresh();
                self.line(format!("{size} = ptrtoint %{record}* {size_ptr} to i64"));
                let boxed = self.fresh();
                self.line(format!("{boxed} = call i8* @hi_record_box(i64 {size}, i8* {raw})"));
                ("5", "0".to_string(), "0.0".to_string(), boxed)
            }
            other => {
                return Err(format!(
                    "LLVM 后端暂不支持作为 Map 值的类型 {other}（只支持 Integer / Number / Boolean / Text / 记录 / Json）"
                ))
            }
        };
        let a = self.fresh();
        self.line(format!("{a} = insertvalue %hi_val undef, i64 {kind}, 0"));
        let b = self.fresh();
        self.line(format!("{b} = insertvalue %hi_val {a}, i64 {field_i}, 1"));
        let c = self.fresh();
        self.line(format!("{c} = insertvalue %hi_val {b}, double {field_f}, 2"));
        let d = self.fresh();
        self.line(format!("{d} = insertvalue %hi_val {c}, i8* {field_p}, 3"));
        Ok(d)
    }

    /// 装箱并落到一个 %hi_val 栈槽，返回槽指针（C 版 set / 数组元素写入用）。
    fn box_value_ptr(&mut self, ty: &str, value: &str) -> Result<String, String> {
        let boxed = self.box_value(ty, value)?;
        let slot = self.entry_alloca("%hi_val");
        self.line(format!("store %hi_val {boxed}, %hi_val* {slot}"));
        Ok(slot)
    }

    /// 从一个 %hi_val 栈槽按 V 的静态类型拆箱，返回 (SSA 值, 类型)。
    fn load_slot(&mut self, ty: &str, slot: &str) -> Result<(String, String), String> {
        let value = self.fresh();
        self.line(format!("{value} = load %hi_val, %hi_val* {slot}"));
        match ty {
            "i64" => {
                let out = self.fresh();
                self.line(format!("{out} = extractvalue %hi_val {value}, 1"));
                Ok((out, "i64".to_string()))
            }
            "double" => {
                let out = self.fresh();
                self.line(format!("{out} = extractvalue %hi_val {value}, 2"));
                Ok((out, "double".to_string()))
            }
            "i32" => {
                let wide = self.fresh();
                self.line(format!("{wide} = extractvalue %hi_val {value}, 1"));
                let out = self.fresh();
                self.line(format!("{out} = trunc i64 {wide} to i32"));
                Ok((out, "i32".to_string()))
            }
            "i8*" => {
                let out = self.fresh();
                self.line(format!("{out} = extractvalue %hi_val {value}, 3"));
                Ok((out, "i8*".to_string()))
            }
            "%hi_json*" => {
                let raw = self.fresh();
                self.line(format!("{raw} = extractvalue %hi_val {value}, 3"));
                let out = self.cast(&raw, "i8*", "%hi_json*")?;
                Ok((out, "%hi_json*".to_string()))
            }
            other if self.records.contains_key(other.trim_start_matches('%')) => {
                let record = other.trim_start_matches('%').to_string();
                let raw = self.fresh();
                self.line(format!("{raw} = extractvalue %hi_val {value}, 3"));
                // 缺失的槽（kind == 0）不能解引用：选择零值全局
                let kind = self.fresh();
                self.line(format!("{kind} = extractvalue %hi_val {value}, 0"));
                let has = self.fresh();
                self.line(format!("{has} = icmp ne i64 {kind}, 0"));
                let zero = self.fresh();
                self.line(format!(
                    "{zero} = getelementptr %{record}, %{record}* @.hi_zero_{record}, i32 0, i32 0"
                ));
                let zero_raw = self.cast(&zero, &format!("%{record}*"), "i8*")?;
                let chosen = self.fresh();
                self.line(format!("{chosen} = select i1 {has}, i8* {raw}, i8* {zero_raw}"));
                let pointer = self.cast(&chosen, "i8*", &format!("%{record}*"))?;
                let out = self.fresh();
                self.line(format!("{out} = load %{record}, %{record}* {pointer}"));
                Ok((out, format!("%{record}")))
            }
            other => Err(format!("LLVM 后端暂不支持拆箱类型 {other}")),
        }
    }

    /// 位转换（LLVM 的 bitcast 只接受同宽指针 / 标量）。
    fn cast(&mut self, value: &str, from: &str, to: &str) -> Result<String, String> {
        let out = self.fresh();
        if from == to {
            return Ok(value.to_string());
        }
        if from.ends_with('*') && to.ends_with('*') {
            self.line(format!("{out} = bitcast {from} {value} to {to}"));
        } else if from == "i64" && to == "i32" {
            self.line(format!("{out} = trunc i64 {value} to i32"));
        } else if from == "i32" && to == "i64" {
            self.line(format!("{out} = sext i32 {value} to i64"));
        } else {
            return Err(format!("LLVM 后端不支持 {from} → {to} 的转换"));
        }
        Ok(out)
    }

    /// V 的值打印器：`define void @f(%hi_val*)`，给 hi_print_map_fields 当回调。
    fn val_printer(&mut self, ty: &str) -> Result<String, String> {
        if let Some(name) = self.val_printers.get(ty) {
            return Ok(name.clone());
        }
        let name = format!("hi_valprint_{}", self.val_printers.len());
        let slot = "%v".to_string();
        let saved = std::mem::take(&mut self.buf);
        let saved_indent = self.indent;
        self.indent = 1;
        self.line(format!("define void @{name}(%hi_val* {slot}) {{"));
        self.line("entry:".to_string());
        // 打印器本身也是一个函数：它内部的临时槽同样必须落在入口块。
        let saved_entry = std::mem::take(&mut self.entry_allocas);
        self.print_slot_inner(ty, &slot)?;
        let entry = self.take_entry_allocas();
        self.entry_allocas = saved_entry;
        self.line("ret void".to_string());
        self.line("}".to_string());
        let def = Self::insert_entry_allocas(std::mem::replace(&mut self.buf, saved), &entry);
        self.indent = saved_indent;
        self.val_printer_defs.push(def);
        self.val_printers.insert(ty.to_string(), name.clone());
        Ok(name)
    }

    fn print_slot_inner(&mut self, ty: &str, slot: &str) -> Result<(), String> {
        let value = self.fresh();
        self.line(format!("{value} = load %hi_val, %hi_val* {slot}"));
        match ty {
            "i64" => {
                let out = self.fresh();
                self.line(format!("{out} = extractvalue %hi_val {value}, 1"));
                self.line(format!("call void @hi_print_int(i64 {out})"));
            }
            "double" => {
                let out = self.fresh();
                self.line(format!("{out} = extractvalue %hi_val {value}, 2"));
                self.line(format!("call void @hi_print_float(double {out})"));
            }
            "i32" => {
                let wide = self.fresh();
                self.line(format!("{wide} = extractvalue %hi_val {value}, 1"));
                let out = self.fresh();
                self.line(format!("{out} = trunc i64 {wide} to i32"));
                self.line(format!("call void @hi_print_bool(i32 {out})"));
            }
            "i8*" => {
                let out = self.fresh();
                self.line(format!("{out} = extractvalue %hi_val {value}, 3"));
                self.line(format!("call void @hi_print_str(i8* {out})"));
            }
            "%hi_json*" => {
                let raw = self.fresh();
                self.line(format!("{raw} = extractvalue %hi_val {value}, 3"));
                let out = self.cast(&raw, "i8*", "%hi_json*")?;
                self.line(format!("call void @hi_print_json_value(%hi_json* {out})"));
            }
            other if self.records.contains_key(other.trim_start_matches('%')) => {
                let record = other.trim_start_matches('%').to_string();
                let raw = self.fresh();
                self.line(format!("{raw} = extractvalue %hi_val {value}, 3"));
                let pointer = self.cast(&raw, "i8*", &format!("%{record}*"))?;
                let fields = self.records.get(&record).cloned().unwrap_or_default();
                self.print_record(&record, &pointer, &fields, true)?;
            }
            other => {
                return Err(format!(
                    "LLVM 后端暂不支持打印值为 {other} 的 Map（只支持 Integer / Number / Boolean / Text / 记录 / Json）"
                ))
            }
        }
        Ok(())
    }

    /// List<Record> 形参：登记元素记录名，函数体里的 users[0].name 才解析得出来。
    fn register_rlist_params(&mut self, node: &Node) {
        for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
            if self.param_ty(param) != "%hi_rlist" {
                continue;
            }
            if let Some(record) = Self::type_node_of(param)
                .and_then(|annotation| self.record_element_of_annotation(annotation))
            {
                let name = param.text.clone().unwrap_or_default();
                self.record_lists.insert(name, record);
            }
        }
        // Map / MapEntry 列表形参的 V（形参注解里带着 K / V）
        for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
            let name = param.text.clone().unwrap_or_default();
            let ty = self.param_ty(param);
            match ty.as_str() {
                "%hi_map" => {
                    if let Some(value) = Self::type_node_of(param)
                        .and_then(|annotation| self.map_value_of_annotation(annotation))
                    {
                        self.map_values.insert(name, value);
                    }
                }
                "%hi_entries" => {
                    if let Some(value) = Self::type_node_of(param)
                        .and_then(|annotation| self.entry_value_of_annotation(annotation))
                    {
                        self.entry_values.insert(name, value);
                    }
                }
                _ => {}
            }
        }
    }

    /// 静态门面的根名。这些名字在函数体里不是变量（例如 Fs.list(...)），
    /// 不能当成 i64 实例方法分派，否则会把门面名当变量求值。
    fn is_static_facade_root(name: &str) -> bool {
        matches!(
            name,
            "Integer"
                | "Math"
                | "Fs"
                | "Process"
                | "Log"
                | "Time"
                | "Regex"
                | "Json"
                | "Duration"
                | "DateTime"
                | "Iter"
                | "Map"
                | "String"
                | "Text"
        )
    }

    /// 清空上一轮函数体留下的变量类型记录。
    fn reset_var_types(&mut self) {
        self.slots.clear();
        self.str_vars.clear();
        self.float_vars.clear();
        self.bool_vars.clear();
        self.value_kinds.clear();
        self.lists.clear();
        self.str_lists.clear();
        self.maps.clear();
        self.map_values.clear();
        self.entry_lists.clear();
        self.entry_values.clear();
        self.vlists.clear();
        self.cells.clear();
        self.record_vars.clear();
        self.record_lists.clear();
        self.class_vars.clear();
        self.datetime_vars.clear();
        self.duration_vars.clear();
        self.dt_result_vars.clear();
        self.regex_vars.clear();
        self.json_vars.clear();
        self.regex_result_vars.clear();
        self.json_result_vars.clear();
        self.json_str_result_vars.clear();
        self.json_error_vars.clear();
        self.slot_names.clear();
        self.terminated = false;
        self.last_was_label = false;
        self.restore_globals();
    }

    /// 把顶层变量（internal global）登记回变量表：
    /// 函数体里引用 primes / is-composite 时，槽名直接就是全局符号 @g_xxx.slot。
    fn restore_globals(&mut self) {
        let globals = self.globals.clone();
        for (name, symbol) in globals {
            self.slots.insert(name, symbol);
        }
        let regs = std::mem::take(&mut self.global_regs);
        for reg in &regs {
            let name = reg.name.clone();
            let value = reg.value.clone().unwrap_or_default();
            match reg.tag {
                "str" => {
                    self.str_vars.insert(name);
                }
                "float" => {
                    self.float_vars.insert(name);
                }
                "bool" => {
                    self.bool_vars.insert(name);
                }
                "list" => {
                    self.lists.insert(name);
                }
                "slist" => {
                    self.str_lists.insert(name);
                }
                "map" => {
                    self.map_values.insert(name.clone(), value);
                    self.maps.insert(name);
                }
                "entry" => {
                    self.entry_values.insert(name.clone(), value);
                    self.entry_lists.insert(name);
                }
                "vlist" => {
                    self.vlists.insert(name, value);
                }
                "cell" => {
                    self.cells.insert(name);
                }
                "record" => {
                    self.record_vars.insert(name, value);
                }
                "rlist" => {
                    self.record_lists.insert(name, value);
                }
                "class" => {
                    self.class_vars.insert(name, value);
                }
                "dt" => {
                    self.datetime_vars.insert(name);
                }
                "dur" => {
                    self.duration_vars.insert(name);
                }
                "dt_result" => {
                    self.dt_result_vars.insert(name);
                }
                "regex" => {
                    self.regex_vars.insert(name);
                }
                "json" => {
                    self.json_vars.insert(name);
                }
                "regex_result" => {
                    self.regex_result_vars.insert(name);
                }
                "json_result" => {
                    self.json_result_vars.insert(name);
                }
                "json_str_result" => {
                    self.json_str_result_vars.insert(name);
                }
                "json_error" => {
                    self.json_error_vars.insert(name);
                }
                "record_result" => {
                    self.record_result_vars.insert(name, value);
                }
                "plain_result" => {
                    self.plain_result_vars.insert(name);
                }
                _ => {}
            }
        }
        self.global_regs = regs;
    }

    /// 顶层声明落地之后，按它登记到的变量表反查种类，记进 global_regs。
    fn capture_global_reg(&mut self, name: &str) {
        let mut reg = GlobalReg {
            name: name.to_string(),
            tag: "",
            value: None,
        };
        if self.lists.contains(name) {
            reg.tag = "list";
        } else if self.str_lists.contains(name) {
            reg.tag = "slist";
        } else if self.record_lists.contains_key(name) {
            reg.tag = "rlist";
            reg.value = self.record_lists.get(name).cloned();
        } else if self.record_vars.contains_key(name) {
            reg.tag = "record";
            reg.value = self.record_vars.get(name).cloned();
        } else if self.class_vars.contains_key(name) {
            reg.tag = "class";
            reg.value = self.class_vars.get(name).cloned();
        } else if self.maps.contains(name) {
            reg.tag = "map";
            reg.value = self.map_values.get(name).cloned();
        } else if self.entry_lists.contains(name) {
            reg.tag = "entry";
            reg.value = self.entry_values.get(name).cloned();
        } else if self.vlists.contains_key(name) {
            reg.tag = "vlist";
            reg.value = self.vlists.get(name).cloned();
        } else if self.cells.contains(name) {
            reg.tag = "cell";
        } else if self.datetime_vars.contains(name) {
            reg.tag = "dt";
        } else if self.duration_vars.contains(name) {
            reg.tag = "dur";
        } else if self.dt_result_vars.contains(name) {
            reg.tag = "dt_result";
        } else if self.regex_vars.contains(name) {
            reg.tag = "regex";
        } else if self.json_vars.contains(name) {
            reg.tag = "json";
        } else if self.regex_result_vars.contains(name) {
            reg.tag = "regex_result";
        } else if self.json_result_vars.contains(name) {
            reg.tag = "json_result";
        } else if self.json_str_result_vars.contains(name) {
            reg.tag = "json_str_result";
        } else if self.json_error_vars.contains(name) {
            reg.tag = "json_error";
        } else if let Some(record) = self.record_result_vars.get(name).cloned() {
            reg.tag = "record_result";
            reg.value = Some(record);
        } else if self.plain_result_vars.contains(name) {
            reg.tag = "plain_result";
        } else if self.str_vars.contains(name) {
            reg.tag = "str";
        } else if self.float_vars.contains(name) {
            reg.tag = "float";
        } else if self.bool_vars.contains(name) {
            reg.tag = "bool";
        } else {
            return;
        }
        self.global_regs.push(reg);
    }

    /// 绑定一个形参：record / class 以指针传入，直接把实参寄存器当作栈槽；
    /// 其余类型在入口块 alloca + store。
    /// 同名绑定换了类型时，先把旧类型的登记清干净。
    ///
    /// 类型是按变量名全局记账的（没有作用域栈）：同一个 `e` 可能先在
    /// `Err(纯文本)` 上绑定成 `i8*`、后面又绑成 `JsonError`。不清旧账的话，
    /// 类型查询链上靠前的那一档会盖住后一档（见 result_record 的两条回归）。
    fn forget_name(&mut self, name: &str) {
        self.str_vars.remove(name);
        self.float_vars.remove(name);
        self.bool_vars.remove(name);
        self.value_kinds.remove(name);
        self.datetime_vars.remove(name);
        self.duration_vars.remove(name);
        self.dt_result_vars.remove(name);
        self.lists.remove(name);
        self.str_lists.remove(name);
        self.maps.remove(name);
        self.map_values.remove(name);
        self.entry_lists.remove(name);
        self.entry_values.remove(name);
        self.vlists.remove(name);
        self.cells.remove(name);
        self.regex_vars.remove(name);
        self.json_vars.remove(name);
        self.regex_result_vars.remove(name);
        self.json_result_vars.remove(name);
        self.json_str_result_vars.remove(name);
        self.json_error_vars.remove(name);
        self.record_vars.remove(name);
        self.class_vars.remove(name);
        self.record_lists.remove(name);
        self.record_result_vars.remove(name);
        self.record_result_errors.remove(name);
        self.plain_result_vars.remove(name);
    }

    fn bind_param(&mut self, head: &mut String, name: &str, ty: &str) {
        self.forget_name(name);
        if let Some(record) = ty.strip_suffix('*') {
            if let Some(record) = record.strip_prefix('%') {
                if self.records.contains_key(record) {
                    self.slots.insert(name.to_string(), format!("%{name}.arg"));
                    self.record_vars.insert(name.to_string(), record.to_string());
                    return;
                }
            }
        }
        if let Some(class) = ty.strip_prefix("%hi_cls_").and_then(|c| c.strip_suffix('*')) {
            self.slots.insert(name.to_string(), format!("%{name}.arg"));
            self.class_vars.insert(name.to_string(), class.to_string());
            return;
        }
        let slot = self.slot_name(&name);
        let _ = writeln!(head, "  {slot} = alloca {ty}");
        let _ = writeln!(head, "  store {ty} %{name}.arg, {ty}* {slot}");
        self.slots.insert(name.to_string(), slot);
        match ty {
            "i8*" => {
                self.str_vars.insert(name.to_string());
            }
            "double" => {
                self.float_vars.insert(name.to_string());
            }
            "i32" => {
                self.bool_vars.insert(name.to_string());
            }
            "%hi_ilist" => {
                self.lists.insert(name.to_string());
            }
            "%hi_slist" => {
                self.str_lists.insert(name.to_string());
            }
            "%hi_vlist" => {
                self.vlists.insert(name.to_string(), String::new());
            }
            "%hi_map" => {
                self.maps.insert(name.to_string());
            }
            "%hi_cell*" => {
                self.cells.insert(name.to_string());
            }
            "%hi_datetime" => {
                self.datetime_vars.insert(name.to_string());
            }
            "%hi_duration" => {
                self.duration_vars.insert(name.to_string());
            }
            "%hi_dt_result" => {
                self.dt_result_vars.insert(name.to_string());
            }
            "%hi_regex*" => {
                self.regex_vars.insert(name.to_string());
            }
            "%hi_json*" => {
                self.json_vars.insert(name.to_string());
            }
            "%hi_regex_result" => {
                self.regex_result_vars.insert(name.to_string());
            }
            "%hi_json_result" => {
                self.json_result_vars.insert(name.to_string());
            }
            _ => {}
        }
    }

    fn param_ty(&self, node: &Node) -> String {
        let Some(annotation) = Self::type_node_of(node) else {
            return "i8*".to_string();
        };
        let name = annotation.text.clone().unwrap_or_default();
        if name.starts_with("Result") {
            return "%hi_result".to_string();
        }
        if self.union_types.contains(&name) {
            return "i64".to_string();
        }
        self.llvm_param_type_of_annotation(annotation)
    }

    /// 无返回标注时，函数体的**块尾**是不是「只做副作用」的调用。
    ///
    /// 解释器对 `fn show() { print(1) }` 返回 None；两个直译后端此前一律默认
    /// `i8*`，块尾调用就被当成返回值去 widen，报「无法把 void 提升到 i8*」
    /// （C 侧是同一根因的编译错误）。这里只在「无标注 + 块尾是 unit 调用」这一种
    /// 组合上把返回值定为 void，其余无标注函数（`fn f() { "hi" }`）仍按 Text。
    ///
    /// 判断是**纯语法**的保守近似（与 cbackend 的同名函数同一口径）：只认
    /// print / write / Log.setLevel 与已登记为 void 的用户函数 / 方法；
    /// 块尾是 if / switch 时不展开。
    fn tail_is_unit_expr(&self, node: &Node) -> bool {
        let Some(body) = crate::eval::body_for(node) else {
            return false;
        };
        let mut tail = body;
        loop {
            match tail.kind {
                NodeKind::Block => match tail.children.last() {
                    Some(last) => tail = last,
                    None => return false,
                },
                NodeKind::ExprStmt => match tail.children.first() {
                    Some(inner) => tail = inner,
                    None => return false,
                },
                _ => break,
            }
        }
        self.expr_is_unit_call(tail)
    }

    /// 这个表达式求值后是不是 Unit（没有值可返回）。
    fn expr_is_unit_call(&self, expr: &Node) -> bool {
        if expr.kind != NodeKind::Call {
            return false;
        }
        let Some(callee) = expr.children.first() else {
            return false;
        };
        if callee.kind == NodeKind::Name {
            let name = callee.text.clone().unwrap_or_default();
            if name == "print" || name == "write" {
                return true;
            }
            return self.fn_ret.get(&name).is_some_and(|ty| ty == "void");
        }
        if callee.kind == NodeKind::Member {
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
            for owner in [self.class_vars.get(&base), self.record_vars.get(&base)]
                .into_iter()
                .flatten()
            {
                if self
                    .method_returns
                    .get(&(owner.clone(), method.clone()))
                    .is_some_and(|ty| ty == "void")
                {
                    return true;
                }
            }
        }
        false
    }

    fn return_ty(&self, node: &Node) -> String {
        let Some(annotation) = Self::return_type_node_of(node) else {
            // 无返回标注：块尾只做副作用时按 None（见 tail_is_unit_expr）
            if self.tail_is_unit_expr(node) {
                return "void".to_string();
            }
            return "i8*".to_string();
        };
        let name = annotation.text.clone().unwrap_or_default();
        if name.starts_with("Result") {
            return "%hi_result".to_string();
        }
        if name == "None" {
            return "void".to_string();
        }
        if self.union_types.contains(&name) {
            return "i64".to_string();
        }
        self.llvm_value_type_of_annotation(annotation)
    }

    fn emit_body(&mut self, body: &Node, ret: &str) -> Result<(), String> {
        // return 语句按函数声明的返回类型生成；方法 / lambda / 入口全部经过这里。
        self.ret_ty = ret.to_string();
        if body.kind != NodeKind::Block {
            return self.emit_tail(body, ret);
        }
        let count = body.children.len();
        // 同一层里的显式 return 之后，后续语句不可达：它们按普通语句生成，
        // 不再当作函数尾表达式（否则会把 void 表达式当成返回值去 widen）。
        let mut dead = false;
        for (index, stmt) in body.children.iter().enumerate() {
            let is_last = index + 1 == count;
            if !dead && is_last && ret != "void" {
                if stmt.kind == NodeKind::ExprStmt {
                    if let Some(inner) = stmt.children.first() {
                        // return 是语句（交给 emit_stmt）；其余一元运算（-x / not / ~x）
                        // 都是值，作为尾表达式返回（`-1` 曾经被误判成语句而丢成 0）
                        let is_return = inner.kind == NodeKind::Unary
                            && inner.text.as_deref() == Some("return");
                        if !is_return {
                            return self.emit_tail(inner, ret);
                        }
                    }
                }
                if stmt.kind == NodeKind::If || stmt.kind == NodeKind::Switch {
                    return self.emit_tail(stmt, ret);
                }
            }
            self.emit_stmt(stmt)?;
            if stmt_is_return(stmt) {
                dead = true;
            }
        }
        if ret == "void" {
            self.line("ret void".to_string());
        } else {
            self.line(format!("ret {ret} {}", self.zero_of(ret)));
        }
        Ok(())
    }

    fn emit_tail(&mut self, node: &Node, ret: &str) -> Result<(), String> {
        // 显式 return 出现在尾位置（if 分支、块末位）时按 return 语句生成
        if node.kind == NodeKind::Unary && node.text.as_deref() == Some("return") {
            return self.emit_return(node);
        }
        if node.kind == NodeKind::If {
            let branches: Vec<&Node> = node.children.iter().skip(1).collect();
            let cond = &node.children[0];
            let (cond_v, cond_t) = self.emit_expr(cond)?;
            let condition = self.as_i1(&cond_v, &cond_t);
            let then_label = self.fresh_label("then");
            let else_label = self.fresh_label("else");
            let end_label = self.fresh_label("end");
            self.line(format!("br i1 {condition}, label %{then_label}, label %{else_label}"));
            self.line(format!("{then_label}:"));
            self.emit_tail(branches[0], ret)?;
            self.line(format!("{else_label}:"));
            if let Some(else_branch) = branches.get(1) {
                self.emit_tail(else_branch, ret)?;
            } else {
                self.line(format!("ret {ret} {}", self.zero_of(ret)));
            }
            self.line(format!("{end_label}:"));
            self.line(format!("ret {ret} {}", self.zero_of(ret)));
            return Ok(());
        }
        if node.kind == NodeKind::Switch {
            // 尾位置的 switch 与语句位置共用同一套骨架（C 后端同样如此）。
            // 这里曾经自己再实现一遍，结果 `_ => 20` 的默认分支标签记了却从没跳过去，
            // 比较链末尾直接落成零值 —— switch 尾表达式在有默认分支时静默算错。
            self.emit_switch_with(node, |backend, arm| backend.emit_tail(arm, ret))?;
            // 所有分支都以 ret 收尾，汇合块不可达：给它一条终结指令
            self.line(format!("ret {ret} {}", self.zero_of(ret)));
            return Ok(());
        }
        if node.kind == NodeKind::Block {
            let count = node.children.len();
            let mut dead = false;
            for (index, stmt) in node.children.iter().enumerate() {
                if !dead && index + 1 == count {
                    if stmt.kind == NodeKind::ExprStmt {
                        if let Some(inner) = stmt.children.first() {
                            return self.emit_tail(inner, ret);
                        }
                    }
                    return self.emit_tail(stmt, ret);
                }
                self.emit_stmt(stmt)?;
                if stmt_is_return(stmt) {
                    dead = true;
                }
            }
            self.line(format!("ret {ret} {}", self.zero_of(ret)));
            return Ok(());
        }
        let (value, ty) = self.emit_expr(node)?;
        if ty != ret && ret != "void" {
            let widened = self.widen(&value, &ty, ret)?;
            self.line(format!("ret {ret} {widened}"));
            return Ok(());
        }
        self.line(format!("ret {ty} {value}"));
        Ok(())
    }

    /// `return <expr>` / 裸 `return`：按当前函数的返回类型生成 `ret <ty> <value>`。
    ///
    /// 生成后把 `terminated` 置位：后续指令会由 `line()` 先补死块标签，
    /// 保证每个基本块都以终结指令收尾（break / continue 走同一套机制）。
    fn emit_return(&mut self, node: &Node) -> Result<(), String> {
        let ret = self.ret_ty.clone();
        if ret.is_empty() {
            return Err("return 出现在函数之外".to_string());
        }
        if self.in_comptime {
            return Err(
                "comptime 块内的 return 只能作为块的最后一条语句（解释器把它当作块值）".to_string(),
            );
        }
        if ret == "void" {
            // void 函数里的 `return expr`：只求值，值被丢弃（与解释器一致）
            if let Some(value) = node.children.first() {
                self.emit_expr(value)?;
            }
            self.line("ret void".to_string());
        } else {
            match node.children.first() {
                Some(value) => {
                    let (raw, ty) = self.emit_expr(value)?;
                    let value = if ty == ret {
                        raw
                    } else {
                        self.widen(&raw, &ty, &ret)?
                    };
                    self.line(format!("ret {ret} {value}"));
                }
                None => {
                    let zero = self.zero_of(&ret);
                    self.line(format!("ret {ret} {zero}"));
                }
            }
        }
        self.terminated = true;
        Ok(())
    }

    /// 进入一个循环体：记住 break / continue 的跳转目标。
    fn push_loop(&mut self, break_label: &str, continue_label: &str) {
        self.break_labels.push(break_label.to_string());
        self.continue_labels.push(continue_label.to_string());
    }

    fn pop_loop(&mut self) {
        self.break_labels.pop();
        self.continue_labels.pop();
    }

    fn fresh_label(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}{}", self.counter)
    }
}
impl<'a> Llvm<'a> {
    fn emit_stmt(&mut self, node: &Node) -> Result<(), String> {
        match node.kind {
            NodeKind::Decl => self.emit_decl(node),
            // 语句位置的后置 when
            NodeKind::ExprStmt if is_postfix_when(node) => {
                let binary = node
                    .children
                    .first()
                    .ok_or_else(|| "when 缺少内容".to_string())?;
                let (cond, cond_ty) = self.emit_expr(&binary.children[1])?;
                let condition = self.as_i1(&cond, &cond_ty);
                let then_label = self.fresh_label("when");
                let end_label = self.fresh_label("done");
                self.line(format!("br i1 {condition}, label %{then_label}, label %{end_label}"));
                self.line(format!("{then_label}:"));
                // 分支体可能是语句（break / continue / 赋值），不能一律当表达式求值
                let guarded = &binary.children[0];
                if matches!(
                    guarded.kind,
                    NodeKind::Decl
                        | NodeKind::If
                        | NodeKind::While
                        | NodeKind::For
                        | NodeKind::Switch
                        | NodeKind::Block
                        | NodeKind::ExprStmt
                ) {
                    self.emit_stmt(guarded)?;
                } else {
                    self.emit_expr(guarded)?;
                }
                self.line(format!("br label %{end_label}"));
                self.line(format!("{end_label}:"));
                Ok(())
            }
            NodeKind::ExprStmt => {
                // break / continue 是带关键字文本、没有子节点的 ExprStmt（见 parser）
                if let Some(keyword) = node.text.as_deref() {
                    if keyword == "break" || keyword == "continue" {
                        let target = if keyword == "break" {
                            self.break_labels.last().cloned()
                        } else {
                            self.continue_labels.last().cloned()
                        };
                        let Some(target) = target else {
                            return Err(format!("{keyword} 出现在循环之外"));
                        };
                        self.line(format!("br label %{target}"));
                        self.terminated = true;
                        return Ok(());
                    }
                }
                if let Some(inner) = node.children.first() {
                    if inner.kind == NodeKind::Unary && inner.text.as_deref() == Some("return") {
                        return self.emit_return(inner);
                    }
                    self.emit_expr(inner)?;
                }
                Ok(())
            }
            NodeKind::If => self.emit_if(node),
            NodeKind::While => self.emit_while(node),
            NodeKind::For => self.emit_for(node),
            NodeKind::Switch => self.emit_switch(node),
            NodeKind::Block => {
                // 块内若解析了 JSON / 编译了正则，就在块入口记标记、出口归还句柄，
                // 循环体每轮都会释放（见 cbackend_native.c）。
                let mark = if contains_native_alloc(node) {
                    let name = self.fresh();
                    self.line(format!("{name} = call i64 @hi_native_mark()"));
                    Some(name)
                } else {
                    None
                };
                for stmt in &node.children {
                    self.emit_stmt(stmt)?;
                }
                if let Some(mark) = mark {
                    self.line(format!("call void @hi_native_release(i64 {mark})"));
                }
                Ok(())
            }
            NodeKind::TypeAlias
            | NodeKind::Import
            | NodeKind::Fn
            | NodeKind::Record
            | NodeKind::Class
            | NodeKind::Interface
            | NodeKind::Extend
            | NodeKind::Namespace
            | NodeKind::Using
            | NodeKind::Test
            | NodeKind::Class
            | NodeKind::Interface
            | NodeKind::Extend => Ok(()),
            // 语句位置的 comptime { ... }：求值一次后丢掉值（副作用仍只发生一次）
            NodeKind::Macro if node.text.is_none() => {
                self.emit_expr(node)?;
                Ok(())
            }
            // 具名宏定义：生成期就展开掉了，没有运行期代码（与解释器同口径）
            NodeKind::Macro => Ok(()),
            // 裸表达式（switch 分支体、末尾表达式等）
            NodeKind::Call | NodeKind::Binary | NodeKind::Unary | NodeKind::Literal
            | NodeKind::Name | NodeKind::Quote | NodeKind::MacroCall => {
                self.emit_expr(node)?;
                Ok(())
            }
            other => Err(format!("LLVM 后端暂不支持 {}", other.as_str())),
        }
    }

    /// 注解里的 Result 记录载荷：Ok 侧是已声明的记录时返回 (记录名, Err 是否 JsonError)。
    fn result_shape_of_annotation(&self, node: &Node) -> Option<(String, bool)> {
        let annotation = node
            .children
            .iter()
            .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable))?;
        if annotation.text.as_deref() != Some("Result") {
            return None;
        }
        let ok = annotation.children.first()?.text.clone().unwrap_or_default();
        if !self.records.contains_key(&ok) {
            return None;
        }
        let err_json = annotation
            .children
            .get(1)
            .and_then(|c| c.text.clone())
            .as_deref()
            == Some("JsonError");
        Some((ok, err_json))
    }

    /// 表达式是不是 `Duration.parse(...)`：它的 Ok 载荷要绑成 Duration。
    fn is_duration_parse(node: &Node) -> bool {
        call_qualified(node).as_deref() == Some("Duration.parse")
    }

    /// 记录载荷的 Result 变量，Err 侧是不是 JsonError。
    fn record_result_err_json(&self, node: &Node) -> bool {
        if node.kind != NodeKind::Name {
            return false;
        }
        self.record_result_errors
            .contains(&node.text.clone().unwrap_or_default())
    }

    /// 某个表达式是 Result 变量时的记录载荷（只认已声明过的变量）。
    fn record_result_of(&self, node: &Node) -> Option<String> {
        if node.kind != NodeKind::Name {
            return None;
        }
        self.record_result_vars
            .get(&node.text.clone().unwrap_or_default())
            .cloned()
    }

    /// 带目标记录的 Json.parse：解析成树后逐字段填进堆上的记录实例。
    ///
    /// 取值规则与错误文案在 cbackend_native.c（与 C 后端共用同一份），
    /// 这里只生成逐字段的取值调用与 hi_result 的组装。
    fn emit_typed_json_parse_decl(
        &mut self,
        name: &str,
        record: &str,
        text: &Node,
    ) -> Result<(), String> {
        let fields = self
            .records
            .get(record)
            .cloned()
            .ok_or_else(|| format!("LLVM 后端未知记录 {record}"))?;
        let nullable = self
            .record_nullable
            .get(record)
            .cloned()
            .unwrap_or_default();
        let declared_types = self
            .record_field_types
            .get(record)
            .cloned()
            .unwrap_or_default();
        for (index, (field, _)) in fields.iter().enumerate() {
            let declared = declared_types
                .get(index)
                .cloned()
                .unwrap_or_else(|| "Integer".to_string());
            let is_nullable = nullable.get(index).copied().unwrap_or(false);
            let scalar = matches!(
                declared.as_str(),
                "Integer"
                    | "int"
                    | "Number"
                    | "number"
                    | "Decimal"
                    | "decimal"
                    | "Boolean"
                    | "bool"
                    | "String"
                    | "Text"
            );
            if !scalar || is_nullable {
                return Err(format!(
                    "LLVM 后端暂不支持把 Json.parse 落到 {record}.{field}：字段类型是 {declared}{}，记录载荷只覆盖非空标量字段（见 docs/stdlib/core/json.md「原生后端边界」）",
                    if is_nullable { "?" } else { "" }
                ));
            }
        }
        let (text_value, text_ty) = self.emit_expr(text)?;
        if text_ty != "i8*" {
            return Err("LLVM 后端 Json.parse 需要字符串实参".to_string());
        }
        self.used_native = true;
        let flag = self.entry_alloca("i32");
        let tree = self.entry_alloca("%hi_json*");
        let message = self.entry_alloca("i8*");
        let path = self.entry_alloca("i8*");
        let position = self.entry_alloca("i64");
        let has_position = self.entry_alloca("i32");
        let result_slot = self.entry_alloca("%hi_result");
        self.line(format!("store i32 0, i32* {flag}"));
        self.line(format!("store %hi_json* null, %hi_json** {tree}"));
        self.line(format!("store i8* null, i8** {message}"));
        self.line(format!("store i8* null, i8** {path}"));
        self.line(format!("store i64 0, i64* {position}"));
        self.line(format!("store i32 0, i32* {has_position}"));
        self.line(format!(
            "call void @hi_json_parse_ptr(i8* {text_value}, i32* {flag}, %hi_json** {tree}, i8** {message}, i8** {path}, i64* {position}, i32* {has_position})"
        ));
        let parse_flag = self.fresh();
        self.line(format!("{parse_flag} = load i32, i32* {flag}"));
        let parse_failed = self.fresh();
        self.line(format!("{parse_failed} = icmp ne i32 {parse_flag}, 0"));
        let parse_err_label = self.fresh_label("json_parse_err");
        let ok_label = self.fresh_label("json_parse_ok");
        let field_err_label = self.fresh_label("json_field_err");
        let done_label = self.fresh_label("json_field_done");
        let end_label = self.fresh_label("json_parse_end");
        self.line(format!(
            "br i1 {parse_failed}, label %{parse_err_label}, label %{ok_label}"
        ));

        // 解析失败：path 为空、position 是字符下标
        self.line(format!("{parse_err_label}:"));
        let err_message = self.fresh();
        self.line(format!("{err_message} = load i8*, i8** {message}"));
        let err_path = self.fresh();
        self.line(format!("{err_path} = load i8*, i8** {path}"));
        let err_position = self.fresh();
        self.line(format!("{err_position} = load i64, i64* {position}"));
        let err_has = self.fresh();
        self.line(format!("{err_has} = load i32, i32* {has_position}"));
        let parse_error = self.fresh();
        self.line(format!(
            "{parse_error} = call i8* @hi_json_error_new(i8* {err_message}, i8* {err_path}, i64 {err_position}, i32 {err_has})"
        ));
        let parse_tagged = self.fresh();
        self.line(format!(
            "{parse_tagged} = insertvalue %hi_result zeroinitializer, i32 1, 0"
        ));
        let parse_with_message = self.fresh();
        self.line(format!(
            "{parse_with_message} = insertvalue %hi_result {parse_tagged}, i8* {err_message}, 2"
        ));
        let parse_complete = self.fresh();
        self.line(format!(
            "{parse_complete} = insertvalue %hi_result {parse_with_message}, i8* {parse_error}, 3"
        ));
        self.line(format!(
            "store %hi_result {parse_complete}, %hi_result* {result_slot}"
        ));
        self.line(format!("br label %{end_label}"));

        // 解析成功：逐字段取值
        self.line(format!("{ok_label}:"));
        let size_pointer = self.fresh();
        self.line(format!(
            "{size_pointer} = getelementptr %{record}, %{record}* null, i32 1"
        ));
        let record_size = self.fresh();
        self.line(format!("{record_size} = ptrtoint %{record}* {size_pointer} to i64"));
        let storage = self.fresh();
        self.line(format!(
            "{storage} = call i8* @hi_result_record_box(i8* null, i64 {record_size})"
        ));
        let instance = self.fresh();
        self.line(format!("{instance} = bitcast i8* {storage} to %{record}*"));
        let tree_value = self.fresh();
        self.line(format!("{tree_value} = load %hi_json*, %hi_json** {tree}"));
        for (index, (field, field_ty)) in fields.iter().enumerate() {
            let (key_name, key_len) = self.string_constant(field);
            let key_pointer = self.fresh();
            self.line(format!(
                "{key_pointer} = getelementptr inbounds [{key_len} x i8], [{key_len} x i8]* {key_name}, i64 0, i64 0"
            ));
            let field_pointer = self.fresh();
            self.line(format!(
                "{field_pointer} = getelementptr %{record}, %{record}* {instance}, i32 0, i32 {index}"
            ));
            let extractor = match field_ty.as_str() {
                "i64" => "hi_json_field_int",
                "double" => "hi_json_field_float",
                "i32" => "hi_json_field_bool",
                _ => "hi_json_field_string",
            };
            let is_nullable = i32::from(nullable.get(index).copied().unwrap_or(false));
            let status = self.fresh();
            self.line(format!(
                "{status} = call i32 @{extractor}(%hi_json* {tree_value}, i8* {key_pointer}, i32 {is_nullable}, {field_ty}* {field_pointer}, i8** {message}, i8** {path})"
            ));
            let failed = self.fresh();
            self.line(format!("{failed} = icmp eq i32 {status}, 0"));
            let next_label = self.fresh_label("json_field_next");
            self.line(format!(
                "br i1 {failed}, label %{field_err_label}, label %{next_label}"
            ));
            self.line(format!("{next_label}:"));
        }
        let ok_complete = self.fresh();
        self.line(format!(
            "{ok_complete} = insertvalue %hi_result zeroinitializer, i8* {storage}, 3"
        ));
        self.line(format!(
            "store %hi_result {ok_complete}, %hi_result* {result_slot}"
        ));
        self.line(format!("br label %{done_label}"));

        // 字段失败：形状错误（position 为 null）
        self.line(format!("{field_err_label}:"));
        let field_message = self.fresh();
        self.line(format!("{field_message} = load i8*, i8** {message}"));
        let field_path = self.fresh();
        self.line(format!("{field_path} = load i8*, i8** {path}"));
        let field_error = self.fresh();
        self.line(format!(
            "{field_error} = call i8* @hi_json_error_new(i8* {field_message}, i8* {field_path}, i64 0, i32 0)"
        ));
        let field_tagged = self.fresh();
        self.line(format!(
            "{field_tagged} = insertvalue %hi_result zeroinitializer, i32 1, 0"
        ));
        let field_with_message = self.fresh();
        self.line(format!(
            "{field_with_message} = insertvalue %hi_result {field_tagged}, i8* {field_message}, 2"
        ));
        let field_complete = self.fresh();
        self.line(format!(
            "{field_complete} = insertvalue %hi_result {field_with_message}, i8* {field_error}, 3"
        ));
        self.line(format!(
            "store %hi_result {field_complete}, %hi_result* {result_slot}"
        ));
        self.line(format!("br label %{done_label}"));

        self.line(format!("{done_label}:"));
        self.line(format!("br label %{end_label}"));
        self.line(format!("{end_label}:"));
        self.slots.insert(name.to_string(), result_slot);
        Ok(())
    }

    fn emit_decl(&mut self, node: &Node) -> Result<(), String> {
        // 解构声明 `var (a, b) = …`：元组只在解释器实现（第一阶段），明确报错。
        if node.text.is_none() {
            return Err({
                "元组解构（var (a, b) = …）目前只在解释器实现，LLVM 后端尚未支持（见 \
                 docs/decisions/0004-syntax-baseline.md 「元组」）。请用 henosis run 运行"
                    .to_string()
            });
        }
        let name = node.text.clone().unwrap_or_default();
        let value_node = node.children.iter().rev().find(|c| {
            !matches!(
                c.kind,
                NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
            )
        });
        let Some(value_node) = value_node else {
            return Err(format!("声明 {name} 缺少初始值"));
        };
        // Result<记录, ...>：注解的 Ok 侧是记录名时走记录载荷（hi_result 第 4 槽）。
        let record_result_shape = self.result_shape_of_annotation(node);
        if let Some((record, err_json)) = record_result_shape.clone() {
            self.forget_name(&name);
            self.record_result_vars.insert(name.clone(), record.clone());
            if err_json {
                self.record_result_errors.insert(name.clone());
            } else {
                self.record_result_errors.remove(&name);
            }
            if call_qualified(value_node).as_deref() == Some("Json.parse") {
                let text = value_node
                    .children
                    .iter()
                    .skip(1)
                    .find(|c| c.kind == NodeKind::Param)
                    .and_then(|p| p.children.first())
                    .ok_or_else(|| "Json.parse 需要字符串实参".to_string())?;
                return self.emit_typed_json_parse_decl(&name, &record, text);
            }
        }
        // Json.parse 的目标类型：记录载荷已落地；List / Map 仍然拒绝。
        if call_qualified(value_node).as_deref() == Some("Json.parse") {
            if let Some(annotation) = Self::type_node_of(node) {
                if annotation.text.as_deref() == Some("Result") {
                    let inner = annotation
                        .children
                        .first()
                        .and_then(|ty| ty.text.clone())
                        .unwrap_or_default();
                    if !inner.is_empty()
                        && inner != "Json"
                        && !self.records.contains_key(&inner)
                    {
                        return Err(format!(
                            "LLVM 后端暂不支持带目标类型的 Json.parse（Result<{inner}>）：\
                             记录载荷只覆盖 Result<记录, JsonError>，List / Map 目标尚未落地；\
                             请改用 Json 目标类型 + at(...) 取字段，见 docs/stdlib/core/json.md「原生后端边界」"
                        ));
                    }
                }
            }
        }
        // let x = expr? —— 失败时原样向上返回
        if value_node.kind == NodeKind::Postfix && value_node.text.as_deref() == Some("?") {
            let Some(inner) = value_node.children.first() else {
                return Err("? 缺少操作数".to_string());
            };
            let (value, ty) = self.emit_expr(inner)?;
            if ty != "%hi_result" {
                return Err("? 只支持 Result".to_string());
            }
            let holder = self.entry_slot_tagged(&name, "result", "%hi_result");
            self.line(format!("store %hi_result {value}, %hi_result* {holder}"));
            let flag_ptr = self.fresh();
            self.line(format!(
                "{flag_ptr} = getelementptr %hi_result, %hi_result* {holder}, i32 0, i32 0"
            ));
            let flag = self.fresh();
            self.line(format!("{flag} = load i32, i32* {flag_ptr}"));
            let failed = self.fresh();
            self.line(format!("{failed} = icmp ne i32 {flag}, 0"));
            let ok_label = self.fresh_label("ok");
            let err_label = self.fresh_label("err");
            self.line(format!("br i1 {failed}, label %{err_label}, label %{ok_label}"));
            self.line(format!("{err_label}:"));
            let whole = self.fresh();
            self.line(format!("{whole} = load %hi_result, %hi_result* {holder}"));
            self.line(format!("ret %hi_result {whole}"));
            self.line(format!("{ok_label}:"));
            let value_ptr = self.fresh();
            self.line(format!(
                "{value_ptr} = getelementptr %hi_result, %hi_result* {holder}, i32 0, i32 1"
            ));
            let extracted = self.fresh();
            self.line(format!("{extracted} = load i64, i64* {value_ptr}"));
            let slot = self.entry_slot(&name, "i64");
            self.line(format!("store i64 {extracted}, i64* {slot}"));
            self.forget_name(&name);
            self.slots.insert(name.clone(), slot);
            return Ok(());
        }
        // 命名 lambda：把绑定名登记为全局函数的别名（见 0023）
        if value_node.kind == NodeKind::Lambda {
            let fn_name = self.emit_lambda(value_node)?;
            self.lambdas.insert(name.clone(), fn_name);
            return Ok(());
        }
        let (value, ty) = self.emit_expr(value_node)?;
        // 右值已经生成完：此后同名绑定换成新类型，先清掉旧类型的登记。
        // 记录载荷的 Result 在进入这里之前已经登记过形状，别把它清掉。
        if record_result_shape.is_none() {
            self.forget_name(&name);
        }
        // expr_ctype 对类构造返回 %hi_cls_X，这里剥回类名
        let class_name = ty.trim_start_matches("%hi_cls_").to_string();
        if self.classes.contains_key(&class_name) {
            let record = format!("%hi_cls_{class_name}");
            let slot = self.entry_slot(&name, &record);
            self.line(format!("store {record} {value}, {record}* {slot}"));
            self.slots.insert(name.clone(), slot);
            self.class_vars.insert(name.clone(), class_name);
            return Ok(());
        }
        if ty == "%hi_entries" {
            let value_ty = Self::type_node_of(node)
                .and_then(|annotation| self.entry_value_of_annotation(annotation))
                .or_else(|| self.entry_value_llvm(value_node))
                .ok_or_else(|| {
                    format!("LLVM 后端无法确定 {name} 的 MapEntry 值类型（List<MapEntry<K, V>>）")
                })?;
            let slot = self.entry_slot(&name, "%hi_entries");
            self.line(format!("store %hi_entries {value}, %hi_entries* {slot}"));
            self.slots.insert(name.clone(), slot);
            self.entry_lists.insert(name.clone());
            self.entry_values.insert(name, value_ty);
            return Ok(());
        }
        if ty == "%hi_rlist" {
            let record = self
                .record_element_of_expr(value_node)
                .or_else(|| {
                    // 由返回 List<Record> 的函数初始化时，元素记录来自函数签名
                    if value_node.kind != NodeKind::Call {
                        return None;
                    }
                    let callee = value_node.children.first()?.text.clone()?;
                    let target = self
                        .call_target(&callee, value_node)
                        .ok()
                        .unwrap_or(callee);
                    self.fn_rlist_returns.get(&target).cloned()
                })
                .ok_or_else(|| {
                    format!(
                        "LLVM 后端无法确定 {name} 的元素记录类型（记录列表需要列表字面量初始化）"
                    )
                })?;
            let slot = self.entry_slot(&name, "%hi_rlist");
            self.line(format!("store %hi_rlist {value}, %hi_rlist* {slot}"));
            self.slots.insert(name.clone(), slot);
            self.record_lists.insert(name, record);
            return Ok(());
        }
        if let Some(record) = ty
            .strip_prefix('%')
            .and_then(|rest| rest.strip_suffix('*'))
            .map(|rest| rest.to_string())
        {
            // 记录列表元素（users[0]）是记录指针，落成一个记录值
            if self.records.contains_key(&record) {
                let slot = self.entry_slot(&name, &format!("%{record}"));
                let loaded = self.fresh();
                self.line(format!("{loaded} = load %{record}, %{record}* {value}"));
                self.line(format!("store %{record} {loaded}, %{record}* {slot}"));
                self.slots.insert(name.clone(), slot);
                self.record_vars.insert(name, record);
                return Ok(());
            }
        }
        if ty == "%hi_cell*" {
            let slot = self.entry_slot(&name, "%hi_cell*");
            self.line(format!("store %hi_cell* {value}, %hi_cell** {slot}"));
            self.slots.insert(name.clone(), slot);
            self.cells.insert(name);
            return Ok(());
        }
        if ty == "%hi_map" {
            let value_ty = Self::type_node_of(node)
                .and_then(|annotation| self.map_value_of_annotation(annotation))
                .or_else(|| self.map_value_llvm_typed(value_node))
                .ok_or_else(|| {
                    format!(
                        "LLVM 后端无法确定 {name} 的值类型：请写成 Map<Text, V> 标注，\
                         或用类型可推断的字面量 / m.entries() 初始化"
                    )
                })?;
            let slot = self.entry_slot(&name, "%hi_map");
            self.line(format!("store %hi_map {value}, %hi_map* {slot}"));
            self.slots.insert(name.clone(), slot);
            self.maps.insert(name.clone());
            self.map_values.insert(name, value_ty);
            return Ok(());
        }
        if ty == "%hi_slist" {
            let slot = self.entry_slot(&name, "%hi_slist");
            self.line(format!("store %hi_slist {value}, %hi_slist* {slot}"));
            self.slots.insert(name.clone(), slot);
            self.str_lists.insert(name);
            return Ok(());
        }
        if ty == "%hi_vlist" {
            // 元素类型：标注优先，其次从初值反推（m.values() 的 V）
            let element = Self::type_node_of(node)
                .and_then(|annotation| self.list_element_of_annotation(annotation))
                .filter(|element| element == "double" || element == "i32")
                .or_else(|| self.vlist_element_of(value_node))
                .ok_or_else(|| {
                    format!(
                        "LLVM 后端无法确定 {name} 的元素类型（%hi_vlist 只承载 Number / Boolean，需要 List<Number> / List<Boolean> 标注）"
                    )
                })?;
            let slot = self.entry_slot(&name, "%hi_vlist");
            self.line(format!("store %hi_vlist {value}, %hi_vlist* {slot}"));
            self.slots.insert(name.clone(), slot);
            self.vlists.insert(name, element);
            return Ok(());
        }
        if ty == "%hi_ilist" {
            let slot = self.entry_slot(&name, "%hi_ilist");
            self.line(format!("store %hi_ilist {value}, %hi_ilist* {slot}"));
            self.slots.insert(name.clone(), slot);
            self.lists.insert(name);
            return Ok(());
        }
        let bare_record = ty.trim_start_matches('%').to_string();
        if self.records.contains_key(&bare_record) {
            let slot = self.entry_slot(&name, &format!("%{bare_record}"));
            self.line(format!(
                "store %{bare_record} {value}, %{bare_record}* {slot}"
            ));
            self.slots.insert(name.clone(), slot);
            self.record_vars.insert(name, bare_record);
            return Ok(());
        }
        if matches!(
            ty.as_str(),
            "%hi_regex_result" | "%hi_json_result" | "%hi_regex*" | "%hi_json*"
        ) {
            let slot = self.entry_slot(&name, &ty);
            self.line(format!("store {ty} {value}, {ty}* {slot}"));
            self.slots.insert(name.clone(), slot);
            match ty.as_str() {
                "%hi_regex_result" => self.regex_result_vars.insert(name),
                "%hi_json_result" => self.json_result_vars.insert(name),
                "%hi_regex*" => self.regex_vars.insert(name),
                _ => self.json_vars.insert(name),
            };
            return Ok(());
        }
        if ty == "%hi_datetime" || ty == "%hi_duration" || ty == "%hi_dt_result" {
            let slot = self.entry_slot(&name, &ty);
            self.line(format!("store {ty} {value}, {ty}* {slot}"));
            self.slots.insert(name.clone(), slot);
            match ty.as_str() {
                "%hi_datetime" => self.datetime_vars.insert(name),
                "%hi_duration" => self.duration_vars.insert(name),
                _ => self.dt_result_vars.insert(name),
            };
            return Ok(());
        }
        let slot = self.entry_slot(&name, &ty);
        self.line(format!("store {ty} {value}, {ty}* {slot}"));
        self.slots.insert(name.clone(), slot);
        if ty == "i8*" {
            self.str_vars.insert(name);
        } else if ty == "double" {
            self.float_vars.insert(name);
        } else if ty == "i32" {
            // 布尔：槽按表达式类型建成 i32，读侧靠这份登记认出同一个宽度
            self.bool_vars.insert(name.clone());
            self.value_kinds.insert(name, true);
        } else if ty == "%hi_result" {
            self.plain_result_vars.insert(name);
        }
        Ok(())
    }

    fn emit_if(&mut self, node: &Node) -> Result<(), String> {
        let mut children = node.children.iter();
        let Some(cond) = children.next() else {
            return Ok(());
        };
        let (cond_v, cond_t) = self.emit_expr(cond)?;
        let condition = self.as_i1(&cond_v, &cond_t);
        let then_label = self.fresh_label("then");
        let else_label = self.fresh_label("else");
        let end_label = self.fresh_label("fi");
        self.line(format!("br i1 {condition}, label %{then_label}, label %{else_label}"));
        self.line(format!("{then_label}:"));
        if let Some(then_branch) = children.next() {
            self.emit_stmt(then_branch)?;
        }
        self.line(format!("br label %{end_label}"));
        self.line(format!("{else_label}:"));
        if let Some(else_branch) = children.next() {
            self.emit_stmt(else_branch)?;
        }
        self.line(format!("br label %{end_label}"));
        self.line(format!("{end_label}:"));
        Ok(())
    }

    fn emit_while(&mut self, node: &Node) -> Result<(), String> {
        let Some(cond) = node.children.first() else {
            return Ok(());
        };
        let head = self.fresh_label("while");
        let body_label = self.fresh_label("do");
        let end = self.fresh_label("done");
        self.line(format!("br label %{head}"));
        self.line(format!("{head}:"));
        let (cond_v, cond_t) = self.emit_expr(cond)?;
        let condition = self.as_i1(&cond_v, &cond_t);
        self.line(format!("br i1 {condition}, label %{body_label}, label %{end}"));
        self.line(format!("{body_label}:"));
        self.push_loop(&end, &head);
        if let Some(body) = node.children.last() {
            self.emit_stmt(body)?;
        }
        self.pop_loop();
        self.line(format!("br label %{head}"));
        self.line(format!("{end}:"));
        Ok(())
    }

    fn emit_switch(&mut self, node: &Node) -> Result<(), String> {
        self.emit_switch_with(node, |backend, arm| backend.emit_stmt(arm))
    }

    /// switch 的公共骨架（语句与表达式共用）：分支体交给调用方生成。
    fn emit_switch_with(
        &mut self,
        node: &Node,
        mut branch: impl FnMut(&mut Self, &Node) -> Result<(), String>,
    ) -> Result<(), String> {
        let subject = node
            .children
            .first()
            .ok_or_else(|| "switch 缺少被匹配值".to_string())?;
        let (value, ty) = self.emit_expr(subject)?;
        let body = node
            .children
            .iter()
            .find(|c| c.kind == NodeKind::Block)
            .ok_or_else(|| "switch 缺少分支".to_string())?;

        // 记录载荷的 Result：Ok 绑定记录（第 4 槽是记录实例指针），
        // Err 侧是 JsonError 时同样从第 4 槽取（形状由静态类型决定）。
        let record_payload = self.record_result_of(subject);
        let err_json = self.record_result_err_json(subject);
        // 主语落栈，供 Ok(v) / Err(e) 绑定使用。
        // 循环里的 switch 很常见，栈槽必须放函数入口，否则每轮都涨栈。
        let subject_slot = self.entry_alloca(&ty);
        self.line(format!("store {ty} {value}, {ty}* {subject_slot}"));

        struct Arm {
            test: Option<String>,
            label: String,
            binding: Option<(String, String)>,
            /// 模式是文本（字符串字面量或 `.name`）：比较必须走 strcmp。
            string_test: bool,
        }

        let mut arms: Vec<Arm> = Vec::new();
        for arm in &body.children {
            if arm.kind != NodeKind::Binary || arm.children.len() < 2 {
                continue;
            }
            let pattern = &arm.children[0];
            let inner = match pattern.kind {
                NodeKind::Pattern => pattern.children.first().unwrap_or(pattern),
                _ => pattern,
            };
            let mut binding = None;
            let mut string_test = false;
            let test = match inner.kind {
                NodeKind::Wildcard => None,
                NodeKind::Call => {
                    let callee = inner
                        .children
                        .first()
                        .and_then(|c| c.text.clone())
                        .unwrap_or_default();
                    let name = inner
                        .children
                        .iter()
                        .skip(1)
                        .find(|c| c.kind == NodeKind::Param)
                        .and_then(|p| p.children.first())
                        .and_then(|b| b.text.clone())
                        .ok_or_else(|| "结果模式缺少绑定".to_string())?;
                    let tag = match callee.as_str() {
                        "Ok" => "0",
                        "Err" => "1",
                        // Json 的封闭 union：按种类编号分派（见 json.rs KIND_*）
                        "JsonBool" => "2",
                        "JsonNumber" => "3",
                        "JsonString" => "4",
                        "JsonArray" => "5",
                        "JsonObject" => "6",
                        other => return Err(format!("LLVM 后端不支持该模式 {other}")),
                    };
                    binding = Some((callee, name.clone()));
                    Some(tag.to_string())
                }
                NodeKind::Name => {
                    let name = inner.text.clone().unwrap_or_default();
                    if let Some(kind) = json_kind_code(&name) {
                        Some(kind.to_string())
                    } else {
                        match self.variants.iter().position(|v| *v == name) {
                            Some(index) => Some(index.to_string()),
                            None => return Err(format!("LLVM 后端不支持 switch 绑定 {name}")),
                        }
                    }
                }
                NodeKind::DotName => {
                    // 模式位置的 `.name` 是**常量模式**：值是去掉前导点的文本，
                    // 与 DotName 表达式一致，不登记成变体、也不绑定变量（见 0004）。
                    let text = inner.text.clone().unwrap_or_default();
                    if ty != "i8*" {
                        return Err(format!(
                            "模式 .{text} 是文本常量，只能匹配 Text，被匹配值的类型是 {ty}"
                        ));
                    }
                    string_test = true;
                    Some(self.string_pointer(&text))
                }
                NodeKind::Literal => {
                    let (value, literal_ty) = self.emit_literal(inner)?;
                    string_test = literal_ty == "i8*";
                    Some(value)
                }
                other => return Err(format!("LLVM 后端不支持该模式 {}", other.as_str())),
            };
            arms.push(Arm {
                test,
                label: self.fresh_label("case"),
                binding,
                string_test,
            });
        }

        // 第一阶段：比较并跳转
        let mut default_index: Option<usize> = None;
        for (index, arm) in arms.iter().enumerate() {
            match &arm.test {
                Some(expected) => {
                    let compare_val = if ty == "%hi_result"
                        || ty == "%hi_fresult"
                        || ty == "%hi_str_result"
                        || ty == "%hi_slist_result"
                        || ty == "%hi_dt_result"
                        || ty == "%hi_regex_result"
                        || ty == "%hi_json_result"
                        || ty == "%hi_json_str_result"
                    {
                        let flag_ptr = self.fresh();
                        self.line(format!(
                            "{flag_ptr} = getelementptr {ty}, {ty}* {subject_slot}, i32 0, i32 0"
                        ));
                        let flag = self.fresh();
                        self.line(format!("{flag} = load i32, i32* {flag_ptr}"));
                        let failed = self.fresh();
                        self.line(format!("{failed} = icmp eq i32 {flag}, 1"));
                        // Ok 匹配 !failed，Err 匹配 failed
                        if expected == "0" {
                            let not_failed = self.fresh();
                            self.line(format!("{not_failed} = xor i1 {failed}, true"));
                            (not_failed, "i1".to_string())
                        } else {
                            (failed, "i1".to_string())
                        }
                    } else if ty == "%hi_json*" {
                        // 模式里的 expected 是 Json 种类编号
                        let loaded = self.fresh();
                        self.line(format!("{loaded} = load %hi_json*, %hi_json** {subject_slot}"));
                        self.used_native = true;
                        let kind = self.fresh();
                        self.line(format!(
                            "{kind} = call i64 @hi_json_kind_value(%hi_json* {loaded})"
                        ));
                        let cmp = self.fresh();
                        self.line(format!("{cmp} = icmp eq i64 {kind}, {expected}"));
                        (cmp, "i1".to_string())
                    } else if ty == "i8*" && arm.string_test {
                        // 文本模式必须比内容：字面量池去重只保证同一份字面量共享指针，
                        // 运行期字符串（形参、Json 解出的文本）与模式常量不是同一个指针。
                        let loaded = self.fresh();
                        self.line(format!("{loaded} = load i8*, i8** {subject_slot}"));
                        let call = self.fresh();
                        self.line(format!(
                            "{call} = call i32 @strcmp(i8* {loaded}, i8* {expected})"
                        ));
                        let equal = self.fresh();
                        self.line(format!("{equal} = icmp eq i32 {call}, 0"));
                        (equal, "i1".to_string())
                    } else {
                        let loaded = self.fresh();
                        self.line(format!("{loaded} = load {ty}, {ty}* {subject_slot}"));
                        let cmp = self.fresh();
                        let kind = if ty == "double" { "fcmp oeq" } else { "icmp eq" };
                        self.line(format!("{cmp} = {kind} {ty} {loaded}, {expected}"));
                        (cmp, "i1".to_string())
                    };
                    let next = self.fresh_label("next");
                    self.line(format!(
                        "br i1 {}, label %{}, label %{next}",
                        compare_val.0, arm.label
                    ));
                    self.line(format!("{next}:"));
                }
                None => default_index = Some(index),
            }
        }
        let end_label = self.fresh_label("esac");
        match default_index {
            Some(index) => self.line(format!("br label %{}", arms[index].label)),
            None => self.line(format!("br label %{end_label}")),
        }

        // 第二阶段：分支体
        for (index, arm) in arms.iter().enumerate() {
            self.line(format!("{}:", arm.label));
            if let Some((kind, variable)) = &arm.binding {
                let variable = variable.clone();
                // 同名变量可能在别的分支里绑过另一种载荷：先清旧类型的登记，
                // 否则类型查询链上靠前的一档会盖住这一档（见 result_record 回归）。
                self.forget_name(&variable);
                let field: usize = if kind == "Ok" { 1 } else { 2 };
                // Json 变体模式直接读主语句柄，不按字段偏移取值（%hi_json* 是不透明指针）
                let pointer = if kind.starts_with("Json") {
                    String::new()
                } else {
                    let pointer = self.fresh();
                    self.line(format!(
                        "{pointer} = getelementptr {ty}, {ty}* {subject_slot}, i32 0, i32 {field}"
                    ));
                    pointer
                };
                if kind == "JsonObject" || kind == "JsonArray" {
                    // 容器解构：绑定容器本身（可 .length），不是独立 Map / List
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "%hi_json*");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load %hi_json*, %hi_json** {subject_slot}"));
                    self.line(format!("store %hi_json* {loaded}, %hi_json** {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.json_vars.insert(variable);
                } else if kind == "JsonBool" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "i32");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load %hi_json*, %hi_json** {subject_slot}"));
                    self.used_native = true;
                    let inner = self.fresh();
                    self.line(format!(
                        "{inner} = call i32 @hi_json_bool_value(%hi_json* {loaded})"
                    ));
                    self.line(format!("store i32 {inner}, i32* {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.bool_vars.insert(variable);
                } else if kind == "JsonNumber" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "double");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load %hi_json*, %hi_json** {subject_slot}"));
                    self.used_native = true;
                    let inner = self.fresh();
                    self.line(format!(
                        "{inner} = call double @hi_json_float_value(%hi_json* {loaded})"
                    ));
                    self.line(format!("store double {inner}, double* {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.float_vars.insert(variable);
                } else if kind == "JsonString" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "i8*");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load %hi_json*, %hi_json** {subject_slot}"));
                    self.used_native = true;
                    let inner = self.fresh();
                    self.line(format!(
                        "{inner} = call i8* @hi_json_str_text(%hi_json* {loaded})"
                    ));
                    self.line(format!("store i8* {inner}, i8** {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.str_vars.insert(variable);
                } else if kind == "Ok" && ty == "%hi_result" && record_payload.is_some() {
                    // 记录载荷：obj 槽指向堆上的记录实例，按值取出来放进记录变量的槽
                    let record = record_payload.clone().unwrap();
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, &format!("%{record}"));
                    let obj_pointer = self.fresh();
                    self.line(format!(
                        "{obj_pointer} = getelementptr {ty}, {ty}* {subject_slot}, i32 0, i32 3"
                    ));
                    let raw = self.fresh();
                    self.line(format!("{raw} = load i8*, i8** {obj_pointer}"));
                    let instance = self.fresh();
                    self.line(format!("{instance} = bitcast i8* {raw} to %{record}*"));
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load %{record}, %{record}* {instance}"));
                    self.line(format!("store %{record} {loaded}, %{record}* {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.record_vars.insert(variable, record);
                } else if kind == "Err" && ty == "%hi_result" && err_json {
                    // Err(JsonError)：obj 槽指向 hi_json_error
                    let slot = format!("%{variable}.err.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "%hi_json_error");
                    let obj_pointer = self.fresh();
                    self.line(format!(
                        "{obj_pointer} = getelementptr {ty}, {ty}* {subject_slot}, i32 0, i32 3"
                    ));
                    let raw = self.fresh();
                    self.line(format!("{raw} = load i8*, i8** {obj_pointer}"));
                    let instance = self.fresh();
                    self.line(format!("{instance} = bitcast i8* {raw} to %hi_json_error*"));
                    let loaded = self.fresh();
                    self.line(format!(
                        "{loaded} = load %hi_json_error, %hi_json_error* {instance}"
                    ));
                    self.line(format!("store %hi_json_error {loaded}, %hi_json_error* {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.json_error_vars.insert(variable);
                } else if kind == "Ok" && ty == "%hi_json_str_result" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "i8*");
                    let pointer = self.fresh();
                    self.line(format!(
                        "{pointer} = getelementptr {ty}, {ty}* {subject_slot}, i32 0, i32 1"
                    ));
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load i8*, i8** {pointer}"));
                    self.line(format!("store i8* {loaded}, i8** {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.str_vars.insert(variable);
                } else if kind == "Err"
                    && (ty == "%hi_json_result" || ty == "%hi_json_str_result")
                {
                    let slot = format!("%{variable}.err.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "%hi_json_error");
                    let message = self.fresh();
                    self.line(format!("{message} = load i8*, i8** {pointer}"));
                    let path_ptr = self.fresh();
                    self.line(format!(
                        "{path_ptr} = getelementptr {ty}, {ty}* {subject_slot}, i32 0, i32 3"
                    ));
                    let path = self.fresh();
                    self.line(format!("{path} = load i8*, i8** {path_ptr}"));
                    let position_ptr = self.fresh();
                    self.line(format!(
                        "{position_ptr} = getelementptr {ty}, {ty}* {subject_slot}, i32 0, i32 4"
                    ));
                    let position = self.fresh();
                    self.line(format!("{position} = load i64, i64* {position_ptr}"));
                    let has_ptr = self.fresh();
                    self.line(format!(
                        "{has_ptr} = getelementptr {ty}, {ty}* {subject_slot}, i32 0, i32 5"
                    ));
                    let has = self.fresh();
                    self.line(format!("{has} = load i32, i32* {has_ptr}"));
                    let a = self.fresh();
                    self.line(format!(
                        "{a} = insertvalue %hi_json_error zeroinitializer, i8* {message}, 0"
                    ));
                    let b = self.fresh();
                    self.line(format!(
                        "{b} = insertvalue %hi_json_error {a}, i8* {path}, 1"
                    ));
                    let c = self.fresh();
                    self.line(format!(
                        "{c} = insertvalue %hi_json_error {b}, i64 {position}, 2"
                    ));
                    let d = self.fresh();
                    self.line(format!(
                        "{d} = insertvalue %hi_json_error {c}, i32 {has}, 3"
                    ));
                    self.line(format!("store %hi_json_error {d}, %hi_json_error* {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.json_error_vars.insert(variable);
                } else if kind == "Ok" && ty == "%hi_fresult" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "double");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load double, double* {pointer}"));
                    self.line(format!("store double {loaded}, double* {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.float_vars.insert(variable);
                } else if kind == "Ok" && ty == "%hi_str_result" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "i8*");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load i8*, i8** {pointer}"));
                    self.line(format!("store i8* {loaded}, i8** {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.str_vars.insert(variable);
                } else if kind == "Ok" && ty == "%hi_slist_result" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "%hi_slist");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load %hi_slist, %hi_slist* {pointer}"));
                    self.line(format!("store %hi_slist {loaded}, %hi_slist* {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.str_lists.insert(variable);
                } else if kind == "Ok" && ty == "%hi_regex_result" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "%hi_regex*");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load %hi_regex*, %hi_regex** {pointer}"));
                    self.line(format!("store %hi_regex* {loaded}, %hi_regex** {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.regex_vars.insert(variable);
                } else if kind == "Ok" && ty == "%hi_json_result" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "%hi_json*");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load %hi_json*, %hi_json** {pointer}"));
                    self.line(format!("store %hi_json* {loaded}, %hi_json** {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.json_vars.insert(variable);
                } else if kind == "Ok" && ty == "%hi_dt_result" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "%hi_datetime");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load %hi_datetime, %hi_datetime* {pointer}"));
                    self.line(format!("store %hi_datetime {loaded}, %hi_datetime* {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.datetime_vars.insert(variable);
                } else if kind == "Ok" && Self::is_duration_parse(subject) {
                    // Duration.parse 的 Ok 载荷是毫秒，但语义上是 Duration：
                    // 绑成 %hi_duration 才能继续 .to / .toMillis
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "%hi_duration");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load i64, i64* {pointer}"));
                    let with_value = self.fresh();
                    self.line(format!(
                        "{with_value} = insertvalue %hi_duration undef, i64 {loaded}, 0"
                    ));
                    self.line(format!("store %hi_duration {with_value}, %hi_duration* {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.duration_vars.insert(variable);
                } else if kind == "Ok" {
                    let slot = format!("%{variable}.value.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "i64");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load i64, i64* {pointer}"));
                    self.line(format!("store i64 {loaded}, i64* {slot}"));
                    self.slots.insert(variable, slot);
                } else {
                    let slot = format!("%{variable}.err.{}", self.counter);
                    self.counter += 1;
                    self.entry_alloca_named(&slot, "i8*");
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load i8*, i8** {pointer}"));
                    self.line(format!("store i8* {loaded}, i8** {slot}"));
                    self.slots.insert(variable.clone(), slot);
                    self.str_vars.insert(variable);
                }
            }
            let arm_node = body
                .children
                .iter()
                .filter(|a| a.kind == NodeKind::Binary && a.children.len() >= 2)
                .nth(index)
                .unwrap();
            branch(self, &arm_node.children[1])?;
            self.line(format!("br label %{end_label}"));
        }
        self.line(format!("{end_label}:"));
        Ok(())
    }

    /// switch 作为表达式：结果落栈，各分支把值写进同一槽后跳出口。
    fn emit_switch_expr(&mut self, node: &Node) -> Result<(String, String), String> {
        let result_ty = self.expr_type_of(node);
        let result_slot = self.entry_alloca(&result_ty);
        let zero = self.zero_of(&result_ty);
        self.line(format!(
            "store {result_ty} {zero}, {result_ty}* {result_slot}"
        ));
        let slot = result_slot.clone();
        let ty = result_ty.clone();
        self.emit_switch_with(node, move |backend, arm| {
            backend.emit_switch_value(arm, &slot, &ty)
        })?;
        let out = self.fresh();
        self.line(format!(
            "{out} = load {result_ty}, {result_ty}* {result_slot}"
        ));
        Ok((out, result_ty))
    }

    /// switch 表达式的分支体 → 写入结果槽。
    fn emit_switch_value(
        &mut self,
        body: &Node,
        slot: &str,
        result_ty: &str,
    ) -> Result<(), String> {
        let tail = crate::cbackend::switch_arm_value(body)
            .ok_or_else(|| "switch 表达式分支缺少值".to_string())?;
        if body.kind == NodeKind::Block {
            let count = body.children.len();
            for (index, stmt) in body.children.iter().enumerate() {
                let is_last = index + 1 == count;
                if is_last
                    && stmt.kind == NodeKind::ExprStmt
                    && stmt
                        .children
                        .first()
                        .map(|inner| std::ptr::eq(inner, tail))
                        .unwrap_or(false)
                {
                    continue;
                }
                self.emit_stmt(stmt)?;
            }
        }
        let (value, ty) = self.emit_expr(tail)?;
        let converted = if ty == result_ty {
            value
        } else {
            self.widen(&value, &ty, result_ty)?
        };
        self.line(format!(
            "store {result_ty} {converted}, {result_ty}* {slot}"
        ));
        Ok(())
    }

    fn emit_for(&mut self, node: &Node) -> Result<(), String> {
        let clause = node
            .children
            .iter()
            .find(|c| c.kind == NodeKind::ForClause)
            .ok_or_else(|| "for 缺少子句".to_string())?;
        let pattern = clause
            .children
            .first()
            .ok_or_else(|| "for 缺少绑定".to_string())?;
        let name = pattern
            .children
            .first()
            .and_then(|c| c.text.clone())
            .or_else(|| pattern.text.clone())
            .ok_or_else(|| "for 绑定缺少名字".to_string())?;
        let iterable = clause
            .children
            .get(1)
            .ok_or_else(|| "for 缺少迭代表达式".to_string())?;
        let body = node
            .children
            .iter()
            .find(|c| c.kind == NodeKind::Block || c.kind == NodeKind::ExprStmt)
            .ok_or_else(|| "for 缺少循环体".to_string())?;

        // ---- 分区循环：for i, x in E with N parts（0004:38-42 / 0031 D7.1）----
        //
        // 连续切分、余数归靠前的段；段号是 i，x 仍是元素；N ≥ 1（运行期兜底），
        // len(E) < N 时后面的段是空段（不执行循环体）。P1 只做顺序执行（0031 D2）。
        if let Some(partition) = clause.children.iter().find(|c| c.kind == NodeKind::Partition) {
            let bindings: Vec<String> = pattern
                .children
                .iter()
                .filter_map(|c| c.text.clone())
                .collect();
            if bindings.is_empty() {
                return Err("for 绑定为空".to_string());
            }
            let count_node = partition
                .children
                .first()
                .ok_or_else(|| "with 之后缺少分区数".to_string())?;
            // 求值顺序（0028）：迭代表达式在 with 之前，所以先求 E、再求分区数。
            // 分区数在下面每个分支里、紧挨着 emit_partition_loops 之前求。
            if iterable.kind == NodeKind::Binary {
                let op = iterable.text.clone().unwrap_or_default();
                if op == ".." || op == "..." {
                    let (from, from_ty) = self.emit_expr(&iterable.children[0])?;
                    let (to, to_ty) = self.emit_expr(&iterable.children[1])?;
                    let from = if from_ty != "i64" {
                        self.widen(&from, &from_ty, "i64")?
                    } else {
                        from
                    };
                    let to = if to_ty != "i64" {
                        self.widen(&to, &to_ty, "i64")?
                    } else {
                        to
                    };
                    let span = self.fresh();
                    let inclusive = if op == "..." {
                        let bumped = self.fresh();
                        self.line(format!("{bumped} = add i64 {to}, 1"));
                        bumped
                    } else {
                        to.clone()
                    };
                    self.line(format!("{span} = sub i64 {inclusive}, {from}"));
                    let clamped = self.fresh();
                    self.line(format!("{clamped} = icmp slt i64 {span}, 0"));
                    let len = self.fresh();
                    self.line(format!("{len} = select i1 {clamped}, i64 0, i64 {span}"));
                    let count_value = self.emit_partition_count(count_node)?;
                    return self.emit_partition_loops(
                        partition,
                        &count_value,
                        &len,
                        &bindings,
                        PartitionElement::Range { from },
                        body,
                    );
                }
            }
            if iterable.kind == NodeKind::Name {
                let list_name = iterable.text.clone().unwrap_or_default();
                if self.lists.contains(&list_name) {
                    let slot = self
                        .slots
                        .get(&list_name)
                        .cloned()
                        .ok_or_else(|| format!("LLVM 后端未知变量 {list_name}"))?;
                    let len_ptr = self.fresh();
                    self.line(format!(
                        "{len_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 0"
                    ));
                    let len = self.fresh();
                    self.line(format!("{len} = load i64, i64* {len_ptr}"));
                    let items_ptr = self.fresh();
                    self.line(format!(
                        "{items_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 1"
                    ));
                    let items = self.fresh();
                    self.line(format!("{items} = load i64*, i64** {items_ptr}"));
                    let count_value = self.emit_partition_count(count_node)?;
                    return self.emit_partition_loops(
                        partition,
                        &count_value,
                        &len,
                        &bindings,
                        PartitionElement::IntList { items },
                        body,
                    );
                }
                return Err(format!(
                    "LLVM 后端暂不支持在分区循环里迭代 {list_name}（见 0031 P1：目前只支持整数列表与区间）"
                ));
            }
            return Err(
                "LLVM 后端暂不支持在分区循环里迭代该表达式（见 0031 P1：目前只支持整数列表与区间）"
                    .to_string(),
            );
        }

        // chunk 迭代：for block in xs.iter().chunk(n)
        // 每块是源列表的连续切片，直接取指针即可，不必复制。
        if let Some((source, size_node)) = iter_as_chunk(iterable) {
            let (source_value, _) = self.emit_expr(&source)?;
            let (size_value, size_ty) = self.emit_expr(&size_node)?;
            let size_value = if size_ty != "i64" {
                self.widen(&size_value, &size_ty, "i64")?
            } else {
                size_value
            };
            let holder = self.entry_alloca("%hi_ilist");
            self.line(format!("store %hi_ilist {source_value}, %hi_ilist* {holder}"));
            let len_ptr = self.fresh();
            self.line(format!(
                "{len_ptr} = getelementptr %hi_ilist, %hi_ilist* {holder}, i32 0, i32 0"
            ));
            let len_value = self.fresh();
            self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
            let items_ptr = self.fresh();
            self.line(format!(
                "{items_ptr} = getelementptr %hi_ilist, %hi_ilist* {holder}, i32 0, i32 1"
            ));
            let items = self.fresh();
            self.line(format!("{items} = load i64*, i64** {items_ptr}"));

            let counter_slot = self.entry_slot_tagged(&name, "chunk.counter", "i64");
            self.line(format!("store i64 0, i64* {counter_slot}"));
            let head = self.fresh_label("chunk_head");
            let body_label = self.fresh_label("chunk_body");
            let done_label = self.fresh_label("chunk_done");
            let cont_label = self.fresh_label("chunk_cont");
            self.line(format!("br label %{head}"));
            self.line(format!("{head}:"));
            let i_value = self.fresh();
            self.line(format!("{i_value} = load i64, i64* {counter_slot}"));
            let more = self.fresh();
            self.line(format!("{more} = icmp slt i64 {i_value}, {len_value}"));
            self.line(format!("br i1 {more}, label %{body_label}, label %{done_label}"));
            self.line(format!("{body_label}:"));

            let remaining = self.fresh();
            self.line(format!("{remaining} = sub i64 {len_value}, {i_value}"));
            let over = self.fresh();
            self.line(format!("{over} = icmp slt i64 {remaining}, {size_value}"));
            let take = self.fresh();
            self.line(format!(
                "{take} = select i1 {over}, i64 {remaining}, i64 {size_value}"
            ));
            let slice_ptr = self.fresh();
            self.line(format!(
                "{slice_ptr} = getelementptr i64, i64* {items}, i64 {i_value}"
            ));
            let block_slot = self.entry_slot_tagged(&name, "chunk.block", "%hi_ilist");
            let with_len = self.fresh();
            self.line(format!("{with_len} = insertvalue %hi_ilist undef, i64 {take}, 0"));
            let complete = self.fresh();
            self.line(format!(
                "{complete} = insertvalue %hi_ilist {with_len}, i64* {slice_ptr}, 1"
            ));
            self.line(format!("store %hi_ilist {complete}, %hi_ilist* {block_slot}"));
            self.slots.insert(name.clone(), block_slot);
            self.lists.insert(name.clone());

            self.push_loop(&done_label, &cont_label);
            self.emit_stmt(body)?;
            self.pop_loop();

            // LLVM 要求每个基本块以终结指令结束：先跳到 cont 块，再由 cont 块做自增
            self.line(format!("br label %{cont_label}"));
            self.line(format!("{cont_label}:"));
            let next_value = self.fresh();
            self.line(format!("{next_value} = load i64, i64* {counter_slot}"));
            let advanced = self.fresh();
            self.line(format!("{advanced} = add i64 {next_value}, {size_value}"));
            self.line(format!("store i64 {advanced}, i64* {counter_slot}"));
            self.line(format!("br label %{head}"));
            self.line(format!("{done_label}:"));
            return Ok(());
        }

        // MapEntry 列表：for entry in m.entries() / for entry in es（见 map.md 示例）
        let entries_source = match iterable.kind {
            NodeKind::Name => {
                let name = iterable.text.clone().unwrap_or_default();
                if self.entry_lists.contains(&name) {
                    let (value, _) = self.emit_expr(iterable)?;
                    Some(value)
                } else {
                    None
                }
            }
            NodeKind::Call => {
                if self.expr_type_of(iterable) == "%hi_entries" {
                    let (value, _) = self.emit_expr(iterable)?;
                    Some(value)
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(entries) = entries_source {
            let bindings: Vec<String> = pattern
                .children
                .iter()
                .filter_map(|c| c.text.clone())
                .collect();
            if bindings.is_empty() {
                return Err("for 绑定为空".to_string());
            }
            let holder = self.entry_alloca("%hi_entries");
            self.line(format!("store %hi_entries {entries}, %hi_entries* {holder}"));
            let len_ptr = self.fresh();
            self.line(format!(
                "{len_ptr} = getelementptr %hi_entries, %hi_entries* {holder}, i32 0, i32 0"
            ));
            let len_value = self.fresh();
            self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
            let keys_ptr = self.fresh();
            self.line(format!(
                "{keys_ptr} = getelementptr %hi_entries, %hi_entries* {holder}, i32 0, i32 1"
            ));
            let keys = self.fresh();
            self.line(format!("{keys} = load i8**, i8*** {keys_ptr}"));
            let values_ptr = self.fresh();
            self.line(format!(
                "{values_ptr} = getelementptr %hi_entries, %hi_entries* {holder}, i32 0, i32 2"
            ));
            let values = self.fresh();
            self.line(format!("{values} = load %hi_val*, %hi_val** {values_ptr}"));

            let index_slot = self.entry_alloca("i64");
            self.line(format!("store i64 0, i64* {index_slot}"));
            let head = self.fresh_label("entries");
            let body_label = self.fresh_label("entry");
            let end = self.fresh_label("noentries");
            let cont_label = self.fresh_label("entries_cont");
            self.line(format!("br label %{head}"));
            self.line(format!("{head}:"));
            let index = self.fresh();
            self.line(format!("{index} = load i64, i64* {index_slot}"));
            let verdict = self.fresh();
            self.line(format!("{verdict} = icmp slt i64 {index}, {len_value}"));
            self.line(format!("br i1 {verdict}, label %{body_label}, label %{end}"));
            self.line(format!("{body_label}:"));

            let entry = bindings.last().cloned().unwrap_or_default();
            if bindings.len() >= 2 {
                // 槽名必须唯一：同一个函数里可以有多个 for 绑定同名变量
                let i_slot = self.entry_alloca("i64");
                self.line(format!("store i64 {index}, i64* {i_slot}"));
                self.slots.insert(bindings[0].clone(), i_slot);
            }
            let key_ptr = self.fresh();
            self.line(format!(
                "{key_ptr} = getelementptr i8*, i8** {keys}, i64 {index}"
            ));
            let key = self.fresh();
            self.line(format!("{key} = load i8*, i8** {key_ptr}"));
            let value_ptr = self.fresh();
            self.line(format!(
                "{value_ptr} = getelementptr %hi_val, %hi_val* {values}, i64 {index}"
            ));
            let value = self.fresh();
            self.line(format!("{value} = load %hi_val, %hi_val* {value_ptr}"));
            let with_key = self.fresh();
            self.line(format!(
                "{with_key} = insertvalue %MapEntry undef, i8* {key}, 0"
            ));
            let complete = self.fresh();
            self.line(format!(
                "{complete} = insertvalue %MapEntry {with_key}, %hi_val {value}, 1"
            ));
            let entry_slot = self.entry_alloca("%MapEntry");
            self.line(format!("store %MapEntry {complete}, %MapEntry* {entry_slot}"));
            self.slots.insert(entry.clone(), entry_slot);
            self.record_vars.insert(entry.clone(), "MapEntry".to_string());
            // 循环变量的 V 决定 entry.value 的拆箱方式
            if let Some(value_ty) = self.entry_value_llvm(iterable) {
                self.entry_values.insert(entry, value_ty);
            }

            self.push_loop(&end, &cont_label);
            self.emit_stmt(body)?;
            self.pop_loop();
            // LLVM 要求每个基本块以终结指令结束：先跳到 cont 块，再由 cont 块做自增
            self.line(format!("br label %{cont_label}"));
            self.line(format!("{cont_label}:"));
            let reloaded = self.fresh();
            self.line(format!("{reloaded} = load i64, i64* {index_slot}"));
            let next_index = self.fresh();
            self.line(format!("{next_index} = add i64 {reloaded}, 1"));
            self.line(format!("store i64 {next_index}, i64* {index_slot}"));
            self.line(format!("br label %{head}"));
            self.line(format!("{end}:"));
            return Ok(());
        }
        // 值槽列表迭代：for v in m.values()
        if self.expr_type_of(iterable) == "%hi_vlist" {
            let bindings: Vec<String> = pattern
                .children
                .iter()
                .filter_map(|c| c.text.clone())
                .collect();
            if bindings.is_empty() {
                return Err("for 绑定为空".to_string());
            }
            let element = self.vlist_element_of(iterable).unwrap_or_default();
            if element.is_empty() {
                return Err(
                    "LLVM 后端无法确定值槽列表的元素类型（List<Number> / List<Boolean> 需要标注）"
                        .to_string(),
                );
            }
            let (source, _) = self.emit_expr(iterable)?;
            let holder = self.entry_alloca("%hi_vlist");
            self.line(format!("store %hi_vlist {source}, %hi_vlist* {holder}"));
            let len_value = self.vlist_field(&holder, 0, "i64");
            let items = self.vlist_field(&holder, 1, "%hi_val*");
            let index_slot = self.entry_slot_tagged(&name, "v.slot", "i64");
            self.line(format!("store i64 0, i64* {index_slot}"));
            let head = self.fresh_label("viter");
            let body_label = self.fresh_label("veach");
            let end = self.fresh_label("vdone");
            let cont_label = self.fresh_label("viter_cont");
            self.line(format!("br label %{head}"));
            self.line(format!("{head}:"));
            let index = self.fresh();
            self.line(format!("{index} = load i64, i64* {index_slot}"));
            let verdict = self.fresh();
            self.line(format!("{verdict} = icmp slt i64 {index}, {len_value}"));
            self.line(format!("br i1 {verdict}, label %{body_label}, label %{end}"));
            self.line(format!("{body_label}:"));
            let element_ptr = self.fresh();
            self.line(format!(
                "{element_ptr} = getelementptr inbounds %hi_val, %hi_val* {items}, i64 {index}"
            ));
            let (loaded, loaded_ty) = self.load_slot(&element, &element_ptr)?;
            if bindings.len() >= 2 {
                let i_slot = self.entry_slot(&bindings[0], "i64");
                self.line(format!("store i64 {index}, i64* {i_slot}"));
                self.slots.insert(bindings[0].clone(), i_slot);
                let value_slot = self.entry_slot(&bindings[1], &loaded_ty);
                self.line(format!("store {loaded_ty} {loaded}, {loaded_ty}* {value_slot}"));
                self.slots.insert(bindings[1].clone(), value_slot);
                if loaded_ty == "double" {
                    self.float_vars.insert(bindings[1].clone());
                } else if loaded_ty == "i32" {
                    self.bool_vars.insert(bindings[1].clone());
                }
            } else {
                let value_slot = self.entry_slot(&bindings[0], &loaded_ty);
                self.line(format!("store {loaded_ty} {loaded}, {loaded_ty}* {value_slot}"));
                self.slots.insert(bindings[0].clone(), value_slot);
                if loaded_ty == "double" {
                    self.float_vars.insert(bindings[0].clone());
                } else if loaded_ty == "i32" {
                    self.bool_vars.insert(bindings[0].clone());
                }
            }
            self.push_loop(&end, &cont_label);
            self.emit_stmt(body)?;
            self.pop_loop();
            self.line(format!("br label %{cont_label}"));
            self.line(format!("{cont_label}:"));
            let reloaded = self.fresh();
            self.line(format!("{reloaded} = load i64, i64* {index_slot}"));
            let next_index = self.fresh();
            self.line(format!("{next_index} = add i64 {reloaded}, 1"));
            self.line(format!("store i64 {next_index}, i64* {index_slot}"));
            self.line(format!("br label %{head}"));
            self.line(format!("{end}:"));
            return Ok(());
        }
        // 列表迭代：for x in xs / for i, x in xs
        if iterable.kind == NodeKind::Name {
            let list_name = iterable.text.clone().unwrap_or_default();
            if self.lists.contains(&list_name) {
                let bindings: Vec<String> = pattern
                    .children
                    .iter()
                    .filter_map(|c| c.text.clone())
                    .collect();
                if bindings.is_empty() {
                    return Err("for 绑定为空".to_string());
                }
                let slot = self
                    .slots
                    .get(&list_name)
                    .cloned()
                    .ok_or_else(|| format!("LLVM 后端未知变量 {list_name}"))?;
                let len_ptr = self.fresh();
                self.line(format!(
                    "{len_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 0"
                ));
                let len_value = self.fresh();
                self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
                let items_ptr = self.fresh();
                self.line(format!(
                    "{items_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 1"
                ));
                let items = self.fresh();
                self.line(format!("{items} = load i64*, i64** {items_ptr}"));

                let index_slot = self.entry_slot_tagged(&list_name, "i.slot", "i64");
                self.line(format!("store i64 0, i64* {index_slot}"));

                let head = self.fresh_label("iter");
                let body_label = self.fresh_label("each");
                let end = self.fresh_label("done");
                let cont_label = self.fresh_label("iter_cont");
                self.line(format!("br label %{head}"));
                self.line(format!("{head}:"));
                let index = self.fresh();
                self.line(format!("{index} = load i64, i64* {index_slot}"));
                let verdict = self.fresh();
                self.line(format!("{verdict} = icmp slt i64 {index}, {len_value}"));
                self.line(format!("br i1 {verdict}, label %{body_label}, label %{end}"));
                self.line(format!("{body_label}:"));

                let element_ptr = self.fresh();
                self.line(format!("{element_ptr} = getelementptr i64, i64* {items}, i64 {index}"));
                let element = self.fresh();
                self.line(format!("{element} = load i64, i64* {element_ptr}"));

                if bindings.len() >= 2 {
                    let i_slot = self.entry_slot(&bindings[0], "i64");
                    self.line(format!("store i64 {index}, i64* {i_slot}"));
                    self.slots.insert(bindings[0].clone(), i_slot);
                    let x_slot = self.entry_slot(&bindings[1], "i64");
                    self.line(format!("store i64 {element}, i64* {x_slot}"));
                    self.slots.insert(bindings[1].clone(), x_slot);
                } else {
                    let x_slot = self.entry_slot(&bindings[0], "i64");
                    self.line(format!("store i64 {element}, i64* {x_slot}"));
                    self.slots.insert(bindings[0].clone(), x_slot);
                }

                self.push_loop(&end, &cont_label);
                self.emit_stmt(body)?;
                self.pop_loop();
                // LLVM 要求每个基本块以终结指令结束：先跳到 cont 块，再由 cont 块做自增
            self.line(format!("br label %{cont_label}"));
            self.line(format!("{cont_label}:"));
                let next_index = self.fresh();
                let reloaded = self.fresh();
                self.line(format!("{reloaded} = load i64, i64* {index_slot}"));
                self.line(format!("{next_index} = add i64 {reloaded}, 1"));
                self.line(format!("store i64 {next_index}, i64* {index_slot}"));
                self.line(format!("br label %{head}"));
                self.line(format!("{end}:"));
                return Ok(());
            }
        }
        if iterable.kind != NodeKind::Binary {
            return Err("LLVM 后端只支持区间 for".to_string());
        }
        let op = iterable.text.clone().unwrap_or_default();
        if op != ".." && op != "..." {
            return Err("LLVM 后端只支持区间 for".to_string());
        }
        let (from, from_t) = self.emit_expr(&iterable.children[0])?;
        let (to, to_t) = self.emit_expr(&iterable.children[1])?;
        let compare = if op == "..." { "sle" } else { "slt" };

        let slot = self.entry_slot(&name, "i64");
        self.line(format!("store i64 {from}, i64* {slot}"));
        self.slots.insert(name.clone(), slot.clone());

        let head = self.fresh_label("for");
        let body_label = self.fresh_label("body");
        let end = self.fresh_label("rof");
        let cont_label = self.fresh_label("for_cont");
        self.line(format!("br label %{head}"));
        self.line(format!("{head}:"));
        let current = self.fresh();
        self.line(format!("{current} = load i64, i64* {slot}"));
        let verdict = self.fresh();
        self.line(format!("{verdict} = icmp {compare} i64 {current}, {to}"));
        self.line(format!("br i1 {verdict}, label %{body_label}, label %{end}"));
        self.line(format!("{body_label}:"));
        self.push_loop(&end, &cont_label);
        self.emit_stmt(body)?;
        self.pop_loop();
        // LLVM 要求每个基本块以终结指令结束：先跳到 cont 块，再由 cont 块做自增
            self.line(format!("br label %{cont_label}"));
            self.line(format!("{cont_label}:"));
        let next = self.fresh();
        let reloaded = self.fresh();
        self.line(format!("{reloaded} = load i64, i64* {slot}"));
        self.line(format!("{next} = add i64 {reloaded}, 1"));
        self.line(format!("store i64 {next}, i64* {slot}"));
        self.line(format!("br label %{head}"));
        self.line(format!("{end}:"));
        let _ = (from_t, to_t);
        Ok(())
    }
}
impl<'a> Llvm<'a> {
    fn finish(&self) -> String {
        self.buf.clone()
    }

    /// 返回 (值文本, LLVM 类型)。
    /// 求分区数并统一提升到 i64（运行期校验在 emit_partition_loops 里）。
    fn emit_partition_count(&mut self, count_node: &Node) -> Result<String, String> {
        let (value, ty) = self.emit_expr(count_node)?;
        if ty != "i64" {
            self.widen(&value, &ty, "i64")
        } else {
            Ok(value)
        }
    }

    /// 分区循环的切分与两重循环落地（0004:41-42 / 0031 D7.1）。
    ///
    /// 连续切分、余数归靠前的段：段 p 的长度 = len/N + (p < len%N ? 1 : 0)。
    /// 外层跑段号（0..N-1），内层跑段内元素（保持原顺序）；空段的内层一次都不执行。
    /// P1 没有并行（0031 D2）：段按段号升序顺序执行。
    fn emit_partition_loops(
        &mut self,
        partition: &Node,
        count_value: &str,
        len_value: &str,
        bindings: &[String],
        element: PartitionElement,
        body: &Node,
    ) -> Result<(), String> {
        let line = self.token_line(partition.start);
        // N ≥ 1 的运行期兜底（编译期的字面量由 check::partition_errors 报）
        let bad = self.fresh();
        self.line(format!("{bad} = icmp slt i64 {count_value}, 1"));
        let fail_label = self.fresh_label("partition_fail");
        let ok_label = self.fresh_label("partition_ok");
        self.line(format!("br i1 {bad}, label %{fail_label}, label %{ok_label}"));
        self.line(format!("{fail_label}:"));
        let message = self.string_pointer("分区数必须 ≥ 1（见 0031）");
        self.line(format!("call void @hi_runtime_error(i64 {line}, i8* {message})"));
        self.line("unreachable".to_string());
        self.terminated = false;
        self.line(format!("{ok_label}:"));

        let parts_slot = self.entry_alloca("i64");
        self.line(format!("store i64 {count_value}, i64* {parts_slot}"));
        let base = self.fresh();
        self.line(format!("{base} = sdiv i64 {len_value}, {count_value}"));
        let extra = self.fresh();
        self.line(format!("{extra} = srem i64 {len_value}, {count_value}"));
        let cursor_slot = self.entry_alloca("i64");
        self.line(format!("store i64 0, i64* {cursor_slot}"));
        let part_slot = self.entry_alloca("i64");
        self.line(format!("store i64 0, i64* {part_slot}"));

        let head = self.fresh_label("parts_head");
        let part_body = self.fresh_label("parts_body");
        let parts_done = self.fresh_label("parts_done");
        let part_cont = self.fresh_label("parts_cont");
        self.line(format!("br label %{head}"));
        self.line(format!("{head}:"));
        let part = self.fresh();
        self.line(format!("{part} = load i64, i64* {part_slot}"));
        let more = self.fresh();
        self.line(format!("{more} = icmp slt i64 {part}, {count_value}"));
        self.line(format!("br i1 {more}, label %{part_body}, label %{parts_done}"));
        self.line(format!("{part_body}:"));
        let size = self.fresh();
        let under = self.fresh();
        self.line(format!("{under} = icmp slt i64 {part}, {extra}"));
        let bump = self.fresh();
        self.line(format!("{bump} = select i1 {under}, i64 1, i64 0"));
        self.line(format!("{size} = add i64 {base}, {bump}"));

        let offset_slot = self.entry_alloca("i64");
        let start = self.fresh();
        self.line(format!("{start} = load i64, i64* {cursor_slot}"));
        self.line(format!("store i64 {start}, i64* {offset_slot}"));

        let inner_head = self.fresh_label("elems_head");
        let inner_body = self.fresh_label("elems_body");
        let inner_done = self.fresh_label("elems_done");
        let inner_cont = self.fresh_label("elems_cont");
        self.line(format!("br label %{inner_head}"));
        self.line(format!("{inner_head}:"));
        let offset = self.fresh();
        self.line(format!("{offset} = load i64, i64* {offset_slot}"));
        let cur_start = self.fresh();
        self.line(format!("{cur_start} = load i64, i64* {cursor_slot}"));
        let stop = self.fresh();
        self.line(format!("{stop} = add i64 {cur_start}, {size}"));
        let in_range = self.fresh();
        self.line(format!("{in_range} = icmp slt i64 {offset}, {stop}"));
        self.line(format!(
            "br i1 {in_range}, label %{inner_body}, label %{inner_done}"
        ));
        self.line(format!("{inner_body}:"));
        if bindings.len() >= 2 {
            let i_slot = self.entry_slot(&bindings[0], "i64");
            self.line(format!("store i64 {part}, i64* {i_slot}"));
            self.slots.insert(bindings[0].clone(), i_slot);
        }
        let element_name = bindings.last().cloned().unwrap_or_default();
        let (element_value, element_ty) = match &element {
            PartitionElement::Range { from } => {
                let value = self.fresh();
                self.line(format!("{value} = add i64 {from}, {offset}"));
                (value, "i64".to_string())
            }
            PartitionElement::IntList { items } => {
                let ptr = self.fresh();
                self.line(format!(
                    "{ptr} = getelementptr i64, i64* {items}, i64 {offset}"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i64, i64* {ptr}"));
                (value, "i64".to_string())
            }
        };
        let element_slot = self.entry_slot(&element_name, &element_ty);
        self.line(format!(
            "store {element_ty} {element_value}, {element_ty}* {element_slot}"
        ));
        self.slots.insert(element_name, element_slot);
        self.push_loop(&inner_done, &inner_cont);
        self.emit_stmt(body)?;
        self.pop_loop();
        self.line(format!("br label %{inner_cont}"));
        self.line(format!("{inner_cont}:"));
        let reloaded = self.fresh();
        self.line(format!("{reloaded} = load i64, i64* {offset_slot}"));
        let advanced = self.fresh();
        self.line(format!("{advanced} = add i64 {reloaded}, 1"));
        self.line(format!("store i64 {advanced}, i64* {offset_slot}"));
        self.line(format!("br label %{inner_head}"));
        self.line(format!("{inner_done}:"));
        let next_cursor = self.fresh();
        self.line(format!("{next_cursor} = load i64, i64* {cursor_slot}"));
        let moved = self.fresh();
        self.line(format!("{moved} = add i64 {next_cursor}, {size}"));
        self.line(format!("store i64 {moved}, i64* {cursor_slot}"));
        self.line(format!("br label %{part_cont}"));
        self.line(format!("{part_cont}:"));
        let seen = self.fresh();
        self.line(format!("{seen} = load i64, i64* {part_slot}"));
        let next_part = self.fresh();
        self.line(format!("{next_part} = add i64 {seen}, 1"));
        self.line(format!("store i64 {next_part}, i64* {part_slot}"));
        self.line(format!("br label %{head}"));
        self.line(format!("{parts_done}:"));
        Ok(())
    }

    fn emit_expr(&mut self, node: &Node) -> Result<(String, String), String> {
        match node.kind {
            NodeKind::Literal => self.emit_literal(node),
            NodeKind::Name => {
                let name = node.text.clone().unwrap_or_default();
                if name == "true" {
                    return Ok(("1".to_string(), "i32".to_string()));
                }
                if name == "false" {
                    return Ok(("0".to_string(), "i32".to_string()));
                }
                if let Some(index) = self.variants.iter().position(|v| *v == name) {
                    return Ok((index.to_string(), "i64".to_string()));
                }
                let Some(slot) = self.slots.get(&name).cloned() else {
                    return Err(format!("LLVM 后端未知变量 {name}"));
                };
                // 记录类型的变量以指针形式传递（避免整体拷贝）
                if let Some(record) = self.record_vars.get(&name).cloned() {
                    return Ok((slot, format!("%{record}*")));
                }
                // 类实例同样按指针传递（方法调用的接收者就是这个指针）
                if let Some(class) = self.class_vars.get(&name).cloned() {
                    return Ok((slot, format!("%hi_cls_{class}*")));
                }
                if self.record_lists.contains_key(&name) {
                    let list_ty = "%hi_rlist";
                    let loaded = self.fresh();
                    self.line(format!("{loaded} = load {list_ty}, {list_ty}* {slot}"));
                    return Ok((loaded, list_ty.to_string()));
                }
                let ty = if self.datetime_vars.contains(&name) {
                    "%hi_datetime"
                } else if self.duration_vars.contains(&name) {
                    "%hi_duration"
                } else if self.dt_result_vars.contains(&name) {
                    "%hi_dt_result"
                } else if self.str_vars.contains(&name) {
                    "i8*"
                } else if self.float_vars.contains(&name) {
                    "double"
                } else if self.bool_vars.contains(&name) {
                    // 布尔槽的宽度是 i32：**读**必须与 emit_decl 的**写**同宽，
                    // 否则同一个槽写 4 字节、读 8 字节（-O0 输出 4294967297）
                    "i32"
                } else if self.lists.contains(&name) {
                    "%hi_ilist"
                } else if self.str_lists.contains(&name) {
                    "%hi_slist"
                } else if self.maps.contains(&name) {
                    "%hi_map"
                } else if self.entry_lists.contains(&name) {
                    "%hi_entries"
                } else if self.vlists.contains_key(&name) {
                    "%hi_vlist"
                } else if self.cells.contains(&name) {
                    "%hi_cell*"
                } else if self.regex_vars.contains(&name) {
                    "%hi_regex*"
                } else if self.json_vars.contains(&name) {
                    "%hi_json*"
                } else if self.regex_result_vars.contains(&name) {
                    "%hi_regex_result"
                } else if self.json_result_vars.contains(&name) {
                    "%hi_json_result"
                } else if self.json_str_result_vars.contains(&name) {
                    "%hi_json_str_result"
                } else if self.json_error_vars.contains(&name) {
                    "%hi_json_error"
                } else if self.record_result_vars.contains_key(&name)
                    || self.plain_result_vars.contains(&name)
                {
                    "%hi_result"
                } else {
                    "i64"
                };
                let value = self.fresh();
                self.line(format!("{value} = load {ty}, {ty}* {slot}"));
                // 槽的宽度按**声明**，值的语义按**此刻装的是什么**（解释器的变量是动态类型）：
                // `var c = false` 之后 `c = 5`，槽仍是 i32（3754d41），但值要说成整数。
                // 这里把槽里的位宽搬到值语义的位宽上，打印器才有得选。
                let value_ty = if matches!(ty, "i32" | "i64") {
                    match self.value_kinds.get(&name) {
                        Some(true) => "i32",
                        Some(false) => "i64",
                        None => ty,
                    }
                } else {
                    ty
                };
                if value_ty == ty {
                    return Ok((value, ty.to_string()));
                }
                let casted = self.fresh();
                if value_ty == "i64" {
                    self.line(format!("{casted} = sext i32 {value} to i64"));
                } else {
                    self.line(format!("{casted} = trunc i64 {value} to i32"));
                }
                Ok((casted, value_ty.to_string()))
            }
            NodeKind::Unary => self.emit_unary(node),
            NodeKind::Binary => self.emit_binary(node),
            // 表达式层 `then`（见 0028「二·补」）：
            //   A then B  ≡  { let __t = A; B; __t }
            // 值取**左侧**：左侧结果先落进 entry alloca（循环里也不会长栈），
            // 执行右侧（丢弃其值），最后 load 左值返回。
            NodeKind::Then => {
                let left = node
                    .children
                    .first()
                    .ok_or_else(|| "then 缺少左操作数".to_string())?;
                let right = node
                    .children
                    .get(1)
                    .ok_or_else(|| "then 缺少右操作数".to_string())?;
                let (left_value, left_ty) = self.emit_expr(left)?;
                // 左侧是 Unit（print 之类）时没有可留住的值，整条表达式退化成语句序列
                if left_ty == "void" {
                    let _ = self.emit_expr(right)?;
                    return Ok((String::new(), "void".to_string()));
                }
                let slot = self.entry_alloca(&left_ty);
                self.line(format!(
                    "store {left_ty} {left_value}, {left_ty}* {slot}"
                ));
                let _ = self.emit_expr(right)?;
                let out = self.fresh();
                self.line(format!("{out} = load {left_ty}, {left_ty}* {slot}"));
                Ok((out, left_ty))
            }
            // 表达式位置的 if：结果写进入口块的槽，两个分支各自 store 后汇合。
            NodeKind::IfExpr => {
                let result_ty = self.expr_type_of(node);
                let result_slot = self.entry_alloca(&result_ty);
                let zero = self.zero_of(&result_ty);
                self.line(format!(
                    "store {result_ty} {zero}, {result_ty}* {result_slot}"
                ));
                let cond = node
                    .children
                    .first()
                    .ok_or_else(|| "if 表达式缺少条件".to_string())?;
                let (cond_v, cond_t) = self.emit_expr(cond)?;
                let condition = self.as_i1(&cond_v, &cond_t);
                let then_label = self.fresh_label("ifexpr_then");
                let else_label = self.fresh_label("ifexpr_else");
                let end_label = self.fresh_label("ifexpr_end");
                self.line(format!(
                    "br i1 {condition}, label %{then_label}, label %{else_label}"
                ));
                self.line(format!("{then_label}:"));
                if let Some(branch) = node.children.get(1) {
                    let (value, ty) = self.emit_expr(branch)?;
                    let value = if ty == result_ty {
                        value
                    } else {
                        self.widen(&value, &ty, &result_ty)?
                    };
                    self.line(format!(
                        "store {result_ty} {value}, {result_ty}* {result_slot}"
                    ));
                }
                self.line(format!("br label %{end_label}"));
                self.line(format!("{else_label}:"));
                if let Some(branch) = node.children.get(2) {
                    let (value, ty) = self.emit_expr(branch)?;
                    let value = if ty == result_ty {
                        value
                    } else {
                        self.widen(&value, &ty, &result_ty)?
                    };
                    self.line(format!(
                        "store {result_ty} {value}, {result_ty}* {result_slot}"
                    ));
                }
                self.line(format!("br label %{end_label}"));
                self.line(format!("{end_label}:"));
                let out = self.fresh();
                self.line(format!(
                    "{out} = load {result_ty}, {result_ty}* {result_slot}"
                ));
                Ok((out, result_ty))
            }
            NodeKind::SwitchExpr => self.emit_switch_expr(node),
            NodeKind::Call => self.emit_call(node),
            NodeKind::Index => {
                // 下标读：只支持列表变量（与 C 后端同一口径——C 侧生成 xs.items[i]，
                // **不做越界检查**，越界即未定义行为）。
                let base = node
                    .children
                    .first()
                    .ok_or_else(|| "下标缺少目标".to_string())?;
                let base_ty = self.expr_type_of(base);
                let base_name = base.text.clone().unwrap_or_default();
                // 值槽列表可以来自表达式（m.values()[0]）：先落地到一个槽，
                // 后续按变量同一套路径取值。
                let slot = if self.vlists.contains_key(&base_name) {
                    self.slots
                        .get(&base_name)
                        .cloned()
                        .ok_or_else(|| format!("LLVM 后端未知变量 {base_name}"))?
                } else if base_ty == "%hi_vlist" {
                    let (value, _) = self.emit_expr(base)?;
                    let slot = self.entry_alloca("%hi_vlist");
                    self.line(format!("store %hi_vlist {value}, %hi_vlist* {slot}"));
                    slot
                } else {
                    self.slots
                        .get(&base_name)
                        .cloned()
                        .ok_or_else(|| {
                            format!("LLVM 后端的下标只支持列表变量（{base_name} 不是当前作用域里的变量）")
                        })?
                };
                let index = self.emit_index_expr(
                    node.children
                        .get(1)
                        .ok_or_else(|| "下标缺少索引".to_string())?,
                )?;
                // 值槽列表（List<Number> / List<Boolean>）：元素是 %hi_val，
                // 按元素静态类型拆箱（与 C 侧同一口径）。
                if base_ty == "%hi_vlist" {
                    let element = self.vlist_element_of(base).unwrap_or_default();
                    if element.is_empty() {
                        return Err(format!(
                            "LLVM 后端无法确定 {base_name} 的元素类型（List<Number> / List<Boolean> 需要标注）"
                        ));
                    }
                    let items = self.vlist_field(&slot, 1, "%hi_val*");
                    let slot_ptr = self.fresh();
                    self.line(format!(
                        "{slot_ptr} = getelementptr inbounds %hi_val, %hi_val* {items}, i64 {index}"
                    ));
                    return self.load_slot(&element, &slot_ptr);
                }
                let element_ty = match base_ty.as_str() {
                    "%hi_ilist" => "i64",
                    "%hi_slist" => "i8*",
                    "%hi_rlist" => "i8*",
                    other => {
                        return Err(format!(
                            "LLVM 后端的下标只支持列表（{base_name} 的类型是 {other}）"
                        ))
                    }
                };
                let element_ptr = self.list_element_ptr(&base_ty, &slot, &index, element_ty);
                let value = self.fresh();
                self.line(format!(
                    "{value} = load {element_ty}, {element_ty}* {element_ptr}"
                ));
                if base_ty == "%hi_rlist" {
                    let record = self
                        .record_lists
                        .get(&base_name)
                        .cloned()
                        .ok_or_else(|| {
                            format!("LLVM 后端无法确定 {base_name} 的元素记录类型")
                        })?;
                    return Ok((value, format!("%{record}*")));
                }
                Ok((value, element_ty.to_string()))
            }
            NodeKind::Lambda => Ok((self.emit_lambda(node)?, "fn".to_string())),
            // 空槽 = 元素类型的零值（0004:46 / SYN-19）；类型推不出来按 Integer 的零值，
            // 与 `[ ... n ]` 同一条兜底规则，也与解释器 / C 后端一致。
            NodeKind::Hole => Ok(("0".to_string(), "i64".to_string())),
            NodeKind::ListFill => {
                let length_node = node
                    .children
                    .first()
                    .ok_or_else(|| "定长列表缺少长度表达式".to_string())?;
                let (length, length_ty) = self.emit_expr(length_node)?;
                let count = if length_ty == "i64" {
                    length
                } else {
                    self.widen(&length, &length_ty, "i64")?
                };
                let items = self.fresh();
                if let Some(seed) = node.children.get(1) {
                let (seed_value, seed_ty) = self.emit_expr(seed)?;
                let seed_value = if seed_ty != "i64" {
                    self.widen(&seed_value, &seed_ty, "i64")?
                } else {
                    seed_value
                };
                self.line(format!(
                    "{items} = call i64* @hi_list_filled(i64 {count}, i64 {seed_value})"
                ));
            } else {
            self.line(format!("{items} = call i64* @hi_list_zeroed(i64 {count})"));
            }
                let with_len = self.fresh();
                self.line(format!("{with_len} = insertvalue %hi_ilist undef, i64 {count}, 0"));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_ilist {with_len}, i64* {items}, 1"
                ));
                Ok((complete, "%hi_ilist".to_string()))
            }
            NodeKind::Map => {
                let mut keys: Vec<String> = Vec::new();
                let mut values: Vec<String> = Vec::new();
                let mut value_types: Vec<String> = Vec::new();
                for entry in &node.children {
                    if entry.kind != NodeKind::Binary || entry.children.len() < 2 {
                        continue;
                    }
                    // 键必须是字符串常量名（全局初始化器只能放常量）
                    let key_text = entry.children[0].text.clone().unwrap_or_default();
                    let raw = key_text
                        .strip_prefix('\u{1}')
                        .map(|s| s.to_string())
                        .or_else(|| {
                            key_text
                                .strip_prefix('"')
                                .and_then(|t| t.strip_suffix('"'))
                                .map(|t| crate::cbackend::unescape_interpolation(t))
                        });
                    let Some(raw) = raw else {
                        return Err("LLVM 后端的映射键必须是字符串字面量".to_string());
                    };
                    let (name, _) = self.string_constant(&raw);
                    keys.push(name);
                    let (value, ty) = self.emit_expr(&entry.children[1])?;
                    values.push(value);
                    value_types.push(ty);
                }
                let count = keys.len();
                let key_arr = format!("@.mkey.{}", self.arrays.len());
                self.arrays.push((
                    key_arr.clone(),
                    keys.iter().map(|k| format!("i8* {k}")).collect(),
                ));
                let key_ptr = self.fresh();
                self.line(format!(
                    "{key_ptr} = getelementptr inbounds [{count} x i8*], [{count} x i8*]* {key_arr}, i64 0, i64 0"
                ));
                // 值槽数组放堆上（hi_vals）：字面量可能出现在循环里，栈数组会互相踩
                let val_ptr = self.fresh();
                self.line(format!("{val_ptr} = call %hi_val* @hi_vals(i64 {count})"));
                for (index, (value, value_ty)) in values.iter().zip(value_types.iter()).enumerate() {
                    let slot = self.fresh();
                    self.line(format!(
                        "{slot} = getelementptr %hi_val, %hi_val* {val_ptr}, i64 {index}"
                    ));
                    let boxed = self.box_value(value_ty, value)?;
                    self.line(format!("store %hi_val {boxed}, %hi_val* {slot}"));
                }
                let with_len = self.fresh();
                self.line(format!("{with_len} = insertvalue %hi_map undef, i64 {count}, 0"));
                let with_keys = self.fresh();
                self.line(format!(
                    "{with_keys} = insertvalue %hi_map {with_len}, i8** {key_ptr}, 1"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_map {with_keys}, %hi_val* {val_ptr}, 2"
                ));
                return Ok((complete, "%hi_map".to_string()));
            }
            NodeKind::List if Self::is_mapentry_list(node) => {
                let mut keys = Vec::new();
                let mut values: Vec<(String, String)> = Vec::new();
                for child in &node.children {
                    let mut key = "null".to_string();
                    let mut value = "0".to_string();
                    let mut value_ty = "i64".to_string();
                    for param in child
                        .children
                        .iter()
                        .skip(1)
                        .filter(|c| c.kind == NodeKind::Param)
                    {
                        let Some(expr) = param.children.first() else {
                            continue;
                        };
                        match param.text.as_deref() {
                            // 键进全局初始化器，只能是字符串常量名（与映射字面量同一约束）
                            Some("key") => {
                                let text = expr.text.clone().unwrap_or_default();
                                let raw = text
                                    .strip_prefix('\u{1}')
                                    .map(|s| s.to_string())
                                    .or_else(|| {
                                        text.strip_prefix('"')
                                            .and_then(|t| t.strip_suffix('"'))
                                            .map(|t| {
                                                crate::cbackend::unescape_interpolation(t)
                                            })
                                    });
                                let Some(raw) = raw else {
                                    return Err(
                                        "LLVM 后端的 MapEntry key 必须是字符串字面量"
                                            .to_string(),
                                    );
                                };
                                let (name, _len) = self.string_constant(&raw);
                                key = name;
                            }
                            Some("value") => {
                                let (rendered, ty) = self.emit_expr(expr)?;
                                value = rendered;
                                value_ty = ty;
                            }
                            _ => {}
                        }
                    }
                    keys.push(key);
                    values.push((value, value_ty));
                }
                let count = keys.len();
                let key_arr = format!("@.ekey.{}", self.arrays.len());
                self.arrays.push((
                    key_arr.clone(),
                    keys.iter().map(|k| format!("i8* {k}")).collect(),
                ));
                let key_ptr = self.fresh();
                self.line(format!(
                    "{key_ptr} = getelementptr inbounds [{count} x i8*], [{count} x i8*]* {key_arr}, i64 0, i64 0"
                ));
                let val_ptr = self.fresh();
                self.line(format!("{val_ptr} = call %hi_val* @hi_vals(i64 {count})"));
                for (index, (value, value_ty)) in values.iter().enumerate() {
                    let slot = self.fresh();
                    self.line(format!(
                        "{slot} = getelementptr %hi_val, %hi_val* {val_ptr}, i64 {index}"
                    ));
                    let boxed = self.box_value(value_ty, value)?;
                    self.line(format!("store %hi_val {boxed}, %hi_val* {slot}"));
                }
                let with_len = self.fresh();
                self.line(format!(
                    "{with_len} = insertvalue %hi_entries undef, i64 {count}, 0"
                ));
                let with_keys = self.fresh();
                self.line(format!(
                    "{with_keys} = insertvalue %hi_entries {with_len}, i8** {key_ptr}, 1"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_entries {with_keys}, %hi_val* {val_ptr}, 2"
                ));
                return Ok((complete, "%hi_entries".to_string()));
            }
            NodeKind::List
                if self.record_element_of_expr(node).is_some() =>
            {
                // 记录列表：每个元素复制到堆上，列表里存指针
                let record = self.record_element_of_expr(node).unwrap();
                let count = node.children.len();
                let size_ptr = self.fresh();
                self.line(format!(
                    "{size_ptr} = getelementptr %{record}, %{record}* null, i32 1"
                ));
                let size = self.fresh();
                self.line(format!("{size} = ptrtoint %{record}* {size_ptr} to i64"));
                let bytes = self.fresh();
                self.line(format!("{bytes} = mul i64 {count}, 8"));
                let items = self.fresh();
                self.line(format!("{items} = call i8* @malloc(i64 {bytes})"));
                for (index, child) in node.children.iter().enumerate() {
                    let (value, _) = self.emit_expr(child)?;
                    let slot = self.fresh();
                    self.line(format!("{slot} = call i8* @malloc(i64 {size})"));
                    self.line(format!("store %{record} {value}, %{record}* {slot}"));
                    let element_ptr = self.fresh();
                    self.line(format!(
                        "{element_ptr} = getelementptr i8*, i8** {items}, i64 {index}"
                    ));
                    self.line(format!("store i8* {slot}, i8** {element_ptr}"));
                }
                let with_len = self.fresh();
                self.line(format!(
                    "{with_len} = insertvalue %hi_rlist undef, i64 {count}, 0"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_rlist {with_len}, i8** {items}, 1"
                ));
                return Ok((complete, "%hi_rlist".to_string()));
            }
            NodeKind::List
                if !node.children.is_empty()
                    && self
                        .children_are_all_strings(node) =>
            {
                // 全局初始化器必须是常量：这里直接用字符串常量名，不走寄存器
                let mut pointers: Vec<String> = Vec::new();
                for child in &node.children {
                    let text = child.text.clone().unwrap_or_default();
                    let raw = text.strip_prefix('\u{1}').map(|s| s.to_string()).or_else(|| {
                        text.strip_prefix('"')
                            .and_then(|t| t.strip_suffix('"'))
                            .map(|t| crate::cbackend::unescape_interpolation(t))
                    });
                    let Some(raw) = raw else {
                        let (value, _) = self.emit_expr(child)?;
                        pointers.push(value);
                        continue;
                    };
                    let (name, _len) = self.string_constant(&raw);
                    pointers.push(name);
                }
                let count = pointers.len();
                let array_name = format!("@.sarr.{}", self.arrays.len());
                self.arrays.push((
                    array_name.clone(),
                    pointers
                        .iter()
                        .map(|p| format!("i8* {p}"))
                        .collect(),
                ));
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr inbounds [{count} x i8*], [{count} x i8*]* {array_name}, i64 0, i64 0"
                ));
                let with_len = self.fresh();
                self.line(format!("{with_len} = insertvalue %hi_slist undef, i64 {count}, 0"));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_slist {with_len}, i8** {pointer}, 1"
                ));
                return Ok((complete, "%hi_slist".to_string()));
            }
            NodeKind::List => {
                let mut values = Vec::new();
                for child in &node.children {
                    let (value, ty) = self.emit_expr(child)?;
                    if ty != "i64" {
                        let widened = self.widen(&value, &ty, "i64")?;
                        values.push(widened);
                    } else {
                        values.push(value);
                    }
                }
                let index = self.arrays.len();
                let array_name = format!("@.arr.{index}");
                self.arrays.push((array_name.clone(), values.clone()));
                // 值形式：{ i64, i64* }，数组指针用 GEP 得到
                let count = values.len();
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr inbounds [{count} x i64], [{count} x i64]* {array_name}, i64 0, i64 0"
                ));
                let with_len = self.fresh();
                self.line(format!("{with_len} = insertvalue %hi_ilist undef, i64 {count}, 0"));
                let complete = self.fresh();
                self.line(format!("{complete} = insertvalue %hi_ilist {with_len}, i64* {pointer}, 1"));
                Ok((complete, "%hi_ilist".to_string()))
            }
            NodeKind::Member => self.emit_member(node),
            // quote { ... }：编译期把源码文本变成字符串常量，块内**不求值**（见 0026）
            NodeKind::Quote => {
                let block = node
                    .children
                    .first()
                    .ok_or_else(|| "quote 缺少内容".to_string())?;
                let text = crate::meta::quote_text(self.src, self.tokens, block);
                let pointer = self.string_pointer(text);
                Ok((pointer, "i8*".to_string()))
            }
            // comptime { ... }：静态缓存 + 首次执行时求值一次（见 emit_comptime）
            NodeKind::Macro if node.text.is_none() => self.emit_comptime(node),
            // $$name(args)$$：展开成块后按普通表达式编译（见 0027）
            NodeKind::MacroCall => {
                let expanded = self.expand_macro(node)?;
                self.expand_depth += 1;
                let result = self.emit_block_value(&expanded, "宏体");
                self.expand_depth -= 1;
                result
            }
            // 前导点隐式成员：.debug 在解释器里就是字符串 "debug"（去掉点）
            NodeKind::DotName => {
                let (name, len) = self.string_constant(&node.text.clone().unwrap_or_default());
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"
                ));
                Ok((pointer, "i8*".to_string()))
            }
            // 元组目前只在解释器实现（第一阶段）：明确报错 + 指向文档，不静默降级。
            NodeKind::Tuple => Err({
                "元组目前只在解释器实现，LLVM 后端尚未支持（见 docs/decisions/0004-syntax-baseline.md \
                 「元组」）。请用 henosis run 运行，或把元组改写成同类型的 List"
                    .to_string()
            }),
            other => Err(format!("LLVM 后端暂不支持表达式 {}", other.as_str())),
        }
    }

    /// `comptime { ... }`：一次运行内只求值一次，但保留块内副作用（见 0026）。
    ///
    /// IR 形状（每个块一对 internal global：完成标记 + 值槽）：
    ///
    /// ```llvm
    /// %d = load i1, i1* @hi_ct_done.1
    /// br i1 %d, label %ct.hit.1, label %ct.miss.1
    /// ct.miss.1:
    ///   ...块内语句...
    ///   store T %v, T* @hi_ct_val.1
    ///   store i1 true, i1* @hi_ct_done.1
    ///   br label %ct.hit.1
    /// ct.hit.1:
    ///   %r = load T, T* @hi_ct_val.1
    /// ```
    ///
    /// 缓存放在模块级 global 而不是局部槽：`comptime` 的语义是「整个运行只算一次」，
    /// 哪怕它写在会重复执行的循环体 / 函数体里。
    fn emit_comptime(&mut self, node: &Node) -> Result<(String, String), String> {
        let block = node
            .children
            .first()
            .ok_or_else(|| "comptime 缺少块".to_string())?;
        if let Some(what) = crate::meta::comptime_io_call(block) {
            return Err(crate::meta::comptime_io_message(&what));
        }
        self.comptime_seq += 1;
        let seq = self.comptime_seq;
        let done_sym = format!("@hi_ct_done.{seq}");
        let val_sym = format!("@hi_ct_val.{seq}");
        let miss = self.fresh_label("ct.miss");
        let hit = self.fresh_label("ct.hit");
        let done = self.fresh();
        self.line(format!("{done} = load i1, i1* {done_sym}"));
        self.line(format!("br i1 {done}, label %{hit}, label %{miss}"));
        self.line(format!("{miss}:"));
        let saved = self.in_comptime;
        self.in_comptime = true;
        let body = self.emit_block_value(block, "comptime 块");
        self.in_comptime = saved;
        let (value, ty) = body?;
        self.line(format!("store {ty} {value}, {ty}* {val_sym}"));
        self.line(format!("store i1 true, i1* {done_sym}"));
        self.line(format!("br label %{hit}"));
        self.line(format!("{hit}:"));
        let loaded = self.fresh();
        self.line(format!("{loaded} = load {ty}, {ty}* {val_sym}"));
        self.comptime_globals.push((done_sym, "i1".to_string()));
        self.comptime_globals.push((val_sym, ty.clone()));
        Ok((loaded, ty))
    }

    /// 一个**表达式块**的值：返回 (值, LLVM 类型)。
    ///
    /// comptime 块与宏体共用（两者都是一个 Block，值取末位表达式）。
    /// 与解释器 exec_block 同口径：块的值取最后一条语句；只有表达式语句会产生值，
    /// 末位是 let / for / if 时明确报错（不猜零值）。
    fn emit_block_value(&mut self, block: &Node, what: &str) -> Result<(String, String), String> {
        if block.kind != NodeKind::Block {
            return self.emit_expr(block);
        }
        let Some((tail, head)) = block.children.split_last() else {
            return Err(format!("{what}是空的：需要一个产生值的表达式"));
        };
        for stmt in head {
            // 解释器里块内的 return 会提前结束块、把值当块值（见 eval_comptime）；
            // 原生后端目前只支持「return 作为块的最后一条语句」。
            if contains_return(stmt) {
                return Err(format!(
                    "{what}内的 return 只能作为块的最后一条语句（解释器允许提前返回块值；原生后端暂不支持）"
                ));
            }
            self.emit_stmt(stmt)?;
        }
        let inner = match tail.kind {
            NodeKind::ExprStmt => tail.children.first(),
            _ => None,
        }
        .ok_or_else(|| {
            format!("{what}必须以产生值的表达式结尾（LLVM 后端限制；let / for / if 结尾暂不支持）")
        })?;
        if inner.kind == NodeKind::Unary && inner.text.as_deref() == Some("return") {
            // 块值 = return 的操作数（解释器把 Flow::Return(v) 当块值 v）
            let Some(payload) = inner.children.first() else {
                return Err(format!("{what}内裸 return 不能产生值"));
            };
            return self.emit_expr(payload);
        }
        if inner.kind == NodeKind::Unary {
            return Err(format!("{what}内不支持该一元运算"));
        }
        self.emit_expr(inner)
    }

    /// `$$name(args)$$`：编译期做纯语法展开，再把展开出来的块当普通表达式编译（见 0027）。
    ///
    /// 卫生性：宏体自己声明的名字统一加 `___macro序号` 后缀。三连下划线不会出现在任何
    /// **用户**标识符的编码结果里（names.rs 把 `_` 翻倍、`-` 变 `_`，交界处的
    /// 混排直接拒绝），所以不会与调用点的同名变量撞车。
    fn expand_macro(&mut self, node: &Node) -> Result<Node, String> {
        if self.expand_depth >= crate::meta::MACRO_MAX_DEPTH {
            return Err(crate::meta::macro_depth_message());
        }
        let (name, actual) = crate::meta::macro_call_parts(node)?;
        let def = self
            .macro_defs
            .get(&name)
            .cloned()
            .ok_or_else(|| format!("未定义的宏 {name}"))?;
        self.macro_seq += 1;
        let expanded =
            crate::meta::expand(&def, &actual, &format!("___macro{}", self.macro_seq))?;
        // comptime 里展开出来的 IO 调用同样要拒绝（解释器在运行期拦，原生后端在生成期拦）
        if self.in_comptime {
            if let Some(what) = crate::meta::comptime_io_call(&expanded) {
                return Err(crate::meta::comptime_io_message(&what));
            }
        }
        Ok(expanded)
    }

    /// 宏调用的静态类型：把实参代进去，取展开块尾表达式的类型（纯推导，不发射代码）。
    fn macro_call_type(&self, node: &Node) -> Option<String> {
        let (name, actual) = crate::meta::macro_call_parts(node).ok()?;
        let def = self.macro_defs.get(&name)?;
        let expanded = crate::meta::expand(def, &actual, "___type").ok()?;
        let tail = crate::meta::block_value_node(&expanded)?;
        Some(self.expr_type_of(tail))
    }

    /// 按解释器的格式打印记录：Name { f1: v1, f2: v2 }。
    fn print_record(
        &mut self,
        name: &str,
        value: &str,
        fields: &[(String, String)],
        is_pointer: bool,
    ) -> Result<(), String> {
        // 是指针就直接用；是值就先落栈
        let holder = if is_pointer {
            value.to_string()
        } else {
            let slot = format!("%print.{}.slot", self.counter);
            self.counter += 1;
            self.entry_alloca_named(&slot, &format!("%{name}"));
            self.line(format!("store %{name} {value}, %{name}* {slot}"));
            slot
        };
        self.print_text(&format!("{name} {{"));
        for (index, (field, ty)) in fields.iter().enumerate() {
            let prefix = if index == 0 {
                format!(" {field}: ")
            } else {
                format!(", {field}: ")
            };
            self.print_text(&prefix);
            let pointer = self.fresh();
            self.line(format!(
                "{pointer} = getelementptr %{name}, %{name}* {holder}, i32 0, i32 {index}"
            ));
            let loaded = self.fresh();
            self.line(format!("{loaded} = load {ty}, {ty}* {pointer}"));
            match ty.as_str() {
                "double" => self.line(format!("call void @hi_print_float(double {loaded})")),
                "i8*" => self.line(format!("call void @hi_print_str(i8* {loaded})")),
                _ => {
                    let widened = self.widen(&loaded, ty, "i64")?;
                    self.line(format!("call void @hi_print_int(i64 {widened})"));
                }
            }
        }
        self.print_text(" }");
        Ok(())
    }

    /// 把 %hi_ilist 值打印出来（含插值场景）。
    fn print_ilist_value(&mut self, value: &str) -> Result<(), String> {
        let holder = self.entry_alloca("%hi_ilist");
        self.line(format!("store %hi_ilist {value}, %hi_ilist* {holder}"));
        let len_ptr = self.fresh();
        self.line(format!(
            "{len_ptr} = getelementptr %hi_ilist, %hi_ilist* {holder}, i32 0, i32 0"
        ));
        let len_value = self.fresh();
        self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
        let items_ptr = self.fresh();
        self.line(format!(
            "{items_ptr} = getelementptr %hi_ilist, %hi_ilist* {holder}, i32 0, i32 1"
        ));
        let items = self.fresh();
        self.line(format!("{items} = load i64*, i64** {items_ptr}"));
        self.line(format!(
            "call void @hi_print_ilist_fields(i64 {len_value}, i64* {items})"
        ));
        Ok(())
    }

    fn print_text(&mut self, text: &str) {
        let (name, len) = self.string_constant(text);
        let pointer = self.fresh();
        self.line(format!(
            "{pointer} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"
        ));
        self.line(format!("call void @hi_print_str(i8* {pointer})"));
    }

    fn emit_member(&mut self, node: &Node) -> Result<(String, String), String> {
        // 两级常量命名空间：Math.Constants.Pi / Math.Constants.E /
        // Integer.Constants.Max / Integer.Constants.Min
        if let Some(path) = crate::parser::member_path(node) {
            if path == "Math.Constants"
                || path == "Integer.Constants"
                || path == "Time.Constants"
                || path == "Json.Constants"
            {
                return Err(format!("{path} 是只读命名空间，不能单独取值"));
            }
            if path == "Json.Constants.Null" {
                self.used_native = true;
                let value = self.fresh();
                self.line(format!("{value} = call %hi_json* @hi_json_null_value()"));
                return Ok((value, "%hi_json*".to_string()));
            }
            if let Some(value) = crate::time::time_constant(&path) {
                let (name, len) = self.string_constant(value);
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"
                ));
                return Ok((pointer, "i8*".to_string()));
            }
            if let Some(value) = crate::eval::math_constant(&path) {
                // 十六进制浮点字面量：逐位精确，避免十进制解析的舍入差异
                return Ok((format!("0x{:016X}", value.to_bits()), "double".to_string()));
            }
            if let Some(value) = crate::eval::integer_constant(&path) {
                // i64 字面量：与 hi_int 的宽度一致，三路输出相同
                return Ok((value.to_string(), "i64".to_string()));
            }
        }
        let label = node.text.clone().unwrap_or_default();
        let field = label.trim_start_matches("?.").trim_start_matches('.');
        let inner = node
            .children
            .first()
            .ok_or_else(|| "成员访问缺少接收者".to_string())?;
        // 共享单元：.value = getelementptr %hi_cell + load
        if field == "value" && inner.kind == NodeKind::Name {
            let base = inner.text.clone().unwrap_or_default();
            if self.cells.contains(&base) {
                let slot = self
                    .slots
                    .get(&base)
                    .cloned()
                    .ok_or_else(|| format!("LLVM 后端未知变量 {base}"))?;
                let cell = self.fresh();
                self.line(format!("{cell} = load %hi_cell*, %hi_cell** {slot}"));
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr %hi_cell, %hi_cell* {cell}, i32 0, i32 0"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i64, i64* {pointer}"));
                return Ok((value, "i64".to_string()));
            }
        }
        // t.zone：同样不是存储字段——原生后端没有区域名，只有偏移文本
        if field == "zone" && self.expr_type_of(inner) == "%hi_datetime" {
            let (value, _) = self.emit_expr(inner)?;
            let (_millis, offset) = self.datetime_parts(&value);
            let buffer = self.entry_alloca("[16 x i8]");
            let pointer = self.fresh();
            self.line(format!(
                "{pointer} = getelementptr inbounds [16 x i8], [16 x i8]* {buffer}, i64 0, i64 0"
            ));
            let written = self.fresh();
            self.line(format!(
                "{written} = call i64 @rt_time_zone_text(i64 {offset}, i8* {pointer}, i64 16)"
            ));
            let _ = written;
            let text = self.copy_to_format_pool(&pointer);
            return Ok((text, "i8*".to_string()));
        }
        // t.unix：**派生属性**（%hi_datetime 里没有这个存储字段），自 epoch 的整秒
        if field == "unix" && self.expr_type_of(inner) == "%hi_datetime" {
            let (value, _) = self.emit_expr(inner)?;
            let (millis, _offset) = self.datetime_parts(&value);
            let secs = self.fresh();
            self.line(format!("{secs} = sdiv i64 {millis}, 1000"));
            let negative = self.fresh();
            self.line(format!("{negative} = icmp slt i64 {millis}, 0"));
            let remainder = self.fresh();
            self.line(format!("{remainder} = srem i64 {millis}, 1000"));
            let adjust = self.fresh();
            self.line(format!("{adjust} = icmp ne i64 {remainder}, 0"));
            let both = self.fresh();
            self.line(format!("{both} = and i1 {negative}, {adjust}"));
            let delta = self.fresh();
            self.line(format!("{delta} = select i1 {both}, i64 -1, i64 0"));
            let out = self.fresh();
            self.line(format!("{out} = add i64 {secs}, {delta}"));
            return Ok((out, "i64".to_string()));
        }
        // Json.length：非容器为 0
        if field == "length" && self.expr_type_of(inner) == "%hi_json*" {
            let (handle, _) = self.emit_expr(inner)?;
            self.used_native = true;
            let value = self.fresh();
            self.line(format!(
                "{value} = call i64 @hi_json_length_value(%hi_json* {handle})"
            ));
            return Ok((value, "i64".to_string()));
        }
        // 字符串错误载荷：Err(e) 的 e 是 i8*。message 是恒等取值（与
        // Error.message() 一致）；path / position 是 JsonError 专有字段，
        // 字符串上没有——明确报错，而不是落到"记录字段"路径上。
        if self.expr_type_of(inner) == "i8*"
            && matches!(field, "message" | "path" | "position")
        {
            if field == "message" {
                let (value, _) = self.emit_expr(inner)?;
                return Ok((value, "i8*".to_string()));
            }
            return Err(format!(
                "字符串错误没有 {field}（path / position 只在 JsonError 上）；请用 e.message()"
            ));
        }
        // JsonError 的 path / position 字段
        if self.expr_type_of(inner) == "%hi_json_error" {
            let (error, _) = self.emit_expr(inner)?;
            let slot = self.entry_alloca("%hi_json_error");
            self.line(format!("store %hi_json_error {error}, %hi_json_error* {slot}"));
            if field == "path" {
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr %hi_json_error, %hi_json_error* {slot}, i32 0, i32 1"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i8*, i8** {pointer}"));
                return Ok((value, "i8*".to_string()));
            }
            if field == "position" {
                let position_ptr = self.fresh();
                self.line(format!(
                    "{position_ptr} = getelementptr %hi_json_error, %hi_json_error* {slot}, i32 0, i32 2"
                ));
                let position = self.fresh();
                self.line(format!("{position} = load i64, i64* {position_ptr}"));
                let has_ptr = self.fresh();
                self.line(format!(
                    "{has_ptr} = getelementptr %hi_json_error, %hi_json_error* {slot}, i32 0, i32 3"
                ));
                let has = self.fresh();
                self.line(format!("{has} = load i32, i32* {has_ptr}"));
                let with_position = self.fresh();
                self.line(format!(
                    "{with_position} = insertvalue %hi_opt_int zeroinitializer, i32 {has}, 0"
                ));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_opt_int {with_position}, i64 {position}, 1"
                ));
                return Ok((complete, "%hi_opt_int".to_string()));
            }
        }
        // 值槽列表的 length：接收者可以是变量，也可以是 values() 这类表达式
        if field == "length" && self.expr_type_of(inner) == "%hi_vlist" {
            let (value, _) = self.emit_expr(inner)?;
            let slot = self.entry_alloca("%hi_vlist");
            self.line(format!("store %hi_vlist {value}, %hi_vlist* {slot}"));
            let len_value = self.vlist_field(&slot, 0, "i64");
            return Ok((len_value, "i64".to_string()));
        }
        if field == "length" && inner.kind == NodeKind::Name {
            let base = inner.text.clone().unwrap_or_default();
            if self.vlists.contains_key(&base) {
                let slot = self
                    .slots
                    .get(&base)
                    .cloned()
                    .ok_or_else(|| format!("LLVM 后端未知变量 {base}"))?;
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr %hi_vlist, %hi_vlist* {slot}, i32 0, i32 0"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i64, i64* {pointer}"));
                return Ok((value, "i64".to_string()));
            }
            if self.entry_lists.contains(&base) {
                let slot = self
                    .slots
                    .get(&base)
                    .cloned()
                    .ok_or_else(|| format!("LLVM 后端未知变量 {base}"))?;
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr %hi_entries, %hi_entries* {slot}, i32 0, i32 0"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i64, i64* {pointer}"));
                return Ok((value, "i64".to_string()));
            }
            if self.maps.contains(&base) {
                let slot = self
                    .slots
                    .get(&base)
                    .cloned()
                    .ok_or_else(|| format!("LLVM 后端未知变量 {base}"))?;
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr %hi_map, %hi_map* {slot}, i32 0, i32 0"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i64, i64* {pointer}"));
                return Ok((value, "i64".to_string()));
            }
            if self.record_lists.contains_key(&base) {
                let slot = self
                    .slots
                    .get(&base)
                    .cloned()
                    .ok_or_else(|| format!("LLVM 后端未知变量 {base}"))?;
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr %hi_rlist, %hi_rlist* {slot}, i32 0, i32 0"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i64, i64* {pointer}"));
                return Ok((value, "i64".to_string()));
            }
            if self.str_lists.contains(&base) {
                let slot = self
                    .slots
                    .get(&base)
                    .cloned()
                    .ok_or_else(|| format!("LLVM 后端未知变量 {base}"))?;
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr %hi_slist, %hi_slist* {slot}, i32 0, i32 0"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i64, i64* {pointer}"));
                return Ok((value, "i64".to_string()));
            }
            if self.lists.contains(&base) {
                let slot = self
                    .slots
                    .get(&base)
                    .cloned()
                    .ok_or_else(|| format!("LLVM 后端未知变量 {base}"))?;
                let pointer = self.fresh();
                self.line(format!(
                    "{pointer} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 0"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i64, i64* {pointer}"));
                return Ok((value, "i64".to_string()));
            }
        }
        // 记录字段：接收者可以是记录变量，也可以是记录列表元素（users[0]）
        let record = if inner.kind == NodeKind::Name {
            inner
                .text
                .clone()
                .and_then(|name| self.record_vars.get(&name).cloned())
        } else {
            None
        }
        .or_else(|| {
            if inner.kind == NodeKind::Index {
                inner
                    .children
                    .first()
                    .and_then(|c| c.text.clone())
                    .and_then(|base| self.record_lists.get(&base).cloned())
            } else {
                None
            }
        })
        .or_else(|| {
            // entry.value.name：成员链上的接收者本身是记录（值是 %User，指针是 %User*）
            let ty = self.expr_type_of(inner);
            let name = ty.trim_start_matches('%').trim_end_matches('*').to_string();
            if !name.is_empty() && self.records.contains_key(&name) {
                Some(name)
            } else {
                None
            }
        });
        let Some(record) = record else {
            let base = inner.text.clone().unwrap_or_default();
            return Err(format!("LLVM 后端无法确定 {base} 的记录类型"));
        };
        let Some(fields) = self.records.get(&record).cloned() else {
            return Err(format!("LLVM 后端未知记录 {record}"));
        };
        let Some(index) = fields.iter().position(|(f, _)| *f == field) else {
            return Err(format!("{record} 没有字段 {field}"));
        };
        let base_ptr = if inner.kind == NodeKind::Name {
            let base = inner.text.clone().unwrap_or_default();
            self.slots
                .get(&base)
                .cloned()
                .ok_or_else(|| format!("LLVM 后端未知变量 {base}"))?
        } else {
            let (value, value_ty) = self.emit_expr(inner)?;
            // 按值给出的记录要先落到栈槽，才能取字段地址
            if value_ty == format!("%{record}") {
                let slot = self.entry_alloca(&value_ty);
                self.line(format!("store {value_ty} {value}, {value_ty}* {slot}"));
                slot
            } else {
                value
            }
        };
        let pointer = self.fresh();
        self.line(format!(
            "{pointer} = getelementptr %{record}, %{record}* {base_ptr}, i32 0, i32 {index}"
        ));
        let ty = fields[index].1.clone();
        if ty == "%hi_val" {
            // MapEntry.value 是值槽：按 V 的静态类型拆箱（见 map.md）
            if let Some(value_ty) = inner
                .text
                .clone()
                .and_then(|name| self.entry_values.get(&name).cloned())
            {
                return self.load_slot(&value_ty, &pointer);
            }
        }
        let value = self.fresh();
        self.line(format!("{value} = load {ty}, {ty}* {pointer}"));
        Ok((value, ty))
    }

    fn emit_literal(&mut self, node: &Node) -> Result<(String, String), String> {
        let text = node.text.clone().unwrap_or_default();
        if let Some(raw) = text.strip_prefix('\u{1}') {
            let (name, len) = self.string_constant(raw);
            let pointer = self.fresh();
            self.line(format!("{pointer} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"));
            return Ok((pointer, "i8*".to_string()));
        }
        if text.starts_with('"') {
            let inner = text.trim_start_matches('"').trim_end_matches('"');
            if inner.contains('{') {
                // 拼接：hi_fmt_begin() → 逐段追加 → 结束
                let slot = self.fresh();
                self.line(format!("{slot} = call i8* @hi_fmt_begin()"));
                for segment in split_interpolation(&inner) {
                    match segment {
                        Segment::Text(text) => {
                            let unescaped = crate::cbackend::unescape_interpolation(&text);
                            if !unescaped.is_empty() {
                                let (name, len) = self.string_constant(&unescaped);
                                let pointer = self.fresh();
                                self.line(format!(
                                    "{pointer} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"
                                ));
                                self.line(format!(
                                    "call void @hi_fmt_str(i8* {slot}, i8* {pointer})"
                                ));
                            }
                        }
                        Segment::Expr(expr) => {
                            let inner_node = parse_expression(&expr)?;
                            let (value, ty) = self.emit_expr(&inner_node)?;
                            match ty.as_str() {
                                // 布尔在 IR 里是 i32：值位置插值必须走 hi_fmt_bool，
                                // 落到下面的兜底会 sext 成 i64 再 hi_fmt_int，印出 1 / 0
                                // （`let s = "{a}"` 与 `print(a)` 就此分裂，0034 §6.1 第五例）。
                                "i32" => self.line(format!(
                                    "call void @hi_fmt_bool(i8* {slot}, i32 {value})"
                                )),
                                "double" => self.line(format!(
                                    "call void @hi_fmt_float(i8* {slot}, double {value})"
                                )),
                                "i8*" => self.line(format!(
                                    "call void @hi_fmt_str(i8* {slot}, i8* {value})"
                                )),
                                "%hi_ilist" => {
                                    let holder = self.entry_alloca("%hi_ilist");
                                    self.line(format!(
                                        "store %hi_ilist {value}, %hi_ilist* {holder}"
                                    ));
                                    let len_ptr = self.fresh();
                                    self.line(format!(
                                        "{len_ptr} = getelementptr %hi_ilist, %hi_ilist* {holder}, i32 0, i32 0"
                                    ));
                                    let len_value = self.fresh();
                                    self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
                                    let items_ptr = self.fresh();
                                    self.line(format!(
                                        "{items_ptr} = getelementptr %hi_ilist, %hi_ilist* {holder}, i32 0, i32 1"
                                    ));
                                    let items = self.fresh();
                                    self.line(format!("{items} = load i64*, i64** {items_ptr}"));
                                    self.line(format!(
                                        "call void @hi_fmt_ilist(i8* {slot}, i64 {len_value}, i64* {items})"
                                    ));
                                }
                                "%hi_opt_int" => {
                                    let holder = self.entry_alloca("%hi_opt_int");
                                    self.line(format!(
                                        "store %hi_opt_int {value}, %hi_opt_int* {holder}"
                                    ));
                                    let has_ptr = self.fresh();
                                    self.line(format!(
                                        "{has_ptr} = getelementptr %hi_opt_int, %hi_opt_int* {holder}, i32 0, i32 0"
                                    ));
                                    let has = self.fresh();
                                    self.line(format!("{has} = load i32, i32* {has_ptr}"));
                                    let inner_ptr = self.fresh();
                                    self.line(format!(
                                        "{inner_ptr} = getelementptr %hi_opt_int, %hi_opt_int* {holder}, i32 0, i32 1"
                                    ));
                                    let inner = self.fresh();
                                    self.line(format!("{inner} = load i64, i64* {inner_ptr}"));
                                    self.line(format!(
                                        "call void @hi_fmt_opt_int(i8* {slot}, i32 {has}, i64 {inner})"
                                    ));
                                }
                                "%hi_json*" => {
                                    self.used_native = true;
                                    let text = self.fresh();
                                    self.line(format!(
                                        "{text} = call i8* @hi_json_display_text(%hi_json* {value})"
                                    ));
                                    self.line(format!(
                                        "call void @hi_fmt_str(i8* {slot}, i8* {text})"
                                    ));
                                }
                                _ => {
                                    let widened = self.widen(&value, &ty, "i64")?;
                                    self.line(format!(
                                        "call void @hi_fmt_int(i8* {slot}, i64 {widened})"
                                    ));
                                }
                            }
                        }
                    }
                }
                return Ok((slot, "i8*".to_string()));
            }
            let unescaped = crate::cbackend::unescape_interpolation(inner);
            let (name, len) = self.string_constant(&unescaped);
            let pointer = self.fresh();
            self.line(format!("{pointer} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"));
            return Ok((pointer, "i8*".to_string()));
        }
        if text == "true" {
            return Ok(("1".to_string(), "i32".to_string()));
        }
        if text == "false" {
            return Ok(("0".to_string(), "i32".to_string()));
        }
        let cleaned = crate::lexer::clean_number_literal(&text);
        if cleaned.contains('.') || cleaned.contains('e') || cleaned.contains('E') {
            return Ok((cleaned, "double".to_string()));
        }
        if let Some(num) = cleaned.strip_suffix('b') {
            if num.parse::<i64>().is_ok() {
                return Ok((num.to_string(), "i64".to_string()));
            }
        }
        Ok((cleaned, "i64".to_string()))
    }

    fn emit_unary(&mut self, node: &Node) -> Result<(String, String), String> {
        let op = node.text.clone().unwrap_or_default();
        let inner = node
            .children
            .first()
            .ok_or_else(|| "一元运算缺少操作数".to_string())?;
        let (value, ty) = self.emit_expr(inner)?;
        match op.as_str() {
            "-" => {
                let out = self.fresh();
                if ty == "double" {
                    self.line(format!("{out} = fneg double {value}"));
                } else {
                    self.line(format!("{out} = sub {ty} 0, {value}"));
                }
                Ok((out, ty))
            }
            "not" | "!" => {
                // 操作数可能是 i64（列表元素）或 i1（比较结果），先统一成 i1 再取反
                let flag = self.as_i1(&value, &ty);
                let negated = self.fresh();
                let out = self.fresh();
                self.line(format!("{negated} = xor i1 {flag}, true"));
                self.line(format!("{out} = zext i1 {negated} to i32"));
                Ok((out, "i32".to_string()))
            }
            // 表达式位置的 return 在解释器里就是恒等（只有语句位置才返回，见 eval_unary）
            "return" => Ok((value, ty)),
            other => Err(format!("LLVM 后端不支持一元运算符 {other}")),
        }
    }

    fn emit_binary(&mut self, node: &Node) -> Result<(String, String), String> {
        let op = node.text.clone().unwrap_or_default();
        if op == "??" && node.children.len() >= 2 {
            let left_node = &node.children[0];
            let right_node = &node.children[1];
            // Map.get(k) ?? d：用 try_get 的返回值区分「缺失」与「值为 0」
            if left_node.kind == NodeKind::Call {
                if let Some(callee) = left_node.children.first() {
                    if callee.kind == NodeKind::Member {
                        let method = crate::overload::canonical_fn_name(
                            callee
                                .text
                                .clone()
                                .unwrap_or_default()
                                .trim_start_matches("?.")
                                .trim_start_matches('.'),
                        );
                        if method == "get" {
                            if let Some(receiver) = callee.children.first() {
                                if self.expr_type_of(receiver) == "%hi_map" {
                                    let value_ty = self.require_map_value(
                                        self.map_value_llvm(receiver).as_deref(),
                                        "get",
                                    )?;
                                    let (map_value, _) = self.emit_expr(receiver)?;
                                    let holder = self.entry_alloca("%hi_map");
                                    self.line(format!(
                                        "store %hi_map {map_value}, %hi_map* {holder}"
                                    ));
                                    let len_value = self.map_field(&holder, 0, "i64");
                                    let keys = self.map_field(&holder, 1, "i8**");
                                    let values = self.map_field(&holder, 2, "%hi_val*");
                                    let (key_value, _) = self.first_arg(left_node)?;
                                    let slot = self.entry_alloca("%hi_val");
                                    self.line(format!(
                                        "store %hi_val zeroinitializer, %hi_val* {slot}"
                                    ));
                                    let found = self.fresh();
                                    self.line(format!(
                                        "{found} = call i64 @hi_map_try_get_ptr(i64 {len_value}, i8** {keys}, %hi_val* {values}, i8* {key_value}, %hi_val* {slot})"
                                    ));
                                    let (loaded, loaded_ty) = self.load_slot(&value_ty, &slot)?;
                                    let (fallback, fallback_ty) = self.emit_expr(right_node)?;
                                    let fallback = if fallback_ty != loaded_ty {
                                        self.widen(&fallback, &fallback_ty, &loaded_ty)?
                                    } else {
                                        fallback
                                    };
                                    let hit = self.fresh();
                                    self.line(format!("{hit} = icmp ne i64 {found}, 0"));
                                    let result = self.fresh();
                                    self.line(format!(
                                        "{result} = select i1 {hit}, {loaded_ty} {loaded}, {loaded_ty} {fallback}"
                                    ));
                                    return Ok((result, loaded_ty));
                                }
                            }
                        }
                    }
                }
            }
            // Json.at(path) ?? 默认值：缺失在原生侧是空指针
            if self.expr_type_of(left_node) == "%hi_json*" {
                let (option, _) = self.emit_expr(left_node)?;
                let (fallback, _) = self.emit_expr(right_node)?;
                let missing = self.fresh();
                self.line(format!(
                    "{missing} = icmp eq %hi_json* {option}, null"
                ));
                let result = self.fresh();
                self.line(format!(
                    "{result} = select i1 {missing}, %hi_json* {fallback}, %hi_json* {option}"
                ));
                return Ok((result, "%hi_json*".to_string()));
            }
            // Integer.tryParse(...) ?? d：失败（null）时取右值
            if self.expr_type_of(left_node) == "%hi_opt_int" {
                let (option, _) = self.emit_expr(left_node)?;
                let holder = self.entry_alloca("%hi_opt_int");
                self.line(format!("store %hi_opt_int {option}, %hi_opt_int* {holder}"));
                let has_ptr = self.fresh();
                self.line(format!(
                    "{has_ptr} = getelementptr %hi_opt_int, %hi_opt_int* {holder}, i32 0, i32 0"
                ));
                let has = self.fresh();
                self.line(format!("{has} = load i32, i32* {has_ptr}"));
                let value_ptr = self.fresh();
                self.line(format!(
                    "{value_ptr} = getelementptr %hi_opt_int, %hi_opt_int* {holder}, i32 0, i32 1"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i64, i64* {value_ptr}"));
                let (fallback, fallback_ty) = self.emit_expr(right_node)?;
                let hit = self.fresh();
                self.line(format!("{hit} = icmp ne i32 {has}, 0"));
                if fallback_ty == "double" {
                    let widened = self.widen(&value, "i64", "double")?;
                    let result = self.fresh();
                    self.line(format!(
                        "{result} = select i1 {hit}, double {widened}, double {fallback}"
                    ));
                    return Ok((result, "double".to_string()));
                }
                let fallback = self.widen(&fallback, &fallback_ty, "i64")?;
                let result = self.fresh();
                self.line(format!(
                    "{result} = select i1 {hit}, i64 {value}, i64 {fallback}"
                ));
                return Ok((result, "i64".to_string()));
            }
            // Process.get(...) ?? d：变量不存在（null）时取右值
            if self.expr_type_of(left_node) == "%hi_opt_str" {
                let (option, _) = self.emit_expr(left_node)?;
                let holder = self.entry_alloca("%hi_opt_str");
                self.line(format!("store %hi_opt_str {option}, %hi_opt_str* {holder}"));
                let has_ptr = self.fresh();
                self.line(format!(
                    "{has_ptr} = getelementptr %hi_opt_str, %hi_opt_str* {holder}, i32 0, i32 0"
                ));
                let has = self.fresh();
                self.line(format!("{has} = load i32, i32* {has_ptr}"));
                let value_ptr = self.fresh();
                self.line(format!(
                    "{value_ptr} = getelementptr %hi_opt_str, %hi_opt_str* {holder}, i32 0, i32 1"
                ));
                let value = self.fresh();
                self.line(format!("{value} = load i8*, i8** {value_ptr}"));
                let (fallback, fallback_ty) = self.emit_expr(right_node)?;
                if fallback_ty != "i8*" {
                    return Err("LLVM 后端 Process.get 的默认值需要字符串".into());
                }
                let hit = self.fresh();
                self.line(format!("{hit} = icmp ne i32 {has}, 0"));
                let result = self.fresh();
                self.line(format!(
                    "{result} = select i1 {hit}, i8* {value}, i8* {fallback}"
                ));
                return Ok((result, "i8*".to_string()));
            }
            // 其余情况：非空值直接取左
            return self.emit_expr(left_node);
        }

        let op = node.text.clone().unwrap_or_default();
        if matches!(op.as_str(), "=" | "+=" | "-=" | "*=" | "/=" | "%=") {
            return self.emit_assign(node, &op);
        }
        if node.children.len() < 2 {
            return Err(format!("二元运算符 {op} 缺少操作数"));
        }
        let (left, left_t) = self.emit_expr(&node.children[0])?;
        let (right, right_t) = self.emit_expr(&node.children[1])?;
        // 字符串比较：用 strcmp，避免比较指针
        if matches!(op.as_str(), "==" | "!=") && (left_t == "i8*" || right_t == "i8*") {
            let call = self.fresh();
            self.line(format!(
                "{call} = call i32 @strcmp(i8* {left}, i8* {right})"
            ));
            let equal = self.fresh();
            self.line(format!("{equal} = icmp eq i32 {call}, 0"));
            let as_int = self.fresh();
            if op == "==" {
                self.line(format!("{as_int} = zext i1 {equal} to i32"));
            } else {
                let negated = self.fresh();
                self.line(format!("{negated} = xor i1 {equal}, true"));
                self.line(format!("{as_int} = zext i1 {negated} to i32"));
            }
            return Ok((as_int, "i32".to_string()));
        }
        // 逻辑异或：先按真值转 i1，再 xor，最后扩展成布尔 i32（与 == / and / or 同类）
        if op == "xor" {
            let left_bool = self.as_i1(&left, &left_t);
            let right_bool = self.as_i1(&right, &right_t);
            let difference = self.fresh();
            self.line(format!(
                "{difference} = xor i1 {left_bool}, {right_bool}"
            ));
            let as_int = self.fresh();
            self.line(format!("{as_int} = zext i1 {difference} to i32"));
            return Ok((as_int, "i32".to_string()));
        }
        let ty = if left_t == "double" || right_t == "double" {
            "double".to_string()
        } else {
            "i64".to_string()
        };
        let cast_left = self.widen(&left, &left_t, &ty)?;
        let cast_right = self.widen(&right, &right_t, &ty)?;
        let out = self.fresh();
        let is_float = ty == "double";
        match op.as_str() {
            "+" => self.line(format!(
                "{out} = {} {ty} {cast_left}, {cast_right}",
                if is_float { "fadd" } else { "add" }
            )),
            "-" => self.line(format!(
                "{out} = {} {ty} {cast_left}, {cast_right}",
                if is_float { "fsub" } else { "sub" }
            )),
            "*" => self.line(format!(
                "{out} = {} {ty} {cast_left}, {cast_right}",
                if is_float { "fmul" } else { "mul" }
            )),
            "/" => self.line(format!(
                "{out} = {} {ty} {cast_left}, {cast_right}",
                if is_float { "fdiv" } else { "sdiv" }
            )),
            "%" | "mod" => self.line(format!(
                "{out} = {} {ty} {cast_left}, {cast_right}",
                if is_float { "frem" } else { "srem" }
            )),
            "&" | "bitand" => self.line(format!("{out} = and {ty} {cast_left}, {cast_right}")),
            "|" | "bitor" => self.line(format!("{out} = or {ty} {cast_left}, {cast_right}")),
            "^" | "bitxor" => self.line(format!("{out} = xor {ty} {cast_left}, {cast_right}")),
            "<<" | "bitshl" => self.line(format!("{out} = shl {ty} {cast_left}, {cast_right}")),
            ">>" | "bitshr" => self.line(format!("{out} = ashr {ty} {cast_left}, {cast_right}")),
            "**" => {
                self.line(format!("declare double @pow(double, double)"));
                self.line(format!("{out} = call double @pow(double {cast_left}, double {cast_right})"));
                let truncated = self.fresh();
                self.line(format!("{truncated} = fptosi double {out} to i64"));
                return Ok((truncated, "i64".to_string()));
            }
            // 比较：结果恒为 i1，再扩展成 i32 以便作条件使用
            "<" | "<=" | ">" | ">=" | "==" | "!=" => {
                let predicate = match (op.as_str(), ty.as_str()) {
                    ("<", "double") => "olt",
                    ("<=", "double") => "ole",
                    (">", "double") => "ogt",
                    (">=", "double") => "oge",
                    ("==", "double") => "oeq",
                    ("!=", "double") => "one",
                    ("<", _) => "slt",
                    ("<=", _) => "sle",
                    (">", _) => "sgt",
                    (">=", _) => "sge",
                    ("==", _) => "eq",
                    _ => "ne",
                };
                let kind = if ty == "double" { "fcmp" } else { "icmp" };
                let cmp = self.fresh();
                self.line(format!("{cmp} = {kind} {predicate} {ty} {cast_left}, {cast_right}"));
                let as_int = self.fresh();
                self.line(format!("{as_int} = zext i1 {cmp} to i32"));
                return Ok((as_int, "i32".to_string()));
            }
            other => return Err(format!("LLVM 后端不支持运算符 {other}")),
        }
        let _ = cast_right;
        Ok((out, ty))
    }

    /// 把条件值转成 i1。
    fn as_i1(&mut self, value: &str, ty: &str) -> String {
        if ty == "i1" {
            return value.to_string();
        }
        let out = self.fresh();
        if ty == "double" {
            let cmp = self.fresh();
            self.line(format!("{cmp} = fcmp one double {value}, 0.0"));
            self.line(format!("{out} = or i1 {cmp}, false"));
            return cmp;
        }
        let width = if ty == "i32" { "i32" } else { "i64" };
        self.line(format!("{out} = icmp ne {width} {value}, 0"));
        out
    }

    /// 把实参求值并提升到目标数值类型（i64 / double）。
    fn emit_numeric_arg(&mut self, expr: &Node, want: &str) -> Result<String, String> {
        let (value, ty) = self.emit_expr(expr)?;
        if ty == want {
            Ok(value)
        } else {
            self.widen(&value, &ty, want)
        }
    }

    fn widen(&mut self, value: &str, from: &str, to: &str) -> Result<String, String> {
        if from == to {
            return Ok(value.to_string());
        }
        // 记录 / 类值 ↔ 指针：形参按指针传，返回值按值传
        if to.ends_with('*') && from == to.trim_end_matches('*') {
            let slot = self.entry_alloca(to.trim_end_matches('*'));
            self.line(format!("store {from} {value}, {from}* {slot}"));
            return Ok(slot);
        }
        if from.ends_with('*') && to == from.trim_end_matches('*') {
            let out = self.fresh();
            self.line(format!("{out} = load {to}, {to}* {value}"));
            return Ok(out);
        }
        let out = self.fresh();
        match (from, to) {
            ("i64", "double") => self.line(format!("{out} = sitofp i64 {value} to double")),
            ("i32", "i64") => self.line(format!("{out} = sext i32 {value} to i64")),
            ("i32", "double") => self.line(format!("{out} = sitofp i32 {value} to double")),
            ("double", "i64") => self.line(format!("{out} = fptosi double {value} to i64")),
            _ => {
                return Err(format!("LLVM 后端无法把 {from} 提升到 {to}"));
            }
        }
        Ok(out)
    }

    /// 变量槽的**声明宽度**（指派与读回都以它为准）。
    ///
    /// 这是「槽 → 宽度」的唯一反查入口：`emit_decl` 按右值表达式类型建槽并登记
    /// 到对应集合，这里按同一批集合读回来。返回 `None` 表示这个槽不是标量
    /// （列表 / 记录 / 类实例 / 各种 Result 有各自的专门分支），调用方沿用原逻辑。
    fn scalar_slot_type(&self, name: &str) -> Option<&'static str> {
        if self.bool_vars.contains(name) {
            return Some("i32");
        }
        if self.float_vars.contains(name) {
            return Some("double");
        }
        if self.str_vars.contains(name) {
            return Some("i8*");
        }
        let structured = self.lists.contains(name)
            || self.str_lists.contains(name)
            || self.maps.contains(name)
            || self.entry_lists.contains(name)
            || self.vlists.contains_key(name)
            || self.record_lists.contains_key(name)
            || self.record_vars.contains_key(name)
            || self.class_vars.contains_key(name)
            || self.cells.contains(name)
            || self.datetime_vars.contains(name)
            || self.duration_vars.contains(name)
            || self.dt_result_vars.contains(name)
            || self.regex_vars.contains(name)
            || self.json_vars.contains(name)
            || self.regex_result_vars.contains(name)
            || self.json_result_vars.contains(name)
            || self.json_str_result_vars.contains(name)
            || self.json_error_vars.contains(name)
            || self.record_result_vars.contains_key(name)
            || self.plain_result_vars.contains(name);
        if structured {
            return None;
        }
        Some("i64")
    }

    /// 把值从 `from` 收窄 / 放宽到 `to`：指派时以**槽的声明宽度**为准，
    /// 而不是右值的类型（右值类型可能与槽不同，例如 `var c = 0` 之后 `c = 1 < 2`）。
    fn coerce_scalar(&mut self, value: &str, from: &str, to: &str) -> Result<String, String> {
        if from == to {
            return Ok(value.to_string());
        }
        let out = self.fresh();
        match (from, to) {
            ("i32", "i64") => self.line(format!("{out} = sext i32 {value} to i64")),
            ("i64", "i32") => self.line(format!("{out} = trunc i64 {value} to i32")),
            ("i32", "double") => self.line(format!("{out} = sitofp i32 {value} to double")),
            ("i64", "double") => self.line(format!("{out} = sitofp i64 {value} to double")),
            ("double", "i64") => self.line(format!("{out} = fptosi double {value} to i64")),
            ("double", "i32") => self.line(format!("{out} = fptosi double {value} to i32")),
            _ => return Err(format!("LLVM 后端无法把 {from} 存进 {to} 槽")),
        }
        Ok(out)
    }

    fn emit_assign(&mut self, node: &Node, op: &str) -> Result<(String, String), String> {
        let target = &node.children[0];
        // 索引赋值：xs[i] = v
        if target.kind == NodeKind::Index {
            // 下标写：与 C 后端同一口径（xs.items[i] = v，越界不检查）。
            // 值按元素类型转换：bool / int 一律 sext 到 i64，字符串列表要 i8*。
            let base = target
                .children
                .first()
                .ok_or_else(|| "下标赋值缺少目标".to_string())?;
            let base_ty = self.expr_type_of(base);
            let Some(base_name) = base.text.clone() else {
                return Err("LLVM 后端的下标赋值只支持列表变量".to_string());
            };
            let slot = self.slots.get(&base_name).cloned().ok_or_else(|| {
                format!("LLVM 后端的下标赋值只支持列表变量（{base_name} 不是当前作用域里的变量）")
            })?;
            let index = self.emit_index_expr(
                target
                    .children
                    .get(1)
                    .ok_or_else(|| "下标赋值缺少下标".to_string())?,
            )?;
            let element_ty = match base_ty.as_str() {
                "%hi_ilist" => "i64",
                "%hi_slist" => "i8*",
                other => {
                    return Err(format!(
                        "LLVM 后端的下标赋值只支持 List（{base_name} 的类型是 {other}）"
                    ))
                }
            };
            let element_ptr = self.list_element_ptr(&base_ty, &slot, &index, element_ty);
            let (value, ty) = self.emit_expr(&node.children[1])?;
            let value = if ty == element_ty {
                value
            } else {
                self.widen(&value, &ty, element_ty)?
            };
            if op != "=" {
                let old = self.fresh();
                self.line(format!(
                    "{old} = load {element_ty}, {element_ty}* {element_ptr}"
                ));
                let out = self.fresh();
                let instruction = match op.trim_end_matches('=') {
                    "+" => "add",
                    "-" => "sub",
                    "*" => "mul",
                    "/" => "sdiv",
                    "%" => "srem",
                    other => return Err(format!("LLVM 后端不支持复合赋值 {other}")),
                };
                self.line(format!(
                    "{out} = {instruction} {element_ty} {old}, {value}"
                ));
                self.line(format!(
                    "store {element_ty} {out}, {element_ty}* {element_ptr}"
                ));
                return Ok((out, element_ty.to_string()));
            }
            self.line(format!(
                "store {element_ty} {value}, {element_ty}* {element_ptr}"
            ));
            return Ok((value, element_ty.to_string()));
        }
        if target.kind != NodeKind::Name {
            return Err("LLVM 后端只支持给变量或列表元素赋值".to_string());
        }
        let name = target.text.clone().unwrap_or_default();
        let Some(slot) = self.slots.get(&name).cloned() else {
            return Err(format!("LLVM 后端未知变量 {name}"));
        };
        let slot_ty = self.scalar_slot_type(&name);
        let (raw_value, raw_ty) = self.emit_expr(&node.children[1])?;
        // 槽的宽度由**声明时的右值类型**决定，右值后来换了类型也不能改槽的大小：
        // `var c = 0` 之后 `c = 1 < 2` 必须先把 i32 收窄成 i64 再存，否则
        // 同一个槽写 4 字节、读 8 字节（-O0 下 print 会读成 4294967297）。
        let (value, slot_width) = match slot_ty {
            Some(slot_ty) if slot_ty != raw_ty => {
                let coerced = self.coerce_scalar(&raw_value, &raw_ty, slot_ty)?;
                (coerced, slot_ty.to_string())
            }
            _ => (raw_value, raw_ty.clone()),
        };
        let ty = slot_width;
        if op == "=" {
            // 赋值换了「布尔 / 整数」哪一边时，**值语义**要跟着换（槽的宽度不变）。
            // 宽度不能跟着换：槽是同一个变量，换槽等于换变量——分支没走到的路径、
            // 循环上一轮写过的路径都会读到旧槽，那是比原缺陷更糟的一种错误。
            // 所以宽度仍由声明决定（3754d41），这里只记「此刻装的是布尔还是整数」。
            // 打印 / 插值按这一层选 hi_print_bool / hi_print_int，否则
            // `var c = false; c = 5` 会印成 true（0034 §6.1 第五例的 LLVM 侧残留）。
            //
            // 复合赋值（`c += 1`）不改这层登记：与 C 后端的口径一致（那边也只在
            // 纯赋值的分支里重登记），而且 `Boolean += 1` 在解释器里本来就是编译期错误。
            if matches!(raw_ty.as_str(), "i32" | "i64") {
                self.value_kinds.insert(name.clone(), raw_ty == "i32");
            }
            self.line(format!("store {ty} {value}, {ty}* {slot}"));
            return Ok((value, ty));
        }
        // 复合赋值：读出旧值再运算
        let old = self.fresh();
        self.line(format!("{old} = load {ty}, {ty}* {slot}"));
        let out = self.fresh();
        let bin = &op[..op.len() - 1];
        let is_float = ty == "double";
        let instruction = match bin {
            "+" => if is_float { "fadd" } else { "add" },
            "-" => if is_float { "fsub" } else { "sub" },
            "*" => if is_float { "fmul" } else { "mul" },
            "/" => if is_float { "fdiv" } else { "sdiv" },
            "%" => if is_float { "frem" } else { "srem" },
            other => return Err(format!("LLVM 后端不支持复合赋值 {other}")),
        };
        self.line(format!("{out} = {instruction} {ty} {old}, {value}"));
        self.line(format!("store {ty} {out}, {ty}* {slot}"));
        Ok((out, ty))
    }

    /// 把一个值编译成 JSON 树（Json.of / Json.serialize 共用）。
    ///
    /// 只支持基础类型、Json 本身与 record；List / Map 的构建需要循环与
    /// 元素类型分派，原生后端暂不提供（见 json.md「原生后端边界」）。
    fn build_json_tree(&mut self, value: &str, ty: &str) -> Result<String, String> {
        self.used_native = true;
        match ty {
            "%hi_json*" => {
                let out = self.fresh();
                self.line(format!("{out} = call %hi_json* @hi_json_clone_value(%hi_json* {value})"));
                Ok(out)
            }
            "i8*" => {
                let out = self.fresh();
                self.line(format!("{out} = call %hi_json* @hi_json_new_str(i8* {value})"));
                Ok(out)
            }
            "i64" => {
                let out = self.fresh();
                self.line(format!("{out} = call %hi_json* @hi_json_new_int(i64 {value})"));
                Ok(out)
            }
            "double" => {
                let out = self.fresh();
                self.line(format!("{out} = call %hi_json* @hi_json_new_float(double {value})"));
                Ok(out)
            }
            "i32" => {
                let out = self.fresh();
                self.line(format!("{out} = call %hi_json* @hi_json_new_bool(i32 {value})"));
                Ok(out)
            }
            pointer if pointer.starts_with('%') && pointer.ends_with('*') => {
                let record = pointer[1..pointer.len() - 1].to_string();
                let Some(fields) = self.records.get(&record).cloned() else {
                    return Err(format!(
                        "LLVM 后端暂不支持把 {pointer} 转成 Json（见 docs/stdlib/core/json.md「边界」）"
                    ));
                };
                let object = self.fresh();
                self.line(format!(
                    "{object} = call %hi_json* @hi_json_new_object(i64 {})",
                    fields.len()
                ));
                for (index, (field, field_ty)) in fields.iter().enumerate() {
                    let field_ptr = self.fresh();
                    self.line(format!(
                        "{field_ptr} = getelementptr %{record}, %{record}* {value}, i32 0, i32 {index}"
                    ));
                    let field_value = self.fresh();
                    self.line(format!(
                        "{field_value} = load {field_ty}, {field_ty}* {field_ptr}"
                    ));
                    let child = self.build_json_tree(&field_value, field_ty)?;
                    let (key_name, key_len) = self.string_constant(field);
                    let key_ptr = self.fresh();
                    self.line(format!(
                        "{key_ptr} = getelementptr inbounds [{key_len} x i8], [{key_len} x i8]* {key_name}, i64 0, i64 0"
                    ));
                    self.line(format!(
                        "call void @hi_json_object_set(%hi_json* {object}, i64 {index}, i8* {key_ptr}, %hi_json* {child})"
                    ));
                }
                Ok(object)
            }
            other => Err(format!(
                "LLVM 后端暂不支持把 {other} 转成 Json（见 docs/stdlib/core/json.md「边界」）"
            )),
        }
    }

    /// 方法调用的接收者若是调用表达式，返回它以便先落到临时变量：
    /// 内建方法会多次展开接收者（take 要 len 与 items），重复求值等于把副作用跑两遍。
    fn receiver_to_hoist(node: &Node) -> Option<Node> {
        let callee = node.children.first()?;
        if callee.kind != NodeKind::Member {
            return None;
        }
        let receiver = callee.children.first()?;
        // Iter.repeat(v) 不是真正的值表达式（无限源），只由 take 的特例直接消费。
        if receiver_as_iter_repeat(Some(receiver)).is_some() {
            return None;
        }
        match receiver.kind {
            NodeKind::Name | NodeKind::Member | NodeKind::Literal | NodeKind::Index => None,
            _ => Some(receiver.clone()),
        }
    }

    /// 把调用点的接收者换成一个已经落地到临时槽的名字节点。
    fn replace_receiver(node: &Node, temp: &str) -> Node {
        let mut cloned = node.clone();
        let Some(callee) = cloned.children.first_mut() else {
            return cloned;
        };
        let Some(receiver) = callee.children.first_mut() else {
            return cloned;
        };
        receiver.kind = NodeKind::Name;
        receiver.text = Some(temp.to_string());
        receiver.children.clear();
        cloned
    }

    /// 把一个已求值的值落到新的本地槽，并按类型登记变量表。
    fn bind_value_slot(&mut self, name: &str, ty: &str, value: &str) -> String {
        let slot = self.entry_slot(&name, &ty);
        self.line(format!("store {ty} {value}, {ty}* {slot}"));
        self.slots.insert(name.to_string(), slot.clone());
        let own = name.to_string();
        match ty {
            "%hi_ilist" => {
                self.lists.insert(own);
            }
            "%hi_slist" => {
                self.str_lists.insert(own);
            }
            "%hi_map" => {
                self.maps.insert(own);
            }
            "%hi_entries" => {
                self.entry_lists.insert(own);
            }
            "%hi_rlist" => {
                // 元素记录类型由调用方另行登记（它要从接收者表达式推）
            }
            "i8*" => {
                self.str_vars.insert(own);
            }
            "double" => {
                self.float_vars.insert(own);
            }
            "i32" => {
                self.bool_vars.insert(own);
            }
            "%hi_datetime" => {
                self.datetime_vars.insert(own);
            }
            "%hi_duration" => {
                self.duration_vars.insert(own);
            }
            "%hi_dt_result" => {
                self.dt_result_vars.insert(own);
            }
            "%hi_cell*" => {
                self.cells.insert(own);
            }
            "%hi_regex*" => {
                self.regex_vars.insert(own);
            }
            "%hi_json*" => {
                self.json_vars.insert(own);
            }
            "%hi_regex_result" => {
                self.regex_result_vars.insert(own);
            }
            "%hi_json_result" => {
                self.json_result_vars.insert(own);
            }
            "%hi_json_str_result" => {
                self.json_str_result_vars.insert(own);
            }
            "%hi_json_error" => {
                self.json_error_vars.insert(own);
            }
            "%hi_result" => {
                self.plain_result_vars.insert(own);
            }
            other => {
                let bare = other.trim_start_matches('%').trim_end_matches('*');
                if self.records.contains_key(bare) {
                    self.record_vars.insert(own, bare.to_string());
                } else if let Some(class) = bare.strip_prefix("hi_cls_") {
                    self.class_vars.insert(own, class.to_string());
                }
            }
        }
        slot
    }

    fn emit_call(&mut self, node: &Node) -> Result<(String, String), String> {
        // 方法调用的接收者若是调用表达式，先落地到临时槽再分派。
        let rewritten;
        let node = match Self::receiver_to_hoist(node) {
            Some(receiver) => {
                let (value, ty) = self.emit_expr(&receiver)?;
                let temp = self.fresh().trim_start_matches('%').to_string();
                self.bind_value_slot(&temp, &ty, &value);
                if ty == "%hi_rlist" {
                    if let Some(record) = self.record_element_of_expr(&receiver) {
                        self.record_lists.insert(temp.clone(), record);
                    }
                } else if ty == "%hi_entries" {
                    if let Some(value_ty) = self.entry_value_llvm(&receiver) {
                        self.entry_values.insert(temp.clone(), value_ty);
                    }
                } else if ty == "%hi_map" {
                    if let Some(value_ty) = self.map_value_llvm_typed(&receiver) {
                        self.map_values.insert(temp.clone(), value_ty);
                    }
                }
                rewritten = Self::replace_receiver(node, &temp);
                &rewritten
            }
            None => node,
        };
        let callee = node
            .children
            .first()
            .ok_or_else(|| "调用缺少被调者".to_string())?;
        // 共享单元（Cell）：构造与方法分派。advance 的 .after/.before 是 DotName，
        // 必须在通用实参求值之前处理。
        if callee.kind == NodeKind::Name && callee.text.as_deref() == Some("Cell") {
            let value = match node
                .children
                .iter()
                .skip(1)
                .find(|c| c.kind == NodeKind::Param)
                .and_then(|p| p.children.first())
            {
                Some(expr) => {
                    let (rendered, ty) = self.emit_expr(expr)?;
                    if ty != "i64" {
                        self.widen(&rendered, &ty, "i64")?
                    } else {
                        rendered
                    }
                }
                None => "0".to_string(),
            };
            let out = self.fresh();
            self.line(format!("{out} = call %hi_cell* @hi_cell_new(i64 {value})"));
            return Ok((out, "%hi_cell*".to_string()));
        }
        if callee.kind == NodeKind::Member {
            if let Some(receiver) = callee.children.first() {
                if self.expr_type_of(receiver) == "%hi_cell*" {
                    let method = crate::overload::canonical_fn_name(
                        callee
                            .text
                            .clone()
                            .unwrap_or_default()
                            .trim_start_matches("?.")
                            .trim_start_matches('.'),
                    );
                    let (cell, _) = self.emit_expr(receiver)?;
                    let params: Vec<&Node> = node
                        .children
                        .iter()
                        .skip(1)
                        .filter(|c| c.kind == NodeKind::Param)
                        .collect();
                    return match method.as_str() {
                        "advance" => {
                            let mode = params
                                .first()
                                .and_then(|p| p.children.first())
                                .and_then(|e| e.text.clone())
                                .unwrap_or_default();
                            let mode = mode
                                .trim_start_matches('.')
                                .trim_start_matches('?')
                                .to_string();
                            let runtime = match mode.as_str() {
                                "after" => "hi_cell_after",
                                "before" => "hi_cell_before",
                                other => {
                                    return Err(format!(
                                        "LLVM 后端 advance 不认识 .{other}"
                                    ))
                                }
                            };
                            let step = match params.get(1).and_then(|p| p.children.first()) {
                                Some(expr) => {
                                    let (rendered, ty) = self.emit_expr(expr)?;
                                    if ty != "i64" {
                                        self.widen(&rendered, &ty, "i64")?
                                    } else {
                                        rendered
                                    }
                                }
                                None => "1".to_string(),
                            };
                            let out = self.fresh();
                            self.line(format!(
                                "{out} = call i64 @{runtime}(%hi_cell* {cell}, i64 {step})"
                            ));
                            Ok((out, "i64".to_string()))
                        }
                        "jump" => {
                            let target = match params.first().and_then(|p| p.children.first()) {
                                Some(expr) => {
                                    let (rendered, ty) = self.emit_expr(expr)?;
                                    if ty != "i64" {
                                        self.widen(&rendered, &ty, "i64")?
                                    } else {
                                        rendered
                                    }
                                }
                                None => "0".to_string(),
                            };
                            let out = self.fresh();
                            self.line(format!(
                                "{out} = call i64 @hi_cell_jump(%hi_cell* {cell}, i64 {target})"
                            ));
                            Ok((out, "i64".to_string()))
                        }
                        other => Err(format!("LLVM 后端不支持的 Cell 方法 {other}")),
                    };
                }
            }
        }
        // 标量实例方法：与 Math.* 静态形式共用运行时函数，语义不分叉。
        if callee.kind == NodeKind::Member {
            if let Some(receiver) = callee.children.first() {
                let method = crate::overload::canonical_fn_name(
                    callee
                        .text
                        .clone()
                        .unwrap_or_default()
                        .trim_start_matches("?.")
                        .trim_start_matches('.'),
                );
                let receiver_ty = self.expr_type_of(receiver);
                let receiver_base = receiver.text.clone().unwrap_or_default();
                let is_static_facade = receiver.kind == NodeKind::Name
                    && (crate::stdlib_members::members_of(&receiver_base).is_some()
                        || Self::is_static_facade_root(&receiver_base));
                let scalar_method = receiver_ty == "i64"
                    && matches!(
                        method.as_str(),
                        "abs" | "sign" | "gcd" | "lcm" | "pow" | "clamp" | "isEven" | "isOdd"
                    )
                    || receiver_ty == "double"
                        && matches!(
                            method.as_str(),
                            "abs" | "floor" | "ceil" | "round" | "trunc" | "sqrt"
                        );
                if !is_static_facade && scalar_method {
                    let params: Vec<&Node> = node
                        .children
                        .iter()
                        .skip(1)
                        .filter(|c| c.kind == NodeKind::Param)
                        .filter_map(|p| p.children.first())
                        .collect();
                    let line = self.token_line(node.start);
                    let (value, _) = self.emit_expr(receiver)?;
                    if receiver_ty == "i64" {
                        match method.as_str() {
                            "abs" => {
                                let out = self.fresh();
                                self.line(format!(
                                    "{out} = call i64 @hi_math_abs_int(i64 {value})"
                                ));
                                return Ok((out, "i64".to_string()));
                            }
                            "sign" => {
                                let out = self.fresh();
                                self.line(format!(
                                    "{out} = call i64 @hi_math_sign_int(i64 {value})"
                                ));
                                return Ok((out, "i64".to_string()));
                            }
                            "gcd" | "lcm" | "pow" | "clamp" => {
                                let second = match params.get(1) {
                                    Some(expr) => Some(self.emit_numeric_arg(expr, "i64")?),
                                    None => None,
                                };
                                let first = match params.first() {
                                    Some(expr) => self.emit_numeric_arg(expr, "i64")?,
                                    None => "0".to_string(),
                                };
                                let out = self.fresh();
                                match method.as_str() {
                                    "gcd" => self.line(format!(
                                        "{out} = call i64 @hi_math_gcd(i64 {value}, i64 {first})"
                                    )),
                                    "lcm" => self.line(format!(
                                        "{out} = call i64 @hi_math_lcm(i64 {value}, i64 {first}, i64 {line})"
                                    )),
                                    "pow" => self.line(format!(
                                        "{out} = call i64 @hi_math_pow_int(i64 {value}, i64 {first}, i64 {line})"
                                    )),
                                    _ => self.line(format!(
                                        "{out} = call i64 @hi_math_clamp_int(i64 {value}, i64 {first}, i64 {}, i64 {line})",
                                        second.unwrap_or_else(|| "0".to_string())
                                    )),
                                }
                                return Ok((out, "i64".to_string()));
                            }
                            "isEven" | "isOdd" => {
                                let rest = self.fresh();
                                self.line(format!("{rest} = srem i64 {value}, 2"));
                                let compare = if method == "isEven" {
                                    "icmp eq"
                                } else {
                                    "icmp ne"
                                };
                                let flag = self.fresh();
                                self.line(format!("{flag} = {compare} i64 {rest}, 0"));
                                let out = self.fresh();
                                self.line(format!("{out} = zext i1 {flag} to i32"));
                                return Ok((out, "i32".to_string()));
                            }
                            _ => {}
                        }
                    } else {
                        match method.as_str() {
                            "abs" => {
                                let out = self.fresh();
                                self.line(format!(
                                    "{out} = call double @hi_math_abs_float(double {value})"
                                ));
                                return Ok((out, "double".to_string()));
                            }
                            "floor" | "ceil" | "round" | "trunc" => {
                                let runtime = match method.as_str() {
                                    "floor" => "hi_math_floor_float",
                                    "ceil" => "hi_math_ceil_float",
                                    "round" => "hi_math_round_float",
                                    _ => "hi_math_trunc_float",
                                };
                                let out = self.fresh();
                                self.line(format!(
                                    "{out} = call i64 @{runtime}(double {value})"
                                ));
                                return Ok((out, "i64".to_string()));
                            }
                            "sqrt" => {
                                let (flag, _unused, error) = self.alloc_three();
                                let slot = self.entry_alloca("double");
                                self.line(format!("store double 0.0, double* {slot}"));
                                self.line(format!(
                                    "call void @hi_math_sqrt_ptr(double {value}, i32* {flag}, double* {slot}, i8** {error})"
                                ));
                                let complete = self.build_float_result(&flag, &slot, &error);
                                return Ok((complete, "%hi_fresult".to_string()));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        // DateTime / Duration 的实例方法（原生时间库）
        if callee.kind == NodeKind::Member {
            let method = crate::overload::canonical_fn_name(
                callee
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.'),
            );
            if let Some(receiver) = callee.children.first() {
                let receiver_ty = self.expr_type_of(receiver);
                if receiver_ty == "%hi_datetime" {
                    return self.emit_datetime_method(receiver, &method, node);
                }
                if receiver_ty == "%hi_duration" {
                    return self.emit_duration_method(receiver, &method, node);
                }
            }
        }
        // Map 的方法：keys / values / get / has / set / remove / entries / mapValues
        if callee.kind == NodeKind::Member {
            let method = Self::member_method_name(callee);
            if let Some(receiver) = callee.children.first() {
                if self.expr_type_of(receiver) == "%hi_map"
                    && matches!(
                        method.as_str(),
                        "keys" | "values" | "get" | "has" | "contains" | "isEmpty" | "entries"
                            | "set" | "remove" | "mapValues"
                    )
                {
                    let (map_value, _) = self.emit_expr(receiver)?;
                    let holder = self.entry_alloca("%hi_map");
                    self.line(format!("store %hi_map {map_value}, %hi_map* {holder}"));
                    let len_value = self.map_field(&holder, 0, "i64");
                    let keys = self.map_field(&holder, 1, "i8**");
                    let values = self.map_field(&holder, 2, "%hi_val*");
                    match method.as_str() {
                        "isEmpty" => {
                            let empty = self.fresh();
                            self.line(format!("{empty} = icmp eq i64 {len_value}, 0"));
                            return Ok((empty, "i32".to_string()));
                        }
                        "keys" => {
                            let copied = self.fresh();
                            self.line(format!(
                                "{copied} = call i8** @hi_map_keys_ptr(i64 {len_value}, i8** {keys})"
                            ));
                            let with_len = self.fresh();
                            self.line(format!(
                                "{with_len} = insertvalue %hi_slist undef, i64 {len_value}, 0"
                            ));
                            let complete = self.fresh();
                            self.line(format!(
                                "{complete} = insertvalue %hi_slist {with_len}, i8** {copied}, 1"
                            ));
                            return Ok((complete, "%hi_slist".to_string()));
                        }
                        "entries" => {
                            let with_len = self.fresh();
                            self.line(format!(
                                "{with_len} = insertvalue %hi_entries undef, i64 {len_value}, 0"
                            ));
                            let with_keys = self.fresh();
                            self.line(format!(
                                "{with_keys} = insertvalue %hi_entries {with_len}, i8** {keys}, 1"
                            ));
                            let complete = self.fresh();
                            self.line(format!(
                                "{complete} = insertvalue %hi_entries {with_keys}, %hi_val* {values}, 2"
                            ));
                            return Ok((complete, "%hi_entries".to_string()));
                        }
                        "has" | "contains" => {
                            let key = self.first_arg(node)?.0;
                            let found = self.fresh();
                            self.line(format!(
                                "{found} = call i64 @hi_map_has(i64 {len_value}, i8** {keys}, i8* {key})"
                            ));
                            let verdict = self.fresh();
                            self.line(format!("{verdict} = icmp ne i64 {found}, 0"));
                            let wide = self.fresh();
                            self.line(format!("{wide} = zext i1 {verdict} to i32"));
                            return Ok((wide, "i32".to_string()));
                        }
                        "values" => {
                            let value_ty = self.require_map_value(
                                self.map_value_llvm(receiver).as_deref(),
                                "values",
                            )?;
                            return self.emit_map_values(&value_ty, &len_value, &values);
                        }
                        "set" => {
                            let value_ty = self.require_map_value(
                                self.map_value_llvm(receiver).as_deref(),
                                "set",
                            )?;
                            let key = self.first_arg(node)?.0;
                            let (raw, _) = self.second_arg(node)?;
                            let boxed = self.box_value_ptr(&value_ty, &raw)?;
                            let out_len = self.entry_alloca("i64");
                            self.line(format!("store i64 0, i64* {out_len}"));
                            let out_keys = self.entry_alloca("i8**");
                            self.line(format!("store i8** null, i8*** {out_keys}"));
                            let out_values = self.entry_alloca("%hi_val*");
                            self.line(format!("store %hi_val* null, %hi_val** {out_values}"));
                            self.line(format!(
                                "call void @hi_map_set_ptr(i64 {len_value}, i8** {keys}, %hi_val* {values}, i8* {key}, %hi_val* {boxed}, i64* {out_len}, i8*** {out_keys}, %hi_val** {out_values})"
                            ));
                            return self.build_map(&out_len, &out_keys, &out_values);
                        }
                        "remove" => {
                            let key = self.first_arg(node)?.0;
                            let out_len = self.entry_alloca("i64");
                            self.line(format!("store i64 0, i64* {out_len}"));
                            let out_keys = self.entry_alloca("i8**");
                            self.line(format!("store i8** null, i8*** {out_keys}"));
                            let out_values = self.entry_alloca("%hi_val*");
                            self.line(format!("store %hi_val* null, %hi_val** {out_values}"));
                            self.line(format!(
                                "call void @hi_map_remove_ptr(i64 {len_value}, i8** {keys}, %hi_val* {values}, i8* {key}, i64* {out_len}, i8*** {out_keys}, %hi_val** {out_values})"
                            ));
                            return self.build_map(&out_len, &out_keys, &out_values);
                        }
                        "mapValues" => {
                            let value_ty = self.require_map_value(
                                self.map_value_llvm(receiver).as_deref(),
                                "mapValues",
                            )?;
                            let lambda = node
                                .children
                                .iter()
                                .skip(1)
                                .filter(|c| c.kind == NodeKind::Param)
                                .filter_map(|p| p.children.first())
                                .next()
                                .ok_or_else(|| "mapValues 需要一个函数实参".to_string())?;
                            let bridge = self.emit_map_values_bridge(lambda, &value_ty)?;
                            let out_values = self.fresh();
                            self.line(format!(
                                "{out_values} = call %hi_val* @hi_map_map_values(i64 {len_value}, %hi_val* {values}, void (%hi_val*, %hi_val*)* @{bridge})"
                            ));
                            let with_len = self.fresh();
                            self.line(format!(
                                "{with_len} = insertvalue %hi_map undef, i64 {len_value}, 0"
                            ));
                            let with_keys = self.fresh();
                            self.line(format!(
                                "{with_keys} = insertvalue %hi_map {with_len}, i8** {keys}, 1"
                            ));
                            let complete = self.fresh();
                            self.line(format!(
                                "{complete} = insertvalue %hi_map {with_keys}, %hi_val* {out_values}, 2"
                            ));
                            return Ok((complete, "%hi_map".to_string()));
                        }
                        _ => {}
                    }
                    // get：缺失时由 ?? 兜底，这里按缺失给出 V 的零值
                    let value_ty = self.require_map_value(
                        self.map_value_llvm(receiver).as_deref(),
                        "get",
                    )?;
                    let key = self.first_arg(node)?.0;
                    let slot = self.entry_alloca("%hi_val");
                    self.line(format!("store %hi_val zeroinitializer, %hi_val* {slot}"));
                    self.line(format!(
                        "call i64 @hi_map_try_get_ptr(i64 {len_value}, i8** {keys}, %hi_val* {values}, i8* {key}, %hi_val* {slot})"
                    ));
                    return self.load_slot(&value_ty, &slot);
                }
            }
        }
        // 字符串方法 to(.upper / .lower)：接收者可以是任意字符串表达式
        if callee.kind == NodeKind::Member {
            let method = crate::overload::canonical_fn_name(
                callee
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.'),
            );
            if method == "to" {
                let Some(receiver_node) = callee.children.first() else {
                    return Err("to 缺少接收者".to_string());
                };
                let (value, ty) = self.emit_expr(receiver_node)?;
                let is_list = ty == "%hi_ilist";
                if ty != "i8*" && !is_list {
                    return Err("to 需要字符串或列表接收者".to_string());
                }
                let label = node
                    .children
                    .iter()
                    .skip(1)
                    .filter(|c| c.kind == NodeKind::Param)
                    .filter_map(|p| p.children.first())
                    .filter_map(|e| e.text.clone())
                    .next()
                    .unwrap_or_default();
                let label = label.trim_start_matches('.').trim_start_matches('?').to_string();
                let fname = match label.as_str() {
                    // .to(.list)：迭代管道的结果本来就是列表，恒等
                    "list" => return Ok((value, ty)),
                    "upper" => "hi_str_upper",
                    "lower" => "hi_str_lower",
                    other => return Err(format!("LLVM 后端不支持的 to(.{other})")),
                };
                let out = self.fresh();
                self.line(format!("{out} = call i8* @{fname}(i8* {value})"));
                return Ok((out, "i8*".to_string()));
            }
        }
        // 字符串列表方法与 split（见 0023）
        if callee.kind == NodeKind::Member {
            let method = crate::overload::canonical_fn_name(
                callee
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.'),
            );
            let receiver_ty = callee
                .children
                .first()
                .map(|r| self.expr_type_of(r))
                .unwrap_or_else(|| "i64".to_string());
            // 错误载荷取值：Err(e) 绑定的 e 是 i8*（文本），message() 取回自身。
            if receiver_ty == "i8*" && method == "message" {
                let (text, _) = self.emit_expr(
                    callee
                        .children
                        .first()
                        .ok_or_else(|| "message 缺少接收者".to_string())?,
                )?;
                return Ok((text, "i8*".to_string()));
            }
            if receiver_ty == "i8*" && method == "split" {
                let (text, _) = self.emit_expr(
                    callee.children.first().unwrap(),
                )?;
                let sep = node
                    .children
                    .iter()
                    .skip(1)
                    .filter(|c| c.kind == NodeKind::Param)
                    .filter_map(|p| p.children.first())
                    .next()
                    .ok_or_else(|| "split 需要分隔符".to_string())?;
                let (sep_value, _) = self.emit_expr(sep)?;
                let out_len = self.entry_alloca("i64");
                let items = self.fresh();
                self.line(format!(
                    "{items} = call i8** @hi_str_split_ptr(i64 0, i8* {text}, i8* {sep_value}, i64* {out_len})"
                ));
                let real_len = self.fresh();
                self.line(format!("{real_len} = load i64, i64* {out_len}"));
                let with_len = self.fresh();
                self.line(format!("{with_len} = insertvalue %hi_slist undef, i64 {real_len}, 0"));
                let complete = self.fresh();
                self.line(format!(
                    "{complete} = insertvalue %hi_slist {with_len}, i8** {items}, 1"
                ));
                return Ok((complete, "%hi_slist".to_string()));
            }
            if receiver_ty == "%hi_ilist"
                && matches!(method.as_str(), "sorted" | "join" | "sum" | "iter" | "take" | "drop")
            {
                // Iter.repeat(v).take(n)：无限源唯一的用法
                if method == "take" {
                    if let Some(inner) = receiver_as_iter_repeat(callee.children.first()) {
                        let (value_code, value_ty) = self.emit_expr(&inner)?;
                        let value_code = if value_ty != "i64" {
                            self.widen(&value_code, &value_ty, "i64")?
                        } else {
                            value_code
                        };
                        let count = match node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                            .filter_map(|p| p.children.first())
                            .next()
                        {
                            Some(expr) => {
                                let (v, t) = self.emit_expr(expr)?;
                                if t != "i64" {
                                    self.widen(&v, &t, "i64")?
                                } else {
                                    v
                                }
                            }
                            None => "0".to_string(),
                        };
                        let out_len = self.entry_alloca("i64");
                        let copied = self.fresh();
                        self.line(format!(
                            "{copied} = call i64* @hi_list_repeat_ptr(i64 {value_code}, i64 {count}, i64* {out_len})"
                        ));
                        let real_len = self.fresh();
                        self.line(format!("{real_len} = load i64, i64* {out_len}"));
                        let with_len = self.fresh();
                        self.line(format!(
                            "{with_len} = insertvalue %hi_ilist undef, i64 {real_len}, 0"
                        ));
                        let complete = self.fresh();
                        self.line(format!(
                            "{complete} = insertvalue %hi_ilist {with_len}, i64* {copied}, 1"
                        ));
                        return Ok((complete, "%hi_ilist".to_string()));
                    }
                }
                let receiver_node = callee
                    .children
                    .first()
                    .ok_or_else(|| "列表方法缺少接收者".to_string())?;
                let slot = match receiver_node.text.clone().filter(|_| {
                    receiver_node.kind == NodeKind::Name
                        && self
                            .slots
                            .contains_key(&receiver_node.text.clone().unwrap_or_default())
                }) {
                    Some(base) => self.slots.get(&base).cloned().unwrap(),
                    None => {
                        let (value, value_ty) = self.emit_expr(receiver_node)?;
                        if value_ty != "%hi_ilist" {
                            return Err("列表方法需要 hi_ilist 接收者".to_string());
                        }
                        let temp = self.entry_alloca("%hi_ilist");
                        self.line(format!("store %hi_ilist {value}, %hi_ilist* {temp}"));
                        temp
                    }
                };
                let len_ptr = self.fresh();
                self.line(format!(
                    "{len_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 0"
                ));
                let len_value = self.fresh();
                self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
                let items_ptr = self.fresh();
                self.line(format!(
                    "{items_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 1"
                ));
                let items = self.fresh();
                self.line(format!("{items} = load i64*, i64** {items_ptr}"));
                match method.as_str() {
                    "iter" | "take" | "drop" => {
                        if method == "iter" {
                            // .iter() 恒等：把值重新包成 %hi_ilist
                            let with_len = self.fresh();
                            self.line(format!(
                                "{with_len} = insertvalue %hi_ilist undef, i64 {len_value}, 0"
                            ));
                            let complete = self.fresh();
                            self.line(format!(
                                "{complete} = insertvalue %hi_ilist {with_len}, i64* {items}, 1"
                            ));
                            return Ok((complete, "%hi_ilist".to_string()));
                        }
                        let count = match node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                            .filter_map(|p| p.children.first())
                            .next()
                        {
                            Some(expr) => {
                                let (v, t) = self.emit_expr(expr)?;
                                if t != "i64" {
                                    self.widen(&v, &t, "i64")?
                                } else {
                                    v
                                }
                            }
                            None => "0".to_string(),
                        };
                        let out_len = self.entry_alloca("i64");
                        let runtime = if method == "take" {
                            "hi_list_take_ptr"
                        } else {
                            "hi_list_drop_ptr"
                        };
                        let copied = self.fresh();
                        self.line(format!(
                            "{copied} = call i64* @{runtime}(i64 {len_value}, i64* {items}, i64 {count}, i64* {out_len})"
                        ));
                        let real_len = self.fresh();
                        self.line(format!("{real_len} = load i64, i64* {out_len}"));
                        let with_len = self.fresh();
                        self.line(format!(
                            "{with_len} = insertvalue %hi_ilist undef, i64 {real_len}, 0"
                        ));
                        let complete = self.fresh();
                        self.line(format!(
                            "{complete} = insertvalue %hi_ilist {with_len}, i64* {copied}, 1"
                        ));
                        return Ok((complete, "%hi_ilist".to_string()));
                    }
                    "sum" => {
                        let out = self.fresh();
                        self.line(format!(
                            "{out} = call i64 @hi_list_sum(i64 {len_value}, i64* {items})"
                        ));
                        return Ok((out, "i64".to_string()));
                    }
                    "join" => {
                        let sep = node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                            .filter_map(|p| p.children.first())
                            .next();
                        let sep_value = match sep {
                            Some(expr) => self.emit_expr(expr)?.0,
                            None => {
                                let (name, len) = self.string_constant(", ");
                                let ptr = self.fresh();
                                self.line(format!(
                                    "{ptr} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"
                                ));
                                ptr
                            }
                        };
                        let out = self.fresh();
                        self.line(format!(
                            "{out} = call i8* @hi_list_join(i64 {len_value}, i64* {items}, i8* {sep_value})"
                        ));
                        return Ok((out, "i8*".to_string()));
                    }
                    _ => {
                        let copied = self.fresh();
                        self.line(format!(
                            "{copied} = call i64* @hi_list_sorted(i64 {len_value}, i64* {items})"
                        ));
                        let with_len = self.fresh();
                        self.line(format!(
                            "{with_len} = insertvalue %hi_ilist undef, i64 {len_value}, 0"
                        ));
                        let complete = self.fresh();
                        self.line(format!(
                            "{complete} = insertvalue %hi_ilist {with_len}, i64* {copied}, 1"
                        ));
                        return Ok((complete, "%hi_ilist".to_string()));
                    }
                }
            }
            if receiver_ty == "%hi_slist" && matches!(method.as_str(), "sorted" | "join" | "clone")
            {
                // 接收者可能是表达式（链式调用）：不是变量就先落栈
                let Some(receiver_node) = callee.children.first() else {
                    return Err("字符串列表方法缺少接收者".to_string());
                };
                let slot = match receiver_node.text.clone().filter(|_| {
                    receiver_node.kind == NodeKind::Name
                        && self.slots.contains_key(&receiver_node.text.clone().unwrap_or_default())
                }) {
                    Some(base) => self.slots.get(&base).cloned().unwrap(),
                    None => {
                        let (value, value_ty) = self.emit_expr(receiver_node)?;
                        if value_ty != "%hi_slist" {
                            return Err("字符串列表方法需要 hi_slist 接收者".to_string());
                        }
                        let temp = self.entry_alloca("%hi_slist");
                        self.line(format!("store %hi_slist {value}, %hi_slist* {temp}"));
                        temp
                    }
                };
                let len_ptr = self.fresh();
                self.line(format!(
                    "{len_ptr} = getelementptr %hi_slist, %hi_slist* {slot}, i32 0, i32 0"
                ));
                let len_value = self.fresh();
                self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
                let items_ptr = self.fresh();
                self.line(format!(
                    "{items_ptr} = getelementptr %hi_slist, %hi_slist* {slot}, i32 0, i32 1"
                ));
                let items = self.fresh();
                self.line(format!("{items} = load i8**, i8*** {items_ptr}"));
                match method.as_str() {
                    "join" => {
                        let sep = node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                            .filter_map(|p| p.children.first())
                            .next();
                        let sep_value = match sep {
                            Some(expr) => self.emit_expr(expr)?.0,
                            None => {
                                let (name, len) = self.string_constant(", ");
                                let ptr = self.fresh();
                                self.line(format!(
                                    "{ptr} = getelementptr inbounds [{len} x i8], [{len} x i8]* {name}, i64 0, i64 0"
                                ));
                                ptr
                            }
                        };
                        let out = self.fresh();
                        self.line(format!(
                            "{out} = call i8* @hi_slist_join(i64 {len_value}, i8** {items}, i8* {sep_value})"
                        ));
                        return Ok((out, "i8*".to_string()));
                    }
                    "sorted" => {
                        let copied = self.fresh();
                        self.line(format!(
                            "{copied} = call i8** @hi_slist_sorted(i64 {len_value}, i8** {items})"
                        ));
                        let with_len = self.fresh();
                        self.line(format!(
                            "{with_len} = insertvalue %hi_slist undef, i64 {len_value}, 0"
                        ));
                        let complete = self.fresh();
                        self.line(format!(
                            "{complete} = insertvalue %hi_slist {with_len}, i8** {copied}, 1"
                        ));
                        return Ok((complete, "%hi_slist".to_string()));
                    }
                    _ => {
                        let copied = self.fresh();
                        self.line(format!(
                            "{copied} = call i8** @hi_slist_clone(i64 {len_value}, i8** {items})"
                        ));
                        let with_len = self.fresh();
                        self.line(format!(
                            "{with_len} = insertvalue %hi_slist undef, i64 {len_value}, 0"
                        ));
                        let complete = self.fresh();
                        self.line(format!(
                            "{complete} = insertvalue %hi_slist {with_len}, i8** {copied}, 1"
                        ));
                        return Ok((complete, "%hi_slist".to_string()));
                    }
                }
            }
        }
        // Json 实例方法：at / length / isEmpty；JsonError 的 message()
        if callee.kind == NodeKind::Member {
            let method = crate::overload::canonical_fn_name(
                callee
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.'),
            );
            if let Some(receiver) = callee.children.first() {
                let receiver_ty = self.expr_type_of(receiver);
                if receiver_ty == "%hi_json*" {
                    let (handle, _) = self.emit_expr(receiver)?;
                    self.used_native = true;
                    return match method.as_str() {
                        "at" => {
                            let params: Vec<&Node> = node
                                .children
                                .iter()
                                .skip(1)
                                .filter(|c| c.kind == NodeKind::Param)
                                .collect();
                            let Some(path_node) = params.first().and_then(|p| p.children.first())
                            else {
                                return Err("Json.at 需要字符串路径".into());
                            };
                            let (path, path_ty) = self.emit_expr(path_node)?;
                            if path_ty != "i8*" {
                                return Err("Json.at 需要字符串路径".into());
                            }
                            let out = self.fresh();
                            self.line(format!(
                                "{out} = call %hi_json* @hi_json_at_text(%hi_json* {handle}, i8* {path})"
                            ));
                            Ok((out, "%hi_json*".to_string()))
                        }
                        "length" => {
                            let out = self.fresh();
                            self.line(format!(
                                "{out} = call i64 @hi_json_length_value(%hi_json* {handle})"
                            ));
                            Ok((out, "i64".to_string()))
                        }
                        "isEmpty" => {
                            let length = self.fresh();
                            self.line(format!(
                                "{length} = call i64 @hi_json_length_value(%hi_json* {handle})"
                            ));
                            let out = self.fresh();
                            self.line(format!("{out} = icmp eq i64 {length}, 0"));
                            Ok((out, "i32".to_string()))
                        }
                        other => Err(format!("LLVM 后端不支持的 Json 方法 {other}")),
                    };
                }
                if receiver_ty == "%hi_json_error" && method == "message" {
                    let (error, _) = self.emit_expr(receiver)?;
                    let slot = self.entry_alloca("%hi_json_error");
                    self.line(format!("store %hi_json_error {error}, %hi_json_error* {slot}"));
                    let pointer = self.fresh();
                    self.line(format!(
                        "{pointer} = getelementptr %hi_json_error, %hi_json_error* {slot}, i32 0, i32 0"
                    ));
                    let out = self.fresh();
                    self.line(format!("{out} = load i8*, i8** {pointer}"));
                    return Ok((out, "i8*".to_string()));
                }
            }
        }
        // 正则方法：isMatch / findAll / replace（句柄来自 Regex.compile）
        if callee.kind == NodeKind::Member {
            let method = crate::overload::canonical_fn_name(
                callee
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.'),
            );
            if matches!(method.as_str(), "isMatch" | "findAll" | "replace") {
                if let Some(receiver) = callee.children.first() {
                    if self.expr_type_of(receiver) == "%hi_regex*" {
                        let (handle, _) = self.emit_expr(receiver)?;
                        let params: Vec<&Node> = node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                            .collect();
                        let Some(text_node) = params.first().and_then(|p| p.children.first())
                        else {
                            return Err(format!("正则方法 {method} 需要字符串实参"));
                        };
                        let (text, text_ty) = self.emit_expr(text_node)?;
                        if text_ty != "i8*" {
                            return Err(format!("正则方法 {method} 需要字符串实参"));
                        }
                        self.used_native = true;
                        return match method.as_str() {
                            "isMatch" => {
                                let out = self.fresh();
                                self.line(format!(
                                    "{out} = call i32 @hi_regex_is_match_text(%hi_regex* {handle}, i8* {text})"
                                ));
                                Ok((out, "i32".to_string()))
                            }
                            "findAll" => {
                                let len_ptr = self.entry_alloca("i64");
                                self.line(format!("store i64 0, i64* {len_ptr}"));
                                let items_ptr = self.entry_alloca("i8**");
                                self.line(format!("store i8** null, i8*** {items_ptr}"));
                                self.line(format!(
                                    "call void @hi_regex_find_all_ptr(%hi_regex* {handle}, i8* {text}, i64* {len_ptr}, i8*** {items_ptr})"
                                ));
                                let len = self.fresh();
                                self.line(format!("{len} = load i64, i64* {len_ptr}"));
                                let items = self.fresh();
                                self.line(format!("{items} = load i8**, i8*** {items_ptr}"));
                                let part = self.fresh();
                                self.line(format!(
                                    "{part} = insertvalue %hi_slist zeroinitializer, i64 {len}, 0"
                                ));
                                let complete = self.fresh();
                                self.line(format!(
                                    "{complete} = insertvalue %hi_slist {part}, i8** {items}, 1"
                                ));
                                Ok((complete, "%hi_slist".to_string()))
                            }
                            "replace" => {
                                let Some(with_node) = params.get(1).and_then(|p| p.children.first())
                                else {
                                    return Err("replace 需要替换文本".into());
                                };
                                let (with, with_ty) = self.emit_expr(with_node)?;
                                if with_ty != "i8*" {
                                    return Err("replace 需要替换文本".into());
                                }
                                let out = self.fresh();
                                self.line(format!(
                                    "{out} = call i8* @hi_regex_replace_text(%hi_regex* {handle}, i8* {text}, i8* {with})"
                                ));
                                Ok((out, "i8*".to_string()))
                            }
                            _ => unreachable!(),
                        };
                    }
                }
            }
        }
        // 列表高阶方法：map / filter / fold（lambda 是函数指针，见 0023）
        if callee.kind == NodeKind::Member {
            let method = crate::overload::canonical_fn_name(
                callee
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.'),
            );
            if matches!(method.as_str(), "map" | "filter" | "fold") {
                if let Some(receiver) = callee.children.first() {
                    {
                        // 接收者可以是变量，也可以是前一步的结果（链式）
                        let slot = match receiver.text.clone().filter(|_| {
                            receiver.kind == NodeKind::Name
                                && self
                                    .slots
                                    .contains_key(&receiver.text.clone().unwrap_or_default())
                        }) {
                            Some(base) => Some(self.slots.get(&base).cloned().unwrap()),
                            None => match self.emit_expr(receiver) {
                                Ok((value, ty)) if ty == "%hi_ilist" => {
                                    let temp = self.entry_alloca("%hi_ilist");
                                    self.line(format!(
                                        "store %hi_ilist {value}, %hi_ilist* {temp}"
                                    ));
                                    Some(temp)
                                }
                                _ => None,
                            },
                        };
                        if let Some(slot) = slot {
                            {
                                let len_ptr = self.fresh();
                                self.line(format!(
                                    "{len_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 0"
                                ));
                                let len_value = self.fresh();
                                self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
                                let items_ptr = self.fresh();
                                self.line(format!(
                                    "{items_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 1"
                                ));
                                let items = self.fresh();
                                self.line(format!("{items} = load i64*, i64** {items_ptr}"));
                                let params: Vec<&Node> = node
                                    .children
                                    .iter()
                                    .skip(1)
                                    .filter(|c| c.kind == NodeKind::Param)
                                    .collect();
                                if method == "fold" {
                                    let init = match params.first().and_then(|p| p.children.first()) {
                                        Some(expr) => {
                                            let (v, t) = self.emit_expr(expr)?;
                                            if t != "i64" {
                                                self.widen(&v, &t, "i64")?
                                            } else {
                                                v
                                            }
                                        }
                                        None => "0".to_string(),
                                    };
                                    let lambda = params
                                        .get(1)
                                        .and_then(|p| p.children.first())
                                        .filter(|n| n.kind == NodeKind::Lambda)
                                        .ok_or_else(|| {
                                            "LLVM 后端的 fold 只支持 lambda 实参（见 0023）"
                                                .to_string()
                                        })?;
                                    let fn_name = self.emit_lambda(lambda)?;
                                    let out = self.fresh();
                                    self.line(format!(
                                        "{out} = call i64 @hi_list_fold_fields(i64 {len_value}, i64* {items}, i64 {init}, i64 (i64, i64)* @{fn_name})"
                                    ));
                                    return Ok((out, "i64".to_string()));
                                }
                                let lambda = params
                                    .first()
                                    .and_then(|p| p.children.first())
                                    .filter(|n| n.kind == NodeKind::Lambda)
                                    .ok_or_else(|| {
                                        format!(
                                            "LLVM 后端的 {method} 只支持 lambda 实参（见 0023）"
                                        )
                                    })?;
                                let fn_name = self.emit_lambda(lambda)?;
                                let runtime = if method == "map" {
                                    "hi_list_map"
                                } else {
                                    "hi_list_filter"
                                };
                                // 长度出参：filter 的结果可能比源短
                                let out_len_ptr = self.entry_alloca("i64");
                                let copied = self.fresh();
                                self.line(format!(
                                    "{copied} = call i64* @{runtime}(i64 {len_value}, i64* {items}, i64 (i64)* @{fn_name}, i64* {out_len_ptr})"
                                ));
                                let real_len = self.fresh();
                                self.line(format!("{real_len} = load i64, i64* {out_len_ptr}"));
                                let with_len = self.fresh();
                                self.line(format!(
                                    "{with_len} = insertvalue %hi_ilist undef, i64 {real_len}, 0"
                                ));
                                let complete = self.fresh();
                                self.line(format!(
                                    "{complete} = insertvalue %hi_ilist {with_len}, i64* {copied}, 1"
                                ));
                                return Ok((complete, "%hi_ilist".to_string()));
                            }
                        }
                    }
                }
            }
        }
        // 列表方法 clone：hi_list_clone_fields(len, items)
        if callee.kind == NodeKind::Member {
            let method = crate::overload::canonical_fn_name(
                callee
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.'),
            );
            if method == "clone" {
                if let Some(receiver) = callee.children.first() {
                    if let Some(base) = receiver.text.clone() {
                        if self.lists.contains(&base) {
                            if let Some(slot) = self.slots.get(&base).cloned() {
                                let len_ptr = self.fresh();
                                self.line(format!(
                                    "{len_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 0"
                                ));
                                let len_value = self.fresh();
                                self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
                                let items_ptr = self.fresh();
                                self.line(format!(
                                    "{items_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 1"
                                ));
                                let items = self.fresh();
                                self.line(format!("{items} = load i64*, i64** {items_ptr}"));
                                let copied = self.fresh();
                                self.line(format!(
                                    "{copied} = call i64* @hi_list_clone(i64 {len_value}, i64* {items})"
                                ));
                                let with_len = self.fresh();
                                self.line(format!(
                                    "{with_len} = insertvalue %hi_ilist undef, i64 {len_value}, 0"
                                ));
                                let complete = self.fresh();
                                self.line(format!(
                                    "{complete} = insertvalue %hi_ilist {with_len}, i64* {copied}, 1"
                                ));
                                return Ok((complete, "%hi_ilist".to_string()));
                            }
                        }
                    }
                }
            }
        }
        // 方法调用：c.area() → @hi_cls_Circle_area(c)
        if callee.kind == NodeKind::Member {
            let method = crate::overload::canonical_fn_name(
                callee
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.'),
            );
            let Some(receiver) = callee.children.first() else {
                return Err("成员调用缺少接收者".to_string());
            };
            let base = receiver.text.clone().unwrap_or_default();
            // record 上的 extend 方法
            if let Some(record) = self.record_vars.get(&base).cloned() {
                if let Some(methods) = self.extend_methods.get(&record) {
                    if methods
                        .iter()
                        .any(|(m, _)| crate::overload::same_fn_name(m, &method))
                    {
                        let declared = self.declared_extend_name(&record, &method);
                        let slot = self
                            .slots
                            .get(&base)
                            .cloned()
                            .ok_or_else(|| format!("LLVM 后端未知变量 {base}"))?;
                        let ret = self
                            .method_returns
                            .get(&(record.clone(), method.clone()))
                            .cloned()
                            .unwrap_or_else(|| "i64".to_string());
                        let expected = self
                            .method_params
                            .get(&(record.clone(), method.clone()))
                            .cloned()
                            .unwrap_or_default();
                        let mut rendered = vec![format!("%{record}* {slot}")];
                        let mut index = 0;
                        for param in node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                        {
                            if let Some(value_node) = param.children.first() {
                                let (value, ty) = self.emit_expr(value_node)?;
                                let target =
                                    expected.get(index).cloned().unwrap_or_else(|| ty.clone());
                                let converted = if target != ty {
                                    self.widen(&value, &ty, &target)?
                                } else {
                                    value
                                };
                                rendered.push(format!("{target} {converted}"));
                            }
                            index += 1;
                        }
                        if ret == "void" {
                            self.line(format!(
                                "call void @hi_ext_{record}_{declared}({})",
                                rendered.join(", ")
                            ));
                            return Ok(("0".to_string(), "void".to_string()));
                        }
                        let out = self.fresh();
                        self.line(format!(
                            "{out} = call {ret} @hi_ext_{record}_{declared}({})",
                            rendered.join(", ")
                        ));
                        return Ok((out, ret));
                    }
                }
            }
            let qualified = format!("{base}.{method}");
            // net 的 API 只在解释器实现（0030 D8 的 C 级）：显式报错并指向 0030
            if crate::net::is_native_unsupported_api(&qualified)
                && !self.class_vars.contains_key(&base)
            {
                return Err(crate::net::native_unsupported("LLVM 后端", &qualified));
            }
            // Logger / LogSink 只在解释器实现：在实参与接收者求值之前给出边界说明，
            // 否则会落到「无法确定 Log 的类」那种含糊文案（见 log.md「原生后端边界」）。
            if matches!(qualified.as_str(), "Log.bind" | "Log.attach") {
                return Err(crate::cbackend::unsupported_log_api(
                    "LLVM 后端",
                    qualified.trim_start_matches("Log."),
                ));
            }
            if let Some(rendered) = self.emit_static_call(&qualified, node)? {
                return Ok(rendered);
            }
            let Some(class) = self.class_vars.get(&base).cloned() else {
                return Err(format!("LLVM 后端无法确定 {base} 的类"));
            };
            let record = format!("hi_cls_{class}");
            let slot = self
                .slots
                .get(&base)
                .cloned()
                .ok_or_else(|| format!("LLVM 后端未知变量 {base}"))?;
            let ret = self
                .method_returns
                .get(&(class.clone(), method.clone()))
                .cloned()
                .unwrap_or_else(|| "i64".to_string());
            let expected = self
                .method_params
                .get(&(class.clone(), method.clone()))
                .cloned()
                .unwrap_or_default();
            let declared = self.declared_method_name(&class, &method);
            let mut rendered = vec![format!("%{record}* {slot}")];
            for (index, param) in node
                .children
                .iter()
                .skip(1)
                .filter(|c| c.kind == NodeKind::Param)
                .enumerate()
            {
                if let Some(value_node) = param.children.first() {
                    let (value, ty) = self.emit_expr(value_node)?;
                    let target = expected.get(index).cloned().unwrap_or_else(|| ty.clone());
                    let converted = if target != ty {
                        self.widen(&value, &ty, &target)?
                    } else {
                        value
                    };
                    rendered.push(format!("{target} {converted}"));
                }
            }
            if ret == "void" {
                self.line(format!(
                    "call void @{record}_{declared}({})",
                    rendered.join(", ")
                ));
                return Ok(("0".to_string(), "void".to_string()));
            }
            let out = self.fresh();
            self.line(format!(
                "{out} = call {ret} @{record}_{declared}({})",
                rendered.join(", ")
            ));
            return Ok((out, ret));
        }
        let name = callee.text.clone().unwrap_or_default();
        if name == "Ok" || name == "Err" {
            let Some(param) = node
                .children
                .iter()
                .skip(1)
                .find(|c| c.kind == NodeKind::Param)
            else {
                return Err(format!("{name} 需要一个实参"));
            };
            let Some(value_node) = param.children.first() else {
                return Err(format!("{name} 需要一个实参"));
            };
            let (value, ty) = self.emit_expr(value_node)?;
            // 记录载荷：拷进句柄表管理的存储，第 4 槽指向它
            if name == "Ok" {
                let bare = ty.trim_start_matches('%');
                let by_reference = bare.ends_with('*');
                let record = bare.trim_end_matches('*').to_string();
                if self.records.contains_key(&record) {
                    self.used_native = true;
                    let size_pointer = self.fresh();
                    self.line(format!(
                        "{size_pointer} = getelementptr %{record}, %{record}* null, i32 1"
                    ));
                    let record_size = self.fresh();
                    self.line(format!(
                        "{record_size} = ptrtoint %{record}* {size_pointer} to i64"
                    ));
                    let storage = self.fresh();
                    self.line(format!(
                        "{storage} = call i8* @hi_result_record_box(i8* null, i64 {record_size})"
                    ));
                    let instance = self.fresh();
                    self.line(format!("{instance} = bitcast i8* {storage} to %{record}*"));
                    if by_reference {
                        let loaded = self.fresh();
                        self.line(format!("{loaded} = load %{record}, %{record}* {value}"));
                        self.line(format!("store %{record} {loaded}, %{record}* {instance}"));
                    } else {
                        self.line(format!("store %{record} {value}, %{record}* {instance}"));
                    }
                    let boxed = self.fresh();
                    self.line(format!(
                        "{boxed} = insertvalue %hi_result zeroinitializer, i8* {storage}, 3"
                    ));
                    return Ok((boxed, "%hi_result".to_string()));
                }
            }
            let (field_index, field_ty, converted) = if name == "Ok" {
                let converted = if ty == "i64" {
                    value
                } else {
                    self.widen(&value, &ty, "i64")?
                };
                (1, "i64", converted)
            } else {
                (2, "i8*", value)
            };
            let mut current = if name == "Ok" {
                "zeroinitializer".to_string()
            } else {
                // is_err 置 1
                let tagged = self.fresh();
                self.line(format!(
                    "{tagged} = insertvalue %hi_result zeroinitializer, i32 1, 0"
                ));
                tagged
            };
            let next = self.fresh();
            self.line(format!(
                "{next} = insertvalue %hi_result {current}, {field_ty} {converted}, {field_index}"
            ));
            current = next;
            return Ok((current, "%hi_result".to_string()));
        }

        if callee.kind != NodeKind::Name {
            return Err("LLVM 后端只支持按名调用".to_string());
        }
        // 自由函数 `log(message, level = .info, fields = {})`：与 Log.<level> 同一条落地，
        // 级别取自第 2 个实参（见 docs/stdlib/core/log.md）。
        // 用户自己声明了 log(...) 时让位：内建不能遮蔽同名用户函数。
        if name == "log" && !self.has_fn(&name) {
            return self.emit_log_free(node);
        }
        // Logger / LogSink 只在解释器实现：在实参求值之前给出边界说明，
        // 否则 Log.bind({"a": Text, "b": Json}) 会先撞上映射值类型的错误，
        // 看起来像「Map 不支持」而不是「这个 API 没有原生实现」。
        if matches!(name.as_str(), "Log.bind" | "Log.attach") {
            return Err(crate::cbackend::unsupported_log_api(
                "LLVM 后端",
                name.trim_start_matches("Log."),
            ));
        }
        if let Some(fields) = self.classes.get(&name).cloned() {
            let record = format!("hi_cls_{name}");
            let mut current = "zeroinitializer".to_string();
            for param in node.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
                let field = param.text.clone().unwrap_or_default();
                let Some(index) = fields.iter().position(|(f, _)| *f == field) else {
                    return Err(format!("{name} 没有字段 {field}"));
                };
                let Some(value_node) = param.children.first() else {
                    continue;
                };
                let (value, value_ty) = self.emit_expr(value_node)?;
                let target_ty = fields[index].1.clone();
                let converted = if target_ty != value_ty {
                    self.widen(&value, &value_ty, &target_ty)?
                } else {
                    value
                };
                let next = self.fresh();
                self.line(format!(
                    "{next} = insertvalue %{record} {current}, {target_ty} {converted}, {index}"
                ));
                current = next;
            }
            return Ok((current, format!("%{record}")));
        }
        if let Some(fields) = self.records.get(&name).cloned() {
            let mut current = format!("zeroinitializer");
            // 逐个字段插入
            for param in node.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
                let field = param.text.clone().unwrap_or_default();
                let Some(index) = fields.iter().position(|(f, _)| *f == field) else {
                    return Err(format!("{name} 没有字段 {field}"));
                };
                let Some(value_node) = param.children.first() else {
                    return Err("记录构造缺少值".to_string());
                };
                let (value, value_ty) = self.emit_expr(value_node)?;
                let target_ty = fields[index].1.clone();
                let converted = if target_ty != value_ty {
                    self.widen(&value, &value_ty, &target_ty)?
                } else {
                    value
                };
                let next = self.fresh();
                self.line(format!(
                    "{next} = insertvalue %{name} {current}, {target_ty} {converted}, {index}"
                ));
                current = next;
            }
            return Ok((current, format!("%{name}")));
        }
        if name == "print" || name == "write" {
            // 含插值的字符串：拆成字面段与表达式段逐段输出
            for param in node.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
                let Some(value_node) = param.children.first() else {
                    continue;
                };
                if self.record_result_of(value_node).is_some() {
                    return Err(
                        "LLVM 后端暂不支持打印 Result<记录>（请 switch 后打印载荷）".to_string()
                    );
                }
                if let Some(body) = interpolated_body(value_node) {
                    for segment in split_interpolation(&body) {
                        match segment {
                            Segment::Text(text) => {
                                let unescaped = crate::cbackend::unescape_interpolation(&text);
                                if !unescaped.is_empty() {
                                    self.print_text(&unescaped);
                                }
                            }
                            Segment::Expr(expr) => {
                                let inner = parse_expression(&expr)?;
                                if self.record_result_of(&inner).is_some() {
                                    return Err(
                                        "LLVM 后端暂不支持打印 Result<记录>（请 switch 后打印载荷）"
                                            .to_string(),
                                    );
                                }
                                let (value, ty) = self.emit_expr(&inner)?;
                                match ty.as_str() {
                                    "double" => self
                                        .line(format!("call void @hi_print_float(double {value})")),
                                    "i32" => self
                                        .line(format!("call void @hi_print_bool(i32 {value})")),
                                    "i8*" => self
                                        .line(format!("call void @hi_print_str(i8* {value})")),
                                    "%hi_ilist" => {
                                        self.print_ilist_value(&value)?;
                                    }
                                    "%hi_json*" => self.line(format!(
                                        "call void @hi_print_json_value(%hi_json* {value})"
                                    )),
                                    // JsonError 的插值：与 C 后端、print(e) 一致，输出 message
                                    "%hi_json_error" => {
                                        let slot = self.entry_alloca("%hi_json_error");
                                        self.line(format!(
                                            "store %hi_json_error {value}, %hi_json_error* {slot}"
                                        ));
                                        let pointer = self.fresh();
                                        self.line(format!(
                                            "{pointer} = getelementptr %hi_json_error, %hi_json_error* {slot}, i32 0, i32 0"
                                        ));
                                        let message_value = self.fresh();
                                        self.line(format!(
                                            "{message_value} = load i8*, i8** {pointer}"
                                        ));
                                        self.line(format!(
                                            "call void @hi_print_str(i8* {message_value})"
                                        ));
                                    }
                                    "%hi_opt_int" => {
                                        let slot = self.entry_alloca("%hi_opt_int");
                                        self.line(format!(
                                            "store %hi_opt_int {value}, %hi_opt_int* {slot}"
                                        ));
                                        let has_ptr = self.fresh();
                                        self.line(format!(
                                            "{has_ptr} = getelementptr %hi_opt_int, %hi_opt_int* {slot}, i32 0, i32 0"
                                        ));
                                        let has = self.fresh();
                                        self.line(format!("{has} = load i32, i32* {has_ptr}"));
                                        let inner_ptr = self.fresh();
                                        self.line(format!(
                                            "{inner_ptr} = getelementptr %hi_opt_int, %hi_opt_int* {slot}, i32 0, i32 1"
                                        ));
                                        let inner = self.fresh();
                                        self.line(format!("{inner} = load i64, i64* {inner_ptr}"));
                                        self.line(format!(
                                            "call void @hi_print_opt_int_fields(i32 {has}, i64 {inner})"
                                        ));
                                    }
                                    _ => {
                                        let widened = self.widen(&value, &ty, "i64")?;
                                        self.line(format!(
                                            "call void @hi_print_int(i64 {widened})"
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if node
                .children
                .iter()
                .skip(1)
                .filter(|c| c.kind == NodeKind::Param)
                .filter_map(|p| p.children.first())
                .any(|v| interpolated_body(v).is_some())
            {
                if name == "print" {
                    self.line("call void @hi_nl()".to_string());
                }
                return Ok(("0".to_string(), "void".to_string()));
            }
            let mut args: Vec<(String, String)> = Vec::new();
            // 打印分派还要知道实参节点：Map 的打印器取决于 V 的静态类型
            let mut arg_nodes: Vec<Option<&Node>> = Vec::new();
            for param in node.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
                if let Some(value) = param.children.first() {
                    if interpolated_body(value).is_none() {
                        args.push(self.emit_expr(value)?);
                        arg_nodes.push(Some(value));
                    }
                }
            }
            for (arg_index, (value, ty)) in args.iter().enumerate() {
                let value_node = arg_nodes.get(arg_index).copied().flatten();
                if ty == "%hi_datetime" {
                    let slot = self.entry_alloca("%hi_datetime");
                    self.line(format!("store %hi_datetime {value}, %hi_datetime* {slot}"));
                    let millis_ptr = self.fresh();
                    self.line(format!(
                        "{millis_ptr} = getelementptr %hi_datetime, %hi_datetime* {slot}, i32 0, i32 0"
                    ));
                    let millis = self.fresh();
                    self.line(format!("{millis} = load i64, i64* {millis_ptr}"));
                    let offset_ptr = self.fresh();
                    self.line(format!(
                        "{offset_ptr} = getelementptr %hi_datetime, %hi_datetime* {slot}, i32 0, i32 1"
                    ));
                    let offset = self.fresh();
                    self.line(format!("{offset} = load i64, i64* {offset_ptr}"));
                    self.line(format!(
                        "call void @hi_print_datetime_fields(i64 {millis}, i64 {offset})"
                    ));
                    continue;
                }
                if ty == "%hi_duration" {
                    let millis = self.duration_millis(value);
                    self.line(format!(
                        "call void @hi_print_duration_fields(i64 {millis})"
                    ));
                    continue;
                }
                if ty == "%hi_dt_result" {
                    let slot = self.entry_alloca("%hi_dt_result");
                    self.line(format!("store %hi_dt_result {value}, %hi_dt_result* {slot}"));
                    let flag_ptr = self.fresh();
                    self.line(format!(
                        "{flag_ptr} = getelementptr %hi_dt_result, %hi_dt_result* {slot}, i32 0, i32 0"
                    ));
                    let flag = self.fresh();
                    self.line(format!("{flag} = load i32, i32* {flag_ptr}"));
                    let datetime_ptr = self.fresh();
                    self.line(format!(
                        "{datetime_ptr} = getelementptr %hi_dt_result, %hi_dt_result* {slot}, i32 0, i32 1"
                    ));
                    let millis_ptr = self.fresh();
                    self.line(format!(
                        "{millis_ptr} = getelementptr %hi_datetime, %hi_datetime* {datetime_ptr}, i32 0, i32 0"
                    ));
                    let millis = self.fresh();
                    self.line(format!("{millis} = load i64, i64* {millis_ptr}"));
                    let offset_ptr = self.fresh();
                    self.line(format!(
                        "{offset_ptr} = getelementptr %hi_datetime, %hi_datetime* {datetime_ptr}, i32 0, i32 1"
                    ));
                    let offset = self.fresh();
                    self.line(format!("{offset} = load i64, i64* {offset_ptr}"));
                    let error_ptr = self.fresh();
                    self.line(format!(
                        "{error_ptr} = getelementptr %hi_dt_result, %hi_dt_result* {slot}, i32 0, i32 2"
                    ));
                    let error = self.fresh();
                    self.line(format!("{error} = load i8*, i8** {error_ptr}"));
                    self.line(format!(
                        "call void @hi_print_dt_result_fields(i32 {flag}, i64 {millis}, i64 {offset}, i8* {error})"
                    ));
                    continue;
                }
                if ty == "%hi_json_result" {
                    let slot = self.entry_alloca("%hi_json_result");
                    self.line(format!(
                        "store %hi_json_result {value}, %hi_json_result* {slot}"
                    ));
                    let flag_ptr = self.fresh();
                    self.line(format!(
                        "{flag_ptr} = getelementptr %hi_json_result, %hi_json_result* {slot}, i32 0, i32 0"
                    ));
                    let flag = self.fresh();
                    self.line(format!("{flag} = load i32, i32* {flag_ptr}"));
                    let handle_ptr = self.fresh();
                    self.line(format!(
                        "{handle_ptr} = getelementptr %hi_json_result, %hi_json_result* {slot}, i32 0, i32 1"
                    ));
                    let handle = self.fresh();
                    self.line(format!(
                        "{handle} = load %hi_json*, %hi_json** {handle_ptr}"
                    ));
                    let error_ptr = self.fresh();
                    self.line(format!(
                        "{error_ptr} = getelementptr %hi_json_result, %hi_json_result* {slot}, i32 0, i32 2"
                    ));
                    let error = self.fresh();
                    self.line(format!("{error} = load i8*, i8** {error_ptr}"));
                    self.line(format!(
                        "call void @hi_print_json_result_fields(i32 {flag}, %hi_json* {handle}, i8* {error})"
                    ));
                    continue;
                }
                if ty == "%hi_json_str_result" {
                    let slot = self.entry_alloca("%hi_json_str_result");
                    self.line(format!(
                        "store %hi_json_str_result {value}, %hi_json_str_result* {slot}"
                    ));
                    let flag_ptr = self.fresh();
                    self.line(format!(
                        "{flag_ptr} = getelementptr %hi_json_str_result, %hi_json_str_result* {slot}, i32 0, i32 0"
                    ));
                    let flag = self.fresh();
                    self.line(format!("{flag} = load i32, i32* {flag_ptr}"));
                    let text_ptr = self.fresh();
                    self.line(format!(
                        "{text_ptr} = getelementptr %hi_json_str_result, %hi_json_str_result* {slot}, i32 0, i32 1"
                    ));
                    let text = self.fresh();
                    self.line(format!("{text} = load i8*, i8** {text_ptr}"));
                    let error_ptr = self.fresh();
                    self.line(format!(
                        "{error_ptr} = getelementptr %hi_json_str_result, %hi_json_str_result* {slot}, i32 0, i32 2"
                    ));
                    let error = self.fresh();
                    self.line(format!("{error} = load i8*, i8** {error_ptr}"));
                    self.line(format!(
                        "call void @hi_print_json_str_result_fields(i32 {flag}, i8* {text}, i8* {error})"
                    ));
                    continue;
                }
                if ty == "%hi_json*" {
                    self.line(format!(
                        "call void @hi_print_json_value(%hi_json* {value})"
                    ));
                    continue;
                }
                if ty == "%hi_json_error" {
                    let slot = self.entry_alloca("%hi_json_error");
                    self.line(format!("store %hi_json_error {value}, %hi_json_error* {slot}"));
                    let pointer = self.fresh();
                    self.line(format!(
                        "{pointer} = getelementptr %hi_json_error, %hi_json_error* {slot}, i32 0, i32 0"
                    ));
                    let message = self.fresh();
                    self.line(format!("{message} = load i8*, i8** {pointer}"));
                    self.line(format!("call void @hi_print_str(i8* {message})"));
                    continue;
                }
                if ty == "%hi_fresult" {
                    let slot = self.entry_alloca("%hi_fresult");
                    self.line(format!("store %hi_fresult {value}, %hi_fresult* {slot}"));
                    let mut parts = Vec::new();
                    for index in 0..3 {
                        let pointer = self.fresh();
                        self.line(format!(
                            "{pointer} = getelementptr %hi_fresult, %hi_fresult* {slot}, i32 0, i32 {index}"
                        ));
                        let field_ty = match index {
                            0 => "i32",
                            1 => "double",
                            _ => "i8*",
                        };
                        let loaded = self.fresh();
                        self.line(format!("{loaded} = load {field_ty}, {field_ty}* {pointer}"));
                        parts.push(format!("{field_ty} {loaded}"));
                    }
                    self.line(format!(
                        "call void @hi_print_fresult_fields({}, {}, {})",
                        parts[0], parts[1], parts[2]
                    ));
                    continue;
                }
                if ty == "%hi_result" {
                    let slot = self.entry_alloca("%hi_result");
                    self.line(format!("store %hi_result {value}, %hi_result* {slot}"));
                    let mut parts = Vec::new();
                    for index in 0..3 {
                        let pointer = self.fresh();
                        self.line(format!(
                            "{pointer} = getelementptr %hi_result, %hi_result* {slot}, i32 0, i32 {index}"
                        ));
                        let field_ty = match index {
                            0 => "i32",
                            1 => "i64",
                            _ => "i8*",
                        };
                        let loaded = self.fresh();
                        self.line(format!("{loaded} = load {field_ty}, {field_ty}* {pointer}"));
                        parts.push(format!("{field_ty} {loaded}"));
                    }
                    self.line(format!(
                        "call void @hi_print_result_fields({})",
                        parts.join(", ")
                    ));
                    continue;
                }
                if ty == "%hi_opt_str" {
                    let slot = self.entry_alloca("%hi_opt_str");
                    self.line(format!("store %hi_opt_str {value}, %hi_opt_str* {slot}"));
                    let has_ptr = self.fresh();
                    self.line(format!(
                        "{has_ptr} = getelementptr %hi_opt_str, %hi_opt_str* {slot}, i32 0, i32 0"
                    ));
                    let has = self.fresh();
                    self.line(format!("{has} = load i32, i32* {has_ptr}"));
                    let value_ptr = self.fresh();
                    self.line(format!(
                        "{value_ptr} = getelementptr %hi_opt_str, %hi_opt_str* {slot}, i32 0, i32 1"
                    ));
                    let inner = self.fresh();
                    self.line(format!("{inner} = load i8*, i8** {value_ptr}"));
                    self.line(format!(
                        "call void @hi_print_opt_str_fields(i32 {has}, i8* {inner})"
                    ));
                    continue;
                }
                if ty == "%hi_str_result" {
                    let slot = self.entry_alloca("%hi_str_result");
                    self.line(format!("store %hi_str_result {value}, %hi_str_result* {slot}"));
                    let mut parts = Vec::new();
                    for index in 0..3 {
                        let pointer = self.fresh();
                        self.line(format!(
                            "{pointer} = getelementptr %hi_str_result, %hi_str_result* {slot}, i32 0, i32 {index}"
                        ));
                        let field_ty = match index {
                            0 => "i32",
                            _ => "i8*",
                        };
                        let loaded = self.fresh();
                        self.line(format!("{loaded} = load {field_ty}, {field_ty}* {pointer}"));
                        parts.push(format!("{field_ty} {loaded}"));
                    }
                    self.line(format!(
                        "call void @hi_print_str_result_fields({})",
                        parts.join(", ")
                    ));
                    continue;
                }
                if ty == "%hi_slist_result" {
                    let slot = self.entry_alloca("%hi_slist_result");
                    self.line(format!(
                        "store %hi_slist_result {value}, %hi_slist_result* {slot}"
                    ));
                    let flag_ptr = self.fresh();
                    self.line(format!(
                        "{flag_ptr} = getelementptr %hi_slist_result, %hi_slist_result* {slot}, i32 0, i32 0"
                    ));
                    let flag = self.fresh();
                    self.line(format!("{flag} = load i32, i32* {flag_ptr}"));
                    let value_ptr = self.fresh();
                    self.line(format!(
                        "{value_ptr} = getelementptr %hi_slist_result, %hi_slist_result* {slot}, i32 0, i32 1"
                    ));
                    let list = self.fresh();
                    self.line(format!(
                        "{list} = load %hi_slist, %hi_slist* {value_ptr}"
                    ));
                    let len_ptr = self.fresh();
                    self.line(format!(
                        "{len_ptr} = getelementptr %hi_slist, %hi_slist* {value_ptr}, i32 0, i32 0"
                    ));
                    let len = self.fresh();
                    self.line(format!("{len} = load i64, i64* {len_ptr}"));
                    let items_ptr = self.fresh();
                    self.line(format!(
                        "{items_ptr} = getelementptr %hi_slist, %hi_slist* {value_ptr}, i32 0, i32 1"
                    ));
                    let items = self.fresh();
                    self.line(format!("{items} = load i8**, i8*** {items_ptr}"));
                    let error_ptr = self.fresh();
                    self.line(format!(
                        "{error_ptr} = getelementptr %hi_slist_result, %hi_slist_result* {slot}, i32 0, i32 2"
                    ));
                    let error = self.fresh();
                    self.line(format!("{error} = load i8*, i8** {error_ptr}"));
                    let _ = list;
                    self.line(format!(
                        "call void @hi_print_slist_result_fields(i32 {flag}, i64 {len}, i8** {items}, i8* {error})"
                    ));
                    continue;
                }
                if ty == "%hi_opt_int" {
                    let slot = self.entry_alloca("%hi_opt_int");
                    self.line(format!("store %hi_opt_int {value}, %hi_opt_int* {slot}"));
                    let has_ptr = self.fresh();
                    self.line(format!(
                        "{has_ptr} = getelementptr %hi_opt_int, %hi_opt_int* {slot}, i32 0, i32 0"
                    ));
                    let has = self.fresh();
                    self.line(format!("{has} = load i32, i32* {has_ptr}"));
                    let value_ptr = self.fresh();
                    self.line(format!(
                        "{value_ptr} = getelementptr %hi_opt_int, %hi_opt_int* {slot}, i32 0, i32 1"
                    ));
                    let inner = self.fresh();
                    self.line(format!("{inner} = load i64, i64* {value_ptr}"));
                    self.line(format!(
                        "call void @hi_print_opt_int_fields(i32 {has}, i64 {inner})"
                    ));
                    continue;
                }
                if ty == "%hi_map" {
                    let slot = self.entry_alloca("%hi_map");
                    self.line(format!("store %hi_map {value}, %hi_map* {slot}"));
                    let len_value = self.map_field(&slot, 0, "i64");
                    let keys = self.map_field(&slot, 1, "i8**");
                    let values = self.map_field(&slot, 2, "%hi_val*");
                    // V 的打印器（记录值只有生成代码能给）；拿不到类型就不传回调
                    let printer = match value_node.and_then(|node| self.map_value_llvm_typed(node)) {
                        Some(value_ty) => match self.val_printer(&value_ty) {
                            Ok(name) => format!("void (i8*)* @{name}"),
                            Err(error) => return Err(error),
                        },
                        None => "void (i8*)* null".to_string(),
                    };
                    self.line(format!(
                        "call void @hi_print_map_fields(i64 {len_value}, i8** {keys}, %hi_val* {values}, {printer})"
                    ));
                    continue;
                }
                if ty == "%hi_vlist" {
                    // 元素打印器由元素静态类型决定（Number / Boolean）；拿不到就不传
                    let element = match value_node {
                        Some(node) => self.vlist_element_of(node).unwrap_or_default(),
                        None => String::new(),
                    };
                    let printer = if element.is_empty() {
                        "void (i8*)* null".to_string()
                    } else {
                        match self.val_printer(&element) {
                            Ok(name) => format!("void (i8*)* @{name}"),
                            Err(error) => return Err(error),
                        }
                    };
                    let slot = self.entry_alloca("%hi_vlist");
                    self.line(format!("store %hi_vlist {value}, %hi_vlist* {slot}"));
                    let len_value = self.vlist_field(&slot, 0, "i64");
                    let items = self.vlist_field(&slot, 1, "%hi_val*");
                    self.line(format!(
                        "call void @hi_print_vlist_fields(i64 {len_value}, %hi_val* {items}, {printer})"
                    ));
                    continue;
                }
                if ty == "%hi_slist" {
                    let slot = self.entry_alloca("%hi_slist");
                    self.line(format!("store %hi_slist {value}, %hi_slist* {slot}"));
                    let len_ptr = self.fresh();
                    self.line(format!(
                        "{len_ptr} = getelementptr %hi_slist, %hi_slist* {slot}, i32 0, i32 0"
                    ));
                    let len_value = self.fresh();
                    self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
                    let items_ptr = self.fresh();
                    self.line(format!(
                        "{items_ptr} = getelementptr %hi_slist, %hi_slist* {slot}, i32 0, i32 1"
                    ));
                    let items = self.fresh();
                    self.line(format!("{items} = load i8**, i8*** {items_ptr}"));
                    self.line(format!(
                        "call void @hi_print_slist_fields(i64 {len_value}, i8** {items})"
                    ));
                    continue;
                }
                if ty == "%hi_ilist" {
                    let slot = self.entry_alloca("%hi_ilist");
                    self.line(format!("store %hi_ilist {value}, %hi_ilist* {slot}"));
                    let len_ptr = self.fresh();
                    self.line(format!(
                        "{len_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 0"
                    ));
                    let len_value = self.fresh();
                    self.line(format!("{len_value} = load i64, i64* {len_ptr}"));
                    let items_ptr = self.fresh();
                    self.line(format!(
                        "{items_ptr} = getelementptr %hi_ilist, %hi_ilist* {slot}, i32 0, i32 1"
                    ));
                    let items = self.fresh();
                    self.line(format!("{items} = load i64*, i64** {items_ptr}"));
                    self.line(format!(
                        "call void @hi_print_ilist_fields(i64 {len_value}, i64* {items})"
                    ));
                    continue;
                }
                if ty == "%hi_entries" {
                    let slot = self.entry_alloca("%hi_entries");
                    self.line(format!("store %hi_entries {value}, %hi_entries* {slot}"));
                    let len_value = self.map_field(&slot, 0, "i64");
                    let keys = self.map_field(&slot, 1, "i8**");
                    let values = self.map_field(&slot, 2, "%hi_val*");
                    let printer = match value_node.and_then(|node| self.entry_value_llvm(node)) {
                        Some(value_ty) => match self.val_printer(&value_ty) {
                            Ok(name) => format!("void (i8*)* @{name}"),
                            Err(error) => return Err(error),
                        },
                        None => "void (i8*)* null".to_string(),
                    };
                    self.line(format!(
                        "call void @hi_print_entries_fields(i64 {len_value}, i8** {keys}, %hi_val* {values}, {printer})"
                    ));
                    continue;
                }
                if ty == "%hi_rlist" {
                    return Err(
                        "LLVM 后端暂不支持直接打印记录列表（请索引后取字段）".to_string()
                    );
                }
                let bare = ty.trim_start_matches('%').trim_end_matches('*').to_string();
                if let Some(fields) = self.records.get(&bare).cloned() {
                    self.print_record(&bare, value, &fields, ty.ends_with('*'))?;
                    continue;
                }
                match ty.as_str() {
                    "double" => self.line(format!("call void @hi_print_float(double {value})")),
                    "i32" => self.line(format!("call void @hi_print_bool(i32 {value})")),
                    "i8*" => self.line(format!("call void @hi_print_str(i8* {value})")),
                    _ => {
                        let widened = self.widen(value, ty, "i64")?;
                        self.line(format!("call void @hi_print_int(i64 {widened})"));
                    }
                }
            }
            if name == "print" {
                self.line("call void @hi_nl()".to_string());
            }
            return Ok(("0".to_string(), "void".to_string()));
        }
        if let Some(fn_name) = self.lambdas.get(&name).cloned() {
            let mut rendered: Vec<String> = Vec::new();
            for param in node.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
                if let Some(expr) = param.children.first() {
                    let (v, t) = self.emit_expr(expr)?;
                    rendered.push(format!("{t} {v}"));
                }
            }
            let out = self.fresh();
            self.line(format!("{out} = call i64 @{fn_name}({})", rendered.join(", ")));
            return Ok((out, "i64".to_string()));
        }
        // net 的 API 只在解释器实现（0030 D8 的 C 级）：显式报错并指向 0030
        if name == "fetch" && !self.has_fn(&name) {
            return Err(crate::net::native_unsupported("LLVM 后端", "fetch"));
        }
        if crate::net::constructor_fields(&name).is_some()
            && !self.records.contains_key(&name)
            && !self.has_fn(&name)
        {
            return Err(crate::net::native_unsupported(
                "LLVM 后端",
                &format!("{name}(...)"),
            ));
        }
        if !self.has_fn(&name) {
            return Err(format!("LLVM 后端未知函数 {name}"));
        }
        let target = self.call_target(&name, node)?;
        let mut args: Vec<(String, String)> = Vec::new();
        for param in node.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
            if let Some(value) = param.children.first() {
                args.push(self.emit_expr(value)?);
            }
        }
        let expected: Vec<String> = self
            .fn_params
            .get(&target)
            .cloned()
            .unwrap_or_default();
        let mut rendered = Vec::new();
        for (index, (value, ty)) in args.iter().enumerate() {
            let target = expected.get(index).cloned().unwrap_or_else(|| ty.clone());
            let widened = if target != *ty {
                self.widen(value, ty, &target)?
            } else {
                value.clone()
            };
            rendered.push(format!("{target} {widened}"));
        }
        let ret = self
            .fn_ret
            .get(&target)
            .cloned()
            .unwrap_or_else(|| "i64".to_string());
        if ret == "void" {
            self.line(format!("call void @{target}({})", rendered.join(", ")));
            return Ok(("0".to_string(), "void".to_string()));
        }
        let out = self.fresh();
        self.line(format!(
            "{out} = call {ret} @{target}({})",
            rendered.join(", ")
        ));
        Ok((out, ret))
    }
}

/// 若是含 { } 的普通字符串字面量，返回其内部文本。
fn interpolated_body(node: &Node) -> Option<String> {
    if node.kind != NodeKind::Literal {
        return None;
    }
    let text = node.text.clone()?;
    if text.starts_with('\u{1}') || !text.starts_with('"') || !text.contains('{') {
        return None;
    }
    Some(
        text.trim_start_matches('"')
            .trim_end_matches('"')
            .to_string(),
    )
}



fn parse_expression(text: &str) -> Result<Node, String> {
    let mut parsed = crate::parser::parse(&format!("{text}\n"));
    if let Some(diag) = parsed.diags.first() {
        return Err(format!("插值里的表达式无法解析: {}", diag.message));
    }
    // 插值片段是临时解析的：同样要过标识符编码。
    crate::names::encode_tree(&mut parsed.root)?;
    parsed
        .root
        .children
        .first()
        .and_then(|stmt| stmt.children.first().cloned())
        .ok_or_else(|| format!("插值里的表达式为空: {text}"))
}

enum Segment {
    Text(String),
    Expr(String),
}

fn split_interpolation(body: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = body.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' if index + 1 < chars.len() => {
                current.push(chars[index]);
                current.push(chars[index + 1]);
                index += 2;
            }
            '{' => {
                if !current.is_empty() {
                    out.push(Segment::Text(std::mem::take(&mut current)));
                }
                let mut inner = String::new();
                index += 1;
                while index < chars.len() && chars[index] != '}' {
                    inner.push(chars[index]);
                    index += 1;
                }
                index += 1;
                out.push(Segment::Expr(inner));
            }
            c => {
                current.push(c);
                index += 1;
            }
        }
    }
    if !current.is_empty() {
        out.push(Segment::Text(current));
    }
    out
}

/// 语句是否是后置 `when`：`stmt when cond`。
/// 递归判断子树里是否有会产生原生句柄的调用（Regex.compile / Json.parse）。
fn contains_native_alloc(node: &Node) -> bool {
    if node.kind == NodeKind::Call {
        if let Some(qualified) = call_qualified(node) {
            if qualified == "Regex.compile" || qualified == "Json.parse" {
                return true;
            }
        }
    }
    node.children.iter().any(contains_native_alloc)
}

/// 语句是不是一个 `return ...`（解析器把它落成 Unary 节点）。
fn stmt_is_return(node: &Node) -> bool {
    match node.kind {
        NodeKind::ExprStmt => node
            .children
            .first()
            .is_some_and(|inner| inner.kind == NodeKind::Unary
                && inner.text.as_deref() == Some("return")),
        NodeKind::Unary => node.text.as_deref() == Some("return"),
        _ => false,
    }
}

/// 子树里有没有 `return`（lambda / 函数声明有自己的返回目标，不算）。
///
/// 块值（comptime / 宏体）里只有**最后一条** return 能当块值；
/// 提前 return 在原生后端明确报错，而不是生成「返回整个函数」的错误语义。
fn contains_return(node: &Node) -> bool {
    if node.kind == NodeKind::Unary && node.text.as_deref() == Some("return") {
        return true;
    }
    if matches!(node.kind, NodeKind::Lambda | NodeKind::Fn) {
        return false;
    }
    node.children.iter().any(contains_return)
}

fn is_postfix_when(node: &Node) -> bool {
    let Some(inner) = node.children.first() else {
        return false;
    };
    inner.kind == NodeKind::Binary && inner.text.as_deref() == Some("when")
}

/// 识别 `xs.iter().chunk(n)`，返回 (源表达式, 块大小表达式)。
fn iter_as_chunk(node: &Node) -> Option<(Node, Node)> {
    if node.kind != NodeKind::Call {
        return None;
    }
    let callee = node.children.first()?;
    if callee.kind != NodeKind::Member {
        return None;
    }
    let method = crate::overload::canonical_fn_name(
        callee
            .text
            .clone()
            .unwrap_or_default()
            .trim_start_matches("?.")
            .trim_start_matches('.'),
    );
    if method != "chunk" {
        return None;
    }
    let receiver = callee.children.first()?;
    let source = if receiver.kind == NodeKind::Call {
        let inner = receiver.children.first()?;
        if inner.kind == NodeKind::Member {
            let inner_method = inner
                .text
                .clone()
                .unwrap_or_default()
                .trim_start_matches("?.")
                .trim_start_matches('.')
                .to_string();
            if inner_method == "iter" {
                inner.children.first()?.clone()
            } else {
                receiver.clone()
            }
        } else {
            receiver.clone()
        }
    } else {
        receiver.clone()
    };
    let size = node
        .children
        .iter()
        .skip(1)
        .filter(|c| c.kind == NodeKind::Param)
        .filter_map(|p| p.children.first())
        .next()?
        .clone();
    Some((source, size))
}

/// 识别 `Iter.repeat(v)`，返回它的实参。
fn receiver_as_iter_repeat(node: Option<&Node>) -> Option<Node> {
    let node = node?;
    if node.kind != NodeKind::Call {
        return None;
    }
    let callee = node.children.first()?;
    if callee.kind != NodeKind::Member {
        return None;
    }
    let method = crate::overload::canonical_fn_name(
        callee
            .text
            .clone()
            .unwrap_or_default()
            .trim_start_matches("?.")
            .trim_start_matches('.'),
    );
    if method != "repeat" {
        return None;
    }
    if callee.children.first()?.text.as_deref() != Some("Iter") {
        return None;
    }
    node.children
        .iter()
        .skip(1)
        .filter(|c| c.kind == NodeKind::Param)
        .filter_map(|p| p.children.first())
        .next()
        .cloned()
}

/// 把 text 里的符号 from 换成 to，要求 from 后面不是标识符延续字符
/// （避免 %x.slot 把 %x.slot.1 也换掉）。
fn replace_symbol(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(from) {
        out.push_str(&rest[..index]);
        let after = &rest[index + from.len()..];
        let boundary = after
            .chars()
            .next()
            .map(|ch| !(ch.is_alphanumeric() || ch == '_' || ch == '.'))
            .unwrap_or(true);
        if boundary {
            out.push_str(to);
        } else {
            out.push_str(from);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// 若 node 是 `Type.member(...)` 调用，返回 "Type.member"。
/// 内建调用 → LLVM 类型，来源是 `docs/stdlib` 的签名（**共享事实源**）。
///
/// 这是「把两份手写表收成一份」的翻译层：文档说返回什么，这里只负责
/// 「文档写的那个类型，在 LLVM 里长什么样」。
///
/// 返回 `None` 表示**共享表说不清**，调用方退回手写表。三种情况：
///
/// 1. 文档里没有这一项（文档缺口或命名不同，见 `BACKEND_ONLY`）；
/// 2. 返回的是泛型占位（`T` / `U`）——具体类型由实参决定，这里无从判断；
/// 3. 返回的类型在 LLVM 里没有唯一表示（`Json` / `Path` / `Entry` / `Iter<…>`）。
///
/// **这三条都必须返回 `None` 而不是某个默认类型**：`Expression.ty()` 的语义是
/// 「这个表达式的类型是什么」，返回 `i64` 等于宣称「它是整数」——
/// 调用方会据此分派方法，分派失败就报「无法确定 `<recv>` 的类」。
/// 第一版就是这么写的，`21-iter` 立刻挂掉。
fn shared_builtin_llvm_type(qualified: &str) -> Option<String> {
    let (owner, name) = qualified.split_once('.')?;
    let text = crate::stdlib_types::member_return_text(owner, name)?;
    return_text_to_llvm_ty(text)
}

/// 文档返回类型文本 → LLVM 类型名。
///
/// `Result<Ok, Err>` 要按**载荷**区分聚合：文档里 `Result<String, FsError>` 与
/// `Result<String, JsonError>` 都合法，但后端分别是 `%hi_str_result` 与
/// `%hi_json_str_result`——只看「是 Result」不够。
///
/// 返回 `None` 表示「LLVM 里没有唯一表示」，与调用方的 `None` 含义一致。
fn return_text_to_llvm_ty(text: &str) -> Option<String> {
    if let Some((ok, err)) = crate::stdlib_types::result_payloads(text) {
        return Some(result_llvm_ty(ok, err));
    }
    let trimmed = text.trim();
    // 可空类型先判：`String?` 结尾是 `?`，不能先被下面的精确匹配吃掉。
    if let Some(inner) = trimmed.strip_suffix('?') {
        return match inner.trim() {
            "String" => Some("%hi_opt_str".to_string()),
            "Integer" | "int" => Some("%hi_opt_int".to_string()),
            _ => None,
        };
    }
    // 容器与聚合：文档写了泛型参数，LLVM 里的指针类型与参数无关。
    if trimmed.starts_with("Map<") {
        return Some("%hi_map".to_string());
    }
    let llvm = match trimmed {
        "Integer" | "int" => "i64",
        "Number" => "double",
        "String" => "i8*",
        "Boolean" => "i32",
        "None" => "void",
        "DateTime" => "%hi_datetime",
        "Duration" => "%hi_duration",
        "Json" => "%hi_json*",
        // 泛型占位与「后端表示不唯一」的类型都不猜，交给手写表。
        _ => return None,
    };
    Some(llvm.to_string())
}

/// `Result<Ok, Err>` 的 LLVM 聚合：按**载荷类型**选。
///
/// 错误类型是判别依据里最稳的那一维：文档把错误分得很清楚
/// （`JsonError` / `TimeError` / `RegexError` / `FsError` …）。
fn result_llvm_ty(ok: &str, err: &str) -> String {
    match err.trim() {
        "JsonError" => return "%hi_json_result".to_string(),
        "TimeError" => return "%hi_dt_result".to_string(),
        "RegexError" => return "%hi_regex_result".to_string(),
        _ => {}
    }
    let ok = ok.trim();
    if ok.starts_with("List<") {
        return "%hi_slist_result".to_string();
    }
    if ok == "String" {
        return "%hi_str_result".to_string();
    }
    "%hi_result".to_string()
}

fn call_qualified(node: &Node) -> Option<String> {
    let callee = node.children.first()?;
    if callee.kind != NodeKind::Member {
        return None;
    }
    let receiver = callee.children.first()?;
    if receiver.kind != NodeKind::Name {
        return None;
    }
    let base = receiver.text.clone()?;
    // 函数成员参与首字母折叠；命名空间段（base）不折叠。
    let method = crate::overload::canonical_fn_name(
        callee
            .text
            .clone()?
            .trim_start_matches("?.")
            .trim_start_matches('.'),
    );
    Some(format!("{base}.{method}"))
}

/// Json 变体名 → 种类编号（与 json.rs KIND_* 一致）。
fn json_kind_code(name: &str) -> Option<i64> {
    match name {
        "JsonNull" => Some(1),
        "JsonBool" => Some(2),
        "JsonNumber" => Some(3),
        "JsonString" => Some(4),
        "JsonArray" => Some(5),
        "JsonObject" => Some(6),
        _ => None,
    }
}

/// 各种 Result 的 Ok 载荷在 LLVM 里的类型（switch 表达式类型推导用）。
fn result_payload_type(ty: &str) -> Option<&'static str> {
    match ty {
        "%hi_json_result" => Some("%hi_json*"),
        "%hi_json_str_result" | "%hi_str_result" => Some("i8*"),
        "%hi_slist_result" => Some("%hi_slist"),
        "%hi_dt_result" => Some("%hi_datetime"),
        "%hi_regex_result" => Some("%hi_regex*"),
        "%hi_fresult" => Some("double"),
        _ => None,
    }
}

fn llvm_type_of(ty: &str) -> &'static str {
    match ty {
        "Integer" | "int" => "i64",
        "Number" | "number" | "Decimal" | "decimal" => "double",
        "Boolean" | "bool" => "i32",
        _ => "i8*",
    }
}

fn collect_record_fields(
    node: &Node,
    out: &mut Vec<(String, String)>,
    nullable: &mut Vec<bool>,
    field_types: &mut Vec<String>,
) {
    for child in &node.children {
        if child.kind == NodeKind::Field {
            let name = child.text.clone().unwrap_or_default();
            let annotation = child
                .children
                .iter()
                .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable));
            // T? 的类型名在 TypeNullable 内层的 Type 上（标签本身没有文本）。
            // LLVM 字段类型仍按既有口径（标注文本），产物布局不变；
            // 声明类型只为 Json.parse 的目标校验与报错文案服务。
            let ty = annotation
                .and_then(|c| c.text.clone())
                .unwrap_or_else(|| "Integer".to_string());
            let declared = annotation
                .and_then(|c| {
                    if c.kind == NodeKind::TypeNullable {
                        c.children
                            .iter()
                            .find(|inner| inner.kind == NodeKind::Type)
                            .and_then(|inner| inner.text.clone())
                    } else {
                        c.text.clone()
                    }
                })
                .unwrap_or_else(|| "Integer".to_string());
            let llvm_ty = match ty.as_str() {
                "Integer" | "int" => "i64",
                "Number" | "number" | "Decimal" | "decimal" => "double",
                "Boolean" | "bool" => "i32",
                _ => "i8*",
            };
            out.push((name, llvm_ty.to_string()));
            nullable.push(annotation.map(|c| c.kind == NodeKind::TypeNullable).unwrap_or(false));
            field_types.push(declared);
        }
        collect_record_fields(child, out, nullable, field_types);
    }
}

fn collect_variants(node: &Node, out: &mut Vec<String>) {
    if node.kind == NodeKind::UnionType {
        for child in &node.children {
            if let Some(name) = &child.text {
                if name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    && !out.contains(name)
                {
                    out.push(name.clone());
                }
            }
        }
    }
    for child in &node.children {
        collect_variants(child, out);
    }
}

fn c_escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\22"),
            '\\' => out.push_str("\\5C"),
            '\n' => out.push_str("\\0A"),
            '\t' => out.push_str("\\09"),
            '\r' => out.push_str("\\0D"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut buf = [0u8; 4];
                for byte in c.encode_utf8(&mut buf).as_bytes() {
                    out.push_str(&format!("\\{:02X}", byte));
                }
            }
            c => out.push(c),
        }
    }
    out.push_str("\\00");
    out
}


#[cfg(test)]
mod shared_source_tests {
    use super::*;

    /// 共享事实源（`docs/stdlib` 的签名）现在接管的 LLVM 手写表条目。
    ///
    /// 这张清单的作用是**防止回溯**：共享表接管多少，手写表就该少多少。
    /// 如果哪天某项的文档被删了、或解析逻辑退化，这里的比例会掉下来。
    const SHARED_ENTRIES: &[&str] = &[
        "Integer.parse",
        "Integer.tryParse",
        "Fs.read",
        "Fs.list",
        "Fs.exists",
        "Fs.mkdir",
        "Fs.write",
        "Fs.append",
        "Fs.remove",
        "Log.setLevel",
        "Log.enabled",
        "Time.parse",
        "Time.now",
        "Duration.seconds",
        "Duration.of",
        "Duration.parse",
        "Map.from",
        "Regex.compile",
        "Json.parse",
        "Json.of",
        "Json.serialize",
        "Json.equal",
        "Math.round",
        "Math.sign",
        "Math.floor",
        "Math.ceil",
        "Math.trunc",
        "Math.gcd",
        "Math.lcm",
    ];

    /// 每一项都必须能从共享表翻译出 LLVM 类型。
    ///
    /// 翻译失败说明「文档签名」与「LLVM 表示」之间缺了一层——
    /// 那正是要显式登记、而不是让手写表悄悄兜着的东西。
    #[test]
    fn shared_source_answers_every_shared_entry() {
        let mut missing = Vec::new();
        for qualified in SHARED_ENTRIES {
            if shared_builtin_llvm_type(qualified).is_none() {
                missing.push(*qualified);
            }
        }
        assert!(
            missing.is_empty(),
            "{} 项在共享表里说得出返回类型，但翻译不成 LLVM 表示: {:?}",
            missing.len(),
            missing
        );
    }

    /// 返回 `Result<…>` 的项要按载荷区分聚合，不能一律 `%hi_result`。
    #[test]
    fn result_aggregates_are_chosen_by_payload() {
        assert_eq!(
            shared_builtin_llvm_type("Time.parse").as_deref(),
            Some("%hi_dt_result")
        );
        assert_eq!(
            shared_builtin_llvm_type("Regex.compile").as_deref(),
            Some("%hi_regex_result")
        );
        assert_eq!(
            shared_builtin_llvm_type("Json.parse").as_deref(),
            Some("%hi_json_result")
        );
        assert_eq!(
            shared_builtin_llvm_type("Fs.read").as_deref(),
            Some("%hi_str_result")
        );
        assert_eq!(
            shared_builtin_llvm_type("Fs.list").as_deref(),
            Some("%hi_slist_result")
        );
        assert_eq!(
            shared_builtin_llvm_type("Integer.parse").as_deref(),
            Some("%hi_result")
        );
    }

    /// **说不清就返回 `None`，不许猜。**
    ///
    /// 第一版这里兜底返回 `"i64"`，`21-iter` 立刻挂掉并报「无法确定 的类」——
    /// 因为 `i64` 是个**看起来确定**的值，调用方无法区分「已知是整数」与「不知道」。
    #[test]
    fn unknown_returns_none_instead_of_a_guess() {
        // 泛型占位：具体类型由实参决定。
        assert_eq!(return_text_to_llvm_ty("T"), None);
        assert_eq!(return_text_to_llvm_ty("U"), None);
        // 后端表示不唯一的类型：`Iter<Entry>` 是惰性序列，没有单一聚合。
        assert_eq!(return_text_to_llvm_ty("Iter<Entry>"), None);
        // `Json` 有唯一表示（`%hi_json*`），不该落 None。
        assert_eq!(return_text_to_llvm_ty("Json").as_deref(), Some("%hi_json*"));
        // 文档缺口：查不到就连 `None`。
        //
        // 样本原来用 `Log.debug`——那时它在 `stdlib_types::BACKEND_ONLY` 里。
        // 补齐 log.md 之后它已经答得出 `i64`（见下一条），于是换成一个
        // **文档里确实没有**的名字，保住「查不到 → None」这一条。
        assert_eq!(shared_builtin_llvm_type("Log.noSuchDocumentedMember"), None);
        // 补齐后必须答得出来，且与实际发射的寄存器类型一致（`emit_log_write_parts` 返 i64）。
        assert_eq!(shared_builtin_llvm_type("Log.debug").as_deref(), Some("i64"));
        // 同批补齐的其它项：共享表接管的类型必须与手写表 / 发射器一致。
        assert_eq!(shared_builtin_llvm_type("DateTime.format").as_deref(), Some("i8*"));
        assert_eq!(shared_builtin_llvm_type("DateTime.unixMillis").as_deref(), Some("i64"));
        assert_eq!(shared_builtin_llvm_type("DateTime.inZone").as_deref(), Some("%hi_datetime"));
        assert_eq!(shared_builtin_llvm_type("Fs.join").as_deref(), Some("i8*"));
        assert_eq!(shared_builtin_llvm_type("Process.get").as_deref(), Some("%hi_opt_str"));
        assert_eq!(shared_builtin_llvm_type("Json.stringify").as_deref(), Some("%hi_str_result"));
    }
}

#[cfg(test)]
mod overload_tests {
    use super::*;

    const MISMATCH_SOURCE: &str =
        "fn f(x: Integer) -> Integer => x\nfn f(x: Text) -> Text => x\nprint(f(true))\n";

    fn check_message(src: &str, needle: &str) -> String {
        let root = crate::parser::parse(src).root;
        let table = crate::symbols::collect(&root);
        crate::check::check(&root, &table)
            .into_iter()
            .find(|error| error.message.contains(needle))
            .unwrap_or_else(|| panic!("check 没有给出包含 {needle} 的诊断"))
            .message
    }

    /// 元组只在解释器实现：LLVM 后端必须明确报错并指向文档。
    #[test]
    fn tuple_is_refused_with_a_pointer_to_the_interpreter() {
        let error = compile("let t = (1, 2)\nprint(t)\n").unwrap_err();
        assert!(
            error.contains("元组目前只在解释器实现，LLVM 后端尚未支持"),
            "{error}"
        );
        assert!(error.contains("0004-syntax-baseline.md"), "{error}");
        let error = compile("var (a, b) = (1, 2)\nprint(a)\n").unwrap_err();
        assert!(error.contains("元组解构（var (a, b) = …）"), "{error}");
        let error = compile("var (a, b) = (1, 2, 3)\n").unwrap_err();
        assert!(error.contains("元素个数不匹配"), "{error}");
    }

    #[test]
    fn overload_definition_names_are_mangled() {
        let ir = compile(
            "fn f(x: Integer) -> Integer => x\nfn f(x: Text) -> Text => x\nprint(f(1))\nprint(f(\"a\"))\n",
        )
        .unwrap();
        assert!(ir.contains("@f__1_Integer("), "{ir}");
        assert!(ir.contains("@f__1_Text("), "{ir}");
    }

    #[test]
    fn overload_resolution_error_matches_check() {
        let error = compile(MISMATCH_SOURCE).unwrap_err();
        assert_eq!(error, check_message(MISMATCH_SOURCE, "找不到匹配的重载"));
    }

    #[test]
    fn overload_unknown_argument_error_matches_check() {
        // 真正推不出来的表达式（Cell 在运行期也是 Unknown）：check / 后端 / 解释器报同一条错误
        let src = "fn f(x: Integer) -> Integer => x\nfn f(x: Text) -> Text => x\nlet v = Cell(0)\nprint(f(v))\n";
        let error = compile(src).unwrap_err();
        assert_eq!(error, check_message(src, "无法确定"));
    }

    #[test]
    fn single_declaration_keeps_its_plain_name() {
        let ir = compile("fn f(x: Integer) -> Integer => x\nprint(f(1))\n").unwrap();
        assert!(ir.contains("@f(i64 %x.arg)"), "{ir}");
        assert!(!ir.contains("@f__1_Integer"), "{ir}");
    }
}

#[cfg(test)]
mod record_param_tests {
    use super::*;

    /// 用户给的复现程序：record 作参数，函数体读字段。
    const RECORD_PARAM: &str = "record User {\n    name: Text\n    age: Integer\n}\nfn hi(u: User) -> Text => u.name\nlet u = User(name: \"ada\", age: 36)\nprint(hi(u))\n";

    const RECORD_RETURN: &str = "record User {\n    name: Text\n    age: Integer\n}\nfn make(n: Text) -> User => User(name: n, age: 7)\nlet u = make(\"bob\")\nprint(u.name)\nprint(u.age)\n";

    const CLASS_PARAM: &str = "class Box(let n: Integer) {\n    fn get() -> Integer => n\n}\nfn bump(b: Box) -> Integer => b.get() + 1\nlet b = Box(n: 4)\nprint(bump(b))\n";

    const LIST_USER: &str = "record User {\n    name: Text\n}\nlet users = [User(name: \"a\"), User(name: \"b\")]\nprint(users[0].name)\n";

    const FIELD_LET: &str = "record User {\n    name: Text\n    age: Integer\n}\nlet u = User(name: \"ada\", age: 36)\nlet f = u.name\nprint(f)\n";

    #[test]
    fn record_parameter_is_record_pointer() {
        let ir = compile(RECORD_PARAM).unwrap();
        assert!(ir.contains("define i8* @hi(%User* %u.arg) {"), "{ir}");
        assert!(!ir.contains("@hi(i8* %u.arg)"), "{ir}");
        // 字段读取：从 %User* 上取第 0 个字段（name: i8*）
        assert!(ir.contains("getelementptr %User, %User* %u.arg, i32 0, i32 0"), "{ir}");
    }

    #[test]
    fn record_return_is_record_value() {
        let ir = compile(RECORD_RETURN).unwrap();
        assert!(ir.contains("define %User @make(i8* %n.arg) {"), "{ir}");
        assert!(ir.contains("%u.slot = alloca %User"), "{ir}");
    }

    #[test]
    fn class_parameter_is_class_pointer() {
        let ir = compile(CLASS_PARAM).unwrap();
        assert!(ir.contains("define i64 @bump(%hi_cls_Box* %b.arg) {"), "{ir}");
        assert!(!ir.contains("@bump(i8* %b.arg)"), "{ir}");
    }

    #[test]
    fn record_list_index_reads_field() {
        let ir = compile(LIST_USER).unwrap();
        assert!(ir.contains("%hi_rlist = type { i64, i8** }"), "{ir}");
        assert!(ir.contains("%users.slot = alloca %hi_rlist"), "{ir}");
        assert!(ir.contains("getelementptr i8*, i8**"), "{ir}");
        assert!(ir.contains("getelementptr %User, %User*"), "{ir}");
    }

    #[test]
    fn record_field_binding_uses_field_type() {
        let ir = compile(FIELD_LET).unwrap();
        assert!(ir.contains("%f.slot = alloca i8*"), "{ir}");
        assert!(!ir.contains("%f.slot = alloca i64"), "{ir}");
    }
}


#[cfg(test)]
mod stdlib_constant_and_error_tests {
    use super::*;

    #[test]
    fn integer_constants_are_i64_literals() {
        let ir = compile("print(Integer.Constants.Max)\nprint(Integer.Constants.Min)\n").unwrap();
        assert!(ir.contains("i64 9223372036854775807"), "{ir}");
        assert!(ir.contains("i64 -9223372036854775808"), "{ir}");
    }

    #[test]
    fn integer_constants_namespace_cannot_be_read() {
        let error = compile("print(Integer.Constants)\n").unwrap_err();
        assert_eq!(error, "Integer.Constants 是只读命名空间，不能单独取值");
    }

    #[test]
    fn batch1_stdlib_apis_are_lowered() {
        let ir = compile(
            "print(DateTime.fromUnix(0))
print(Duration.seconds(90))
Log.setLevel(.info)
print(Log.enabled(.debug))
print(Time.Constants.Iso8601)
",
        )
        .unwrap();
        assert!(ir.contains("@hi_time_unix_millis(i64"), "{ir}");
        assert!(ir.contains("@hi_log_enabled(i8*"), "{ir}");
        assert!(ir.contains("yyyy-MM-dd"), "{ir}");
    }

    #[test]
    fn log_trace_level_and_free_function_are_lowered() {
        let ir = compile(
            &format!(
                "Log.setLevel(.trace)
print(Log.level())
log(\"hello\", .info, {{ \"module\": \"checkout\" }})
"
            ),
        )
        .unwrap();
        // 级别名按字面量写进 IR（LLVM 的字符串常量是 c"trace\00" 形态）
        assert!(ir.contains("trace\\00"), "{ir}");
        assert!(ir.contains("@hi_log_set_level_at(i8*"), "{ir}");
        assert!(ir.contains("@hi_log_write(i8*"), "{ir}");
    }

    #[test]
    fn log_bind_and_attach_are_explicit_backend_errors() {
        let error = compile("let l = Log.bind({ \"module\": \"x\" })\n").unwrap_err();
        assert!(error.contains("不支持 Log.bind"), "{error}");
        let src = "interface S {\n    fn emit(e: LogEntry) -> None\n}\nLog.attach(1)\n";
        let error = compile(src).unwrap_err();
        assert!(error.contains("不支持 Log.attach"), "{error}");
    }

    #[test]
    fn map_entries_and_from_are_lowered() {
        let ir = compile(
            "let m = { \"a\": 1 }\nlet es = m.entries()\nprint(es)\nlet back = Map.from(es)\nprint(back)\n",
        )
        .unwrap();
        // 布局本身不是契约：只钉语义点（entries 是「键数组 + 值槽数组」的两段式）
        assert!(ir.contains("%hi_val = type { i64, i64, double, i8* }"), "{ir}");
        assert!(ir.contains("alloca %hi_entries"), "{ir}");
        assert!(ir.contains("getelementptr %hi_entries"), "{ir}");
        assert!(ir.contains("@hi_print_entries_fields("), "{ir}");
        assert!(ir.contains("@hi_map_from_entries_ptr("), "{ir}");
    }

    #[test]
    fn time_constants_namespace_cannot_be_read() {
        let error = compile("print(Time.Constants)
").unwrap_err();
        assert_eq!(error, "Time.Constants 是只读命名空间，不能单独取值");
    }

    #[test]
    fn error_payload_message_is_the_string_itself() {
        let ir = compile(
            "switch Math.factorial(-1) {\n    Ok(v) => print(v)\n    Err(e) => print(e.message())\n}\n",
        )
        .unwrap();
        // message() 不生成新的调用：直接把 e 的 i8* 取出来打印
        assert!(ir.contains("call void @hi_print_str(i8*"), "{ir}");
        assert!(!ir.contains("@hi_message"), "{ir}");
    }
}

/// Map 的值槽：值可以是任意标量 / 记录（见 docs/stdlib/core/map.md）。
#[cfg(test)]
mod map_value_tests {
    use super::*;

    #[test]
    fn value_slot_type_is_declared_once() {
        let ir = compile(r#"let m: Map<Text, Integer> = { "a": 1 }
print(m)
"#)
        .unwrap();
        assert!(ir.contains("%hi_val = type { i64, i64, double, i8* }"), "{ir}");
        assert!(ir.contains("%hi_map = type { i64, i8**, %hi_val* }"), "{ir}");
    }

    #[test]
    fn integer_values_are_boxed_into_the_slot() {
        let ir = compile(r#"let m: Map<Text, Integer> = { "a": 1 }
print(m)
"#)
        .unwrap();
        assert!(ir.contains("call %hi_val* @hi_vals(i64 1)"), "{ir}");
        assert!(ir.contains("insertvalue %hi_val undef, i64 1, 0"), "{ir}");
        assert!(ir.contains("@hi_valprint_0"), "{ir}");
    }

    #[test]
    fn record_values_are_boxed_and_printed_by_the_generated_printer() {
        let ir = compile(r#"record User {
  name: Text
}
let m: Map<Text, User> = { "u": User(name: "ada") }
print(m)
"#)
        .unwrap();
        assert!(ir.contains("@hi_record_box(i64"), "{ir}");
        assert!(ir.contains("@.hi_zero_User = private constant %User zeroinitializer"), "{ir}");
        assert!(ir.contains("void (%hi_val*, %hi_val*)*"), "{ir}");
    }

    #[test]
    fn documented_methods_are_lowered() {
        let ir = compile(r#"let m: Map<Text, Integer> = { "a": 1 }
print(m.has(key: "a"))
print(m.set(key: "b", value: 2))
print(m.remove(key: "a"))
print(m.values())
print(m.mapValues(v => v + 1))
"#)
        .unwrap();
        assert!(ir.contains("@hi_map_has("), "{ir}");
        assert!(ir.contains("@hi_map_set_ptr("), "{ir}");
        assert!(ir.contains("@hi_map_remove_ptr("), "{ir}");
        assert!(ir.contains("@hi_map_values_ints("), "{ir}");
        assert!(ir.contains("@hi_map_map_values("), "{ir}");
        // mapValues 走指针桥接，不按值传 hi_val（Win64 ABI 会不一致）
        assert!(ir.contains("define void @hi_lamv_"), "{ir}");
    }
}

/// 元编程（quote / comptime / 宏展开）在 LLVM 后端的落地口径（见 0026 / 0027）。
#[cfg(test)]
mod metaprogramming_tests {
    use super::*;

    #[test]
    fn quote_becomes_a_string_constant() {
        let ir = compile("let s = quote { a + b }\nprint(s)\n").unwrap();
        assert!(ir.contains("c\"a + b\\00\""), "{ir}");
    }

    #[test]
    fn comptime_caches_in_globals() {
        let ir =
            compile("var n = 0\nlet v = comptime { n = n + 1 }\nprint(v)\nprint(n)\n").unwrap();
        assert!(
            ir.contains("@hi_ct_done.1 = internal global i1 zeroinitializer"),
            "{ir}"
        );
        assert!(
            ir.contains("@hi_ct_val.1 = internal global i64 zeroinitializer"),
            "{ir}"
        );
        assert!(ir.contains("store i1 true, i1* @hi_ct_done.1"), "{ir}");
    }

    #[test]
    fn comptime_rejects_io_at_generation_time() {
        let error = compile("comptime { print(1) }\n").unwrap_err();
        assert_eq!(error, "comptime 块内不能执行 IO：print（见 0026）");
    }

    #[test]
    fn macro_call_expands_at_generation_time() {
        let ir = compile("macro twice(expr) {\n    expr + expr\n}\nprint($$twice(3)$$)\n").unwrap();
        assert!(ir.contains("add i64 3, 3"), "{ir}");
    }

    #[test]
    fn macro_body_locals_are_renamed() {
        let ir = compile(
            "macro withLocal(expr) {\n    let tmp = 1\n    expr + expr + tmp\n}\nlet tmp = 100\nprint($$withLocal(tmp)$$)\n",
        )
        .unwrap();
        assert!(ir.contains("%tmp___macro"), "{ir}");
    }
}



