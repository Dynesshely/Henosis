//! 行级格式化：三遍处理（声明组 / 字段组 / 注释列）。
//!
//! 规则来源见 `docs/decisions/0004-syntax-baseline.md` 的「格式化器」一节。

use crate::scan::{find_top, is_comment_line};

const KEYWORDS: &[&str] = &[
    "let", "var", "const", "fn", "function", "class", "interface", "record", "type", "import",
    "extend", "macro", "comptime", "test", "snapshot", "decoration-set", "for", "if", "while",
    "switch", "when", "return", "break", "continue", "else",
];

fn width(s: &str) -> usize {
    s.chars().count()
}

fn pad_end(s: &str, to: usize) -> String {
    let mut out = String::from(s);
    for _ in width(s)..to {
        out.push(' ');
    }
    out
}

fn round4(n: usize) -> usize {
    n.div_ceil(4) * 4
}

/// 格式化整段源码。
pub fn format_source(src: &str) -> String {
    let raw: Vec<&str> = src.split('\n').collect();
    let mask = string_mask_raw(&raw);
    let mut lines: Vec<String> = raw
        .iter()
        .zip(mask.iter())
        .map(|(line, inside)| if *inside { (*line).to_string() } else { line.trim_end().to_string() })
        .collect();
    // split 会在末尾多出一段空串（源码以换行结尾时）
    if lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }

    let mask = string_mask(&lines);
    lines = pass_decl(&lines, &mask);
    lines = pass_field(&lines, &mask);
    lines = pass_comment(&lines, &mask);

    let lines = normalize_blank_lines(lines);
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// 空行规范化：开头不留空行，连续空行压成一行，结尾恰好一个换行。
fn normalize_blank_lines(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut previous_blank = true; // 开头视为"已有空行"，从而丢掉前导空行
    for line in lines {
        let blank = line.trim().is_empty();
        if blank {
            if previous_blank {
                continue;
            }
            previous_blank = true;
            out.push(String::new());
            continue;
        }
        previous_blank = false;
        out.push(line);
    }
    while matches!(out.last(), Some(l) if l.trim().is_empty()) {
        out.pop();
    }
    out
}

/// 标记位于多行字符串内部的物理行（避免改动其中的空白）。
fn string_mask_raw(lines: &[&str]) -> Vec<bool> {
    let mut mask = Vec::with_capacity(lines.len());
    let mut inside = false;
    for line in lines {
        mask.push(inside);
        if line.matches("\"\"\"").count() % 2 == 1 {
            inside = !inside;
        }
    }
    mask
}

/// 标记位于 `"""` 多行字符串内部的物理行。
fn string_mask(lines: &[String]) -> Vec<bool> {
    let mut mask = Vec::with_capacity(lines.len());
    let mut inside = false;
    for line in lines {
        mask.push(inside);
        if line.matches("\"\"\"").count() % 2 == 1 {
            inside = !inside;
        }
    }
    mask
}

#[derive(Debug, PartialEq, Eq)]
pub struct Decl {
    pub indent: String,
    pub kw: String,
    pub name: String,
    pub ty: Option<String>,
    pub deco: Option<String>,
    pub value: String,
    pub comment: Option<String>,
}

/// 解析 `let|var|const` 声明行。
pub fn parse_decl(line: &str) -> Option<Decl> {
    let eq = find_top(line, " = ")?;
    let head = &line[..eq];
    let tail = &line[eq + 3..];

    let stripped = head.trim_start();
    let indent = &head[..head.len() - stripped.len()];
    let sp = stripped.find(char::is_whitespace)?;
    let kw = &stripped[..sp];
    if !matches!(kw, "let" | "var" | "const") {
        return None;
    }
    let after = stripped[sp..].trim();
    if after.is_empty() {
        return None;
    }

    let (left, deco) = match after.find(" with ") {
        Some(i) => (after[..i].trim(), Some(after[i + 6..].trim().to_string())),
        None => (after, None),
    };
    let (name, ty) = match left.find(':') {
        Some(i) => (left[..i].trim(), Some(left[i + 1..].trim().to_string())),
        None => (left, None),
    };
    if name.is_empty() {
        return None;
    }

    let (value, comment) = match find_top(tail, "//") {
        Some(i) => (tail[..i].trim().to_string(), Some(tail[i..].trim().to_string())),
        None => (tail.trim().to_string(), None),
    };

    Some(Decl {
        indent: indent.to_string(),
        kw: kw.to_string(),
        name: name.to_string(),
        ty,
        deco,
        value,
        comment,
    })
}

