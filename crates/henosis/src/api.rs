//! 面向宿主的稳定嵌入 API（版本见 [`API_VERSION`]）。
//!
//! # 定位：唯一稳定面
//!
//! 宿主（编辑器、构建脚本、服务端沙箱、将来的 C / JS 绑定）只应依赖本模块。
//! crate 下其它 `pub mod`（`parser` / `check` / `eval` / `lower` / ...）是编译器
//! **内部结构**：它们随实现演进而变，不构成对外契约。本仓库的 CLI、测试与 LSP
//! 直接使用它们，那是同一仓库内的消费者，与外部宿主的稳定面不是一回事。
//!
//! # 编排，不重写规则
//!
//! 判据（语法门、语义检查、求值、下降、代码生成）全部留在原模块，本模块只负责
//! 把它们按 CLI 的同一顺序串起来，并换成宿主可消费的形状：
//!
//! | 本模块入口 | 下层实现 | 与 CLI 的关系 |
//! |---|---|---|
//! | [`parse`] | `parser::parse` | 等价 `henosis parse`：有解析诊断即失败 |
//! | [`check`] | 语法门 + `symbols::collect` + `check::check` | 等价 `henosis check` |
//! | [`run`] / [`run_modules`] | 语法门 + `check::check` + `eval::run*` | 等价 `henosis run` |
//! | [`export_c_source`] | 语法门 + `check::check` + `lower` + `ir_to_c` | 等价 `henosis build` 的 C 腿（不含调用 clang） |
//! | [`export_llvm_source`] | 语法门 + `check::check` + `lower` + `ir_to_llvm` | 等价 `henosis build --emit-llvm` 的 IR 腿（不含调用 clang） |
//!
//! 「等价」指**判据与顺序**相同，不是输出文案相同：CLI 往终端打 `行: 文案`，
//! 本模块给结构化诊断（行 / 列 / 字节区间 / 代码 / 文案）。
//!
//! 语法门的两个来源必须都在：解析器的 diagnostics，以及 `parser::first_parse_gap`
//! 认出的「解析兜底」（`let x: Integer =` 这类结构还在、只缺一块的形态）。只查前者
//! 会让这类源码静默通过——那正是 CLI 曾经同时存在两个结论的原因。
//!
//! # 诊断模型
//!
//! 一次失败给出一组 [`Diagnostic`]，每条自带：
//!
//! - `severity`：本轮只会出现 [`Severity::Error`]；`Warning` 给 lint 接入预留，尚未产生。
//! - `phase`：出错在哪个阶段（语法 / 语义检查 / 运行 / 下降 / 代码生成）。
//! - `code`：稳定短名。解析诊断是 `E-SYNTAX`；解析兜底用 `parse_gaps` 给的具体码
//!   （`E-DECL-INITIALIZER` / `E-STMT-UNSUPPORTED` / `E-FOR-HEADER`），与 CLI / lint
//!   印的是同一个字符串；运行期是 `E-RUNTIME`，
//!   下降与代码生成是 `E-LOWER` / `E-CODEGEN`；语义检查**直接复用** `check::CheckCode`
//!   的短名（`E-MEMBER` / `E-ARITY` / ...），这里不另造一张映射表。
//! - `message`：给用户看的文案（与 CLI 同一份来源）。
//! - `line` / `column` / `start` / `end`：1-based 行列 + UTF-8 字节区间。`line == 0` 表示
//!   **无位置**（例如解释器的致命错误 `line: 0`、或 C 代码生成期的整体失败），此时
//!   `column` / `start` / `end` 均为 0。
//!
//! 运行期错误只有行号：`eval::RuntimeError` 不带列、不带字节区间，所以本模块给的
//! 是「该行的整行区间」（`column` 为 1）。要更精确的位置，得先在解释器侧带上 span。
//!
//! # 运行语义（[`RunOptions`]）
//!
//! - **输出**：解释器把 `print` 的输出累积在自己的缓冲区里（`eval::run*` 的返回值），
//!   因此本模块能完整给出 `stdout`。但 `Log.*` / `Log.write` 是**直写宿主 stderr** 的，
//!   捕获不到——所以 [`RunOutput::stderr`] 在本轮恒为空，字段保留给 FFI 与后续接线。
//! - **退出码**：本轮恒为 0。`Process.exit(code)` 目前只在解释器内部造一个标记记录，
//!   退出码没有被带出来（已知缺口）。宿主不要把 `exit_code` 当作可信信号。
//! - **参数**：`RunOptions::args` 在运行期间被装进 `process` 模块的进程级参数槽，
//!   `Process.args()` 优先读这个槽（见 `process::set_program_args`）；运行结束——
//!   **含失败路径**——恢复成运行前的值。槽是进程级的：同一时刻只应有一次带参数的
//!   运行，并发跑不同参数的程序需要分进程。`args` 为空时程序看到的是空列表，而不是
//!   宿主进程的 argv（嵌入方不该意外继承宿主参数；要透传就自己填进去）。
//! - **步数预算**：解释器只认进程级环境变量 `HENOSIS_STEP_LIMIT`，且用 `OnceLock`
//!   只读一次。本模块在**第一次运行前**把它写进环境，并记住写入值；同一进程内再
//!   要求不同的预算会显式失败（那次写入不会生效）。若宿主在本进程内已经先跑过
//!   解释器（含 CLI 路径或更低层 API），缓存可能已定型，此时预算请求不保证生效。
//! - **并行度**：`jobs > 1` 时分区循环走有界线程池（`eval::run_with_jobs`），
//!   其余部分仍是单线程；`0` 与 `1` 等价。
//! - **沙箱**：本轮**不提供**。解释器的 `Fs` / `Net` / `Process` 直接作用于宿主环境，
//!   本模块也不做任何隔离承诺。需要隔离请在进程外用 OS 级沙箱包装。
//!
//! # SemVer 策略
//!
//! 本模块的版本号见 [`API_VERSION`]，与 crate 版本同步；0.x 阶段按 SemVer 的 0.x 规则：
//!
//! - 0.MINOR 内（补丁与同 MINOR 的新增）**保证**源码兼容：只增不改不删。
//! - MINOR 提升**可能**不兼容：删除、改名、改语义都会伴随一次 MINOR。
//! - 1.0 之后：破坏性变更只能伴随 MAJOR。
//! - 新增枚举变体可能落在 MINOR：因此会增长的枚举标了 `#[non_exhaustive]`，
//!   宿主 match 时必须带兜底臂。新增结构体字段同理——数据型结构本轮未标
//!   `#[non_exhaustive]`（允许宿主用字面量构造，便于写测试），这是一处已知的
//!   权衡：将来加字段会破坏字面量构造，届时以 MINOR 处理。
//! - `code` 里的短名同样是契约：改名等同破坏性变更。
//!
//! # 线程安全
//!
//! [`Engine`] 只持有 [`RunOptions`]（全 owned），是 `Send + Sync`，可被多处共享。
//! 本模块有两个进程级可变状态：步数预算的记录（`Mutex<Option<u64>>`）与程序参数槽
//! （`process` 模块的 `RwLock<Option<Vec<String>>>`）。前者只影响「同一进程内两次不同
//! 预算」的错误判定；后者在运行期间临时改写、结束即恢复，因此**并发运行**两个带不同
//! `args` 的程序会互相覆盖——要隔离请分进程。
//!
//! # 将来的 C ABI 边界（本轮不实现）
//!
//! 本轮只交付 Rust API，不导出任何 C 符号。为了让下一轮加 `#[repr(C)]` 边界时
//! 不必推翻现有形状，先把约束写死：
//!
//! - 本模块的公开数据都是纯数据：无泛型、无内部 AST 类型、无 trait object。
//! - [`Diagnostic`] 的字段全是 Copy 标量（`&str` 是唯一例外，映射成 `const char *`
//!   静态指针即可，不需要释放）。
//! - 计划中的 C 形状（字段顺序与宽度按此表，本轮不写代码）：
//!
//! ```text
//! struct hi_diagnostic {
//!     uint32_t severity;      /* 0 = error, 1 = warning */
//!     uint32_t phase;         /* 与 Phase 的判别值一致 */
//!     const char *code;       /* 静态 UTF-8、NUL 结尾，库不释放 */
//!     const char *message;    /* 库分配，配合 message_len */
//!     uint64_t message_len;
//!     uint32_t line;          /* 0 表示无位置 */
//!     uint32_t column;
//!     uint64_t start;         /* UTF-8 字节偏移 */
//!     uint64_t end;
//! };
//! struct hi_diagnostics { const hi_diagnostic *items; uint64_t len; };
//! struct hi_run_output { const char *stdout_ptr; uint64_t stdout_len;
//!                        const char *stderr_ptr; uint64_t stderr_len;
//!                        int32_t exit_code; int32_t reserved; };
//! ```
//!
//! - 所有权：所有 `hi_*_free` 只接受本库返回的指针，不得二次释放。
//! - 错误映射：C 侧不读 Rust 的 `Result`；[`ApiError`] 的判别值映射为返回码，
//!   panic 一律在边界 `catch_unwind` 后返回 `HI_PANIC`，不允许 unwind 穿过 FFI。
//! - 线程：`Engine` 无内部可变状态；`run` 在 `jobs > 1` 时内部起线程，C 侧不需要
//!   额外同步；返回的缓冲区不跨调用共享。
//!
//! 目前 `start` / `end` 用 `usize`：64 位宿主上正好映射 `uint64_t`；32 位宿主
//! 需要映射成 `uint32_t` 并在超过 4 GiB 的源码上截断（这样的源码本来也读不进内存）。

