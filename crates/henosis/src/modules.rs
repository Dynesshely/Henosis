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
