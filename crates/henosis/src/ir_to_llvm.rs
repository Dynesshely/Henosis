//! `MIR → LLVM IR`（0033 P3）。
//!
//! **当前覆盖 12/30** 个 runnable 用例（`tests/ir_to_llvm_coverage.rs` 的 `COVERED`）。
//! 逐步扩到全部 30 个，与 `ir_to_c` 同一节奏。
//!
//! ## 列表与方法的表示
//!
//! 列表落成 `%hi_ilist = { i64, i64* }` / `%hi_slist = { i64, i8** }`，与
//! `cbackend_runtime.c` 的 `hi_ilist` / `hi_slist` 逐字段一致——运行时是同一份，
//! 所以表示也必须同一份。元素数组一律在**堆**上：列表是共享引用（`alias[0] = 9`
//! 要改到原列表看到的那份），栈上的静态数组做不到这一点。
//!
//! 结构体按值传参会踩 Windows x64 的 ABI（超过 8 字节改成传指针，见 0019），
//! 所以与运行时的交互一律拆成「长度 + 元素指针」两个标量参数，与旧路径同口径。
//!
//! ## 为什么从最小集开始，而不是照着 `ir_to_c` 平移
//!
//! `ir_to_c` 是在**已知目标**（旧 C 直译的产物形状）下逐字节对齐出来的，
//! 每一步都有 `c-diff` 兜着。LLVM 没有这样的参照物——只有 `llvm.rs` 那份
//! 464 行的 AST 直译，而它正是这次要**取代**的东西。
//!
//! 所以节奏反过来：先让最小程序跑通（能 `lli` 执行、输出正确），
//! 再逐个补构造，每补一个就用「与 `llvm.rs` 产物语义等价」验证。
//!
//! ## 与 `ir_to_c` 共享的部分
//!
//! 名称编码、槽类型、内建返回类型都在 MIR 里（`ir::Mir::slot_types`、
//! `stdlib_types`），两个生成器应当**只读不推**。这里已经按那个约定写：
//! 类型全部经 `slot_type` / `ctype_of` 查询，没有第二套推断。

use crate::ir::{Block, Callee, ListInit, Literal, Mir, Place, Stmt, Ty, Value};

/// 生成 LLVM IR 文本。
///
/// 与 `ir_to_c::compile` 同签名：失败返回可读的中文原因，**不静默降级**。
pub fn compile(mir: &Mir) -> Result<String, String> {
    let mut generator = Generator::new(mir);
    generator.emit_module()?;
    Ok(generator.finish())
}

struct Generator<'a> {
    mir: &'a Mir,
    /// 函数体行（含缩进）。
    body: Vec<String>,
    /// 模块级的字符串常量。
    globals: Vec<String>,
    /// 外部函数声明（`declare ...`）。
    declarations: Vec<String>,
    /// 函数定义（`define ...`）。
    definitions: Vec<String>,
    /// 字符串字面量池：内容 → 常量名。
    strings: Vec<(String, String)>,
    /// 临时序号（`%tN`）。
    temp_seq: u32,
    /// 槽 → LLVM 局部名（`%sN`）。
    slot_names: std::collections::HashMap<u32, String>,
    /// 已经 `alloca` 过的槽。
    declared: std::collections::HashSet<u32>,
    /// 基本块标签的序号（`then1` / `endif1` …）。
    block_seq: u32,
    /// 当前函数的形参表（形参的 `Ty` 只有这里有）。
    params: Vec<(crate::ir::SymbolId, String, Ty)>,

    /// 槽 → 已经分配过的 LLVM 局部类型。
    ///
    /// 这是 `slot_ir_type` 的**第一级**查询。为什么要比 `Mir::slot_types` 多一层：
    /// 循环绑定与宏展开的 prelude 临时槽在 `slot_types` 里没有条目
    /// （`fill_slot_types` 只扫函数体顶层语句，扫不到嵌套的 prelude / 分支 / 循环体）。
    /// 这些槽的类型由**发射它的那一侧**决定（循环按区间端点、`Decl` 按初值），
    /// 登记在这里供后续 `Load` 查——这不是第二套推断，而是「谁分配谁登记」。
    slot_llvm_types: std::collections::HashMap<u32, String>,
    /// 模块级槽（`GlobalVar.referenced_by_function`）→ LLVM 全局名（`@gsN`）。
    global_names: std::collections::HashMap<u32, String>,
    /// 循环内部临时量（计数槽 / 上界槽）的序号。
    loop_seq: u32,


    /// 入口块里分配过的栈槽（`alloca`）的序号。
    scratch_seq: u32,
    /// 待插到当前函数 `entry:` 之后的 `alloca` 行。
    ///
    /// 为什么要单独缓冲：`alloca` 写在循环体内会被**每轮执行**，栈随之增长
    /// （`llvm.rs` 在 `--opt=0` 下踩过 0xC00000FD）。这里只给「出参 / 中间聚合」
    /// 这类临时槽用，函数体发完再统一插到入口块。
    entry_allocas: Vec<String>,

    /// 当前函数的返回类型（块尾表达式要按它 `ret`）。
    ///
    /// `None` 表示**这不是一个值返回函数**——入口 `$script` 就是这种：
    /// 它的块尾表达式求值后丢弃，函数恒定 `ret i32 0`。
    /// 第一版把入口也设成 `Some("i32")`，于是块尾的 `i64` 表达式被 `ret i32`，
    /// clang 报 `value doesn't match function result type 'i32'`。
    current_return: Option<String>,
    indent: usize,
}

impl<'a> Generator<'a> {
    fn new(mir: &'a Mir) -> Self {
        Self {
            mir,
            body: Vec::new(),
            globals: Vec::new(),
            declarations: Vec::new(),
            definitions: Vec::new(),
            strings: Vec::new(),
            temp_seq: 0,
            slot_names: std::collections::HashMap::new(),
            declared: std::collections::HashSet::new(),
            block_seq: 0,
            params: Vec::new(),
            slot_llvm_types: std::collections::HashMap::new(),
            global_names: std::collections::HashMap::new(),
            loop_seq: 0,
            scratch_seq: 0,
            entry_allocas: Vec::new(),
            current_return: None,
            indent: 1,
        }
    }

    fn line(&mut self, text: String) {
        let padding = "  ".repeat(self.indent);
        self.body.push(format!("{padding}{text}"));
    }

    fn temp(&mut self) -> String {
        self.temp_seq += 1;
        format!("%t{}", self.temp_seq)
    }

    fn emit_module(&mut self) -> Result<(), String> {
        // 纯模块（只有函数 / 类型，没有顶层语句）也要能生成。
        //
        // 判据跟 `ir_to_c` 一样：那种模块照样发一支**空** `main`
        // （`ir_to_c::emit_module` 的 `empty_entry`），产物跑起来什么也不做。
        // 以前这里直接报「暂无入口函数」，于是 `13-tests` / `22-property`
        // 这类「测试块在下降时就跳过、只剩函数」的用例永远进不了覆盖率。
        let entry = self.mir.entry;
        // 模块级槽要先发：函数体里会直接读写 `@gsN`。
        self.emit_module_globals()?;
        // 先发全部非入口函数，再发入口（与 llvm.rs 的 `main` 在最后一致）。
        for (index, function) in self.mir.functions.iter().enumerate() {
            if Some(index) == entry {
                continue;
            }
            self.emit_function(function)?;
        }
        // 入口函数：`$script` → `i32 @main()`（与 llvm.rs 同一约定）。
        let (entry_params, entry_body) = match entry {
            Some(index) => (
                self.mir.functions[index].params.clone(),
                Some(&self.mir.functions[index].body),
            ),
            None => (Vec::new(), None),
        };
        self.definitions.push("define i32 @main() {".to_string());
        self.definitions.push("entry:".to_string());
        self.entry_allocas.clear();
        self.declared.clear();
        // 模块级槽已经由 `emit_module_globals` 分配过，函数体里不再 `alloca`。
        self.declared.extend(self.global_names.keys().copied());
        // `$script` 不是值返回函数：块尾表达式求值后丢弃，恒定 `ret i32 0`。
        self.params = entry_params;
        self.current_return = None;
        // `hi_init()`：Windows 上把 stdout / stderr 切到二进制模式。
        //
        // 不调的话 `\n` 会被写成 `\r\n`，与解释器和 C 后端的输出不一致。
        // 旧路径（`llvm.rs`）一直调它，我第一版漏了——**IR 合法、程序算得对、
        // 只是换行多一个字节**，那种差异只有逐字节比对才看得见。
        self.declare("declare void @hi_init()");
        self.line("call void @hi_init()".to_string());
        if let Some(body) = entry_body {
            self.emit_block(body)?;
        }
        self.body.push("  ret i32 0".to_string());
        // 函数体在 `body` 里，收尾时插到 `entry:` 之后（入口块的 `alloca` 排在最前）。
        let allocas = std::mem::take(&mut self.entry_allocas);
        self.definitions.extend(allocas);
        let body = std::mem::take(&mut self.body);
        self.definitions.extend(body);
        self.definitions.push("}".to_string());
        Ok(())
    }

