//! Bytes（ADR 0044）与 `Fs` 二进制入口的回归测试。
//!
//! ## 为什么有这一份
//!
//! `b"..."` 字面量、`Bytes` 类型、`Fs.readBytes` / `Fs.writeBytes` 落地时**没有新增
//! 任何自动化测试**（final-gate-4 / final-gate-5 报告都把它列为剩余风险 #1）：当时的
//! 正确性证据全部来自 `.meta` 下的手工探针。门禁语料也救不了这里——66 个 examples、
//! 67 个 sweep 程序、111 个对拍探针里**一条 Bytes 程序都没有**，所以「门禁全绿」
//! 并不覆盖这一片能力。
//!
//! ## 判据
//!
//! 1. **三路逐字节一致**：同一份源码，解释器（`henosis run`）、C 后端、LLVM 后端的
//!    stdout 必须完全相同。这是本项目对后端正确性的统一定义（同 `native_parity.rs`），
//!    不是「能编过就行」。
//! 2. **用户可见格式单独钉住**：`Bytes` 的规范打印（`b"\0\x01\x7f\x80\xff"`）、
//!    `Bytes.text()` 的 `Ok(..)` / `Err(..)` 形态都是格式契约；只对拍三路只能证明
//!    「三边一起对」，所以每条用例再对一处显式期望。
//! 3. **不支持的形状必须明确拒绝**：`List<Bytes>` / `Map<_, Bytes>` 的容器表示由 ADR 0044
//!    D2 明确留到后续步骤（§十一「明确不做」），`--target=wasm` 上的 Bytes 在第一期同样
//!    拒绝（D3 表末行）——这些位置只允许明确报错（稳定码 `E-BYTES-TARGET`），不允许
//!    静默产出半坏产物或错值。
//!
//! ## 环境缺席
//!
//! 按 `native_parity.rs` 的约定**打印理由后跳过**，不静默通过：没有 C 编译器
//! （可用 `HENOSIS_CC` 指定）就无法验证两个原生后端。拒绝类用例（LLVM 闸门 / WASM
//! 闸门）在**调用 clang 之前**就报错，因此不依赖工具链。
//!
//! ## 目录隔离
//!
//! 每个用例、甚至每条腿都独占一个临时目录（`tests/common/mod.rs` 的 `ScratchDir`）：
//! 两个 `cargo test` 进程并跑时不能抢同一批 `.exe`；`Fs` 用例还要按腿隔离，否则
//! 解释器写下的文件会被原生产物读到，「往返」就不再是各自跑的往返了。

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn henosis() -> &'static str {
    env!("CARGO_BIN_EXE_henosis")
}

/// 与 `native_parity.rs` / `package_build.rs` 同一口径：Windows 默认 `clang`，其余 `cc`。
fn compiler_name() -> String {
    std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
        if cfg!(windows) {
            "clang".to_string()
        } else {
            "cc".to_string()
        }
    })
}

fn have_compiler() -> bool {
    Command::new(compiler_name())
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// 没有 C 编译器时打印理由并让调用方 return（**不静默通过**）。
fn skip_reason(test: &str) -> bool {
    if have_compiler() {
        return false;
    }
    eprintln!("skip {test}：找不到 C 编译器（可用 HENOSIS_CC 指定）；原生两路无法验证");
    true
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n")
}

fn write_source(dir: &Path, name: &str, source: &str) -> PathBuf {
    fs::create_dir_all(dir)
        .unwrap_or_else(|error| panic!("建不了用例目录 {}: {error}", dir.display()));
    let path = dir.join(format!("{name}.henosis"));
    fs::write(&path, source).unwrap_or_else(|error| panic!("写不了 {}: {error}", path.display()));
    path
}

/// 解释器腿：走真实 CLI（`henosis run`），并把工作目录切到用例目录，
/// 这样 `Fs` 里的相对路径落在各条腿自己的沙箱里。
fn run_interpreter(dir: &Path, source: &Path) -> Output {
    Command::new(henosis())
        .arg("run")
        .arg(source)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|error| panic!("无法启动 henosis run: {error}"))
}

