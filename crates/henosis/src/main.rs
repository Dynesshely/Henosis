//! Henosis 命令行前端原型（阶段 0）。

use henosis::fmt::format_source;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
henosis — 语言前端原型

用法:
  henosis format [--check|--write|--stdout] <路径>...

  --check    只检查，不符合格式化规则时退出码为 1（默认）
  --write    就地重写文件
  --stdout   把结果打印到标准输出（仅接受单个文件）
";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    match cmd.as_str() {
        "format" => run_format(&args[1..]),
        "lex" => run_lex(&args[1..]),
        "parse" => run_parse(&args[1..]),
        "symbols" => run_symbols(&args[1..]),
        "resolve" => run_resolve(&args[1..]),
        "check" => run_check(&args[1..]),
        "stats" => run_stats(&args[1..]),
        "run" => run_program(&args[1..]),
        "build" => run_build(&args[1..]),
        "test" => run_test(&args[1..]),
        "lint" => run_lint(&args[1..]),
        "lsp" => run_lsp(&args[1..]),
        "cst" => run_cst(&args[1..]),
        "describe" => {
            for arg in &args[1..] {
                if arg != "--json" {
                    eprintln!("用法: henosis describe --json");
                    return ExitCode::from(2);
                }
            }
            println!("{}", henosis::parser::describe_json());
            ExitCode::SUCCESS
        }
        "modules" => run_modules(&args[1..]),
        "--version" | "-V" | "version" => {
            println!("henosis {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "--help" | "-h" | "help" => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("未知子命令: {other}");
            print!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Check,
    Write,
    Stdout,
}

fn run_format(args: &[String]) -> ExitCode {
    let mut mode = Mode::Check;
    let mut paths: Vec<String> = Vec::new();
    let mut use_stdin = false;
    let mut reindent = false;
    for arg in args {
        match arg.as_str() {
            "--check" => mode = Mode::Check,
            "--write" | "-w" => mode = Mode::Write,
            "--stdout" => mode = Mode::Stdout,
            "--stdin" => use_stdin = true,
            "--reindent" => reindent = true,
            other => paths.push(other.to_string()),
        }
    }

    // 编辑器场景：从标准输入读源码，格式化结果写标准输出
    if use_stdin {
        let mut input = String::new();
        if std::io::Read::read_to_string(&mut std::io::stdin(), &mut input).is_err() {
            eprintln!("读取标准输入失败");
            return ExitCode::from(2);
        }
        let prepared = if reindent {
            henosis::fmt::normalize_spacing(&henosis::fmt::reindent(&input))
        } else {
            input
        };
        print!("{}", format_source(&prepared));
        return ExitCode::SUCCESS;
    }

    if paths.is_empty() {
        eprintln!("缺少路径");
        return ExitCode::from(2);
    }

    let mut files = Vec::new();
    for p in &paths {
        collect(Path::new(p), &mut files);
    }
    if files.is_empty() {
        eprintln!("没有找到 .henosis 文件");
        return ExitCode::from(2);
    }
    files.sort();
    files.dedup();

    let mut failed = false;
    for file in &files {
        let src = match fs::read_to_string(file) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("读取失败 {}: {e}", file.display());
                failed = true;
                continue;
            }
        };
        let formatted = format_source(&src);
        match mode {
            Mode::Stdout => {
                if files.len() > 1 {
                    eprintln!("--stdout 只接受单个文件");
                    return ExitCode::from(2);
                }
                print!("{formatted}");
            }
            Mode::Write => {
                if formatted != src {
                    if let Err(e) = fs::write(file, &formatted) {
                        eprintln!("写入失败 {}: {e}", file.display());
                        failed = true;
                    } else {
                        println!("已格式化 {}", file.display());
                    }
                }
            }
            Mode::Check => {
                if formatted != src {
                    println!("需要格式化 {}", file.display());
                    failed = true;
                }
            }
        }
    }

    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_symbols(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("用法: henosis symbols <文件>");
        return ExitCode::from(2);
    };
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败 {path}: {e}");
            return ExitCode::from(2);
        }
    };
    let result = henosis::parser::parse(&src);
    let table = henosis::symbols::collect(&result.root);
    for symbol in &table.symbols {
        let byte = result.tokens.get(symbol.start).map(|t| t.start).unwrap_or(0);
        let line = src[..byte].matches('\n').count() + 1;
        println!("{:>4}  {:<8} scope {:<3} {}", line, symbol.kind, symbol.scope, symbol.name);
    }
    for dup in &table.duplicates {
        eprintln!("重复定义: {} ({})", dup.name, dup.kind);
    }
    if table.duplicates.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn run_resolve(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("用法: henosis resolve <文件>");
        return ExitCode::from(2);
    };
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败 {path}: {e}");
            return ExitCode::from(2);
        }
    };
    let result = henosis::parser::parse(&src);
    let table = henosis::symbols::collect(&result.root);
    let resolution = henosis::symbols::resolve(&result.root, &table);
    for item in resolution.resolved.iter().take(12) {
        let symbol = &table.symbols[item.target];
        println!("{:<16} -> {:<8} scope {}", item.name, symbol.kind, symbol.scope);
    }
    println!(
        "resolved={} unresolved={}",
        resolution.resolved.len(),
        resolution.unresolved.len()
    );
    let mut names: Vec<String> = resolution.unresolved.iter().map(|u| u.name.clone()).collect();
    names.sort();
    names.dedup();
    if !names.is_empty() {
        println!("unresolved: {}", names.join(" "));
    }
    ExitCode::SUCCESS
}