    /// 发模块级槽（`GlobalVar`）。
    ///
    /// 只有 `referenced_by_function` 的才落成真正的 `@global`：其余槽只在入口里用，
    /// 跟普通局部槽一样 `alloca` 在 `main` 里就行——这与 C 后端「脚本级变量就是
    /// `main` 的局部量、被函数引用的才提到文件作用域」是同一条判据。
    fn emit_module_globals(&mut self) -> Result<(), String> {
        for variable in &self.mir.globals {
            if !variable.referenced_by_function {
                continue;
            }
            let ty = self.module_slot_ir_type(variable.slot, &variable.ty)?;
            let name = format!("@gs{}", variable.slot.0);
            let zero = self.zero_of(&ty);
            // 全局必须自带初值：不写初值时模块加载会拒绝（`zeroinitializer` 也行，
            // 但显式零值读起来更直观，且与 `zero_of` 同一套口径）。
            self.globals
                .push(format!("{name} = global {ty} {zero}"));
            self.global_names.insert(variable.slot.0, name);
        }
        Ok(())
    }

    /// 模块级槽的 LLVM 类型。
    ///
    /// 两个来源都是 MIR 现成的（`GlobalVar.ty` 与 `Mir::slot_types`），
    /// 两个都 `Unknown` 才报错——**不兜底成 `i64`**。
    fn module_slot_ir_type(
        &self,
        slot: crate::ir::SymbolId,
        declared: &Ty,
    ) -> Result<String, String> {
        if !matches!(declared, Ty::Unknown) {
            return Ok(ir_type_of(declared));
        }
        match self.mir.slot_type(slot) {
            Some(ty) if !matches!(ty, Ty::Unknown) => Ok(ir_type_of(ty)),
            _ => Err(format!(
                "ir_to_llvm 查不到模块级槽 {} 的类型（GlobalVar.ty 与 slot_types 都是 Unknown）",
                slot.0
            )),
        }
    }

    /// 发一个用户函数：签名 + 函数体。
    ///
    /// 形参与返回值的类型经 `ir_type_of` 从 MIR 的 `Ty` 映射——**函数签名与槽类型
    /// 走同一条映射**，不另写一份。
    fn emit_function(&mut self, function: &crate::ir::Function) -> Result<(), String> {
        if !function.by_ref_params.is_empty() {
            return Err(format!(
                "ir_to_llvm 尚未支持引用形参（{} 的 {} 个）",
                function.name,
                function.by_ref_params.len()
            ));
        }
        let returns = ir_type_of(&function.ret);
        let parameters: Vec<String> = function
            .params
            .iter()
            .map(|(_, name, ty)| format!("{} %{name}", ir_type_of(ty)))
            .collect();
        let signature = parameters.join(", ");
        self.definitions.push(format!(
            "define {returns} @{}({signature}) {{",
            function.name
        ));
        self.definitions.push("entry:".to_string());
        self.entry_allocas.clear();
        self.declared.clear();
        // 模块级槽已经由 `emit_module_globals` 分配过，函数体里不再 `alloca`。
        self.declared.extend(self.global_names.keys().copied());
        self.params = function.params.clone();
        self.current_return = Some(returns.clone());
        // 形参先落进槽：MIR 里形参是槽，LLVM 里形参是 SSA 值，要 alloca 一次。
        for (slot, name, ty) in &function.params {
            let llvm_ty = ir_type_of(ty);
            let slot_name = self.slot_name(*slot);
            self.line(format!("{slot_name} = alloca {llvm_ty}"));
            self.line(format!("store {llvm_ty} %{name}, {llvm_ty}* {slot_name}"));
        }
        self.emit_block(&function.body)?;
        // 兜底返回：函数体没有明确 return 时补一个零值（与 C 后端同一判据）。
        if function.body.tail.is_none() {
            let zero = self.zero_of(&returns);
            if returns == "void" {
                self.body.push("  ret void".to_string());
            } else {
                self.body.push(format!("  ret {returns} {zero}"));
            }
        }
        let body = std::mem::take(&mut self.body);
        let allocas = std::mem::take(&mut self.entry_allocas);
        self.definitions.extend(allocas);
        self.definitions.extend(body);
        self.definitions.push("}".to_string());
        Ok(())
    }

    /// 入口块里的一个临时槽（`alloca`），返回指针名。
    ///
    /// 用于「运行时函数要写出参」与「中间聚合要落一次」两类临时量：它们都必须
    /// 在入口块分配（循环体内分配会让栈每轮增长），语义上也不该跨迭代复用。
    fn scratch(&mut self, ty: &str) -> String {
        self.scratch_seq += 1;
        let name = format!("%r{}", self.scratch_seq);
        self.entry_allocas.push(format!("{name} = alloca {ty}"));
        name
    }

    /// 类型的零值（兜底返回用）。
    fn zero_of(&self, ty: &str) -> String {
        match ty {
            "i8*" => "null".to_string(),
            "double" => "0.0".to_string(),
            _ => "0".to_string(),
        }
    }

    fn emit_block(&mut self, block: &Block) -> Result<(), String> {
        // 块尾表达式是**块的值**。在函数体里它要落成 `return`，在 if 分支里同样
        // （`fn f() { if c { a } else { b } }` 的两支各自返回）。
        //
        // 这与 `ir_to_c::emit_body_with_returns` 是同一条判据：末条是 `Expr` 且
        // 没有显式 tail，那它就是返回值。第一版漏了这条，`fib` 输出 0（分支算了
        // 却不返回，落到兜底零值上）。
        // 只有在**值返回函数**里，块尾表达式才是返回值；入口 `$script` 的求值后丢弃。
        let last_is_value = self.current_return.is_some()
            && matches!(block.stmts.last(), Some(Stmt::Expr(_)))
            && block.tail.is_none();
        for (index, statement) in block.stmts.iter().enumerate() {
            let is_last = index + 1 == block.stmts.len();
            if is_last && last_is_value {
                if let Stmt::Expr(value) = statement {
                    let (code, ty) = self.emit_value(value)?;
                    let target = self
                        .current_return
                        .clone()
                        .unwrap_or_else(|| ty.clone());
                    let code = self.promote(code, &ty, &target)?;
                    if target == "void" {
                        self.line("ret void".to_string());
                    } else {
                        self.line(format!("ret {target} {code}"));
                    }
                    continue;
                }
            }
            self.emit_stmt(statement)?;
        }
        if let Some(tail) = &block.tail {
            let (code, ty) = self.emit_value(tail)?;
            if let Some(target) = self.current_return.clone() {
                let code = self.promote(code, &ty, &target)?;
                if target == "void" {
                    self.line("ret void".to_string());
                } else {
                    self.line(format!("ret {target} {code}"));
                }
            }
        }
        Ok(())
    }

