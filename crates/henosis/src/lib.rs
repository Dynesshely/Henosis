//! Henosis 前端原型：扫描、词法、解析、格式化（阶段 0）。

pub mod fmt;
pub mod lexer;
pub mod parser;
pub mod symbols;
pub mod cbackend;
pub mod check;
pub mod completion;
pub mod cst;
pub mod eval;
pub mod fs;
pub mod iter;
pub mod json;
pub mod llvm;
pub mod log;
pub mod lsp;
pub mod lint;
pub mod modules;
pub mod net;
pub mod process;
pub mod regexrt;
pub mod rt;
pub mod semantic;
pub mod stdlib_members;
pub mod time;
pub mod value;
pub mod scan;
