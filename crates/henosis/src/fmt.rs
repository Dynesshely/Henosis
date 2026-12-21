//! 行级格式化：三遍处理（声明组 / 字段组 / 注释列）。
//!
//! 规则来源见 `docs/decisions/0004-syntax-baseline.md` 的「格式化器」一节。

use crate::lexer::Token;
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

/// 定点：只保证 `<=` / `>=` 两侧各有一个空格，其余字节原样拷贝。
///
/// 这两个记号在词法上是**单一 token**，与泛型 `List<Integer>` 没有歧义，
/// 因此可以安全地进入默认管线（`format_source` 的第一遍）——编辑器、`format --stdin`、
/// `format --check`、`--reindent` 由此共用同一条路径。
///
/// **不要把 `normalize_spacing` 整体并进默认管线**（2026-11 实测：examples 会有 17 处回归），
/// 它有下面三类副作用，且 `format_source` 后续三遍都修不回来：
/// 1. `{ body }` 的 `}` 前空格被吞成 `{ body}`（`}` 在 needs_space 的"前面不加空格"名单里）；
/// 2. 行尾注释的对齐列被压成单个空格（`pass_comment` 不会恢复原列宽）；
/// 3. 模块 / 装饰器路径里的 `/` 被当二元运算符，`@std/core/io` → `@std / core / io`（语义级破坏）。
///
/// 只补缺失的空格、不删多余空格，因此对已规范文本字节不变 → 幂等。
fn space_comparison_operators(src: &str) -> String {
    use crate::lexer::{lex, TokenKind};

    fn is_comparison(text: &str) -> bool {
        matches!(text, "<=" | ">=")
    }

    let Ok(tokens) = lex(src) else {
        // 词法失败时保守处理：整段原样返回，交给下游既有逻辑。
        return src.to_string();
    };
    if !tokens
        .iter()
        .any(|t| t.kind == TokenKind::Punct && is_comparison(&src[t.start..t.end]))
    {
        return src.to_string();
    }

    let mut out = String::with_capacity(src.len() + 8);
    let mut copied = 0usize;
    for token in &tokens {
        if token.kind != TokenKind::Punct || !is_comparison(&src[token.start..token.end]) {
            continue;
        }
        out.push_str(&src[copied..token.start]);
        // 左侧：行首（或仅有缩进）不补，已有空白不补。
        if out.chars().last().is_some_and(|c| !c.is_whitespace()) {
            out.push(' ');
        }
        out.push_str(&src[token.start..token.end]);
        // 右侧：行尾 / 文件尾不补（避免制造行尾空白），已有空白不补。
        if src[token.end..].chars().next().is_some_and(|c| !c.is_whitespace()) {
            out.push(' ');
        }
        copied = token.end;
    }
    out.push_str(&src[copied..]);
    out
}

/// 定点规范 `then` 两侧的空白：两侧各一个空格。
///
/// 格式化器是「按 token 定点修订」而不是「重建 AST」，所以表达式层
/// （0028「二·补」的 `a then b`）与语句层（`A then B`）天然走同一条规则——
/// 两层写法必须看起来一样，正好是想要的。
///
/// 跨行的一侧保持原换行（不给行尾制造空格）；`)` / `]` / `,` / `;` 前不补空格。
fn space_then_keyword(src: &str) -> String {
    use crate::lexer::{lex, TokenKind};

    let Ok(tokens) = lex(src) else {
        // 词法失败时保守处理：整段原样返回
        return src.to_string();
    };
    if !tokens
        .iter()
        .any(|t| t.kind == TokenKind::Ident && &src[t.start..t.end] == "then")
    {
        return src.to_string();
    }

    let mut out = String::with_capacity(src.len() + 8);
    let mut copied = 0usize;
    for token in &tokens {
        if token.kind != TokenKind::Ident || &src[token.start..token.end] != "then" {
            continue;
        }
        out.push_str(&src[copied..token.start]);
        // 左侧：把紧邻的水平空白压成一个空格。
        let tail_start = out
            .char_indices()
            .rev()
            .find(|(_, c)| !matches!(c, ' ' | '\t'))
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        let at_line_start = tail_start == 0 || out[..tail_start].ends_with('\n');
        if !at_line_start {
            out.truncate(tail_start);
            out.push(' ');
        }
        out.push_str(&src[token.start..token.end]);
        // 右侧：跳过水平空白后按需补一个空格。
        let mut end = token.end;
        while let Some(c) = src[end..].chars().next() {
            if c == ' ' || c == '\t' {
                end += c.len_utf8();
            } else {
                break;
            }
        }
        match src[end..].chars().next() {
            None | Some('\n') | Some('\r') | Some(')') | Some(']') | Some('}') | Some(',')
            | Some(';') => {}
            Some(_) => out.push(' '),
        }
        copied = end;
    }
    out.push_str(&src[copied..]);
    out
}

/// 定点规范段修饰符（0038）的空格：`filled with` / `started with` / `ended with`。
///
/// 规则与 `filled with` 的既有写法一致：修饰词之前恰好一个空格、修饰词与 `with`
/// 之间恰好一个空格、`with` 与值之间恰好一个空格。`with[1, 2]` 这种 `[` 紧贴
/// 是 `normalize_spacing` 的产物（--reindent 路径），这里负责补回来。
///
/// 跨行片段、注释、文件开头一律原样保留——与 `then` 的同一条约束：格式化器不
/// 制造行尾空格，也不把两行合成一行。只认这三个固定搭配，`for … with N parts` 不动。
///
/// **绝不重排、绝不去重**：修饰符是一串按书写顺序执行的写入操作，后写覆盖先写
///（0038 第二节），顺序就是语义的一部分。格式化器只碰空白，不动 token 次序。
fn space_list_segment_keywords(src: &str) -> String {
    use crate::lexer::{lex, TokenKind};

    fn hspace(text: &str) -> bool {
        !text.contains('\n') && text.chars().all(|c| matches!(c, ' ' | '\t' | '\r'))
    }

    let Ok(tokens) = lex(src) else {
        return src.to_string();
    };
    let sig: Vec<usize> = tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            !matches!(
                t.kind,
                TokenKind::Whitespace | TokenKind::Newline | TokenKind::Comment | TokenKind::Eof
            )
        })
        .map(|(i, _)| i)
        .collect();
    let is_modifier = |pos: usize| -> bool {
        let Some(&index) = sig.get(pos) else {
            return false;
        };
        let token = tokens[index];
        if token.kind != TokenKind::Ident
            || !matches!(token.text(src), "filled" | "started" | "ended")
        {
            return false;
        }
        let Some(&next) = sig.get(pos + 1) else {
            return false;
        };
        tokens[next].kind == TokenKind::Ident && tokens[next].text(src) == "with"
    };
    if !(0..sig.len()).any(is_modifier) {
        return src.to_string();
    }

    let mut out = String::with_capacity(src.len() + 8);
    let mut copied = 0usize;
    for pos in 0..sig.len() {
        if !is_modifier(pos) {
            continue;
        }
        let word = tokens[sig[pos]];
        let with = tokens[sig[pos + 1]];
        let gap_start = (if pos == 0 { 0 } else { tokens[sig[pos - 1]].end }).max(copied);
        out.push_str(&src[copied..gap_start]);
        let gap = &src[gap_start..word.start];
        if gap_start == 0 || !hspace(gap) {
            out.push_str(gap);
        } else {
            out.push(' ');
        }
        out.push_str(&src[word.start..word.end]);
        let between = &src[word.end..with.start];
        if hspace(between) {
            out.push(' ');
        } else {
            out.push_str(between);
        }
        out.push_str(&src[with.start..with.end]);
        // `with` 之后：行尾 / 换行不补空格；有值则恰好一个空格。
        let mut after = with.end;
        while after < src.len() && matches!(src.as_bytes()[after], b' ' | b'\t') {
            after += 1;
        }
        let next = src[after..].chars().next();
        if matches!(next, None | Some('\n') | Some('\r')) {
            copied = after;
        } else {
            out.push(' ');
            copied = after;
        }
    }
    if copied < src.len() {
        out.push_str(&src[copied..]);
    }
    out
}

