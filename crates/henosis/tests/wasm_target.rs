//! L4 第一期验收：`--target=wasm` 的产物要**在 Node 里跑出与解释器逐字节一致的输出**。
//!
//! 判据不是「能编出 .wasm」——一个跑出空串的 .wasm 也能过前一条。真正的判据是：
//! 解释器写进 `examples/runnable/01-hello.out` 的字节，和 wasm 在 Node 里跑出来的字节相同。
//!
//! 浏览器路径（L4-2）单独一组用例：产物里要有浏览器能用的 index.html，且**真的在 headless
//! Chrome 里**跑出同一份输出。Node 与浏览器是两条用户实际会走的路，只测一条等于没测另一条
//! （instantiateStreaming 的 MIME 检查、必须 export memory 只在浏览器里暴露）。
//!
//! 环境缺席时的约定（测试**不许静默跳过**）：
//! - 没有 clang 的 wasm32 目标 → 打印 skip 理由后返回（本机 LLVM 自带 wasm32，正常不会跳过）；
//! - 没有 node → 打印 skip 理由后返回（只影响 Node 用例）；
//! - 没有 Chrome / Edge → 打印 skip 理由后返回（只影响浏览器用例，可用 HENOSIS_CHROME 指定）。
//! 拒绝类用例（fs / 时间 / `--emit-llvm` 冲突）在**调用 clang 之前**就报错，所以它们不需要 node。

mod browser;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

fn runnable(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/runnable")
        .join(name)
}

fn out_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("henosis-wasm-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("无法创建临时产物目录");
    dir
}

fn compiler_name() -> String {
    std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
        if cfg!(windows) {
            "clang".to_string()
        } else {
            "cc".to_string()
        }
    })
}

/// WASM 工具链是否真的可用：**真编一个探针**，而不是只看 `--print-targets`。
///
/// 只看 `--print-targets` 会误判：clang 列出了 wasm32 目标，但链接阶段要 `wasm-ld`
/// （Windows 上随 LLVM 装好；Linux 上来自单独的 lld 包，CI 镜像不保证有）。
/// 探针失败时把 stderr 片段带出来，跳过理由才可复现。
fn wasm_toolchain_probe() -> Result<(), String> {
    let dir = out_dir();
    let source = dir.join("probe.c");
    let wasm = dir.join("probe.wasm");
    fs::write(
        &source,
        "__attribute__((import_module(\"env\"), import_name(\"print_str\")))\nextern void print_str(const char *s);\nint main(void) { print_str(\"probe\"); return 0; }\n",
    )
    .expect("写探针源码失败");
    let output = Command::new(compiler_name())
        .arg("--target=wasm32-unknown-unknown")
        .arg("-O2")
        .arg("-nostdlib")
        .arg("-Wl,--no-entry")
        .arg("-Wl,--export=main")
        .arg("-Wl,--export-memory")
        .arg("-o")
        .arg(&wasm)
        .arg(&source)
        .output();
    match output {
        Ok(output) if output.status.success() && wasm.is_file() => Ok(()),
        Ok(output) => Err(format!(
            "{} 编不出 wasm32（缺 wasm32 目标或 wasm-ld？）:\n{}",
            compiler_name(),
            String::from_utf8_lossy(&output.stderr)
        )),
        Err(error) => Err(format!("无法启动 {}: {error}", compiler_name())),
    }
}

/// 探针结果缓存一次：三条用例都要用工具链，重复编探针既是浪费，也会让它们并发写同一个
/// probe.c / probe.wasm（偶发「探针编不出来」的假 skip）。
fn toolchain() -> Result<(), String> {
    static PROBE: OnceLock<Result<(), String>> = OnceLock::new();
    PROBE.get_or_init(wasm_toolchain_probe).clone()
}

