//! 词法器（M1）。
//!
//! 设计约束来自 `docs/decisions/0004-syntax-baseline.md`：
//! - 标识符允许连字符，且 `x-1` 这类"两侧无空白"的形式整体算标识符；
//! - 反引号是词法逃逸，内部按最宽松规则整体取词；
//! - 运算符按最长匹配（`?` 与 `?.`、`..` 与 `...`、`**` 等）。
//!
//! 词法器是**无损**的：所有 token 的原文拼接起来必须等于输入。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Whitespace,
    Newline,
    Comment,
    Ident,
    Number,
    Str,
    RawStr,
    /// `b"..."` 字节串字面量（ADR 0044 D2：无插值、无多行）。
    BytesStr,
    Backtick,
    Punct,
    Eof,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub start: usize,
    pub end: usize,
}

impl Token {
    pub fn text<'a>(&self, src: &'a str) -> &'a str {
        &src[self.start..self.end]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexError {
    pub start: usize,
    pub message: String,
}

/// 多字符运算符，按长度降序尝试。
const PUNCTUATION: &[&str] = &[
    "$$",
    "<<", ">>",
    "...", "..", "?.", "??", "|>", "=>", "->", "**", "==", "!=", "<=", ">=", "+=", "-=", "*=",
    "/=", "%=", "::", "&&", "||", "<-", "+", "-", "*", "/", "%", "=", "<", ">", "!", "?", ":", ";",
    ",", ".", "(", ")", "[", "]", "{", "}", "@", "#", "|", "&", "^", "~", "$",
];

pub fn lex(src: &str) -> Result<Vec<Token>, LexError> {
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let mut lexer = Lexer {
        chars: &chars,
        i: 0,
        end_of_input: src.len(),
        tokens: Vec::new(),
    };
    lexer.run()?;
    Ok(lexer.tokens)
}

struct Lexer<'a> {
    chars: &'a [(usize, char)],
    i: usize,
    end_of_input: usize,
    tokens: Vec<Token>,
}

impl<'a> Lexer<'a> {
    fn at(&self, n: usize) -> Option<char> {
        self.chars.get(n).map(|(_, c)| *c)
    }

    fn pos(&self) -> usize {
        match self.chars.get(self.i) {
            Some((b, _)) => *b,
            None => self.end_of_input,
        }
    }

    fn emit(&mut self, kind: TokenKind, start: usize) {
        let end = self.pos();
        self.tokens.push(Token { kind, start, end });
    }