fn run_modules(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("用法: henosis modules <文件>");
        return ExitCode::from(2);
    };
    let path = std::path::PathBuf::from(path);
    let src = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败: {e}");
            return ExitCode::from(2);
        }
    };
    let parsed = henosis::parser::parse(&src);
    let resolver = henosis::modules::Resolver::new(path.parent().unwrap_or(Path::new(".")));
    println!("lib 根: {}", resolver.lib_root.display());
    let mut failed = 0usize;
    for module in henosis::modules::imports_of(&parsed.root) {
        match resolver.resolve(&path, &module) {
            Ok(found) => println!("  {module} -> {}", found.display()),
            Err(error) => {
                println!("  {module} -> ERROR: {error}");
                failed += 1;
            }
        }
    }
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn run_cst(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("用法: henosis cst <文件>");
        return ExitCode::from(2);
    };
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败 {path}: {e}");
            return ExitCode::from(2);
        }
    };
    let parsed = henosis::parser::parse(&src);
    let full = henosis::lexer::lex(&src).unwrap_or_default();
    let cst = henosis::cst::build(&src, &full, &parsed.tokens, &parsed.root);
    print_cst(&cst, &src, &full, 0);
    if henosis::cst::roundtrip_matches(&src, &full, &cst) {
        println!("lossless: ok（{} 个 trivia 叶子）", cst.trivia_count());
        ExitCode::SUCCESS
    } else {
        eprintln!("lossless: FAILED");
        ExitCode::from(1)
    }
}

fn print_cst(
    node: &henosis::cst::CstNode,
    src: &str,
    full: &[henosis::lexer::Token],
    depth: usize,
) {
    let pad = "  ".repeat(depth);
    let label = node.text.clone().unwrap_or_default();
    println!("{pad}{} {label}", node.kind.as_str());
    for child in &node.children {
        match child {
            henosis::cst::CstChild::Node(inner) => print_cst(inner, src, full, depth + 1),
            henosis::cst::CstChild::Token { start, trivia } => {
                let token = &full[*start];
                let text = &src[token.start.min(src.len())..token.end.min(src.len())];
                let visible = text.replace('\n', "\\n").replace('\t', "\\t");
                let tag = if *trivia { "trivia" } else { "token " };
                println!("{}{tag} {:?}", "  ".repeat(depth + 1), visible);
            }
        }
    }
}

fn run_lsp(args: &[String]) -> ExitCode {
    if !args.iter().any(|a| a == "--stdio") {
        eprintln!("用法: henosis lsp --stdio");
        return ExitCode::from(2);
    }
    match henosis::lsp::serve_stdio() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("LSP 退出: {e}");
            ExitCode::from(1)
        }
    }
}

