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
  henosis new <目录>      生成一个最小 Henosis 包（henosis.toml + src/main.henosis）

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
        "new" => run_new(&args[1..]),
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

const NEW_USAGE: &str = "用法: henosis new <目录>\n\n  在 <目录>（必须尚不存在）生成一个最小 Henosis 包：\n    henosis.toml      项目清单（[project] + [build]）\n    src/main.henosis  可直接 build / run 的入口\n  已有路径一律拒绝，不会覆盖任何文件。\n";

fn run_new(args: &[String]) -> ExitCode {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        eprint!("{NEW_USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.len() != 1 || args[0].starts_with('-') {
        eprintln!("用法: henosis new <目录>");
        eprint!("{NEW_USAGE}");
        return ExitCode::from(2);
    }
    match scaffold_package(Path::new(&args[0])) {
        Ok((name, manifest_path, entry_path)) => {
            println!("已创建包 {name}");
            println!("  {}", manifest_path.display());
            println!("  {}", entry_path.display());
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(1)
        }
    }
}

/// 把目录名收拾成清单允许的包名（[a-z0-9][a-z0-9-]*[a-z0-9]）。
fn package_name_from_dir(dir: &Path) -> String {
    let raw = dir
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut name = String::new();
    let mut pending_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !name.is_empty() {
                name.push('-');
            }
            pending_dash = false;
            name.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    while name.ends_with('-') {
        name.pop();
    }
    if name.is_empty() {
        "app".to_string()
    } else {
        name
    }
}

/// 生成最小包。目标已存在（文件 / 目录 / 符号链接）时一律拒绝，不覆盖任何东西。
fn scaffold_package(target: &Path) -> Result<(String, PathBuf, PathBuf), String> {
    if target.as_os_str().is_empty() {
        return Err("henosis new 需要目录名".to_string());
    }
    if target.file_name().is_none() {
        return Err(format!(
            "目标路径 {} 必须以普通目录名结尾（不能是 . 或 ..）",
            target.display()
        ));
    }
    if fs::symlink_metadata(target).is_ok() {
        return Err(format!(
            "目标 {} 已存在：henosis new 不会覆盖已有路径。请换一个不存在的目录名。",
            target.display()
        ));
    }
    let name = package_name_from_dir(target);
    let manifest = format!(
        "[project]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/main.henosis\"\nsource = \"src\"\n\n[build]\nout = \"target\"\nopt = 2\n"
    );
    let main_source = format!("fn main() {{\n    print(\"hello from {name}\")\n}}\n");
    let manifest_path = target.join("henosis.toml");
    let src_dir = target.join("src");
    let entry_path = src_dir.join("main.henosis");

    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("无法创建目录 {}: {error}", parent.display()))?;
        }
    }
    // 目标目录用 create_dir（不是 create_dir_all）独占创建：即使检查和创建之间
    // 被别人抢先建好了同名目录，也以 AlreadyExists 失败，不会写进已有目录。
    fs::create_dir(target)
        .map_err(|error| format!("无法创建目录 {}（不会覆盖已有路径）: {error}", target.display()))?;
    if let Err(error) = fs::create_dir(&src_dir) {
        let _ = fs::remove_dir(target);
        return Err(format!("无法创建目录 {}: {error}", src_dir.display()));
    }
    if let Err(error) = write_new_file(&manifest_path, &manifest) {
        let _ = fs::remove_dir(&src_dir);
        let _ = fs::remove_dir(target);
        return Err(error);
    }
    if let Err(error) = write_new_file(&entry_path, &main_source) {
        let _ = fs::remove_file(&manifest_path);
        let _ = fs::remove_dir(&src_dir);
        let _ = fs::remove_dir(target);
        return Err(error);
    }
    Ok((name, manifest_path, entry_path))
}

/// 只创建新文件（create_new）：即使检查后被别人抢先创建，也不覆盖。
fn write_new_file(path: &Path, content: &str) -> Result<(), String> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            format!(
                "无法创建文件 {}（不会覆盖已有文件）: {error}",
                path.display()
            )
        })?;
    file.write_all(content.as_bytes())
        .map_err(|error| format!("写入失败 {}: {error}", path.display()))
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
    // 点分 import 的根与 build/run/test 同一个口径：包有清单时用 [project].source（0032 D1）。
    let manifest = match load_manifest(&path) {
        Ok(manifest) => manifest,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let source_root = match &manifest {
        Some(manifest) => manifest.source_root(&path),
        None => path.parent().unwrap_or(Path::new(".")).to_path_buf(),
    };
    let mut resolver = henosis::modules::Resolver::new(&source_root);
    if let Some(manifest) = &manifest {
        match henosis::manifest::PackageGraph::load(manifest, &source_root) {
            Ok(graph) => {
                for warning in &graph.warnings {
                    eprintln!("{warning}");
                }
                resolver.attach_packages(&graph);
            }
            Err(message) => {
                eprintln!("{message}");
                return ExitCode::from(2);
            }
        }
    }
    println!("lib 根: {}", resolver.lib_root.display());
    println!("源码根: {}", resolver.project_root.display());
    let mut failed = 0usize;
    for module in henosis::modules::imports_of(&parsed.root) {
        // 用 resolve_module：@core/… / @std/… 命中内建模块表时不碰磁盘（0032 D5）。
        match resolver.resolve_module(&path, &module) {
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

/// 目标平台（`--target=`）。WASM 与原生是两个产物形态：运行时不同、clang 参数不同。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetKind {
    Native,
    Wasm,
}

/// 命令的目标：一个**包**（有清单）或匿名包（无清单，行为与今天一致）。
///
/// 0032 D1：构建单位是包——一份 `henosis.toml` + 一棵源码树；单文件仍是合法的匿名包。
/// 这里把「包根 / 源码根 / 入口 / 产物根 / 产物名」一次算清，三个命令共用同一个口径。
#[derive(Debug)]
struct Target {
    /// 清单；匿名包为 None。
    manifest: Option<henosis::manifest::Manifest>,
    /// 本地 path 包图（0032 §9）；匿名包 / 无路径依赖时仍加载根包，匿名包为 None。
    packages: Option<henosis::manifest::PackageGraph>,
    /// 点分 import 与命名空间校验的根（0032 D1）。
    source_root: PathBuf,
    /// 入口文件。
    entry: PathBuf,
    /// 产物目录：`[build].out` → 包根/target；匿名包 = 入口文件所在目录（与今天一致）。
    out_dir: PathBuf,
    /// 产物名：`[project].name` → 入口文件 stem。
    name: String,
}

impl Target {
    /// 依赖图选项：点分 import 相对**源码根**，@ 的磁盘根沿用 0008 的两级。
    fn graph_options(&self) -> henosis::modules::GraphOptions<'_> {
        henosis::modules::GraphOptions {
            source_root: Some(&self.source_root),
            lib_root: None,
            packages: self.packages.as_ref(),
        }
    }

    /// 产物路径（可执行文件）。
    fn exe_path(&self) -> PathBuf {
        let name = if cfg!(windows) {
            format!("{}.exe", self.name)
        } else {
            self.name.clone()
        };
        self.out_dir.join(name)
    }

    /// `--emit-*` 不带值时的默认落点：**永远在产物目录**，不在源码目录（0032 D6-4）。
    fn emit_path(&self, extension: &str) -> PathBuf {
        self.out_dir.join(format!("{}.{extension}", self.name))
    }
}

/// 从 start 向上取最近的 henosis.toml，并解析它（语法错误 = Err，不回退默认值）。
fn load_manifest(start: &Path) -> Result<Option<henosis::manifest::Manifest>, String> {
    let Some(path) = henosis::manifest::find_manifest(start) else {
        return Ok(None);
    };
    let Some(loaded) = henosis::manifest::load(&path)? else {
        return Ok(None);
    };
    for warning in &loaded.warnings {
        eprintln!("{warning}");
    }
    Ok(Some(loaded.manifest))
}

/// 目录参数没有清单时，按固定顺序猜默认入口（**不四处搜索**，找不到就明确报错）。
fn default_entry(dir: &Path) -> Result<PathBuf, String> {
    for candidate in ["src/main.henosis", "main.henosis"] {
        let path = dir.join(candidate);
        if path.is_file() {
            return Ok(path);
        }
    }
    let mut found: Vec<PathBuf> = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "henosis") {
                found.push(path);
            }
        }
    }
    found.sort();
    match found.len() {
        0 => Err(format!(
            "{} 下没有 .henosis 文件（默认入口是 src/main.henosis 或 main.henosis）",
            dir.display()
        )),
        1 => Ok(found.remove(0)),
        _ => {
            let mut message = format!(
                "{} 下没有 henosis.toml，且有 {} 个 .henosis 文件，无法确定入口：",
                dir.display(),
                found.len()
            );
            for path in found.iter().take(8) {
                message.push_str(&format!("\n  {}", path.display()));
            }
            message.push_str("\n请给出具体文件，或在目录里放一份 henosis.toml 写明 [project].entry。");
            Err(message)
        }
    }
}

/// 把命令行的路径（文件 / 包目录 / 省略）解析成构建目标。
///
/// 优先级（0032 D6-3）：CLI 显式值 > 清单 > 内建默认。
/// - 省略参数：从当前目录向上找清单，用 `[project].entry`；找不到清单就报错。
/// - 目录：找清单；有清单用它的 entry/source/out，没有清单按默认入口猜。
/// - 文件：**CLI 覆盖清单的入口**（`[project].entry` 不生效），其余键仍来自清单。
fn resolve_target(arg: Option<&str>) -> Result<Target, String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (entry, manifest) = match arg {
        None => {
            let manifest = load_manifest(&cwd)?.ok_or_else(|| {
                format!(
                    "{} 里没有 henosis.toml：省略路径时需要一个包。\n\
                     请给出包目录或 .henosis 文件，或在当前目录放一份清单写明 [project].entry。",
                    cwd.display()
                )
            })?;
            let entry = manifest.entry_path().ok_or_else(|| {
                "清单里没有 [project].entry：省略路径时无从知道入口。\n".to_owned()
                    + "请补上 [project].entry = \"src/main.henosis\"，或直接给出文件路径。"
            })?;
            (entry, Some(manifest))
        }
        Some(raw) => {
            let path = PathBuf::from(raw);
            if path.is_dir() {
                let manifest = load_manifest(&path)?;
                let entry = match &manifest {
                    Some(manifest) => match manifest.entry_path() {
                        Some(entry) => entry,
                        None => default_entry(&path)?,
                    },
                    None => default_entry(&path)?,
                };
                (entry, manifest)
            } else {
                // 文件：CLI 的路径就是入口，清单只提供 source / out / name。
                let manifest = load_manifest(&path)?;
                (path, manifest)
            }
        }
    };

    if !entry.is_file() {
        let hint = match &manifest {
            Some(manifest) => format!("（清单 {}）", manifest.path.display()),
            None => String::new(),
        };
        return Err(format!("找不到入口文件 {}{hint}", entry.display()));
    }

    let source_root = match &manifest {
        Some(manifest) => manifest.source_root(&entry),
        None => entry
            .parent()
            .map(|parent| parent.to_path_buf())
            .unwrap_or_else(|| PathBuf::from(".")),
    };
    let out_dir = match &manifest {
        Some(manifest) => manifest.out_dir(),
        // 匿名包：与今天逐字节等价——产物落在源码旁边（0032 D1）。
        None => entry
            .parent()
            .map(|parent| parent.to_path_buf())
            .unwrap_or_else(|| PathBuf::from(".")),
    };
    let name = match &manifest {
        Some(manifest) => manifest.artifact_name(&entry),
        None => entry
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| "out".to_string()),
    };

    // 本地 path 包图（0032 §9）：清单里的 path 依赖在这里真正加载；
    // 远程 / 版本来源、缺失清单、包级环都会在这里明确报错。
    let packages = match &manifest {
        Some(manifest) => {
            let graph = henosis::manifest::PackageGraph::load(manifest, &source_root)?;
            for warning in &graph.warnings {
                eprintln!("{warning}");
            }
            Some(graph)
        }
        None => None,
    };

    Ok(Target {
        manifest,
        packages,
        source_root,
        entry,
        out_dir,
        name,
    })
}

