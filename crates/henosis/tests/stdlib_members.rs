//! 标准库门面成员表的生成器与守护测试。
//!
//! 事实源是 `docs/stdlib/**/*.md`：只读文档的「入口」小节与「函数表」，
//! 不在这里手抄任何成员名。生成物是 `crates/henosis/src/stdlib_members.rs`
//! （运行时零解析，只查表）。
//!
//! 重新生成：
//!
//! ```pwsh -NoProfile -File ./scripts/gen-stdlib-members.ps1
//! ```
//!
//! 本文件里的 `generated_table_matches_docs` 是守护测试：docs 改了却忘了重新生成，
//! 或者生成规则与这里不一致，都会失败。

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// 一条成员：(名称, 签名原文, 是否静态)。
type Row = (String, String, bool);

fn docs_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/stdlib")
}

/// 所有模块文档，返回 (相对路径如 "core/regex", 绝对路径)，按路径排序。
fn module_docs() -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else if path.extension().is_some_and(|e| e == "md")
                && path.file_name().is_some_and(|n| n != "README.md")
            {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .with_extension("")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((rel, path));
            }
        }
    }
    let root = docs_root();
    let mut out = Vec::new();
    walk(&root, &root, &mut out);
    out.sort();
    out
}

/// 反引号里的第一个代码片段（没有反引号时返回原文）。
fn first_code_span(cell: &str) -> &str {
    let Some(open) = cell.find('`') else {
        return cell.trim();
    };
    let rest = &cell[open + 1..];
    let Some(close) = rest.find('`') else {
        return cell.trim();
    };
    rest[..close].trim()
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 签名里「类型名/接收者」的边界：第一个 `(` 或 ` -> ` 之前的部分。
fn signature_head(sig: &str) -> &str {
    let stop = match (sig.find('('), sig.find(" -> ")) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => sig.len(),
    };
    sig[..stop].trim()
}

/// 文档里「入口」小节声明的入口类型（有序、去重）。
fn entry_types(src: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_entry = false;
    for line in src.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("## ") {
            in_entry = trimmed.contains("入口");
            continue;
        }
        if !in_entry {
            continue;
        }
        // 只认「以代码片段开头的条目」：入口类型写在条目最前面。
        let Some(rest) = trimmed.strip_prefix("- `") else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && !out.iter().any(|existing| existing == &name)
        {
            out.push(name);
        }
    }
    out
}

/// 「## 常量」小节里的表：| 名称 | 类型 | 说明 |，名称写作 `Math.Constants.Pi`。
///
/// 返回 (限定名, 类型原文)，如 ("Math.Constants.Pi", "Number")。
fn constant_table(src: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut in_constants = false;
    for line in src.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("## ") {
            in_constants = trimmed.contains("常量");
            continue;
        }
        if !in_constants || !trimmed.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = trimmed
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        if cells.len() < 2 {
            continue;
        }
        if cells[0].contains("名称") || cells.iter().all(|c| c.chars().all(|ch| "-:| ".contains(ch)))
        {
            continue;
        }
        let name = first_code_span(cells[0]).to_string();
        let ty = first_code_span(cells[1]).to_string();
        let Some((owner, rest)) = name.split_once('.') else {
            continue;
        };
        // 限定名必须每段都是标识符，且最后一段（常量名）首字母大写。
        let segments: Vec<&str> = rest.split('.').collect();
        let shape_ok = !segments.is_empty()
            && segments.iter().all(|segment| is_ident(segment))
            && segments
                .last()
                .is_some_and(|last| last.chars().next().is_some_and(|c| c.is_ascii_uppercase()));
        if !is_ident(owner) || !shape_ok || ty.is_empty() {
            continue;
        }
        if !out.iter().any(|(existing, _)| *existing == name) {
            out.push((name, ty));
        }
    }
    out
}

/// 「常量：`Type.NAME`」这类正文里声明的静态常量（SCREAMING_SNAKE 才收）。
fn constants(src: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in src.lines() {
        if !line.contains("常量：") {
            continue;
        }
        for span in line.split('`').skip(1).step_by(2) {
            let Some((ty, name)) = span.split_once('.') else {
                continue;
            };
            let name_ok = name.starts_with(|c: char| c.is_ascii_uppercase())
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            if is_ident(ty) && name_ok && !out.iter().any(|(t, n): &(String, String)| t == ty && n == name)
            {
                out.push((ty.to_string(), name.to_string()));
            }
        }
    }
    out
}