fn run_lint(args: &[String]) -> ExitCode {
    let json = args.iter().any(|a| a == "--json");
    let paths: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if paths.is_empty() {
        eprintln!("用法: henosis lint [--json] <路径>...");
        return ExitCode::from(2);
    }
    let mut files = Vec::new();
    for p in paths {
        collect(Path::new(p), &mut files);
    }
    files.sort();
    files.dedup();

    let mut total = 0usize;
    let mut errors = 0usize;
    let mut items: Vec<String> = Vec::new();
    for file in &files {
        let Ok(src) = fs::read_to_string(file) else { continue };
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        for d in henosis::lint::lint_with_path(&src, Some(file)) {
            total += 1;
            if d.severity == henosis::lint::Severity::Error {
                errors += 1;
            }
            if json {
                items.push(henosis::lint::to_json(std::slice::from_ref(&d), &name));
            } else {
                println!(
                    "{}:{}:{} {} [{}] {}",
                    name,
                    d.line,
                    d.column,
                    d.severity.as_str(),
                    d.code,
                    d.message
                );
            }
        }
    }
    if json {
        println!("[{}]", items.join(","));
    } else {
        println!("{total} 条诊断（{errors} 个错误）");
    }
    if errors == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

const BUILD_USAGE: &str = r#"用法: henosis build <文件.henosis> [选项]

  --out=<路径>          可执行文件输出路径（默认 <源码目录>/<名字>[.exe]）
  --emit-c[=<路径>]     额外保留生成的 C 源码（不带值时默认 <源码目录>/<名字>.c）
  --emit-llvm[=<路径>]  走 LLVM 后端（不带值时默认 <源码目录>/<名字>.ll）
  --opt=<0|1|2|3>       优化级别（默认 2）
  -h, --help            显示本帮助

带值的选项一律写成 --name=value（等号形式），值里可以含空格与 = 以外的任何字符。

示例:
  henosis build hello.henosis
  henosis build hello.henosis --out=target/hello.exe
  henosis build hello.henosis --emit-llvm
  henosis build hello.henosis --emit-llvm --out=target/hello.exe
  henosis build hello.henosis --emit-llvm=target/hello.ll --out=target/hello.exe
  henosis build hello.henosis --emit-c --emit-llvm
"#;
fn run_build(args: &[String]) -> ExitCode {
    // 参数解析规则（2026-11-25 统一）：
    // - 源文件是唯一的非选项位置参数，选项写在文件前后都行；
    // - 带值的选项一律 `--name=value`（等号形式）。值里可以含 `=` 之后的任何字符，
    //   所以 `--emit-llvm=a.ll` 与 `--out=target/a.exe` 都不再有歧义；
    // - `--emit-c` / `--emit-llvm` 是**开关**，值可选：不给值就用默认命名。
    //
    // 历史坑：早前 `--emit-llvm` 无条件吞下一个参数，`--emit-llvm --out x.exe` 会把 `--out`
    // 当成 IR 路径，生成的 IR 文件名就叫 `--out`，clang 报「unknown argument: --out」，
    // 错误信息指向编译器、看着像 clang 的 bug。等号形式从语法上消灭了这一类误解析。
    let mut file: Option<String> = None;
    let mut emit_c: Option<String> = None;
    let mut emit_c_requested = false;
    let mut emit_llvm: Option<String> = None;
    let mut emit_llvm_requested = false;
    let mut out_path: Option<String> = None;
    let mut opt_level = "2".to_string();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                eprint!("{BUILD_USAGE}");
                return ExitCode::SUCCESS;
            }
            "--emit-c" => emit_c_requested = true,
            "--emit-llvm" => emit_llvm_requested = true,
            other if other.starts_with("--emit-c=") => {
                emit_c_requested = true;
                emit_c = Some(other["--emit-c=".len()..].to_string());
            }
            other if other.starts_with("--emit-llvm=") => {
                emit_llvm_requested = true;
                emit_llvm = Some(other["--emit-llvm=".len()..].to_string());
            }
            other if other.starts_with("--out=") => {
                let value = &other["--out=".len()..];
                if value.is_empty() {
                    eprintln!("--out= 需要路径，例如 --out=target/app.exe");
                    return ExitCode::from(2);
                }
                out_path = Some(value.to_string());
            }
            other if other.starts_with("--opt=") => {
                match &other["--opt=".len()..] {
                    level @ ("0" | "1" | "2" | "3") => opt_level = level.to_string(),
                    _ => {
                        eprintln!("--opt= 需要 0 / 1 / 2 / 3");
                        return ExitCode::from(2);
                    }
                }
            }
            "--out" | "--opt" => {
                eprintln!("{arg} 需要写成等号形式，例如 {arg}=<值>");
                eprint!("{BUILD_USAGE}");
                return ExitCode::from(2);
            }
            other if other.starts_with("--") => {
                eprintln!("未知选项 {other}");
                eprint!("{BUILD_USAGE}");
                return ExitCode::from(2);
            }
            other => {
                if let Some(previous) = &file {
                    eprintln!("只能指定一个源文件（已经给了 {previous}）");
                    return ExitCode::from(2);
                }
                file = Some(other.to_string());
            }
        }
    }
    let Some(path) = file else {
        eprint!("{BUILD_USAGE}");
        return ExitCode::from(2);
    };

    let entry_src = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败 {path}: {e}");
            return ExitCode::from(2);
        }
    };
    // 有 import 时按依赖图拼接源码（依赖在前，入口在后）
    let src = match henosis::modules::load_graph(Path::new(&path)) {
        Ok(units) if units.len() > 1 => units
            .iter()
            .map(|(_, text)| text.clone())
            .collect::<Vec<_>>()
            .join("\n"),
        Ok(_) => entry_src.clone(),
        Err(e) => {
            eprintln!("模块加载失败: {e}");
            return ExitCode::from(1);
        }
    };
    let input_path = Path::new(&path);
    let stem = input_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "out".into());
    // 产物默认落在**源码所在目录**，不是当前工作目录——否则在仓库根跑一次 build
    // 就会在根目录留下 .c / .exe（曾积累 105 个 .c）。
    let base_dir = input_path.parent().unwrap_or_else(|| Path::new("."));
    // LLVM 路线：生成 .ll，再用 clang 链接运行时
    if let Some(llvm_path) = emit_llvm
        .clone()
        .or_else(|| emit_llvm_requested.then(|| base_dir.join(format!("{stem}.ll")).to_string_lossy().to_string()))
    {
        let ir = match henosis::llvm::compile(&src) {
            Ok(ir) => ir,
            Err(e) => {
                eprintln!("LLVM 代码生成失败: {e}");
                return ExitCode::from(1);
            }
        };
        if let Err(e) = fs::write(&llvm_path, &ir) {
            eprintln!("写入 IR 失败 {llvm_path}: {e}");
            return ExitCode::from(2);
        }
        let exe_path = out_path.clone().unwrap_or_else(|| {
            let name = if cfg!(windows) {
                format!("{stem}.exe")
            } else {
                stem.clone()
            };
            base_dir.join(name).to_string_lossy().to_string()
        });
        let compiler = std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
            if cfg!(windows) {
                "clang".to_string()
            } else {
                "cc".to_string()
            }
        });
        // 用到原生模块时把内嵌的 henosis-rt 解到临时目录，链接后随 NativeLib 的 Drop 清理。
        let uses_native_module = ir_needs_native_module(&ir);
        let native = match native_rt_for(&compiler, ir.contains("@rt_time_") || uses_native_module) {
            Ok(value) => value,
            Err(message) => {
                eprintln!("{message}");
                return ExitCode::from(1);
            }
        };
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c");
        // 先编成目标文件，再与运行时一起链接（避免 -x c 作用到 .ll 上）
        let object_path = format!("{llvm_path}.o");
        let compile_object = std::process::Command::new(&compiler)
            .arg(format!("-O{opt_level}"))
            .arg("-c")
            .arg(&llvm_path)
            .arg("-o")
            .arg(&object_path)
            .output();
        match compile_object {
            Ok(result) if result.status.success() => {}
            Ok(result) => {
                eprintln!("clang 编译 IR 失败:\n{}", String::from_utf8_lossy(&result.stderr));
                return ExitCode::from(1);
            }
            Err(e) => {
                eprintln!("无法调用 clang: {e}");
                return ExitCode::from(2);
            }
        }
        let mut link = std::process::Command::new(&compiler);
        link.arg(format!("-O{opt_level}"))
            .arg("-o")
            .arg(&exe_path)
            .arg(&object_path)
            .arg(&runtime);
        // Regex / JSON 的适配层单独成文件：只在产物用到时才参与链接，
        // 否则所有 LLVM 产物都会被它拖去链接 henosis-rt。
        if uses_native_module {
            link.arg(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_native.c"),
            );
        }
        link.arg("-lm");
        if let Some(native) = &native {
            link.args(&native.args);
        }
        let output = link.output();
        match output {
            Ok(result) if result.status.success() => {
                println!("已生成 {exe_path}（LLVM IR {llvm_path}）");
                return ExitCode::SUCCESS;
            }
            Ok(result) => {
                eprintln!("clang 编译 IR 失败:\n{}", String::from_utf8_lossy(&result.stderr));
                return ExitCode::from(1);
            }
            Err(e) => {
                eprintln!("无法调用 clang: {e}");
                return ExitCode::from(2);
            }
        }
    }

    let c_code = match henosis::cbackend::compile(&src) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("编译失败: {e}");
            return ExitCode::from(1);
        }
    };

    let c_path = emit_c
        .or_else(|| emit_c_requested.then(|| format!("{stem}.c")))
        .unwrap_or_else(|| base_dir.join(format!("{stem}.c")).to_string_lossy().to_string());
    if let Err(e) = fs::write(&c_path, &c_code) {
        eprintln!("写入 C 源码失败 {c_path}: {e}");
        return ExitCode::from(2);
    }

    let exe_path = out_path.unwrap_or_else(|| {
        let name = if cfg!(windows) {
            format!("{stem}.exe")
        } else {
            stem.clone()
        };
        base_dir.join(name).to_string_lossy().to_string()
    });

    let compiler = std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
        if cfg!(windows) {
            "clang".to_string()
        } else {
            "cc".to_string()
        }
    });
    let native = match native_rt_for(&compiler, c_code_needs_native(&c_code)) {
        Ok(value) => value,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(1);
        }
    };
    let mut command = std::process::Command::new(&compiler);
    if cfg!(windows) && compiler == "cl" {
        command.args(["/nologo", "/Fe:", &exe_path, &c_path]);
    } else {
        command.args([format!("-O{opt_level}").as_str(), "-o", &exe_path, &c_path]);
    }
    if let Some(native) = &native {
        command.args(&native.args);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(e) => {
            eprintln!("无法调用 C 编译器 {compiler}: {e}");
            eprintln!("请设置 HENOSIS_CC 或安装 clang/cl/gcc");
            return ExitCode::from(2);
        }
    };
    if !output.status.success() {
        eprintln!("C 编译失败:\n{}", String::from_utf8_lossy(&output.stderr));
        return ExitCode::from(1);
    }
    println!("已生成 {exe_path}（C 源码 {c_path}）");
    ExitCode::SUCCESS
}