/// 命令行的 opt / backend 与清单合并：CLI > 清单 > 内建默认（0032 D6-3）。
fn effective_opt(cli: Option<&str>, manifest: Option<&henosis::manifest::Manifest>) -> String {
    cli.map(str::to_string)
        .or_else(|| manifest.and_then(|m| m.build.opt).map(|level| level.to_string()))
        .unwrap_or_else(|| "2".to_string())
}

const BUILD_USAGE: &str = r#"用法: henosis build [<文件.henosis> | <包目录>] [选项]

  <路径>                可以是 .henosis 文件，也可以含 henosis.toml 的包目录；
                        省略时用当前目录链上最近清单的 [project].entry
  --out=<路径>          可执行文件输出路径（默认 <[build].out>/<[project].name>[.exe]；
                        匿名包默认 <源码目录>/<入口名>[.exe]）
  --emit-c[=<路径>]     额外保留生成的 C 源码（不带值时默认 <产物目录>/<名字>.c）
  --emit-llvm[=<路径>]  走 LLVM 后端（不带值时默认 <产物目录>/<名字>.ll）
  --opt=<0|1|2|3>       优化级别（默认取 [build].opt，再缺省为 2）
  --jobs=<N>            分区循环的并行度（ADR 0031）。本版本只接受 --jobs=1：
                        并行只在解释器，C / LLVM 上 N > 1 是编译错误
  --target=<native|wasm>
                        目标平台（默认 native）。wasm 走 freestanding 最小运行时
                        （src/wasm_runtime.c），只支持 print / 算术 / 字符串；
                        产物是 .wasm、同名的 .mjs 加载器（Node 直接跑）和同目录的
                        index.html 浏览器演示页（须经 HTTP 打开，file:// 会被 CORS 挡）。
                        用到 Fs / Process / 时间 / Regex / Json 的程序会明确报错
  --link=<路径>         链接一个宿主目标文件（可重复）。只接受 .c / .o / .obj /
                        .a / .lib 的文件路径，不接受链接器选项；给了任何一个
                        --link 就整体取代清单的 [build].link（ADR 0043 D6）
  --lib                 产出静态库（不生成 main，源码里有 main 即错）。与 --link
                        可同用：--link 的 .c 先编译成对象，.o/.obj 与 .a/.lib 的成员
                        一并归档进最终静态库；两者都只对 --target=native 有效（ADR 0043 D6）
  -h, --help            显示本帮助

带值的选项一律写成 --name=value（等号形式），值里可以含空格与 = 以外的任何字符。
优先级一律是：命令行显式值 > 清单 > 内建默认（0032 D6-3）。
链接期 C ABI（ADR 0043）在 C 与 LLVM 后端均可用：extern fn 生成 ABI 声明（实现由 --link 提供），
export fn 额外导出 hn_v1_<名字> 包装，两边共用 include/henosis/ffi.h。边界类型闭集目前是
Integer / Number / Boolean / Text / None / 非泛型 record，其余明确报 E-FFI-TARGET；
C 与 LLVM 后端都支持 --lib 静态库（不含 main；顶层初始化在首次进入导出函数时幂等执行），
--lib 带 main 明确拒绝；--target=wasm 一律 E-FFI-TARGET。

示例:
  henosis build hello.henosis
  henosis build .                        # 包目录：用 [project].entry
  henosis build                          # 当前目录的包
  henosis build target/pkg-demo --out=target/pkg-demo/target/demo.exe
  henosis build hello.henosis --emit-llvm
  henosis build hello.henosis --emit-c --emit-llvm
"#;
/// `--link=` 的一个值是不是合法的宿主目标文件（ADR 0043 D6）。
///
/// 只收文件路径：`.c` / `.o` / `.obj` / `.a` / `.lib`。以 `-` 开头的一律拒绝——
/// `--link=-lfoo` 等于把任意链接器参数塞进命令行（参数注入），清单也就不可移植了。
fn ffi_link_name(value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("--link= 需要路径，例如 --link=native/host.c".to_string());
    }
    if trimmed.starts_with('-') {
        return Err(format!(
            "--link={trimmed}：只接受文件路径，不接受链接器选项（以 - 开头的参数会直接进链接命令行，ADR 0043 D6）"
        ));
    }
    let extension = std::path::Path::new(trimmed)
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "c" | "o" | "obj" | "a" | "lib" => Ok(()),
        _ => Err(format!(
            "--link={trimmed}：只接受 .c / .o / .obj / .a / .lib（实际后缀是 {extension:?}）"
        )),
    }
}

/// 构建最终用哪一份 `--link` 清单（ADR 0043 D6）。
///
/// **CLI 一旦给出任何一个 `--link`，就整体取代清单的 `[build].link`**（沿用 0032 D6-3：
/// CLI > 清单，不隐式合并）。清单里的路径相对清单目录，这里原样带出——解析留给
/// 真正要链接的那一层（C 与 LLVM 两个原生后端都原样追加到编译器命令行；WASM 侧由
/// E-FFI-TARGET 明确拒绝）。
fn ffi_link_list(
    link_given: bool,
    cli: &[String],
    manifest: Option<&henosis::manifest::Manifest>,
) -> Result<Vec<String>, String> {
    if link_given {
        return Ok(cli.to_vec());
    }
    let Some(manifest) = manifest else {
        return Ok(Vec::new());
    };
    for entry in &manifest.build.link {
        ffi_link_name(entry).map_err(|message| format!("清单 [build].link：{message}"))?;
    }
    Ok(manifest.build.link.clone())
}

