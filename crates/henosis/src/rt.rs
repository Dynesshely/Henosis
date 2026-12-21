//! 内嵌的原生运行时静态库（`henosis-rt`）。
//!
//! `build.rs` 把按 C 编译器 ABI 编译好的 `.a` 复制进 `OUT_DIR`，这里
//! 用 `include_bytes!` 内嵌；`henosis build` 需要时把它解到临时目录再链接。
//!
//! 平台细节：
//! - Windows 上 `build.rs` 用 `x86_64-pc-windows-gnu`（或对应架构）编译，
//!   因为本机 `henosis build` 用的 clang 是 MSYS2 UCRT64 的 gnu 目标；
//! - 交叉编译失败时构建脚本会置 `no_rt_lib`，此时 `embedded_archive()` 返回
//!   `None`，依赖它的程序在构建阶段得到明确报错，而不是产出坏产物。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// 内嵌库的内容指纹：库一变，本 crate 就必须重编（见 `build.rs`）。
pub const STAMP: &str = env!("HENOSIS_RT_STAMP");

/// 内嵌库的目标 triple；没有内嵌库时为空串。
pub const TRIPLE: &str = env!("HENOSIS_RT_TRIPLE");

/// Windows gnu 目标链接 Rust 静态库所需的系统库。
///
/// `synchronization` 是 rustc 1.100 的 std futex 路径新要的：
/// `WaitOnAddress` / `WakeByAddressSingle` / `WakeByAddressAll` 在这份导入库里。
/// 缺它时 **LLVM 侧每个用到 henosis-rt 的程序**（甚至 `01-hello`）都链接失败，
/// 而 C 路线不受影响（它把自己的运行时嵌进同一翻译单元，没有单独的 Rust 静态库）。
pub const SYSTEM_LIBS: &[&str] = &[
    "ws2_32",
    "bcrypt",
    "userenv",
    "ntdll",
    "advapi32",
    "ole32",
    "shell32",
    "user32",
    "synchronization",
];

#[cfg(not(no_rt_lib))]
static ARCHIVE: &[u8] = include_bytes!(env!("HENOSIS_RT_LIB"));

/// 内嵌的静态库内容；没有可用库时为 `None`。
#[cfg(not(no_rt_lib))]
pub fn embedded_archive() -> Option<&'static [u8]> {
    Some(ARCHIVE)
}

/// 内嵌的静态库内容；没有可用库时为 `None`。
#[cfg(no_rt_lib)]
pub fn embedded_archive() -> Option<&'static [u8]> {
    None
}

/// 把内嵌的 `.a` 写到 `dir` 下的唯一文件名，返回路径。
///
/// 每次调用都产生新名字，避免并发构建互相覆盖；调用方负责删除。
pub fn materialize_archive(dir: &Path) -> Result<PathBuf, String> {
    let Some(bytes) = embedded_archive() else {
        return Err("当前 henosis 没有内嵌 henosis-rt 静态库".to_string());
    };
    std::fs::create_dir_all(dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!(
        "henosis_rt_{}_{}.a",
        std::process::id(),
        seq
    ));
    std::fs::write(&path, bytes).map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    Ok(path)
}

/// 一次链接所需的原生库支持：解出的静态库临时目录 + 要追加的编译参数。
///
/// 构造时把内嵌库写进系统临时目录下的唯一名字；`Drop` 时整个目录删除，
/// 因此调用方要保证它在链接命令执行完之前一直存活。
pub struct NativeLib {
    dir: PathBuf,
    /// 直接追加到编译器命令行的参数（静态库路径 + 系统库）。
    pub args: Vec<String>,
}