fn render_decl_group(group: &[Decl]) -> Vec<String> {
    let all_typed = group.iter().all(|d| d.ty.is_some());
    let all_deco = group.iter().all(|d| d.deco.is_some());
    let max_name = group.iter().map(|d| width(&d.name)).max().unwrap_or(0);
    let type_width = if all_typed {
        group.iter().map(|d| width(d.ty.as_ref().unwrap())).max().unwrap_or(0)
    } else {
        0
    };
    let deco_width = if all_deco {
        group.iter().map(|d| width(d.deco.as_ref().unwrap())).max().unwrap_or(0)
    } else {
        0
    };

    let heads: Vec<String> = group
        .iter()
        .map(|d| {
            let base = format!("{}{} {}", d.indent, d.kw, d.name);
            let mut head = match &d.ty {
                Some(ty) if all_typed => {
                    let name_pad = max_name - width(&d.name) + 2;
                    let mut h = pad_end(&format!("{base}:"), width(&base) + name_pad);
                    h.push_str(&pad_end(ty, type_width));
                    h
                }
                Some(ty) => format!("{base}: {ty}"),
                None => base,
            };
            if let Some(deco) = &d.deco {
                head.push_str(" with ");
                let text = if all_deco {
                    pad_end(deco, deco_width)
                } else {
                    deco.clone()
                };
                head.push_str(&text);
            }
            head
        })
        .collect();

    let max_head = heads.iter().map(|h| width(h)).max().unwrap_or(0);
    let mut built: Vec<(String, Option<String>)> = heads
        .iter()
        .enumerate()
        .map(|(i, h)| (format!("{} = {}", pad_end(h, max_head), group[i].value), group[i].comment.clone()))
        .collect();

    if built.iter().any(|(_, c)| c.is_some()) {
        let col = round4(built.iter().map(|(s, _)| width(s)).max().unwrap_or(0) + 12);
        for (s, c) in built.iter_mut() {
            if let Some(comment) = c {
                *s = format!("{}{}", pad_end(s, col), comment);
            }
        }
    }
    built.into_iter().map(|(s, _)| s).collect()
}

fn pass_decl(lines: &[String], mask: &[bool]) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        if mask[i] || parse_decl(&lines[i]).is_none() {
            out.push(lines[i].clone());
            i += 1;
            continue;
        }
        let mut j = i;
        let mut group = Vec::new();
        while j < lines.len() && !mask[j] {
            match parse_decl(&lines[j]) {
                Some(d) => {
                    group.push(d);
                    j += 1;
                }
                None => break,
            }
        }
        out.extend(render_decl_group(&group));
        i = j;
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub struct Field {
    pub indent: String,
    pub name: String,
    pub ty: String,
    pub default: Option<String>,
}

/// 解析 `name: Type` 或 `name: Type = value` 形式的字段 / 具名实参行。
pub fn parse_field(line: &str) -> Option<Field> {
    let stripped = line.trim_start();
    if stripped.is_empty() || stripped.starts_with("//") || stripped.contains("=>") {
        return None;
    }
    let indent = &line[..line.len() - stripped.len()];
    let name_end = stripped.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
    let name = &stripped[..name_end];
    if name.is_empty() || KEYWORDS.contains(&name) {
        return None;
    }
    let rest = stripped[name_end..].trim_start().strip_prefix(':')?;
    if rest.is_empty() {
        return None;
    }
    let (ty, default) = match find_top(rest, " = ") {
        Some(i) => (rest[..i].trim(), Some(rest[i + 3..].trim().to_string())),
        None => (rest.trim(), None),
    };
    if ty.is_empty() {
        return None;
    }
    Some(Field {
        indent: indent.to_string(),
        name: name.to_string(),
        ty: ty.to_string(),
        default,
    })
}