fn build_native(dir: &Path, source: &Path, out: &Path, llvm: bool) -> Output {
    let mut command = Command::new(henosis());
    command.arg("build").arg(source);
    if llvm {
        command.arg("--emit-llvm");
    }
    command.arg(format!("--out={}", out.display()));
    command
        .current_dir(dir)
        .output()
        .unwrap_or_else(|error| panic!("无法启动 henosis build: {error}"))
}

/// 一条后端腿：写源码 → 构建 → 跑产物 → 取 stdout。失败时把两段输出都带出来。
fn native_leg(scratch: &Path, name: &str, tag: &str, source: &str, llvm: bool) -> String {
    let dir = scratch.join(format!("{name}-{tag}"));
    let src = write_source(&dir, name, source);
    let exe = dir.join(format!("{name}-{tag}{}", std::env::consts::EXE_SUFFIX));
    let build = build_native(&dir, &src, &exe, llvm);
    assert!(
        build.status.success(),
        "{name}（{tag}）构建失败（exit={:?}）\nstdout:\n{}\nstderr:\n{}",
        build.status.code(),
        stdout_of(&build),
        stderr_of(&build)
    );
    let run = Command::new(&exe)
        .current_dir(&dir)
        .output()
        .unwrap_or_else(|error| panic!("跑不动产物 {}: {error}", exe.display()));
    assert!(
        run.status.success(),
        "{name}（{tag}）产物运行失败（exit={:?}）\nstdout:\n{}\nstderr:\n{}",
        run.status.code(),
        stdout_of(&run),
        stderr_of(&run)
    );
    stdout_of(&run)
}

/// 三路对拍，返回解释器的 stdout（供调用方再对显式期望）。
fn three_way(scratch: &Path, name: &str, source: &str) -> String {
    let interp_dir = scratch.join(format!("{name}-interp"));
    let interp_src = write_source(&interp_dir, name, source);
    let interp = run_interpreter(&interp_dir, &interp_src);
    assert!(
        interp.status.success(),
        "{name}: 解释器跑不通（exit={:?}）\nstdout:\n{}\nstderr:\n{}",
        interp.status.code(),
        stdout_of(&interp),
        stderr_of(&interp)
    );
    let interp_out = stdout_of(&interp);

    let c_out = native_leg(scratch, name, "c", source, false);
    assert_eq!(c_out, interp_out, "{name}: C 后端输出与解释器不一致");

    let llvm_out = native_leg(scratch, name, "llvm", source, true);
    assert_eq!(llvm_out, interp_out, "{name}: LLVM 后端输出与解释器不一致");

    interp_out
}

// ===========================================================================
// 一、裸 Bytes：字面量 / 标量 API / 打印格式（三路对拍）
// ===========================================================================

/// 覆盖 ADR 0044 P0 的全部标量操作：字面量（非 ASCII 源码字符按 UTF-8 进字节串）、
/// `length`、`isEmpty`、`get`（含越界 `null`）、下标、`concat`、`slice`（含越界钳制与
/// `from > to`）、`==` / `!=`、`Text.bytes()`、`Bytes.text()`、`clone()`。
///
/// 对应 ADR 0044 D9 的最小验收 #1（字面量与转义）、#2（打印 / 回读）、#4（切片与相等）。
const BYTES_CORE: &str = r#"fn main() {
    let lit = b"hi"
    print(lit)
    print(lit.length)
    print(lit.isEmpty())
    print(b"".isEmpty())
    print(lit.get(0))
    print(lit.get(99))
    print(lit[1])
    print(lit.concat(b"!"))
    print(b"abcdef".slice(1, 3))
    print(b"abc".slice(1, 99))
    print(b"abc".slice(2, 1))
    print(b"é".length)
    print(b"é")
    print(b"".length)
    print(lit == b"hi")
    print(lit != b"hi")
    print(b"\x00\x01\x7f\x80\xff")
    print("abc".bytes().length)
    print("abc".bytes().text())
    let copy = lit.clone()
    print(copy == lit)
}
"#;