impl Drop for NativeLib {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 为一次链接准备内嵌的 henosis-rt 与所需的系统库。
///
/// 在 Windows 上会先探测 C 编译器的目标 ABI：内嵌库是按 gnu 目标编译的，
/// 与 MSVC 目标混链必然失败，因此这里**明确报错**而不是产出坏产物。
pub fn link_support(compiler: &str) -> Result<NativeLib, String> {
    let embedded_triple = if TRIPLE.is_empty() {
        if cfg!(windows) {
            "x86_64-pc-windows-gnu"
        } else {
            "宿主目标"
        }
    } else {
        TRIPLE
    };
    if embedded_archive().is_none() {
        return Err(format!(
            "该程序用到了 Time / Regex / Json / Url 之一，需要原生运行时库 henosis-rt，\
              但当前 henosis 构建没有内嵌它。\
              \n\
             常见原因：本机没有安装 gnu 目标的 Rust 标准库（build.rs 在编译期已给出 cargo:warning）。\n\
             解决：rustup target add {embedded_triple}，或改用 'henosis run <文件>' 走解释器。"
        ));
    }
    if cfg!(windows) {
        let abi = if is_msvc_driver(compiler) {
            Abi::Msvc
        } else {
            probe_abi(compiler)?
        };
        match abi {
            Abi::Gnu => {}
            Abi::Msvc => {
                return Err(format!(
                    "原生后端（Time / Regex / Json / Url）需要 ABI 匹配的静态库：当前 C 编译器 {compiler} 是 MSVC 目标，\n\
                     而内嵌的 henosis-rt 是为 {embedded_triple} 编译的，二者不能混链。\n\
                     请把 HENOSIS_CC 指向 gnu 工具链（例如 MSYS2 UCRT64 的 clang），或用 'henosis run' 运行。"
                ));
            }
            Abi::Other(triple) => {
                return Err(format!(
                    "无法确定 C 编译器 ABI（{compiler} -dumpmachine = {triple}）：\n\
                     内嵌的 henosis-rt 为 {embedded_triple} 编译，无法确认可以链接。\n\
                     请使用 gnu 目标的 clang，或用 'henosis run' 运行。"
                ));
            }
        }
    }
    // 临时目录名要**在同一进程内唯一**。
    //
    // 原来用「PID + `SystemTime` 纳秒」。同一进程里多个测试函数并发调用时，
    // 纳秒分辨率不足以保证互不相同——实测 `tests/llvm.rs` 并行跑会出现
    // `ld: cannot find ...henosis_rt_<pid>_3.a`：先结束的那个 `NativeLib::drop`
    // 把另一个还在链接的目录删了。
    //
    // 改成「PID + 进程内原子计数器 + 纳秒」：计数器保证同进程唯一，
    // 纳秒保留跨进程的额外区分（进程间本来就有 PID 区分，这里只是冗余保险）。
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "henosis-rt-{}-{sequence}-{unique}",
        std::process::id()
    ));
    let archive = match materialize_archive(&dir) {
        Ok(path) => path,
        Err(message) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(message);
        }
    };
    let mut args = vec![archive.display().to_string()];
    if cfg!(windows) {
        for lib in SYSTEM_LIBS {
            args.push(format!("-l{lib}"));
        }
    } else if cfg!(target_os = "linux") {
        // Linux: libm 独立，pthread/dl 通过单独的库提供。
        args.extend(["-lm", "-lpthread", "-ldl"].map(|s| s.to_string()));
    } else {
        // macOS (以及其它 Unix)：数学与 pthread 都在 libSystem 中；
        // libdl 不存在，传 -ldl 会被 ld 拒绝。
        args.push("-lm".to_string());
    }
    Ok(NativeLib { dir, args })
}

/// 产物的文本形式是否引用**内嵌原生运行时**（`henosis-rt` 的 `rt_*` 符号）。
///
/// 同时适用于 LLVM IR 与生成的 C：IR 里的 `@rt_time_parse` 与 C 里的
/// `rt_time_parse` 都含 `rt_time_` 这个子串，所以不必区分文本形式。
///
/// **全仓库只有这一份判据。** 以前 `main.rs::c_code_needs_native` 与
/// `tests/ir_to_llvm_coverage.rs::needs_native_lib` 各写一遍，改一处漏一处；
/// 现在 `main.rs` 的链接命令与 `tests/*.rs` 自建的 clang 命令都调它。
pub fn needs_native_lib(artifact: &str) -> bool {
    artifact.contains("rt_time_")
        || artifact.contains("rt_regex_")
        || artifact.contains("rt_json_")
        // `Url` 的语义（RFC 3986）在 `henosis::net`，它的 C ABI 是 `rt_url_*`。
        || artifact.contains("rt_url_")
}