fn pass_field(lines: &[String], mask: &[bool]) -> Vec<String> {
    let mut out = lines.to_vec();
    let mut i = 0;
    while i < lines.len() {
        if mask[i] || parse_field(&lines[i]).is_none() {
            i += 1;
            continue;
        }
        let mut j = i;
        let mut group = Vec::new();
        while j < lines.len() && !mask[j] {
            match parse_field(&lines[j]) {
                Some(f) => {
                    group.push(f);
                    j += 1;
                }
                None => break,
            }
        }
        if group.len() >= 2 {
            let max_name = group.iter().map(|f| width(&f.name)).max().unwrap_or(0);
            let has_default = group.iter().any(|f| f.default.is_some());
            let type_max = if has_default {
                group.iter().map(|f| width(&f.ty)).max().unwrap_or(0)
            } else {
                0
            };
            for (k, f) in group.iter().enumerate() {
                let head = pad_end(&format!("{}{}:", f.indent, f.name), width(&f.indent) + max_name + 2);
                let mut s = format!("{head}{}", f.ty);
                if has_default {
                    let mut t = format!("{head}{}", pad_end(&f.ty, type_max));
                    if let Some(d) = &f.default {
                        t.push_str(" = ");
                        t.push_str(d);
                    }
                    s = t;
                }
                out[i + k] = s.trim_end().to_string();
            }
        }
        i = j;
    }
    out
}

fn has_trailing_comment(line: &str) -> bool {
    matches!(find_top(line, "//"), Some(i) if i > 0) && !is_comment_line(line)
}

fn pass_comment(lines: &[String], mask: &[bool]) -> Vec<String> {
    let mut out = lines.to_vec();
    let mut i = 0;
    while i < lines.len() {
        if mask[i] || !has_trailing_comment(&lines[i]) {
            i += 1;
            continue;
        }
        let mut idx = vec![i];
        let mut j = i + 1;
        while j < lines.len() {
            if mask[j] {
                break;
            }
            if lines[j].trim().is_empty() {
                j += 1;
                continue;
            }
            if has_trailing_comment(&lines[j]) {
                idx.push(j);
                j += 1;
                continue;
            }
            break;
        }
        if idx.len() >= 2 {
            let contents: Vec<String> = idx
                .iter()
                .map(|&k| {
                    let pos = find_top(&lines[k], "//").unwrap();
                    lines[k][..pos].trim_end().to_string()
                })
                .collect();
            let col = round4(contents.iter().map(|c| width(c)).max().unwrap_or(0) + 12);
            for (n, &k) in idx.iter().enumerate() {
                let pos = find_top(&lines[k], "//").unwrap();
                let comment = lines[k][pos..].trim();
                out[k] = format!("{}{}", pad_end(&contents[n], col), comment);
            }
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decl_group_aligns_equals() {
        let src = "let a: Integer = 1\nlet longer = 2\n";
        let want = "let a: Integer = 1\nlet longer     = 2\n";
        assert_eq!(format_source(src), want);
    }

    #[test]
    fn string_body_untouched() {
        let src = "let s = \"\"\"\n  a: b\n  c = d\n\"\"\"\n";
        assert_eq!(format_source(src), src);
    }

    #[test]
    fn trailing_newline_is_added() {
        // 约定：输出永远以恰好一个换行结尾（编辑器写入磁盘时更安全）
        assert_eq!(format_source("let a = 1\n"), "let a = 1\n");
        assert_eq!(format_source("let a = 1"), "let a = 1\n");
    }
}

#[cfg(test)]
mod normalize_tests {
    use super::*;

    #[test]
    fn collapses_blank_runs() {
        let out = format_source("let a = 1\n\n\n\nlet b = 2\n");
        assert_eq!(out, "let a = 1\n\nlet b = 2\n");
    }

    #[test]
    fn ensures_single_trailing_newline() {
        assert_eq!(format_source("let a = 1"), "let a = 1\n");
        assert_eq!(format_source("let a = 1\n\n\n"), "let a = 1\n");
    }

    #[test]
    fn drops_leading_blank_lines() {
        assert_eq!(format_source("\n\nlet a = 1\n"), "let a = 1\n");
    }

    #[test]
    fn normalization_is_idempotent() {
        let once = format_source("\n\nlet a = 1\n\n\n\nlet b = 2\n\n");
        assert_eq!(format_source(&once), once);
    }
}

/// 缩进重排：按 CST 算出的嵌套深度重写行首空白。
///
/// 以 . 或 |> 开头的续行额外缩进一级；多行字符串内部不动。
pub fn reindent(src: &str) -> String {
    use crate::cst::line_depths;
    use crate::lexer::lex;

    let full = lex(src).unwrap_or_default();
    let depths = line_depths(src, &full);
    let lines: Vec<&str> = src.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut inside_string = false;

    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            out.push(String::new());
            continue;
        }
        if inside_string {
            out.push((*line).to_string());
            if trimmed.matches("\"\"\"").count() % 2 == 1 {
                inside_string = false;
            }
            continue;
        }
        if trimmed.matches("\"\"\"").count() % 2 == 1 {
            inside_string = true;
        }
        let mut depth = depths.get(index).copied().unwrap_or(0);
        if trimmed.starts_with('.') || trimmed.starts_with("|>") {
            depth += 1;
        }
        out.push(format!("{}{}", "    ".repeat(depth), trimmed));
    }
    out.join("\n")
}