    fn run(&mut self) -> Result<(), LexError> {
        while self.i < self.chars.len() {
            let start = self.pos();
            let c = self.chars[self.i].1;
            match c {
                '\n' => {
                    self.i += 1;
                    self.emit(TokenKind::Newline, start);
                }
                // U+FEFF（BOM）出现在文件头时是编码标记，出现在别处是零宽空格：
                // 两种情况都当空白，既不进入语法，也不破坏 CST 往返。
                ' ' | '\t' | '\r' | '\u{feff}' => {
                    while matches!(
                        self.at(self.i),
                        Some(' ') | Some('\t') | Some('\r') | Some('\u{feff}')
                    ) {
                        self.i += 1;
                    }
                    self.emit(TokenKind::Whitespace, start);
                }
                '/' if self.at(self.i + 1) == Some('/') => {
                    while self.at(self.i).is_some_and(|c| c != '\n') {
                        self.i += 1;
                    }
                    self.emit(TokenKind::Comment, start);
                }
                '/' if self.at(self.i + 1) == Some('*') => {
                    self.i += 2;
                    loop {
                        match self.at(self.i) {
                            None => {
                                return Err(LexError {
                                    start,
                                    message: "块注释未闭合".into(),
                                });
                            }
                            Some('*') if self.at(self.i + 1) == Some('/') => {
                                self.i += 2;
                                break;
                            }
                            Some(_) => self.i += 1,
                        }
                    }
                    self.emit(TokenKind::Comment, start);
                }
                'r' if self.at(self.i + 1) == Some('"') || self.at(self.i + 1) == Some('#') => {
                    if !self.raw_string(start)? {
                        self.ident(start);
                    }
                }
                // `b"..."`：字节串字面量（ADR 0044 D2）。`b` 单独出现仍是标识符——
                // 只有**紧邻**一个双引号时才是字节串，于是 `b` / `b.x` / `b 1` 不受影响。
                'b' if self.at(self.i + 1) == Some('"') => self.bytes_string(start)?,
                '"' => self.string(start)?,
                '`' => self.backtick(start)?,
                c if c.is_ascii_digit() => self.number(start),
                c if c.is_alphabetic() || c == '_' => self.ident(start),
                _ => self.punct(start),
            }
        }
        let end = self.end_of_input;
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            start: end,
            end,
        });
        Ok(())
    }

    /// 原始字符串：r"..." 或 r#"..."#。内部一律不转义。
    ///
    /// 返回 false 表示不是原始字符串（例如 r 后面跟的是标识符），交由 ident 处理。
    fn raw_string(&mut self, start: usize) -> Result<bool, LexError> {
        let mut hashes = 0usize;
        let mut cursor = self.i + 1;
        while self.at(cursor) == Some('#') {
            hashes += 1;
            cursor += 1;
        }
        if self.at(cursor) != Some('"') {
            return Ok(false);
        }
        cursor += 1;
        loop {
            let Some(c) = self.at(cursor) else {
                return Err(LexError {
                    start,
                    message: "原始字符串未闭合".into(),
                });
            };
            if c == '"' {
                let mut close = 0usize;
                while close < hashes && self.at(cursor + 1 + close) == Some('#') {
                    close += 1;
                }
                if close == hashes {
                    cursor += 1 + hashes;
                    self.i = cursor;
                    self.emit(TokenKind::RawStr, start);
                    return Ok(true);
                }
            }
            cursor += 1;
        }
    }

    fn string(&mut self, start: usize) -> Result<(), LexError> {
        let triple = self.at(self.i + 1) == Some('"') && self.at(self.i + 2) == Some('"');
        if triple {
            self.i += 3;
            loop {
                if self.at(self.i).is_none() {
                    return Err(LexError {
                        start,
                        message: "多行字符串未闭合".into(),
                    });
                }
                if self.at(self.i) == Some('"')
                    && self.at(self.i + 1) == Some('"')
                    && self.at(self.i + 2) == Some('"')
                {
                    self.i += 3;
                    break;
                }
                self.i += 1;
            }
        } else {
            self.i += 1;
            loop {
                match self.at(self.i) {
                    None => {
                        return Err(LexError {
                            start,
                            message: "字符串未闭合".into(),
                        })
                    }
                    Some('\\') => self.i = (self.i + 2).min(self.chars.len()),
                    Some('"') => {
                        self.i += 1;
                        break;
                    }
                    Some(_) => self.i += 1,
                }
            }
        }
        self.emit(TokenKind::Str, start);
        Ok(())
    }

    /// 字节串 `b"..."`：单行、内部转义与字符串同样跳过（`\\` 吃掉两个字符）。
    ///
    /// 与普通字符串的差别只在**语法层**：不许插值（`{` 是普通字节），不许三个引号的
    /// 多行形态（ADR 0044 D2 明确不做）。转义的合法性在解码时判（`decode_bytes_literal`），
    /// 词法器仍按「反斜杠跳过两个字符」保持一致。
    fn bytes_string(&mut self, start: usize) -> Result<(), LexError> {
        // b" 已经确认：光标在 'b' 上，下一个是 '"'
        self.i += 2;
        loop {
            match self.at(self.i) {
                None => {
                    return Err(LexError {
                        start,
                        message: "字节串未闭合".into(),
                    })
                }
                Some('\\') => self.i = (self.i + 2).min(self.chars.len()),
                Some('"') => {
                    self.i += 1;
                    break;
                }
                Some(_) => self.i += 1,
            }
        }
        self.emit(TokenKind::BytesStr, start);
        Ok(())
    }

    fn backtick(&mut self, start: usize) -> Result<(), LexError> {
        self.i += 1;
        loop {
            match self.at(self.i) {
                None => {
                    return Err(LexError {
                        start,
                        message: "反引号未闭合".into(),
                    })
                }
                Some('\\') => self.i = (self.i + 2).min(self.chars.len()),
                Some('`') => {
                    self.i += 1;
                    break;
                }
                Some(_) => self.i += 1,
            }
        }
        self.emit(TokenKind::Backtick, start);
        Ok(())
    }

    fn number(&mut self, start: usize) {
        if self.at(self.i) == Some('0') && matches!(self.at(self.i + 1), Some('x') | Some('X')) {
            self.i += 2;
            while self.at(self.i).is_some_and(|c| c.is_ascii_hexdigit() || c == '_') {
                self.i += 1;
            }
        } else {
            while self.at(self.i).is_some_and(|c| c.is_ascii_digit() || c == '_') {
                self.i += 1;
            }
            // 小数点：只有后跟数字才算小数部分，避免把 1...9 吃成 1.  ..
            if self.at(self.i) == Some('.') && self.at(self.i + 1).is_some_and(|c| c.is_ascii_digit())
            {
                self.i += 1;
                while self.at(self.i).is_some_and(|c| c.is_ascii_digit() || c == '_') {
                    self.i += 1;
                }
            }
            if matches!(self.at(self.i), Some('e') | Some('E')) {
                let sign = matches!(self.at(self.i + 1), Some('+') | Some('-'));
                let digits_at = if sign { self.i + 2 } else { self.i + 1 };
                if self.at(digits_at).is_some_and(|c| c.is_ascii_digit()) {
                    self.i = digits_at;
                    while self.at(self.i).is_some_and(|c| c.is_ascii_digit()) {
                        self.i += 1;
                    }
                }
            }
        }
        // 位宽等单位后缀：32b
        while self.at(self.i).is_some_and(|c| c.is_ascii_alphabetic()) {
            self.i += 1;
        }
        self.emit(TokenKind::Number, start);
    }

    fn ident(&mut self, start: usize) {
        while let Some(c) = self.at(self.i) {
            let continue_ident = c.is_alphanumeric() || c == '_';
            let hyphen_join = c == '-'
                && self.at(self.i + 1).is_some_and(|n| n.is_alphanumeric() || n == '_');
            if continue_ident || hyphen_join {
                self.i += 1;
            } else {
                break;
            }
        }
        self.emit(TokenKind::Ident, start);
    }

    fn punct(&mut self, start: usize) {
        for op in PUNCTUATION {
            if self.matches(op) {
                self.i += op.chars().count();
                self.emit(TokenKind::Punct, start);
                return;
            }
        }
        // 未知字符：单字符兜底，保证无损
        self.i += 1;
        self.emit(TokenKind::Punct, start);
    }

    fn matches(&self, text: &str) -> bool {
        for (k, ch) in text.chars().enumerate() {
            if self.at(self.i + k) != Some(ch) {
                return false;
            }
        }
        true
    }
}


    #[test]
    fn bom_is_whitespace() {
        let tokens = lex("\u{feff}let x = 1").unwrap();
        let first_code = tokens
            .iter()
            .find(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
        assert_eq!(first_code.map(|t| t.kind), Some(TokenKind::Ident));
    }

    #[test]
    fn crlf_lexes_like_lf() {
        let crlf = lex("let x = 1\r\nprint(x)\r\n").unwrap();
        let lf = lex("let x = 1\nprint(x)\n").unwrap();
        let shape = |tokens: &[Token]| -> Vec<TokenKind> {
            tokens
                .iter()
                .filter(|t| !matches!(t.kind, TokenKind::Whitespace))
                .map(|t| t.kind)
                .collect()
        };
        assert_eq!(shape(&crlf), shape(&lf));
    }
#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        lex(src)
            .unwrap()
            .into_iter()
            .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Eof))
            .map(|t| t.kind)
            .collect()
    }

    fn texts(src: &str) -> Vec<&str> {
        lex(src).unwrap().into_iter().filter(|t| t.kind != TokenKind::Eof).map(|t| t.text(src)).collect()
    }

    #[test]
    fn hyphen_is_part_of_ident() {
        assert_eq!(texts("x-1"), vec!["x-1"]);
        assert_eq!(texts("x - 1"), vec!["x", " ", "-", " ", "1"]);
        assert_eq!(texts("user-count"), vec!["user-count"]);
        assert_eq!(texts("a--b"), vec!["a", "-", "-", "b"]);
    }

    #[test]
    fn backtick_is_single_token() {
        assert_eq!(kinds("`1,000,000`"), vec![TokenKind::Backtick]);
        assert_eq!(kinds("`type`"), vec![TokenKind::Backtick]);
    }

    #[test]
    fn operators_use_longest_match() {
        assert_eq!(texts("a?.b"), vec!["a", "?.", "b"]);
        assert_eq!(texts("1...9"), vec!["1", "...", "9"]);
        assert_eq!(texts("0..n"), vec!["0", "..", "n"]);
        assert_eq!(texts("2 ** 10"), vec!["2", " ", "**", " ", "10"]);
        assert_eq!(texts("a |> b"), vec!["a", " ", "|>", " ", "b"]);
    }

    #[test]
    fn numbers_keep_units_and_separators() {
        assert_eq!(texts("1_000_000"), vec!["1_000_000"]);
        assert_eq!(texts("0xFFFF_FFFF"), vec!["0xFFFF_FFFF"]);
        assert_eq!(texts("32b"), vec!["32b"]);
        assert_eq!(texts("1.5"), vec!["1.5"]);
        assert_eq!(texts("1e-5"), vec!["1e-5"]);
    }

    #[test]
    fn comment_stops_at_newline() {
        let src = "// hi\nlet a = 1";
        let k = kinds(src);
        assert_eq!(&k[..3], &[TokenKind::Comment, TokenKind::Newline, TokenKind::Ident]);
    }

    #[test]
    fn multiline_string_is_one_token() {
        let src = "let s = \"\"\"\n  a: b\n\"\"\"\n";
        assert_eq!(kinds(src), vec![TokenKind::Ident, TokenKind::Ident, TokenKind::Punct, TokenKind::Str, TokenKind::Newline]);
    }

    #[test]
    fn unterminated_string_reports_error() {
        assert!(lex("let s = \"abc").is_err());
    }

    #[test]
    fn int_literal_covers_hex_and_separators() {
        // 十进制与可读千分位
        assert_eq!(parse_int_literal("1_000_000"), Some(1_000_000));
        assert_eq!(parse_int_literal("`1,000,000`"), Some(1_000_000));
        // 十进制位宽/单位后缀
        assert_eq!(parse_int_literal("32b"), Some(32));
        // 十六进制：下划线、大小写 0X、超过 i32 上限的 32 位值
        assert_eq!(parse_int_literal("0xFFFF"), Some(0xFFFF));
        assert_eq!(parse_int_literal("0x1_0000"), Some(0x1_0000));
        assert_eq!(parse_int_literal("0xFFFF_FFFF"), Some(0xFFFF_FFFF));
        assert_eq!(parse_int_literal("0XFF"), Some(0xFF));
        // 十六进制里的 b 是数字，不是「字节」单位后缀
        assert_eq!(parse_int_literal("0xab"), Some(0xab));
        assert_eq!(parse_int_literal("0xAB"), Some(0xAB));
        // 浮点与非法输入仍然拒绝
        assert_eq!(parse_int_literal("1.5"), None);
        assert_eq!(parse_int_literal("0x"), None);
        assert_eq!(parse_int_literal(""), None);
    }

    #[test]
    fn hex_detection_wins_over_float_lookalike() {
        // 0xE5 / 0xeb 含 e/E，但它们是十六进制，不能按浮点处理
        assert!(is_hex_number("0xE5"));
        assert!(is_hex_number("0xeb"));
        assert!(is_hex_number("0XFF"));
        assert!(!is_hex_number("1e-5"));
        assert!(!is_hex_number("1.5"));
        assert!(!is_hex_number("32b"));
    }
}