fn have_node() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn build_wasm(entry: &Path, out: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_henosis"))
        .arg("build")
        .arg(entry)
        .arg("--target=wasm")
        .arg(format!("--out={}", out.display()))
        .output()
        .expect("无法启动 henosis")
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

/// 用产物旁边的 .mjs 加载器跑 .wasm（取的是 std**out**，与原生程序可比）。
fn run_with_node(loader: &Path, wasm: &Path) -> String {
    let output = Command::new("node")
        .arg(loader)
        .arg(wasm)
        .output()
        .expect("无法启动 node");
    assert!(
        output.status.success(),
        "node 跑 wasm 失败（退出码 {:?}）:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

/// 01-hello 是本期的**唯一**目标：`print("hello, world")`。
///
/// 这条用例同时钉住三件事：产物真的是 wasm（魔数 \0asm）、加载器生成在产物旁边、
/// 输出与解释器的 .out 逐字节相同。
#[test]
fn wasm_hello_matches_interpreter() {
    if let Err(reason) = toolchain() {
        eprintln!("skip wasm_hello_matches_interpreter：{reason}");
        return;
    }
    if !have_node() {
        eprintln!("skip wasm_hello_matches_interpreter：环境里没有 node（无法执行 .wasm）");
        return;
    }
    let entry = runnable("01-hello.henosis");
    let wasm = out_dir().join("hello.wasm");
    let output = build_wasm(&entry, &wasm);
    assert!(
        output.status.success(),
        "wasm 构建失败:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        stderr_of(&output)
    );
    let bytes = fs::read(&wasm).expect("产物不存在");
    assert!(bytes.len() > 8, "wasm 产物太小：{} 字节", bytes.len());
    assert_eq!(&bytes[..4], b"\0asm", "产物不是 wasm 模块（魔数不对）");

    let loader = wasm.with_extension("mjs");
    assert!(loader.is_file(), "没有生成加载器 {}", loader.display());
    assert!(
        fs::read_to_string(&loader)
            .expect("读加载器失败")
            .contains("print_str"),
        "加载器里没有 print_str 的 import 实现"
    );

    let stdout = run_with_node(&loader, &wasm);
    let expected = fs::read_to_string(runnable("01-hello.out")).expect("读 01-hello.out 失败");
    assert_eq!(stdout, expected, "wasm 输出与解释器不一致");
}

/// 用到 Fs 的程序必须**明确报错**，且不留下半成品 .wasm（明确报错 > 静默错值）。
#[test]
fn wasm_rejects_fs() {
    let wasm = out_dir().join("fs.wasm");
    let output = build_wasm(&runnable("18-fs.henosis"), &wasm);
    assert!(!output.status.success(), "用到 Fs 的程序不该构建成功");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("--target=wasm 不支持") && stderr.contains("文件系统"),
        "错误信息没有说清是文件系统不支持：\n{stderr}"
    );
    assert!(!wasm.exists(), "报错之后还留下了产物 {}", wasm.display());
}

/// 时间（Time / DateTime / Duration）同样必须明确报错。
#[test]
fn wasm_rejects_time() {
    let wasm = out_dir().join("time.wasm");
    let output = build_wasm(&runnable("17-time.henosis"), &wasm);
    assert!(!output.status.success(), "用到 Time 的程序不该构建成功");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("--target=wasm 不支持") && stderr.contains("时间"),
        "错误信息没有说清是时间不支持：\n{stderr}"
    );
    assert!(!wasm.exists(), "报错之后还留下了产物 {}", wasm.display());
}

/// 列表 / Map 属于第二期：现在必须报「还没实现」，而不是让 clang 喷一堆 undeclared identifier。
#[test]
fn wasm_reports_lists_as_phase_two() {
    let wasm = out_dir().join("collections.wasm");
    let output = build_wasm(&runnable("06-collections.henosis"), &wasm);
    assert!(!output.status.success(), "用到 List 的程序不该构建成功");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("--target=wasm 不支持") && stderr.contains("第二期"),
        "错误信息没有指出是第二期能力：\n{stderr}"
    );
    assert!(!wasm.exists(), "报错之后还留下了产物 {}", wasm.display());
}

/// WASM 只走 C 后端：`--target=wasm` 与 `--emit-llvm` 同时给必须明确拒绝，而不是二选一静默生效。
///
/// # memory-s2 复核 R2 的回归：生成代码的 arena 释放调用
///
/// `hi_run_arena_release` 的「发不发」判据是**产物文本里有没有 arena 标记**，用户字符串
/// 字面量（`print("hi_run_alloc(")` 这类）也会命中，于是纯标量程序的 `main` 末尾多一条
/// 释放调用。wasm_runtime.c 必须给这个符号留空实现，否则原本能编的 WASM 程序会链接失败。
#[test]
fn wasm_scalar_program_with_arena_marker_literals_still_builds() {
    if let Err(reason) = toolchain() {
        eprintln!("skip wasm_scalar_program_with_arena_marker_literals_still_builds：{reason}");
        return;
    }
    let dir = out_dir().join("arena-marker-literals");
    fs::create_dir_all(&dir).expect("无法创建用例目录");
    let entry = dir.join("arena-marker-literals.henosis");
    fs::write(
        &entry,
        "main() {\n    print(\"hi_run_alloc(\")\n    print(\"hi_run_calloc(\")\n    print(\"hi_entries\")\n}\n",
    )
    .expect("写用例源码失败");
    let wasm = dir.join("arena-marker-literals.wasm");
    let output = build_wasm(&entry, &wasm);
    assert!(
        output.status.success(),
        "纯标量程序不该因为字面量含 arena 标记而构建失败：\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        stderr_of(&output)
    );
    assert!(wasm.is_file(), "没有生成 {}（构建成功却没有产物）", wasm.display());
    if have_node() {
        let stdout = run_with_node(&wasm.with_extension("mjs"), &wasm);
        assert_eq!(
            stdout, "hi_run_alloc(\nhi_run_calloc(\nhi_entries\n",
            "含 arena 标记字面量的标量程序输出不对"
        );
    }
}