/// C 产物是否引用了内嵌运行时（时间 / 正则 / JSON 的 ABI 符号）。
fn c_code_needs_native(code: &str) -> bool {
    code.contains("rt_time_") || code.contains("rt_regex_") || code.contains("rt_json_")
}

/// LLVM 产物是否调用了 native 适配层（其定义在 cbackend_native.c 里）。
fn ir_needs_native_module(ir: &str) -> bool {
    ir.contains("@hi_regex_") || ir.contains("@hi_json_") || ir.contains("@hi_native_")
}

/// 用到原生时间库时准备内嵌静态库；ABI 不匹配或没有内嵌库时返回明确错误。
fn native_rt_for(
    compiler: &str,
    needed: bool,
) -> Result<Option<henosis::rt::NativeLib>, String> {
    if !needed {
        return Ok(None);
    }
    henosis::rt::link_support(compiler).map(Some)
}

fn run_test(args: &[String]) -> ExitCode {
    // 不给参数时默认跑可执行用例集
    let default = ["examples/runnable".to_string()];
    let update = args.iter().any(|a| a == "--update");
    let paths_owned: Vec<String> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .cloned()
        .collect();
    let paths: &[String] = if paths_owned.is_empty() { &default } else { &paths_owned };
    let mut files = Vec::new();
    for p in paths {
        collect(Path::new(p), &mut files);
    }
    if files.is_empty() {
        eprintln!("用法: henosis test [--update] [路径...]（默认 examples/runnable）");
        return ExitCode::from(2);
    }
    files.sort();
    files.dedup();

    let (mut passed, mut failed) = (0usize, 0usize);
    for file in &files {
        let Ok(src) = fs::read_to_string(file) else { continue };
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        // 带 import 的文件要走依赖图：依赖模块的声明先准备，测试块仍来自本文件。
        // 早前这里逐文件独立解释，`import` 进来的函数一律「未定义」。
        let units: Vec<(String, String)> = henosis::modules::load_graph(file)
            .map(|units| {
                units
                    .into_iter()
                    .map(|(path, text)| (path.to_string_lossy().to_string(), text))
                    .collect()
            })
            .unwrap_or_else(|_| vec![(file.to_string_lossy().to_string(), src.clone())]);
        match henosis::eval::run_tests_units(&units) {
            Ok(outcomes) => {
                for outcome in outcomes {
                    if let Some(snapshot) = &outcome.snapshot {
                        let snap_path = file.with_extension("snap");
                        let label = format!("{name} / {}", outcome.name);
                        if update {
                            let _ = fs::write(&snap_path, snapshot);
                            passed += 1;
                            println!("UPDATED {label}");
                            continue;
                        }
                        let expected = fs::read_to_string(&snap_path).unwrap_or_default();
                        if expected == *snapshot {
                            passed += 1;
                            println!("PASS {label}");
                        } else {
                            failed += 1;
                            println!("FAIL {label} —— 快照不一致（用 --update 更新）");
                        }
                        continue;
                    }
                    match outcome.error {
                        None => {
                            passed += 1;
                            let tag = match outcome.kind {
                                henosis::eval::TestKind::Property => "PROPERTY",
                                _ => "PASS",
                            };
                            println!("{tag} {name} / {}", outcome.name);
                        }
                        Some(e) => {
                            failed += 1;
                            println!("FAIL {name} / {} —— 第 {} 行: {}", outcome.name, e.line, e.message);
                        }
                    }
                }
            }
            Err(e) => {
                failed += 1;
                println!("FAIL {name} —— 第 {} 行: {}", e.line, e.message);
            }
        }
    }
    println!("{passed} passed, {failed} failed");
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn run_program(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("用法: henosis run <文件>");
        return ExitCode::from(2);
    };
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败 {path}: {e}");
            return ExitCode::from(2);
        }
    };
    let units: Vec<(String, String)> = match henosis::modules::load_graph(Path::new(path)) {
        Ok(loaded) => loaded
            .into_iter()
            .map(|(p, s)| (p.to_string_lossy().to_string(), s))
            .collect(),
        Err(e) => {
            eprintln!("模块加载失败: {e}");
            return ExitCode::from(1);
        }
    };
    let result = if units.len() > 1 {
        henosis::eval::run_modules(&units)
    } else {
        henosis::eval::run(&src)
    };
    match result {
        Ok(out) => {
            print!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}: {}", e.line, e.message);
            ExitCode::from(1)
        }
    }
}