/// 定点规范分区循环头的 `timeout:` 空格（0031 D6）。
///
/// 只认**紧跟 `parts` 的 `timeout` + `:`** 这一种搭配：`timeout` 是上下文词
/// 而不是关键字，`Request.timeout` 之类的字段名与命名实参都不进这里。
/// 规则与命名实参同一形态——`parts` 与 `timeout` 之间恰好一个空格、
/// `timeout` 与 `:` 紧贴、`:` 之后（同行有值时）恰好一个空格。
///
/// **既有 `with N parts` 的产物逐字节不变**：没有 `timeout` 的循环头在这里
/// 直接原样返回，一个字节都不重写。跨行、注释、字符串里的 `timeout:` 一律原样保留。
fn space_partition_timeout(src: &str) -> String {
    use crate::lexer::{lex, TokenKind};

    fn hspace(text: &str) -> bool {
        !text.contains('\n') && text.chars().all(|c| matches!(c, ' ' | '\t' | '\r'))
    }

    let Ok(tokens) = lex(src) else {
        return src.to_string();
    };
    let sig: Vec<usize> = tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            !matches!(
                t.kind,
                TokenKind::Whitespace | TokenKind::Newline | TokenKind::Comment | TokenKind::Eof
            )
        })
        .map(|(i, _)| i)
        .collect();
    // 命中位置：`parts` / `timeout` / `:` 三个连续的有效记号。
    let is_hit = |pos: usize| -> bool {
        let (Some(&a), Some(&b), Some(&c)) = (sig.get(pos), sig.get(pos + 1), sig.get(pos + 2))
        else {
            return false;
        };
        tokens[a].kind == TokenKind::Ident
            && tokens[a].text(src) == "parts"
            && tokens[b].kind == TokenKind::Ident
            && tokens[b].text(src) == "timeout"
            && tokens[c].kind == TokenKind::Punct
            && tokens[c].text(src) == ":"
    };
    if !(0..sig.len()).any(is_hit) {
        return src.to_string();
    }

    let mut out = String::with_capacity(src.len() + 8);
    let mut copied = 0usize;
    for pos in 0..sig.len() {
        if !is_hit(pos) {
            continue;
        }
        let parts = tokens[sig[pos]];
        let timeout = tokens[sig[pos + 1]];
        let colon = tokens[sig[pos + 2]];
        // 上一处命中已经写到这里之后（同一行里出现两次 `parts timeout:`）：
        // 直接跳过，别让切片越界 panic。
        if parts.end < copied {
            continue;
        }
        out.push_str(&src[copied..parts.end]);
        // `parts` 与 `timeout` 之间：同一行压成一个空格；换行 / 注释原样保留。
        let gap = &src[parts.end..timeout.start];
        if hspace(gap) {
            out.push(' ');
        } else {
            out.push_str(gap);
        }
        out.push_str(&src[timeout.start..timeout.end]);
        // `timeout` 与 `:` 之间：同一行的空白删掉（`timeout :` → `timeout:`），
        // 换行 / 注释原样保留（格式化器不合并两行）。
        let colon_gap = &src[timeout.end..colon.start];
        if !hspace(colon_gap) {
            out.push_str(colon_gap);
        }
        out.push(':');
        // `:` 之后：同行有值恰好一个空格；行尾 / 换行不补空格。
        let mut after = colon.end;
        while after < src.len() && matches!(src.as_bytes()[after], b' ' | b'\t') {
            after += 1;
        }
        let next = src[after..].chars().next();
        if !matches!(next, None | Some('\n') | Some('\r')) {
            out.push(' ');
        }
        copied = after;
    }
    if copied < src.len() {
        out.push_str(&src[copied..]);
    }
    out
}

/// 格式化整段源码。
/// 定点规范化 `|>` 两侧的水平空格（ADR 0041 §9）。
///
/// 只碰 `|>` 紧邻的同一行空白：`x|>f` / `x  |>  f` 归一成 `x |> f`；
/// 行首续行缩进与换行形状原样保留。解析 / 糖化 / 调用改写一律不在这里发生。
fn space_pipe_operator(src: &str) -> String {
    use crate::lexer::{lex, TokenKind};

    let Ok(tokens) = lex(src) else { return src.to_string() };
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Punct || &src[token.start..token.end] != "|>" {
            continue;
        }
        // 只有同一行上的空白才算「两侧空格」：换行后的续行缩进归 reindent 管。
        let line_start = src[..token.start].rfind('\n').map(|pos| pos + 1).unwrap_or(0);
        let at_line_start = src[line_start..token.start].trim().is_empty();
        if !at_line_start {
            if let Some(prev) = index.checked_sub(1).and_then(|i| tokens.get(i)) {
                if prev.kind == TokenKind::Whitespace {
                    if !src[prev.start..prev.end].contains('\n') && &src[prev.start..prev.end] != " " {
                        edits.push((prev.start, prev.end, " ".to_string()));
                    }
                } else if !matches!(prev.kind, TokenKind::Newline | TokenKind::Comment | TokenKind::Eof) {
                    edits.push((token.start, token.start, " ".to_string()));
                }
            }
        }
        if let Some(next) = tokens.get(index + 1) {
            if next.kind == TokenKind::Whitespace && !src[next.start..next.end].contains('\n') {
                if &src[next.start..next.end] != " " {
                    edits.push((next.start, next.end, " ".to_string()));
                }
            } else if !matches!(
                next.kind,
                TokenKind::Newline | TokenKind::Comment | TokenKind::Eof
            ) {
                edits.push((token.end, token.end, " ".to_string()));
            }
        }
    }
    if edits.is_empty() {
        return src.to_string();
    }
    edits.sort_by_key(|(start, _, _)| *start);
    let mut out = String::with_capacity(src.len() + edits.len());
    let mut cursor = 0usize;
    for (start, end, text) in edits {
        if start < cursor {
            continue;
        }
        out.push_str(&src[cursor..start]);
        out.push_str(&text);
        cursor = end;
    }
    out.push_str(&src[cursor..]);
    out
}