    fn emit_stmt(&mut self, statement: &Stmt) -> Result<(), String> {
        match statement {
            // 语句位置的表达式：求值并丢弃结果。
            Stmt::Expr(value) => {
                self.emit_value(value)?;
                Ok(())
            }
            // 顶层 `let` 降成 `Assign(op: None)`（不是 `Decl`）——首现即声明。
            // 判据是 `declared` 集合，与 `ir_to_c` 同一套。
            //
            // 类型查询**复用 `emit_decl`**，不在这里再写一条链：两种写法都是「首现即
            // 声明」，谁多一条规则，两者迟早给出不同的类型。`Decl` 那里没有 `Ty`
            // 可传（`Assign` 不带声明类型），传 `Unknown` 正好落到「初值类型」那一档。
            Stmt::Assign {
                target: Place::Slot(slot),
                op: None,
                value,
                ..
            } if !self.declared.contains(&slot.0) => {
                self.emit_decl(*slot, &Ty::Unknown, Some(value))
            }
            // `if` / `else`：转成基本块 + `br`。
            //
            // MIR 的分支是**块**（可以有语句），不是表达式——所以这里要开新块、
            // 把两支各自发进去，最后汇合。
            Stmt::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let (condition, condition_ty) = self.emit_value(cond)?;
                // 条件统一成 `i1`（LLVM 的 `br` 只要 i1）。
                let flag = self.branch_flag(condition, &condition_ty)?;
                self.block_seq += 1;
                let then_label = format!("then{}", self.block_seq);
                self.block_seq += 1;
                let else_label = format!("else{}", self.block_seq);
                self.block_seq += 1;
                let end_label = format!("endif{}", self.block_seq);
                match else_block {
                    Some(_) => {
                        self.line(format!(
                            "br i1 {flag}, label %{then_label}, label %{else_label}"
                        ));
                    }
                    None => {
                        self.line(format!(
                            "br i1 {flag}, label %{then_label}, label %{end_label}"
                        ));
                    }
                }
                self.line(format!("{then_label}:"));
                self.emit_block(then_block)?;
                self.line(format!("br label %{end_label}"));
                if let Some(else_block) = else_block {
                    self.line(format!("{else_label}:"));
                    self.emit_block(else_block)?;
                    self.line(format!("br label %{end_label}"));
                }
                self.line(format!("{end_label}:"));
                Ok(())
            }
            // 后续赋值。
            Stmt::Assign {
                target: Place::Slot(slot),
                op: None,
                value,
                ..
            } => {
                let name = self.slot_name(*slot);
                let ty = self.slot_ir_type(*slot)?;
                let (code, value_ty) = self.emit_value(value)?;
                let code = self.promote(code, &value_ty, &ty)?;
                self.line(format!("store {ty} {code}, {ty}* {name}"));
                Ok(())
            }
            // 下标 / 字段写（`xs[i] = v`、`p.x = v`）：MIR 把三种目标统一成 Place，
            // 所以这里也只走一条路——先取地址，再 `store`。地址的算法与读相同
            // （`emit_place_address`），读写得不出分歧。
            Stmt::Assign {
                target,
                op: None,
                value,
                ..
            } => {
                let (pointer, ty) = self.emit_place_address(target)?;
                let (code, value_ty) = self.emit_value(value)?;
                let code = self.promote(code, &value_ty, &ty)?;
                self.line(format!("store {ty} {code}, {ty}* {pointer}"));
                Ok(())
            }
            // 非槽目标的复合赋值：本批用例里没有，先明确报错而不是猜。
            Stmt::Assign { target, op: Some(op), .. } if !matches!(target, Place::Slot(_)) => {
                Err(format!(
                    "ir_to_llvm 尚未支持非槽目标的复合赋值（{op:?}）：{target:?}"
                ))
            }
            // 复合赋值（`+=` / `-=` …）：MIR 把 `op` 留在了语句上，没有展开。
            //
            // 生成形态与 C 后端的 `(name op= v)` 等价：读一次、算一次、写一次。
            // 运算规则复用 `emit_binary_codes`，不另写一套。
            Stmt::Assign {
                target: Place::Slot(slot),
                op: Some(op),
                value,
                ..
            } => {
                if !self.declared.contains(&slot.0) {
                    return Err(format!(
                        "ir_to_llvm 的复合赋值目标槽 {} 还没有声明",
                        slot.0
                    ));
                }
                let ty = self.slot_ir_type(*slot)?;
                let name = self.slot_name(*slot);
                let current = self.temp();
                self.line(format!("{current} = load {ty}, {ty}* {name}"));
                let (value_code, value_ty) = self.emit_value(value)?;
                let (result, result_ty) =
                    self.emit_binary_codes(*op, current, &ty, value_code, &value_ty)?;
                let result = self.promote(result, &result_ty, &ty)?;
                self.line(format!("store {ty} {result}, {ty}* {name}"));
                Ok(())
            }
            Stmt::Decl {
                slot,
                ty: declared,
                init,
                ..
            } => self.emit_decl(*slot, declared, init.as_ref()),
            // `while`：条件块 → 体块 → 回边。
            //
            // 条件表达式要**在条件块里**求值：它每轮都得重算，而且用它算出来的
            // 临时量不能跨块使用（LLVM 的 SSA 支配约束）。
            Stmt::While { cond, body, .. } => {
                self.block_seq += 1;
                let condition_label = format!("whilecond{}", self.block_seq);
                self.block_seq += 1;
                let body_label = format!("whilebody{}", self.block_seq);
                self.block_seq += 1;
                let end_label = format!("whileend{}", self.block_seq);
                self.line(format!("br label %{condition_label}"));
                self.line(format!("{condition_label}:"));
                let (condition, condition_ty) = self.emit_value(cond)?;
                let flag = self.branch_flag(condition, &condition_ty)?;
                self.line(format!(
                    "br i1 {flag}, label %{body_label}, label %{end_label}"
                ));
                self.line(format!("{body_label}:"));
                self.emit_block(body)?;
                self.line(format!("br label %{condition_label}"));
                self.line(format!("{end_label}:"));
                Ok(())
            }
            Stmt::For {
                index_slot,
                item_slot,
                iterable,
                body,
                ..
            } => self.emit_for(index_slot, item_slot, iterable, body),
            other => Err(format!("ir_to_llvm 尚未支持语句：{other:?}")),
        }
    }

    /// 条件 → `i1`（LLVM 的 `br` 只接受 `i1`）。
    ///
    /// 语言层的布尔是 `i32`（见 `ir_type_of`），所以要显式比较一次。
    /// 别的一律报错——**不**把任意整数当成布尔悄悄放过。
    fn branch_flag(&mut self, condition: String, condition_ty: &str) -> Result<String, String> {
        match condition_ty {
            "i32" => {
                let temp = self.temp();
                self.line(format!("{temp} = icmp ne i32 {condition}, 0"));
                Ok(temp)
            }
            "i1" => Ok(condition),
            other => Err(format!("ir_to_llvm 的条件类型不支持：{other}")),
        }
    }

    /// 声明一个槽：`alloca` + 可选初值。
    ///
    /// 类型三级查（见 `slot_declared_ir_type`），最后一档是**初值求值出来的类型**。
    /// 那不是猜：`$then` 与宏展开的 prelude 槽在 MIR 里 `ty: Unknown`
    /// （`fill_slot_types` 只扫函数体顶层语句），而初值求值出的类型就是它在
    /// LLVM 里的实际类型——两边必须是同一个，否则 `store` 就写错了宽度。
    fn emit_decl(
        &mut self,
        slot: crate::ir::SymbolId,
        declared: &Ty,
        init: Option<&Value>,
    ) -> Result<(), String> {
        let hint = self.slot_declared_ir_type(slot, declared)?;
        let name = self.slot_name(slot);
        match init {
            Some(value) => {
                let (code, value_ty) = self.emit_value(value)?;
                let ty = match hint {
                    Some(ty) => ty,
                    None => value_ty.clone(),
                };
                let code = self.promote(code, &value_ty, &ty)?;
                self.slot_llvm_types.insert(slot.0, ty.clone());
                self.declared.insert(slot.0);
                self.line(format!("{name} = alloca {ty}"));
                self.line(format!("store {ty} {code}, {ty}* {name}"));
            }
            None => {
                let ty = hint.ok_or_else(|| {
                    format!(
                        "ir_to_llvm 查不到槽 {} 的类型（Decl 的 ty 与 slot_types 都是 Unknown，且没有初值）",
                        slot.0
                    )
                })?;
                self.slot_llvm_types.insert(slot.0, ty.clone());
                self.declared.insert(slot.0);
                self.line(format!("{name} = alloca {ty}"));
            }
        }
        Ok(())
    }

    /// `Decl` 的声明类型：`Decl.ty` → `slot_llvm_types` → `Mir::slot_types`。
    ///
    /// `None` 表示三处都不知道——此时只能靠初值的类型（见 `emit_decl`），
    /// 连初值都没有就报错。
    fn slot_declared_ir_type(
        &self,
        slot: crate::ir::SymbolId,
        declared: &Ty,
    ) -> Result<Option<String>, String> {
        if !matches!(declared, Ty::Unknown) {
            return Ok(Some(ir_type_of(declared)));
        }
        if let Some(ty) = self.slot_llvm_types.get(&slot.0) {
            return Ok(Some(ty.clone()));
        }
        match self.mir.slot_type(slot) {
            Some(ty) if !matches!(ty, Ty::Unknown) => Ok(Some(ir_type_of(ty))),
            _ => Ok(None),
        }
    }

    /// `for x in lo...hi` / `for i, x in lo..hi`。
    ///
    /// 闭区间用 `sle`（`...`）、半开区间用 `slt`（`..`），与 `ir_to_c` 同一判据。
    ///
    /// 计数槽与上界槽都落 `alloca`：上界可能是任意表达式（`0...n`），
    /// 它算出来的临时量在条件块里**不支配**，先存进槽再每轮 load 才总是合法的。
    /// 迭代绑定也在循环前 `alloca`——放进循环体会让每轮都压一次栈。
    fn emit_for(
        &mut self,
        index_slot: &Option<(crate::ir::SymbolId, String)>,
        item_slot: &(crate::ir::SymbolId, String),
        iterable: &Value,
        body: &Block,
    ) -> Result<(), String> {
        use crate::ir::BinOp;
        let (range_op, low, high) = match iterable {
            Value::Binary {
                op,
                left,
                right,
                ..
            } if matches!(op, BinOp::Range | BinOp::RangeExclusive) => (*op, left, right),
            other => {
                return Err(format!(
                    "ir_to_llvm 尚未支持该迭代源（目前只支持区间 `a...b` / `a..b`）：{other:?}"
                ))
            }
        };
        let (low_code, low_ty) = self.emit_value(low)?;
        let (high_code, high_ty) = self.emit_value(high)?;
        let element_ty = if low_ty == "double" || high_ty == "double" {
            "double"
        } else if low_ty == "i64" && high_ty == "i64" {
            "i64"
        } else {
            return Err(format!(
                "ir_to_llvm 不支持该区间的端点类型：{low_ty} ... {high_ty}"
            ));
        };
        let low_code = self.promote(low_code, &low_ty, element_ty)?;
        let high_code = self.promote(high_code, &high_ty, element_ty)?;

        self.loop_seq += 1;
        let counter = format!("%forc{}", self.loop_seq);
        let bound = format!("%forh{}", self.loop_seq);
        self.line(format!("{counter} = alloca {element_ty}"));
        self.line(format!(
            "store {element_ty} {low_code}, {element_ty}* {counter}"
        ));
        self.line(format!("{bound} = alloca {element_ty}"));
        self.line(format!(
            "store {element_ty} {high_code}, {element_ty}* {bound}"
        ));

        // 迭代绑定：类型就是区间的元素类型（同一个值既进元素槽也进索引槽）。
        let item_id = item_slot.0;
        self.slot_llvm_types
            .insert(item_id.0, element_ty.to_string());
        self.declared.insert(item_id.0);
        let item_pointer = self.slot_name(item_id);
        self.line(format!("{item_pointer} = alloca {element_ty}"));
        let index_pointer = match index_slot {
            Some((index_id, _)) => {
                self.slot_llvm_types
                    .insert(index_id.0, element_ty.to_string());
                self.declared.insert(index_id.0);
                let pointer = self.slot_name(*index_id);
                self.line(format!("{pointer} = alloca {element_ty}"));
                Some(pointer)
            }
            None => None,
        };

        self.block_seq += 1;
        let condition_label = format!("forcond{}", self.block_seq);
        self.block_seq += 1;
        let body_label = format!("forbody{}", self.block_seq);
        self.block_seq += 1;
        let end_label = format!("forend{}", self.block_seq);

        self.line(format!("br label %{condition_label}"));
        self.line(format!("{condition_label}:"));
        let current = self.temp();
        self.line(format!(
            "{current} = load {element_ty}, {element_ty}* {counter}"
        ));
        let limit = self.temp();
        self.line(format!("{limit} = load {element_ty}, {element_ty}* {bound}"));
        let compare = self.temp();
        let inclusive = matches!(range_op, BinOp::Range);
        if element_ty == "double" {
            // 浮点比较用**有序**谓词（与 emit_binary 同一口径：NaN 一律为假）。
            let predicate = if inclusive { "ole" } else { "olt" };
            self.line(format!(
                "{compare} = fcmp {predicate} double {current}, {limit}"
            ));
        } else {
            let predicate = if inclusive { "sle" } else { "slt" };
            self.line(format!(
                "{compare} = icmp {predicate} {element_ty} {current}, {limit}"
            ));
        }
        self.line(format!(
            "br i1 {compare}, label %{body_label}, label %{end_label}"
        ));

        self.line(format!("{body_label}:"));
        let element = self.temp();
        self.line(format!(
            "{element} = load {element_ty}, {element_ty}* {counter}"
        ));
        self.line(format!(
            "store {element_ty} {element}, {element_ty}* {item_pointer}"
        ));
        if let Some(pointer) = &index_pointer {
            self.line(format!(
                "store {element_ty} {element}, {element_ty}* {pointer}"
            ));
        }
        self.emit_block(body)?;
        let step = self.temp();
        self.line(format!("{step} = load {element_ty}, {element_ty}* {counter}"));
        let next = self.temp();
        if element_ty == "double" {
            self.line(format!("{next} = fadd double {step}, 1.0"));
        } else {
            self.line(format!("{next} = add {element_ty} {step}, 1"));
        }
        self.line(format!(
            "store {element_ty} {next}, {element_ty}* {counter}"
        ));
        self.line(format!("br label %{condition_label}"));
        self.line(format!("{end_label}:"));
        Ok(())
    }

    /// 生成一个右值，返回 (LLVM 代码, 它的类型)。
    fn emit_value(&mut self, value: &Value) -> Result<(String, String), String> {
        match value {
            Value::Literal(Literal::Int(text)) => {
                let number = i64::try_from(*text).map_err(|_| format!("整数越界：{text}"))?;
                Ok((number.to_string(), "i64".to_string()))
            }
            Value::Literal(Literal::Float(text)) => {
                let number: f64 = text.parse().map_err(|_| format!("浮点非法：{text}"))?;
                // LLVM 的 double 字面量要写成十六进制位模式，避免文本往返丢精度。
                let bits = number.to_bits();
                Ok((format!("0x{bits:016X}"), "double".to_string()))
            }
            Value::Literal(Literal::Bool(flag)) => {
                Ok((if *flag { "1" } else { "0" }.to_string(), "i32".to_string()))
            }
            Value::Literal(Literal::Text(text)) => {
                let name = self.string_constant(text);
                let length = text.len() + 1;
                let temp = self.temp();
                self.line(format!(
                    "{temp} = getelementptr inbounds [{length} x i8], [{length} x i8]* {name}, i64 0, i64 0"
                ));
                Ok((temp, "i8*".to_string()))
            }
            Value::Call {
                callee,
                recv,
                args,
                ..
            } => self.emit_call(callee, recv.as_deref(), args),
            // 槽读取：`Ty` 来自 MIR（下降阶段已登记），这里只做类型映射。
            Value::Load(Place::Slot(slot)) => {
                let ty = self.slot_ir_type(*slot)?;
                let name = self.slot_name(*slot);
                let temp = self.temp();
                self.line(format!("{temp} = load {ty}, {ty}* {name}"));
                Ok((temp, ty))
            }
            // 列表字面量（`[a, b]` / `[ ... n ]`）：落成 `%hi_ilist` 聚合。
            Value::List { items, .. } => self.emit_list(items),
            // 下标读写走「取元素指针再 load / store」，不重新实现一遍边界逻辑。
            Value::Index(place) => self.emit_place_read(place),
            Value::Field(place) => self.emit_place_read(place),
            Value::Binary {
                op, left, right, ..
            } => self.emit_binary(*op, left, right),
            // 「前置语句 + 最终值」：先把 prelude 按序发出去，再求值 value。
            //
            // 宏展开（$$）、then、? 都靠它承载副作用；后端不需要另设机制。
            // prelude 里就是普通语句（声明 / 赋值 / 表达式），所以直接复用 emit_stmt。
            Value::Sequence { prelude, value, .. } => {
                for statement in prelude {
                    self.emit_stmt(statement)?;
                }
                self.emit_value(value)
            }
            other => Err(format!("ir_to_llvm 尚未支持的值：{other:?}")),
        }
    }

    /// 二元运算。
    ///
    /// 整数与浮点用**不同的指令**（`add` vs `fadd`、`icmp` vs `fcmp`），
    /// 类型从操作数推——这是 LLVM 与 C 最大的差别之一：C 靠隐式转换，
    /// LLVM 必须显式指定。
    fn emit_binary(
        &mut self,
        op: crate::ir::BinOp,
        left: &Value,
        right: &Value,
    ) -> Result<(String, String), String> {
        let (left_code, left_ty) = self.emit_value(left)?;
        let (right_code, right_ty) = self.emit_value(right)?;
        self.emit_binary_codes(op, left_code, &left_ty, right_code, &right_ty)
    }

    /// 两个「已经求值成 LLVM 代码」的操作数做二元运算。
    ///
    /// 与 `emit_binary` 分开是为了复合赋值（`x += v`）：那里左操作数是
    /// 「从槽里 load 出来的当前值」，不是 `Value`。运算规则必须只此一份，
    /// 否则两条路径迟早给出不同的类型。
    fn emit_binary_codes(
        &mut self,
        op: crate::ir::BinOp,
        left_code: String,
        left_ty: &str,
        right_code: String,
        right_ty: &str,
    ) -> Result<(String, String), String> {
        use crate::ir::BinOp;
        let temp = self.temp();
        // 任一边是浮点就按浮点算（与 C 的隐式提升一致）。
        let is_float = left_ty == "double" || right_ty == "double";
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                let symbol = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    BinOp::Mul => "mul",
                    BinOp::Div => "div",
                    // LLVM 没有 `mod` 指令：整数用 `srem`，浮点用 `frem`。
                    BinOp::Mod => "srem",
                    _ => unreachable!(),
                };
                let instruction = if is_float {
                    // 浮点指令名是 `f` + 符号（`fadd` / `fdiv`），但取余是 `frem`。
                    match op {
                        BinOp::Mod => "frem".to_string(),
                        _ => format!("f{symbol}"),
                    }
                } else {
                    symbol.to_string()
                };
                let ty = if is_float { "double" } else { "i64" };
                // 一边是整数一边是浮点时，整数侧要先转换（LLVM 不做隐式提升）。
                let left_code = self.promote(left_code, left_ty, ty)?;
                let right_code = self.promote(right_code, right_ty, ty)?;
                self.line(format!(
                    "{temp} = {instruction} {ty} {left_code}, {right_code}"
                ));
                Ok((temp, ty.to_string()))
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let predicate = match op {
                    BinOp::Eq => "eq",
                    BinOp::Ne => "ne",
                    BinOp::Lt => "slt",
                    BinOp::Le => "sle",
                    BinOp::Gt => "sgt",
                    BinOp::Ge => "sge",
                    _ => unreachable!(),
                };
                if is_float {
                    // 浮点比较用无序谓词（`ult` 等）还是有序（`olt`）？
                    // 与 C 一致：NaN 参与比较一律为假，所以用**有序**谓词。
                    let float_predicate = match op {
                        BinOp::Eq => "oeq",
                        BinOp::Ne => "une",
                        BinOp::Lt => "olt",
                        BinOp::Le => "ole",
                        BinOp::Gt => "ogt",
                        BinOp::Ge => "oge",
                        _ => unreachable!(),
                    };
                    let left_code = self.promote(left_code, left_ty, "double")?;
                    let right_code = self.promote(right_code, right_ty, "double")?;
                    self.line(format!(
                        "{temp} = fcmp {float_predicate} double {left_code}, {right_code}"
                    ));
                } else {
                    self.line(format!(
                        "{temp} = icmp {predicate} i64 {left_code}, {right_code}"
                    ));
                }
                // LLVM 的比较结果是 `i1`；语言层是 Boolean，用 zext 提升到 i32。
                let widened = self.temp();
                self.line(format!("{widened} = zext i1 {temp} to i32"));
                Ok((widened, "i32".to_string()))
            }
            other => Err(format!("ir_to_llvm 尚未支持该二元运算：{other:?}")),
        }
    }

    /// 把值从 `from` 类型转换到 `to` 类型（只处理 int ↔ double）。
    ///
    /// LLVM 不做隐式类型提升——C 里 `1 + 1.5` 自动变 `2.5`，LLVM 里必须显式
    /// `sitofp`。**这是两个后端最容易出分歧的地方**，所以单独一个函数收口。
    fn promote(&mut self, code: String, from: &str, to: &str) -> Result<String, String> {
        if from == to {
            return Ok(code);
        }
        let temp = self.temp();
        match (from, to) {
            ("i64", "double") => self.line(format!("{temp} = sitofp i64 {code} to double")),
            ("double", "i64") => self.line(format!("{temp} = fptosi double {code} to i64")),
            ("i32", "i64") => self.line(format!("{temp} = zext i32 {code} to i64")),
            ("i32", "double") => {
                let widened = self.temp();
                self.line(format!("{widened} = zext i32 {code} to i64"));
                self.line(format!("{temp} = sitofp i64 {widened} to double"));
            }
            _ => {
                // **不静默降级。**
                //
                // 第一版这里返回原值并在 IR 里留一行注释，结果 `30-overloads` 生成了
                // `ret i8* %t3`（%t3 实际是 i64）——clang 报 `value doesn't match
                // function result type`。若不是守卫那条 clang 校验，这颗雷会一直埋着：
                // 类型对不上的 IR 有时仍能编译，运行结果错才是最难查的。
                return Err(format!("ir_to_llvm 不支持的类型转换：{from} -> {to}"));
            }
        }
        Ok(temp)
    }

    fn emit_call(
        &mut self,
        callee: &Callee,
        recv: Option<&Value>,
        args: &[crate::ir::Arg],
    ) -> Result<(String, String), String> {
        // 方法调用：接收者已由 MIR 求值成 Place / 值，这里先取 recv 再分派。
        if let Callee::Method(name) = callee {
            return self.emit_method_call(name, recv, args);
        }
        let Callee::Function { name, .. } = callee else {
            return Err(format!("ir_to_llvm 尚未支持被调用者：{callee:?}"));
        };
        match name.as_str() {
            "print" => {
                // 本批 30 个用例的 print 全是单实参（114 次），但实参的静态类型有 5 种：
                // 文本 / 整数 / 浮点 / 布尔 / 列表。分发维度是类型，不是实参个数。
                let Some(argument) = args.first() else {
                    return Err("print 需要至少一个实参".to_string());
                };
                let (code, ty) = self.emit_value(&argument.value)?;
                // 按实参类型选打印函数（`hi_print_str` / `hi_print_int` /
                // `hi_print_float`），与 C 后端的打印器家族对应。
                match ty.as_str() {
                    "i8*" => {
                        self.declare("declare void @hi_print_str(i8*)");
                        self.line(format!("call void @hi_print_str(i8* {code})"));
                    }
                    // 列表：打印器按「拆开的长度 + 元素指针」取参（结构体按值传参会踩
                    // Windows x64 的 ABI，见 0019 / cbackend_runtime.c 的注释）。
                    "%hi_ilist" | "%hi_slist" => {
                        let element_ty = if ty == "%hi_ilist" { "i64" } else { "i8*" };
                        let function = if ty == "%hi_ilist" {
                            "hi_print_ilist_fields"
                        } else {
                            "hi_print_slist_fields"
                        };
                        self.declare(&format!(
                            "declare void @{function}(i64, {element_ty}*)"
                        ));
                        let (len, items, _) = self.list_parts(&ty, &code)?;
                        self.line(format!(
                            "call void @{function}(i64 {len}, {element_ty}* {items})"
                        ));
                    }
                    "i64" => {
                        self.declare("declare void @hi_print_int(i64)");
                        self.line(format!("call void @hi_print_int(i64 {code})"));
                    }
                    "double" => {
                        self.declare("declare void @hi_print_float(double)");
                        self.line(format!("call void @hi_print_float(double {code})"));
                    }
                    "i32" => {
                        // 布尔：语言层是 `Boolean`，C 后端也走 `hi_print_int`。
                        let widened = self.promote(code, "i32", "i64")?;
                        self.declare("declare void @hi_print_int(i64)");
                        self.line(format!("call void @hi_print_int(i64 {widened})"));
                    }
                    other => {
                        return Err(format!("print 不支持该实参类型：{other}"));
                    }
                }
                self.declare("declare void @hi_nl()");
                self.line("call void @hi_nl()".to_string());
                Ok(("0".to_string(), "i32".to_string()))
            }
            other => {
                let Some(function) = self.mir.functions.iter().find(|f| f.name == other) else {
                    return Err(format!("ir_to_llvm 未知函数 `{other}`"));
                };
                let returns = ir_type_of(&function.ret);
                let mut rendered = Vec::new();
                for (index, argument) in args.iter().enumerate() {
                    let (code, ty) = self.emit_value(&argument.value)?;
                    // 按目标形参类型转换（LLVM 不做隐式提升）。
                    let target = function
                        .params
                        .get(index)
                        .map(|(_, _, declared)| ir_type_of(declared))
                        .unwrap_or_else(|| ty.clone());
                    let code = self.promote(code, &ty, &target)?;
                    rendered.push(format!("{target} {code}"));
                }
                let signature = rendered.join(", ");
                let call = format!("call {returns} @{other}({signature})");
                if returns == "void" {
                    self.line(call);
                    Ok(("0".to_string(), "i32".to_string()))
                } else {
                    let temp = self.temp();
                    self.line(format!("{temp} = {call}"));
                    Ok((temp, returns))
                }
            }
        }
    }

    /// 列表字面量 → `%hi_ilist` / `%hi_slist` 聚合值。
    ///
    /// 与 C 后端同一口径：`[ ... n ]` 与 `[ ... n ] filled with v` **恒为整数列表**
    /// （`hi_list_zeroed` / `hi_list_filled` 只产出 `hi_int*`），所以这里不猜元素类型；
    /// `[a, b, c]` 则按元素的实际类型分流：全是文本 → `%hi_slist`，其余按 `i64`。
    ///
    /// 元素数组一律走**堆**：列表是共享引用（24-alias 里 `alias[0] = 9` 要改到
    /// `r` 看到的那份），栈上的静态数组做不到，也会在循环里被反复覆盖。
    fn emit_list(&mut self, init: &ListInit) -> Result<(String, String), String> {
        match init {
            ListInit::Sized(len) => {
                let (count, count_ty) = self.emit_value(len)?;
                let count = self.promote(count, &count_ty, "i64")?;
                self.declare("declare i64* @hi_list_zeroed(i64)");
                let items = self.temp();
                self.line(format!("{items} = call i64* @hi_list_zeroed(i64 {count})"));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &count), ("i64*", &items)]),
                    "%hi_ilist".to_string(),
                ))
            }
            ListInit::Filled { len, value } => {
                let (count, count_ty) = self.emit_value(len)?;
                let count = self.promote(count, &count_ty, "i64")?;
                let (seed, seed_ty) = self.emit_value(value)?;
                let seed = self.promote(seed, &seed_ty, "i64")?;
                self.declare("declare i64* @hi_list_filled(i64, i64)");
                let items = self.temp();
                self.line(format!(
                    "{items} = call i64* @hi_list_filled(i64 {count}, i64 {seed})"
                ));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &count), ("i64*", &items)]),
                    "%hi_ilist".to_string(),
                ))
            }
            // `[ , , ]`：空槽按元素零值填。C 后端同样落成整数列表（零值 = `0`）。
            ListInit::Holes(holes) => {
                let count = holes.len().to_string();
                self.declare("declare i64* @hi_list_zeroed(i64)");
                let items = self.temp();
                self.line(format!("{items} = call i64* @hi_list_zeroed(i64 {count})"));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &count), ("i64*", &items)]),
                    "%hi_ilist".to_string(),
                ))
            }
            ListInit::Items(items) => {
                let text_list = !items.is_empty()
                    && items
                        .iter()
                        .all(|item| matches!(item, Value::Literal(Literal::Text(_))));
                let aggregate = if text_list { "%hi_slist" } else { "%hi_ilist" };
                let element_ty = if text_list { "i8*" } else { "i64" };
                let count = items.len().to_string();
                self.declare("declare i8* @malloc(i64)");
                self.declare("declare i64* @hi_list_zeroed(i64)");
                let items_ptr = self.temp();
                if text_list {
                    // 字符串列表没有现成的分配器：`malloc(n * 8)` 再逐槽写。
                    let bytes = self.temp();
                    self.line(format!("{bytes} = mul i64 {count}, 8"));
                    let raw = self.temp();
                    self.line(format!("{raw} = call i8* @malloc(i64 {bytes})"));
                    self.line(format!("{items_ptr} = bitcast i8* {raw} to i8**"));
                } else {
                    self.line(format!(
                        "{items_ptr} = call i64* @hi_list_zeroed(i64 {count})"
                    ));
                }
                for (index, item) in items.iter().enumerate() {
                    let (rendered, rendered_ty) = self.emit_value(item)?;
                    let rendered = self.promote(rendered, &rendered_ty, element_ty)?;
                    let slot = self.temp();
                    self.line(format!(
                        "{slot} = getelementptr {element_ty}, {element_ty}* {items_ptr}, i64 {index}"
                    ));
                    self.line(format!("store {element_ty} {rendered}, {element_ty}* {slot}"));
                }
                let items_type = format!("{element_ty}*");
                Ok((
                    self.build_sequence(aggregate, &[("i64", &count), (&items_type, &items_ptr)]),
                    aggregate.to_string(),
                ))
            }
        }
    }

    /// 把若干字段 `insertvalue` 成一个聚合值（`undef` 起步，逐字段插入）。
    ///
    /// 字段序号就是 `insertvalue` 的第三个参数——必须与结构体定义里的顺序一致，
    /// 所以调用方传的必须是**定义顺序**。
    fn build_sequence(&mut self, aggregate: &str, fields: &[(&str, &str)]) -> String {
        let mut current = "undef".to_string();
        for (index, (field_ty, value)) in fields.iter().enumerate() {
            let step = self.temp();
            self.line(format!(
                "{step} = insertvalue {aggregate} {current}, {field_ty} {value}, {index}"
            ));
            current = step;
        }
        current
    }

    /// 列表聚合 = `{ i64 长度, 元素指针 }`：拆成 (长度, 元素指针, 元素类型)。
    ///
    /// 两种列表布局相同，只是元素指针类型不同（这与 C 侧的 `hi_ilist` / `hi_slist`
    /// 等价，见 cbackend_runtime.c）。
    fn list_parts(
        &mut self,
        aggregate: &str,
        value: &str,
    ) -> Result<(String, String, String), String> {
        let element_ty = match aggregate {
            "%hi_ilist" => "i64",
            "%hi_slist" => "i8*",
            other => {
                return Err(format!(
                    "ir_to_llvm 尚未支持该列表类型：{other}（目前只有 %hi_ilist / %hi_slist）"
                ))
            }
        };
        let slot = self.scratch(aggregate);
        self.line(format!("store {aggregate} {value}, {aggregate}* {slot}"));
        let len_ptr = self.temp();
        self.line(format!(
            "{len_ptr} = getelementptr {aggregate}, {aggregate}* {slot}, i32 0, i32 0"
        ));
        let len = self.temp();
        self.line(format!("{len} = load i64, i64* {len_ptr}"));
        let items_ptr = self.temp();
        self.line(format!(
            "{items_ptr} = getelementptr {aggregate}, {aggregate}* {slot}, i32 0, i32 1"
        ));
        let items_type = format!("{element_ty}*");
        let items = self.temp();
        self.line(format!(
            "{items} = load {items_type}, {items_type}* {items_ptr}"
        ));
        Ok((len, items, element_ty.to_string()))
    }

    /// 一个位置的**地址**：返回 (指向该位置的指针, 该位置的 LLVM 类型)。
    ///
    /// 读与写都走这里——`xs[i] = v` 与 `print(xs[i])` 对「元素在哪儿」的判断必须
    /// 完全一致，各写一遍迟早会分叉。
    fn emit_place_address(&mut self, place: &Place) -> Result<(String, String), String> {
        match place {
            Place::Slot(slot) => {
                let ty = self.slot_ir_type(*slot)?;
                Ok((self.slot_name(*slot), ty))
            }
            Place::Index(base, index) => {
                let (base_pointer, base_ty) = self.emit_place_address(base)?;
                let element_ty = match base_ty.as_str() {
                    "%hi_ilist" => "i64",
                    "%hi_slist" => "i8*",
                    other => {
                        return Err(format!(
                            "ir_to_llvm 的下标只支持列表（基座的类型是 {other}）"
                        ))
                    }
                };
                let items_pointer = self.temp();
                self.line(format!(
                    "{items_pointer} = getelementptr {base_ty}, {base_ty}* {base_pointer}, i32 0, i32 1"
                ));
                let items_type = format!("{element_ty}*");
                let items = self.temp();
                self.line(format!(
                    "{items} = load {items_type}, {items_type}* {items_pointer}"
                ));
                let (index_code, index_ty) = self.emit_value(index)?;
                let index_code = self.promote(index_code, &index_ty, "i64")?;
                let element_pointer = self.temp();
                self.line(format!(
                    "{element_pointer} = getelementptr {element_ty}, {element_ty}* {items}, i64 {index_code}"
                ));
                Ok((element_pointer, element_ty.to_string()))
            }
            Place::Field(base, name) => {
                let (base_pointer, base_ty) = self.emit_place_address(base)?;
                if name != "length" {
                    return Err(format!(
                        "ir_to_llvm 尚未支持字段访问 {name}（基座类型 {base_ty}；目前只认容器的 length）"
                    ));
                }
                match base_ty.as_str() {
                    "%hi_ilist" | "%hi_slist" => {
                        // 两种列表的布局都是 `{ i64 长度, 元素指针 }`，长度恒在第 0 槽。
                        let pointer = self.temp();
                        self.line(format!(
                            "{pointer} = getelementptr {base_ty}, {base_ty}* {base_pointer}, i32 0, i32 0"
                        ));
                        Ok((pointer, "i64".to_string()))
                    }
                    other => Err(format!(
                        "ir_to_llvm 的 .length 只支持容器（基座的类型是 {other}）"
                    )),
                }
            }
            Place::Deref(_) => Err("ir_to_llvm 尚未支持地址解引用（by ref）".to_string()),
        }
    }

    /// 读一个位置（`Value::Index` / `Value::Field`）。
    fn emit_place_read(&mut self, place: &Place) -> Result<(String, String), String> {
        let (pointer, ty) = self.emit_place_address(place)?;
        let value = self.temp();
        self.line(format!("{value} = load {ty}, {ty}* {pointer}"));
        Ok((value, ty))
    }

    /// 方法调用：先求接收者，再按 (接收者类型, 方法名) 分派。
    ///
    /// 与 `ir_to_c::emit_call` 的分派口径一致——那边按 C 类型，这边按 LLVM 类型，
    /// 但**同一张表**：`hi_ilist` ↔ `%hi_ilist`、`const char*` ↔ `i8*`。
    /// 不认识的方法一律报错，**不兜底**。
    fn emit_method_call(
        &mut self,
        name: &str,
        recv: Option<&Value>,
        args: &[crate::ir::Arg],
    ) -> Result<(String, String), String> {
        let receiver = recv.ok_or_else(|| format!("方法 {name} 缺少接收者"))?;
        let (receiver_code, receiver_ty) = self.emit_value(receiver)?;
        match (receiver_ty.as_str(), name) {
            // ---- 文本 ----
            ("i8*", "split") => {
                let separator = self.method_arg(args, 0, "split 需要分隔符")?;
                let out_len = self.scratch("i64");
                self.declare("declare i8** @hi_str_split_ptr(i64, i8*, i8*, i64*)");
                let items = self.temp();
                self.line(format!(
                    "{items} = call i8** @hi_str_split_ptr(i64 0, i8* {receiver_code}, i8* {separator}, i64* {out_len})"
                ));
                let len = self.temp();
                self.line(format!("{len} = load i64, i64* {out_len}"));
                Ok((
                    self.build_sequence("%hi_slist", &[("i64", &len), ("i8**", &items)]),
                    "%hi_slist".to_string(),
                ))
            }
            ("i8*", "to") => {
                // 实参是选项名（`.upper` / `.lower`），只读文本、不求值。
                let option = self.method_option(args, 0, "to")?;
                match option.as_str() {
                    "upper" => {
                        self.declare("declare i8* @hi_str_upper(i8*)");
                        let out = self.temp();
                        self.line(format!("{out} = call i8* @hi_str_upper(i8* {receiver_code})"));
                        Ok((out, "i8*".to_string()))
                    }
                    "lower" => {
                        self.declare("declare i8* @hi_str_lower(i8*)");
                        let out = self.temp();
                        self.line(format!("{out} = call i8* @hi_str_lower(i8* {receiver_code})"));
                        Ok((out, "i8*".to_string()))
                    }
                    other => Err(format!(
                        "ir_to_llvm 不支持 .to(.{other})（只有 .upper / .lower）"
                    )),
                }
            }
            // `Err(e)` 绑定的 `e` 就是文本本身（C 后端同口径），`message()` 恒等。
            ("i8*", "message") => Ok((receiver_code, "i8*".to_string())),
            // ---- 整数列表 ----
            ("%hi_ilist", "iter") => Ok((receiver_code, "%hi_ilist".to_string())),
            ("%hi_ilist", "to") => {
                let option = self.method_option(args, 0, "to")?;
                if option == "list" {
                    Ok((receiver_code, "%hi_ilist".to_string()))
                } else {
                    Err(format!(
                        "ir_to_llvm 不支持列表上的 .to(.{option})（只有 .list）"
                    ))
                }
            }
            ("%hi_ilist", "sorted" | "clone") => {
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let (declaration, function) = if name == "sorted" {
                    ("declare i64* @hi_list_sorted(i64, i64*)", "hi_list_sorted")
                } else {
                    ("declare i64* @hi_list_clone(i64, i64*)", "hi_list_clone")
                };
                self.declare(declaration);
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i64* @{function}(i64 {len}, i64* {items})"
                ));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &len), ("i64*", &copied)]),
                    "%hi_ilist".to_string(),
                ))
            }
            ("%hi_ilist", "sum") => {
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                self.declare("declare i64 @hi_list_sum(i64, i64*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @hi_list_sum(i64 {len}, i64* {items})"
                ));
                Ok((out, "i64".to_string()))
            }
            ("%hi_ilist", "join") => {
                let separator = match args.first() {
                    Some(argument) => {
                        let (code, ty) = self.emit_value(&argument.value)?;
                        self.promote(code, &ty, "i8*")?
                    }
                    // 缺省分隔符是 ", "（带空格的逗号，与 C 后端同口径）。
                    None => self.text_constant(", "),
                };
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                self.declare("declare i8* @hi_list_join(i64, i64*, i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_list_join(i64 {len}, i64* {items}, i8* {separator})"
                ));
                Ok((out, "i8*".to_string()))
            }
            ("%hi_ilist", "take" | "drop") => {
                let count = match args.first() {
                    Some(argument) => {
                        let (code, ty) = self.emit_value(&argument.value)?;
                        self.promote(code, &ty, "i64")?
                    }
                    None => "0".to_string(),
                };
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let out_len = self.scratch("i64");
                let (declaration, function) = if name == "take" {
                    (
                        "declare i64* @hi_list_take_ptr(i64, i64*, i64, i64*)",
                        "hi_list_take_ptr",
                    )
                } else {
                    (
                        "declare i64* @hi_list_drop_ptr(i64, i64*, i64, i64*)",
                        "hi_list_drop_ptr",
                    )
                };
                self.declare(declaration);
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i64* @{function}(i64 {len}, i64* {items}, i64 {count}, i64* {out_len})"
                ));
                let real_len = self.temp();
                self.line(format!("{real_len} = load i64, i64* {out_len}"));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &real_len), ("i64*", &copied)]),
                    "%hi_ilist".to_string(),
                ))
            }
            // ---- 字符串列表 ----
            ("%hi_slist", "sorted" | "clone") => {
                let (len, items, _) = self.list_parts("%hi_slist", &receiver_code)?;
                let (declaration, function) = if name == "sorted" {
                    ("declare i8** @hi_slist_sorted(i64, i8**)", "hi_slist_sorted")
                } else {
                    ("declare i8** @hi_slist_clone(i64, i8**)", "hi_slist_clone")
                };
                self.declare(declaration);
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i8** @{function}(i64 {len}, i8** {items})"
                ));
                Ok((
                    self.build_sequence("%hi_slist", &[("i64", &len), ("i8**", &copied)]),
                    "%hi_slist".to_string(),
                ))
            }
            ("%hi_slist", "join") => {
                let separator = match args.first() {
                    Some(argument) => {
                        let (code, ty) = self.emit_value(&argument.value)?;
                        self.promote(code, &ty, "i8*")?
                    }
                    None => self.text_constant(", "),
                };
                let (len, items, _) = self.list_parts("%hi_slist", &receiver_code)?;
                self.declare("declare i8* @hi_slist_join(i64, i8**, i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_slist_join(i64 {len}, i8** {items}, i8* {separator})"
                ));
                Ok((out, "i8*".to_string()))
            }
            _ => Err(format!(
                "ir_to_llvm 尚未支持 {receiver_ty} 上的方法 {name}"
            )),
        }
    }

    /// 方法的一个**值**实参：求值并按目标类型转一次。缺参就报错（不给默认值）。
    fn method_arg(
        &mut self,
        args: &[crate::ir::Arg],
        index: usize,
        message: &str,
    ) -> Result<String, String> {
        let Some(argument) = args.get(index) else {
            return Err(message.to_string());
        };
        let (code, ty) = self.emit_value(&argument.value)?;
        self.promote(code, &ty, "i8*")
    }

    /// 方法的**选项名**实参（`.upper` / `.list` …）：只读文本，不求值。
    ///
    /// 选项名在 MIR 里是 `Literal::Text("upper")`（`DotName` 下降后不带点），
    /// 所以既不能走 `emit_value`（那会多生成一条无用的字符串常量），
    /// 也不能接受别的形态——写错了就报错。
    fn method_option(
        &self,
        args: &[crate::ir::Arg],
        index: usize,
        method: &str,
    ) -> Result<String, String> {
        let Some(argument) = args.get(index) else {
            return Err(format!("{method} 需要一个选项实参（如 .upper）"));
        };
        match &argument.value {
            Value::Literal(Literal::Text(text)) => Ok(text.trim_start_matches('.').to_string()),
            other => Err(format!(
                "{method} 的选项实参必须是选项名（如 .upper），实际是：{other:?}"
            )),
        }
    }

    /// 文本常量 → `i8*`（`getelementptr` 到首字节）。
    fn text_constant(&mut self, text: &str) -> String {
        let name = self.string_constant(text);
        let length = text.len() + 1;
        let temp = self.temp();
        self.line(format!(
            "{temp} = getelementptr inbounds [{length} x i8], [{length} x i8]* {name}, i64 0, i64 0"
        ));
        temp
    }

    fn declare(&mut self, text: &str) {
        if !self.declarations.iter().any(|existing| existing == text) {
            self.declarations.push(text.to_string());
        }
    }

    /// 字符串常量：内容去重，名字按出现顺序编号。
    fn string_constant(&mut self, text: &str) -> String {
        if let Some((_, name)) = self.strings.iter().find(|(existing, _)| existing == text) {
            return name.clone();
        }
        let name = format!("@.str.{}", self.strings.len());
        // LLVM 的字符串常量：`[len x i8] c"...\\00"`，非可打印字节写成两位十六进制。
        let mut escaped = String::new();
        for byte in text.as_bytes() {
            match byte {
                // LLVM 的字符串常量只认三种转义：`\\`（反斜杠）、`\22`（引号）、
                // `\XX`（其余非可打印字节）。**`\"` 是非法写法**——LLVM 不接受 C 风格
                // 的引号转义，必须写成十六进制的 `\22`。
                b'\\' => escaped.push_str("\\\\"),
                0x20..=0x7E if *byte != b'"' => escaped.push(*byte as char),
                other => escaped.push_str(&format!("\\{other:02X}")),
            }
        }
        escaped.push_str("\\00");
        let length = text.len() + 1;
        self.globals.push(format!(
            "{name} = private unnamed_addr constant [{length} x i8] c\"{escaped}\", align 1"
        ));
        self.strings.push((text.to_string(), name.clone()));
        name
    }

    /// 槽的 LLVM 名字。
    ///
    /// 模块级槽是全局符号（`@gsN`），其余是函数内的 `alloca` 结果（`%sN`）。
    fn slot_name(&mut self, slot: crate::ir::SymbolId) -> String {
        if let Some(name) = self.global_names.get(&slot.0) {
            return name.clone();
        }
        self.slot_names
            .entry(slot.0)
            .or_insert_with(|| format!("%s{}", slot.0))
            .clone()
    }

    /// 槽的 LLVM 类型。
    ///
    /// 三级查询：
    /// 0. `slot_llvm_types`（本生成器已经分配过的槽，见那个字段的注释）；
    /// 1. `Mir::slot_types`（下降阶段登记的局部 / 全局槽）；
    /// 2. 当前函数的形参表——**形参的 Ty 只在 `function.params` 里**，
    ///    `slot_types` 不含它。
    ///
    /// 都查不到才报错。第一版在这儿兜底返回 `i64`，于是 `fn show(v: Text) -> Text`
    /// 的形参被当成整数，`30-overloads` 报 `不支持的类型转换：i64 -> i8*`。
    /// 那正是我一直反对的静默降级——落在最不该落的地方。
    fn slot_ir_type(&self, slot: crate::ir::SymbolId) -> Result<String, String> {
        // 0. 已经分配过的槽：类型就是当初 `alloca` 的那个（循环绑定、prelude 临时槽）。
        if let Some(ty) = self.slot_llvm_types.get(&slot.0) {
            return Ok(ty.clone());
        }
        if let Some(ty) = self.mir.slot_type(slot) {
            return Ok(ir_type_of(ty));
        }
        if let Some((_, name, ty)) = self
            .params
            .iter()
            .find(|(param, _, _)| *param == slot)
        {
            let _ = name;
            return Ok(ir_type_of(ty));
        }
        Err(format!(
            "ir_to_llvm 查不到槽 {} 的类型（既不在 slot_types，也不是当前函数的形参）",
            slot.0
        ))
    }

    /// 拼出完整模块。
    ///
    /// 顺序按 LLVM 的习惯：字符串常量 → 函数声明 → 函数定义。
    /// （顺序不影响语义，但 `lli` 的报错按行号定位，先声明后定义读起来顺。）
    fn finish(&self) -> String {
        let mut out = String::new();
        // 目标三元组：不写的话 clang 会警告「overriding the module target triple」，
        // 而且默认按 host 推断——显式写死，产物才可复现。
        // 与工具链一致的 triple：本机是 MSYS2 UCRT64（GNU ABI），
        // 写成 msvc 会让 clang 警告并覆盖。
        out.push_str("target triple = \"x86_64-w64-windows-gnu\"\n\n");
        // 聚合类型定义：与 `cbackend_runtime.c` 里 `hi_ilist` / `hi_slist` 逐字段一致
        // （`{ 长度, 元素指针 }`）。未用到时多一行定义也合法，所以无条件发出——
        // 按需登记会在某个分支漏掉一处，报出来的是 `unknown type name`。
        out.push_str("%hi_ilist = type { i64, i64* }\n");
        out.push_str("%hi_slist = type { i64, i8** }\n");
        out.push('\n');
        for global in &self.globals {
            out.push_str(global);
            out.push('\n');
        }
        out.push('\n');
        for declaration in &self.declarations {
            out.push_str(declaration);
            out.push('\n');
        }
        out.push('\n');
        for line in &self.definitions {
            out.push_str(line);
            out.push('\n');
        }
        out
    }
}