use crate::check;
use crate::eval;
use crate::ir_to_c;
use crate::ir_to_llvm;
use crate::lower;
use crate::parser;
use crate::rt;
use crate::symbols;
use std::fmt;
use std::ops::Deref;
use std::sync::Mutex;

/// 本模块对外契约的版本号（语义见模块文档的「SemVer 策略」）。
pub const API_VERSION: &str = "0.1.0";

/// 解析器的 diagnostics 对应的短名。
pub const CODE_SYNTAX: &str = "E-SYNTAX";
/// 解析兜底（结构还在、只缺一块，例如声明缺初值）对应的短名。
///
/// 这是**泛化**的兜底码：`parser::parse_gaps` 现在为每类兜底给出更具体的码
/// （`E-DECL-INITIALIZER` / `E-STMT-UNSUPPORTED` / `E-FOR-HEADER`），诊断里用的是那个。
/// 本常量保留给宿主做「是不是语法兜底」的粗判，不再出现在 [`Diagnostic::code`] 里。
pub const CODE_SYNTAX_FALLBACK: &str = "E-SYNTAX-FALLBACK";
/// 运行期失败对应的短名。
pub const CODE_RUNTIME: &str = "E-RUNTIME";
/// 下降到 MIR 失败对应的短名。
pub const CODE_LOWER: &str = "E-LOWER";
/// 代码生成失败对应的短名。
pub const CODE_CODEGEN: &str = "E-CODEGEN";
/// 选项在当前实现下无法兑现时，[`ApiError::code`] 给出的短名。
pub const CODE_UNSUPPORTED_OPTION: &str = "E-UNSUPPORTED-OPTION";

/// 诊断的严重程度。
///
/// 本轮只会产生 [`Severity::Error`]：编译器的 lint 还没有接进来。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Severity {
    /// 阻断性错误：该阶段判定失败。
    Error,
    /// 不阻断的提示。本轮不产生（lint 接入后才会出现）。
    Warning,
}