/// 定点：`extern` / `export` 与紧随其后的 `fn` / `function` 之间恰好一个空格（ADR 0043 D1）。
///
/// 只认**声明位**：修饰符必须是行内第一个 token（前面只有换行），或紧跟 `{` / `}` / `;`。
/// 理由：extern / export 不是保留字（ADR 0043 D1），`let extern = 1` 里的同名变量也会
/// 出现在源码里，不能按文本一刀切。
///
/// 已经是「一个空格」时不改写任何字节，所以幂等；字符串 / 注释天然不受影响
/// （它们是单个 token，里面的空白不参与重排）。
fn space_ffi_modifier(src: &str) -> String {
    use crate::lexer::{lex, TokenKind};
    let Ok(tokens) = lex(src) else {
        return src.to_string();
    };
    // 参与判断的 token 序列：空白与注释跳过。换行保留——它是「行首」的判据。
    let sig: Vec<usize> = tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment | TokenKind::Eof))
        .map(|(i, _)| i)
        .collect();
    let text_of = |index: usize| tokens[sig[index]].text(src);
    // (需要被替换成单个空格的区间起点, 区间终点)
    let mut gaps: Vec<(usize, usize)> = Vec::new();
    for i in 0..sig.len() {
        if !matches!(text_of(i), "extern" | "export") {
            continue;
        }
        let Some(&next) = sig.get(i + 1) else { continue };
        if !matches!(tokens[next].text(src), "fn" | "function") {
            continue;
        }
        let at_decl = match i.checked_sub(1) {
            None => true,
            Some(prev) => {
                let before = &tokens[sig[prev]];
                before.kind == TokenKind::Newline
                    || (before.kind == TokenKind::Punct
                        && matches!(before.text(src), "{" | "}" | ";"))
            }
        };
        if !at_decl {
            continue;
        }
        let gap_start = tokens[sig[i]].end;
        let gap_end = tokens[next].start;
        if gap_end <= gap_start || &src[gap_start..gap_end] == " " {
            continue;
        }
        gaps.push((gap_start, gap_end));
    }
    if gaps.is_empty() {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len());
    let mut copied = 0usize;
    for (start, end) in gaps {
        out.push_str(&src[copied..start]);
        out.push(' ');
        copied = end;
    }
    out.push_str(&src[copied..]);
    out
}
pub fn format_source(src: &str) -> String {
    // 定点：`extern` / `export` 与紧随的 `fn` 之间恰好一个空格（ADR 0043 D1）。
    let src = space_ffi_modifier(src);
    // 定点：`|>` 两侧各一个空格（与 normalize_spacing / LSP 的管道格式一致）。
    let src = space_pipe_operator(&src);
    // 定点：只给 `<=` / `>=` 两侧补空格（默认管线也做运算符合格化，见函数注释）。
    let src = space_comparison_operators(&src);
    // 定点：`then` 两侧各一个空格（表达式层与语句层同一条规则，见 0028「二·补」）。
    let src = space_then_keyword(&src);
    // 定点：`filled with` / `started with` / `ended with` 的空格（0038）。
    // 它必须在 normalize_spacing 之后（--reindent 路径会把 `with [` 吃成 `with[`）。
    let src = space_list_segment_keywords(&src);
    // 定点：分区循环头的 `timeout:` 空格（0031 D6）。只碰「`parts` `timeout` `:`」
    // 这一种搭配，所以既有 `with N parts` 的产物一个字节都不变。
    let src = space_partition_timeout(&src);
    // 先把两种列表字面量定点规范成 0004 的带空格写法：越早做，后面的对齐列
    // 才能按最终宽度计算（否则注释列会短一截）。
    let src = normalize_list_literals(&src);
    // 元组字面量 / 解构模式 `(a, b)`：逗号后一个空格、括号内不留空白、不换行
    // （见 0004「元组」）。调用括号 `f(a, b)` 不动——紧贴前一个值就是调用。
    let src = normalize_tuple_literals(&src);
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

/// 定点规范化方括号字面量的空白：
///
/// - 定长空列表 `[ ... n ]`（0004 第 43-45 行）：括号内只有 `...` 加一个表达式；
/// - 空槽列表 `[ , , ]`（0004 第 46-48 行）：括号内只有逗号，长度由逗号个数决定；
/// - 普通数组 `[1, 2]`：元素之间统一 `, `，方括号内侧不留额外空白；若**首元素或
///   末元素本身是数组字面量**，内侧两侧各留一个空格（`[ [1, 2], [3, 4] ]`），
///   这是刻意与 Prettier 不同的形态。
///
/// 元素表达式按 `normalize_spacing` 同一套 `needs_space` 规则重排空格（不另写一套），
/// 元素内的嵌套列表递归处理；字符串 / 注释 / 反引号 token 原样保留。
/// 跨行片段、下标 / 泛型实参、以及不认识的形状一律整体不动；字符串内部天然
/// 不受影响，因为字符串是单个 token，里面的 `[` `]` 不参与配对。
fn normalize_list_literals(src: &str) -> String {
    use crate::lexer::{lex, TokenKind};

    let Ok(tokens) = lex(src) else {
        return src.to_string();
    };
    // 参与括号配对的 token 下标：空白 / 换行 / 注释全部跳过
    let sig: Vec<usize> = tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            !matches!(
                t.kind,
                TokenKind::Whitespace | TokenKind::Newline | TokenKind::Comment | TokenKind::Eof
            )
        })
        .map(|(i, _)| i)
        .collect();

    let mut out = String::with_capacity(src.len());
    let mut copied = 0usize;
    let mut i = 0usize;
    while i < sig.len() {
        if tokens[sig[i]].text(src) != "[" {
            i += 1;
            continue;
        }
        let open = tokens[sig[i]];
        let Some(close) = matching_bracket(src, &tokens, &sig, i) else {
            i += 1;
            continue;
        };
        let shut = tokens[sig[close]];
        // 跨行片段与下标 / 泛型实参整体保持原样（含嵌套）
        if src[open.end..shut.start].contains('\n') || is_subscript_bracket(src, &tokens, &sig, i) {
            i = close + 1;
            continue;
        }
        match render_group(src, &tokens, &sig[i + 1..close]) {
            Some(rewritten) => {
                out.push_str(&src[copied..open.start]);
                out.push_str(&rewritten);
                copied = shut.end;
            }
            // 不认识的形状整组保持原样
            None => {}
        }
        i = close + 1;
    }
    out.push_str(&src[copied..]);
    out
}

