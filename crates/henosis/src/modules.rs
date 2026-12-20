//! 模块解析（见 docs/decisions/0008-module-resolution.md、0032 D4/D5）。
//!
//! 规则（0032 D4 的四种形态，没有第五种）：
//!   ./x  与 ../x  相对于导入者文件
//!   a.b.c         相对于**源码根**：<源码根>/a/b/c.henosis
//!   @core/… @std/…  **内建模块表**优先（不碰磁盘），其次 <lib 根>/…
//!   @<owner>/<pkg> 由本地 path 包图解析（0032 §9）；找不到时回退 <lib 根>
//! lib 根默认取环境变量 HENOSIS_LIB，其次 <可执行文件>/../lib，再次项目根。

use crate::parser::{Node, NodeKind};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 一个已解析成磁盘文件或内建模块的 import 目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// 磁盘上的 .henosis 文件。
    File(PathBuf),
    /// 内建标准库模块（@core/… / @std/…）：由编译期模块表提供，不碰磁盘。
    Builtin(String),
}

impl Resolved {
    /// 诊断里给人看的路径；内建模块显示模块名，**不泄漏磁盘布局**（0032 D5）。
    pub fn display(&self) -> String {
        match self {
            Resolved::File(path) => path.display().to_string(),
            Resolved::Builtin(module) => format!("{module}（内建模块，见 docs/stdlib）"),
        }
    }