/// 小写接收者 → 所属入口类型：首字母匹配入口类型名；没有匹配就退回主入口类型。
fn resolve_receiver(recv: &str, entries: &[String], facades: &[&str]) -> Option<String> {
    let first = recv.chars().next()?.to_ascii_lowercase();
    entries
        .iter()
        .find(|name| name.chars().next().map(|c| c.to_ascii_lowercase()) == Some(first))
        .cloned()
        .or_else(|| entries.first().cloned())
        .or_else(|| facades.first().map(|name| (*name).to_string()))
}

/// 解析一篇模块文档，返回 (类型, 成员表)。
fn parse_doc(rel: &str, src: &str, facades: &[&str]) -> BTreeMap<String, Vec<Row>> {
    let entries = entry_types(src);
    let stem = rel.rsplit('/').next().unwrap_or(rel);
    let mut types: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    let mut add = |owner: String, name: String, detail: String, is_static: bool| {
        let rows = types.entry(owner).or_default();
        if rows.iter().any(|(existing, _, _)| existing == &name) {
            return;
        }
        rows.push((name, detail, is_static));
    };

    for (ty, name) in constants(src) {
        add(ty.clone(), name.clone(), format!("{ty}.{name}"), true);
    }

    // 「## 常量」表：两级命名空间写作 `Math.Constants.Pi`，成员名保留点分段。
    for (qualified, ty) in constant_table(src) {
        let Some((owner, rest)) = qualified.split_once('.') else {
            continue;
        };
        add(
            owner.to_string(),
            rest.to_string(),
            format!("{qualified}: {ty}"),
            true,
        );
    }

    let mut in_table = false;
    for line in src.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("## ") {
            in_table = trimmed.contains("函数表");
            continue;
        }
        if !in_table || !trimmed.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = trimmed
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        if cells.len() < 2 {
            continue;
        }
        if cells[0].contains("名称") || cells.iter().all(|c| c.chars().all(|ch| "-:| ".contains(ch)))
        {
            continue;
        }
        let name_cell = first_code_span(cells[0]);
        let sig = first_code_span(cells[1]);
        if name_cell.is_empty() || sig.is_empty() || name_cell.contains('…') {
            continue;
        }
        let head = signature_head(sig);
        let Some((recv_raw, _)) = head.split_once('.') else {
            // 自由函数 / 语言构造，不是某个类型的成员。
            continue;
        };
        let recv_raw = recv_raw.trim();
        let (recv, generic) = match recv_raw.find('<') {
            Some(i) => (&recv_raw[..i], true),
            None => (recv_raw, false),
        };
        if !is_ident(recv) {
            continue;
        }
        let label = head
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .trim()
            .to_string();
        if !is_ident(&label) {
            continue;
        }
        // 名称列写成 `Type.member` 时，以它为准（如 `Duration.to`）。
        let name_owner = name_cell.split_once('.').and_then(|(ty, _)| {
            let ty_ok = ty.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && is_ident(ty);
            ty_ok.then_some(ty.to_string())
        });
        let uppercase = recv.chars().next().is_some_and(|c| c.is_ascii_uppercase());
        let (owner, is_static, label) = if let Some(owner) = name_owner {
            (owner, uppercase, label)
        } else if uppercase {
            (recv.to_string(), !generic, label)
        } else if recv == stem && !facades.is_empty() {
            // 模块级函数：`fs.read` / `net.fetch` / `process.run`。
            //
            // owner 必须取**与模块同名**的那个门面，不能取 `facades[0]`：
            // `std/fs` 的门面列表是 [File, Fs]（按 STD_NAMES 顺序），取第一个会把
            // `fs.read` / `fs.write` / `fs.list` 全归到 `File` 名下——
            // 而 `File` 是文档里声明的**文件句柄类型**，不是模块门面。
            // 后果是 `Fs.` 补全什么都补不到，且 `stdlib_types` 查 `Fs.read` 返回 None。
            let rest = head.split_once('.').map(|(_, rest)| rest).unwrap_or(&label);
            // 模块名 → 大小写归一（`fs` → `Fs`）后优先匹配；匹配不上再退回第一个。
            let facade = stem
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    if i == 0 {
                        c.to_ascii_uppercase()
                    } else {
                        c
                    }
                })
                .collect::<String>();
            let owner = facades
                .iter()
                .find(|name| **name == facade)
                .map(|name| (*name).to_string())
                .unwrap_or_else(|| facades[0].to_string());
            (owner, true, rest.to_string())
        } else if let Some(owner) = resolve_receiver(recv, &entries, facades) {
            (owner, false, label)
        } else {
            continue;
        };
        add(owner, label, sig.to_string(), is_static);
    }
    types
}

/// 文档路径 → 该文档对应的门面类型名（来自 completion 的 STD_NAMES）。
fn facades_for(rel: &str) -> Vec<&'static str> {
    henosis::completion::STD_NAMES
        .iter()
        .filter(|(_, path, _)| *path == rel)
        .map(|(name, _, _)| *name)
        .collect()
}

