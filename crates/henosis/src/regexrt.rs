//! 正则的单一事实源：解释器与原生运行时（`henosis-rt`）共用同一套语义。
//!
//! 背景：C / LLVM 后端要把 `Regex` 链接进产物，但语义必须与解释器逐字节一致。
//! 因此这里把 `regex` crate 的调用集中成薄封装：解释器的 `eval.rs` 与
//! `henosis-rt` 的 C ABI 都只能走这些函数，禁止各写一套（见 0051）。

/// 编译好的正则。内部就是 `regex::Regex`，对外只暴露 henosis 需要的操作。
#[derive(Debug, Clone)]
pub struct Regex(regex::Regex);

/// 编译失败时返回 `regex` crate 的错误文本（与解释器 `Err(e)` 的文案完全一致）。
pub fn compile(pattern: &str) -> Result<Regex, String> {
    regex::Regex::new(pattern)
        .map(Regex)
        .map_err(|error| error.to_string())
}

/// `Regex.escape`：转义所有元字符。
pub fn escape(text: &str) -> String {
    regex::escape(text)
}

impl Regex {
    /// `re.isMatch(text)`
    pub fn is_match(&self, text: &str) -> bool {
        self.0.is_match(text)
    }

    /// `re.find(text)`：第一处匹配，无匹配返回 None。
    pub fn find(&self, text: &str) -> Option<String> {
        self.0.find(text).map(|m| m.as_str().to_string())
    }

    /// `re.findAll(text)`：按出现顺序返回全部匹配。
    pub fn find_all(&self, text: &str) -> Vec<String> {
        self.0
            .find_iter(text)
            .map(|m| m.as_str().to_string())
            .collect()
    }

    /// `re.replace(text, with)`：`with` 是 `regex` 的替换模板，支持 `$1` / `${name}`。
    pub fn replace_all(&self, text: &str, with: &str) -> String {
        self.0.replace_all(text, with).to_string()
    }

    /// `re.split(text)`：按匹配切分。
    pub fn split(&self, text: &str) -> Vec<String> {
        self.0.split(text).map(|s| s.to_string()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_and_finds_in_order() {
        let re = compile(r"\d+").unwrap();
        assert!(re.is_match("abc 123"));
        assert_eq!(re.find_all("a1 b22 c333"), ["1", "22", "333"]);
        assert_eq!(re.find("a1"), Some("1".to_string()));
        assert_eq!(re.find("abc"), None);
    }

    #[test]
    fn replacement_supports_capture_groups() {
        let re = compile(r"(\w+)-(\w+)").unwrap();
        assert_eq!(re.replace_all("ab-cd ef-gh", "$2/$1"), "cd/ab gh/ef");
    }

    #[test]
    fn invalid_pattern_reports_regex_error() {
        let error = compile("(unclosed").unwrap_err();
        assert!(error.contains("unclosed"), "错误文案应来自 regex crate：{error}");
    }

    #[test]
    fn split_keeps_empty_pieces() {
        let re = compile(",").unwrap();
        assert_eq!(re.split("a,,b"), ["a", "", "b"]);
    }
}
