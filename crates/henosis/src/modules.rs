//! 模块解析（见 docs/decisions/0008-module-resolution.md）。
//!
//! 规则：
//!   ./x  与 ../x  相对于导入者文件
//!   @a/b/c       相对于 lib 根目录：<lib>/a/b/c.henosis
//! lib 根默认取环境变量 HENOSIS_LIB，其次 <可执行文件>/../lib，再次项目根。

use crate::parser::{Node, NodeKind};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Resolver {
    pub lib_root: PathBuf,
    pub project_root: PathBuf,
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
        }
    }

    pub fn resolve(&self, importer: &Path, module: &str) -> Result<PathBuf, String> {
        if module.is_empty() {
            return Err("模块路径为空".into());
        }
        let relative = module.starts_with("./") || module.starts_with("../");
        let candidate = if relative {
            let base = importer.parent().unwrap_or(Path::new("."));
            base.join(format!("{module}.henosis"))
        } else if let Some(rest) = module.strip_prefix('@') {
            self.lib_root.join(format!("{rest}.henosis"))
        } else {
            return Err(format!("模块路径必须以 ./ ../ 或 @ 开头：{module}"));
        };
        if candidate.exists() {
            Ok(candidate)
        } else {
            Err(format!("找不到模块 {module}（查找 {}）", candidate.display()))
        }
    }
}

/// 从 import 语句里取出模块路径。
pub fn module_path_of(import: &Node) -> Option<String> {
    // 解析器已经把模块路径写在 text 上
    if let Some(text) = import.text.clone() {
        if text.starts_with('@') || text.starts_with("./") || text.starts_with("../") {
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
        std::fs::create_dir_all(lib.join("std/core")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(lib.join("std/core/io.henosis"), "").unwrap();
        std::fs::write(project.join("helper.henosis"), "").unwrap();

        let resolver = Resolver {
            lib_root: lib.clone(),
            project_root: project.clone(),
        };
        let importer = project.join("main.henosis");
        assert!(resolver.resolve(&importer, "@std/core/io").is_ok());
        assert!(resolver.resolve(&importer, "./helper").is_ok());
        assert!(resolver.resolve(&importer, "@std/missing").is_err());
        assert!(resolver.resolve(&importer, "bare/name").is_err());
    }
}

/// 按 import 递归加载，返回**依赖在前、入口在后**的 (路径, 源码) 列表。
pub fn load_graph(entry: &Path) -> Result<Vec<(std::path::PathBuf, String)>, String> {
    let mut out: Vec<(std::path::PathBuf, String)> = Vec::new();
    let mut seen: std::collections::HashSet<std::path::PathBuf> = std::collections::HashSet::new();
    visit(entry, &mut out, &mut seen)?;
    Ok(out)
}

fn visit(
    path: &Path,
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
    let resolver = Resolver::new(path.parent().unwrap_or(std::path::Path::new(".")));
    for module in imports_of(&parsed.root) {
        let found = resolver.resolve(path, &module)?;
        visit(&found, out, seen)?;
    }
    out.push((normalized, src));
    Ok(())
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