fn run_stats(args: &[String]) -> ExitCode {
    let mut files = Vec::new();
    for p in args {
        collect(Path::new(p), &mut files);
    }
    if files.is_empty() {
        eprintln!("用法: henosis stats <路径>...");
        return ExitCode::from(2);
    }
    files.sort();
    files.dedup();

    let mut total = [0usize; 8];
    println!(
        "{:<34} {:>5} {:>5} {:>5} {:>5} {:>5} {:>5} {:>5}",
        "file", "decl", "expr", "for", "type", "resv", "unrs", "errs"
    );
    for file in &files {
        let Ok(src) = fs::read_to_string(file) else { continue };
        let parsed = henosis::parser::parse(&src);
        let table = henosis::symbols::collect(&parsed.root);
        let resolution = henosis::symbols::resolve(&parsed.root, &table);
        let errors = henosis::check::check(&parsed.root, &table);
        let row = [
            parsed.stats.decl_fallback,
            parsed.stats.exprstmt_fallback,
            parsed.stats.for_opaque,
            parsed.stats.type_fallback,
            resolution.resolved.len(),
            resolution.unresolved.len(),
            errors.len(),
            table.symbols.len(),
        ];
        for (i, v) in row.iter().enumerate() {
            total[i] += v;
        }
        let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        println!(
            "{:<34} {:>5} {:>5} {:>5} {:>5} {:>5} {:>5} {:>5}",
            name, row[0], row[1], row[2], row[3], row[4], row[5], row[6]
        );
    }
    println!(
        "{:<34} {:>5} {:>5} {:>5} {:>5} {:>5} {:>5} {:>5}",
        format!("总计（符号 {}）", total[7]),
        total[0], total[1], total[2], total[3], total[4], total[5], total[6]
    );
    ExitCode::SUCCESS
}

