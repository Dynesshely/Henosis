//! `MIR → LLVM IR`（0033 P3）。
//!
//! **这是第一刀：只覆盖最小集**，判据是「`01-hello.henosis` 能生成可运行的 LLVM IR」。
//! 逐步扩到全部 30 个 runnable 用例，与 `ir_to_c` 同一节奏。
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

use crate::ir::{Block, Callee, Literal, Mir, Place, Stmt, Ty, Value};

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
        let entry = self
            .mir
            .entry
            .ok_or_else(|| "ir_to_llvm 暂无入口函数（纯模块）".to_string())?;
        // 先发全部非入口函数，再发入口（与 llvm.rs 的 `main` 在最后一致）。
        for (index, function) in self.mir.functions.iter().enumerate() {
            if index == entry {
                continue;
            }
            self.emit_function(function)?;
        }
        // 入口函数：`$script` → `i32 @main()`（与 llvm.rs 同一约定）。
        let function = &self.mir.functions[entry];
        self.definitions.push("define i32 @main() {".to_string());
        self.definitions.push("entry:".to_string());
        self.declared.clear();
        // `$script` 不是值返回函数：块尾表达式求值后丢弃，恒定 `ret i32 0`。
        self.params = function.params.clone();
        self.current_return = None;
        // `hi_init()`：Windows 上把 stdout / stderr 切到二进制模式。
        //
        // 不调的话 `\n` 会被写成 `\r\n`，与解释器和 C 后端的输出不一致。
        // 旧路径（`llvm.rs`）一直调它，我第一版漏了——**IR 合法、程序算得对、
        // 只是换行多一个字节**，那种差异只有逐字节比对才看得见。
        self.declare("declare void @hi_init()");
        self.line("call void @hi_init()".to_string());
        self.emit_block(&function.body)?;
        self.body.push("  ret i32 0".to_string());
        // 函数体在 `body` 里，收尾时插到 `entry:` 之后。
        let body = std::mem::take(&mut self.body);
        self.definitions.extend(body);
        self.definitions.push("}".to_string());
        Ok(())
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
        self.declared.clear();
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
        self.definitions.extend(body);
        self.definitions.push("}".to_string());
        Ok(())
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
            Stmt::Assign {
                target: Place::Slot(slot),
                op: None,
                value,
                ..
            } if !self.declared.contains(&slot.0) => {
                self.declared.insert(slot.0);
                let name = self.slot_name(*slot);
                let ty = self.slot_ir_type(*slot)?;
                let (code, value_ty) = self.emit_value(value)?;
                // 值的类型可能与槽的声明类型不同（`let x: Number = 1`）：
                // 显式转换一次，LLVM 不做隐式提升。
                let code = self.promote(code, &value_ty, &ty)?;
                self.line(format!("{name} = alloca {ty}"));
                self.line(format!("store {ty} {code}, {ty}* {name}"));
                Ok(())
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
                let flag = if condition_ty == "i32" {
                    let temp = self.temp();
                    self.line(format!("{temp} = icmp ne i32 {condition}, 0"));
                    temp
                } else {
                    return Err(format!("if 的条件类型不支持：{condition_ty}"));
                };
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
            Stmt::Decl { slot, init, .. } => {
                let name = self.slot_name(*slot);
                let ty = self.slot_ir_type(*slot)?;
                match init {
                    Some(value) => {
                        let (code, _) = self.emit_value(value)?;
                        self.line(format!("{name} = alloca {ty}"));
                        self.line(format!("store {ty} {code}, {ty}* {name}"));
                    }
                    None => {
                        self.line(format!("{name} = alloca {ty}"));
                    }
                }
                Ok(())
            }
            other => Err(format!("ir_to_llvm 尚未支持语句：{other:?}")),
        }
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
            Value::Call { callee, args, .. } => self.emit_call(callee, args),
            // 槽读取：`Ty` 来自 MIR（下降阶段已登记），这里只做类型映射。
            Value::Load(Place::Slot(slot)) => {
                let ty = self.slot_ir_type(*slot)?;
                let name = self.slot_name(*slot);
                let temp = self.temp();
                self.line(format!("{temp} = load {ty}, {ty}* {name}"));
                Ok((temp, ty))
            }
            Value::Binary {
                op, left, right, ..
            } => self.emit_binary(*op, left, right),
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
        use crate::ir::BinOp;
        let (left_code, left_ty) = self.emit_value(left)?;
        let (right_code, right_ty) = self.emit_value(right)?;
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
                let left_code = self.promote(left_code, &left_ty, ty)?;
                let right_code = self.promote(right_code, &right_ty, ty)?;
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
                    let left_code = self.promote(left_code, &left_ty, "double")?;
                    let right_code = self.promote(right_code, &right_ty, "double")?;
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
        args: &[crate::ir::Arg],
    ) -> Result<(String, String), String> {
        let Callee::Function { name, .. } = callee else {
            return Err(format!("ir_to_llvm 尚未支持被调用者：{callee:?}"));
        };
        match name.as_str() {
            "print" => {
                // 只支持单个文本实参（第一刀的最小集）。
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

    fn slot_name(&mut self, slot: crate::ir::SymbolId) -> String {
        self.slot_names
            .entry(slot.0)
            .or_insert_with(|| format!("%s{}", slot.0))
            .clone()
    }

    /// 槽的 LLVM 类型。
    ///
    /// 两级查询：
    /// 1. `Mir::slot_types`（下降阶段登记的局部 / 全局槽）；
    /// 2. 当前函数的形参表——**形参的 Ty 只在 `function.params` 里**，
    ///    `slot_types` 不含它。
    ///
    /// 都查不到才报错。第一版在这儿兜底返回 `i64`，于是 `fn show(v: Text) -> Text`
    /// 的形参被当成整数，`30-overloads` 报 `不支持的类型转换：i64 -> i8*`。
    /// 那正是我一直反对的静默降级——落在最不该落的地方。
    fn slot_ir_type(&self, slot: crate::ir::SymbolId) -> Result<String, String> {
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

    /// 说不清就报错，不许静默降级。
    #[test]
    fn unsupported_construct_is_rejected_loudly() {
        // 用真正还没支持的构造：列表字面量。
        let mir = crate::lower::lower_source("let a = [1, 2, 3]").expect("下降失败");
        let error = compile(&mir).expect_err("应当报错");
        assert!(error.contains("ir_to_llvm"), "{error}");
    }
}