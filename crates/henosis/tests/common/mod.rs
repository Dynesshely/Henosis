//! 集成测试共用的临时目录辅助：**每个用例一个独占目录**。
//!
//! ## 为什么（2026-11-29 假红事故）
//!
//! 多个测试文件原来各自写死一个固定的临时目录名（`henosis-native-parity`、
//! `henosis-map-generic`、`henosis-record-params` …）。单独跑一条绿的，两条
//! `cargo test` 同时跑就红：
//!
//! ```text
//! ld: cannot open output file ...\\henosis-native-parity\\xxx.exe: Permission denied
//! 写入 C 源码失败 ...: os error 1224
//! ```
//!
//! 两个进程各自在同一个目录里写 `xxx.c` / `xxx.exe`，链接器打不开对方正持有的
//! 产物。**代码没问题，红的是测试基建**——而假红比真红更危险：它训练人「红了就
//! 重跑」，真红于是被淹没。
//!
//! 这些目录里**没有被复用的中间产物**：每个用例都是「写源码 → 编译 → 运行 → 断言」
//! 一条龙自给自足。共享纯属复制粘贴的副作用，所以修法是「各用各的」，不是加锁。
//!
//! ## 判据：进程 ID + 进程内原子计数器
//!
//! - **进程 ID** 区分两个并发的 `cargo test` / `cargo test --test <某一条>` 进程；
//! - **原子计数器** 区分同一进程里的多个测试线程——测试线程共享 pid，只有 pid
//!   仍然会撞（`ir_to_llvm_coverage.rs` 的 pid-only 写法就是这个隐患）；
//! - 时间戳不行：同一毫秒内两次调用会得到同一个名字。
//!
//! 目录随守卫析构删除（**panic 也删**），不留垃圾在 `%TEMP%`。

#![allow(dead_code)]

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// 进程内自增，区分同一进程里的多个测试线程。
static NEXT: AtomicU32 = AtomicU32::new(0);

/// 本次调用独占的临时目录；**析构时删除整棵子树**。
///
/// 用法与 `PathBuf` 一致（`dir.join("a.c")`、`&dir` 可以直接当 `&Path` 传）。
pub struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    /// 建一个形如 `%TEMP%\\henosis-<tag>-<pid>-<n>` 的空目录。
    ///
    /// `tag` 只用于人读（出事时一眼看出是哪个测试），不参与唯一性。
    pub fn new(tag: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("henosis-{tag}-{}-{n}", std::process::id()));
        // 同 pid 复用（重启后 pid 相同）时目录可能残留旧产物，先清一次。
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path)
            .unwrap_or_else(|error| panic!("建不了临时目录 {}: {error}", path.display()));
        Self { path }
    }

    /// 目录路径。
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Deref for ScratchDir {
    type Target = PathBuf;

    fn deref(&self) -> &PathBuf {
        &self.path
    }
}

impl AsRef<Path> for ScratchDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        // Windows 上偶有「刚退出的 exe 还被 Defender 扫着」导致的短暂占用：
        // 删不掉就多试两次，仍失败则放弃——残留目录不会影响下一次（名字带 pid+计数器）。
        for attempt in 0..3 {
            match std::fs::remove_dir_all(&self.path) {
                Ok(()) => return,
                Err(_) if attempt < 2 => std::thread::sleep(std::time::Duration::from_millis(20)),
                Err(_) => return,
            }
        }
    }
}