#[cfg(test)]
mod escape_tests {
    use super::*;

    /// 七个语言定义的转义，一个不多一个不少。
    #[test]
    fn escape_table_matches_grammar() {
        assert_eq!(escape_char('{'), Some('{'));
        assert_eq!(escape_char('}'), Some('}'));
        assert_eq!(escape_char('"'), Some('"'));
        assert_eq!(escape_char('n'), Some('\n'));
        assert_eq!(escape_char('t'), Some('\t'));
        assert_eq!(escape_char('r'), Some('\r'));
        assert_eq!(escape_char('\\'), Some('\\'));
        // 未定义的一律 None：`\u` 不是 Unicode 转义（全库没有这个规定）
        assert_eq!(escape_char('u'), None);
        assert_eq!(escape_char('q'), None);
        assert_eq!(escape_char('0'), None);
    }

    /// 未定义转义按解释器的既有口径：**丢反斜杠、留字符**，不报错。
    #[test]
    fn decode_keeps_undefined_escape_without_backslash() {
        assert_eq!(decode_escapes("\\q"), "q");
        assert_eq!(decode_escapes("\\u{1F600}"), "u{1F600}");
        // 末尾孤立反斜杠原样保留（不制造第 8 种转义）
        assert_eq!(decode_escapes("a\\"), "a\\");
    }