/// `Bytes` 的规范打印是**转义**形式（`b"\0\x01\x7f\x80\xff"`），不是把字节原样
/// 吐进终端；越界 `get` 打印 `null` 而不是 0 或空。这两条都是用户可见契约。
const BYTES_CORE_EXPECTED: &str = concat!(
    "b\"hi\"\n",
    "2\n",
    "false\n",
    "true\n",
    "104\n",
    "null\n",
    "105\n",
    "b\"hi!\"\n",
    "b\"bc\"\n",
    "b\"bc\"\n",
    "b\"\"\n",
    "2\n",
    "b\"\\xc3\\xa9\"\n",
    "0\n",
    "true\n",
    "false\n",
    "b\"\\0\\x01\\x7f\\x80\\xff\"\n",
    "3\n",
    "Ok(abc)\n",
    "true\n",
);

#[test]
fn bytes_core_operations_are_identical_three_way() {
    if skip_reason("bytes_core_operations_are_identical_three_way") {
        return;
    }
    let scratch = common::ScratchDir::new("bytes-core");
    let stdout = three_way(scratch.path(), "bytes-core", BYTES_CORE);
    assert_eq!(
        stdout, BYTES_CORE_EXPECTED,
        "Bytes 标量操作的输出与期望不符（三路已互相一致，说明期望本身或三边一起漂了）"
    );
}

// ===========================================================================
// 二、Text ↔ Bytes：UTF-8 往返（合法）
// ===========================================================================

/// `Text.bytes()` 必须是 **UTF-8 字节**（不是 UTF-16、也不是码点），`Bytes.text()`
/// 必须能把它还原成同一个 `Text`。用非 ASCII 文本才能把「按字节还是按字符」区分开：
/// `"héllo 中文"` 是 8 个字符、13 个 UTF-8 字节。对应 ADR 0044 D9 #3。
const TEXT_BYTES_ROUNDTRIP: &str = r#"fn main() {
    let s = "héllo 中文"
    let raw = s.bytes()
    print(raw.length)
    print(raw)
    print(raw.text())
    switch raw.text() {
        Ok(t) => print(t == s)
        Err(e) => print("err")
    }
    print("".bytes().length)
    print(b"".text())
    print(b"hi".text())
}
"#;

const TEXT_BYTES_EXPECTED: &str = concat!(
    "13\n",
    "b\"h\\xc3\\xa9llo \\xe4\\xb8\\xad\\xe6\\x96\\x87\"\n",
    "Ok(héllo 中文)\n",
    "true\n",
    "0\n",
    "Ok()\n",
    "Ok(hi)\n",
);

#[test]
fn text_bytes_roundtrip_preserves_utf8() {
    if skip_reason("text_bytes_roundtrip_preserves_utf8") {
        return;
    }
    let scratch = common::ScratchDir::new("bytes-text");
    let stdout = three_way(scratch.path(), "text-roundtrip", TEXT_BYTES_ROUNDTRIP);
    assert_eq!(
        stdout, TEXT_BYTES_EXPECTED,
        "Text.bytes() / Bytes.text() 的 UTF-8 往返有偏差（13 字节 / 8 字符这条最关键）"
    );
}

// ===========================================================================
// 三、Bytes.text() 对非法 UTF-8 的拒绝
// ===========================================================================

/// 五类非法序列各自是最小样本，覆盖 `hi_bytes_utf8_error_at` 判定的五个分支：
/// 截断、坏续字节、过长编码、代理区、超出 U+10FFFF。
///
/// 判据不是「文案一字不差」，而是三点：`Err(..)` 形态、说明里点明 UTF-8、
/// **报出出错字节的起点**。起点是三个后端各自算的，最容易漂的正是它。
const INVALID_UTF8: &str = r#"fn show(label: Text, b: Bytes) {
    print(label)
    print(b.text())
}

fn main() {
    show("truncated", b"\xE2\x82")
    show("bad-cont", b"a\xE2\x28b")
    show("overlong", b"\xC0\x80")
    show("surrogate", b"\xED\xA0\x80")
    show("too-big", b"\xF4\x90\x80\x80")
    show("ok", b"hello")
}
"#;

