//! MIR → C 的生成（0033 P2 的第一刀）。
//!
//! **只支持最小子集**：字面量、读槽、`print`/`write` 调用、赋值、表达式语句、
//! 以及合成入口 `$script`。遇到不支持的构造返回 `Err` 并附节点名——
//! 这是 P2 的进度清单，不是永久形态。
//!
//! 刻意与旧直译路径（`cbackend::compile`）**产物同形**：同一份 RUNTIME 前缀、
//! 同样的 `int main(void)` 外形，这样 `scripts/c-diff.ps1` 才有意义。

use crate::ir::{Block, Callee, Literal, Mir, Place, Stmt, Value};

/// 把一个 MIR 模块生成 C 源码。
pub fn compile(mir: &Mir) -> Result<String, String> {
    let mut generator = Generator::default();
    generator.emit_module(mir)?;
    Ok(generator.finish())
}

#[derive(Default)]
struct Generator {
    lines: Vec<String>,
    /// 需要静态数组的 `[ ... n ]` 之类留待后续；先只记字面量列表。
    indent: usize,
}

impl Generator {
    fn emit_module(&mut self, mir: &Mir) -> Result<(), String> {
        // 顶层变量：旧路径把它们当普通局部变量声明在 main 里（见 01-hello 的产物）。
        // 这里先只支持「没有全局变量」的程序——有的话明确报错，不猜。
        if !mir.globals.is_empty() {
            return Err(format!(
                "ir_to_c 尚未支持模块级变量（{} 个），先做最小子集",
                mir.globals.len()
            ));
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
        self.line("int main(void) {");
        self.indent += 1;
        self.line("hi_init();");
        self.emit_block(body)?;
        self.line("return 0;");
        self.indent -= 1;
        self.line("}");
        Ok(())
    }

    fn emit_block(&mut self, block: &Block) -> Result<(), String> {
        for stmt in &block.stmts {
            self.emit_stmt(stmt)?;
        }
        if let Some(value) = &block.tail {
            // 块尾值在入口里没有受体；按旧路径的口径当作被丢弃的表达式语句。
            let code = self.emit_value(value)?;
            self.line(format!("(void)({code});"));
        }
        Ok(())
    }

    fn emit_stmt(&mut self, stmt: &Stmt) -> Result<(), String> {
        match stmt {
            Stmt::Expr(value) => {
                let code = self.emit_value(value)?;
                self.line(format!("{code};"));
                Ok(())
            }
            other => Err(format!("ir_to_c 尚未支持语句：{other:?}")),
        }
    }

    fn emit_value(&mut self, value: &Value) -> Result<String, String> {
        match value {
            Value::Literal(literal) => Ok(Self::literal_code(literal)),
            Value::Call { callee, args, .. } => {
                let Callee::Function { name, .. } = callee else {
                    return Err(format!("ir_to_c 尚未支持这类调用：{callee:?}"));
                };
                // `print` / `write`：与旧路径一样落成 hi_print_str / hi_print_int + hi_nl。
                if name != "print" {
                    return Err(format!("ir_to_c 尚未支持函数调用 `{name}`"));
                }
                let Some(arg) = args.first() else {
                    return Err("print 缺少实参".to_string());
                };
                let arg_code = self.emit_value(&arg.value)?;
                let printed = match &arg.value {
                    Value::Literal(Literal::Int(_)) => "hi_print_int",
                    Value::Literal(Literal::Float(_)) => "hi_print_float",
                    Value::Literal(Literal::Bool(_)) => "hi_print_bool",
                    Value::Literal(Literal::Text(_)) => "hi_print_str",
                    _ => return Err("ir_to_c 尚未支持打印非字面量".to_string()),
                };
                Ok(format!("{printed}({arg_code}); hi_nl();"))
            }
            Value::Load(Place::Slot(_)) => Err("ir_to_c 尚未支持读槽".to_string()),
            other => Err(format!("ir_to_c 尚未支持值：{other:?}")),
        }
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