    #[test]
    fn decode_handles_all_seven() {
        assert_eq!(decode_escapes("\\{a\\}"), "{a}");
        assert_eq!(decode_escapes("\\\""), "\"");
        assert_eq!(decode_escapes("\\n\\t\\r"), "\n\t\r");
        assert_eq!(decode_escapes("\\\\"), "\\");
    }

    /// 定界符只剥一层：`"a\""` 的正文是 `a\"`，不是末尾孤立反斜杠。
    #[test]
    fn string_body_strips_exactly_one_layer() {
        // 源码文本是 `"a\""`（引号 a 反斜杠 引号 引号）——正文是 `a\"`，不是 `a\`。
        assert_eq!(string_body("\"a\\\"\""), "a\\\"");
        assert_eq!(decode_escapes(string_body("\"a\\\"\"")), "a\"");
        // 多行字符串的定界符是三个引号
        assert_eq!(string_body("\"\"\"a\"\"\""), "a");
        assert_eq!(string_body("\"  x  \""), "  x  ");
    }

    /// 插值起点看**原文**：`\{x}` 是字面花括号。
    #[test]
    fn interpolation_detection_skips_escaped_brace() {
        assert!(has_interpolation("a{x}b"));
        assert!(!has_interpolation("a\\{x}b"));
        // `a\\{x}`：反斜杠转义掉的是第二个反斜杠，`{` 仍然是插值起点
        assert!(has_interpolation("a\\\\{x}b"));
    }
}