fn parse_all() -> BTreeMap<String, Vec<Row>> {
    let mut all: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    for (rel, path) in module_docs() {
        let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("读不了 {}: {e}", path.display()));
        let facades = facades_for(&rel);
        for (ty, rows) in parse_doc(&rel, &src, &facades) {
            let slot = all.entry(ty).or_default();
            for (name, detail, is_static) in rows {
                if !slot.iter().any(|(existing, _, _)| existing == &name) {
                    slot.push((name, detail, is_static));
                }
            }
        }
    }
    all
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn render(table: &BTreeMap<String, Vec<Row>>) -> String {
    let mut out = String::new();
    out.push_str("//! 标准库门面成员表：由 `scripts/gen-stdlib-members.ps1` 从\n");
    out.push_str("//! `docs/stdlib/**/*.md` 的「入口」与「函数表」小节生成，**不要手改**。\n");
    out.push_str("//!\n");
    out.push_str("//! 每条是 (成员名, 签名原文, 是否静态)；生成规则与守护测试见\n");
    out.push_str("//! `crates/henosis/tests/stdlib_members.rs`。\n\n");
    out.push_str("pub static STD_MEMBERS: &[(&str, &[(&str, &str, bool)])] = &[\n");
    for (ty, rows) in table {
        let _ = writeln!(out, "    (\"{}\", &[", escape(ty));
        for (name, detail, is_static) in rows {
            let _ = writeln!(
                out,
                "        (\"{}\", \"{}\", {}),",
                escape(name),
                escape(detail),
                is_static
            );
        }
        out.push_str("    ]),\n");
    }
    out.push_str("];\n\n");
    out.push_str("/// 按类型名查成员；`int` / `string` 等别名先归一。\n");
    out.push_str("pub fn members_of(type_name: &str) -> Option<&'static [(&'static str, &'static str, bool)]> {\n");
    out.push_str("    let canonical = match type_name {\n");
    out.push_str("        \"int\" | \"integer\" => \"Integer\",\n");
    out.push_str("        \"string\" => \"String\",\n");
    out.push_str("        other => other,\n");
    out.push_str("    };\n");
    out.push_str("    STD_MEMBERS\n");
    out.push_str("        .iter()\n");
    out.push_str("        .find(|(name, _)| *name == canonical)\n");
    out.push_str("        .map(|(_, rows)| *rows)\n");
    out.push_str("}\n\n");
    // 模块表与 STD_MEMBERS **同一个生成器**（0032 D5）：模块名 = 文档相对路径去扩展名。
    // 不要在任何地方手抄 @std 清单——completion.rs 手抄过一次，立刻与 docs/stdlib 冲突。
    out.push_str("/// 内建标准库模块表：@core/* / @std/* 的模块名，由 docs/stdlib/**/*.md 的\n");
    out.push_str("/// 相对路径生成（core/text → @core/text），**不要手改**。\n");
    out.push_str("///\n");
    out.push_str("/// 这些模块由编译期模块表解析，**不对应任何磁盘文件**（0032 D5）。\n");
    out.push_str("pub static STD_MODULES: &[&str] = &[\n");
    for module in module_paths() {
        let _ = writeln!(out, "    \"{}\",", escape(&module));
    }
    out.push_str("];\n\n");
    out.push_str("/// 模块名是否在内建表里（参数形如 @std/net）。\n");
    out.push_str("pub fn module_name(module: &str) -> Option<&'static str> {\n");
    out.push_str("    STD_MODULES.iter().find(|name| **name == module).copied()\n");
    out.push_str("}\n");
    out
}

/// docs/stdlib 里的模块路径全集，形如 @core/text / @std/net。
fn module_paths() -> Vec<String> {
    module_docs()
        .into_iter()
        .map(|(rel, _)| format!("@{rel}"))
        .collect()
}

fn generated_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/stdlib_members.rs")
}

#[test]
fn generated_table_matches_docs() {
    let table = parse_all();
    let rendered = render(&table);
    // 生成模式：scripts/gen-stdlib-members.ps1 设置这个变量后跑同一个测试。
    if std::env::var_os("HENOSIS_REGENERATE_STDLIB").is_some() {
        fs::write(generated_path(), rendered.as_bytes()).expect("写不了 src/stdlib_members.rs");
        let total: usize = table.values().map(|rows| rows.len()).sum();
        println!(
            "已生成 src/stdlib_members.rs：{} 个类型 / {} 条成员",
            table.len(),
            total
        );
        return;
    }
    let actual = fs::read_to_string(generated_path()).expect("读不到 src/stdlib_members.rs");
    let actual = actual.replace("\r\n", "\n");
    assert_eq!(
        actual,
        rendered,
        "src/stdlib_members.rs 与 docs/stdlib 不一致：docs 改了之后要重新跑 \
         scripts/gen-stdlib-members.ps1"
    );
}