/// 闭包属于第二期：必须明确报「闭包」，而不是让 clang 喷未声明符号。
///
/// 判据用闭包特征符号（`hi_closure` / `hi_lam_`），**不用** arena 的分配入口
/// `hi_run_`——后者会被用户字符串字面量误命中，而 wasm_runtime.c 已经给释放调用留了空实现。
#[test]
fn wasm_reports_closures_as_phase_two() {
    let dir = out_dir().join("closure");
    fs::create_dir_all(&dir).expect("无法创建用例目录");
    let entry = dir.join("closure.henosis");
    fs::write(
        &entry,
        "main() {\n    let base = 2\n    let add = (x: Integer) => x + base\n    print(add(1))\n}\n",
    )
    .expect("写用例源码失败");
    let wasm = dir.join("closure.wasm");
    let output = build_wasm(&entry, &wasm);
    assert!(!output.status.success(), "捕获闭包不该构建成功");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("--target=wasm 不支持") && stderr.contains("闭包"),
        "错误信息没有指出闭包是第二期能力：\n{stderr}"
    );
    assert!(!wasm.exists(), "报错之后还留下了产物 {}", wasm.display());
}

#[test]
fn wasm_rejects_llvm_backend() {
    let output = Command::new(env!("CARGO_BIN_EXE_henosis"))
        .arg("build")
        .arg(runnable("01-hello.henosis"))
        .arg("--target=wasm")
        .arg("--emit-llvm")
        .arg(format!("--out={}", out_dir().join("nope.wasm").display()))
        .output()
        .expect("无法启动 henosis");
    assert!(!output.status.success(), "--target=wasm + --emit-llvm 不该成功");
    assert!(
        stderr_of(&output).contains("不能与 LLVM 后端同用"),
        "错误信息没有说清冲突：\n{}",
        stderr_of(&output)
    );
}

// ============================================================================
// 浏览器路径（L4-2）
//
// Node 加载器和浏览器加载器是**两条**用户实际会走的路。只测 Node 的话，
// instantiateStreaming 的 MIME 检查、必须 export memory、file:// 下的 CORS
// 这些只在浏览器里暴露的问题，坏了测试也不会红。
//
// 用的是 --headless=new --dump-dom：无窗口，不碰用户桌面，不注入键鼠。
// ============================================================================

/// 浏览器用例的公共前置：wasm32 工具链 + 一个可用的 Chrome/Edge。
///
/// 缺任何一样都**打印理由后跳过**，不静默通过。
fn browser_ready(test: &str) -> Option<PathBuf> {
    if let Err(reason) = toolchain() {
        eprintln!("skip {test}：{reason}");
        return None;
    }
    match browser::find_chrome() {
        Some(chrome) => Some(chrome),
        None => {
            eprintln!(
                "skip {test}：找不到 Chrome / Edge（可用环境变量 HENOSIS_CHROME 指定浏览器可执行文件）"
            );
            None
        }
    }
}

/// 编 01-hello 到 dir，返回 (演示页路径, 演示页源码)。
fn build_hello_page(dir: &Path) -> (PathBuf, String) {
    fs::create_dir_all(dir).expect("无法创建浏览器用例的产物目录");
    let wasm = dir.join("hello.wasm");
    let output = build_wasm(&runnable("01-hello.henosis"), &wasm);
    assert!(
        output.status.success(),
        "wasm 构建失败:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        stderr_of(&output)
    );
    let page = dir.join("index.html");
    assert!(
        page.is_file(),
        "没有生成浏览器演示页 {}（--target=wasm 的产物里必须有它，浏览器路径走的就是它）",
        page.display()
    );
    let source = fs::read_to_string(&page).expect("读演示页失败");
    (page, source)
}