#[cfg(test)]
mod raw_tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        lex(src).unwrap().into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn raw_string_keeps_backslashes() {
        let src = "r\"a\\nb\"";
        let tokens = lex(src).unwrap();
        assert_eq!(tokens[0].kind, TokenKind::RawStr);
        assert!(src.contains('\\'));
    }

    #[test]
    fn raw_string_with_hashes_allows_quotes() {
        let src = "r#\"he said \"hi\"\"#";
        let tokens = lex(src).unwrap();
        assert_eq!(tokens[0].kind, TokenKind::RawStr);
        assert_eq!(tokens[0].text(src), src);
    }

    #[test]
    fn plain_ident_starting_with_r_still_lexes() {
        assert_eq!(kinds("result"), vec![TokenKind::Ident, TokenKind::Eof]);
    }
}

/// 语言定义的转义序列（0004 只点了 `\{`，完整集合见
/// `docs/ecosystem/textmate.md` 的 grammar 骨架 `\\(?:[{}\"ntr]|\\\)`）。
///
/// 七个别名一一对应：`\{` / `\}` / `\"` / `\n` / `\t` / `\r` / `\\`。
///
/// **这是唯一一份转义表**：解释器（`eval::interpolate`）、MIR 下降（`lower`）
/// 与两个后端处理模式字面量时全部调它。以前每处各写一份，于是 `\t` 在解释器里
/// 是制表符、在下降后再被 `escape_c` 二次转义成字面反斜杠 + t——静默错值。
pub fn escape_char(c: char) -> Option<char> {
    match c {
        '{' => Some('{'),
        '}' => Some('}'),
        '"' => Some('"'),
        'n' => Some('\n'),
        't' => Some('\t'),
        'r' => Some('\r'),
        '\\' => Some('\\'),
        _ => None,
    }
}

