//! henosis.toml 的解析与消费（见 docs/decisions/0029、0032 D2/D6）。
//!
//! 只覆盖 0029 / 0032 允许的键子集：[project] / [build] / [dependencies]。
//! [toolchain] 只做语法解析、**不参与构建**（0032 D6-5：构建用的就是当前这个可执行文件），
//! 也**不校验** executable 指向的路径是否存在——那条检查属于「编辑器该用哪个 henosis」，
//! 与构建无关；把它放进构建会让 henosis build 去执行另一个版本的自己。
//!
//! 三条硬约束：
//!
//! 1. **语法错误必须带行号、且不回退默认值**（0029:75-81）：解析失败返回 Err，调用方直接终止。
//! 2. **未知键警告、未知段忽略**（0029:76-77、0032 P1 验收 7）。
//! 3. 语法子集与 editors/vscode/src/toml.ts 对齐：段名可点分；不支持点分键、数组表、带引号的键。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 诊断严重级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// 语法 / 取值错误：调用方必须终止，不回退默认值。
    Error,
    /// 未知键：打印后继续。
    Warning,
}

impl Severity {
    /// 稳定标签，供 CLI 输出与测试断言。
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// 一条带行号的清单诊断。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestDiagnostic {
    /// 1 起的行号。
    pub line: usize,
    /// 严重级别。
    pub severity: Severity,
    /// 单行中文说明。
    pub message: String,
}

impl std::fmt::Display for ManifestDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "henosis.toml:{}: {} {}",
            self.line,
            self.severity.as_str(),
            self.message
        )
    }
}

/// 清单里的一个值（只保留校验需要的形态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// 基本字符串 / 字面字符串（已解码转义）。
    Str(String),
    /// 裸标量原文：整数、布尔、浮点、日期。
    Scalar(String),
    /// 数组原文（P1 的清单键都用不到）。
    Array(String),
    /// 内联表原文（P1 的清单键都用不到；子表要写成 [dependencies.x]）。
    Table(String),
}

impl Value {
    /// 取字符串值；数组 / 内联表返回 None。
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(text) | Value::Scalar(text) => Some(text),
            Value::Array(_) | Value::Table(_) => None,
        }
    }

    /// 可读的类型名，用于「类型不对」的诊断。
    pub fn kind(&self) -> &'static str {
        match self {
            Value::Str(_) => "字符串",
            Value::Scalar(_) => "标量",
            Value::Array(_) => "数组",
            Value::Table(_) => "内联表",
        }
    }
}

/// 解析出来的清单。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    /// 清单文件自身路径。
    pub path: PathBuf,
    /// 包根 = 清单所在目录。
    pub root: PathBuf,
    /// [project]。
    pub project: ProjectSection,
    /// [build]。
    pub build: BuildSection,
    /// [toolchain]：解析但**不消费**（0032 D6-5）。
    pub toolchain: ToolchainSection,
    /// [dependencies]：P1 只解析与校验；自 0032 §9 起本地 path 依赖会被加载。
    pub dependencies: BTreeMap<String, DependencySpec>,
}

/// [project]。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectSection {
    /// 包名；省略时用入口文件 stem。
    pub name: Option<String>,
    /// SemVer 字面量；P1 只校验形状，不参与解析。
    pub version: Option<String>,
    /// 入口文件，相对清单目录。
    pub entry: Option<String>,
    /// 源码根（命名空间的根），相对清单目录。
    pub source: Option<String>,
}

/// [build]。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildSection {
    /// 产物目录，相对清单目录；省略 = target。
    pub out: Option<String>,
    /// 优化级别 0..=3。
    pub opt: Option<u8>,
    /// 后端：c 或 llvm。
    pub backend: Option<Backend>,
    /// 要链接的宿主目标文件（ADR 0043 D6）：`.c` / `.o` / `.obj` / `.a` / `.lib`，
    /// 路径相对清单目录。
    ///
    /// CLI 一旦给出任何一个 `--link`，就**整体取代**这个数组（0032 D6-3：CLI > 清单，
    /// 不隐式合并）。
    pub link: Vec<String>,
}

/// [toolchain]：只存不消费。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolchainSection {
    /// 编辑器该用哪个 henosis；构建**不读**。
    pub executable: Option<String>,
}

/// 构建后端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// C 后端（默认）。
    C,
    /// LLVM 后端。
    Llvm,
}

impl Backend {
    /// 清单里写的字面量。
    pub fn as_str(self) -> &'static str {
        match self {
            Backend::C => "c",
            Backend::Llvm => "llvm",
        }
    }
}

/// 一条依赖声明：P1 只解析与校验；0032 §9 只加载本地 `path` 来源，其余仍拒绝。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DependencySpec {
    /// 组织名；字符串形式没有 owner。
    pub owner: Option<String>,
    /// 版本约束原文（精确，或 >=1.2.0, <2.0.0 区间）。
    pub version: Option<String>,
    /// git 源。
    pub git: Option<String>,
    /// git 标签。
    pub tag: Option<String>,
    /// git 提交。
    pub rev: Option<String>,
    /// 本地路径依赖，相对清单目录。
    pub path: Option<String>,
}

/// 解析结果：清单 + 警告（错误走 Err）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// 清单。
    pub manifest: Manifest,
    /// 未知键等非致命诊断。
    pub warnings: Vec<ManifestDiagnostic>,
}

/// 一个已加载的本地包：根包或 `path` 依赖（0032 §9，Option A）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPackage {
    /// 依赖的 owner；根包为 None。
    pub owner: Option<String>,
    /// 包名；根包可缺省（`[project].name` 可省）。
    pub name: Option<String>,
    /// 已解析的清单。
    pub manifest: Manifest,
    /// 源码根：`[project].source`，否则入口文件所在目录（与 `Manifest::source_root` 同口径）。
    pub source_root: PathBuf,
}

