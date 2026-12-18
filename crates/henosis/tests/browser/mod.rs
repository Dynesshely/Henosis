//! 浏览器路径的测试辅助：一个只用 std 的静态文件服务 + headless Chrome 的 --dump-dom。
//!
//! 为什么要在测试里自己写一个 HTTP 服务：
//! 1. **file:// 下 fetch 会被 CORS 挡住**——浏览器路径必须经 HTTP，绕不过去；
//! 2. 端口冲突要靠「拿系统分配的空闲端口」根治：bind(127.0.0.1:0) 由内核挑一个当前没人在听的
//!    端口，**因此永远不会抢别人的端口**（本机 56895 曾被别的应用占着，手写死端口时 Chrome
//!    拿到的是那个应用的页面，看起来像「wasm 没跑起来」，其实是没连到自己的服务）；
//! 3. MIME 是 instantiateStreaming 的硬要求（application/wasm），服务在测试手里才能故意写错
//!    一次，验证「MIME 坏了测试真的会红」。
//!
//! 为什么用 --dump-dom 而不是 Playwright / Selenium：--headless=new 是无窗口浏览器，不碰用户
//! 桌面；驱动真实桌面窗口会抢焦点、注入键鼠（见工作区 AGENTS.md）。

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// headless Chrome 抓一次 DOM 的时间上限。
///
/// 页面只加载一个几百字节的 wasm，正常 1 秒内结束；给 60 秒是为了 CI 上冷启动；同进程的多个 Chrome 由 CHROME_LOCK 串行化。
/// 超时就 kill 掉浏览器进程并**报失败**，不让测试挂在 wait() 上。
pub const DUMP_TIMEOUT: Duration = Duration::from_secs(60);

/// 某次请求的记录：用来断言「页面确实取到了 .wasm，且服务给的是 application/wasm」。
#[derive(Clone, Debug)]
pub struct Hit {
    pub path: String,
    pub content_type: String,
}

/// 一次性的静态文件服务（绑 127.0.0.1 的内核分配端口，Drop 时关线程）。
pub struct StaticServer {
    port: u16,
    hits: Arc<Mutex<Vec<Hit>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl StaticServer {
    /// 用正确的 MIME（application/wasm）服务 root 目录。
    pub fn serve(root: &Path) -> StaticServer {
        StaticServer::serve_with(root, "application/wasm")
    }

    /// 指定 .wasm 响应用什么 Content-Type —— 故意给错的，用来钉住 MIME 这条坑。
    pub fn serve_with(root: &Path, wasm_content_type: &str) -> StaticServer {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap_or_else(|error| {
            panic!("无法绑定 127.0.0.1 的空闲端口（不是端口被占，是本地回环不可用？）：{error}")
        });
        let port = listener.local_addr().expect("取不到监听地址").port();
        listener.set_nonblocking(true).expect("无法切非阻塞");

        let hits = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let root = root.to_path_buf();
            let hits = Arc::clone(&hits);
            let stop = Arc::clone(&stop);
            let wasm_content_type = wasm_content_type.to_string();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            // Windows 上 accept 出来的 socket 会继承监听端的非阻塞标志。
                            let _ = stream.set_nonblocking(false);
                            handle(stream, &root, &hits, &wasm_content_type);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => return,
                    }
                }
            })
        };

        StaticServer {
            port,
            hits,
            stop,
            thread: Some(thread),
        }
    }

    /// 指向服务根目录下的 index.html（url("/") 即页面地址）。
    pub fn url(&self, path: &str) -> String {
        let path = path.trim_start_matches('/');
        format!("http://127.0.0.1:{}/{}", self.port, path)
    }

    pub fn hits(&self) -> Vec<Hit> {
        self.hits.lock().expect("请求记录被 poison").clone()
    }
}

impl Drop for StaticServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn handle(mut stream: TcpStream, root: &Path, hits: &Mutex<Vec<Hit>>, wasm_type: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    // 只读请求头：浏览器对一页 + 一个 wasm 发的是两个小报文，读到空行为止足够。
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if buf.windows(4).any(|window| window == b"\r\n\r\n") || buf.len() > 64 * 1024 {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => buf.extend_from_slice(&chunk[..read]),
            Err(_) => return,
        }
    }

    let head = String::from_utf8_lossy(&buf).to_string();
    let Some(request_line) = head.lines().next() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let (Some(_method), Some(target)) = (parts.next(), parts.next()) else {
        return;
    };
    let raw_path = target.split(['?', '#']).next().unwrap_or("/").to_string();
    let path = if raw_path.is_empty() || raw_path.ends_with('/') {
        format!("{raw_path}index.html")
    } else {
        raw_path
    };
    // 测试辅助也用不着路径穿越，顺手把口子堵上，免得被当成写法样板照抄。
    if path.contains("..") || path.contains('\\') {
        respond(&mut stream, 400, "text/plain; charset=utf-8", b"bad path");
        return;
    }
    let file = root.join(path.trim_start_matches('/'));
    match fs::read(&file) {
        Ok(body) => {
            let content_type = content_type(&file, wasm_type);
            hits.lock().expect("请求记录被 poison").push(Hit {
                path: path.clone(),
                content_type: content_type.to_string(),
            });
            respond(&mut stream, 200, content_type, &body);
        }
        Err(_) => respond(&mut stream, 404, "text/plain; charset=utf-8", b"not found"),
    }
}