/// 诊断所属的阶段。
///
/// 与 CLI 的对应关系：`Syntax` + `StaticCheck` 是 `check` / `run` / `build` 的编译期门，
/// `Runtime` 是 `run` 的执行期，`Lower` / `Codegen` 只出现在 [`export_c_source`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Phase {
    /// 词法 / 语法（含解析兜底）。
    Syntax,
    /// 语义检查（`check::check` 的全部规则）。
    StaticCheck,
    /// 解释器执行期。
    Runtime,
    /// AST → MIR 下降。
    Lower,
    /// MIR → C 代码生成。
    Codegen,
}

/// 一条结构化诊断：位置 + 代码 + 文案。
///
/// 字段全是 Copy 标量（`code` 是静态字符串），为将来的 `#[repr(C)]` 映射留形状。
/// `line == 0` 表示无位置，此时 `column` / `start` / `end` 都是 0。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// 严重程度。
    pub severity: Severity,
    /// 出错的阶段。
    pub phase: Phase,
    /// 稳定短名：解析诊断是 `E-SYNTAX`、兜底是 `parse_gaps` 的具体码，语义检查复用
    /// `check::CheckCode::as_str` 的短名（`E-MEMBER` 等）。
    pub code: &'static str,
    /// 给用户看的文案。
    pub message: String,
    /// 1-based 行号；`0` 表示无位置。
    pub line: u32,
    /// 1-based 列号（按字符计，不是字节）；无位置时为 `0`。
    pub column: u32,
    /// 起始字节偏移（UTF-8，0-based）。
    pub start: usize,
    /// 结束字节偏移（不含）。
    pub end: usize,
}

impl Diagnostic {
    /// 是否有位置信息（`line == 0` 者为无）。
    pub fn has_position(&self) -> bool {
        self.line > 0
    }

    /// 是否阻断性错误。
    pub fn is_error(&self) -> bool {
        matches!(self.severity, Severity::Error)
    }
}

/// 一组诊断。
///
/// 空集表示该阶段通过；`Deref` 到切片，因此 `is_empty` / `len` / `iter` / `first`
/// 直接可用。诊断顺序与 CLI 的打印顺序一致（先解析诊断，再语义检查；同一来源内
/// 按 `check::check` 的输出顺序）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diagnostics {
    items: Vec<Diagnostic>,
}

impl Diagnostics {
    /// 由一批诊断构造。
    pub fn new(items: Vec<Diagnostic>) -> Self {
        Self { items }
    }

    /// 借用为切片。
    pub fn as_slice(&self) -> &[Diagnostic] {
        &self.items
    }

    /// 取走内部向量。
    pub fn into_vec(self) -> Vec<Diagnostic> {
        self.items
    }

    /// 依次给出每条诊断的短名（便于宿主按 code 分派）。
    pub fn codes(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.items.iter().map(|diagnostic| diagnostic.code)
    }
}

impl Deref for Diagnostics {
    type Target = [Diagnostic];

    fn deref(&self) -> &[Diagnostic] {
        &self.items
    }
}

impl IntoIterator for Diagnostics {
    type Item = Diagnostic;
    type IntoIter = std::vec::IntoIter<Diagnostic>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl<'a> IntoIterator for &'a Diagnostics {
    type Item = &'a Diagnostic;
    type IntoIter = std::slice::Iter<'a, Diagnostic>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl fmt::Display for Diagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, diagnostic) in self.items.iter().enumerate() {
            if index > 0 {
                writeln!(f)?;
            }
            write_diagnostic(f, diagnostic)?;
        }
        Ok(())
    }
}

/// 一次失败。
///
/// 两种情况：结构化诊断（语法 / 语义 / 运行 / 下降 / 生成），或者选项在当前实现下
/// 无法兑现。后者单列，是为了让「宿主要求了、我们做不到」永远**显式**暴露，
/// 而不是默默按默认行为跑完。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ApiError {
    /// 一个或多个结构化诊断（`first()` 是最靠前的那条）。
    Diagnostics(Diagnostics),
    /// 选项无法兑现：字段是该选项的名字，文案说明原因与替代方案。
    UnsupportedOption {
        /// 选项名（[`RunOptions`] 的字段名，例如 `args`）。
        option: &'static str,
        /// 原因与替代方案。
        message: String,
    },
}

impl ApiError {
    fn from_diagnostics(items: Vec<Diagnostic>) -> Self {
        ApiError::Diagnostics(Diagnostics::new(items))
    }

    fn single(diagnostic: Diagnostic) -> Self {
        ApiError::Diagnostics(Diagnostics::new(vec![diagnostic]))
    }

    fn unsupported(option: &'static str, message: impl Into<String>) -> Self {
        ApiError::UnsupportedOption { option, message: message.into() }
    }

    /// 全部诊断；`UnsupportedOption` 时为空切片。
    pub fn diagnostics(&self) -> &[Diagnostic] {
        match self {
            ApiError::Diagnostics(items) => items.as_slice(),
            ApiError::UnsupportedOption { .. } => &[],
        }
    }

    /// 最靠前的一条诊断；`UnsupportedOption` 时为 `None`。
    pub fn first(&self) -> Option<&Diagnostic> {
        self.diagnostics().first()
    }

