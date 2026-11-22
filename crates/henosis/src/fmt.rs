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
    let mut lines: Vec<String> = src
        .split('\n')
        .map(|l| l.trim_end().to_string())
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
        if trimmed.starts_with("\"\"\"") && trimmed.matches("\"\"\"").count() % 2 == 1 {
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
