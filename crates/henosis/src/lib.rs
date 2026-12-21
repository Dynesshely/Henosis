//! Henosis 编译器、解释器与语言服务器。
//!
//! 面向宿主的**稳定**入口是 [`api`] 模块（`Engine` / `parse` / `check` / `run` / `export_c_source` / `export_llvm_source`）：
//! 宿主的语义、错误形状与版本策略都在那里定义。其余 `pub mod` 是编译器内部结构，
//! 随实现演进而变；CLI、测试与 LSP 直接使用它们，但不构成对外契约。

pub mod api;
pub mod fmt;
pub mod lexer;
pub mod parser;
pub mod pipe;
pub mod symbols;
pub mod check;
pub mod completion;
pub mod cst;
pub mod eval;
pub mod fs;
pub mod ir;
pub mod ir_to_c;
pub mod ir_to_llvm;
pub mod iter;
pub mod json;
pub mod log;
pub mod meta;
pub mod lsp;
pub mod lint;
pub mod lower;
pub mod manifest;
pub mod modules;
pub mod names;
pub mod net;
pub mod overload;
pub mod process;
pub mod regexrt;
pub mod rt;
pub mod runtime;
pub mod semantic;
pub mod stdlib_members;
pub mod stdlib_types;
pub mod strfmt;
pub mod time;
pub mod value;
pub mod scan;