fn run_check(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("用法: henosis check <文件>");
        return ExitCode::from(2);
    };
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败 {path}: {e}");
            return ExitCode::from(2);
        }
    };
    let result = henosis::parser::parse(&src);
    let table = henosis::symbols::collect(&result.root);
    let errors = henosis::check::check(&result.root, &table);
    for error in &errors {
        let byte = result.tokens.get(error.start).map(|t| t.start).unwrap_or(0);
        let line = src[..byte].matches('\n').count() + 1;
        eprintln!("{line}: {}", error.message);
    }
    if errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn run_parse(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("用法: henosis parse <文件>");
        return ExitCode::from(2);
    };
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败 {path}: {e}");
            return ExitCode::from(2);
        }
    };
    let result = henosis::parser::parse(&src);
    print_node(&result.root, &result.tokens, &src, 0);
    if args.iter().any(|a| a == "--fallbacks") {
        report_fallbacks(&result.root, &result.tokens, &src);
    }
    for diag in &result.diags {
        epilogue_warn(&format!(
            "{}..{} 解析错误: {}",
            diag.start, diag.end, diag.message
        ));
    }
    eprintln!(
        "stats: decl_fallback={} exprstmt_fallback={} for_opaque={} type_fallback={}",
        result.stats.decl_fallback,
        result.stats.exprstmt_fallback,
        result.stats.for_opaque,
        result.stats.type_fallback
    );
    if result.diags.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn report_fallbacks(node: &henosis::parser::Node, tokens: &[henosis::lexer::Token], src: &str) {
    use henosis::parser::NodeKind;
    if node.kind == NodeKind::ExprStmt && node.children.is_empty() {
        let byte = tokens.get(node.start).map(|t| t.start).unwrap_or(0);
        let line = src[..byte].matches('\n').count() + 1;
        let text: String = src[byte..].lines().next().unwrap_or("").trim().chars().take(50).collect();
        eprintln!("fallback line {line}: {text}");
    }
    for child in &node.children {
        report_fallbacks(child, tokens, src);
    }
}