    /// 稳定短名：有诊断时取首条的 `code`，否则为 [`CODE_UNSUPPORTED_OPTION`]。
    pub fn code(&self) -> &'static str {
        match self {
            ApiError::Diagnostics(items) => items
                .first()
                .map(|diagnostic| diagnostic.code)
                .unwrap_or(CODE_UNSUPPORTED_OPTION),
            ApiError::UnsupportedOption { .. } => CODE_UNSUPPORTED_OPTION,
        }
    }

    /// 首条诊断的文案，或选项不可用的说明。
    pub fn message(&self) -> &str {
        match self {
            ApiError::Diagnostics(items) => items
                .first()
                .map(|diagnostic| diagnostic.message.as_str())
                .unwrap_or(""),
            ApiError::UnsupportedOption { message, .. } => message.as_str(),
        }
    }

    /// 取走诊断集（选项类错误时为空集）。
    pub fn into_diagnostics(self) -> Diagnostics {
        match self {
            ApiError::Diagnostics(items) => items,
            ApiError::UnsupportedOption { .. } => Diagnostics::default(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Diagnostics(items) => {
                let Some(first) = items.first() else {
                    return f.write_str("空诊断集");
                };
                write_diagnostic(f, first)?;
                if items.len() > 1 {
                    write!(f, "（共 {} 条诊断，此处只列首条）", items.len())?;
                }
                Ok(())
            }
            ApiError::UnsupportedOption { option, message } => {
                write!(f, "选项 {option} 当前不可用：{message}")
            }
        }
    }
}

impl std::error::Error for ApiError {}

fn write_diagnostic(f: &mut fmt::Formatter<'_>, diagnostic: &Diagnostic) -> fmt::Result {
    if diagnostic.line > 0 {
        write!(f, "{}:{}: {}", diagnostic.line, diagnostic.column, diagnostic.message)
    } else {
        f.write_str(&diagnostic.message)
    }
}

/// 解析兜底的计数（`parser::Stats` 的四个计数器）。
///
/// 这些计数器是「解析失败就退化为不透明区间、不报错」的产物。CLI 的语法门只把
/// 前三个当拒绝理由（`parser::parse_gaps` 的口径），`type_annotation` 故意不在内——
/// 标注解析不出来时丢的是标注本身，声明结构仍然成立。这里原样透出计数，判断留给宿主。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FallbackStats {
    /// 声明右值未能解析的次数。
    pub decl: usize,
    /// 表达式语句未能解析的次数。
    pub expression_statement: usize,
    /// `for` 头未能按结构解析的次数。
    pub for_header: usize,
    /// 类型注解退回原文区间的次数。
    pub type_annotation: usize,
}

impl FallbackStats {
    /// 四类兜底的合计（仅供展示；「是否拒绝」的判据仍只有 `parser::parse_gaps` 一份）。
    pub fn total(&self) -> usize {
        self.decl + self.expression_statement + self.for_header + self.type_annotation
    }
}

/// 一次成功解析的摘要。
///
/// 只透出宿主真的会用到的三个数：记号数、顶层条目数、兜底计数。
/// 不在这里暴露 AST——那会把内部结构钉成契约。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceSummary {
    /// 词法记号总数（含空白与注释：词法器是无损的）。
    pub tokens: usize,
    /// 顶层条目数（对应 `ParseResult::root.children` 的长度）。
    pub top_level_items: usize,
    /// 解析兜底计数。
    pub fallbacks: FallbackStats,
}

/// 输出策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OutputPolicy {
    /// 只收集到 [`RunOutput`]（默认）。宿主自己决定怎么显示。
    #[default]
    Captured,
    /// 收集的同时原样写到宿主 stdout / stderr。
    ///
    /// 注意：**不是流式**——程序跑完才写出；失败时一行都不写出（`eval::run*` 的
    /// Err 路径本来就看不见已完成的输出，与 CLI 的「半截输出到不了 stdout」同口径）。
    MirrorToHost,
}

/// 一次运行的选项。
///
/// 用 `Default` + 链式 `with_*` 构造，避免字面量构造在将来加字段时被破坏：
///
/// ```
/// use henosis::api::{OutputPolicy, RunOptions};
/// let options = RunOptions::default().with_jobs(4).with_output(OutputPolicy::MirrorToHost);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions {
    /// 程序参数（`Process.args()` 看到的内容）。
    ///
    /// 运行期间被装进 `process` 模块的进程级参数槽（`process::set_program_args`），
    /// 运行结束（**含失败路径**）后恢复成运行前的值。要点：
    ///
    /// - 空列表表示「程序没有参数」，**不会**回退到宿主进程的 argv。要透传宿主参数，
    ///   请显式填 `std::env::args().skip(1).collect()`。
    /// - 槽是进程级的：同一时刻只应有一次带参数的运行；并发跑不同参数的程序请分进程
    ///   （解释器的分区段线程也要看到同一份参数，所以不能做成线程局部量）。
    pub args: Vec<String>,
    /// 解释器的步数预算（对应环境变量 `HENOSIS_STEP_LIMIT`）。
    ///
    /// `None` 表示用解释器默认值（`eval` 内置的 `STEP_LIMIT`）。语义要点：
    ///
    /// - 解释器用 `OnceLock` 只读一次环境变量，因此本项**只在进程内第一次运行前生效**；
    ///   同一进程内再次要求**不同**的预算会显式失败（那次写入不会生效）。
    /// - 宿主要求一次性的、可预测的预算时，请在启动时设定，而不是每次运行都改。
    pub step_budget: Option<u64>,
    /// 分区循环的并行度。`0` 与 `1` 等价（串行）；`> 1` 时走有界线程池。
    ///
    /// 并行度**不进语法**：它只影响 `with N parts` 那一类循环的执行，其余部分仍是单线程。
    pub jobs: usize,
    /// 输出策略（捕获 / 同时镜像到宿主）。
    pub output: OutputPolicy,
    /// 是否跑 CLI `run` 那道完整的 `check::check`（默认 `true`）。
    ///
    /// `false` 只跳过语义检查；语法门（含解析兜底）仍然生效。给 REPL 一类快速迭代的
    /// 宿主用，此时行为**不再**与 `henosis run` 一致。
    pub static_checks: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            args: Vec::new(),
            step_budget: None,
            jobs: 1,
            output: OutputPolicy::Captured,
            static_checks: true,
        }
    }
}