/// 产物的文本形式是否引用 **native 适配层**（定义在 `cbackend_native.c` 里）。
///
/// 链接口径：命中就要把 `src/cbackend_native.c` 一起交给编译器。C 路线是把该
/// 文件内嵌进产物（[`crate::runtime::native_runtime`]），LLVM 路线必须靠这条
/// 判定单独把它加进链接命令——漏一个符号就是 `undefined reference`。
///
/// 符号清单（**只此一处**）：
/// - `hi_regex_` / `hi_json_` / `hi_native_`：正则、JSON 与原生句柄表的适配层；
/// - `hi_header_`：`Header` 的条目操作（`getAll` / `with` / `set` 与 `_ptr` 变体），
///   同样定义在 `cbackend_native.c`；
/// - `hi_result_record_box`：`Ok(记录)` 的装箱入口，纯记录载荷的程序也会用到；
/// - `hi_print_json_value`：Json 值的打印入口（旧直译路径直接调它）。
///
/// 同样同时适用于 IR 与 C：`@hi_json_` 与 `hi_json_` 都含后者。
pub fn needs_native_module(artifact: &str) -> bool {
    artifact.contains("hi_regex_")
        || artifact.contains("hi_json_")
        || artifact.contains("hi_native_")
        || artifact.contains("hi_header_")
        || artifact.contains("hi_result_record_box")
        || artifact.contains("hi_print_json_value")
        // `Url` / `NetError` 的适配层（句柄物化、字段取值、打印器）在
        // `cbackend_native.c`：LLVM 路线靠这条判定把它加进链接命令。
        || artifact.contains("hi_url_")
        || artifact.contains("hi_net_error_")
        || artifact.contains("hi_print_net_error")
}

/// C 编译器的目标 ABI 分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Abi {
    /// MSYS2 / MinGW 一类 gnu 目标
    Gnu,
    /// MSVC 目标
    Msvc,
    /// 其它（例如 Linux 的 `x86_64-pc-linux-gnu` 也会归到 Gnu；
    /// 这里只剩无法归类的 triple）
    Other(String),
}

pub fn classify_abi(triple: &str) -> Abi {
    let lower = triple.to_ascii_lowercase();
    if lower.contains("msvc") {
        Abi::Msvc
    } else if lower.contains("gnu") || lower.contains("mingw") {
        // clang 报 x86_64-w64-windows-gnu，MinGW 的 gcc 报 x86_64-w64-mingw32，
        // 两者都是 gnu ABI，可以链接同一份静态库。
        Abi::Gnu
    } else {
        Abi::Other(triple.to_string())
    }
}

/// 跑 `<cc> -dumpmachine` 探测 C 编译器的目标 triple。
pub fn probe_abi(compiler: &str) -> Result<Abi, String> {
    let output = std::process::Command::new(compiler)
        .arg("-dumpmachine")
        .output()
        .map_err(|e| format!("无法调用 {compiler} -dumpmachine: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{compiler} -dumpmachine 失败（退出码 {:?}）",
            output.status.code()
        ));
    }
    let triple = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if triple.is_empty() {
        return Err(format!("{compiler} -dumpmachine 没有输出目标 triple"));
    }
    Ok(classify_abi(&triple))
}

/// 编译器名是否就是 MSVC 的 `cl`（它不支持 `-dumpmachine`）。
pub fn is_msvc_driver(compiler: &str) -> bool {
    let name = Path::new(compiler)
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    name == "cl"
}