fn epilogue_warn(message: &str) {
    eprintln!("{message}");
}

fn print_node(node: &henosis::parser::Node, tokens: &[henosis::lexer::Token], src: &str, depth: usize) {
    let start_byte = tokens.get(node.start).map(|t| t.start).unwrap_or(0);
    let end_byte = tokens
        .get(node.end.saturating_sub(1))
        .map(|t| t.end)
        .unwrap_or(start_byte);
    let preview: String = src
        .get(start_byte..end_byte)
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(58)
        .collect();
    let label = match &node.text {
        Some(t) => format!("{} {}", node.kind.as_str(), t),
        None => node.kind.as_str().to_string(),
    };
    println!("{}{} {}", "  ".repeat(depth), label, preview);
    for child in &node.children {
        print_node(child, tokens, src, depth + 1);
    }
}

fn run_lex(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("用法: henosis lex <文件>");
        return ExitCode::from(2);
    };
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败 {path}: {e}");
            return ExitCode::from(2);
        }
    };
    match henosis::lexer::lex(&src) {
        Ok(tokens) => {
            for token in &tokens {
                let text = token.text(&src);
                let shown = text.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t");
                println!("{:>5}..{:<5} {:<12} {:?}", token.start, token.end, format!("{:?}", token.kind), shown);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("词法错误 @{}: {}", e.start, e.message);
            ExitCode::from(1)
        }
    }
}

fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let Ok(entries) = fs::read_dir(path) else { return };
        for entry in entries.flatten() {
            collect(&entry.path(), out);
        }
    } else if path.extension().is_some_and(|e| e == "henosis") {
        out.push(path.to_path_buf());
    }
}