impl LocalPackage {
    /// 可读标签：依赖用 `owner/name`，根包用项目名 / 目录名。
    pub fn label(&self) -> String {
        match (&self.owner, &self.name) {
            (Some(owner), Some(name)) => format!("{owner}/{name}"),
            _ => package_label(&self.manifest),
        }
    }
}

/// 本地 `path` 包图（0032 §9，Option A）：根包 + 全部（传递）`path` 依赖。
///
/// 只读本地磁盘：不联网、不下载、不做版本求解、不写锁文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageGraph {
    /// 根包。
    pub root: LocalPackage,
    /// 可被 `@<owner>/<name>` 导入的依赖（含传递依赖），key = `owner/name`（不含 `@`）。
    pub packages: BTreeMap<String, LocalPackage>,
    /// 读取依赖清单时产生的非致命诊断（已带清单路径前缀）。
    pub warnings: Vec<String>,
}

impl PackageGraph {
    /// 以已加载的根清单为起点，加载全部（传递）本地 `path` 依赖。
    ///
    /// - 只有 `[dependencies.<name>] path = "…"`（且带 `owner`）会加载；
    /// - 任何 `version` / `git` 等非 path 来源都明确拒绝（后续 P2）；
    /// - 被依赖包的 `[project].name` 必须等于依赖名（0032 D4）；
    /// - 包级依赖环报错；同一 `@owner/name` 指向两个不同目录时报错；
    /// - 同一包被多处依赖（菱形）只加载一次。
    pub fn load(root_manifest: &Manifest, root_source_root: &Path) -> Result<PackageGraph, String> {
        let root = LocalPackage {
            owner: None,
            name: root_manifest.project.name.clone(),
            manifest: root_manifest.clone(),
            source_root: canonical_path(root_source_root),
        };
        let mut graph = PackageGraph {
            root,
            packages: BTreeMap::new(),
            warnings: Vec::new(),
        };
        let root_key = canonical_path(&root_manifest.root);
        let label = package_label(root_manifest);
        let mut stack: Vec<(PathBuf, String)> = vec![(root_key, label)];
        load_path_dependencies(root_manifest, &mut graph, &mut stack)?;
        Ok(graph)
    }

    /// 按 `owner` + 包名查依赖（参数不带 `@` / 斜杠）。
    pub fn dependency(&self, owner: &str, name: &str) -> Option<&LocalPackage> {
        self.packages.get(&format!("{owner}/{name}"))
    }

    /// 文件属于哪个依赖包（按清单根的最长前缀）；根包文件返回 None。
    pub fn dependency_for_file(&self, file: &Path) -> Option<&LocalPackage> {
        let file = canonical_path(file);
        let mut best: Option<(usize, &LocalPackage)> = None;
        for package in self.packages.values() {
            let root = canonical_path(&package.manifest.root);
            if file.starts_with(&root) {
                let len = root.as_os_str().len();
                if best.as_ref().map_or(true, |(best_len, _)| len > *best_len) {
                    best = Some((len, package));
                }
            }
        }
        best.map(|(_, package)| package)
    }
}

fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn package_label(manifest: &Manifest) -> String {
    manifest
        .project
        .name
        .clone()
        .or_else(|| {
            manifest
                .root
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| "根包".to_string())
}

/// 依赖包的源码根：`[project].source`，否则入口文件目录，再否则清单目录。
fn dependency_source_root(manifest: &Manifest) -> PathBuf {
    match &manifest.project.source {
        Some(source) => canonical_path(&manifest.root.join(source)),
        None => match manifest.entry_path() {
            Some(entry) => canonical_path(entry.parent().unwrap_or(&manifest.root)),
            None => canonical_path(&manifest.root),
        },
    }
}

fn remote_dependency_error(name: &str, spec: &DependencySpec) -> String {
    let source = if let Some(git) = &spec.git {
        format!("git = \"{git}\"")
    } else if let Some(version) = &spec.version {
        format!("version = \"{version}\"")
    } else {
        "非 path 来源".to_string()
    };
    format!(
        "依赖 \"{name}\" 使用 {source}：当前阶段（0032 §9，本地 path 包）只支持 [dependencies.{name}] 的 path + owner；不联网、不下载、不做版本求解，registry / git / 版本 / lockfile 属于后续 P2"
    )
}

fn load_path_dependencies(
    manifest: &Manifest,
    graph: &mut PackageGraph,
    stack: &mut Vec<(PathBuf, String)>,
) -> Result<(), String> {
    for (name, spec) in &manifest.dependencies {
        if spec.path.is_none() {
            return Err(remote_dependency_error(name, spec));
        }
        if spec.git.is_some() || spec.version.is_some() {
            return Err(format!(
                "[dependencies.{name}] 同时给出了 path 与 version / git：当前阶段只能使用本地 path 来源（0032 §9）"
            ));
        }
        if spec.tag.is_some() || spec.rev.is_some() {
            return Err(format!(
                "[dependencies.{name}] 的 tag / rev 只用于 git 来源；本地 path 依赖不支持（0032 §9）"
            ));
        }
        let Some(owner) = &spec.owner else {
            return Err(format!(
                "[dependencies.{name}] 是本地 path 依赖，但缺少 owner；导入名写作 @<owner>/{name}，请补上 owner = \"…\"（0032 D4）"
            ));
        };
        let path_text = spec.path.as_deref().unwrap_or_default();
        let dep_root = manifest.root.join(path_text);
        let dep_manifest_path = dep_root.join("henosis.toml");
        if !dep_manifest_path.is_file() {
            return Err(format!(
                "路径依赖 @{owner}/{name} 找不到清单 {}（path = \"{path_text}\"，相对 {}）",
                dep_manifest_path.display(),
                manifest.root.display()
            ));
        }
        let loaded = load(&dep_manifest_path)
            .map_err(|error| format!("路径依赖 @{owner}/{name} 的清单无效：{error}"))?
            .ok_or_else(|| {
                format!(
                    "读取路径依赖 @{owner}/{name} 的清单失败：{}",
                    dep_manifest_path.display()
                )
            })?;
        for warning in &loaded.warnings {
            graph.warnings.push(format!(
                "{}（依赖 @{owner}/{name}）：{warning}",
                dep_manifest_path.display()
            ));
        }
        let dep_manifest = loaded.manifest;
        let key = format!("{owner}/{name}");
        let dep_canonical = canonical_path(&dep_manifest.root);

        if let Some(position) = stack.iter().position(|(root, _)| root == &dep_canonical) {
            let mut chain: Vec<String> = stack[position..]
                .iter()
                .map(|(_, label)| label.clone())
                .collect();
            chain.push(key.clone());
            return Err(format!(
                "本地 path 依赖成环：{}（0032 §9 不支持循环依赖）",
                chain.join(" -> ")
            ));
        }

        match &dep_manifest.project.name {
            Some(actual) if actual == name => {}
            Some(actual) => {
                return Err(format!(
                    "路径依赖 @{owner}/{name} 的 [project].name = \"{actual}\" 与依赖名 \"{name}\" 不一致（清单 {}；0032 D4）",
                    dep_manifest_path.display()
                ));
            }
            None => {
                return Err(format!(
                    "路径依赖 @{owner}/{name} 的清单 {} 缺少 [project].name（被依赖时必须声明为 \"{name}\"，0032 D4）",
                    dep_manifest_path.display()
                ));
            }
        }

        if let Some(existing) = graph.packages.get(&key) {
            if canonical_path(&existing.manifest.root) != dep_canonical {
                return Err(format!(
                    "同一个导入名 @{key} 指向两个不同的本地包：{} 与 {}（本阶段不做版本 / 来源选择）",
                    existing.manifest.root.display(),
                    dep_manifest.root.display()
                ));
            }
            continue;
        }

        let source_root = dependency_source_root(&dep_manifest);
        graph.packages.insert(
            key.clone(),
            LocalPackage {
                owner: Some(owner.clone()),
                name: Some(name.clone()),
                manifest: dep_manifest.clone(),
                source_root,
            },
        );
        stack.push((dep_canonical, key));
        load_path_dependencies(&dep_manifest, graph, stack)?;
        stack.pop();
    }
    Ok(())
}

/// 已知段与它们的已知键。
const KNOWN_KEYS: &[(&str, &[&str])] = &[
    ("project", &["name", "version", "entry", "source"]),
    ("build", &["out", "opt", "backend", "link"]),
    ("toolchain", &["executable"]),
];

const DEPENDENCY_FIELDS: &[&str] = &["owner", "version", "git", "tag", "rev", "path"];

/// 段名是否属于已知段（dependencies 单独处理：它的键是包名）。
fn known_section(name: &str) -> bool {
    name == "dependencies"
        || name.starts_with("dependencies.")
        || KNOWN_KEYS.iter().any(|(section, _)| *section == name)
}

/// 从 start 目录向上找最近的 henosis.toml（0029:20 的查找规则）。
pub fn find_manifest(start: &Path) -> Option<PathBuf> {
    let mut current = if start.is_dir() {
        start.to_path_buf()
    } else {
        start.parent()?.to_path_buf()
    };
    if current.as_os_str().is_empty() {
        current = PathBuf::from(".");
    }
    loop {
        let candidate = current.join("henosis.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        match current.parent() {
            Some(parent) if parent != current => current = parent.to_path_buf(),
            _ => return None,
        }
    }
}

/// 读 + 解析一份清单。文件不存在时返回 Ok(None)（0029:74：找不到就用默认值）。
pub fn load(path: &Path) -> Result<Option<Loaded>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("读取清单失败 {}: {error}", path.display())),
    };
    parse(&text, path).map(Some)
}

impl Manifest {
    /// 包根。
    pub fn package_root(&self) -> &Path {
        &self.root
    }

    /// [project].entry，相对包根。
    pub fn entry_path(&self) -> Option<PathBuf> {
        self.project
            .entry
            .as_ref()
            .map(|entry| self.root.join(entry))
    }

    /// 源码根：[project].source 优先，否则入口文件所在目录（0032 D1）。
    pub fn source_root(&self, entry: &Path) -> PathBuf {
        match &self.project.source {
            Some(source) => self.root.join(source),
            None => entry
                .parent()
                .map(|parent| parent.to_path_buf())
                .unwrap_or_else(|| self.root.clone()),
        }
    }

    /// 产物目录：[build].out 优先，否则 包根/target（0032 D6-4）。
    pub fn out_dir(&self) -> PathBuf {
        match &self.build.out {
            Some(out) => self.root.join(out),
            None => self.root.join("target"),
        }
    }