/// 守护 `@core/*` / `@std/*` 的模块表：生成物里的模块名必须**逐条等于** docs/stdlib 的路径集合。
///
/// 这条是 0032 D5 的落地护栏——docs 里新增 / 删除一篇模块文档而忘了重新生成，这里立刻红。
#[test]
fn generated_module_table_matches_docs() {
    // 生成模式下生成物正准备被重写，此刻读到的还是上一版——跳过（与上面那条同一个理由）。
    if std::env::var_os("HENOSIS_REGENERATE_STDLIB").is_some() {
        return;
    }
    let expected: Vec<String> = module_paths();
    assert!(!expected.is_empty(), "docs/stdlib 下没有模块文档");
    let generated: Vec<&str> = henosis::stdlib_members::STD_MODULES.to_vec();
    assert_eq!(
        generated,
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "STD_MODULES 与 docs/stdlib 的路径不一致：改 docs 之后要重新跑 scripts/gen-stdlib-members.ps1"
    );
    // 形态：层名只能是 core / std，且每段都是标识符（0032 D4：层名即模块路径第一段）。
    for module in &generated {
        let rest = module
            .strip_prefix('@')
            .unwrap_or_else(|| panic!("模块名 {module} 缺 @ 前缀"));
        let layer = rest.split('/').next().unwrap_or_default();
        assert!(
            matches!(layer, "core" | "std"),
            "模块 {module} 的层名 {layer} 不是 core / std"
        );
    }
    // 0032 D5 点名的两个模块必须在表里：文档写得出，就必须 import 得到。
    for module in ["@std/net", "@std/fs", "@core/text"] {
        assert!(
            henosis::stdlib_members::module_name(module).is_some(),
            "内建模块表缺 {module}"
        );
    }
    assert!(
        henosis::stdlib_members::module_name("@std/nosuch").is_none(),
        "内建模块表不该认识 @std/nosuch"
    );
}

#[test]
fn required_facades_have_members() {
    let table = parse_all();
    let labels = |ty: &str| -> Vec<String> {
        table
            .get(ty)
            .map(|rows| rows.iter().map(|(n, _, _)| n.clone()).collect())
            .unwrap_or_default()
    };
    // `Fs` 是 `std/fs` 的**模块门面**（`fs.read` / `fs.write` / `fs.list` …）。
    //
    // 这里原来写的是 `File`——那条断言**能过**，但是因为模块级函数被错误地
    // 归到了 `File` 名下（owner 取了 `facades[0]`，而 `std/fs` 的门面列表是
    // `[File, Fs]`）。`File` 是文档里声明的文件句柄类型，它的成员（`close()` 之类）
    // **没有**出现在 fs.md 的函数表里——那是文档缺口，不该靠这条断言掩盖。
    for ty in [
        "Regex", "Integer", "Number", "String", "List", "Map", "Math", "Json", "Log", "Time",
        "DateTime", "Duration", "Iter", "Fs", "Net", "Process",
    ] {
        assert!(!labels(ty).is_empty(), "{ty}. 没有从 docs/stdlib 生成出成员");
    }
    let regex = labels("Regex");
    for name in ["compile", "escape"] {
        assert!(regex.contains(&name.to_string()), "Regex. 缺静态成员 {name}: {regex:?}");
    }
    for name in ["isMatch", "first", "all", "replace", "split"] {
        assert!(regex.contains(&name.to_string()), "Regex. 缺实例成员 {name}: {regex:?}");
    }
    for name in ["isEven", "tryParse", "abs", "sign", "gcd", "lcm", "pow", "clamp"] {
        assert!(labels("Integer").contains(&name.to_string()), "Integer. 缺 {name}");
    }
    for name in ["abs", "floor", "ceil", "round", "trunc", "sqrt", "parse", "tryParse"] {
        assert!(labels("Number").contains(&name.to_string()), "Number. 缺 {name}");
    }
    // Math 的完整 API 面（docs/stdlib/core/math.md 是唯一事实源）
    let math = labels("Math");
    for name in [
        "abs", "sign", "min", "max", "clamp", "floor", "ceil", "round", "trunc", "sqrt", "pow",
        "isqrt", "gcd", "lcm", "factorial", "binomial", "powMod", "isPrime", "primes",
        "Constants.Pi", "Constants.E",
    ] {
        assert!(math.contains(&name.to_string()), "Math. 缺 {name}: {math:?}");
    }
}