impl RunOptions {
    /// 与 [`RunOptions::default`] 相同的构造入口（便于宿主写成 `RunOptions::new()`）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 设定程序参数（见 [`RunOptions::args`] 的「当前不可用」）。
    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.args = args;
        self
    }

    /// 设定步数预算。
    pub fn with_step_budget(mut self, budget: u64) -> Self {
        self.step_budget = Some(budget);
        self
    }

    /// 设定并行度。
    pub fn with_jobs(mut self, jobs: usize) -> Self {
        self.jobs = jobs;
        self
    }

    /// 设定输出策略。
    pub fn with_output(mut self, output: OutputPolicy) -> Self {
        self.output = output;
        self
    }

    /// 跳过静态检查（语义见 [`RunOptions::static_checks`]）。
    pub fn without_static_checks(mut self) -> Self {
        self.static_checks = false;
        self
    }
}

/// 一次运行的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunOutput {
    /// 程序写出来的全部文本（解释器的输出缓冲区）。
    pub stdout: String,
    /// 本轮恒为空：解释器把 `print` 收进自己的缓冲区（这里能拿到完整内容），而
    /// `Log.*` / `Log.write` 是**直写宿主 stderr** 的，捕获不到。
    /// 字段保留给 FFI 与后续接线。
    pub stderr: String,
    /// 本轮恒为 0：`Process.exit(code)` 目前不把退出码带出解释器（已知缺口）。
    /// 宿主不要把 `exit_code` 当作可信信号。
    pub exit_code: i32,
}

/// 多模块运行的一个单元：路径（只用于错误上下文）与源码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleUnit {
    /// 模块路径 / 名字。本层只把它透传给 `eval::run_modules_with_jobs` 的元组。
    pub path: String,
    /// 模块源码。
    pub source: String,
}

impl ModuleUnit {
    /// 构造一个模块单元。
    pub fn new(path: impl Into<String>, source: impl Into<String>) -> Self {
        Self { path: path.into(), source: source.into() }
    }
}

/// C 后端的一次翻译结果。
///
/// `code` 是**自包含的翻译单元**：运行时前缀（`cbackend_runtime.c`）已内嵌，时间库与
/// native 适配层按需内嵌，因此它不依赖仓库里的其它 `.c` 文件。
///
/// 产物是 `.exe` 还差一步「调用 C 编译器」，那一步**留在 CLI**（`henosis build`）：
/// 它还要处理目标 ABI 探测、`HENOSIS_CC`、内嵌静态库与 MSVC/gnu 的拒绝逻辑。
/// 本层不复制这些策略，只如实告知是否需要原生运行时：
///
/// - [`CTranslationUnit::needs_native_runtime`] 为 `true` 时，链接命令必须追加
///   `rt::link_support(编译器)?.args`（该函数与 `NativeLib` 都是公开的；`NativeLib`
///   的 `Drop` 会删临时目录，所以链接期间要让它存活）。
/// - 非 Windows 平台还要 `-lm`（`floor` / `ceil` / `round` / `sqrt` 在 libm 里）。
///
/// 编译命令的形状（与 CLI 的 C 腿一致）：
///
/// ```text
/// <cc> -O<opt> -o <exe> <file.c> [-lm] <link_support 的 args>
/// ```
///
/// C 路线把 native 适配层（`cbackend_native.c`）内嵌进产物，所以这里没有
/// 「是否需要适配层」这一位；LLVM 路线不是这样，见 [`LlvmModule`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CTranslationUnit {
    /// 完整 C 翻译单元（含运行时前缀）。
    pub code: String,
    /// 产物是否引用内嵌原生运行时（`rt::needs_native_lib` 的结论）。
    pub needs_native_runtime: bool,
}

/// LLVM 后端的一次翻译结果。
///
/// `code` 是 LLVM IR 文本。与 [`CTranslationUnit`] 不同，IR **不内嵌** C 运行时，
/// 也没有把 native 适配层拼进产物，所以宿主需要自己把运行时的几个翻译单元加进链接：
///
/// - 永远需要：`runtime::runtime_prelude()`（即 `cbackend_runtime.c` 的全文）。
/// - [`LlvmModule::needs_native_adapters`] 为 `true` 时追加 `runtime::native_runtime()`
///   （`cbackend_native.c`）——漏了就是 `undefined reference`。
/// - [`LlvmModule::needs_native_runtime`] 为 `true` 时追加 `rt::link_support(编译器)?.args`。
/// - 非 Windows 还要 `-lm`（`floor` / `ceil` / `round` / `sqrt` 在 libm 里）。
///
/// 编译命令的形状（与 CLI 的 LLVM 腿一致；`.ll` 先单独 `-c`，避免 `-x c` 作用到 IR 上）：
///
/// ```text
/// <cc> -O<opt> -c <file.ll> -o <file.o>
/// <cc> -O<opt> -o <exe> <file.o> <runtime.c> [<native.c>] -lm <link_support 的 args>
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlvmModule {
    /// LLVM IR 文本。
    pub code: String,
    /// 是否引用内嵌原生运行时（`rt::needs_native_lib` 的结论）。
    pub needs_native_runtime: bool,
    /// 是否需要把 native 适配层（`cbackend_native.c`）一起链接（`rt::needs_native_module`）。
    pub needs_native_adapters: bool,
}

/// 嵌入方的入口对象：携带一份默认 [`RunOptions`]，方法转发到同名自由函数。
///
/// 无内部可变状态（只有 `RunOptions`），因此是 `Send + Sync`；同一个 `Engine`
/// 可以跨线程共享引用。需要不同选项的线程各 `clone()` 一份即可。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Engine {
    defaults: RunOptions,
}