/// 扩展名 → Content-Type。.wasm 用调用方指定的（默认 application/wasm）。
fn content_type<'a>(path: &Path, wasm_type: &'a str) -> &'a str {
    match path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("wasm") => wasm_type,
        Some("mjs") | Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn respond(stream: &mut TcpStream, code: u16, content_type: &str, body: &[u8]) {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Unknown",
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

/// 找浏览器：HENOSIS_CHROME / CHROME 环境变量优先，然后本机常见安装路径，最后试 PATH。
///
/// 找不到时返回 None，由用例打印 skip 理由（**不静默跳过**）。
pub fn find_chrome() -> Option<PathBuf> {
    for key in ["HENOSIS_CHROME", "CHROME"] {
        if let Ok(value) = std::env::var(key)
            && !value.trim().is_empty()
        {
            let path = PathBuf::from(value);
            if path.is_file() {
                return Some(path);
            }
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push_under = |base: &str, rest: &[&str]| {
        let mut path = PathBuf::from(base);
        for part in rest {
            path.push(part);
        }
        candidates.push(path);
    };
    for key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(key) {
            push_under(&base, &["Google", "Chrome", "Application", "chrome.exe"]);
            push_under(&base, &["Microsoft", "Edge", "Application", "msedge.exe"]);
        }
    }
    for path in candidates {
        if path.is_file() {
            return Some(path);
        }
    }

    // 非 Windows / 自定义安装：退到 PATH 里试。
    for name in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "chrome",
    ] {
        let ok = Command::new(name)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if ok {
            return Some(PathBuf::from(name));
        }
    }
    None
}

static CHROME_RUN: AtomicUsize = AtomicUsize::new(0);

/// 同一测试进程内的 Chrome 启动串行化。
///
/// `wasm_target` 的浏览器用例会并行各起一个 Chrome；共享 CI runner 上
/// 同时冷启动两个浏览器时会互相拖到 30 秒超时，且服务端连请求都收不到。
/// 这里只序列化「抓 DOM」这段，单个用例本身仍独立、可并行跑其他编译测试。
static CHROME_LOCK: Mutex<()> = Mutex::new(());

/// headless Chrome 抓 DOM：--headless=new --dump-dom URL → stdout 的序列化 DOM。
///
/// 三个细节都是踩出来的，删任何一个都会退化成「不在测用户实际走的路」：
/// - **独立的 --user-data-dir**：不加的话，若用户已经开着 Chrome，新进程会把请求转交给已在
///   运行的实例并立刻退出，stdout 空着——看起来像「页面没输出」；
/// - **--virtual-time-budget**：模块脚本是异步的，不加会抓到 wasm 还没跑完的 DOM；
/// - **带超时地等**：浏览器卡住时不能让测试永久挂死。
pub fn dump_dom(chrome: &Path, url: &str) -> Result<String, String> {
    let _chrome_guard = CHROME_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let run = CHROME_RUN.fetch_add(1, Ordering::Relaxed);
    let profile = std::env::temp_dir().join(format!("henosis-chrome-{}-{run}", std::process::id()));
    fs::create_dir_all(&profile).expect("无法创建 Chrome 的临时 profile 目录");

    let mut child = match Command::new(chrome)
        .arg("--headless=new")
        .arg("--disable-gpu")
        .arg("--no-sandbox")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-extensions")
        .arg("--disable-background-networking")
        .arg("--disable-sync")
        .arg("--disable-features=Translate,MediaRouter")
        .arg("--virtual-time-budget=5000")
        .arg("--dump-dom")
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_dir_all(&profile);
            return Err(format!("无法启动 {}: {error}", chrome.display()));
        }
    };

    let mut stdout_pipe = child.stdout.take().expect("stdout 管道不存在");
    let mut stderr_pipe = child.stderr.take().expect("stderr 管道不存在");
    let stdout_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut bytes);
        bytes
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut bytes);
        bytes
    });

    let deadline = Instant::now() + DUMP_TIMEOUT;
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(format!(
                        "headless Chrome 超过 {} 秒没有结束（url={url}）",
                        DUMP_TIMEOUT.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => break Err(format!("等待 Chrome 退出失败: {error}")),
        }
    };

    let stdout = stdout_reader.join().expect("读 stdout 的线程 panic");
    let stderr = stderr_reader.join().expect("读 stderr 的线程 panic");
    let _ = fs::remove_dir_all(&profile);

    let status = outcome?;
    let dom = String::from_utf8_lossy(&stdout).to_string();
    let err = String::from_utf8_lossy(&stderr).to_string();
    if !status.success() {
        return Err(format!(
            "headless Chrome 退出码 {:?}\nstderr:\n{}",
            status.code(),
            tail(&err, 2000)
        ));
    }
    if dom.trim().is_empty() {
        return Err(format!(
            "headless Chrome 没有输出 DOM（url={url}）\nstderr:\n{}",
            tail(&err, 2000)
        ));
    }
    Ok(dom)
}

fn tail(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        text.to_string()
    } else {
        text[text.len() - limit..].to_string()
    }
}

/// 取 body 上的 data-henosis-status 值。
pub fn body_status(dom: &str) -> Option<String> {
    let marker = "data-henosis-status=\"";
    let start = dom.find(marker)? + marker.len();
    let rest = &dom[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// 取 pre id=ID 的文本（含换行；反解基本的 HTML 实体）。
pub fn pre_text(dom: &str, id: &str) -> Option<String> {
    let marker = format!("<pre id=\"{id}\">");
    let start = dom.find(&marker)? + marker.len();
    let rest = &dom[start..];
    let end = rest.find("</pre>")?;
    // dump-dom 在 Windows 上按 CRLF 写出序列化结果，元素里的 "\n" 会变成 "\r\n"。
    // 解释器的 .out 是纯 LF，统一成 LF 再比，否则「逐字节一致」比的就不是同一件事。
    Some(unescape(&rest[..end]).replace("\r\n", "\n"))
}

/// dump-dom 会把文本里的 & < > " ' 写成实体；比较前反解回来。
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}
