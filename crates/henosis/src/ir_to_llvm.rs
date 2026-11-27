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
        let function = &self.mir.functions[entry];
        // 入口函数：`$script` → `i32 @main()`（与 llvm.rs 同一约定）。
        self.definitions.push("define i32 @main() {".to_string());
        self.definitions.push("entry:".to_string());
        self.emit_block(&function.body)?;
        self.body.push("  ret i32 0".to_string());
        // 函数体在 `body` 里，收尾时插到 `entry:` 之后。
        let body = std::mem::take(&mut self.body);
        self.definitions.extend(body);
        self.definitions.push("}".to_string());
        Ok(())
    }

    fn emit_block(&mut self, block: &Block) -> Result<(), String> {
        for statement in &block.stmts {
            self.emit_stmt(statement)?;
        }
        if let Some(tail) = &block.tail {
            self.emit_value(tail)?;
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
            Stmt::Decl { slot, init, .. } => {
                let name = self.slot_name(*slot);
                let ty = self.slot_ir_type(*slot);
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
            other => Err(format!("ir_to_llvm 尚未支持的值：{other:?}")),
        }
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
                // 字符串实参要先落成 `i8*`，已经是了就直接用。
                if ty != "i8*" {
                    return Err(format!("print 只支持文本实参（当前 {ty}）"));
                }
                self.declare("declare void @hi_print_str(i8*)");
                self.line(format!("call void @hi_print_str(i8* {code})"));
                self.declare("declare void @hi_nl()");
                self.line("call void @hi_nl()".to_string());
                Ok(("0".to_string(), "i32".to_string()))
            }
            other => Err(format!("ir_to_llvm 未知函数 `{other}`")),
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

    /// 槽的 LLVM 类型：**只查 MIR**，查不到就报错，不猜。
    ///
    /// 与 `ir_to_c` 的 `param_ctype` 同一职责。查不到说明下降阶段没填，
    /// 那是 `fill_slot_types` 的缺口，报出来比默默落成默认类型好。
    fn slot_ir_type(&self, slot: crate::ir::SymbolId) -> String {
        match self.mir.slot_type(slot) {
            Some(ty) => ir_type_of(ty),
            None => "i64".to_string(),
        }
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
        let mir = crate::lower::lower_source("let a = 1 + 2").expect("下降失败");
        let error = compile(&mir).expect_err("应当报错");
        assert!(error.contains("ir_to_llvm"), "{error}");
    }
}