impl Engine {
    /// 默认选项的新引擎（串行、捕获输出、跑静态检查）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 带默认选项的新引擎。
    pub fn with_defaults(defaults: RunOptions) -> Self {
        Self { defaults }
    }

    /// 当前默认选项（只读）。
    pub fn defaults(&self) -> &RunOptions {
        &self.defaults
    }

    /// 解析源码，等价 [`parse`]。
    pub fn parse(&self, source: &str) -> Result<SourceSummary, Diagnostics> {
        crate::api::parse(source)
    }

    /// 语义检查源码，等价 [`check`]。
    pub fn check(&self, source: &str) -> Result<SourceSummary, Diagnostics> {
        crate::api::check(source)
    }

    /// 用默认选项运行源码，等价 [`run`]。
    pub fn run(&self, source: &str) -> Result<RunOutput, ApiError> {
        crate::api::run(source, &self.defaults)
    }

    /// 用指定选项运行源码，等价 [`run`]。
    pub fn run_with(&self, source: &str, options: &RunOptions) -> Result<RunOutput, ApiError> {
        crate::api::run(source, options)
    }

    /// 用默认选项运行多模块程序，等价 [`run_modules`]。
    pub fn run_modules(&self, units: &[ModuleUnit]) -> Result<RunOutput, ApiError> {
        crate::api::run_modules(units, &self.defaults)
    }

    /// 用指定选项运行多模块程序，等价 [`run_modules`]。
    pub fn run_modules_with(
        &self,
        units: &[ModuleUnit],
        options: &RunOptions,
    ) -> Result<RunOutput, ApiError> {
        crate::api::run_modules(units, options)
    }

    /// 把源码翻译成 C，等价 [`export_c_source`]。
    pub fn export_c_source(&self, source: &str) -> Result<CTranslationUnit, ApiError> {
        crate::api::export_c_source(source)
    }

    /// 把源码翻译成 LLVM IR，等价 [`export_llvm_source`]。
    pub fn export_llvm_source(&self, source: &str) -> Result<LlvmModule, ApiError> {
        crate::api::export_llvm_source(source)
    }
}

/// 解析一份源码（等价 `henosis parse`）。
///
/// 有解析诊断即失败。与 CLI 的 `parse` 命令同口径：兜底（没有 diag，但某条语句
/// 退化成不透明区间）**不**让它失败，兜底计数在 [`SourceSummary::fallbacks`] 里。
/// 需要那道更严的语法门请用 [`check`]。
pub fn parse(source: &str) -> Result<SourceSummary, Diagnostics> {
    let parsed = parser::parse(source);
    let diagnostics = syntax_diagnostics(source, &parsed);
    if diagnostics.is_empty() {
        Ok(summary_of(&parsed))
    } else {
        Err(Diagnostics::new(diagnostics))
    }
}

/// 语义检查一份源码（等价 `henosis check`）。
///
/// 语法门 = 解析诊断 + 解析兜底（`parser::first_parse_gap`）。语法没过就直接返回，
/// 不再跑语义检查——残缺 AST 喂出来的语义错误只会盖掉真正的第一条。
/// 语法通过后跑完整的 `check::check`（与 CLI、`build` 同一份判据）。
pub fn check(source: &str) -> Result<SourceSummary, Diagnostics> {
    let parsed = parser::parse(source);
    if let Err(error) = reject_syntax(source, &parsed) {
        return Err(error.into_diagnostics());
    }
    match reject_static(source, &parsed) {
        Ok(()) => Ok(summary_of(&parsed)),
        Err(error) => Err(error.into_diagnostics()),
    }
}

/// 运行一份源码（等价 `henosis run`）。
///
/// 顺序与 CLI 一致：语法门 → `check::check`（可用 [`RunOptions::static_checks`] 关掉）
/// → 步数预算 → `eval::run_with_jobs`。
pub fn run(source: &str, options: &RunOptions) -> Result<RunOutput, ApiError> {
    run_impl(source, &[], options)
}

/// 运行一组模块：`units` 的**最后一个**是入口模块，其余只跑声明
/// （与 `eval::run_modules_with_jobs` 同一约定）。
///
/// 语法门与静态检查只对入口源码做：CLI 的多文件路径由 `modules` 模块负责加载与
/// 拼接，不在本层职责内。`units` 为空时返回空输出（与 `eval::run_modules` 一致）。
pub fn run_modules(units: &[ModuleUnit], options: &RunOptions) -> Result<RunOutput, ApiError> {
    let Some(entry) = units.last() else {
        return Ok(RunOutput::default());
    };
    let expanded: Vec<(String, String)> = units
        .iter()
        .map(|unit| (unit.path.clone(), unit.source.clone()))
        .collect();
    run_impl(entry.source.as_str(), &expanded, options)
}

/// 把源码翻译成 C（等价 `henosis build` 的 C 腿，不含调用 clang）。
///
/// 门与 CLI 的 `build` 相同：语法门 + 完整 `check::check`（[`lower_checked`] 就是那道门）；
/// 下降入口（`lower::lower_source`）内部还会再跑一次 `check::pre_lower_errors`，那份不用重复。
pub fn export_c_source(source: &str) -> Result<CTranslationUnit, ApiError> {
    let mir = lower_checked(source)?;
    match ir_to_c::compile(&mir) {
        Ok(code) => Ok(CTranslationUnit {
            needs_native_runtime: rt::needs_native_lib(&code),
            code,
        }),
        Err(message) => Err(ApiError::single(diagnostic_without_position(
            Phase::Codegen,
            CODE_CODEGEN,
            format!("C 代码生成失败: {message}"),
        ))),
    }
}

