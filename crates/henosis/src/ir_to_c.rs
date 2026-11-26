//! MIR → C 的生成（0033 P2）。
//!
//! 当前覆盖：字面量、读槽、二元/一元运算、`print` 调用、声明、赋值、表达式语句、
//! 以及合成入口 `$script`。遇到其它构造返回 `Err` 并附节点名——那是 P2 的进度清单。
//!
//! 刻意与旧直译路径（`cbackend::compile`）**产物同形**：同一份 RUNTIME 前缀、
//! 同样的四空格缩进、同样的 `int main(void)` 外形，这样 `scripts/c-diff.ps1` 才有意义。

use std::collections::HashMap;

use crate::ir::{Block, Callee, BinOp, Literal, Mir, Place, Stmt, Ty, UnOp, Value};

/// 把一个 MIR 模块生成 C 源码。
pub fn compile(mir: &Mir) -> Result<String, String> {
    let mut generator = Generator::default();
    generator.emit_module(mir)?;
    Ok(generator.finish())
}

#[derive(Default)]
struct Generator {
    lines: Vec<String>,
    indent: usize,
    /// 每个槽的 C 类型（声明时登记，打印时要用它选 hi_print_*）。
    slot_types: HashMap<u32, String>,
    /// 需要提升成文件作用域 static 的全局（被函数引用过）。
    hoisted: Vec<(String, String)>,
    /// 已被声明过的局部槽：第一次出现时生成 `T name = v;`，之后是 `(name = v)`。
    declared: std::collections::HashSet<u32>,
    /// 槽 → 名字（从 Mir::globals 来）。
    names: HashMap<u32, String>,
}

impl Generator {
    fn emit_module(&mut self, mir: &Mir) -> Result<(), String> {
        // 先登记全局类型与名字，再决定谁提升。
        for global in &mir.globals {
            self.names.insert(global.slot.0, global.name.clone());
            if global.referenced_by_function {
                self.hoisted.push((Self::ctype(global.ty.clone()), global.name.clone()));
            }
            self.slot_types.insert(global.slot.0, Self::ctype(global.ty.clone()));
        }
        // 函数：先只做入口 $script（其它函数留到下一刀）。
        let mut entry_body: Option<&Block> = None;
        for (index, function) in mir.functions.iter().enumerate() {
            if Some(index) == mir.entry {
                entry_body = Some(&function.body);
                continue;
            }
            return Err(format!(
                "ir_to_c 尚未支持函数 `{}`（先做最小子集）",
                function.name
            ));
        }
        let Some(body) = entry_body else {
            return Err("ir_to_c 需要一个入口（$script 或 main）".to_string());
        };
        // static 全局要在函数之前声明（与旧路径同形）。
        for (ctype, name) in &self.hoisted {
            let line = format!("static {ctype} {name};");
            self.lines.push(line);
        }
        if !self.hoisted.is_empty() {
            self.lines.push(String::new());
        }
        self.line("int main(void) {");
        self.indent += 1;
        self.line("hi_init();");
        self.emit_block(body, mir)?;
        self.line("return 0;");
        self.indent -= 1;
        self.line("}");
        Ok(())
    }

    fn emit_block(&mut self, block: &Block, mir: &Mir) -> Result<(), String> {
        for stmt in &block.stmts {
            self.emit_stmt(stmt, mir)?;
        }
        if let Some(value) = &block.tail {
            let code = self.emit_value(value)?;
            self.line(format!("(void)({code});"));
        }
        Ok(())
    }