/// 失败形态：`Err(<说明>)`，说明里带「第 N 个字节起」。
fn assert_invalid_utf8(line: &str, offset: usize, case: &str) {
    assert!(
        line.starts_with("Err(") && line.ends_with(')'),
        "{case}: 非法 UTF-8 的失败形态不是 Err(..)：{line}"
    );
    assert!(
        line.contains("UTF-8"),
        "{case}: 错误说明没有点明是 UTF-8：{line}"
    );
    let expected = format!("第 {offset} 个字节起");
    assert!(
        line.contains(&expected),
        "{case}: 错误说明没有报对出错字节的起点（期望「{expected}」）：{line}"
    );
}

#[test]
fn bytes_text_rejects_invalid_utf8_identically() {
    if skip_reason("bytes_text_rejects_invalid_utf8_identically") {
        return;
    }
    let scratch = common::ScratchDir::new("bytes-utf8");
    let stdout = three_way(scratch.path(), "invalid-utf8", INVALID_UTF8);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines.len(),
        12,
        "非法 UTF-8 用例应有 6 组「标签 + 结果」共 12 行，实际：\n{stdout}"
    );
    let cases = [
        ("truncated", 0usize),
        ("bad-cont", 1),
        ("overlong", 0),
        ("surrogate", 0),
        ("too-big", 0),
    ];
    for (index, entry) in cases.iter().enumerate() {
        // `*entry` 是一次解引用：`(&str, usize)` 全是 Copy，后续两处都不用再解引用。
        let (case, offset) = *entry;
        assert_eq!(
            lines[index * 2],
            case,
            "第 {index} 组的标签不是 {case}：\n{stdout}"
        );
        assert_invalid_utf8(lines[index * 2 + 1], offset, case);
    }
    assert_eq!(
        lines[11], "Ok(hello)",
        "合法 UTF-8 必须成功解码成 Ok(..)：\n{stdout}"
    );
}

// ===========================================================================
// 四、Fs.readBytes / Fs.writeBytes 往返
// ===========================================================================

/// 写进文件的必须是**逐字节原样**的二进制（含 NUL 与 `0xff`），读回来必须相等；
/// 空 `Bytes` 写入后读回长度 0（不能读成 1 个 NUL，也不能 `Err`）。
///
/// 相对路径 + 每条腿独立工作目录：三条腿各写各的沙箱，谁也别读谁写完的文件。
const FS_BYTES_ROUNDTRIP: &str = r#"fn main() {
    let dir = "data"
    switch Fs.mkdir(dir) {
        Ok(_) => print("dir ok")
        Err(e) => print("dir fail: {e}")
    }
    let file = Fs.join(dir, "raw.bin")
    switch Fs.writeBytes(file, b"\x00\x01\x7f\x80\xff") {
        Ok(_) => print("writeBytes ok")
        Err(e) => print("writeBytes fail: {e}")
    }
    switch Fs.readBytes(file) {
        Ok(raw) => {
            print(raw)
            print(raw.length)
            print(raw.isEmpty())
            print(raw == b"\x00\x01\x7f\x80\xff")
            print(raw.get(0))
            print(raw.get(4))
            print(raw.slice(1, 3))
        }
        Err(e) => print("readBytes fail: {e}")
    }
    switch Fs.writeBytes(file, b"") {
        Ok(_) => print("empty write ok")
        Err(e) => print("empty write fail: {e}")
    }
    switch Fs.readBytes(file) {
        Ok(raw) => print(raw.length == 0)
        Err(e) => print("empty read fail: {e}")
    }
}
"#;

const FS_BYTES_EXPECTED: &str = concat!(
    "dir ok\n",
    "writeBytes ok\n",
    "b\"\\0\\x01\\x7f\\x80\\xff\"\n",
    "5\n",
    "false\n",
    "true\n",
    "0\n",
    "255\n",
    "b\"\\x01\\x7f\"\n",
    "empty write ok\n",
    "true\n",
);

#[test]
fn fs_bytes_roundtrip_matches_interpreter() {
    if skip_reason("fs_bytes_roundtrip_matches_interpreter") {
        return;
    }
    let scratch = common::ScratchDir::new("bytes-fs");
    let stdout = three_way(scratch.path(), "fs-roundtrip", FS_BYTES_ROUNDTRIP);
    assert_eq!(
        stdout, FS_BYTES_EXPECTED,
        "Fs.readBytes / Fs.writeBytes 的二进制往返有偏差"
    );
}