/// 把源码翻译成 LLVM IR（等价 `henosis build --emit-llvm` 的 IR 腿，不含调用 clang）。
///
/// 与 [`export_c_source`] 共用同一道门（[`lower_checked`]），差别只在最后一步：
/// `ir_to_llvm::compile` 产出 IR，而不是 C 源码。IR 不内嵌 C 运行时，宿主要自己把
/// [`LlvmModule`] 文档里列出的几个翻译单元加进链接。
pub fn export_llvm_source(source: &str) -> Result<LlvmModule, ApiError> {
    let mir = lower_checked(source)?;
    match ir_to_llvm::compile(&mir) {
        Ok(code) => Ok(LlvmModule {
            needs_native_runtime: rt::needs_native_lib(&code),
            needs_native_adapters: rt::needs_native_module(&code),
            code,
        }),
        Err(message) => Err(ApiError::single(diagnostic_without_position(
            Phase::Codegen,
            CODE_CODEGEN,
            format!("LLVM IR 生成失败: {message}"),
        ))),
    }
}

/// 两个导出入口共用的门：语法门 + 完整 `check::check` + 下降。
///
/// 判据不在这里：语法门的两个入口、`check::check`、`lower::lower_source` 都是原模块的
/// 实现，这里只决定「按什么顺序问一遍」，与 CLI `build` 的顺序一致。
fn lower_checked(source: &str) -> Result<crate::ir::Mir, ApiError> {
    let parsed = parser::parse(source);
    reject_syntax(source, &parsed)?;
    reject_static(source, &parsed)?;
    match lower::lower_source(source) {
        Ok(mir) => Ok(mir),
        Err(error) => Err(ApiError::single(diagnostic_at(
            source,
            Severity::Error,
            Phase::Lower,
            CODE_LOWER,
            format!("下降到 MIR 失败: {}", error.message),
            error.span.start,
            error.span.end,
        ))),
    }
}

fn run_impl(
    source: &str,
    units: &[(String, String)],
    options: &RunOptions,
) -> Result<RunOutput, ApiError> {
    let parsed = parser::parse(source);
    reject_syntax(source, &parsed)?;
    if options.static_checks {
        reject_static(source, &parsed)?;
    }
    apply_step_budget(options.step_budget)?;
    // 参数槽只在本次运行期间有效：`_args` 在函数返回时（含失败路径）恢复原值。
    let _args = ArgsGuard::install(&options.args);
    let jobs = options.jobs.max(1);
    let result = if units.is_empty() {
        eval::run_with_jobs(source, jobs)
    } else {
        eval::run_modules_with_jobs(units, jobs)
    };
    match result {
        Ok(stdout) => {
            let output = RunOutput { stdout, stderr: String::new(), exit_code: 0 };
            if options.output == OutputPolicy::MirrorToHost {
                mirror(&output);
            }
            Ok(output)
        }
        Err(error) => Err(ApiError::single(runtime_diagnostic(source, &error))),
    }
}

/// 程序参数槽的一次性安装：进入时记录旧值、设置新值，离开（含 panic 展开）时恢复。
///
/// 用守卫而不是「run 之后手动清空」：解释器的失败路径有 `?`/`return` 好几处，
/// 手写恢复必然会漏一条，而漏掉的那条会让**下一次**运行继承上一次的参数。
struct ArgsGuard {
    previous: Option<Vec<String>>,
}

impl ArgsGuard {
    fn install(args: &[String]) -> Self {
        let previous = crate::process::program_args();
        crate::process::set_program_args(Some(args.to_vec()));
        Self { previous }
    }
}

impl Drop for ArgsGuard {
    fn drop(&mut self) {
        crate::process::set_program_args(self.previous.take());
    }
}

fn mirror(output: &RunOutput) {
    use std::io::Write;
    if !output.stdout.is_empty() {
        let stdout = std::io::stdout();
        let mut handle = stdout.lock();
        let _ = handle.write_all(output.stdout.as_bytes());
        let _ = handle.flush();
    }
    if !output.stderr.is_empty() {
        let stderr = std::io::stderr();
        let mut handle = stderr.lock();
        let _ = handle.write_all(output.stderr.as_bytes());
        let _ = handle.flush();
    }
}

/// 本模块写进 `HENOSIS_STEP_LIMIT` 的那个值（`None` = 还没写过）。
///
/// 解释器的 `step_limit()` 用 `OnceLock` 只读一次环境变量，所以「同一进程内换预算」
/// 必然不生效；记住写过的值，才能把这种情况变成显式错误而不是静默无操作。
static APPLIED_STEP_BUDGET: Mutex<Option<u64>> = Mutex::new(None);

fn apply_step_budget(budget: Option<u64>) -> Result<(), ApiError> {
    let Some(budget) = budget else {
        return Ok(());
    };
    let mut applied = APPLIED_STEP_BUDGET
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match *applied {
        Some(existing) if existing == budget => Ok(()),
        Some(existing) => Err(ApiError::unsupported(
            "step_budget",
            format!(
                "本次要求 {budget} 步，但本进程内已经按 {existing} 步定型：解释器的 step_limit() 用 OnceLock 只读一次环境变量，同一进程内不能改第二次。请在启动时一次性确定预算。"
            ),
        )),
        None => {
            // SAFETY: 只写一次（Mutex 保证并发调用下也只有一次进入这个分支）。Rust 把
            // `set_var` 标成 unsafe 是因为「并发读环境变量」在部分平台上未定义；解释器
            // 只在第一次 tick 时读它一次，而那次 tick 发生在本次运行内部、在本函数返回之后。
            unsafe {
                std::env::set_var("HENOSIS_STEP_LIMIT", budget.to_string());
            }
            *applied = Some(budget);
            Ok(())
        }
    }
}

fn summary_of(parsed: &parser::ParseResult) -> SourceSummary {
    let stats = parsed.stats;
    SourceSummary {
        tokens: parsed.tokens.len(),
        top_level_items: parsed.root.children.len(),
        fallbacks: FallbackStats {
            decl: stats.decl_fallback,
            expression_statement: stats.exprstmt_fallback,
            for_header: stats.for_opaque,
            type_annotation: stats.type_fallback,
        },
    }
}