fn hello_expected() -> String {
    fs::read_to_string(runnable("01-hello.out")).expect("读 01-hello.out 失败")
}

/// 真实跑一次 headless Chrome，并把失败现场（DOM / 页面自己报的错）带出来。
fn dump_or_panic(chrome: &Path, server: &browser::StaticServer) -> String {
    browser::dump_dom(chrome, &server.url("/")).unwrap_or_else(|error| {
        panic!(
            "headless Chrome 抓 DOM 失败：{error}\n（服务端录到的请求：{:?}）",
            server.hits()
        )
    })
}

/// 浏览器路径的判据与 Node 路径相同：**输出与解释器的 .out 逐字节一致**。
///
/// 额外钉住三件事：
/// 1. 产物里有浏览器能用的 index.html（不是只有 Node 专用的 .mjs）；
/// 2. 演示页走的是 instantiateStreaming（MIME 检查这条坑就是它带来的）；
/// 3. 页面真的以 application/wasm 取到了 .wasm——MIME 不对时 instantiateStreaming 会拒绝，
///    所以「服务端记录到这个 Content-Type」是输出正确的前提证据。
#[test]
fn wasm_hello_runs_in_headless_chrome() {
    let Some(chrome) = browser_ready("wasm_hello_runs_in_headless_chrome") else {
        return;
    };
    let dir = out_dir().join("browser");
    let (_page, source) = build_hello_page(&dir);
    assert!(
        source.contains("instantiateStreaming"),
        "演示页没有用 instantiateStreaming（Content-Type: application/wasm 这条坑就没人测了）"
    );
    assert!(
        !source.contains("node:fs"),
        "演示页引用了 node:fs —— 浏览器里跑不了"
    );

    let server = browser::StaticServer::serve(&dir);
    eprintln!(
        "headless Chrome: {} → {}（端口由内核分配，不会抢别人的端口）",
        chrome.display(),
        server.url("/")
    );
    let dom = dump_or_panic(&chrome, &server);

    let status = browser::body_status(&dom).unwrap_or_default();
    let page_err = browser::pre_text(&dom, "err").unwrap_or_default();
    assert_eq!(
        status,
        "ok",
        "浏览器里没有跑成功（body status = {status:?}）\n页面报的错：\n{page_err}\nDOM 片段：\n{}",
        dom.chars().take(1500).collect::<String>()
    );

    let stdout = browser::pre_text(&dom, "out").expect("DOM 里找不到 #out");
    assert_eq!(stdout, hello_expected(), "浏览器里的输出与解释器不一致");

    let hits = server.hits();
    assert!(
        hits.iter()
            .any(|hit| hit.path.ends_with("hello.wasm") && hit.content_type == "application/wasm"),
        "没有以 application/wasm 提供 hello.wasm，实际请求记录：{hits:?}"
    );
}

/// 反向用例：**MIME 给错时必须红**，否则上面那条用例可能只是「怎么都能过」。
///
/// 这条同时是「三个坑」里的第二个坑的自动版：静态服务把 .wasm 当
/// application/octet-stream 发出去时，instantiateStreaming 必须拒绝，
/// 页面必须把原因写进 #err（而不是静默空白）。
#[test]
fn wasm_browser_fails_loudly_on_wrong_mime() {
    let Some(chrome) = browser_ready("wasm_browser_fails_loudly_on_wrong_mime") else {
        return;
    };
    let dir = out_dir().join("browser-mime");
    build_hello_page(&dir);
    let server = browser::StaticServer::serve_with(&dir, "application/octet-stream");
    let dom = dump_or_panic(&chrome, &server);

    let status = browser::body_status(&dom).unwrap_or_default();
    let page_err = browser::pre_text(&dom, "err").unwrap_or_default();
    assert_eq!(
        status,
        "error",
        "MIME 不对时演示页居然报成功（status={status:?}）——那说明 instantiateStreaming 这条坑没被测到\nDOM 片段：\n{}",
        dom.chars().take(1500).collect::<String>()
    );
    let lower = page_err.to_lowercase();
    assert!(
        lower.contains("mime") || lower.contains("instantiatestreaming"),
        "页面报了错但没说清是 MIME / instantiateStreaming 的问题：\n{page_err}"
    );
    let stdout = browser::pre_text(&dom, "out").unwrap_or_default();
    assert!(
        stdout.is_empty(),
        "加载失败时不该有 stdout，实际：{stdout:?}"
    );
}
