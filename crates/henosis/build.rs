//! 构建 `henosis` 时顺带把 `henosis-rt` 编成静态库并内嵌进可执行文件。
//!
//! 背景：编译器后端要把 Rust 标准库的函数（目前是 `Time`）链接进原生产物，
//! 因此需要一个按 **C 编译器 ABI** 编译的 staticlib。
//!
//! 要点：
//! - 子构建使用独立的 `--target-dir`（`target/rt-build`），否则会与父级 cargo
//!   抢占同一个目录锁而死锁；
//! - `henosis-rt` 反向依赖 `henosis`，所以子构建里必须靠 `HENOSIS_RT_CHILD`
//!   短路掉本脚本，避免无限递归；
//! - 子构建失败（常见原因：没装 gnu target）**不能**弄崩父构建：
//!   打印 `cargo:warning`，并置 `no_rt_lib`，让 `henosis` 照常编出来，
//!   只是依赖该库的模块在 `henosis build` 时给出明确报错。

use std::collections::hash_map::DefaultHasher;
use std::env;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(no_rt_lib)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/time.rs");
    println!("cargo:rerun-if-changed=src/value.rs");
    println!("cargo:rerun-if-changed=src/json.rs");
    println!("cargo:rerun-if-changed=src/regexrt.rs");
    println!("cargo:rerun-if-changed=../henosis-rt/Cargo.toml");
    println!("cargo:rerun-if-changed=../henosis-rt/src/lib.rs");
    println!("cargo:rerun-if-env-changed=HENOSIS_RT_CHILD");

    if env::var_os("HENOSIS_RT_CHILD").is_some() {
        // 正在为 henosis-rt 编译本 crate：不再递归构建 rt 库。
        println!("cargo:rustc-env=HENOSIS_RT_STAMP=child");
        println!("cargo:rustc-env=HENOSIS_RT_TRIPLE=");
        println!("cargo:rustc-cfg=no_rt_lib");
        return;
    }

    match build_rt() {
        Ok(built) => {
            println!("cargo:rustc-env=HENOSIS_RT_LIB={}", built.archive.display());
            println!("cargo:rustc-env=HENOSIS_RT_STAMP={}", built.stamp);
            println!("cargo:rustc-env=HENOSIS_RT_TRIPLE={}", built.triple);
        }
        Err(message) => {
            println!(
                "cargo:warning=henosis-rt 未能构建（{message}）；原生后端的时间模块不可用，`henosis build` 会明确报错并建议改用 `henosis run`"
            );
            println!("cargo:rustc-env=HENOSIS_RT_STAMP=unavailable");
            println!("cargo:rustc-env=HENOSIS_RT_TRIPLE=");
            println!("cargo:rustc-cfg=no_rt_lib");
        }
    }
}

struct Built {
    archive: PathBuf,
    stamp: String,
    triple: String,
}

fn build_rt() -> Result<Built, String> {
    let manifest = PathBuf::from(
        env::var("CARGO_MANIFEST_DIR").map_err(|e| format!("读不到 CARGO_MANIFEST_DIR: {e}"))?,
    );
    let crates_dir = manifest.parent().ok_or("无法定位 crates 目录")?;
    let rt_dir = crates_dir.join("henosis-rt");
    if !rt_dir.join("Cargo.toml").exists() {
        return Err(format!("找不到 {}", rt_dir.join("Cargo.toml").display()));
    }
    let workspace = crates_dir.parent().ok_or("无法定位工作区根目录")?;
    let target_root = match env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => workspace.join("target"),
    };
    // 独立的 target 目录：与父级 cargo 的目录锁隔离，避免自死锁。
    let rt_target = target_root.join("rt-build");
    let triple = rust_target_triple();
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());

    let output = Command::new(&cargo)
        .current_dir(workspace)
        .args(["build", "-p", "henosis-rt", "--release", "--locked"])
        .arg("--target")
        .arg(&triple)
        .arg("--target-dir")
        .arg(&rt_target)
        .env("HENOSIS_RT_CHILD", "1")
        .env("CARGO_PROFILE_RELEASE_OPT_LEVEL", "z")
        .env("CARGO_PROFILE_RELEASE_LTO", "true")
        .env("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "1")
        .env("CARGO_PROFILE_RELEASE_PANIC", "abort")
        .env("CARGO_PROFILE_RELEASE_STRIP", "symbols")
        .output()
        .map_err(|e| format!("无法调用 {cargo}: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "cargo build -p henosis-rt --target {triple} 失败（退出码 {:?}）：{}",
            output.status.code(),
            tail(&stderr, 1200)
        ));
    }

    let archive = rt_target
        .join(&triple)
        .join("release")
        .join("libhenosis_rt.a");
    if !archive.exists() {
        return Err(format!("构建成功但找不到 {}", archive.display()));
    }
    let bytes = fs::read(&archive).map_err(|e| format!("读取 {} 失败: {e}", archive.display()))?;
    let out_dir = PathBuf::from(env::var("OUT_DIR").map_err(|e| format!("读不到 OUT_DIR: {e}"))?);
    let dest = out_dir.join("libhenosis_rt.a");
    fs::write(&dest, &bytes).map_err(|e| format!("写入 {} 失败: {e}", dest.display()))?;

    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    Ok(Built {
        archive: dest,
        stamp: format!("{:016x}-{}", hasher.finish(), bytes.len()),
        triple,
    })
}

/// 目标 triple：Windows 上固定用 gnu（本机的 clang 是 MSYS2 UCRT64），
/// 其它平台用宿主 triple。
fn rust_target_triple() -> String {
    if cfg!(windows) {
        // 保留宿主架构前缀，只把环境换成 gnu。
        let host = env::var("HOST").unwrap_or_else(|_| "x86_64-pc-windows-msvc".to_string());
        let arch = host.split('-').next().unwrap_or("x86_64");
        format!("{arch}-pc-windows-gnu")
    } else {
        env::var("HOST").unwrap_or_else(|_| "x86_64-unknown-linux-gnu".to_string())
    }
}

fn tail(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return text.to_string();
    }
    chars[chars.len() - limit..].iter().collect()
}

#[allow(dead_code)]
fn exists(path: &Path) -> bool {
    path.exists()
}