/// 运算符空格归一：按 token 重排每行的水平空白。
///
/// 只处理无歧义的记号：赋值与复合赋值、=> / -> / |> / ??、逗号、冒号、四则、
/// 比较（== !=）、逻辑词；`<` `>` 因与泛型同形，保持原样。
pub fn normalize_spacing(src: &str) -> String {
    use crate::lexer::{lex, TokenKind};

    let tokens = lex(src).unwrap_or_default();
    let mut out = String::with_capacity(src.len());
    let mut pending_indent = String::new();
    let mut pending_space = false;
    let mut pending_newlines = 0usize;
    let mut prev: Option<String> = None;
    /// 上一个 token 是否是紧贴操作数的一元符号（`-a` / `!ok`）：
    /// 一元符号**前**要正常空格，**后**不能有空格。
    let mut prev_unary = false;

    for token in &tokens {
        let text = &src[token.start.min(src.len())..token.end.min(src.len())];
        match token.kind {
            TokenKind::Whitespace => {
                let newlines = text.matches('\n').count();
                if newlines > 0 {
                    pending_newlines += newlines;
                    pending_space = false;
                    pending_indent = text.rsplit('\n').next().unwrap_or("").to_string();
                } else if pending_newlines > 0 {
                    pending_indent.push_str(text);
                } else {
                    pending_space = true;
                }
            }
            TokenKind::Comment => {
                for _ in 0..pending_newlines {
                    out.push('\n');
                }
                if pending_newlines > 0 && !out.ends_with('\n') {
                    out.push('\n');
                }
                if out.is_empty() || out.ends_with('\n') {
                    let indent = pending_indent.clone();
                    out.push_str(&indent);
                }
                if prev.is_some() && !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
                out.push_str(text.trim_end());
                pending_newlines = 0;
                pending_space = false;
                prev = None;
            }
            TokenKind::Newline => {
                pending_newlines += 1;
                pending_indent.clear();
                pending_space = false;
            }
            TokenKind::Eof => {}
            _ => {
                for _ in 0..pending_newlines {
                    out.push('\n');
                }
                if pending_newlines > 0 {
                    prev = None;
                }
                pending_newlines = 0;
                if out.is_empty() || out.ends_with('\n') {
                    let indent = pending_indent.clone();
                    out.push_str(&indent);
                }
                let prev_before = prev.as_deref();
                let space = needs_space(prev_before, text, pending_space, prev_unary);
                if space && !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
                out.push_str(text);
                pending_space = false;
                prev_unary = is_unary_sign(text, prev_before);
                prev = Some(text.to_string());
            }
        }
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn is_word_like(text: &str) -> bool {
    text.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_operator(text: &str) -> bool {
    matches!(
        text,
        "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "=>" | "->" | "|>" | "??" | "+" | "-"
            | "*" | "/" | "%" | "**" | "==" | "!=" | "and" | "or" | "is" | "not" | "by"
    )
}

/// 判断 `current` 是不是紧贴操作数的一元符号（而不是二元运算符）。
fn is_unary_sign(current: &str, prev: Option<&str>) -> bool {
    if !matches!(current, "-" | "+" | "!") {
        return false;
    }
    match prev {
        None => true,
        Some(p) => matches!(
            p,
            "(" | "[" | "{" | "," | ":" | "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "=>"
                | "->" | "|>" | "??" | "==" | "!=" | "and" | "or" | "not" | "is" | "by"
                | "+" | "-" | "*" | "/" | "%" | "**" | "when" | "then" | "else"
        ),
    }
}

fn needs_space(prev: Option<&str>, current: &str, had_space: bool, prev_unary: bool) -> bool {
    let Some(prev) = prev else {
        return false;
    };
    // 一元符号与它的操作数之间不加空格（`-a`、`!ok`）。
    if prev_unary {
        return false;
    }
    // 定长列表标记：[ ... n ] 的 ... 两侧各一个空格（与区间 1...n 不同）
    if current == "..." && matches!(prev, "[" | ",") {
        return true;
    }
    if prev == "..." {
        return true;
    }
    // 这些记号前不加空格
    if matches!(current, "," | ")" | "]" | "}" | "." | "?." | ":" | "?") {
        return false;
    }
    // 这些记号后不加空格
    if matches!(prev, "(" | "[" | "." | "?.") {
        return false;
    }
    // 调用与下标：name( / name[
    if matches!(current, "(" | "[") && (is_word_like(prev) || matches!(prev, ")" | "]")) {
        return false;
    }
    // 逗号后、冒号后
    if matches!(prev, "," | ":") {
        return true;
    }
    // 运算符两侧
    if is_operator(prev) || is_operator(current) {
        return true;
    }
    had_space
}

#[cfg(test)]
mod spacing_tests {
    use super::*;

    #[test]
    fn spaces_around_assignment_and_operators() {
        assert_eq!(normalize_spacing("let a=1\n"), "let a = 1\n");
        assert_eq!(normalize_spacing("let b=a+2*3\n"), "let b = a + 2 * 3\n");
        assert_eq!(normalize_spacing("print(a,b)\n"), "print(a, b)\n");
    }

    #[test]
    fn keeps_calls_and_members_tight() {
        assert_eq!(normalize_spacing("print ( x )\n"), "print(x)\n");
        assert_eq!(normalize_spacing("a . b\n"), "a.b\n");
    }

    #[test]
    fn spacing_is_idempotent() {
        let once = normalize_spacing("let a=1\nif a==1 {\n print(a)\n}\n");
        assert_eq!(normalize_spacing(&once), once);
    }

    /// 回归：`= -a` 曾被写成 `=- a`（一元符号前后的空格都反了）。
    #[test]
    fn unary_sign_stays_attached_to_operand() {
        assert_eq!(normalize_spacing("let m = -a\n"), "let m = -a\n");
        assert_eq!(normalize_spacing("let m=-a\n"), "let m = -a\n");
        assert_eq!(normalize_spacing("let m = a - -b\n"), "let m = a - -b\n");
        assert_eq!(normalize_spacing("print(a,-b)\n"), "print(a, -b)\n");
        assert_eq!(normalize_spacing("let n = -1 + -2\n"), "let n = -1 + -2\n");
        assert_eq!(normalize_spacing("let k = !ok\n"), "let k = !ok\n");
    }

    /// 逻辑非是词形运算符，两侧都要空格，不能粘成 `isnot`。
    #[test]
    fn word_operators_keep_both_sides_spaced() {
        assert_eq!(normalize_spacing("let z = not x\n"), "let z = not x\n");
        assert_eq!(normalize_spacing("let w = x is not null\n"), "let w = x is not null\n");
    }
}