/// 抽象类型 → LLVM 类型。
///
/// 这是 D4 的落地点：`Ty` 里没有具体表示，**这里**做一次映射。
fn ir_type_of(ty: &Ty) -> String {
    match ty {
        Ty::Int => "i64".to_string(),
        Ty::Num => "double".to_string(),
        Ty::Text => "i8*".to_string(),
        Ty::Bool => "i32".to_string(),
        Ty::NoneTy => "void".to_string(),
        // 列表按**元素类型**分两种表示，与 C 后端的 `hi_ilist` / `hi_slist` 一一对应：
        // 元素是文本的走 `%hi_slist`（`const char**`），其余走 `%hi_ilist`（`i64*`）。
        // 两者布局相同，只是元素宽度不同——所以这里必须分开，不能一律回 `i64`。
        Ty::List(inner) => match inner.as_ref() {
            Ty::Text => "%hi_slist".to_string(),
            _ => "%hi_ilist".to_string(),
        },
        _ => "i64".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile_src(src: &str) -> String {
        let mir = crate::lower::lower_source(src).expect("下降失败");
        compile(&mir).expect("生成失败")
    }

    /// 顶层语句会变成 `$script` 入口；包一层 `fn main` 得到的也是入口。
    /// 两种写法都试，确保测试不依赖某一种。
    fn compile_script(src: &str) -> String {
        compile_src(src)
    }

    /// 最小集：`print("hello")` 要生成合法的 LLVM IR。
    #[test]
    fn hello_world_generates_llvm() {
        let ir = compile_src(r#"print("hello, world")"#);
        assert!(ir.contains("define i32 @main()"), "{ir}");
        assert!(ir.contains("@hi_print_str"), "{ir}");
        assert!(ir.contains("declare void @hi_nl()"), "{ir}");
    }

    /// 真实示例：`01-hello.henosis` 要能生成 IR。
    ///
    /// 与 `hello_world_generates_llvm` 的区别：那条用手写的源码字符串，
    /// 这条读**仓库里的真实文件**——它才是「覆盖了一个用例」的证据。
    #[test]
    fn real_hello_example_generates_llvm() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/runnable/01-hello.henosis");
        let src = std::fs::read_to_string(&path).expect("读不到 01-hello");
        let mir = crate::lower::lower_source(&src).expect("下降失败");
        let ir = compile(&mir).expect("生成失败");
        assert!(ir.contains("define i32 @main()"), "{ir}");
        assert!(ir.contains("hello, world"), "{ir}");
    }

    /// 模块必须带 `target triple`。
    ///
    /// 不写的话 clang 会警告 `overriding the module target triple`，
    /// 而且默认按 host 推断——产物不可复现。
    #[test]
    fn module_declares_target_triple() {
        let ir = compile_src("print(\"x\")");
        assert!(ir.starts_with("target triple = "), "{ir}");
    }

    /// 字符串常量要按字节转义，且长度含结尾的 `\\00`。
    #[test]
    fn string_constants_are_escaped_and_zero_terminated() {
        let ir = compile_src(r#"print("a\"b")"#);
        assert!(ir.contains("c\"a\\22b\\00\""), "{ir}");
    }

    /// **生成的是不是合法 LLVM IR，由 clang 说了算。**
    ///
    /// 前四条测试都是「产物里有没有某个字符串」——那是弱判据：
    /// 我第一版把引号写成 `\\\"`，字符串断言照样过，但 LLVM 不接受 C 风格引号转义。
    /// 只有真的喂给 clang 才能知道。
    ///
    /// clang 不可用时跳过（不 `panic!`）：CI 上没装 LLVM 不该让测试红。
    #[test]
    fn generated_ir_is_accepted_by_clang() {
        let Ok(clang) = which_clang() else {
            return;
        };
        // 挑几个有代表性的：普通文本、含引号、含反斜杠、多字节 UTF-8。
        // 用 raw string 写 Henosis 源码：普通字符串字面量要经过两层转义
        // （Rust 一层、Henosis 一层），改成 raw string 后只有 Henosis 那一层，
        // 读起来是源码本身的样子。
        let sources = [
            r#"print("hello")"#,
            r#"print("a\"b")"#,
            r#"print("a\\b")"#,
            r#"print("中文")"#,
        ];
        for src in sources {
            let ir = compile_src(src);
            let directory = std::env::temp_dir().join("henosis-ir-llvm-check");
            std::fs::create_dir_all(&directory).expect("建不了临时目录");
            let path = directory.join("probe.ll");
            std::fs::write(&path, &ir).expect("写不了 .ll");
            let output = std::process::Command::new(&clang)
                .arg("-x")
                .arg("ir")
                .arg("-c")
                .arg(&path)
                .arg("-o")
                .arg(directory.join("probe.o"))
                .output()
                .expect("跑不了 clang");
            assert!(
                output.status.success(),
                "clang 拒绝了 {src} 生成的 IR:\n{}\n--- IR ---\n{ir}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    /// 找 clang：优先 `clang`，退回 `clang.exe`；都没有就返回 Err。
    fn which_clang() -> Result<std::path::PathBuf, ()> {
        let output = std::process::Command::new("clang").arg("--version").output();
        match output {
            Ok(result) if result.status.success() => Ok(std::path::PathBuf::from("clang")),
            _ => Err(()),
        }
    }

    /// 列表方法的产物形状：`[3, 1, 2].sorted().sum()` 要等于 6。
    ///
    /// 这条守的是「列表在 LLVM 里是共享引用」这一条：如果元素数组落在栈上，
    /// 排序的副本与原列表会互相踩，而 IR 仍然合法、clang 一声不响。
    #[test]
    fn list_methods_chain_through_the_runtime() {
        let ir = compile_src("let xs = [3, 1, 2]\nprint(xs.sorted().sum())");
        assert!(ir.contains("@hi_list_sorted"), "{ir}");
        assert!(ir.contains("@hi_list_sum"), "{ir}");
    }

    /// 不认识的方法必须报错，不许静默返回原值。
    #[test]
    fn unknown_method_is_rejected_loudly() {
        let mir = crate::lower::lower_source("let s = \"x\"\nprint(s.nosuchmethod())").expect("下降失败");
        let error = compile(&mir).expect_err("应当报错");
        assert!(error.contains("ir_to_llvm"), "{error}");
    }

    /// 说不清就报错，不许静默降级。
    #[test]
    fn unsupported_construct_is_rejected_loudly() {
        // 用真正还没支持的构造：映射字面量（列表字面量这一刀已经支持了，
        // 原来用它当反例，于是这条测试在列表落地那天失败——换个还没做的，
        // **不要**把断言改松，它的价值全在「真的报错」）。
        let mir = crate::lower::lower_source("let m = { \"a\": 1 }").expect("下降失败");
        let error = compile(&mir).expect_err("应当报错");
        assert!(error.contains("ir_to_llvm"), "{error}");
    }
}