    /// 产物名：[project].name 优先，否则入口文件 stem。
    pub fn artifact_name(&self, entry: &Path) -> String {
        if let Some(name) = &self.project.name {
            return name.clone();
        }
        entry
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| "out".to_string())
    }
}
/// 词法扫描器：按字符推进，只在字符边界上切片。
struct Scanner<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn new(src: &'a str) -> Self {
        Scanner {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    /// 字节偏移 → 1 起的行号。
    fn line_at(&self, offset: usize) -> usize {
        self.bytes[..offset.min(self.bytes.len())]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count()
            + 1
    }

    fn skip_spaces(&mut self) {
        while matches!(self.peek(), Some(' ') | Some('\t')) {
            self.bump();
        }
    }

    fn skip_trivia(&mut self) {
        loop {
            match self.peek() {
                Some(' ') | Some('\t') | Some('\r') | Some('\n') => {
                    self.bump();
                }
                Some('#') => {
                    while let Some(ch) = self.peek() {
                        if ch == '\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                _ => return,
            }
        }
    }

    fn skip_line(&mut self) {
        while let Some(ch) = self.bump() {
            if ch == '\n' {
                return;
            }
        }
    }

    /// 行尾只能是空白或注释。
    fn rest_of_line_is_blank(&mut self) -> bool {
        let save = self.pos;
        self.skip_spaces();
        let ok = matches!(self.peek(), None | Some('\n') | Some('#'));
        if !ok {
            self.pos = save;
        }
        ok
    }
}
/// 解析一段清单文本。
///
/// 语法或取值错误一律返回 Err（多行、各带行号）；未知键进 Loaded::warnings。
pub fn parse(text: &str, path: &Path) -> Result<Loaded, String> {
    let source = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut sc = Scanner::new(&source);
    let mut tables: BTreeMap<String, BTreeMap<String, (Value, usize)>> = BTreeMap::new();
    let mut table_lines: BTreeMap<String, usize> = BTreeMap::new();
    let mut errors: Vec<ManifestDiagnostic> = Vec::new();
    let mut current = String::new();
    tables.insert(String::new(), BTreeMap::new());

    while !sc.eof() {
        sc.skip_trivia();
        if sc.eof() {
            break;
        }
        let start = sc.pos;
        if sc.peek() == Some('[') {
            sc.bump();
            if sc.peek() == Some('[') {
                errors.push(diag(
                    &sc,
                    start,
                    "不支持数组表 [[...]]（henosis.toml 用不到）",
                ));
                sc.skip_line();
                continue;
            }
            let mut name = String::new();
            let mut closed = false;
            while let Some(ch) = sc.peek() {
                if ch == ']' {
                    sc.bump();
                    closed = true;
                    break;
                }
                if ch == '\n' {
                    break;
                }
                name.push(ch);
                sc.bump();
            }
            if !closed {
                errors.push(diag(&sc, start, "表头没有闭合（缺少 ]）"));
                sc.skip_line();
                continue;
            }
            let name = name.trim().to_string();
            if !is_table_name(&name) {
                errors.push(diag(
                    &sc,
                    start,
                    &format!("表头语法错误：[{name}]（只允许字母、数字、下划线、短横线与点）"),
                ));
                sc.skip_line();
                continue;
            }
            if !sc.rest_of_line_is_blank() {
                errors.push(diag(&sc, start, "表头后面只能是注释或换行"));
            }
            if table_lines.contains_key(&name) {
                errors.push(diag(&sc, start, &format!("重复的段 [{name}]")));
            } else {
                table_lines.insert(name.clone(), sc.line_at(start));
                tables.insert(name.clone(), BTreeMap::new());
            }
            current = name;
            sc.skip_line();
            continue;
        }
        if matches!(sc.peek(), Some('"') | Some('\'')) {
            errors.push(diag(
                &sc,
                start,
                "不支持带引号的键（依赖请写成 [dependencies.<name>]，名字里不能有 /）",
            ));
            sc.skip_line();
            continue;
        }
        let key_start = sc.pos;
        while let Some(ch) = sc.peek() {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                sc.bump();
            } else {
                break;
            }
        }
        let key = source[key_start..sc.pos].to_string();
        if key.is_empty() {
            errors.push(diag(&sc, key_start, "缺少键名（应为 key = value）"));
            sc.skip_line();
            continue;
        }
        if sc.peek() == Some('.') {
            errors.push(diag(
                &sc,
                key_start,
                &format!("不支持点分键 {key}.… = …（请改成 [段] + 键 = 值）"),
            ));
            sc.skip_line();
            continue;
        }
        sc.skip_spaces();
        if sc.peek() != Some('=') {
            errors.push(diag(
                &sc,
                key_start,
                &format!("键 \"{key}\" 后面缺少 \"=\""),
            ));
            sc.skip_line();
            continue;
        }
        sc.bump();
        sc.skip_spaces();
        let value_start = sc.pos;
        match read_value(&mut sc) {
            Err(message) => {
                errors.push(diag(&sc, value_start, &format!("键 \"{key}\"：{message}")));
                sc.skip_line();
            }
            Ok(value) => {
                if !sc.rest_of_line_is_blank() {
                    errors.push(diag(&sc, value_start, "值后面只能是注释或换行"));
                }
                let key_line = sc.line_at(key_start);
                let table = tables.entry(current.clone()).or_default();
                match table.get(&key) {
                    Some((_, previous)) => errors.push(ManifestDiagnostic {
                        line: key_line,
                        severity: Severity::Error,
                        message: format!("重复的键 \"{key}\"（第 {previous} 行已定义）"),
                    }),
                    None => {
                        table.insert(key, (value, key_line));
                    }
                }
                sc.skip_line();
            }
        }
    }

    let manifest = Manifest {
        path: path.to_path_buf(),
        root: path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|parent| parent.to_path_buf())
            .unwrap_or_else(|| PathBuf::from(".")),
        ..Manifest::default()
    };
    let mut loaded = Loaded {
        manifest,
        warnings: Vec::new(),
    };
    apply_sections(&tables, &mut loaded, &mut errors);

    if !errors.is_empty() {
        let mut message = format!("清单有 {} 处错误：", errors.len());
        for error in &errors {
            message.push_str(&format!("\n  {error}"));
        }
        return Err(message);
    }
    Ok(loaded)
}

fn diag(sc: &Scanner<'_>, at: usize, message: &str) -> ManifestDiagnostic {
    ManifestDiagnostic {
        line: sc.line_at(at),
        severity: Severity::Error,
        message: message.to_string(),
    }
}
/// 把已解析出来的段落到结构体上，同时产出未知键警告与取值错误。
fn apply_sections(
    tables: &BTreeMap<String, BTreeMap<String, (Value, usize)>>,
    loaded: &mut Loaded,
    errors: &mut Vec<ManifestDiagnostic>,
) {
    for (section, entries) in tables {
        if section.is_empty() {
            for (key, (_, line)) in entries {
                loaded.warnings.push(ManifestDiagnostic {
                    line: *line,
                    severity: Severity::Warning,
                    message: format!("键 \"{key}\" 写在根上，不属于任何段（已忽略）"),
                });
            }
            continue;
        }
        if !known_section(section) {
            // 未知段：忽略（0029:77「视为预留段」）。
            continue;
        }
        if section == "dependencies" {
            apply_dependency_versions(entries, loaded, errors);
            continue;
        }
        if let Some(name) = section.strip_prefix("dependencies.") {
            apply_dependency_table(name, entries, loaded, errors);
            continue;
        }
        let known = KNOWN_KEYS
            .iter()
            .find(|(name, _)| name == section)
            .map(|(_, keys)| *keys)
            .unwrap_or(&[]);
        for (key, (value, line)) in entries {
            if !known.contains(&key.as_str()) {
                loaded.warnings.push(ManifestDiagnostic {
                    line: *line,
                    severity: Severity::Warning,
                    message: format!(
                        "未知的键 \"{key}\"（段 [{section}] 支持 {}，已忽略）",
                        known.join(" / ")
                    ),
                });
                continue;
            }
            // ADR 0043 D6：`[build].link` 是**字符串数组**（唯一一个数组键）。
            if section == "build" && key == "link" {
                match value {
                    Value::Array(raw) => match read_string_array(raw) {
                        Ok(items) => {
                            for item in items {
                                if is_absolute_path(&item) {
                                    errors.push(invalid(
                                        *line,
                                        &format!(
                                            "[build].link 里的 \"{item}\" 必须是相对清单目录的路径"
                                        ),
                                    ));
                                } else {
                                    loaded.manifest.build.link.push(item);
                                }
                            }
                        }
                        Err(message) => {
                            errors.push(invalid(*line, &format!("[build].link：{message}")));
                        }
                    },
                    other => errors.push(invalid(
                        *line,
                        &format!(
                            "[build].link 需要字符串数组（例如 link = [\"native/host.c\"]），实际是{}",
                            other.kind()
                        ),
                    )),
                }
                continue;
            }
            let Some(text) = value.as_str() else {
                errors.push(ManifestDiagnostic {
                    line: *line,
                    severity: Severity::Error,
                    message: format!("[{section}].{key} 需要字符串，实际是{}", value.kind()),
                });
                continue;
            };
            let text = text.to_string();
            match (section.as_str(), key.as_str()) {
                ("project", "name") => {
                    if is_package_name(&text) {
                        loaded.manifest.project.name = Some(text);
                    } else {
                        errors.push(invalid(
                            *line,
                            &format!(
                                "[project].name = \"{text}\" 不是合法包名（[a-z0-9][a-z0-9-]*[a-z0-9]）"
                            ),
                        ));
                    }
                }
                ("project", "version") => {
                    if is_semver(&text) {
                        loaded.manifest.project.version = Some(text);
                    } else {
                        errors.push(invalid(
                            *line,
                            &format!("[project].version = \"{text}\" 不是 SemVer 2.0.0 字面量"),
                        ));
                    }
                }
                ("project", "entry") | ("project", "source") | ("build", "out") => {
                    if is_absolute_path(&text) {
                        errors.push(invalid(
                            *line,
                            &format!("[{section}].{key} = \"{text}\" 必须是相对清单目录的路径"),
                        ));
                    } else if key == "entry" {
                        loaded.manifest.project.entry = Some(text);
                    } else if key == "source" {
                        loaded.manifest.project.source = Some(text);
                    } else {
                        loaded.manifest.build.out = Some(text);
                    }
                }
                ("build", "opt") => match text.parse::<u8>() {
                    Ok(level @ 0..=3) => loaded.manifest.build.opt = Some(level),
                    _ => errors.push(invalid(
                        *line,
                        &format!("[build].opt = \"{text}\" 需要 0 / 1 / 2 / 3"),
                    )),
                },
                ("build", "backend") => match text.as_str() {
                    "c" => loaded.manifest.build.backend = Some(Backend::C),
                    "llvm" => loaded.manifest.build.backend = Some(Backend::Llvm),
                    other => errors.push(invalid(
                        *line,
                        &format!("[build].backend = \"{other}\" 需要 \"c\" 或 \"llvm\""),
                    )),
                },
                ("toolchain", "executable") => {
                    // 只存不消费：构建不会去执行另一个版本的 henosis（0032 D6-5）。
                    loaded.manifest.toolchain.executable = Some(text);
                }
                _ => {}
            }
        }
    }
}

fn invalid(line: usize, message: &str) -> ManifestDiagnostic {
    ManifestDiagnostic {
        line,
        severity: Severity::Error,
        message: message.to_string(),
    }
}

/// [dependencies] 段：键 = 包名，值 = 版本约束。
fn apply_dependency_versions(
    entries: &BTreeMap<String, (Value, usize)>,
    loaded: &mut Loaded,
    errors: &mut Vec<ManifestDiagnostic>,
) {
    for (name, (value, line)) in entries {
        if name == "version" || name == "owner" {
            loaded.warnings.push(ManifestDiagnostic {
                line: *line,
                severity: Severity::Warning,
                message: format!(
                    "[dependencies].{name} 不是依赖名（依赖写成 [dependencies] 下的 名字 = 版本）"
                ),
            });
            continue;
        }
        if !is_package_name(name) {
            errors.push(invalid(
                *line,
                &format!("依赖名 \"{name}\" 不合法（[a-z0-9][a-z0-9-]*[a-z0-9]，不能含 /）"),
            ));
            continue;
        }
        match value {
            Value::Table(_) => errors.push(invalid(
                *line,
                &format!("依赖 {name} 请写成 [dependencies.{name}] 子表，不要用内联表"),
            )),
            other => {
                let Some(constraint) = other.as_str() else {
                    errors.push(invalid(
                        *line,
                        &format!("依赖 {name} 需要版本约束字符串，实际是{}", other.kind()),
                    ));
                    continue;
                };
                if !is_version_constraint(constraint) {
                    errors.push(invalid(
                        *line,
                        &format!(
                            "依赖 {name} 的版本约束 \"{constraint}\" 不合法（精确 1.2.3 或区间 >=1.2.0, <2.0.0；不用 ^ / ~）"
                        ),
                    ));
                    continue;
                }
                let spec = loaded
                    .manifest
                    .dependencies
                    .entry(name.clone())
                    .or_default();
                spec.version = Some(constraint.to_string());
            }
        }
    }
}

/// [dependencies.<name>]: owner / version / git / tag / rev / path。
fn apply_dependency_table(
    name: &str,
    entries: &BTreeMap<String, (Value, usize)>,
    loaded: &mut Loaded,
    errors: &mut Vec<ManifestDiagnostic>,
) {
    let first_line = entries.values().next().map(|(_, line)| *line).unwrap_or(1);
    if !is_package_name(name) {
        errors.push(invalid(
            first_line,
            &format!("依赖名 \"{name}\" 不合法（不能含 /，owner 是独立字段）"),
        ));
        return;
    }
    let mut spec = DependencySpec::default();
    for (key, (value, line)) in entries {
        if !DEPENDENCY_FIELDS.contains(&key.as_str()) {
            loaded.warnings.push(ManifestDiagnostic {
                line: *line,
                severity: Severity::Warning,
                message: format!(
                    "未知的键 \"[dependencies.{name}].{key}\"（支持 {}，已忽略）",
                    DEPENDENCY_FIELDS.join(" / ")
                ),
            });
            continue;
        }
        let Some(text) = value.as_str().map(str::to_string) else {
            errors.push(invalid(
                *line,
                &format!(
                    "[dependencies.{name}].{key} 需要字符串，实际是{}",
                    value.kind()
                ),
            ));
            continue;
        };
        match key.as_str() {
            "owner" => {
                if is_owner(&text) {
                    spec.owner = Some(text);
                } else {
                    errors.push(invalid(
                        *line,
                        &format!(
                            "[dependencies.{name}].owner = \"{text}\" 不合法（小写字母 / 数字 / 短横线；std、core、extra 保留）"
                        ),
                    ));
                }
            }
            "version" => {
                if is_version_constraint(&text) {
                    spec.version = Some(text);
                } else {
                    errors.push(invalid(
                        *line,
                        &format!(
                            "[dependencies.{name}].version = \"{text}\" 不合法（精确或区间，不用 ^ / ~）"
                        ),
                    ));
                }
            }
            "git" => spec.git = Some(text),
            "tag" => spec.tag = Some(text),
            "rev" => spec.rev = Some(text),
            "path" => spec.path = Some(text),
            _ => {}
        }
    }
    let sources = usize::from(spec.version.is_some())
        + usize::from(spec.git.is_some())
        + usize::from(spec.path.is_some());
    if sources != 1 {
        errors.push(invalid(
            first_line,
            &format!(
                "[dependencies.{name}] 必须给出 version / git / path 中的恰好一个（本地 path 是当前唯一可加载的来源）"
            ),
        ));
        return;
    }
    loaded.manifest.dependencies.insert(name.to_string(), spec);
}
/// 读一个值。
fn read_value(sc: &mut Scanner<'_>) -> Result<Value, String> {
    match sc.peek() {
        Some('"') | Some('\'') => read_string(sc).map(Value::Str),
        Some('[') => read_bracketed(sc, '[', ']').map(Value::Array),
        Some('{') => read_bracketed(sc, '{', '}').map(Value::Table),
        None => Err("缺少值（等号后面是空的）".into()),
        _ => read_scalar(sc),
    }
}

fn read_string(sc: &mut Scanner<'_>) -> Result<String, String> {
    let quote = sc.bump().ok_or_else(|| "缺少值".to_string())?;
    let triple: String = std::iter::repeat_n(quote, 3).collect();
    let multi = sc.src[sc.pos..].starts_with(&triple);
    if multi {
        sc.pos += 3;
    }
    let mut out = String::new();
    loop {
        let Some(ch) = sc.peek() else {
            return Err(if multi {
                format!("多行字符串没有闭合（缺少 {triple}）")
            } else {
                "字符串没有闭合（缺少结尾引号）".into()
            });
        };
        if !multi && ch == '\n' {
            return Err("字符串没有闭合（一行内必须有结尾引号）".into());
        }
        if ch == quote {
            if !multi {
                sc.bump();
                return Ok(out);
            }
            if sc.src[sc.pos..].starts_with(&triple) {
                sc.pos += 3;
                return Ok(out);
            }
        }
        if quote == '"' && ch == '\\' {
            sc.bump();
            out.push(read_escape(sc)?);
            continue;
        }
        out.push(ch);
        sc.bump();
    }
}

fn read_escape(sc: &mut Scanner<'_>) -> Result<char, String> {
    let Some(ch) = sc.bump() else {
        return Err("转义符后面缺少字符".into());
    };
    Ok(match ch {
        'b' => '\u{8}',
        't' => '\t',
        'n' => '\n',
        'f' => '\u{c}',
        'r' => '\r',
        '"' => '"',
        '\\' => '\\',
        'u' | 'U' => {
            let width = if ch == 'u' { 4 } else { 8 };
            let mut hex = String::new();
            for _ in 0..width {
                match sc.peek() {
                    Some(digit) if digit.is_ascii_hexdigit() => {
                        hex.push(digit);
                        sc.bump();
                    }
                    _ => {
                        return Err(format!("非法的 Unicode 转义（需要 {width} 位十六进制）"));
                    }
                }
            }
            let code =
                u32::from_str_radix(&hex, 16).map_err(|_| "非法的 Unicode 转义".to_string())?;
            char::from_u32(code)
                .ok_or_else(|| "非法的 Unicode 转义（超出 U+10FFFF 或落在代理区）".to_string())?
        }
        other => {
            return Err(format!(
                "非法的转义 \"\\{other}\"（Windows 路径请用单引号字符串或正斜杠）"
            ));
        }
    })
}

fn read_bracketed(sc: &mut Scanner<'_>, open: char, close: char) -> Result<String, String> {
    let start = sc.pos;
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    while let Some(ch) = sc.bump() {
        if let Some(active) = quote {
            if active == '"' && ch == '\\' {
                sc.bump();
                continue;
            }
            if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            continue;
        }
        if ch == '#' {
            while matches!(sc.peek(), Some(next) if next != '\n') {
                sc.bump();
            }
            continue;
        }
        if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Ok(sc.src[start..sc.pos].to_string());
            }
        }
    }
    Err(if open == '[' {
        "数组没有闭合（缺少 ]）".into()
    } else {
        "内联表没有闭合（缺少 }）".into()
    })
}