/// 普通字符串字面量 → **原文内容**（只去一层定界符，不解码转义）。
///
/// 必须**只剥一层**：`"a\""` 的正文是 `a\"`，用 `trim_end_matches('"')`
/// 会把两个引号一起吃掉，末尾变成孤立反斜杠——解码出来是 `a\` 而不是 `a"`。
pub fn string_body(text: &str) -> &str {
    let trimmed = text.trim();
    // 多行字符串的定界符是三个引号，**先**按三个剥，否则 `"""a"""` 只剥一层，
    // 剩下的两个引号会被当成正文（解释器 3 字节、两个后端 7 字节）。
    if let Some(rest) = trimmed
        .strip_prefix("\"\"\"")
        .and_then(|rest| rest.strip_suffix("\"\"\""))
    {
        return rest;
    }
    trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or_else(|| trimmed.trim_matches('"'))
}

/// 普通字符串的**内容**（已去定界符）→ 解码后的文本，一趟扫描。
///
/// 未定义的转义按解释器的既有口径：**丢掉反斜杠、保留字符本身**（`\q` → `q`），
/// 不报错。词法器允许任何 `\\x` 通过，保持与解释器同一判据比「后端为了自己方便
/// 忽然报错」更安全——三路必须给出同一个值，而不是一条路拒绝。
///
/// 末尾孤立的反斜杠原样保留（`"a\\"` 这类写法在词法层就已被反引号分支接住，
/// 这里只是兜底，不制造第 8 种转义）。
pub fn decode_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some(next) => out.push(escape_char(next).unwrap_or(next)),
            None => out.push('\\'),
        }
    }
    out
}

/// 内容里有没有**未被转义**的 `{`（插值起点）。
///
/// 判据必须看原文而不是解码后的文本：`"\{x}"` 解码后是 `{x}`，但它是一段
/// **字面花括号**，不是插值。先解码再判就等于把转义白写了。
pub fn has_interpolation(text: &str) -> bool {
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                chars.next();
            }
            '{' => return true,
            _ => {}
        }
    }
    false
}

/// 数字字面量的可读形式：反引号包裹与 `_` / `,` 分隔符。
///
/// `10,000,010`、`1_000_000`、`0xFF_FF` 都归一成不含分隔符的文本。
/// 只做字符清洗，不做合法性判断——合法性仍由调用方的 `parse` 决定。
pub fn clean_number_literal(text: &str) -> String {
    let inner = text
        .strip_prefix('`')
        .and_then(|rest| rest.strip_suffix('`'))
        .unwrap_or(text);
    inner.chars().filter(|c| *c != '_' && *c != ',').collect()
}

/// 字面量原文是不是十六进制（`0x` / `0X`）——先剥反引号与分隔符再判断。
///
/// 判十六进制**必须在判浮点之前**：`0xE5` / `0xeb` 里就有 `e` / `E`，
/// 按「含 e 就是浮点」的规则会把十六进制原文当浮点交给后端。
pub fn is_hex_number(text: &str) -> bool {
    let cleaned = clean_number_literal(text);
    cleaned.starts_with("0x") || cleaned.starts_with("0X")
}

/// 整数字面量 → 数值。**解释器与 MIR 下降共用这一份，避免两处口径漂移。**
///
/// 早前每个调用点各写一份：lower.rs 只认十进制（`0xFFFF_FFFF` 报
/// 「无法解析的字面量」），eval.rs 认十六进制但把 `b` 当单位后缀进
/// `replace`（`0xab` 被算成 `0xa`，即 10 而不是 171）。
pub fn parse_int_literal(text: &str) -> Option<i128> {
    let cleaned = clean_number_literal(text);
    if let Some(hex) = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
    {
        // 十六进制里 `b` 本身就是合法数字，不能再当「字节」单位后缀剥掉
        return i128::from_str_radix(hex, 16).ok();
    }
    // 十进制可以带位宽/单位后缀：`32b`、`100b`
    cleaned
        .strip_suffix('b')
        .unwrap_or(&cleaned)
        .parse::<i128>()
        .ok()
}