    /// 磁盘路径；内建模块没有。
    pub fn file(&self) -> Option<&Path> {
        match self {
            Resolved::File(path) => Some(path),
            Resolved::Builtin(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Resolver {
    /// 磁盘上找 @extra 与实验包的根（0008:13 的前两级不变）。
    pub lib_root: PathBuf,
    /// 点分模块名的根 = 包的**源码根**（0032 D1；无清单时退化为入口文件目录）。
    pub project_root: PathBuf,
    /// 已加载的本地 path 依赖（key = `owner/name`）。
    packages: BTreeMap<String, crate::manifest::LocalPackage>,
    /// 根包的清单根：用来判断一个文件属于根包还是（可能嵌套在其中的）依赖包。
    root_package_root: Option<PathBuf>,
}

impl Resolver {
    pub fn new(project_root: &Path) -> Self {
        let lib_root = std::env::var("HENOSIS_LIB")
            .map(PathBuf::from)
            .ok()
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|exe| exe.parent().map(|p| p.join("../lib")))
                    .filter(|p| p.exists())
            })
            .unwrap_or_else(|| project_root.to_path_buf());
        Resolver {
            lib_root,
            project_root: project_root.to_path_buf(),
            packages: BTreeMap::new(),
            root_package_root: None,
        }
    }

    /// 挂上已加载的本地 path 包图（0032 §9）。
    pub fn attach_packages(&mut self, graph: &crate::manifest::PackageGraph) {
        self.packages = graph.packages.clone();
        self.root_package_root = Some(graph.root.manifest.root.clone());
    }

    /// 按文件位置构造解析器：最近的清单 → 源码根 + 本地 path 包图。
    /// 没有清单（匿名文件）时沿用旧的「入口文件目录」行为；清单或包图有错时返回 Err，
    /// 由调用方显式处理：lint 推 manifest-error 诊断，LSP 跳过跨文件查找。
    pub fn try_for_file(path: &Path) -> Result<Self, String> {
        let parent = path.parent().unwrap_or(Path::new("."));
        let Some(manifest_path) = crate::manifest::find_manifest(path) else {
            return Ok(Self::new(parent));
        };
        let Some(loaded) = crate::manifest::load(&manifest_path)? else {
            return Err(format!("找不到清单 {}", manifest_path.display()));
        };
        let source_root = loaded.manifest.source_root(path);
        let graph = crate::manifest::PackageGraph::load(&loaded.manifest, &source_root)?;
        let mut resolver = Self::new(&source_root);
        resolver.attach_packages(&graph);
        Ok(resolver)
    }

    /// 一个文件所属包的源码根：依赖包按清单根的最长前缀判定；否则是根包。
    fn source_root_for(&self, importer: &Path) -> PathBuf {
        let importer =
            std::fs::canonicalize(importer).unwrap_or_else(|_| importer.to_path_buf());
        let mut best: Option<(usize, PathBuf)> = None;
        if let Some(root) = &self.root_package_root {
            let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            if importer.starts_with(&root) {
                best = Some((root.as_os_str().len(), self.project_root.clone()));
            }
        }
        for package in self.packages.values() {
            let root = std::fs::canonicalize(&package.manifest.root)
                .unwrap_or_else(|_| package.manifest.root.clone());
            if importer.starts_with(&root) {
                let len = root.as_os_str().len();
                if best.as_ref().map_or(true, |(best_len, _)| len > *best_len) {
                    best = Some((len, package.source_root.clone()));
                }
            }
        }
        best.map(|(_, root)| root)
            .unwrap_or_else(|| self.project_root.clone())
    }

    /// 解析 `@<owner>/<pkg>[/<模块>]`（0032 §9）：
    /// - `@owner/pkg` → 依赖清单的 `[project].entry`；
    /// - `@owner/pkg/a/b`（也接受 `a.b`）→ 依赖源码根下的 `a/b.henosis`。
    /// 不在已加载的 path 依赖里时返回 Ok(None)，让调用方回退旧的 lib_root 查找。
    fn resolve_package(&self, module: &str, rest: &str) -> Result<Option<Resolved>, String> {
        let segments: Vec<&str> = rest.split('/').collect();
        if segments.len() < 2 || segments[0].is_empty() || segments[1].is_empty() {
            return Ok(None);
        }
        let key = format!("{}/{}", segments[0], segments[1]);
        let Some(package) = self.packages.get(&key) else {
            return Ok(None);
        };
        if segments.len() == 2 {
            let Some(entry) = package.manifest.entry_path() else {
                return Err(format!(
                    "依赖 @{key} 的清单没有 [project].entry：请写 @{key}/<模块>，或在被依赖包的清单里补上 [project].entry"
                ));
            };
            if !entry.is_file() {
                return Err(format!(
                    "依赖 @{key} 的入口文件不存在：{}（[project].entry）",
                    entry.display()
                ));
            }
            return Ok(Some(Resolved::File(
                std::fs::canonicalize(&entry).unwrap_or(entry),
            )));
        }
        let mut path = package.source_root.clone();
        for segment in &segments[2..] {
            if segment.is_empty() || segment.contains('\\') || segment.contains(':') {
                return Err(format!("无效的模块名：{module}"));
            }
            for part in segment.split('.') {
                if part.is_empty()
                    || part == "."
                    || part == ".."
                    || part.contains('\\')
                    || part.contains(':')
                {
                    return Err(format!(
                        "无效的模块名：{module}（@<owner>/<pkg>/<模块> 内不能有 .. 或空段）"
                    ));
                }
                path.push(part);
            }
        }
        path.set_extension("henosis");
        if path.is_file() {
            return Ok(Some(Resolved::File(
                std::fs::canonicalize(&path).unwrap_or(path),
            )));
        }
        Err(format!(
            "找不到模块 {module}（依赖 @{key} 的源码根 {} 下没有 {}）",
            package.source_root.display(),
            path.strip_prefix(&package.source_root)
                .unwrap_or(&path)
                .display()
        ))
    }

    /// 完整解析：内建模块表优先于磁盘（0032 D5）。
    pub fn resolve_module(&self, importer: &Path, module: &str) -> Result<Resolved, String> {
        if module.is_empty() {
            return Err("模块路径为空".into());
        }
        if let Some(rest) = module.strip_prefix('@') {
            // 先查内建模块表：@core/* 与 @std/* 由它解析，永远不碰磁盘。
            if let Some(name) = crate::stdlib_members::module_name(module) {
                return Ok(Resolved::Builtin(name.to_string()));
            }
            // 层名合法但模块不存在：只可能是写错，必须是 error 且**不含磁盘路径**。
            if let Some(layer) = module.strip_prefix('@').and_then(layer_of)
                && matches!(layer, "core" | "std")
            {
                return Err(format!(
                    "找不到模块 {module}（内建标准库没有这个模块，见 docs/stdlib）"
                ));
            }
            // 本地 path 依赖（0032 §9）：@<owner>/<pkg> 或 @<owner>/<pkg>/<模块>。
            if let Some(found) = self.resolve_package(module, rest)? {
                return Ok(found);
            }
            let candidate = self.lib_root.join(format!("{rest}.henosis"));
            if candidate.exists() {
                return Ok(Resolved::File(candidate));
            }
            let segments: Vec<&str> = rest.split('/').collect();
            if segments.len() >= 2
                && segments[0] != "extra"
                && !segments[0].is_empty()
                && !segments[1].is_empty()
            {
                return Err(format!(
                    "未声明依赖 @{}/{}：找不到模块 {module}（在清单里写 [dependencies.{}] owner = \"{}\" path = \"…\"，并确认被依赖包的 [project].name 为 \"{}\"；也查找了 {}）",
                    segments[0],
                    segments[1],
                    segments[1],
                    segments[0],
                    segments[1],
                    candidate.display()
                ));
            }
            return Err(format!(
                "找不到模块 {module}（查找 {}）",
                candidate.display()
            ));
        }
        let candidate = self.resolve(importer, module)?;
        Ok(Resolved::File(candidate))
    }


    pub fn resolve(&self, importer: &Path, module: &str) -> Result<PathBuf, String> {
        if module.is_empty() {
            return Err("模块路径为空".into());
        }
        if module.starts_with('@') {
            return match self.resolve_module(importer, module)? {
                Resolved::File(path) => Ok(path),
                // 内建模块没有磁盘路径，但它**确实存在**（在编译期模块表里）。
                // 这里返回一个永远不会被创建出来的占位路径（尖括号在 Windows 上是非法文件名）：
                // 「解析成功」必须与「有没有磁盘文件」分开，否则 lint 会对合法的 @std/net 报找不到。
                // 需要区分两者的调用方用 resolve_module / resolves。
                Resolved::Builtin(name) => Ok(PathBuf::from(format!("<builtin>/{name}"))),
            };
        }
        let relative = module.starts_with("./") || module.starts_with("../");
        let importer_root = self.source_root_for(importer);
        let candidate = if relative {
            let base = importer.parent().unwrap_or(Path::new("."));
            base.join(format!("{module}.henosis"))
        } else if module.contains('.') && !module.contains('/') {
            // 点分模块名：相对源码根，与文件结构一一对应
            let candidate = match path_from_namespace(module, &importer_root) {
                Some(path) => path,
                None => return Err(format!("无效的模块名：{module}")),
            };
            if candidate.exists() {
                return Ok(candidate);
            }
            return Err(format!(
                "找不到模块 {module}（按源码根 {} 查找 {}）",
                importer_root.display(),
                candidate.display()
            ));
        } else {
            return Err(format!("模块路径必须以 ./ ../ @ 开头，或点分模块名：{module}"));
        };
        if candidate.exists() {
            Ok(candidate)
        } else {
            Err(format!("找不到模块 {module}（查找 {}）", candidate.display()))
        }
    }
}

/// @ 之后的第一个路径段（层名或 owner）。
fn layer_of(rest: &str) -> Option<&str> {
    rest.split('/').next().filter(|segment| !segment.is_empty())
}

/// 从 import 语句里取出模块路径。
pub fn module_path_of(import: &Node) -> Option<String> {
    // 解析器已经把模块路径写在 text 上
    if let Some(text) = import.text.clone() {
        if text.starts_with('@')
            || text.starts_with("./")
            || text.starts_with("../")
            || is_dotted_module(&text)
        {
            return Some(text);
        }
    }
    let text = import.text.clone()?;
    let rest = text.strip_prefix("import")?.trim();
    if let Some(index) = rest.find(" from ") {
        return Some(rest[index + 6..].trim().to_string());
    }
    let head = rest.split(" as ").next()?.trim();
    if head.is_empty() {
        None
    } else {
        Some(head.to_string())
    }
}

/// 推断源码根：从文件所在目录向上，找到第一条使 namespace 能对上路径的目录。
pub fn scan_root(hint: &Path, path: &Path) -> std::path::PathBuf {
    let parsed = std::fs::read_to_string(path)
        .ok()
        .map(|src| crate::parser::parse(&src))
        .and_then(|parsed| namespace_of(&parsed.root));
    let Some(declared) = parsed else {
        return hint.to_path_buf();
    };
    let depth = declared.split('.').count().saturating_sub(1);
    let mut candidate = hint.to_path_buf();
    for _ in 0..depth {
        match candidate.parent() {
            Some(parent) => candidate = parent.to_path_buf(),
            None => break,
        }
    }
    candidate
}

/// 点分模块名：每段是标识符，至少两段（单段歧义太大）。
pub fn is_dotted_module(name: &str) -> bool {
    if name.contains('/') || name.contains(' ') || name.contains('"') {
        return false;
    }
    let segments: Vec<&str> = name.split('.').collect();
    segments.len() >= 2
        && segments.iter().all(|s| {
            !s.is_empty()
                && s.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// 收集顶层 import 的模块路径。
pub fn imports_of(root: &Node) -> Vec<String> {
    root.children
        .iter()
        .filter(|c| c.kind == NodeKind::Import)
        .filter_map(module_path_of)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    #[test]
    fn extracts_module_paths() {
        let src = "import { read, write } from @std/core/io\nimport @std/web/http as http\n";
        let parsed = parse(src);
        assert_eq!(
            imports_of(&parsed.root),
            vec!["@std/core/io".to_string(), "@std/web/http".to_string()]
        );
    }

    #[test]
    fn namespace_matches_path() {
        let root = Path::new("/src");
        let cases = [
            ("/src/demo/math.henosis", "demo.math"),
            ("/src/app/models/user.henosis", "app.models.user"),
            ("/src/main.henosis", "main"),
        ];
        for (path, expected) in cases {
            assert_eq!(
                namespace_from_path(Path::new(path), root).as_deref(),
                Some(expected)
            );
        }
        assert_eq!(
            path_from_namespace("demo.math", root).unwrap(),
            Path::new("/src/demo/math.henosis")
        );
    }

    #[test]
    fn dotted_module_names_are_recognized() {
        assert!(is_dotted_module("demo.math"));
        assert!(is_dotted_module("app.models.user"));
        assert!(!is_dotted_module("demo"));
        assert!(!is_dotted_module("./demo.math"));
        assert!(!is_dotted_module("demo/math"));
    }

    #[test]
    fn namespace_and_usings_are_readable() {
        let src = "namespace app.models.user\n\nusing app.core\n\nfn f() -> Integer => 1\n";
        let parsed = crate::parser::parse(src);
        assert_eq!(namespace_of(&parsed.root).as_deref(), Some("app.models.user"));
        assert_eq!(usings_of(&parsed.root), vec!["app.core".to_string()]);
        assert_eq!(declared_names(&parsed.root), vec![("f".to_string(), "fn")]);
    }

    #[test]
    fn import_filter_parses_show() {
        let src = "import ./helper as h show add, sub\n";
        let parsed = crate::parser::parse(src);
        let import = parsed.root.children.first().unwrap();
        let (mode, names) = import_filter(import).unwrap();
        assert_eq!(mode, "show");
        assert_eq!(names, vec!["add".to_string(), "sub".to_string()]);
    }

    #[test]
    fn load_graph_orders_dependencies_first() {
        let dir = std::env::temp_dir().join("henosis-loader-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("leaf.henosis"), "fn leaf() -> Integer => 1\n").unwrap();
        std::fs::write(
            dir.join("mid.henosis"),
            "import ./leaf\nfn mid() -> Integer => leaf()\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("main.henosis"),
            "import ./mid\nprint(mid())\n",
        )
        .unwrap();

        let units = load_graph(&dir.join("main.henosis")).unwrap();
        let names: Vec<String> = units
            .iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["leaf.henosis", "mid.henosis", "main.henosis"]);
    }

    #[test]
    fn load_graph_is_cycle_safe() {
        let dir = std::env::temp_dir().join("henosis-loader-cycle");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.henosis"), "import ./b\nfn a() -> Integer => 1\n").unwrap();
        std::fs::write(dir.join("b.henosis"), "import ./a\nfn b() -> Integer => 2\n").unwrap();
        let units = load_graph(&dir.join("a.henosis")).unwrap();
        assert_eq!(units.len(), 2);
    }

    #[test]
    fn resolves_relative_and_lib_paths() {
        let dir = std::env::temp_dir().join("henosis-module-test");
        let lib = dir.join("lib");
        let project = dir.join("proj");
        std::fs::create_dir_all(lib.join("extra/retry")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(lib.join("extra/retry/index.henosis"), "").unwrap();
        std::fs::write(project.join("helper.henosis"), "").unwrap();

        let mut resolver = Resolver::new(&project);
        resolver.lib_root = lib.clone();
        let importer = project.join("main.henosis");
        // @extra/* 走磁盘（0008:13 的前两级不变）。
        assert!(resolver.resolve(&importer, "@extra/retry/index").is_ok());
        assert!(resolver.resolve(&importer, "./helper").is_ok());
        assert!(resolver.resolve(&importer, "@extra/missing").is_err());
        assert!(resolver.resolve(&importer, "bare/name").is_err());
    }

    #[test]
    fn builtin_std_modules_short_circuit_disk() {
        // 0032 D5：@core/* 与 @std/* 由编译期模块表解析，**优先于磁盘**。
        // 即使 lib 根下真的躺着同名文件，也必须命中内建表。
        let dir = std::env::temp_dir().join("henosis-module-builtin");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("std")).unwrap();
        std::fs::write(dir.join("std/net.henosis"), "fn fetch() -> Integer => 1\n").unwrap();

        let mut resolver = Resolver::new(&dir);
        resolver.lib_root = dir.clone();
        let importer = dir.join("main.henosis");
        assert_eq!(
            resolver.resolve_module(&importer, "@std/net").unwrap(),
            Resolved::Builtin("@std/net".to_string())
        );
        // 层名合法但模块不存在：error，且文案不含磁盘路径。
        let error = resolver.resolve_module(&importer, "@std/nosuch").unwrap_err();
        assert!(error.contains("内建标准库没有这个模块"), "{error}");
        assert!(!error.contains(".henosis"), "文案泄漏了磁盘路径：{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 依赖图的加载选项（0032 D1：包根 / 源码根由清单决定）。
#[derive(Debug, Clone, Default)]
pub struct GraphOptions<'a> {
    /// 点分模块名与命名空间校验的根。None = 入口文件所在目录（与今天逐字节等价）。
    pub source_root: Option<&'a Path>,
    /// @ 的磁盘根。None = 沿用 HENOSIS_LIB → <exe>/../lib → 源码根。
    pub lib_root: Option<&'a Path>,
    /// 本地 path 包图（0032 §9）。None = 只有根包（匿名包 / 无 path 依赖）。
    pub packages: Option<&'a crate::manifest::PackageGraph>,
}

/// 按 import 递归加载，返回**依赖在前、入口在后**的 (路径, 源码) 列表。
pub fn load_graph(entry: &Path) -> Result<Vec<(std::path::PathBuf, String)>, String> {
    load_graph_with(entry, &GraphOptions::default())
}

/// 带源码根的依赖图加载（0032 P1 验收 5：点分 import 相对**源码根**而不是导入者目录）。
pub fn load_graph_with(
    entry: &Path,
    options: &GraphOptions<'_>,
) -> Result<Vec<(std::path::PathBuf, String)>, String> {
    let mut out: Vec<(std::path::PathBuf, String)> = Vec::new();
    let mut seen: std::collections::HashSet<std::path::PathBuf> = std::collections::HashSet::new();
    let default_root = entry
        .parent()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    // 一个包一个根：@ 的根、命名空间的根都是它，不再按导入者目录重算（B4/B5/B9）。
    let source_root = options
        .source_root
        .map(|root| std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()))
        .unwrap_or_else(|| default_root.clone());
    let mut resolver = Resolver::new(&source_root);
    if let Some(lib_root) = options.lib_root {
        resolver.lib_root = lib_root.to_path_buf();
    }
    if let Some(graph) = options.packages {
        resolver.attach_packages(graph);
    }
    visit(entry, &resolver, &mut out, &mut seen)?;
    // 命名空间必须与文件结构一致（0021 的强制约束）
    for (path, src) in &out {
        let parsed = crate::parser::parse(src);
        if let Some(declared) = namespace_of(&parsed.root) {
            // 以文件所属包的**源码根**为根（不是入口目录）：依赖包里的点分 import 与
            // 命名空间校验都相对它自己的源码根（0032 §9）。
            let owner_root = resolver.source_root_for(path);
            let expected = namespace_from_path(path, &owner_root);
            if let Some(expected) = expected {
                if declared != expected && !declared.ends_with(&format!(".{expected}")) {
                    return Err(format!(
                        "{} 声明了命名空间 {declared}，但按文件结构应为 {expected}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ));
                }
            }
        }
    }
    Ok(out)
}

fn visit(
    path: &Path,
    resolver: &Resolver,
    out: &mut Vec<(std::path::PathBuf, String)>,
    seen: &mut std::collections::HashSet<std::path::PathBuf>,
) -> Result<(), String> {
    let normalized = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !seen.insert(normalized.clone()) {
        return Ok(());
    }
    let src = std::fs::read_to_string(path)
        .map_err(|e| format!("读取失败 {}: {e}", path.display()))?;
    let parsed = crate::parser::parse(&src);
    for module in imports_of(&parsed.root) {
        // 内建标准库模块（@core/… / @std/…）由编译期模块表解析，没有源码可加载。
        if let Resolved::Builtin(_) = resolver.resolve_module(path, &module)? {
            continue;
        }
        let found = resolver.resolve(path, &module)?;
        visit(&found, resolver, out, seen)?;
    }
    out.push((normalized, src));
    Ok(())
}


/// 由文件路径推导命名空间：相对源码根的目录层级，用点连接。
///
/// 例：root = `src`，文件 `src/app/models/user.henosis` → `app.models.user`。
pub fn namespace_from_path(path: &Path, root: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let without_ext = relative.with_extension("");
    let mut segments: Vec<String> = Vec::new();
    for component in without_ext.components() {
        let text = component.as_os_str().to_string_lossy().to_string();
        if text.is_empty() {
            continue;
        }
        segments.push(text);
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments.join("."))
    }
}

/// 点分模块名 → 相对源码根的路径。<root>/a/b/c.henosis
pub fn path_from_namespace(name: &str, root: &Path) -> Option<std::path::PathBuf> {
    if name.is_empty() || name.contains('/') {
        return None;
    }
    let mut path = root.to_path_buf();
    for segment in name.split('.') {
        if segment.is_empty() {
            return None;
        }
        path.push(segment);
    }
    path.set_extension("henosis");
    Some(path)
}
/// 模块的命名空间（文件级声明）。没有声明时为 None，表示全局命名空间。
pub fn namespace_of(root: &Node) -> Option<String> {
    root.children
        .iter()
        .find(|c| c.kind == NodeKind::Namespace)
        .and_then(|c| c.text.clone())
}

/// 本文件 using 了哪些命名空间。
pub fn usings_of(root: &Node) -> Vec<String> {
    root.children
        .iter()
        .filter(|c| c.kind == NodeKind::Using)
        .filter_map(|c| c.text.clone())
        .collect()
}

/// import 的 show / hide 组合子：返回 (模式, 名字列表)。
pub fn import_filter(import: &Node) -> Option<(String, Vec<String>)> {
    for child in &import.children {
        if child.kind != NodeKind::ImportBinding {
            continue;
        }
        let Some(text) = &child.text else { continue };
        if let Some(rest) = text.strip_prefix("show ") {
            return Some((
                "show".to_string(),
                rest.split(',').map(|s| s.trim().to_string()).collect(),
            ));
        }
        if let Some(rest) = text.strip_prefix("hide ") {
            return Some((
                "hide".to_string(),
                rest.split(',').map(|s| s.trim().to_string()).collect(),
            ));
        }
    }
    None
}

/// 模块的公开声明名（顶层 fn / record / class / interface）。
pub fn declared_names(root: &Node) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for item in &root.children {
        let kind = match item.kind {
            NodeKind::Fn => "fn",
            NodeKind::Record => "record",
            NodeKind::Class => "class",
            NodeKind::Interface => "interface",
            _ => continue,
        };
        if let Some(name) = &item.text {
            out.push((name.clone(), kind));
        }
    }
    out
}