fn syntax_diagnostics(source: &str, parsed: &parser::ParseResult) -> Vec<Diagnostic> {
    parsed
        .diags
        .iter()
        .map(|diag| {
            diagnostic_at(
                source,
                Severity::Error,
                Phase::Syntax,
                CODE_SYNTAX,
                format!("语法错误: {}", diag.message),
                diag.start,
                diag.end,
            )
        })
        .collect()
}

/// 语法门：解析诊断**优先**，没有诊断时才报解析兜底（与 CLI 同一顺序）。
///
/// 有 diag 时不再报兜底：语法树已经碎了，再报一条「兜底位置」只是噪声。
fn reject_syntax(source: &str, parsed: &parser::ParseResult) -> Result<(), ApiError> {
    let diagnostics = syntax_diagnostics(source, parsed);
    if !diagnostics.is_empty() {
        return Err(ApiError::from_diagnostics(diagnostics));
    }
    let Some(gap) = parser::first_parse_gap(source, parsed) else {
        return Ok(());
    };
    let (start, end) = gap_span(parsed, &gap);
    Err(ApiError::single(diagnostic_at(
        source,
        Severity::Error,
        Phase::Syntax,
        // 用兜底**具体**的码（`E-DECL-INITIALIZER` 等），与 CLI / lint 印的一致；
        // 这里若写泛化的 `CODE_SYNTAX_FALLBACK`，同一个 `let x =` 在三条路径上
        // 会给出两个不同的 code。
        gap.code,
        format!("语法错误: {}：{}", gap.message, gap.text),
        start,
        end,
    )))
}

/// `ParseGap::token` 是**记号下标**，换算成字节区间才给宿主。
fn gap_span(parsed: &parser::ParseResult, gap: &parser::ParseGap) -> (usize, usize) {
    match parsed.tokens.get(gap.token) {
        Some(token) => (token.start, token.end),
        None => (0, 0),
    }
}

fn reject_static(source: &str, parsed: &parser::ParseResult) -> Result<(), ApiError> {
    let table = symbols::collect(&parsed.root);
    let errors = check::check(&parsed.root, &table);
    if errors.is_empty() {
        return Ok(());
    }
    let diagnostics: Vec<Diagnostic> = errors
        .iter()
        .map(|error| {
            let (start, end) = error.byte_range(&parsed.tokens);
            diagnostic_at(
                source,
                Severity::Error,
                Phase::StaticCheck,
                error.code.as_str(),
                error.message.clone(),
                start,
                end,
            )
        })
        .collect();
    Err(ApiError::from_diagnostics(diagnostics))
}

fn runtime_diagnostic(source: &str, error: &eval::RuntimeError) -> Diagnostic {
    // `line: 0` 是解释器的「运行期致命错误」（步数超限 / 分区超时），没有位置。
    if error.line == 0 {
        return diagnostic_without_position(Phase::Runtime, CODE_RUNTIME, error.message.clone());
    }
    let line = u32::try_from(error.line).unwrap_or(u32::MAX);
    match line_start_of(source, line) {
        Some(start) => {
            let end = source[start..]
                .find('\n')
                .map(|offset| start + offset)
                .unwrap_or(source.len());
            diagnostic_at(
                source,
                Severity::Error,
                Phase::Runtime,
                CODE_RUNTIME,
                error.message.clone(),
                start,
                end,
            )
        }
        None => diagnostic_without_position(Phase::Runtime, CODE_RUNTIME, error.message.clone()),
    }
}

fn diagnostic_at(
    source: &str,
    severity: Severity,
    phase: Phase,
    code: &'static str,
    message: String,
    start: usize,
    end: usize,
) -> Diagnostic {
    let start = clamp_boundary(source, start);
    let end = clamp_boundary(source, end).max(start);
    let (line, column) = position_of(source, start);
    Diagnostic { severity, phase, code, message, line, column, start, end }
}

fn diagnostic_without_position(phase: Phase, code: &'static str, message: String) -> Diagnostic {
    Diagnostic {
        severity: Severity::Error,
        phase,
        code,
        message,
        line: 0,
        column: 0,
        start: 0,
        end: 0,
    }
}

/// 把任意字节偏移收敛到「源码内、且落在字符边界上」。
fn clamp_boundary(source: &str, byte: usize) -> usize {
    let mut byte = byte.min(source.len());
    while byte > 0 && !source.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

fn line_of_offset(source: &str, byte: usize) -> u32 {
    let byte = clamp_boundary(source, byte);
    let count = source[..byte].matches('\n').count();
    u32::try_from(count + 1).unwrap_or(u32::MAX)
}

fn line_start_offset(source: &str, byte: usize) -> usize {
    let byte = clamp_boundary(source, byte);
    source[..byte].rfind('\n').map(|index| index + 1).unwrap_or(0)
}

/// 1-based 行号的**行首字节偏移**（`line == 0` 或超出行数为 `None`）。
fn line_start_of(source: &str, line: u32) -> Option<usize> {
    if line == 0 {
        return None;
    }
    if line == 1 {
        return Some(0);
    }
    let mut current = 1u32;
    for (index, character) in source.char_indices() {
        if character == '\n' {
            current += 1;
            if current == line {
                return Some(index + 1);
            }
        }
    }
    None
}

/// 字节偏移 → (1-based 行, 1-based 列)。列按字符计，不按字节。
fn position_of(source: &str, byte: usize) -> (u32, u32) {
    let byte = clamp_boundary(source, byte);
    let line_start = line_start_offset(source, byte);
    let line = line_of_offset(source, line_start);
    let column = u32::try_from(source[line_start..byte].chars().count() + 1).unwrap_or(u32::MAX);
    (line, column)
}