/// 解释器的 FFI 门（ADR 0043 D7）：含 `extern fn` 的程序不能 `run`。
///
/// 判据只有 `check::has_extern` 一份。必须放在**运行之前**：extern 没有函数体，
/// 放它过去的话调用点会在运行期才炸（更糟的是空函数体被静默跑过、返回默认值）。
fn reject_ffi_in_interpreter(src: &str) -> Option<ExitCode> {
    let parsed = henosis::parser::parse(src);
    if !henosis::check::has_extern(&parsed.root) {
        return None;
    }
    eprintln!(
        "E-FFI-TARGET: 这个程序声明了 extern fn，而解释器没有宿主符号：`henosis run` 不能运行它（ADR 0043 D7）"
    );
    eprintln!("边界函数只在原生链接构建里可用（henosis build --link=…）；`henosis check` 仍可校验签名。");
    Some(ExitCode::from(1))
}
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
    // CLI 的 --opt= 与清单的 [build].opt 是**同一个选择**：CLI 优先，清单只提供默认（0032 D6-3）。
    let mut opt_cli: Option<String> = None;
    // 并行度（0031 P2）：值合法就收下，是否兑现由后面的后端分级决定。
    let mut jobs: u32 = MAX_SUPPORTED_JOBS;
    let mut jobs_given = false;
    let mut target_kind = TargetKind::Native;
    // 链接期 C ABI（ADR 0043 D6）：`--link=` 可重复，`--lib` 是开关。
    // 两者都**只**在 `--target=native` 上有意义（WASM 一律拒绝，见后面的门）。
    let mut link_cli: Vec<String> = Vec::new();
    let mut link_given = false;
    let mut lib = false;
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
                    level @ ("0" | "1" | "2" | "3") => opt_cli = Some(level.to_string()),
                    _ => {
                        eprintln!("--opt= 需要 0 / 1 / 2 / 3");
                        return ExitCode::from(2);
                    }
                }
            }
            other if other.starts_with("--jobs=") => {
                if jobs_given {
                    eprintln!("--jobs= 只能给一次");
                    return ExitCode::from(2);
                }
                match parse_jobs_value(&other["--jobs=".len()..]) {
                    Ok(n) => {
                        jobs = n;
                        jobs_given = true;
                    }
                    Err(message) => {
                        eprintln!("{message}");
                        eprint!("{BUILD_USAGE}");
                        return ExitCode::from(2);
                    }
                }
            }
            "--lib" => lib = true,
            other if other.starts_with("--link=") => {
                let value = &other["--link=".len()..];
                match ffi_link_name(value) {
                    Ok(()) => {
                        link_given = true;
                        link_cli.push(value.to_string());
                    }
                    Err(message) => {
                        eprintln!("{message}");
                        return ExitCode::from(2);
                    }
                }
            }
            "--link" => {
                eprintln!("--link 需要写成等号形式，例如 --link=native/host.c");
                eprint!("{BUILD_USAGE}");
                return ExitCode::from(2);
            }
            other if other.starts_with("--target=") => {
                match &other["--target=".len()..] {
                    "native" => target_kind = TargetKind::Native,
                    "wasm" => target_kind = TargetKind::Wasm,
                    value => {
                        eprintln!("--target= 只接受 native / wasm（给了 {value}）");
                        return ExitCode::from(2);
                    }
                }
            }
            "--target" => {
                eprintln!("--target 需要写成等号形式，例如 --target=wasm");
                eprint!("{BUILD_USAGE}");
                return ExitCode::from(2);
            }
            "--out" | "--opt" | "--jobs" => {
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
    // 并行度的后端分级（0031:325 / P2 验收 6）：C / LLVM（含 wasm 那条 C 路线）没有并行执行器，
    // 而解释器那边也要到 P2 才有。所以构建侧**只接受 --jobs=1**：N > 1 是**编译期错误**，
    // 不是告警、更不是静默串行——静默串行会让用户以为拿到的是并行产物。
    // 文案必须让读者能直接找到依据：0031 与「并行只在解释器」两处关键词都在。
    if jobs > MAX_SUPPORTED_JOBS {
        eprintln!(
            "--jobs={jobs}：并行只在解释器（ADR 0031 的 P2 起），C / LLVM 后端不提供并行执行器。"
        );
        eprintln!("按 0031:325 的三路分级，构建在这里失败，而不是静默按 --jobs=1 编译。");
        eprintln!(
            "请改用 --jobs=1（或省略 --jobs）；需要 --jobs>1 请用 henosis run（P2 落地后）。"
        );
        return ExitCode::from(1);
    }
    // 传目录 / 省略参数都合法（0032 D6-2）：入口、源码根、产物根全部由 Target 算。
    let target = match resolve_target(file.as_deref()) {
        Ok(target) => target,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    if let Err(error) = fs::create_dir_all(&target.out_dir) {
        eprintln!("无法创建产物目录 {}: {error}", target.out_dir.display());
        return ExitCode::from(2);
    }
    let path = target.entry.to_string_lossy().to_string();
    let entry_src = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败 {path}: {e}");
            return ExitCode::from(2);
        }
    };
    // 有 import 时按依赖图拼接源码（依赖在前，入口在后）
    let src = match henosis::modules::load_graph_with(&target.entry, &target.graph_options()) {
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
    // `build` 与 `run` / `check` 走**同一个编译期门**：语法门 + 完整 `check::check`。
    //
    // 早前 build 的静态门只有 `lower_source` 入口那三条（标识符混排 / 分区 / 返回类型标注），
    // 于是 `check::check` 里多出来的规则（例如 `switch` 模式类型）在 check / run 里拒绝、
    // 在 build 里却接受——同一个程序两条命令两种结论。门的判据只有 `check` 模块一份，
    // 这里不挑规则、不另写一份；诊断格式也复用 `print_check_error`（run / check 同款）。
    //
    // 语法没过时 `reject_static_errors` 直接拒绝（`reject_syntax_errors`），**不再放行给下降**：
    // 放行会让「结构还在、只缺一块」的兜底（`let x: Integer =`）一路生成出可执行文件。
    if let Some(code) = reject_static_errors(&src) {
        return code;
    }
    // 链接期 C ABI（ADR 0043 D6 / D7）：`--link` / `--lib` 与边界声明的构建门。
    // 两个原生后端都实现同一 ABI；WASM 一律 E-FFI-TARGET，--lib 带 main 报
    // E-FFI-SIGNATURE。生成层不支持的边界签名由后端明确报 E-FFI-TARGET。
    let ffi_parsed = henosis::parser::parse(&src);
    let has_ffi = henosis::check::has_ffi(&ffi_parsed.root);
    let links = match ffi_link_list(link_given, &link_cli, target.manifest.as_ref()) {
        Ok(links) => links,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    if target_kind == TargetKind::Wasm && (has_ffi || !links.is_empty() || lib) {
        eprintln!(
            "E-FFI-TARGET: --target=wasm 一律拒绝链接期 C ABI：extern / export 声明、--link 与 --lib 在 WASM 上都没有实现（ADR 0043 D7；WASM 的线性内存 / import 名 / 分配器 ABI 另立 ADR）"
        );
        return ExitCode::from(1);
    }
    if lib && ffi_parsed.root.children.iter().any(henosis::check::is_entry_main) {
        eprintln!(
            "E-FFI-SIGNATURE: --lib 产出的是静态库，不能带 main：源码里存在 fn main()（ADR 0043 D6）"
        );
        return ExitCode::from(1);
    }
    // 两个原生后端都实现同一套最小形状（ADR 0043）：extern 声明 + shim、export 的
    // hn_v1_ 包装、--link 真进链接命令、--lib 出静态库（C 与 LLVM 两条路线均可用）。
    warn_undefined_extends(&src);
    let opt_level = effective_opt(opt_cli.as_deref(), target.manifest.as_ref());
    // 清单的 [build].backend = "llvm" 等同于 --emit-llvm（CLI 优先：--emit-c 可以把它压回去）。
    let manifest_llvm = target
        .manifest
        .as_ref()
        .and_then(|manifest| manifest.build.backend)
        == Some(henosis::manifest::Backend::Llvm);
    let emit_llvm_requested = if emit_c_requested {
        false
    } else {
        emit_llvm_requested || manifest_llvm
    };
    // 链接期 C ABI（ADR 0043 D7）：C / LLVM 两个原生后端都实现同一 ABI。
    // ffi_required 决定是否给运行时加 -DHENOSIS_FFI 与 -I include。
    let ffi_required = has_ffi || !links.is_empty() || lib;
    // WASM 第一期只走 C 后端 + freestanding 运行时：两条后端同时要求时明确拒绝。
    if target_kind == TargetKind::Wasm && emit_llvm_requested {
        eprintln!("--target=wasm 不能与 LLVM 后端同用：WASM 走 C 后端 + src/wasm_runtime.c");
        return ExitCode::from(2);
    }
    // 产物默认落在**产物目录**（有清单时是 [build].out，匿名包是源码目录）——
    // 否则在仓库根跑一次 build 就会在根目录留下 .c / .exe（曾积累 105 个 .c）。
    // 显式给了 --out 时，中间产物跟着 exe 走：`--out=target/x.exe` 不该把 x.c 留在源码旁
    // （0032 D6-4 / AGENTS.md §九）。
    let emit_dir = match &out_path {
        Some(out) => Path::new(out)
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|parent| parent.to_path_buf())
            .unwrap_or_else(|| target.out_dir.clone()),
        None => target.out_dir.clone(),
    };
    let emit_path = |extension: &str| emit_dir.join(format!("{}.{extension}", target.name));
    // LLVM 路线：生成 .ll，再用 clang 链接运行时
    if let Some(llvm_path) = emit_llvm
        .clone()
        .or_else(|| emit_llvm_requested.then(|| emit_path("ll").to_string_lossy().to_string()))
    {
        // LLVM 路线**只有 MIR 一条**：`lower` → `ir_to_llvm`。
        //
        // 旧的 AST 直译（`llvm.rs` 的 `compile`）连同它的 `HENOSIS_LLVM_DIRECT` 逃生开关
        // 已于 2026-11-28（L1 第四步）随 `src/llvm.rs` 整体删除，两条腿并存期结束。
        // 切换依据留档：判据是「与解释器对拍」（`native_parity`，当年 33 项、现 38 项），
        // 不是「样例能跑」——只凭 `examples/runnable` 33/33 切，`native_parity` 掉到
        // 14/33（`9f69795`）。那 19 项红已由七批修复清零，见 `docs/long-term-plan.md` L1。
        let mir = match henosis::lower::lower_source(&src) {
            Ok(mir) => mir,
            Err(e) => {
                eprintln!("下降到 MIR 失败: {e}");
                return ExitCode::from(1);
            }
        };
        let ir = match if lib {
            henosis::ir_to_llvm::compile_library(&mir)
        } else {
            henosis::ir_to_llvm::compile(&mir)
        } {
            Ok(ir) => ir,
            Err(e) => {
                eprintln!("LLVM 代码生成失败（MIR 路径）: {e}");
                return ExitCode::from(1);
            }
        };
        if let Err(e) = fs::write(&llvm_path, &ir) {
            eprintln!("写入 IR 失败 {llvm_path}: {e}");
            return ExitCode::from(2);
        }
        let compiler = std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
            if cfg!(windows) {
                "clang".to_string()
            } else {
                "cc".to_string()
            }
        });
        // 用到原生模块时把内嵌的 henosis-rt 解到临时目录，链接后随 NativeLib 的 Drop 清理。
        // 两个判据都来自 `henosis::rt`（唯一一份，测试里自建的 clang 命令也调它们）。
        let uses_native_module = henosis::rt::needs_native_module(&ir);
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c");
        let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../include");
        if lib {
            // --lib（ADR 0043 D6 / D4）：LLVM 的 IR 目标 + 运行时目标（以及用到原生
            // 适配层时的 cbackend_native.c 目标）与 --link 的宿主目标一起归档。
            // 运行时目标以 -DHENOSIS_FFI 编译：hn_ctx_* / hn_abi_version 必须随库交付，
            // 否则宿主只链这个静态库会缺符号（与 C 后端的 .lib 内含运行时等价）。
            let staging = match library_staging_dir() {
                Ok(dir) => dir,
                Err(message) => {
                    eprintln!("{message}");
                    return ExitCode::from(2);
                }
            };
            let result: Result<String, String> = (|| {
                let ir_object = staging.join("generated.o");
                let compile_ir = std::process::Command::new(&compiler)
                    .arg(format!("-O{opt_level}"))
                    .arg("-c")
                    .arg(&llvm_path)
                    .arg("-o")
                    .arg(&ir_object)
                    .output()
                    .map_err(|e| format!("无法调用 clang: {e}"))?;
                if !compile_ir.status.success() {
                    return Err(format!(
                        "clang 编译 IR 失败:\n{}",
                        String::from_utf8_lossy(&compile_ir.stderr)
                    ));
                }
                let runtime_object = staging.join("runtime.o");
                compile_c_object(
                    &compiler,
                    &opt_level,
                    &runtime.to_string_lossy(),
                    &runtime_object,
                    &include,
                    true,
                )?;
                let mut objects = vec![ir_object, runtime_object];
                if uses_native_module {
                    let native_source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_native.c");
                    let native_object = staging.join("native.o");
                    compile_c_object(
                        &compiler,
                        &opt_level,
                        &native_source.to_string_lossy(),
                        &native_object,
                        &include,
                        true,
                    )?;
                    objects.push(native_object);
                }
                let archive = match out_path.clone() {
                    Some(path) => path,
                    None => default_library_path(&llvm_path),
                };
                let archiver = library_archiver();
                archive_library(
                    &staging,
                    &compiler,
                    &opt_level,
                    &archiver,
                    &archive,
                    &objects,
                    &links,
                )?;
                Ok(format!("已生成 {archive}（静态库；LLVM IR {llvm_path}）"))
            })();
            let _ = fs::remove_dir_all(&staging);
            return match result {
                Ok(message) => {
                    println!("{message}");
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("{message}");
                    ExitCode::from(1)
                }
            };
        }
        let exe_path = out_path
            .clone()
            .unwrap_or_else(|| target.exe_path().to_string_lossy().to_string());
        let needs_native_rt = henosis::rt::needs_native_lib(&ir) || uses_native_module;
        let native = match native_rt_for(&compiler, needs_native_rt) {
            Ok(value) => value,
            Err(message) => {
                eprintln!("{message}");
                return ExitCode::from(1);
            }
        };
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
            .arg(&object_path);
        // 链接期 C ABI（ADR 0043 D2）：宿主与运行时段都要能找到公共头
        // include/henosis/ffi.h；运行时必须以 -DHENOSIS_FFI 编译，否则
        // cbackend_runtime.c 末尾的 hn_ctx / hi_ffi_* 块会被预处理掉。
        if ffi_required {
            link.arg("-I").arg(&include);
            link.arg("-DHENOSIS_FFI");
        }
        link.arg(&runtime);
        // Regex / JSON 的适配层单独成文件：只在产物用到时才参与链接，
        // 否则所有 LLVM 产物都会被它拖去链接 henosis-rt。
        if uses_native_module {
            link.arg(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_native.c"),
            );
        }
        // --link（ADR 0043 D6）：.c 由同一个编译器编，.o/.obj/.a/.lib 直接交给链接器。
        // 路径原样追加（CLI 相对当前目录）；不把它解释成编译器选项。
        for link_file in &links {
            link.arg(link_file);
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

    // C 路线同样只剩一条：`lower` → `ir_to_c`。旧的 AST 直译（`cbackend.rs` 的 `compile`）
    // 连同 `HENOSIS_C_DIRECT` 开关已于 2026-11-28（L1 第四步）随 `src/cbackend.rs`
    // 整体删除；理由与 LLVM 路线一致（判据是与解释器对拍，见上方注释与
    // `docs/long-term-plan.md` L1 的切换记录）。
    let mir = match henosis::lower::lower_source(&src) {
        Ok(mir) => mir,
        Err(e) => {
            eprintln!("下降到 MIR 失败: {e}");
            return ExitCode::from(1);
        }
    };
    let c_code = match if lib {
        henosis::ir_to_c::compile_library(&mir)
    } else {
        henosis::ir_to_c::compile(&mir)
    } {
        Ok(code) => code,
        Err(e) => {
            eprintln!("编译失败（MIR 路径）: {e}");
            return ExitCode::from(1);
        }
    };

    // ---- WASM 目标（L4 第一期）----
    //
    // 与原生 C 目标共用「lower → ir_to_c」这条腿，差别只有三处：
    // 1. 生成物头部的运行时前缀换成 src/wasm_runtime.c（原生那份 include 了 12 个
    //    freestanding 下不存在的头，见 docs/l4-wasm-plan.md 第四节）；
    // 2. clang 参数换成 wasm32-unknown-unknown + freestanding；
    // 3. 产物是 .wasm 加配套的 .mjs 加载器（Node）与 index.html（浏览器）。
    if target_kind == TargetKind::Wasm {
        return build_wasm(
            &c_code,
            &opt_level,
            out_path.as_deref(),
            emit_c.as_deref(),
            target.emit_path("wasm"),
        );
    }

    // --out= 的父目录可能还不存在（产物一律落 --out，不让链接器去猜）。
    let exe_path = out_path
        .clone()
        .unwrap_or_else(|| target.exe_path().to_string_lossy().to_string());
    if let Some(parent) = Path::new(&exe_path).parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        eprintln!("无法创建输出目录 {}: {error}", parent.display());
        return ExitCode::from(2);
    }
    let c_path = emit_c
        .clone()
        .or_else(|| emit_c_requested.then(|| emit_path("c").to_string_lossy().to_string()))
        .unwrap_or_else(|| emit_path("c").to_string_lossy().to_string());
    if let Err(e) = fs::write(&c_path, &c_code) {
        eprintln!("写入 C 源码失败 {c_path}: {e}");
        return ExitCode::from(2);
    }

    let compiler = std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
        if cfg!(windows) {
            "clang".to_string()
        } else {
            "cc".to_string()
        }
    });
    // --lib（ADR 0043 D6）：编成目标文件再归档，不产出 exe。
    if lib {
        // 顶层初始化（ADR 0043 D4）由生成的 hi_ffi_module_init() 在首次进入任一导出
        // 函数时幂等执行（生成器在 --lib 下把 $script 编成 init body，不再只是警告）。
        return build_library(
            &compiler,
            &c_path,
            &opt_level,
            out_path.as_deref(),
            ffi_required,
            &links,
        );
    }
    let native = match native_rt_for(&compiler, henosis::rt::needs_native_lib(&c_code)) {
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
        // Linux/glibc 的 floor/ceil/round/sqrt 在 libm，不在 libc；
        // 不加会在链接期报 undefined reference，而不是生成期。
        if cfg!(not(windows)) {
            command.arg("-lm");
        }
    }
    // 边界产物要能找到入库手写的公共头 include/henosis/ffi.h（ADR 0043 D2）。
    if ffi_required {
        let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../include");
        if cfg!(windows) && compiler == "cl" {
            command.arg(format!("/I{}", include.display()));
        } else {
            command.arg("-I").arg(&include);
        }
    }
    // --link：路径原样进 C 链接命令（.c 由同一个编译器编，.o/.obj/.a/.lib 直接交给链接器）。
    for link in &links {
        command.arg(link);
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

/// \`--lib\`（ADR 0043 D6）：把生成的 C 编成目标文件，再与 --link 的宿主目标一起归档成静态库。
///
/// 产物名随平台工具链：Windows 用 \`<名字>.lib\`（llvm-ar 格式，clang/cl 都认），
/// 其余用 \`lib<名字>.a\`。归档工具可用 \`HENOSIS_AR\` 覆盖（默认 \`llvm-ar\` / \`ar\`）。
///
/// `--link` 的宿主目标也进同一个归档（ADR 0043 D6 的 --lib 与 --link 可同用）：
/// .c 用同一个编译器先编成对象；.o / .obj 直接作为成员；.a / .lib 展开成员后并入。
fn build_library(
    compiler: &str,
    c_path: &str,
    opt_level: &str,
    out_path: Option<&str>,
    ffi: bool,
    links: &[String],
) -> ExitCode {
    let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../include");
    let archive = match out_path {
        Some(value) => value.to_string(),
        None => default_library_path(c_path),
    };
    let staging = match library_staging_dir() {
        Ok(dir) => dir,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let result: Result<(), String> = (|| {
        let object_path = staging.join("generated.o");
        let mut compile = std::process::Command::new(compiler);
        if cfg!(windows) && compiler == "cl" {
            compile.args([
                "/nologo",
                "/c",
                c_path,
                &format!("/Fo:{}", object_path.display()),
            ]);
        } else {
            compile.args([format!("-O{opt_level}").as_str(), "-c", c_path, "-o"]);
            compile.arg(&object_path);
        }
        if ffi {
            if cfg!(windows) && compiler == "cl" {
                compile.arg(format!("/I{}", include.display()));
            } else {
                compile.arg("-I").arg(&include);
            }
        }
        let output = compile
            .output()
            .map_err(|e| format!("无法调用 C 编译器 {compiler}: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "C 编译失败（--lib）:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        let archiver = library_archiver();
        archive_library(
            &staging,
            compiler,
            opt_level,
            &archiver,
            &archive,
            &[object_path],
            links,
        )
    })();
    // 暂存目录（对象 / 展开的归档成员）在成功或失败后都不留在工作区。
    let _ = fs::remove_dir_all(&staging);
    match result {
        Ok(()) => {
            println!("已生成 {archive}（静态库；C 源码 {c_path}）");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(1)
        }
    }
}

/// `HENOSIS_AR` 覆盖归档工具；默认与平台工具链一致（Windows 上 llvm-ar 可读 COFF .lib）。
fn library_archiver() -> String {
    std::env::var("HENOSIS_AR").unwrap_or_else(|_| {
        if cfg!(windows) {
            "llvm-ar".to_string()
        } else {
            "ar".to_string()
        }
    })
}

/// 静态库构建的暂存目录：对象文件 / 编译出来的宿主 .c 对象 / 展开的归档成员都放这里，
/// 构建结束（成功或失败）整目录删除。放在系统 temp，不往工作区落中间产物。
fn library_staging_dir() -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "henosis-lib-{}-{}-{}",
        std::process::id(),
        serial,
        nanos
    ));
    fs::create_dir_all(&dir)
        .map_err(|e| format!("无法创建静态库暂存目录 {}: {e}", dir.display()))?;
    Ok(dir)
}

/// `--lib` 的默认产物路径：沿用锚点路径（C 源码 `<名字>.c` / LLVM IR `<名字>.ll`）的
/// stem，与旧 `--lib` 口径一致。Windows 用 `<名字>.lib`，其余用 `lib<名字>.a`。
fn default_library_path(anchor: &str) -> String {
    let stem = Path::new(anchor)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "henosis".to_string());
    let dir = Path::new(anchor)
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    if cfg!(windows) {
        dir.join(format!("{stem}.lib")).to_string_lossy().to_string()
    } else {
        dir.join(format!("lib{stem}.a")).to_string_lossy().to_string()
    }
}