// ===========================================================================
// 五、Bytes? 与记录字段（聚合里装 Bytes 的**已有**原生表示）
// ===========================================================================

/// `Bytes` 不是「随便什么聚合都装得下」：`Bytes?`（`%hi_opt_bytes`）与记录字段
/// （`%hi_bytes`）有原生表示，`List<Bytes>` / `Map<_, Bytes>` 没有（见第六、七节）。
/// 这条用例同时钉住「空 Bytes 与 null 是两件事」：`tag: b""` 打 `b""`，`tag: null` 打 `null`。
const BYTES_OPTIONAL_RECORD: &str = r#"record Packet {
    payload: Bytes
    tag: Bytes?
}

fn main() {
    let p = Packet(payload: b"abc", tag: b"")
    print(p)
    print(p.payload)
    print(p.tag ?? b"none")
    let q = Packet(payload: b"", tag: null)
    print(q)
    print(q.payload.isEmpty())
    print(q.tag)
}
"#;

const BYTES_OPTIONAL_EXPECTED: &str = concat!(
    "Packet { payload: b\"abc\", tag: b\"\" }\n",
    "b\"abc\"\n",
    "b\"\"\n",
    "Packet { payload: b\"\", tag: null }\n",
    "true\n",
    "null\n",
);

#[test]
fn bytes_optional_record_fields_are_identical_three_way() {
    if skip_reason("bytes_optional_record_fields_are_identical_three_way") {
        return;
    }
    let scratch = common::ScratchDir::new("bytes-opt");
    let stdout = three_way(scratch.path(), "bytes-optional", BYTES_OPTIONAL_RECORD);
    assert_eq!(
        stdout, BYTES_OPTIONAL_EXPECTED,
        "含 Bytes / Bytes? 字段的记录打印与读取有偏差"
    );
}

// ===========================================================================
// 六、聚合格局的拒绝：LLVM 没有 List<Bytes> / Map<_, Bytes> 的原生表示
// ===========================================================================

const LIST_OF_BYTES: &str = r#"fn main() {
    let xs: List<Bytes> = [b"a", b"bb"]
    print(xs.length)
    print(xs.get(1))
}
"#;

const MAP_OF_BYTES: &str = r#"fn main() {
    let m: Map<Text, Bytes> = { "a": b"x" }
    print(m.length)
}
"#;

/// LLVM 闸门（`ir_to_llvm::reject_unsupported_bytes_shapes`）必须在**生成之前**拒绝，
/// 给出稳定码 `E-BYTES-TARGET` + 具体形状，且不留产物。
fn assert_llvm_rejects_shape(name: &str, source: &str, shape: &str, tag: &str) {
    let scratch = common::ScratchDir::new(tag);
    let dir = scratch.path().join("work");
    let src = write_source(&dir, name, source);
    let out = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let build = build_native(&dir, &src, &out, true);
    assert!(
        !build.status.success(),
        "LLVM 不该接受 {shape}（ADR 0044 D2 没有原生表示）：\n{}",
        stdout_of(&build)
    );
    let stderr = stderr_of(&build);
    assert!(
        stderr.contains("E-BYTES-TARGET"),
        "拒绝 {shape} 时必须给稳定码 E-BYTES-TARGET：\n{stderr}"
    );
    assert!(
        stderr.contains(shape),
        "错误信息没有点明具体形状 {shape}：\n{stderr}"
    );
    assert!(
        !out.exists(),
        "拒绝 {shape} 之后还留下了产物 {}（半坏产物比报错更糟）",
        out.display()
    );
}

#[test]
fn llvm_rejects_list_of_bytes() {
    if skip_reason("llvm_rejects_list_of_bytes") {
        return;
    }
    assert_llvm_rejects_shape(
        "list-of-bytes",
        LIST_OF_BYTES,
        "List<Bytes>",
        "bytes-ll-list",
    );
}

#[test]
fn llvm_rejects_map_with_bytes_values() {
    if skip_reason("llvm_rejects_map_with_bytes_values") {
        return;
    }
    assert_llvm_rejects_shape(
        "map-of-bytes",
        MAP_OF_BYTES,
        "Map<Text, Bytes>",
        "bytes-ll-map",
    );
}