/// 元组字面量 / 解构模式 / **元组类型标注**的定点规范化：`(a,b)` / `( a , b )` → `(a, b)`。
///
/// 类型位置与值位置走同一条 token 级规则（`(Integer,Text)` → `(Integer, Text)`）：
/// 括号前是 `:` 或 `->` 时不是调用括号，照常按元组排版。
///
/// 规则（见 0004「元组」）：
/// - 逗号后恰好一个空格，括号内侧不留空白；
/// - 跨行片段整体不动（元组是单行语法，换行由用户自己负责）；
/// - 没有顶层逗号的 `(expr)` 是**分组**，不是元组，整体不动；
/// - 紧贴前一个值、且前一个值不是关键字的 `(` 是**调用括号**（`f(a, b)`），不动。
///
/// 元素内的空格复用 `render_inline`（与 `normalize_spacing` 同一套 `needs_space`），
/// 元素本身是括号组时递归处理，避免 `((1,2), 3)` 只规范外层。
fn normalize_tuple_literals(src: &str) -> String {
    use crate::lexer::{lex, TokenKind};

    let Ok(tokens) = lex(src) else {
        return src.to_string();
    };
    let sig: Vec<usize> = tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            !matches!(
                t.kind,
                TokenKind::Whitespace | TokenKind::Newline | TokenKind::Comment | TokenKind::Eof
            )
        })
        .map(|(i, _)| i)
        .collect();

    let mut out = String::with_capacity(src.len());
    let mut copied = 0usize;
    let mut i = 0usize;
    while i < sig.len() {
        if tokens[sig[i]].text(src) != "(" {
            i += 1;
            continue;
        }
        let open = tokens[sig[i]];
        let Some(close) = matching_paren(src, &tokens, &sig, i) else {
            i += 1;
            continue;
        };
        let shut = tokens[sig[close]];
        if src[open.end..shut.start].contains('\n') {
            i = close + 1;
            continue;
        }
        if is_call_paren(src, &tokens, &sig, i) {
            // 调用括号**本身**不动，但里面的括号组仍要按元组排版：形参列表正是
            // `fn f(p: (Integer, Text))` 这种形状——元组类型标注落在调用括号里。
            // 只前进一个 token 继续扫描内部，外层括号保持原样。
            i += 1;
            continue;
        }
        match render_tuple_group(src, &tokens, &sig[i + 1..close]) {
            Some(rewritten) => {
                out.push_str(&src[copied..open.start]);
                out.push_str(&rewritten);
                copied = shut.end;
            }
            None => {}
        }
        i = close + 1;
    }
    out.push_str(&src[copied..]);
    out
}