    fn emit_stmt(&mut self, stmt: &Stmt, mir: &Mir) -> Result<(), String> {
        match stmt {
            Stmt::Expr(value) => {
                let code = self.emit_value(value)?;
                self.line(format!("{code};"));
                Ok(())
            }
            // 入口里的顶层变量：被函数引用的已经提升成 static，这里只赋值；
            // 没被引用的留在局部（与旧路径同形）。
            // MIR 里「首次声明」与「后续赋值」都是 Assign(op: None)，区别只在于
            // 这个槽在本函数里是否已经出现过：首现生成 `T name = v;`，之后是 `(name = v)`。
            // 这与旧路径的产物形状一致（旧路径直接看 AST 的 Decl/ExprStmt 区分）。
            Stmt::Assign {
                target: Place::Slot(slot),
                op: None,
                value,
                ..
            } => {
                let name = self.slot_name(*slot, mir)?;
                let code = self.emit_value(value)?;
                let hoisted = self.hoisted.iter().any(|(_, n)| *n == name);
                if !hoisted && self.declared.insert(slot.0) {
                    let ctype = self
                        .slot_types
                        .get(&slot.0)
                        .cloned()
                        .unwrap_or_else(|| "hi_int".to_string());
                    self.line(format!("{ctype} {name} = {code};"));
                } else {
                    self.line(format!("({name} = ({code}));"));
                }
                Ok(())
            }
            // 复合赋值：MIR 保留 op，生成时展开成 `(name = (name op v))`（0033 D6 的口径）。
            Stmt::Assign {
                target: Place::Slot(slot),
                op: Some(op),
                value,
                ..
            } => {
                let name = self.slot_name(*slot, mir)?;
                // 旧路径生成复合赋值（`(n -= 1)`）而不是展开形式，产物形状要对齐。
                let symbol = Self::compound_symbol(*op)?;
                let code = self.emit_value(value)?;
                self.line(format!("({name} {symbol} {code});"));
                Ok(())
            }
            Stmt::While { cond, body, .. } => {
                let cond = self.emit_value(cond)?;
                self.line(format!("while ({cond}) {{"));
                self.indent += 1;
                // 旧路径把循环体的 Block **整体**再包一层 `{ }`（它把 Block 当语句发射）。
                // 产物形状必须一致，否则 c-diff 会认为结构不同。
                self.line("{");
                self.indent += 1;
                self.emit_block(body, mir)?;
                self.indent -= 1;
                self.line("}");
                self.indent -= 1;
                self.line("}");
                Ok(())
            }
            Stmt::If { cond, then_block, else_block, .. } => {
                let cond = self.emit_value(cond)?;
                self.line(format!("if ({cond}) {{"));
                self.indent += 1;
                self.emit_block(then_block, mir)?;
                self.indent -= 1;
                if let Some(else_block) = else_block {
                    self.line("} else {");
                    self.indent += 1;
                    self.emit_block(else_block, mir)?;
                    self.indent -= 1;
                }
                self.line("}");
                Ok(())
            }
            other => Err(format!("ir_to_c 尚未支持语句：{other:?}")),
        }
    }

    fn emit_value(&mut self, value: &Value) -> Result<String, String> {
        match value {
            Value::Literal(literal) => Ok(Self::literal_code(literal)),
            Value::Binary { op, left, right, .. } => {
                let symbol = Self::binop_symbol(*op)?;
                let left = self.emit_value(left)?;
                let right = self.emit_value(right)?;
                Ok(format!("({left} {symbol} {right})"))
            }
            Value::Unary { op, operand, .. } => {
                let operand = self.emit_value(operand)?;
                let code = match op {
                    UnOp::Neg => format!("(-{operand})"),
                    UnOp::Pos => format!("(+{operand})"),
                    UnOp::Not => format!("(!{operand})"),
                };
                Ok(code)
            }
            Value::Call { callee, args, .. } => self.emit_call(callee, args),
            Value::Load(place) => self.emit_place(place),
            other => Err(format!("ir_to_c 尚未支持值：{other:?}")),
        }
    }