// ---- 字节串字面量（ADR 0044 D2）----

/// 字节串字面量原文（含 `b"…"` 定界符）→ 正文内容（只剥一层定界符，不解码转义）。
///
/// 与 [`string_body`] 同一形状：解析器把**原文**存进 `Node::text`，解码留给唯一一份
/// [`decode_bytes_literal`]。只剥一层是因为转义里就有 `\"`，先解码再剥会把引号吃掉。
pub fn bytes_body(text: &str) -> &str {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix('b').unwrap_or(trimmed);
    rest.strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(rest)
}

/// 字节串正文 → 字节序列（**唯一一份解码器**：解释器与 MIR 下降都调它）。
///
/// 规则（ADR 0044 D2）：
/// - 转义只有七个：`\\\\` `\\"` `\\n` `\\r` `\\t` `\\0` `\\xNN`（恰好一个字节）；
/// - 其余 `\\` 序列是**编译期错误**（不像普通字符串那样宽容地丢反斜杠）；
/// - 非 ASCII 源码字符按其 UTF-8 编码进字节串（源代码本身是 UTF-8）；
/// - 不做插值：`{` 就是普通字节；不允许跨行（多行形态 `b"""…"""` 明确不做）。
pub fn decode_bytes_literal(text: &str) -> Result<Vec<u8>, String> {
    let body = bytes_body(text);
    let mut out: Vec<u8> = Vec::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let Some(next) = chars.next() else {
                    return Err("字节串末尾有孤立的反斜杠".to_string());
                };
                match next {
                    '\\' => out.push(b'\\'),
                    '"' => out.push(b'"'),
                    'n' => out.push(b'\n'),
                    'r' => out.push(b'\r'),
                    't' => out.push(b'\t'),
                    '0' => out.push(0),
                    'x' => {
                        let hi = chars.next();
                        let lo = chars.next();
                        let (Some(hi), Some(lo)) = (hi, lo) else {
                            return Err("`\\x` 后面必须紧跟两个十六进制数字".to_string());
                        };
                        let (Some(high), Some(low)) = (hi.to_digit(16), lo.to_digit(16)) else {
                            return Err(format!("`\\x{hi}{lo}` 不是合法的十六进制字节"));
                        };
                        out.push((high * 16 + low) as u8);
                    }
                    other => {
                        return Err(format!(
                            "字节串里有未定义的转义 `\\{other}`：只允许 \\\\ \\\" \\n \\r \\t \\0 \\xNN"
                        ));
                    }
                }
            }
            '\n' => {
                return Err("字节串不能跨行：多行字节串不在本期（ADR 0044 D2），写成多个字面量再 concat".to_string());
            }
            // 非 ASCII 按 UTF-8 编码进字节串（源文件本身是 UTF-8）
            other => {
                let mut buffer = [0u8; 4];
                out.extend_from_slice(other.encode_utf8(&mut buffer).as_bytes());
            }
        }
    }
    Ok(out)
}

/// 字节序列 → **规范字面量文本**（`b"…"`），三路打印的唯一形式（ADR 0044 D2）。
///
/// 可打印 ASCII（0x20–0x7E）原样，`\\` / `"` / 换行 / 回车 / 制表 / NUL 用字面量转义，
/// 其余字节一律 `\\xNN`（小写两位十六进制）。C 运行时 `hi_print_bytes` 必须与之逐字节一致。
pub fn format_bytes_literal(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + 3);
    out.push('b');
    out.push('"');
    for &byte in bytes {
        match byte {
            b'\\' => {
                out.push('\\');
                out.push('\\');
            }
            b'"' => {
                out.push('\\');
                out.push('"');
            }
            b'\n' => {
                out.push('\\');
                out.push('n');
            }
            b'\r' => {
                out.push('\\');
                out.push('r');
            }
            b'\t' => {
                out.push('\\');
                out.push('t');
            }
            0 => {
                out.push('\\');
                out.push('0');
            }
            0x20..=0x7e => out.push(byte as char),
            other => out.push_str(&format!("\\x{other:02x}")),
        }
    }
    out.push('"');
    out
}