/// 解析一个**字符串数组**的原文（`[ \"a\", \"b\" ]`），供 `[build].link` 使用（ADR 0043 D6）。
///
/// `Value::Array` 保存的是数组原文（含方括号），这里只从里面取出带引号的元素：
/// 裸标量（`link = [host.c]`）明确拒绝——`host.c` 与带引号的写法在 TOML 里是两种完全
/// 不同的东西，放过去就等于自己发明一种语法。
fn read_string_array(raw: &str) -> Result<Vec<String>, String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        match ch {
            '[' | ']' | ',' | ' ' | '\t' | '\n' | '\r' => {
                index += 1;
            }
            '#' => {
                while index < chars.len() && chars[index] != '\n' {
                    index += 1;
                }
            }
            '\"' | '\'' => {
                let quote = ch;
                index += 1;
                let mut text = String::new();
                let mut closed = false;
                while index < chars.len() {
                    let current = chars[index];
                    if quote == '\"' && current == '\\' {
                        index += 1;
                        match chars.get(index).copied() {
                            Some('n') => text.push('\n'),
                            Some('t') => text.push('\t'),
                            Some('r') => text.push('\r'),
                            Some(other) => text.push(other),
                            None => return Err("字符串没有闭合（缺少结尾引号）".to_string()),
                        }
                        index += 1;
                        continue;
                    }
                    if current == quote {
                        index += 1;
                        closed = true;
                        break;
                    }
                    text.push(current);
                    index += 1;
                }
                if !closed {
                    return Err("字符串没有闭合（缺少结尾引号）".to_string());
                }
                out.push(text);
            }
            other => {
                return Err(format!(
                    "元素必须是带引号的字符串（遇到 {other}）；例如 link = [\"native/host.c\"]"
                ));
            }
        }
    }
    Ok(out)
}