    fn emit_call(&mut self, callee: &Callee, args: &[crate::ir::Arg]) -> Result<String, String> {
        let Callee::Function { name, .. } = callee else {
            return Err(format!("ir_to_c 尚未支持这类调用：{callee:?}"));
        };
        if name != "print" {
            return Err(format!("ir_to_c 尚未支持函数调用 `{name}`"));
        }
        let Some(arg) = args.first() else {
            return Err("print 缺少实参".to_string());
        };
        let arg_code = self.emit_value(&arg.value)?;
        // 打印函数按**实参类型**选：字面量直接看，读槽看槽的 C 类型。
        let printed = match &arg.value {
            Value::Literal(Literal::Int(_)) => "hi_print_int",
            Value::Literal(Literal::Float(_)) => "hi_print_float",
            Value::Literal(Literal::Bool(_)) => "hi_print_bool",
            Value::Literal(Literal::Text(_)) => "hi_print_str",
            Value::Load(Place::Slot(slot)) => match self.slot_types.get(&slot.0).map(|t| t.as_str()) {
                Some("hi_int") => "hi_print_int",
                Some("hi_float") => "hi_print_float",
                Some("const char*") => "hi_print_str",
                Some("int") => "hi_print_int",
                _ => return Err("ir_to_c 无法判断要打印的值的类型".to_string()),
            },
            _ => return Err("ir_to_c 尚未支持打印该表达式".to_string()),
        };
        Ok(format!("{printed}({arg_code}); hi_nl();"))
    }

    /// 读一个位置。目前只支持变量槽。
    fn emit_place(&mut self, place: &Place) -> Result<String, String> {
        match place {
            Place::Slot(slot) => self
                .names
                .get(&slot.0)
                .cloned()
                .ok_or_else(|| format!("ir_to_c 找不到槽 {:?} 的名字", slot)),
            other => Err(format!("ir_to_c 尚未支持这类位置：{other:?}")),
        }
    }

    fn slot_name(&self, slot: crate::ir::SymbolId, _mir: &Mir) -> Result<String, String> {
        self.names
            .get(&slot.0)
            .cloned()
            .ok_or_else(|| format!("ir_to_c 找不到槽 {:?} 的名字", slot))
    }

    fn ctype(ty: Ty) -> String {
        match ty {
            Ty::Int => "hi_int".to_string(),
            Ty::Num => "hi_float".to_string(),
            Ty::Text => "const char*".to_string(),
            Ty::Bool => "int".to_string(),
            _ => "hi_int".to_string(),
        }
    }

    /// 复合赋值运算符（`(n -= 1)` 这种形式）。
    fn compound_symbol(op: BinOp) -> Result<&'static str, String> {
        let symbol = match op {
            BinOp::Add => "+=",
            BinOp::Sub => "-=",
            BinOp::Mul => "*=",
            BinOp::Div => "/=",
            BinOp::Mod => "%=",
            other => return Err(format!("ir_to_c 尚未支持复合赋值：{other:?}")),
        };
        Ok(symbol)
    }

    fn binop_symbol(op: BinOp) -> Result<&'static str, String> {
        let symbol = match op {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
            other => return Err(format!("ir_to_c 尚未支持运算符：{other:?}")),
        };
        Ok(symbol)
    }

    fn literal_code(literal: &Literal) -> String {
        match literal {
            Literal::Int(value) => value.to_string(),
            Literal::Float(text) => text.clone(),
            Literal::Bool(value) => {
                if *value { "1".to_string() } else { "0".to_string() }
            }
            Literal::Text(text) => format!("\"{text}\""),
            Literal::Null => "0".to_string(),
        }
    }

    fn line(&mut self, text: impl AsRef<str>) {
        let text = text.as_ref();
        // 与旧直译路径同一缩进宽度（cbackend.rs 的 line 用四个空格），
        // 否则 c-diff 会把整段都算成差异。
        let pad = "    ".repeat(self.indent);
        self.lines.push(format!("{pad}{text}"));
    }

    fn finish(self) -> String {
        let mut out = String::new();
        out.push_str(crate::cbackend::runtime_prelude());
        out.push('\n');
        for line in &self.lines {
            out.push_str(line);
            out.push('\n');
        }
        out
    }
}