/// C 后端目前同样不支持这两种形状，但它报的是「尚未支持的列表元素 / Map 值」，
/// **没有**稳定码（final-gate-4 §7-3 已登记的口径不一致）。
///
/// 所以判据取「要么明确拒绝、要么与解释器一致」：C 后端将来若支持了聚合里的 Bytes，
/// 这条用例依然成立（不必因为功能落地而变红）；但**静默产出错值**一定红。
#[test]
fn c_backend_never_silently_accepts_nested_bytes() {
    if skip_reason("c_backend_never_silently_accepts_nested_bytes") {
        return;
    }
    for (name, source) in [
        ("list-of-bytes", LIST_OF_BYTES),
        ("map-of-bytes", MAP_OF_BYTES),
    ] {
        let scratch = common::ScratchDir::new(&format!("bytes-c-{name}"));

        // 解释器能跑：说明这是**原生后端的缺口**，不是语言不支持这种形状。
        let interp_dir = scratch.path().join("interp");
        let interp_src = write_source(&interp_dir, name, source);
        let interp = run_interpreter(&interp_dir, &interp_src);
        assert!(
            interp.status.success(),
            "{name}: 解释器本身应当能跑（缺口在原生后端）：\n{}",
            stderr_of(&interp)
        );
        let expected = stdout_of(&interp);

        let dir = scratch.path().join("c");
        let src = write_source(&dir, name, source);
        let out = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        let build = build_native(&dir, &src, &out, false);
        if build.status.success() {
            let run = Command::new(&out)
                .current_dir(&dir)
                .output()
                .expect("跑不动 C 产物");
            assert!(
                run.status.success(),
                "{name}: C 产物跑不通：\n{}",
                stderr_of(&run)
            );
            assert_eq!(
                stdout_of(&run),
                expected,
                "{name}: C 后端接受了聚合里的 Bytes，却输出了与解释器不同的结果"
            );
            continue;
        }

        let stderr = stderr_of(&build);
        assert!(
            stderr.contains("Bytes") || stderr.contains("hi_bytes"),
            "{name}: C 后端拒绝了该形状，但错误信息没提 Bytes：\n{stderr}"
        );
        assert!(
            !out.exists(),
            "{name}: 拒绝之后还留下了产物 {}",
            out.display()
        );
    }
}

// ===========================================================================
// 七、WASM：第一期没有 Bytes 运行时，必须走稳定码明确拒绝
// ===========================================================================

/// `wasm_runtime.c` 没有 `hi_bytes` 入口，所以 `--target=wasm` 上的 Bytes 只能是
/// `E-BYTES-TARGET`——而不是让 clang 喷一串 undeclared identifier。
///
/// 闸门在调用 clang **之前**，因此这条用例不需要 wasm32 工具链。
#[test]
fn wasm_rejects_bytes() {
    let scratch = common::ScratchDir::new("bytes-wasm");
    let dir = scratch.path().join("work");
    let src = write_source(&dir, "wasm-bytes", BYTES_CORE);
    let out = dir.join("prog.wasm");
    let build = Command::new(henosis())
        .arg("build")
        .arg(&src)
        .arg("--target=wasm")
        .arg(format!("--out={}", out.display()))
        .current_dir(&dir)
        .output()
        .expect("无法启动 henosis");
    assert!(
        !build.status.success(),
        "--target=wasm 第一期还没有 Bytes，不该构建成功：\n{}",
        stdout_of(&build)
    );
    let stderr = stderr_of(&build);
    assert!(
        stderr.contains("E-BYTES-TARGET"),
        "WASM 拒绝 Bytes 时必须给稳定码 E-BYTES-TARGET：\n{stderr}"
    );
    assert!(
        stderr.contains("wasm"),
        "错误信息没有指向目标平台 wasm：\n{stderr}"
    );
    assert!(!out.exists(), "拒绝之后还留下了产物 {}", out.display());
    assert!(
        !out.with_extension("mjs").exists(),
        "拒绝之后还留下了 Node 加载器（半坏产物）"
    );
}