/// 用同一个 C 编译器把单个 .c 编成目标文件（LLVM 路径的运行时 / 原生适配层也走这里）。
/// `define_ffi` 只给运行时段加 `-DHENOSIS_FFI`；`--link` 的宿主 .c 不加（与 C 后端一致：
/// 生成物自己在顶部 `#define HENOSIS_FFI 1`，宿主文件不继承这个宏）。
fn compile_c_object(
    compiler: &str,
    opt_level: &str,
    source: &str,
    object: &Path,
    include: &Path,
    define_ffi: bool,
) -> Result<(), String> {
    let mut command = std::process::Command::new(compiler);
    if cfg!(windows) && compiler == "cl" {
        command.args([
            "/nologo",
            "/c",
            source,
            &format!("/Fo:{}", object.display()),
        ]);
        command.arg(format!("/I{}", include.display()));
        if define_ffi {
            command.arg("/DHENOSIS_FFI");
        }
    } else {
        command
            .arg(format!("-O{opt_level}"))
            .arg("-c")
            .arg(source)
            .arg("-o")
            .arg(object)
            .arg("-I")
            .arg(include);
        if define_ffi {
            command.arg("-DHENOSIS_FFI");
        }
    }
    let output = command
        .output()
        .map_err(|e| format!("无法调用 C 编译器 {compiler}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "C 编译失败（{source}）:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

/// 把「生成物目标（objects）」与 `--link` 的宿主目标归档成一个最终静态库（ADR 0043 D6）。
///
/// - `.c` 用同一编译器编译成对象后入档；
/// - `.o` / `.obj` 复制到暂存目录后入档（避免成员名与生成物或其他输入撞名）；
/// - `.a` / `.lib` 用归档工具展开成员，再逐个以唯一成员名并入（嵌套归档不会被链接器展开，
///   所以必须把成员摊平，而不是把内层 .a 当作一个成员塞进去）。
///
/// 归档工具可用 `HENOSIS_AR` 覆盖（默认 `llvm-ar` / `ar`）。
fn archive_library(
    staging: &Path,
    compiler: &str,
    opt_level: &str,
    archiver: &str,
    archive: &str,
    objects: &[PathBuf],
    links: &[String],
) -> Result<(), String> {
    let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../include");
    let mut members: Vec<PathBuf> = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        let target = staging.join(format!("henosis-obj-{index}.o"));
        fs::copy(object, &target).map_err(|e| {
            format!("无法把目标文件 {} 放入暂存目录: {e}", object.display())
        })?;
        members.push(target);
    }
    for (index, link) in links.iter().enumerate() {
        let extension = Path::new(link)
            .extension()
            .map(|extension| extension.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match extension.as_str() {
            "c" => {
                let object = staging.join(format!("henosis-host-{index}.o"));
                compile_c_object(compiler, opt_level, link, &object, &include, false)?;
                members.push(object);
            }
            "o" | "obj" => {
                let target = staging.join(format!("henosis-host-{index}.o"));
                fs::copy(link, &target).map_err(|e| format!("无法读取 --link={link}: {e}"))?;
                members.push(target);
            }
            "a" | "lib" => {
                // 先展开到自己的子目录：归档里的成员同名很常见，不能直接覆盖彼此的副本。
                let extract_dir = staging.join(format!("henosis-host-{index}"));
                fs::create_dir_all(&extract_dir).map_err(|e| {
                    format!("无法创建归档展开目录 {}: {e}", extract_dir.display())
                })?;
                let source = fs::canonicalize(link)
                    .map_err(|e| format!("无法读取 --link={link}: {e}"))?;
                let output = std::process::Command::new(archiver)
                    .arg("x")
                    .arg(&source)
                    .current_dir(&extract_dir)
                    .output()
                    .map_err(|e| {
                        format!("无法调用归档工具 {archiver}（可设 HENOSIS_AR）: {e}")
                    })?;
                if !output.status.success() {
                    return Err(format!(
                        "无法展开 --link={link} 的归档成员（{archiver} x）:\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    ));
                }
                let mut extracted: Vec<PathBuf> = fs::read_dir(&extract_dir)
                    .map_err(|e| {
                        format!("无法读取归档展开目录 {}: {e}", extract_dir.display())
                    })?
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.path())
                    .filter(|path| path.is_file())
                    .collect();
                extracted.sort();
                for (member_index, path) in extracted.into_iter().enumerate() {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| "member".to_string());
                    let target = staging.join(format!(
                        "henosis-host-{index}-{member_index}-{name}"
                    ));
                    fs::rename(&path, &target).map_err(|e| {
                        format!("无法暂存 --link={link} 的归档成员 {name}: {e}")
                    })?;
                    members.push(target);
                }
            }
            _ => {
                return Err(format!(
                    "--link={link}：静态库只接受 .c / .o / .obj / .a / .lib"
                ))
            }
        }
    }
    if let Some(parent) = Path::new(archive).parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建输出目录 {}: {e}", parent.display()))?;
    }
    // 覆盖旧产物：ar rcs 不会移除上一次构建多出来的成员，先删再建保证结果只含本次输入。
    if Path::new(archive).exists() {
        fs::remove_file(archive)
            .map_err(|e| format!("无法覆盖旧静态库 {archive}: {e}"))?;
    }
    let mut command = std::process::Command::new(archiver);
    command.arg("rcs").arg(archive);
    for member in &members {
        command.arg(member);
    }
    let output = command
        .output()
        .map_err(|e| format!("无法调用归档工具 {archiver}（可设 HENOSIS_AR）: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "归档失败（{archiver}）:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}


/// WASM 目标第一期的运行时（freestanding 最小集，独立于 cbackend_runtime.c）。
const WASM_RUNTIME: &str = include_str!("wasm_runtime.c");

/// 配套加载器模板。`__WASM_FILE__` 换成产物文件名。
///
/// 为什么要生成它：WASM 产物的 import 表（env.print_str / print_nl / print_err）
/// 是运行时与宿主之间的 ABI，让用户自己手写等于把 ABI 的细节漏到用户代码里，
/// 而且「从线性内存读 NUL 结尾串」这一步极易写错（少减一、忘了 memory 要先 export）。
/// 生成一份 .mjs 让 `node x.mjs` 直接跑，ABI 只有一处事实源。
const WASM_LOADER: &str = r#"// 由 `henosis build --target=wasm` 生成：加载同目录下的 __WASM_FILE__ 并挂上 env 的 import。
// ABI 见 crates/henosis/src/wasm_runtime.c 的文件头注释。
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const wasmPath = process.argv[2] ?? resolve(here, "__WASM_FILE__");
const decoder = new TextDecoder();
let instance;

// 每次现取 buffer：memory.grow 之后旧的 TypedArray 会 detach。
const read_str = (ptr) => {
  const bytes = new Uint8Array(instance.exports.memory.buffer);
  let end = ptr;
  while (bytes[end] !== 0) end++;
  return decoder.decode(bytes.subarray(ptr, end));
};
const emit = (fd, text) => (fd === 2 ? process.stderr : process.stdout).write(text);

const imports = {
  env: {
    print_str: (ptr) => emit(1, read_str(ptr)),
    print_nl: () => emit(1, "\n"),
    print_err: (ptr) => emit(2, read_str(ptr)),
  },
};

const exports = (await WebAssembly.instantiate(readFileSync(wasmPath), imports)).instance.exports;
instance = { exports };
if (typeof exports.main !== "function") {
  process.stderr.write("wasm 产物没有导出 main（构建参数缺 -Wl,--export=main？）\n");
  process.exit(1);
}
const code = exports.main();
// 与原生一致：main 的返回值就是进程退出码。
if (typeof code === "number" && code !== 0) process.exitCode = code;
"#;

/// 浏览器演示页模板。占位符 __WASM_JS_FILE__ 换成 JS 字符串字面量形式的产物文件名。
///
/// 为什么另生成一个 index.html（而不是把 .mjs 改成 Node / 浏览器同构）：
/// 1. 浏览器 demo 本来就该是一页 HTML——用户起个静态服务、打开它，看到的就是输出；
/// 2. .mjs 用 node:fs 读文件，同构要写两套加载分支，**两套分支只有一套会被测**，
///    又回到「测的不是用户实际用的那条路」；
/// 3. 页面把 ABI 与三处易错点（file:// 下的 CORS、Content-Type: application/wasm、
///    必须 export memory）都写在明面上，加载失败时页面自己说得清原因。
///
/// DOM 契约（wasm_target.rs 的浏览器用例据此断言，改模板别改这些标记）：
/// - body[data-henosis-status]：pending → ok / error；
/// - #out 里是 stdout（与 Node 加载器、与解释器的 .out 逐字节同源）；
/// - #err 里是 stderr / 加载失败原因；#code 里是退出码。
const WASM_BROWSER_HTML: &str = r####"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Henosis WASM 演示</title>
<style>
  body { margin: 2rem; font-family: ui-monospace, Consolas, "Cascadia Mono", monospace; line-height: 1.6; }
  h1 { font-size: 1rem; font-weight: 600; color: #555; }
  pre { white-space: pre-wrap; margin: 0; }
  #err { color: #b3261e; }
  .muted { color: #666; font-size: .875rem; }
</style>
</head>
<body data-henosis-status="pending">
<h1>Henosis WASM 演示 · <span id="file"></span></h1>
<pre id="out"></pre>
<pre id="err"></pre>
<pre id="code" class="muted"></pre>
<script type="module">
// 由 henosis build --target=wasm 生成：加载同目录下的产物并在浏览器里执行 main。
// ABI 见 crates/henosis/src/wasm_runtime.c 的文件头注释；与同目录的 .mjs 用的是同一套 import。
const file = __WASM_JS_FILE__;
const outEl = document.getElementById("out");
const errEl = document.getElementById("err");
const codeEl = document.getElementById("code");
document.getElementById("file").textContent = file;
const status = (value) => { document.body.dataset.henosisStatus = value; };
const append = (el, text) => { el.textContent += text; };

// 第一次访问 import 时取到的实例：read_str 需要它的 memory。
let instance;
const decoder = new TextDecoder();
// 从线性内存读 NUL 结尾的 UTF-8 串。每次现取 buffer：memory.grow 之后旧的 TypedArray 会 detach。
const read_str = (ptr) => {
  const bytes = new Uint8Array(instance.exports.memory.buffer);
  let end = ptr;
  while (bytes[end] !== 0) end++;
  return decoder.decode(bytes.subarray(ptr, end));
};

const imports = { env: {
  print_str: (ptr) => append(outEl, read_str(ptr)),
  print_nl: () => append(outEl, "\n"),
  print_err: (ptr) => append(errEl, read_str(ptr)),
} };

const fail = (error) => {
  append(errEl, (errEl.textContent ? "\n" : "") + String((error && error.stack) || error));
  status("error");
};

try {
  // file:// 下 fetch 会被 CORS 挡住——这是浏览器路径第一个坑，直接在页面上说清楚。
  if (location.protocol === "file:") {
    throw new Error("请通过 HTTP 打开本页：file:// 下 fetch 会被 CORS 挡住。"
      + "在产物目录起静态服务后访问 http://127.0.0.1:<port>/ 即可"
      + "（例如 npx serve . 或 python -m http.server）。");
  }
  const response = await fetch(file);
  if (!response.ok) {
    throw new Error("读取 " + file + " 失败：HTTP " + response.status + " " + response.statusText);
  }
  // 第二个坑：instantiateStreaming 要求 Content-Type: application/wasm；静态服务没设对就会在这里报错。
  instance = (await WebAssembly.instantiateStreaming(response, imports)).instance;
  // 第三个坑：读线性内存要先 --export-memory，否则 exports.memory 是 undefined。
  if (!instance.exports.memory) {
    throw new Error("产物没有导出 memory（构建参数缺 -Wl,--export-memory？）");
  }
  if (typeof instance.exports.main !== "function") {
    throw new Error("产物没有导出 main（构建参数缺 -Wl,--export=main？）");
  }
  const code = instance.exports.main();
  codeEl.textContent = "exit " + (typeof code === "number" ? code : 0);
  status("ok");
} catch (error) {
  fail(error);
}
</script>
</body>
</html>
"####;

/// 把任意文件名变成安全的 JS 字符串字面量（HTML 模板里以 const file = ... 嵌入）。
fn js_string_literal(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// WASM 目标第一期的运行时只覆盖 print / 算术 / 字符串。
///
/// fs / process / 时间 / Regex / Json 在 freestanding 下**没有实现**，必须在这里
/// 明确报错——否则用户拿到的是一个链接失败（信息晦涩）或者更糟：静默生成跑不动的产物。
/// 判据只看**用户代码段**（运行时前缀已被剥离），所以不会误报那些本该存在的定义。
fn wasm_unsupported(user_code: &str) -> Option<String> {
    // 每组：(用户看到的说法, 生成的 C 里出现的符号特征)
    //
    // 前四组是能力**根本不存在**（freestanding 下没有文件系统、没有时钟）；
    // 后三组是**第一期还没实现**（第二期照这份运行时继续长）。两组都要明确报错：
    // 只让 clang 喷一堆 "use of undeclared identifier 'hi_ilist'" 属于「报了但没报清楚」。
    // 闭包用 `hi_closure` / `hi_lam_` 判，**不用** arena 的分配入口（`hi_run_`）：
    // 那是生成代码的符号，用户字符串字面量里也可能出现；而 wasm_runtime.c 已给
    // `hi_run_arena_release` 留了空实现，纯标量程序不会因为文本误命中而链接失败。
    const GROUPS: [(&str, &[&str]); 7] = [
        (
            "文件系统 / 进程 / 环境变量（Fs / Process）",
            &[
                "hi_fs_",
                "hi_env_get",
                "hi_platform",
                "hi_to_wide",
                "hi_from_wide",
                "hi_path_is_absolute",
                "hi_os_error_",
                "hi_mkdir_all_win",
            ],
        ),
        (
            "时间（Time / DateTime / Duration）",
            &["hi_time_", "hi_datetime", "hi_duration", "rt_time_"],
        ),
        ("正则（Regex）", &["hi_regex_", "rt_regex_"]),
        ("Json", &["hi_json", "rt_json_"]),
        (
            "列表 / Map / 记录 / Option / Result / 闭包（第二期）",
            &[
                "hi_ilist",
                "hi_slist",
                "hi_vlist",
                "hi_rlist",
                "hi_closure",
                "hi_lam_",
                "hi_list_",
                "hi_map_",
                "hi_val_",
                "hi_vals",
                "hi_record_",
                "hi_cell_",
                "hi_result",
                "hi_str_result",
                "hi_slist_result",
                "hi_opt_str",
                "hi_opt_int",
                "hi_print_opt",
                "hi_print_result",
                "hi_print_entry",
                "hi_print_map",
                "hi_print_val",
                "hi_print_slist",
                "hi_print_ilist",
                "hi_print_vlist",
                "hi_print_str_result",
                "hi_print_slist_result",
                "hi_print_fresult",
            ],
        ),
        (
            "字符串工具 / 数学库 / 解析（第二期）",
            &["hi_fmt_", "hi_str_", "hi_text_", "hi_math_", "hi_parse_", "hi_cmp_"],
        ),
        ("日志（Log）", &["hi_log_"]),
    ];
    for (feature, markers) in GROUPS {
        if let Some(marker) = markers.iter().find(|marker| user_code.contains(*marker)) {
            return Some(format!(
                "--target=wasm 不支持{feature}：生成的程序用到 {marker} 对应的运行时。\n\
                 WASM 第一期只有 print / 算术 / 字符串（见 docs/l4-wasm-plan.md）；\
                 需要这类能力时去掉 --target=wasm 编原生目标。"
            ));
        }
    }
    None
}

/// 把 wasm-ld 的 `undefined symbol: X` 翻成「WASM 第一期没这个运行时」。
fn wasm_missing_symbols(stderr: &str) -> Vec<String> {
    let mut missing: Vec<String> = Vec::new();
    for line in stderr.lines() {
        let Some(index) = line.find("undefined symbol: ") else {
            continue;
        };
        let name: String = line[index + "undefined symbol: ".len()..]
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string();
        if !name.is_empty() && !missing.contains(&name) {
            missing.push(name);
        }
    }
    missing
}

/// WASM 产物：换运行时前缀 → 拒绝不支持的特性 → clang wasm32 → 写 .wasm、.mjs 与 index.html。
fn build_wasm(
    c_code: &str,
    opt_level: &str,
    out_path: Option<&str>,
    emit_c: Option<&str>,
    fallback_out: PathBuf,
) -> ExitCode {
    let wasm_path = match out_path {
        Some(path) => PathBuf::from(path),
        None => fallback_out,
    };
    let Some(user_code) = c_code.strip_prefix(henosis::runtime::runtime_prelude()) else {
        eprintln!(
            "内部错误：生成的 C 没有以运行时前缀开头，无法替换成 WASM 运行时（ir_to_c::finish 改成过？）"
        );
        return ExitCode::from(1);
    };
    // ---- Bytes 闸门（ADR 0044 + docs/l4-wasm-plan.md 第九节）----
    //
    // Bytes 的运行时入口只在原生那份前缀里（`cbackend_runtime.c`），`wasm_runtime.c` 没有。
    // 不拦的话产物会一路走到 clang，报出来的是「call to undeclared function
    // 'hi_print_bytes'」这种半坏路径；这里给稳定码，且**排在 `wasm_unsupported` 之前**，
    // 免得被那张通用特性表用别的说法盖过去。
    //
    // 判据与 `wasm_unsupported` 同一套手法（按生成的 C 里的符号特征认特性）：MIR 层面认不全
    // ——`print(b"hi")` 的字节串字面量根本不落槽，`ir_to_c::reject_bytes_for_llvm` 只看声明
    // 事实就会漏掉它；而只要程序用上 Bytes，**剥离运行时前缀之后**的用户代码段就必然出现
    // `hi_bytes`（类型名 / `hi_bytes_from_static` / `hi_print_bytes`）。
    if user_code.contains("hi_bytes") {
        eprintln!(
            "E-BYTES-TARGET：--target=wasm 第一期还没有 Bytes（Bytes 的运行时只在原生的 cbackend_runtime.c 里，wasm_runtime.c 没有对应入口）。用解释器运行，或去掉 --target=wasm 编原生目标"
        );
        return ExitCode::from(1);
    }
    if let Some(message) = wasm_unsupported(user_code) {
        eprintln!("{message}");
        return ExitCode::from(1);
    }
    if let Some(parent) = wasm_path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(error) = fs::create_dir_all(parent)
    {
        eprintln!("无法创建输出目录 {}: {error}", parent.display());
        return ExitCode::from(2);
    }
    // 中间产物：默认落在 .wasm 旁边（AGENTS.md §九：不落仓库根、不落源码旁）。
    let c_path = emit_c
        .map(PathBuf::from)
        .unwrap_or_else(|| wasm_path.with_extension("c"));
    let wasm_c = format!("{WASM_RUNTIME}\n{user_code}");
    if let Err(error) = fs::write(&c_path, &wasm_c) {
        eprintln!("写入 C 源码失败 {}: {error}", c_path.display());
        return ExitCode::from(2);
    }

    let compiler = std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
        if cfg!(windows) {
            "clang".to_string()
        } else {
            "cc".to_string()
        }
    });
    // 三个坑都在 docs/l4-wasm-plan.md §3.2 记过：
    // 不用 --export-all（会和函数名 main 撞）、不加 export_name("main")、必须 --export-memory。
    let mut command = std::process::Command::new(&compiler);
    command
        .arg("--target=wasm32-unknown-unknown")
        .arg(format!("-O{opt_level}"))
        .arg("-nostdlib")
        .arg("-Wl,--no-entry")
        .arg("-Wl,--export=main")
        .arg("-Wl,--export-memory")
        .arg("-o")
        .arg(&wasm_path)
        .arg(&c_path);
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => {
            eprintln!("无法调用 C 编译器 {compiler}: {error}");
            eprintln!("请设置 HENOSIS_CC 或安装带 wasm32 目标的 clang");
            return ExitCode::from(2);
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!("WASM 编译失败（{compiler} --target=wasm32-unknown-unknown）:\n{stderr}");
        let missing = wasm_missing_symbols(&stderr);
        if !missing.is_empty() {
            eprintln!("WASM 第一期运行时缺这些符号: {}", missing.join(", "));
            eprintln!(
                "  第一期只有 print / 算术 / 字符串；列表 / Map / Json / Regex / 时间 / 闭包属于第二期\
                 （见 docs/l4-wasm-plan.md §六）。"
            );
        }
        return ExitCode::from(1);
    }

    // 配套加载器：与 .wasm 同目录、同名词、.mjs 后缀。
    let loader_path = wasm_path.with_extension("mjs");
    let wasm_file = wasm_path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    if let Err(error) = fs::write(&loader_path, WASM_LOADER.replace("__WASM_FILE__", &wasm_file)) {
        eprintln!("写入加载器失败 {}: {error}", loader_path.display());
        return ExitCode::from(2);
    }

    // 浏览器演示页：同样与 .wasm 同目录。固定叫 index.html，是为了「起静态服务、打开目录根」
    // 就能看到——代价是同目录多次构建只有最后一份生效（每个 .wasm 的 .mjs 不受影响）。
    let page_path = wasm_path.with_file_name("index.html");
    let page = WASM_BROWSER_HTML.replace("__WASM_JS_FILE__", &js_string_literal(&wasm_file));
    if let Err(error) = fs::write(&page_path, page) {
        eprintln!("写入浏览器演示页失败 {}: {error}", page_path.display());
        return ExitCode::from(2);
    }
    println!(
        "已生成 {}（WASM 目标；C 源码 {}）",
        wasm_path.display(),
        c_path.display()
    );
    println!("Node 运行: node {}", loader_path.display());
    println!(
        "浏览器运行: 在 {} 起静态服务后打开 index.html（file:// 下 fetch 会被 CORS 挡住）",
        page_path
            .parent()
            .map(|parent| parent.display().to_string())
            .filter(|parent| !parent.is_empty())
            .unwrap_or_else(|| ".".to_string())
    );
    ExitCode::SUCCESS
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

const TEST_USAGE: &str = "用法: henosis test [--update] [<路径>...]\n\n  路径可以是文件或包目录；在包目录里省略参数时用 [project].entry，\n  不在包内省略参数时仍默认 examples/runnable。\n";
fn run_test(args: &[String]) -> ExitCode {
    let update = args.iter().any(|a| a == "--update");
    let mut paths_owned: Vec<String> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                eprint!("{TEST_USAGE}");
                return ExitCode::SUCCESS;
            }
            "--update" => {}
            other if other.starts_with("--") => {
                eprintln!("未知选项 {other}");
                eprint!("{TEST_USAGE}");
                return ExitCode::from(2);
            }
            other => paths_owned.push(other.to_string()),
        }
    }
    // 省略参数：在包内用 [project].entry（0032 D6-2），不在包内保持历史默认 examples/runnable。
    if paths_owned.is_empty() {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        match load_manifest(&cwd) {
            Err(message) => {
                eprintln!("{message}");
                return ExitCode::from(2);
            }
            Ok(Some(manifest)) => match manifest.entry_path() {
                Some(entry) => paths_owned.push(entry.to_string_lossy().to_string()),
                None => {
                    eprintln!("清单里没有 [project].entry：在包内省略路径时无从知道入口。");
                    return ExitCode::from(2);
                }
            },
            Ok(None) => paths_owned.push("examples/runnable".to_string()),
        }
    }
    let paths = &paths_owned;
    let mut files = Vec::new();
    for p in paths {
        let path = Path::new(p);
        // 目录：有清单时只收集源码根下的文件，避免把 target/ 里的产物噪声算进来。
        if path.is_dir() {
            let root = match load_manifest(path) {
                Err(message) => {
                    eprintln!("{message}");
                    return ExitCode::from(2);
                }
                Ok(Some(manifest)) => Some(manifest.source_root(path)),
                Ok(None) => None,
            };
            let scan = root.as_deref().unwrap_or(path);
            collect(scan, &mut files);
            continue;
        }
        collect(path, &mut files);
    }
    if files.is_empty() {
        eprintln!("{TEST_USAGE}");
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
        // 源码根取最近的清单（0032 D1）：包内点分 import 相对**包的源码根**，不是文件目录。
        let manifest = match load_manifest(file) {
            Ok(manifest) => manifest,
            Err(message) => {
                eprintln!("{message}");
                return ExitCode::from(2);
            }
        };
        let source_root = manifest.as_ref().map(|manifest| manifest.source_root(file));
        let packages = match &manifest {
            Some(manifest) => {
                let root = source_root
                    .as_deref()
                    .or_else(|| file.parent())
                    .unwrap_or(Path::new("."));
                let graph = match henosis::manifest::PackageGraph::load(manifest, root) {
                    Ok(graph) => graph,
                    Err(error) => {
                        eprintln!("{error}");
                        return ExitCode::from(2);
                    }
                };
                for warning in &graph.warnings {
                    eprintln!("{warning}");
                }
                Some(graph)
            }
            None => None,
        };
        let options = henosis::modules::GraphOptions {
            source_root: source_root.as_deref(),
            lib_root: None,
            packages: packages.as_ref(),
        };
        let units: Vec<(String, String)> = match henosis::modules::load_graph_with(file, &options)
        {
            Ok(units) => units
                .into_iter()
                .map(|(path, text)| (path.to_string_lossy().to_string(), text))
                .collect(),
            Err(error) => {
                // 兜底行为保留（单文件照样能测），但**绝不静默**：把原因打出来，
                // 否则用户看到的只是「未定义的函数」，会去查函数而不是查 import。
                eprintln!("{}: 模块加载失败，已退回单文件解释：{error}", name);
                vec![(file.to_string_lossy().to_string(), src.clone())]
            }
        };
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

const RUN_USAGE: &str = "用法: henosis run [<文件或包目录>] [选项]\n\n  省略路径时用当前目录链上最近 henosis.toml 的 [project].entry。\n  --jobs=<N>            分区循环的并行度，默认 1（ADR 0031 P2；1 与省略等价，\n                        输出与改造前逐字节一致）。N > 1 走解释器的有界线程池：\n                        每段一个线程、同时最多 N 个。并行只影响分区循环，\n                        且**段间输出顺序仍然按段号升序**——并行不改输出，\n                        只改算得快慢。\n";

/// 解释器线程的栈大小。与 cargo test 的测试线程默认值（8 MiB）一致：
/// 解释器是深度递归的树遍历器，Windows 主线程只有 1 MiB，放不下递归型程序。
const EVAL_STACK_SIZE: usize = 8 * 1024 * 1024;
/// 解释器支持的并行度上限（`--jobs` 的默认值也是 1）。
///
/// `run` 从 P2 第 4 步起接受 `--jobs>1`（有界线程池，见 `eval::run_with_jobs`）。
/// 这个常量如今**只管两件事**：`--jobs` 的默认值，以及 `build` 侧的上限——
/// C / LLVM 两个后端没有并行执行器，那边的 `--jobs>1` 仍是编译期错误
/// （0031:325 的三路分级 / P2 验收 6「不静默降级」）。
const MAX_SUPPORTED_JOBS: u32 = 1;

/// 解析 `--jobs=<N>` 的值（`run` / `build` 共用，保证两条命令对同一个值的判定一致）。
///
/// `Err(文案)` 表示**参数错误**（调用方用 exit 2）；`Ok(n)` 时 n 可能大于
/// `MAX_SUPPORTED_JOBS`——「值不合法」与「值合法但本版本做不到」是两件事：后者由调用方
/// 按各自后端给不同文案（解释器 → P2 未实现；C/LLVM → 并行只在解释器）。
fn parse_jobs_value(raw: &str) -> Result<u32, String> {
    if raw.is_empty() {
        return Err("--jobs= 需要一个正整数，例如 --jobs=1".to_string());
    }
    // 只认十进制非负整数：`2x` / `0x2` / `2.0` / `+2` / ` 2` 都不接受。负数单独报，「不是数字」更好懂。
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        let negative = raw
            .strip_prefix('-')
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
        return Err(if negative {
            format!("--jobs= 需要正整数（给了 {raw}）")
        } else {
            format!("--jobs= 需要正整数，不是数字（给了 {raw}）")
        });
    }
    match raw.parse::<u32>() {
        Ok(0) => Err("--jobs= 需要正整数（给了 0）：并行度至少是 1".to_string()),
        Ok(n) => Ok(n),
        // 纯数字但溢出 u32：按「值太大」处理，不替用户猜一个上限。
        Err(_) => Err(format!("--jobs= 的值太大，无法解析（给了 {raw}）")),
    }
}

fn run_program(args: &[String]) -> ExitCode {
    let mut path_arg: Option<&str> = None;
    // 省略 `--jobs` 与 `--jobs=1` 走**同一条**执行路径：这个变量只用于判断
    // 「是否要求了本版本做不到的并行度」，为 1 时后续行为与没有该参数时逐字节一致。
    let mut jobs: u32 = MAX_SUPPORTED_JOBS;
    let mut jobs_given = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                eprint!("{RUN_USAGE}");
                return ExitCode::SUCCESS;
            }
            other if other.starts_with("--jobs=") => {
                if jobs_given {
                    eprintln!("--jobs= 只能给一次");
                    return ExitCode::from(2);
                }
                match parse_jobs_value(&other["--jobs=".len()..]) {
                    Ok(n) => {
                        jobs = n;
                        jobs_given = true;
                    }
                    Err(message) => {
                        eprintln!("{message}");
                        eprint!("{RUN_USAGE}");
                        return ExitCode::from(2);
                    }
                }
            }
            "--jobs" => {
                eprintln!("--jobs 需要写成等号形式，例如 --jobs=1");
                eprint!("{RUN_USAGE}");
                return ExitCode::from(2);
            }
            other if other.starts_with("--") => {
                eprintln!("未知选项 {other}");
                eprint!("{RUN_USAGE}");
                return ExitCode::from(2);
            }
            other => {
                if let Some(previous) = path_arg {
                    eprintln!("只能指定一个路径（已经给了 {previous}）");
                    return ExitCode::from(2);
                }
                path_arg = Some(other);
            }
        }
    }
    // 并行度（0031 P2 第 4 步）：解释器有了有界线程池，`--jobs>1` **不再是错误**。
    //
    // `--jobs=1`（以及省略）与 P1 走**完全同一条**执行路径：`run_with_jobs(src, 1)`
    // 内部只有 `jobs == 1` 这一个字段不同，而那段代码只在 `jobs > 1` 时才分叉。
    // 所以 65/65 示例的输出与改造前逐字节一致——这是 P2 的硬约束。
    //
    // 并行**只影响分区循环**：非分区程序无论 `--jobs` 给多大都仍是单线程。
    // `build` 侧的 `--jobs>1` 仍然是编译期错误（C / LLVM 没有并行执行器），
    // 那条在 `run_build` 里，与这里无关。
    let jobs = jobs.max(1) as usize;
    // 文件 / 包目录 / 省略参数（0032 D6-2）：入口与源码根都来自包。
    let target = match resolve_target(path_arg) {
        Ok(target) => target,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let src = match fs::read_to_string(&target.entry) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("读取失败 {}: {e}", target.entry.display());
            return ExitCode::from(2);
        }
    };
    let units: Vec<(String, String)> = match
        henosis::modules::load_graph_with(&target.entry, &target.graph_options())
    {
        Ok(loaded) => loaded
            .into_iter()
            .map(|(p, s)| (p.to_string_lossy().to_string(), s))
            .collect(),
        Err(e) => {
            eprintln!("模块加载失败: {e}");
            return ExitCode::from(1);
        }
    };
    // 解释之前先跑一遍**完整**的静态检查：`run` 不是「绕过 check」的入口。
    //
    // 早前 `run` 只走 `eval::run`，那条路的入口只有分区循环 / 元组解构两条规则，
    // 于是「`henosis check` 报错的程序 `run` 照样跑出结果、`build` 却拒绝」——
    // 同一个程序两条命令两种结论。ADR 0039 的「非 void 必须标注返回类型」是最新一例：
    // `fn add3(a, b) => a + b` 在 run 下打出 3，build 因返回类型推不出来而拒绝。
    //
    // 跑**全部** check、而不是只补缺的那一条：只补一条等于把「run 不看静态错误」留到
    // 下一次规则落地。规则的唯一事实源是 `check::check`（`henosis check` / `lint` / LSP
    // 都指向它），以后新增规则不必再记得同步 `run`。
    //
    // 放在 `main` 而不是 `eval`：解释器不该关心命令行层的策略；`eval::run` 另有测试与
    // 其它直接调用它的地方，把静态检查塞进去会改掉那些调用方的语义。
    //
    // 输入与 `build` 同一个口径：多文件按依赖图拼成一份再检查（跨模块调用因此能解析
    // 到同一张符号表），单文件直接检查入口源码。
    let static_gate = if units.len() > 1 {
        let joined = units
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        reject_static_errors(&joined)
    } else {
        reject_static_errors(&src)
    };
    if let Some(code) = static_gate {
        return code;
    }
    // ADR 0043 D7：含 extern 的程序必须在运行**之前**明确失败。
    //
    // 这里与上面同一个输入口径（多文件先拼成一份），判据只有 `check::has_extern`；
    // 放在静态门之后是为了让 E-FFI-* / 其它静态错误先报出来——签名错了先说签名。
    let interpreter_src = if units.len() > 1 {
        units
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        src.clone()
    };
    if let Some(code) = reject_ffi_in_interpreter(&interpreter_src) {
        return code;
    }
    // 多文件走 run_modules（依赖在前、入口最后，末尾调 main）；单文件仍走 run——
    // 两条路的入口约定一致（0e034c4 修的 B1），单文件多做的那几项检查（拒绝静默跳过的语句）不应丢。
    //
    // **两条路都必须在 8 MiB 栈的线程上跑**：解释器是深度递归的树遍历器，
    // 而 Windows 主线程栈默认只有 1 MiB——递归型程序（bench 的 fib 就是）在主线程上
    // 一进去就报 "thread 'main' has overflowed its stack"。测试里能跑是因为 cargo test
    // 的测试线程栈本来就是 8 MiB；这里把命令行对解释器的栈对齐到同一口径。
    // 只修一条（比如只包 run）会让多文件程序照旧溢出，所以两条都在闭包里。
    let spawned = std::thread::Builder::new()
        .name("henosis-eval".to_string())
        .stack_size(EVAL_STACK_SIZE)
        .spawn(move || {
            if units.len() > 1 {
                henosis::eval::run_modules_with_jobs(&units, jobs)
            } else {
                henosis::eval::run_with_jobs(&src, jobs)
            }
        });
    let result = match spawned {
        Ok(handle) => match handle.join() {
            Ok(result) => result,
            // 解释器线程 panic：不吞掉，也不伪装成正常退出
            Err(_) => {
                eprintln!("解释器线程异常终止（可能仍在栈溢出，或解释器内部 panic）");
                return ExitCode::from(1);
            }
        },
        Err(e) => {
            eprintln!("无法创建解释器线程: {e}");
            return ExitCode::from(1);
        }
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

/// 语法门：解析诊断 + 解析兜底，`check` / `run` / `build` 三条命令**共用这一份**。
///
/// 为什么兜底也算语法没过：`stats` 里的四类兜底是「解析失败就退化为不透明区间、不报错」
/// 的产物（见 `docs/engineering-notes.md` 第二节）。它保证 corpus 不因新语法变红，代价是
/// `let x: Integer =` 这种**语法上不完整**的声明在树上长得完全正常——有名字、有
/// `Type Integer` 子节点，只是没有初值——于是 `check` / `run` / `build` 三个消费者
/// 全都静默 exit 0，而 `lint` / `lsp` 也只看得到一条 `unused-variable`（task-104）。
///
/// 判据只有一份：`parser::first_parse_gap`（`Stats` 记下的位置 + 树形不透明区间，取最靠前的
/// 一处）。`parse --fallbacks` 与它是同一个函数，所以「报错指到的行」和调试命令看到的一致。
///
/// 返回 true 表示语法没过、诊断已经打到 stderr。文案与 `eval` 同款
/// （`行号: 语法错误: …`）——三条命令对同一份源码必须逐字相同。
///
/// **`type_fallback` 故意不在判据里**：标注解析不出来时丢的是标注本身，声明结构仍然成立；
/// 它的触发面里既有「元组类型 / 元组解构标注」（本来就有 diag，另两条路已拒），也有
/// `parse_type_primary` 只认 `Ident`、不认反引号类型名这类**前后端口径未定**的边界。
/// 要一并拒绝，得先把反引号类型名的归属定下来，否则会误杀（task-104 的调研结论）。
fn reject_syntax_errors(src: &str, parsed: &henosis::parser::ParseResult) -> bool {
    let mut rejected = false;
    for diag in &parsed.diags {
        // `Diag.start` **已经是字节偏移**（`parser::diag` 里存的是 `token.start`）。
        //
        // 以前这里写成 `parsed.tokens.get(diag.start).map(|t| t.start)`——把
        // **字节偏移当成了 token 下标**。两个错法都在：偏移落进 `tokens` 范围时
        // 取到的是**另一个** token 的位置；落出范围时 `unwrap_or(0)` 直接给 0。
        // 结果是 `run` / `build` / `check` 里**所有语法错误都报成 `1: 语法错误:`**，
        // 而 `henosis parse` 报的位置是对的（它用 `diag.start` 直取）——两条命令
        // 对同一份源码给出不同行号，正是这个错的证据。
        let byte = diag.start.min(src.len());
        let line = src[..byte].matches('\n').count() + 1;
        // 行号 + 稳定错误码 + 文案：三条命令（check / run / build）与 `lint`、LSP
        // 报的是同一个 code（`parser::CODE_*`），不再各自拼一份。
        eprintln!("{line}: 语法错误 [{}]: {}", diag.code, diag.message);
        rejected = true;
    }
    // 有 diag 时不再报兜底：语法树已经碎了，再报一条「兜底位置」只是噪声。
    if !rejected {
        if let Some(gap) = henosis::parser::first_parse_gap(src, parsed) {
            eprintln!("{}: 语法错误 [{}]: {}：{}", gap.line, gap.code, gap.message, gap.text);
            rejected = true;
        }
    }
    rejected
}

/// 在一份源码上跑**完整**的 `check::check`：有静态错误就打到 stderr 并返回退出码 1。
///
/// `run` 靠它拿到与 `check` / `build` 同一套编译期规则（判据只有 `check` 模块一份，
/// 这里不挑规则、不另写一份）。为什么是「全部」见 `run_program` 调用处的注释。
///
/// 语法没过时**由这里直接拒绝**（`reject_syntax_errors`），不再放行给 `eval` / `lower`：
/// 放行意味着「结构还在、只缺一块」的兜底能一路走到执行/生成，而那正是静默的来源。
/// 报的是解析器自己的诊断文案，所以也不会被残缺 AST 喂出来的语义错误盖掉。
fn reject_static_errors(src: &str) -> Option<ExitCode> {
    let parsed = henosis::parser::parse(src);
    if reject_syntax_errors(src, &parsed) {
        return Some(ExitCode::from(1));
    }
    let table = henosis::symbols::collect(&parsed.root);
    let errors = henosis::check::check(&parsed.root, &table);
    if errors.is_empty() {
        return None;
    }
    for error in &errors {
        print_check_error(src, &parsed, error);
    }
    Some(ExitCode::from(1))
}

/// 一条静态错误的一行输出：`行号: 文案`。
///
/// `henosis check` 与 `henosis run` 共用这一份：同一条错误不该因为换了条命令就换格式。
/// 文案本身来自 `check` 模块——与 `build` 经 `lower` 报的是同一句话。
fn print_check_error(
    src: &str,
    parsed: &henosis::parser::ParseResult,
    error: &henosis::check::CheckError,
) {
    let byte = parsed
        .tokens
        .get(error.start)
        .map(|token| token.start)
        .unwrap_or(0)
        .min(src.len());
    let line = src[..byte].matches('\n').count() + 1;
    // 行号 + `E-` 错误码 + 文案。LLM / 脚本可以按码分诊，不必解析中文句子。
    eprintln!("{line}: [{}] {}", error.code.as_str(), error.message);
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
    // 语法是 check 的第一道判据：语法树不完整时，后面的语义检查没有意义。
    // 早前 `check` 完全没读 `parsed.diags`，连 `for`（缺少绑定模式）都能 exit 0——
    // 与 `run` / `build` / `lint` / LSP 同一个程序两种结论（task-104）。
    if reject_syntax_errors(&src, &result) {
        return ExitCode::from(1);
    }
    let table = henosis::symbols::collect(&result.root);
    let errors = henosis::check::check(&result.root, &table);
    // 与 `run` 共用同一份输出格式（见 `print_check_error`）。
    for error in &errors {
        print_check_error(&src, &result, error);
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
        report_fallbacks(&src, &result);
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

/// `parse --fallbacks`：把每一类兜底的**第一处**位置打出来。
///
/// 判据与语法门同源（`parser::parse_gaps`）：树形兜底（空 ExprStmt / 空 Decl）看不见
/// `let x: Integer =` 这类「结构还在、只缺初值」的情况，而 `Stats` 知道——两边在
/// `parse_gaps` 里合并。早前这里是「遍历树找空 ExprStmt」，于是 `decl_fallback` 与
/// `for_opaque` 在调试命令里也**永远不出现**，无从查起。
fn report_fallbacks(src: &str, parsed: &henosis::parser::ParseResult) {
    for gap in henosis::parser::parse_gaps(src, parsed) {
        eprintln!("fallback line {}: {}", gap.line, gap.text);
    }
}

fn epilogue_warn(message: &str) {
    eprintln!("{message}");
}

/// `extend <类型>` 指向本程序没有声明的类型时给出警告。
///
/// 这类 extend 在下降后挂不到任何类型布局上（方法整批丢弃），而方法体里的
/// 裸字段名 / `this.<字段>` 只能按**目标类型的字段**解析——于是它们要么报一个
/// 指向方法体的错（`examples/basic/11-composition` 的「未定义的变量 this」就是），
/// 要么被静默丢掉。产物里反正没有这些方法，那就明确说一声，不让「丢掉」变成静默行为。
fn warn_undefined_extends(src: &str) {
    let parsed = henosis::parser::parse(src);
    let declared: std::collections::HashSet<&str> = parsed
        .root
        .children
        .iter()
        .filter(|item| {
            matches!(
                item.kind,
                henosis::parser::NodeKind::Record
                    | henosis::parser::NodeKind::Class
                    | henosis::parser::NodeKind::Interface
            )
        })
        .filter_map(|item| item.text.as_deref())
        .collect();
    for item in &parsed.root.children {
        if item.kind != henosis::parser::NodeKind::Extend {
            continue;
        }
        let target = item.text.clone().or_else(|| {
            item.children
                .iter()
                .find(|child| child.kind == henosis::parser::NodeKind::Name)
                .and_then(|child| child.text.clone())
        });
        if let Some(target) = target {
            if !declared.contains(target.as_str()) {
                epilogue_warn(&format!(
                    "警告: extend 的目标类型 {target} 在本程序里没有声明——这批方法不会被生成"
                ));
            }
        }
    }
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
#[cfg(test)]
mod tests {
    use super::*;

    /// 每个测试用独立目录，避免并发互相踩。
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("henosis-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, text).unwrap();
    }

    fn demo_package(dir: &Path) {
        write(
            &dir.join("henosis.toml"),
            concat!(
                "[project]\n",
                "name = \"demo\"\n",
                "entry = \"src/main.henosis\"\n",
                "source = \"src\"\n",
                "[build]\n",
                "out = \"dist\"\n",
                "opt = 1\n",
            ),
        );
        write(&dir.join("src/main.henosis"), "fn main() { print(1) }\n");
    }

    #[test]
    fn directory_argument_uses_manifest_entry_and_out() {
        let dir = scratch("pkg");
        demo_package(&dir);
        let target = resolve_target(Some(&dir.to_string_lossy())).unwrap();
        assert_eq!(target.entry, dir.join("src/main.henosis"));
        assert_eq!(target.source_root, dir.join("src"));
        assert_eq!(target.out_dir, dir.join("dist"));
        assert_eq!(target.name, "demo");
        let expected_exe = if cfg!(windows) { "demo.exe" } else { "demo" };
        assert_eq!(
            target.exe_path().file_name().unwrap().to_string_lossy(),
            expected_exe
        );
        assert_eq!(target.emit_path("c"), dir.join("dist/demo.c"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_argument_overrides_manifest_entry() {
        let dir = scratch("file");
        demo_package(&dir);
        let other = dir.join("src/other.henosis");
        write(&other, "print(2)\n");
        let target = resolve_target(Some(&other.to_string_lossy())).unwrap();
        // CLI > 清单：文件参数就是入口，[project].entry 不生效（0032 D6-3）。
        assert_eq!(target.entry, other);
        // 但清单的 source / out / name 仍然生效。
        assert_eq!(target.source_root, dir.join("src"));
        assert_eq!(target.out_dir, dir.join("dist"));
        assert_eq!(target.name, "demo");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn directory_without_manifest_uses_default_entry() {
        let dir = scratch("noentry");
        write(&dir.join("src/main.henosis"), "fn main() { print(3) }\n");
        let target = resolve_target(Some(&dir.to_string_lossy())).unwrap();
        assert_eq!(target.entry, dir.join("src/main.henosis"));
        // 匿名包：产物落源码目录，与今天逐字节等价。
        assert_eq!(target.out_dir, dir.join("src"));
        assert_eq!(target.name, "main");
        assert!(target.manifest.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn anonymous_file_keeps_todays_layout() {
        let dir = scratch("anon");
        let file = dir.join("hello.henosis");
        write(&file, "print(1)\n");
        let target = resolve_target(Some(&file.to_string_lossy())).unwrap();
        assert_eq!(target.out_dir, dir);
        assert_eq!(target.name, "hello");
        assert_eq!(target.emit_path("c"), dir.join("hello.c"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_syntax_error_is_not_swallowed() {
        let dir = scratch("bad");
        write(
            &dir.join("henosis.toml"),
            "[project]\nentry = \"src/main.henosis\"\n[toolchain\n",
        );
        write(&dir.join("src/main.henosis"), "print(1)\n");
        let error = resolve_target(Some(&dir.to_string_lossy())).unwrap_err();
        assert!(error.contains("henosis.toml:3:"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn directory_without_entry_prefers_the_only_source() {
        let dir = scratch("missing");
        // 有清单但没写 entry：按固定顺序猜（src/main.henosis / main.henosis），
        // 猜不到就唯一文件兜底；多个文件时明确报错而不是随便挑一个。
        write(&dir.join("henosis.toml"), "[project]\nname = \"p\"\n");
        write(&dir.join("src/whatever.henosis"), "print(1)\n");
        let target = resolve_target(Some(&dir.to_string_lossy())).unwrap();
        assert_eq!(target.entry, dir.join("src/whatever.henosis"));

        let ambiguous = scratch("ambiguous");
        write(&ambiguous.join("a.henosis"), "print(1)\n");
        write(&ambiguous.join("b.henosis"), "print(2)\n");
        let error = resolve_target(Some(&ambiguous.to_string_lossy())).unwrap_err();
        assert!(error.contains("无法确定入口"), "{error}");
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&ambiguous);
    }

    #[test]
    fn cli_opt_beats_manifest_opt() {
        let dir = scratch("opt");
        demo_package(&dir);
        let target = resolve_target(Some(&dir.to_string_lossy())).unwrap();
        let manifest = target.manifest.as_ref().unwrap();
        // CLI > 清单 > 内建默认（0032 D6-3）。
        assert_eq!(effective_opt(Some("3"), Some(manifest)), "3");
        assert_eq!(effective_opt(None, Some(manifest)), "1");
        assert_eq!(effective_opt(None, None), "2");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn toolchain_executable_is_ignored_by_build() {
        let dir = scratch("toolchain");
        write(
            &dir.join("henosis.toml"),
            concat!(
                "[project]\n",
                "name = \"t\"\n",
                "entry = \"src/main.henosis\"\n",
                "[toolchain]\n",
                "executable = \"C:/nowhere/henosis.exe\"\n",
            ),
        );
        write(&dir.join("src/main.henosis"), "print(1)\n");
        // 指向不存在的可执行文件时，构建目标照常算出来（0032 D6-5：两者解耦）。
        let target = resolve_target(Some(&dir.to_string_lossy())).unwrap();
        assert_eq!(target.entry, dir.join("src/main.henosis"));
        assert_eq!(target.out_dir, dir.join("target"));
        let _ = fs::remove_dir_all(&dir);
    }
}