/// `sig[at]` 处的 `(` 配对的 `)` 在 `sig` 里的下标。
fn matching_paren(src: &str, tokens: &[Token], sig: &[usize], at: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (j, &k) in sig.iter().enumerate().skip(at) {
        match tokens[k].text(src) {
            "(" => depth += 1,
            ")" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
    }
    None
}

/// `(` 紧贴前一个值、且前一个值不是关键字 ⇒ 调用括号（`f(a, b)`），不按元组排版。
///
/// 关键字的判定是必要的：`var (a, b)` / `switch (a, b)` 的 `(` 虽然可能紧贴
/// 关键字（`if(a, b)` 这类写法），但那里的括号组是模式 / 元组，不是调用。
fn is_call_paren(src: &str, tokens: &[Token], sig: &[usize], at: usize) -> bool {
    use crate::lexer::TokenKind;

    if at == 0 {
        return false;
    }
    let prev = tokens[sig[at - 1]];
    let text = prev.text(src);
    // 关键字后面一定是元组 / 模式，不是调用（`var (a, b)` / `if (a, b)`）
    if matches!(
        text,
        "let" | "var" | "const" | "return" | "if" | "while" | "for" | "switch" | "when"
            | "then" | "else" | "in" | "assert" | "and" | "or" | "not" | "is" | "by"
    ) {
        return false;
    }
    matches!(
        prev.kind,
        TokenKind::Ident
            | TokenKind::Number
            | TokenKind::Str
            | TokenKind::BytesStr
            | TokenKind::RawStr
            | TokenKind::Backtick
    ) || matches!(text, ")" | "]" | "}")
}

/// 渲染一个完整括号组（含两侧括号）；`inner` 是括号内的有效 token 下标。
/// 返回 `None` 表示不是元组（没有顶层逗号 ⇒ 分组）或形状不认识（保持原样）。
fn render_tuple_group(src: &str, tokens: &[Token], inner: &[usize]) -> Option<String> {
    if inner.is_empty() {
        return None;
    }
    // 按顶层逗号切元素
    let mut elements: Vec<&[usize]> = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (pos, &k) in inner.iter().enumerate() {
        match tokens[k].text(src) {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => {
                if pos == start {
                    return None;
                }
                elements.push(&inner[start..pos]);
                start = pos + 1;
            }
            _ => {}
        }
    }
    // 尾随逗号 `(1, 2,)` 还没定义语义，整体保持原样
    if start == inner.len() {
        return None;
    }
    elements.push(&inner[start..]);
    // 没有顶层逗号 ⇒ 普通分组 `(expr)`
    if elements.len() < 2 {
        return None;
    }
    let mut rendered = Vec::with_capacity(elements.len());
    for element in &elements {
        rendered.push(render_tuple_element(src, tokens, element)?);
    }
    Some(format!("({})", rendered.join(", ")))
}

/// 渲染一个元组元素：本身是括号组就递归，否则按 `needs_space` 归一。
fn render_tuple_element(src: &str, tokens: &[Token], element: &[usize]) -> Option<String> {
    if tokens[element[0]].text(src) == "(" {
        let close = matching_paren(src, tokens, element, 0)?;
        if close + 1 == element.len() {
            if let Some(inner) = render_tuple_group(src, tokens, &element[1..close]) {
                return Some(inner);
            }
        }
    }
    Some(render_inline(src, tokens, element))
}

/// 找到 `sig[at]` 处的 `[` 所配对的 `]` 在 `sig` 里的下标。
fn matching_bracket(src: &str, tokens: &[Token], sig: &[usize], at: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (j, &k) in sig.iter().enumerate().skip(at) {
        match tokens[k].text(src) {
            "[" => depth += 1,
            "]" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
    }
    None
}

/// `[` 是否紧贴前一个值（`xs[i]` / `List[Integer]`）：那样它是下标或泛型实参，
/// 不是列表字面量，不能按数组排版。
fn is_subscript_bracket(src: &str, tokens: &[Token], sig: &[usize], at: usize) -> bool {
    if at == 0 {
        return false;
    }
    let prev = tokens[sig[at - 1]];
    let open = tokens[sig[at]];
    if prev.end != open.start {
        return false;
    }
    matches!(
        prev.kind,
        crate::lexer::TokenKind::Ident
            | crate::lexer::TokenKind::Number
            | crate::lexer::TokenKind::Str
            // `b"…"` 也是值：它后面紧跟的 `[` 同样是下标，不是泛型
            | crate::lexer::TokenKind::BytesStr
            | crate::lexer::TokenKind::RawStr
            | crate::lexer::TokenKind::Backtick
    ) || matches!(prev.text(src), "]" | ")" | "}")
}

/// 渲染一个完整的方括号组（含两侧括号）；`inner` 是括号内的有效 token 下标。
/// 返回 `None` 表示不是可规范的形状（保持原样）。
fn render_group(src: &str, tokens: &[Token], inner: &[usize]) -> Option<String> {
    if inner.is_empty() {
        return Some("[]".to_string());
    }
    if tokens[inner[0]].text(src) == "..." {
        return render_sized_list(src, tokens, inner);
    }
    if inner.iter().all(|&k| tokens[k].text(src) == ",") {
        // 空槽列表：逗号个数决定长度
        return Some(format!("[ {}{} ]", ", ".repeat(inner.len() - 1), ","));
    }
    // 普通数组：按顶层逗号切元素；空槽（`[1, , 2]`）与尾随逗号不插手
    let mut elements: Vec<&[usize]> = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (pos, &k) in inner.iter().enumerate() {
        match tokens[k].text(src) {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => {
                if pos == start {
                    return None;
                }
                elements.push(&inner[start..pos]);
                start = pos + 1;
            }
            _ => {}
        }
    }
    if start == inner.len() {
        return None;
    }
    elements.push(&inner[start..]);

    let mut rendered = Vec::with_capacity(elements.len());
    for element in &elements {
        rendered.push(render_element(src, tokens, element)?);
    }
    // 首元素或末元素本身是列表：内侧两侧都留一个空格（对称）
    let spaced = is_whole_list(src, tokens, elements[0])
        || is_whole_list(src, tokens, *elements.last()?);
    let joined = rendered.join(", ");
    Some(if spaced {
        format!("[ {joined} ]")
    } else {
        format!("[{joined}]")
    })
}

/// 定长空列表 `[ ... n ]`：`...` 之后恰好一个表达式，顶层不允许逗号。
fn render_sized_list(src: &str, tokens: &[Token], inner: &[usize]) -> Option<String> {
    if inner.len() < 2 {
        return None;
    }
    let mut depth = 0i32;
    for &k in inner {
        match tokens[k].text(src) {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => return None,
            _ => {}
        }
        if depth < 0 {
            return None;
        }
    }
    if depth != 0 {
        return None;
    }
    let expr_start = tokens[inner[1]].start;
    let expr_end = tokens[*inner.last()?].end;
    Some(format!("[ ... {} ]", &src[expr_start..expr_end]))
}

/// 渲染一个数组元素：本身是列表就递归，否则按 `needs_space` 归一空格。
fn render_element(src: &str, tokens: &[Token], element: &[usize]) -> Option<String> {
    if is_whole_list(src, tokens, element) {
        return render_group(src, tokens, &element[1..element.len() - 1]);
    }
    Some(render_inline(src, tokens, element))
}

/// 对一串单行 token 归一空格。规则与 `normalize_spacing` 共用 `needs_space`，
/// 只是不带行首缩进与换行处理；嵌套的方括号字面量递归交给 `render_group`。
fn render_inline(src: &str, tokens: &[Token], sig: &[usize]) -> String {
    let mut out = String::new();
    let mut prev: Option<String> = None;
    let mut prev_unary = false;
    let mut prev_end: Option<usize> = None;
    // 与 normalize_spacing 一致：括号组内部是否留了空格
    let mut open_spaced: Vec<Option<bool>> = Vec::new();

    let mut i = 0usize;
    while i < sig.len() {
        let token = tokens[sig[i]];
        let text = token.text(src);
        // 嵌套列表：先递归渲染，再当作一个整体（相当于一个 `]` 之后的 token）
        let mut group: Option<String> = None;
        let mut next = i + 1;
        if text == "[" && !is_subscript_bracket(src, tokens, sig, i) {
            if let Some(close) = matching_bracket(src, tokens, sig, i) {
                if let Some(rendered) = render_group(src, tokens, &sig[i + 1..close]) {
                    group = Some(rendered);
                    next = close + 1;
                }
            }
        }
        let had_space = prev_end.is_some_and(|end| end < token.start);
        let mut space = needs_space(prev.as_deref(), text, had_space, prev_unary);
        if group.is_none() {
            if matches!(text, ")" | "]") {
                if let Some(style) = open_spaced.pop() {
                    space = had_space && style == Some(true);
                }
            } else if text == "}" {
                open_spaced.pop();
            }
        }
        if space && !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        match &group {
            Some(rendered) => out.push_str(rendered),
            None => out.push_str(text),
        }
        if let Some(slot) = open_spaced.last_mut() {
            if slot.is_none() {
                *slot = Some(space);
            }
        }
        if group.is_none() && matches!(text, "(" | "[" | "{") {
            open_spaced.push(None);
        }
        prev_unary = is_unary_sign(text, prev.as_deref());
        prev_end = Some(if group.is_some() {
            tokens[sig[next - 1]].end
        } else {
            token.end
        });
        prev = Some(if group.is_some() {
            "]".to_string()
        } else {
            text.to_string()
        });
        i = next;
    }
    out
}

/// 这串 token 是否恰好是一个方括号字面量（无前后缀）。
fn is_whole_list(src: &str, tokens: &[Token], element: &[usize]) -> bool {
    if element.len() < 2 || tokens[element[0]].text(src) != "[" {
        return false;
    }
    let mut depth = 0i32;
    for (pos, &k) in element.iter().enumerate() {
        match tokens[k].text(src) {
            "[" => depth += 1,
            "]" => {
                depth -= 1;
                if depth == 0 {
                    return pos + 1 == element.len();
                }
            }
            _ => {}
        }
    }
    false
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

    /// 0004：`for` / `while` 后单语句可省大括号，重排缩进时体要多缩进一级；
    /// 只有一行体时也不得影响后续行。
    #[test]
    fn braceless_loop_body_is_indented_one_level() {
        assert_eq!(
            reindent("for i in 1...n\nparent[i] = i\n"),
            "for i in 1...n\n    parent[i] = i\n"
        );
        assert_eq!(
            reindent("while n > 0\nprint(n)\nprint(0)\n"),
            "while n > 0\n    print(n)\nprint(0)\n"
        );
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
/// 比较（== != <= >=）、逻辑词；`<` `>` 因与泛型同形，保持原样
/// （`<=` / `>=` 是单一 token，不存在泛型歧义，故一并归一）。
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
    // 每个未闭合括号组内部是否"留了空格"（`[ ... n ]` 为 `Some(true)`，
    // `print(x)` 为 `Some(false)`，刚开括号尚未见到内容时为 `None`）。
    //
    // 右括号 `)` / `]` 只有在"留空格"的组里才保留自己的前置空格：这样既保住
    // `[ ... n ]`，又不会把 `print ( x )` 变成 `print(x )`。
    let mut open_spaced: Vec<Option<bool>> = Vec::new();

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
                let mut space = needs_space(prev_before, text, pending_space, prev_unary);
                // 右括号前的空格保守保留：只认"组内本身留了空格"的写法（保守优先）。
                if matches!(text, ")" | "]") {
                    if let Some(style) = open_spaced.pop() {
                        space = pending_space && style == Some(true);
                    }
                } else if text == "}" {
                    open_spaced.pop();
                }
                if space && !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
                out.push_str(text);
                // 记录外层括号组"第一个内容 token 前是否留了空格"。
                if let Some(slot) = open_spaced.last_mut() {
                    if slot.is_none() {
                        *slot = Some(space);
                    }
                }
                if matches!(text, "(" | "[" | "{") {
                    open_spaced.push(None);
                }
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
            | "*" | "/" | "%" | "**" | "==" | "!=" | "<=" | ">=" | "and" | "or" | "is" | "not"
            | "by"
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
    // 区间（1...9、0..n）与定长列表标记（[ ... n ]）共用 `...` / `..`：
    // 两侧一律保持原有空白——既不给 1...9 加空格，也不删 [ ... n ] 里的空格。
    if matches!(current, "..." | "..") || matches!(prev, "..." | "..") {
        return had_space;
    }
    // 逗号前的空白同样保留原文：[ , , ] 有空格就留着，print(a, b) 没有就不加。
    if current == "," {
        return had_space;
    }
    // 这些记号前不加空格（右括号另见 normalize_spacing 里的"括号组风格"判定）
    if matches!(current, ")" | "]" | "}" | "." | "?." | ":" | "?") {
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

    /// `else if` 必须原样保留成 `} else if … {`，**不能**改写成 `} else {\n if …`。
    ///
    /// 这正是「AST 里保留 If 节点、不展开成嵌套块」的理由：格式化不得改变代码形状。
    /// （展开方案下这里会得到嵌套形态，用户写一次、格式化一次就变形。）
    #[test]
    fn else_if_keeps_its_shape() {
        let src = "fn f(a: Integer) -> Integer {\nif a == 1 {\n1\n} else if a == 2 {\n2\n} else {\n3\n}\n}\n";
        let once = format_source(&normalize_spacing(&reindent(src)));
        assert_eq!(
            once,
            "fn f(a: Integer) -> Integer {\n    if a == 1 {\n        1\n    } else if a == 2 {\n        2\n    } else {\n        3\n    }\n}\n"
        );
        let twice = format_source(&normalize_spacing(&reindent(&once)));
        assert_eq!(twice, once, "else if 的格式化必须幂等");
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

    /// `<=` / `>=` 是单一 token，与泛型无歧义，两侧必须各留一个空格。
    #[test]
    fn comparison_operators_are_spaced() {
        assert_eq!(normalize_spacing("let a = x<=y\n"), "let a = x <= y\n");
        assert_eq!(normalize_spacing("let b = x >=y\n"), "let b = x >= y\n");
        assert_eq!(
            normalize_spacing("while primes[j] * i <=n {\n}\n"),
            "while primes[j] * i <= n {\n}\n"
        );
        // 完整管线（与 LSP / corpus 一致）= reindent → normalize_spacing → format_source
        assert_eq!(
            format_source(&normalize_spacing(&reindent("while primes[j] * i <=n {\n}\n"))),
            "while primes[j] * i <= n {\n}\n"
        );
    }

    /// 默认管线（不含 `normalize_spacing`）：`format_source` 自己就要把 `<=` / `>=` 归一。
    /// 编辑器、`format --stdin`、`format --check` 都走这里。
    #[test]
    fn default_pipeline_spaces_comparisons() {
        assert_eq!(format_source("let a = x<=y\n"), "let a = x <= y\n");
        assert_eq!(format_source("let b = x >=y\n"), "let b = x >= y\n");
        assert_eq!(
            format_source("while primes[j] * i <=n {\n}\n"),
            "while primes[j] * i <= n {\n}\n"
        );
        // 列表内部同样归一
        assert_eq!(format_source("let xs = [a<=b, c]\n"), "let xs = [a <= b, c]\n");
    }

    /// 0031 D6：分区循环头 `timeout:` 的空格。
    ///
    /// 三条都要成立：`parts` 与 `timeout` 之间恰好一个空格、`timeout` 与 `:` 紧贴、
    /// `:` 之后同行恰好一个空格；而**既有 `with N parts` 的产物逐字节不变**。
    #[test]
    fn partition_timeout_gets_canonical_spacing() {
        for (src, want) in [
            (
                "for i, x in [1, 2] with 2 parts   timeout :Duration.seconds(1) {
    print(x)
}
",
                "for i, x in [1, 2] with 2 parts timeout: Duration.seconds(1) {
    print(x)
}
",
            ),
            (
                "for i, x in E with 4 parts timeout:Duration.seconds(2) {
}
",
                "for i, x in E with 4 parts timeout: Duration.seconds(2) {
}
",
            ),
            // 已经规范的输入不变（幂等的前提）。
            (
                "for i, x in E with 4 parts timeout: Duration.seconds(2) {
}
",
                "for i, x in E with 4 parts timeout: Duration.seconds(2) {
}
",
            ),
            // 不带 timeout 的循环头：一个字节都不重写。
            (
                "for i, x in E with 4 parts {
    print(i)
}
",
                "for i, x in E with 4 parts {
    print(i)
}
",
            ),
        ] {
            let once = format_source(src);
            assert_eq!(once, want, "输入 {src:?}");
            assert_eq!(format_source(&once), once, "格式化必须幂等：{src:?}");
        }
    }

    /// `timeout:` 后换行时不把两行合并（与 `then` / 段修饰符同一条约束）。
    #[test]
    fn partition_timeout_keeps_line_breaks() {
        let src = "for i, x in E with 4 parts timeout:
    Duration.seconds(2) {
}
";
        assert_eq!(format_source(src), src);
    }

    /// A 方案的核心边界：只补 `<=` / `>=` 的空格，其余字节一律原样。
    #[test]
    fn default_pipeline_leaves_other_bytes_intact() {
        let src = "import { read, write, exists } from @std/core/io\n\
                   if !condition { body }\n\
                   let m: List<Integer> = xs\n";
        assert_eq!(format_source(src), src);
    }

    /// 默认管线的比较运算符空格归一必须幂等（两遍字节相同）。
    #[test]
    fn default_pipeline_comparison_is_idempotent() {
        let samples = [
            "let a = x<=y\n",
            "let b = x >=y\n",
            "while primes[j] * i <=n {\n}\n",
            "let xs = [a<=b, c]\n",
        ];
        for src in samples {
            let once = format_source(src);
            assert_eq!(format_source(&once), once, "not idempotent for {src:?}");
        }
    }

    // ---- 元组（0004「元组」）：逗号后一个空格、括号内不留空白、不换行 ----

    #[test]
    fn tuple_literals_get_one_space_after_each_comma() {
        assert_eq!(format_source("let t = (1,2)\n"), "let t = (1, 2)\n");
        assert_eq!(format_source("let t = ( 1 , 2 )\n"), "let t = (1, 2)\n");
        assert_eq!(
            format_source("let t = (\"a\",true)\n"),
            "let t = (\"a\", true)\n"
        );
        // 嵌套元组逐层规范
        assert_eq!(
            format_source("let t = ((1,2),3)\n"),
            "let t = ((1, 2), 3)\n"
        );
    }

    /// 解构模式与元组字面量同一条规则：`var (a,b)` → `var (a, b)`。
    #[test]
    fn destructuring_patterns_are_formatted_like_tuples() {
        assert_eq!(
            format_source("var (a,b) = (1,2)\n"),
            "var (a, b) = (1, 2)\n"
        );
        assert_eq!(
            format_source("let ( x ,y ) = (1,2)\n"),
            "let (x, y) = (1, 2)\n"
        );
        // 嵌套解构
        assert_eq!(
            format_source("var (a,(b,c)) = (1,(2,3))\n"),
            "var (a, (b, c)) = (1, (2, 3))\n"
        );
    }

    /// 不归一的形状：调用括号、普通分组、跨行元组。
    #[test]
    fn tuple_formatting_leaves_calls_groups_and_multiline_alone() {
        // 调用括号不动（`f(a, b)` 本来就有空格，`f(a,b)` 不归这里是另一条规则）
        assert_eq!(format_source("let t = f(1,2)\n"), "let t = f(1,2)\n");
        // 没有顶层逗号 ⇒ 分组
        assert_eq!(format_source("let t = ( 1 + 2 )\n"), "let t = ( 1 + 2 )\n");
        // 跨行元组整体不动
        assert_eq!(
            format_source("let t = (1,\n2)\n"),
            "let t = (1,\n2)\n"
        );
    }

    /// 类型位置的元组（列表中只说「元组字面量 / 解构模式」，类型标注同一条规则）：
    /// `(Integer,Text)` → `(Integer, Text)`，与元组值同一套空格规则。
    ///
    /// 单元素 `(A,)` 是分组（与元组值的现状一致），尾随逗号不归一、保持原样。
    #[test]
    fn tuple_type_annotations_get_the_same_spacing() {
        assert_eq!(
            format_source("let t: (Integer,Text) = (1,\"a\")\n"),
            "let t: (Integer, Text) = (1, \"a\")\n"
        );
        assert_eq!(
            format_source("fn f(p: ( Integer , Text )) -> (Integer,Text) => (1,\"a\")\n"),
            "fn f(p: (Integer, Text)) -> (Integer, Text) => (1, \"a\")\n"
        );
        // 单元素 / 空元组：括号里没有顶层逗号就是分组，不动
        assert_eq!(format_source("let t: (Integer,) = 1\n"), "let t: (Integer,) = 1\n");
        assert_eq!(format_source("let u: () = ()\n"), "let u: () = ()\n");
        // 幂等
        let once = format_source("let t: (Integer,Text) = (1,\"a\")\n");
        assert_eq!(format_source(&once), once);
    }

    #[test]
    fn tuple_formatting_is_idempotent() {
        for src in ["var (a,b) = (1,2)\n", "let t = ((1,2),3)\n", "let t = ( 1 , 2 )\n"] {
            let once = format_source(src);
            assert_eq!(format_source(&once), once, "not idempotent for {src:?}");
        }
    }

    /// 反例：`<` / `>` 与泛型同形，不能跟着归一成 `List < Integer >`。
    #[test]
    fn generic_angle_brackets_are_left_alone() {
        assert_eq!(
            normalize_spacing("let m: List<Integer> = xs\n"),
            "let m: List<Integer> = xs\n"
        );
        assert_eq!(
            format_source(&normalize_spacing(&reindent("let m: List<Integer> = xs\n"))),
            "let m: List<Integer> = xs\n"
        );
    }

    /// 比较运算符的空格归一必须幂等（跑完整管线，与 LSP / corpus 一致）。
    #[test]
    fn comparison_spacing_is_idempotent() {
        fn canonical(src: &str) -> String {
            format_source(&normalize_spacing(&reindent(src)))
        }
        let samples = [
            "let a = x<=y\n",
            "let b = x >=y\n",
            "while primes[j] * i <=n {\n}\n",
        ];
        for src in samples {
            let once = canonical(src);
            assert_eq!(canonical(&once), once, "not idempotent for {src:?}");
        }
    }

    /// 逻辑非是词形运算符，两侧都要空格，不能粘成 `isnot`。
    #[test]
    fn word_operators_keep_both_sides_spaced() {
        assert_eq!(normalize_spacing("let z = not x\n"), "let z = not x\n");
        assert_eq!(normalize_spacing("let w = x is not null\n"), "let w = x is not null\n");
    }

    /// 0004：`...` / `..` 两侧一律保持原有空白——不给 `1...n` 加空格，
    /// 也不删 `[ ... n ]` 里的空格。
    #[test]
    fn range_and_sized_list_dots_keep_original_spaces() {
        assert_eq!(normalize_spacing("let x = 1...n\n"), "let x = 1...n\n");
        assert_eq!(normalize_spacing("let x = 1 ... n\n"), "let x = 1 ... n\n");
        assert_eq!(normalize_spacing("let x = 1..n\n"), "let x = 1..n\n");
        assert_eq!(normalize_spacing("let a = [ ... n ]\n"), "let a = [ ... n ]\n");
    }

    /// 右括号与逗号保留原有前置空格：`[ , , ]` / `[ ... n ]` 有空格就留着，
    /// `print(a, b)` 原本紧贴就不加——也绝不能变成 `print(a, b )`。
    #[test]
    fn closers_and_commas_keep_leading_space() {
        assert_eq!(normalize_spacing("let a = [ ... n ]\n"), "let a = [ ... n ]\n");
        assert_eq!(normalize_spacing("let b = [ , , ]\n"), "let b = [ , , ]\n");
        assert_eq!(normalize_spacing("print(a, b)\n"), "print(a, b)\n");
        assert_eq!(normalize_spacing("print ( x )\n"), "print(x)\n");
    }

    /// 默认管线：把两种特殊列表字面量与普通数组都规范成约定写法，并保持幂等。
    #[test]
    /// 段修饰符（0038）的空格：三个固定搭配都是「词 + with + 值」各一个空格。
    #[test]
    fn list_segment_modifiers_get_exactly_one_space() {
        assert_eq!(
            format_source("let a = [ ... 5 ]  started   with[1, 2]   ended  with[3, 4]\n"),
            "let a = [ ... 5 ] started with [1, 2] ended with [3, 4]\n"
        );
        assert_eq!(
            format_source("let e = [ ... 7 ] filled  with 0 started with [1] ended with [2]\n"),
            "let e = [ ... 7 ] filled with 0 started with [1] ended with [2]\n"
        );
        // 幂等：格式化第二遍不能再变。
        let once = format_source("let e = [ ... 7 ] filled with 0 started with [1]\n");
        assert_eq!(format_source(&once), once);
    }

    /// 顺序是语义的一部分：格式化器**不重排、不去重**修饰符，只规范空白。
    ///
    /// 这条守的是 0038 修订后的模型：`filled with 0 started with [1] started with [2]`
    /// 是「按顺序写入、后者覆盖」，把三个修饰符排成固定次序（或删掉重复项）会
    /// 静默改变结果——格式化器绝不能做那种「整理」。
    #[test]
    fn list_segment_modifier_order_is_preserved() {
        for src in [
            "let e = [ ... 5 ] filled with 0 started with [1, 2, 3] started with [4, 5]\n",
            "let e = [ ... 5 ] started with [1] filled with 0 ended with [2]\n",
            "let e = [ ... 5 ] ended with [1] ended with [2] started with [3]\n",
            "let e = [ ... 5 ]   started  with[1]  ended with[2]  started with[3]\n",
        ] {
            let once = format_source(src);
            assert_eq!(once, format_source(&once), "格式化必须幂等：{src:?} → {once:?}");
            // 去掉空白后必须与输入完全同序（含重复项）。
            let squeeze = |text: &str| text.chars().filter(|c| !c.is_whitespace()).collect::<String>();
            assert_eq!(squeeze(&once), squeeze(src), "格式化重排了修饰符：{src:?} → {once:?}");
        }
    }

    /// 跨行的修饰符不把两行合并（与 then 同一条约束）。
    #[test]
    fn list_segment_modifiers_keep_line_breaks() {
        assert_eq!(
            format_source("let a = [ ... 3 ] filled\n    with 0\n"),
            "let a = [ ... 3 ] filled\n    with 0\n"
        );
    }

    fn default_pipeline_normalizes_list_literals() {
        let cases = [
            // 定长空列表 / 空槽列表（0004 第 43-48 行）
            ("let a = [...n]\n", "let a = [ ... n ]\n"),
            ("let a = [ ...n]\n", "let a = [ ... n ]\n"),
            ("let a = [... n ]\n", "let a = [ ... n ]\n"),
            ("let a = [  ...  n  ]\n", "let a = [ ... n ]\n"),
            ("let a = [... f(x)]\n", "let a = [ ... f(x) ]\n"),
            ("let b = [,,]\n", "let b = [ , , ]\n"),
            ("let b = [, ,]\n", "let b = [ , , ]\n"),
            ("let b = [ ,, ]\n", "let b = [ , , ]\n"),
            ("let a = [ ... n ]\n", "let a = [ ... n ]\n"),
            ("let b = [ , , ]\n", "let b = [ , , ]\n"),
            // 普通数组：元素之间统一 ", "，内侧不留多余空白
            ("let a = [1,1]\n", "let a = [1, 1]\n"),
            ("let a = [ 1 , 2 ]\n", "let a = [1, 2]\n"),
            ("let a = [1,2,3]\n", "let a = [1, 2, 3]\n"),
            ("let a = [1]\n", "let a = [1]\n"),
            ("let a = []\n", "let a = []\n"),
            ("let a = [1, 2]\n", "let a = [1, 2]\n"),
            // 首 / 末元素是列表：内侧两侧各留一个空格（对称）
            ("let a = [ [1,2] , [3,4] ]\n", "let a = [ [1, 2], [3, 4] ]\n"),
            ("let a = [[1,2],[3,4]]\n", "let a = [ [1, 2], [3, 4] ]\n"),
            ("let a = [[[1]]]\n", "let a = [ [ [1] ] ]\n"),
            // 元素表达式按 needs_space 归一
            ("let a = [a+b,c]\n", "let a = [a + b, c]\n"),
            ("let a = [a+ b ,c ]\n", "let a = [a + b, c]\n"),
            ("let a = [x*2, y]\n", "let a = [x * 2, y]\n"),
            ("let a = [o => o.total, f(x)]\n", "let a = [o => o.total, f(x)]\n"),
            ("let a = [[a+ b, c], [d*2]]\n", "let a = [ [a + b, c], [d * 2] ]\n"),
        ];
        for (src, want) in cases {
            let once = format_source(src);
            assert_eq!(once, want, "输入 {src:?}");
            assert_eq!(format_source(&once), once, "幂等失败：{src:?}");
        }
    }

    /// `y-1` 在词法上是**一个标识符**（0004：两侧无空白的连字符整体算标识符，
    /// 见 `lexer::hyphen_is_part_of_ident`），所以元素归一只会得到 `x * 2`，
    /// 不会把 `y-1` 拆成 `y - 1`。
    #[test]
    fn element_hyphen_stays_one_identifier() {
        assert_eq!(format_source("let a = [x*2, y-1]\n"), "let a = [x * 2, y-1]\n");
    }

    /// 反例：已规范的普通列表、字符串内容、跨行列表、下标、两种特殊形态都不许动。
    #[test]
    fn default_pipeline_leaves_untouchable_forms_alone() {
        for src in [
            "let a = [a, b, c]\n",
            "print(\"[a+b, c]\")\n",
            "print(\"[...n]\")\n",
            "print(\"[,,]\")\n",
            "let y = xs[0]\n",
            "let y = xs[ 0 ]\n",
        ] {
            assert_eq!(format_source(src), src, "不该改：{src:?}");
        }
        // 跨行列表整体保持原样（含嵌套），corpus 的 `test "..." for [` 就是这种写法
        for src in [
            "let a = [\n    1,\n    2,\n]\n",
            "let a = [[1,2],\n    [3,4]]\n",
            "test \"t\" for [\n    (items: [], total: 0),\n] {\n}\n",
        ] {
            assert_eq!(normalize_list_literals(src), src, "跨行不该改：{src:?}");
        }
    }

    /// `then` 两侧各一个空格，表达式层与语句层同一套规则（0028「二·补」）。
    #[test]
    fn then_gets_exactly_one_space_on_both_sides() {
        assert_eq!(format_source("print(1 then  2)\n"), "print(1 then 2)\n");
        assert_eq!(format_source("print((a)then b)\n"), "print((a) then b)\n");
        // 语句层序列器也照同样规则
        assert_eq!(
            format_source("var n = 1 then while n < 3 { n += 1 }\n"),
            "var n = 1 then while n < 3 { n += 1 }\n"
        );
        // 跨行的一侧保留换行，不制造行尾空格
        assert_eq!(format_source("if a then\n    b\n"), "if a then\n    b\n");
    }

    /// 区间运算符不能被当作普通二元运算符加空格。
    #[test]
    fn default_pipeline_keeps_range_operator_tight() {
        assert_eq!(format_source("let x = 1...n\n"), "let x = 1...n\n");
        assert_eq!(normalize_spacing("for i in 1...n\n"), "for i in 1...n\n");
    }

    // ---- `|>` 管道（ADR 0041 §9）：两侧空格、续行缩进、幂等、不改写 ----

    #[test]
    fn pipe_gets_spaces_on_both_sides() {
        assert_eq!(normalize_spacing("print(5|>twice)\n"), "print(5 |> twice)\n");
        assert_eq!(
            normalize_spacing("print(a|>f(1,2)|>g)\n"),
            "print(a |> f(1, 2) |> g)\n"
        );
    }

    #[test]
    fn pipe_continuation_keeps_user_shape_and_indents() {
        let src = "let v = 1\n|> twice\n|> add(2)\nprint(v)\n";
        let once = format_source(&normalize_spacing(&reindent(src)));
        assert_eq!(
            once,
            "let v = 1\n    |> twice\n    |> add(2)\nprint(v)\n"
        );
        let twice = format_source(&normalize_spacing(&reindent(&once)));
        assert_eq!(twice, once, "管道续行的格式化必须幂等");
        // 单行写法仍然是单行，不拆链也不改写成普通调用。
        let flat = format_source(&normalize_spacing(&reindent("print(5|>twice|>add(1))\n")));
        assert_eq!(flat, "print(5 |> twice |> add(1))\n");
        assert!(!flat.contains("twice(") && !flat.contains("add(5"), "formatter 不得把 |> 改写成普通调用：{flat:?}");
    }

    /// 默认 CLI 文件路径（`format --stdout` / `--write`）也必须归一 `|>` 两侧空格；
    /// 归一只是空白，不改写糖化后的调用，也不动续行缩进。
    #[test]
    fn default_format_normalizes_pipe_spacing_only() {
        assert_eq!(
            format_source("print(5|>Math.abs)\n"),
            "print(5 |> Math.abs)\n"
        );
        assert_eq!(
            format_source("print(5   |>   Math.abs)\n"),
            "print(5 |> Math.abs)\n"
        );
        let continuation = "let v = 1\n    |> twice\n    |> add(2)\n";
        assert_eq!(format_source(continuation), continuation);
        let out = format_source("print(5|>Math.abs)\n");
        assert!(!out.contains("Math.abs(5)"), "格式器不得输出糖化后的普通调用：{out:?}");
    }
}