fn read_scalar(sc: &mut Scanner<'_>) -> Result<Value, String> {
    let start = sc.pos;
    while let Some(ch) = sc.peek() {
        if ch == '\n' || ch == '#' {
            break;
        }
        sc.bump();
    }
    let text = sc.src[start..sc.pos].trim();
    if text.is_empty() {
        return Err("缺少值（等号后面是空的）".into());
    }
    if !text
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || "_+-.:,TZ ".contains(ch))
    {
        return Err(format!("无法识别的值 \"{text}\"（字符串需要加引号）"));
    }
    Ok(Value::Scalar(text.to_string()))
}

/// 段名：字母数字下划线短横线，可用点分段。
fn is_table_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        })
}

/// 包名：[a-z0-9][a-z0-9-]*[a-z0-9]，不能含 /（D2 的兼容性约束）。
pub fn is_package_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some(first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    if bytes.len() > 1 && bytes[bytes.len() - 1] == b'-' {
        return false;
    }
    bytes
        .iter()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

/// owner：包名规则，且 std / core / extra 是保留层名。
fn is_owner(name: &str) -> bool {
    is_package_name(name) && !matches!(name, "std" | "core" | "extra")
}

/// SemVer 2.0.0 字面量（只校验形状：major.minor.patch[-pre][+build]）。
fn is_semver(text: &str) -> bool {
    let core = text.split(['-', '+']).next().unwrap_or_default();
    let segments: Vec<&str> = core.split('.').collect();
    segments.len() == 3
        && segments
            .iter()
            .all(|segment| !segment.is_empty() && segment.chars().all(|ch| ch.is_ascii_digit()))
}

/// 版本约束：精确 1.2.3，或逗号分隔的区间 >=1.2.0, <2.0.0；不接受 ^ / ~。
pub fn is_version_constraint(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.split(',').all(|part| {
        let part = part.trim();
        if part.is_empty() {
            return false;
        }
        let rest = ["<=", ">=", "==", "<", ">", "="]
            .iter()
            .find_map(|op| part.strip_prefix(op))
            .unwrap_or(part)
            .trim();
        if rest.is_empty() || rest.contains('^') || rest.contains('~') || rest.contains('*') {
            return false;
        }
        is_semver(rest)
    })
}

/// 绝对路径判定：entry / source / out 都必须是相对清单目录的路径。
fn is_absolute_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.starts_with('/')
        || text.starts_with('\\')
        || text.starts_with("~/")
        || (bytes.len() >= 2 && bytes[1] == b':')
}
#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(text: &str) -> Loaded {
        parse(text, Path::new("/pkg/henosis.toml")).expect("应当解析成功")
    }

    fn parse_err(text: &str) -> String {
        parse(text, Path::new("/pkg/henosis.toml")).expect_err("应当报错")
    }

    #[test]
    fn parses_project_and_build_sections() {
        let loaded = parse_ok(concat!(
            "[project]\n",
            "name = \"demo\"\n",
            "version = \"0.1.0\"\n",
            "entry = \"src/main.henosis\"\n",
            "source = \"src\"\n",
            "\n",
            "[build]\n",
            "out = \"dist\"\n",
            "opt = 3\n",
            "backend = \"llvm\"\n",
        ));
        let manifest = &loaded.manifest;
        assert_eq!(manifest.project.name.as_deref(), Some("demo"));
        assert_eq!(manifest.project.version.as_deref(), Some("0.1.0"));
        assert_eq!(manifest.build.opt, Some(3));
        assert_eq!(manifest.build.backend, Some(Backend::Llvm));
        assert_eq!(manifest.root, PathBuf::from("/pkg"));
        assert_eq!(
            manifest.entry_path().unwrap(),
            PathBuf::from("/pkg/src/main.henosis")
        );
        assert_eq!(
            manifest.source_root(Path::new("/pkg/src/main.henosis")),
            PathBuf::from("/pkg/src")
        );
        assert_eq!(manifest.out_dir(), PathBuf::from("/pkg/dist"));
        assert_eq!(
            manifest.artifact_name(Path::new("/pkg/src/main.henosis")),
            "demo"
        );
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    }

    #[test]
    fn missing_optional_keys_fall_back() {
        let loaded = parse_ok("[project]\nname = \"app\"\n");
        let manifest = &loaded.manifest;
        // 没写 entry：由命令行给；没写 source：源码根 = 入口文件目录（0032 D1）。
        assert!(manifest.entry_path().is_none());
        assert_eq!(
            manifest.source_root(Path::new("/pkg/src/app/main.henosis")),
            PathBuf::from("/pkg/src/app")
        );
        // 没写 out：默认 target。
        assert_eq!(manifest.out_dir(), PathBuf::from("/pkg/target"));
    }

    #[test]
    fn syntax_error_reports_line_number() {
        let message = parse_err("[project]\nname = \"x\"\n[toolchain\nexecutable = \"a\"\n");
        assert!(message.contains("henosis.toml:3:"), "{message}");
        assert!(message.contains("表头没有闭合"), "{message}");
    }

    #[test]
    fn unknown_key_warns_but_keeps_going() {
        let loaded = parse_ok("[build]\noptimise = \"2\"\nopt = 1\n");
        assert_eq!(loaded.manifest.build.opt, Some(1));
        assert_eq!(loaded.warnings.len(), 1);
        assert_eq!(loaded.warnings[0].line, 2);
        assert_eq!(loaded.warnings[0].severity, Severity::Warning);
        assert!(loaded.warnings[0].message.contains("optimise"));
    }

    #[test]
    fn unknown_section_is_ignored() {
        let loaded = parse_ok("[lint]\nrules = \"all\"\n[whatever]\nx = 1\n");
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    }

    #[test]
    fn invalid_values_are_errors() {
        for (text, needle) in [
            ("[build]\nopt = 9\n", "[build].opt"),
            ("[build]\nbackend = \"java\"\n", "[build].backend"),
            ("[project]\nname = \"Demo\"\n", "[project].name"),
            ("[project]\nversion = \"1.0\"\n", "[project].version"),
            (
                "[project]\nentry = \"C:/abs/main.henosis\"\n",
                "相对清单目录",
            ),
        ] {
            let message = parse_err(text);
            assert!(message.contains(needle), "{text} → {message}");
        }
    }

    #[test]
    fn dependency_shapes_are_validated_not_fetched() {
        let loaded = parse_ok(concat!(
            "[dependencies]\n",
            "util = \"1.2.3\"\n",
            "\n",
            "[dependencies.bar]\n",
            "owner = \"acme\"\n",
            "git = \"https://example.invalid/bar.git\"\n",
            "tag = \"v1.0.0\"\n",
        ));
        assert_eq!(
            loaded.manifest.dependencies["util"].version.as_deref(),
            Some("1.2.3")
        );
        let bar = &loaded.manifest.dependencies["bar"];
        assert_eq!(bar.owner.as_deref(), Some("acme"));
        assert_eq!(bar.tag.as_deref(), Some("v1.0.0"));
        // 依赖名不能含 /：owner 是独立字段（D2 的兼容性约束）。
        // 带引号的表头不在 toml.ts 的子集里，所以这里必须是**报错**而不是静默当成包名。
        let quoted = parse_err("[dependencies.\"acme/bar\"]\nversion = \"1.0.0\"\n");
        assert!(quoted.contains("表头语法错误"), "{quoted}");
        assert!(parse_err("[dependencies]\nAcme = \"1.0.0\"\n").contains("依赖名"));
        // 版本约束只接受精确或区间，不接受 ^ / ~。
        assert!(parse_err("[dependencies]\nutil = \"^1.2.3\"\n").contains("版本约束"));
        // 子表必须恰好给出 version / git / path 之一。
        assert!(parse_err("[dependencies.bar]\nowner = \"acme\"\n").contains("恰好一个"));
    }

    #[test]
    fn toolchain_is_parsed_but_not_consumed() {
        let loaded = parse_ok("[toolchain]\nexecutable = \"C:/nowhere/henosis.exe\"\n");
        assert_eq!(
            loaded.manifest.toolchain.executable.as_deref(),
            Some("C:/nowhere/henosis.exe")
        );
        // 清单层面不做任何路径存在性检查：那是编辑器的事（0032 D6-5）。
        assert_eq!(loaded.manifest.out_dir(), PathBuf::from("/pkg/target"));
    }

    #[test]
    fn version_constraint_shapes() {
        for ok in ["1.2.3", ">=1.2.0, <2.0.0", "=1.0.0"] {
            assert!(is_version_constraint(ok), "{ok} 应当合法");
        }
        for bad in ["^1.2.3", "~1.2", "1.2", "*", ""] {
            assert!(!is_version_constraint(bad), "{bad} 应当非法");
        }
    }

    #[test]
    fn finds_nearest_manifest_upwards() {
        let dir =
            std::env::temp_dir().join(format!("henosis-manifest-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pkg/src/app")).unwrap();
        std::fs::write(dir.join("pkg/henosis.toml"), "[project]\nname = \"p\"\n").unwrap();
        let found = find_manifest(&dir.join("pkg/src/app")).expect("应当找到清单");
        assert_eq!(found, dir.join("pkg/henosis.toml"));
        // 文件参数从它的目录往上找。
        assert_eq!(
            find_manifest(&dir.join("pkg/src/app/main.henosis")).unwrap(),
            dir.join("pkg/henosis.toml")
        );
        assert!(find_manifest(&dir.join("pkg/src/app/nonexistent.henosis")).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
