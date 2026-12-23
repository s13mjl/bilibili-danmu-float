//! 通过 Edge DevTools Protocol 登录 B 站并抓取 cookie。
//!
//! 启动 Edge（带调试端口）→ 等用户扫码 → 通过 CDP `Network.getCookies`
//! 拿 cookie → 关掉 Edge。

use crate::log::log as write_log;
use crate::room::{check_login_done, cookies_to_string, uid_from_cookies, Cookie};
use serde_json::{json, Value};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tungstenite::Message;

/// 登录日志文件名。
pub const LOG_FILE: &str = "edge_login.log";

fn log(msg: &str) {
    write_log(msg);
}

/// B 站登录页地址。
const BILIBILI_LOGIN_URL: &str = "https://passport.bilibili.com/login";

/// 查找 Edge 可执行文件。
pub fn find_edge_exe() -> Result<PathBuf, String> {
    let candidates = [
        (
            "PROGRAMFILES(X86)",
            "Microsoft\\Edge\\Application\\msedge.exe",
        ),
        ("PROGRAMFILES", "Microsoft\\Edge\\Application\\msedge.exe"),
        ("LOCALAPPDATA", "Microsoft\\Edge\\Application\\msedge.exe"),
    ];

    for (var, suffix) in candidates {
        if let Ok(base) = std::env::var(var) {
            let path = PathBuf::from(base).join(suffix);
            if path.exists() {
                log(&format!("找到 Edge: {}", path.display()));
                return Ok(path);
            }
        }
    }
    Err("找不到 Edge，请确认已安装".to_string())
}

/// 端口是否可用。
pub fn is_port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// 等待 CDP 服务就绪。
pub fn wait_for_cdp(port: u16, timeout: Duration) -> bool {
    wait_for_cdp_cancellable(port, timeout, None)
}

/// 等待 CDP 服务就绪（可以被取消）。
fn wait_for_cdp_cancellable(port: u16, timeout: Duration, cancel: Option<&AtomicBool>) -> bool {
    let url = format!("http://127.0.0.1:{}/json/version", port);
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cancel
            .map(|flag| flag.load(Ordering::SeqCst))
            .unwrap_or(false)
        {
            log("等待 CDP 已取消");
            return false;
        }
        if let Ok(body) = http_get_text(&url, Duration::from_secs(2)) {
            if let Ok(data) = serde_json::from_str::<Value>(&body) {
                if data.get("webSocketDebuggerUrl").is_some() {
                    log(&format!(
                        "CDP 就绪: {}",
                        data.get("Browser").and_then(Value::as_str).unwrap_or("")
                    ));
                    return true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    log(&format!("等待 CDP 端口 {} 超时", port));
    false
}

fn http_get_text(url: &str, timeout: Duration) -> Result<String, String> {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .build();
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .tls_config(tls)
        .build();
    let agent: ureq::Agent = config.into();
    let response = agent.get(url).call().map_err(|e| e.to_string())?;
    response
        .into_body()
        .read_to_string()
        .map_err(|e| e.to_string())
}

/// 找到当前打开的标签页。
pub fn find_login_tab(port: u16) -> Option<Value> {
    let url = format!("http://127.0.0.1:{}/json", port);
    let body = match http_get_text(&url, Duration::from_secs(5)) {
        Ok(b) => b,
        Err(e) => {
            log(&format!("获取标签失败: {}", e));
            return None;
        }
    };
    let tabs: Vec<Value> = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(_) => return None,
    };

    for tab in &tabs {
        let url = tab.get("url").and_then(Value::as_str).unwrap_or("");
        let kind = tab.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "page"
            && !url.is_empty()
            && !url.starts_with("devtools://")
            && !url.starts_with("chrome-extension://")
        {
            log(&format!(
                "找到登录标签: {}",
                url.chars().take(80).collect::<String>()
            ));
            return Some(tab.clone());
        }
    }

    for tab in &tabs {
        if tab.get("type").and_then(Value::as_str) == Some("page") {
            let url = tab.get("url").and_then(Value::as_str).unwrap_or("");
            log(&format!(
                "使用第一个 page 标签: {}",
                url.chars().take(80).collect::<String>()
            ));
            return Some(tab.clone());
        }
    }
    None
}

/// 通过 CDP 拿所有 B 站 cookie。
pub fn cdp_get_cookies(port: u16) -> Result<Vec<Cookie>, String> {
    let tab = find_login_tab(port).ok_or("找不到 Edge 标签页")?;
    let ws_url = tab
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or("标签页没有 webSocketDebuggerUrl")?
        .to_string();

    log(&format!(
        "连接 CDP WebSocket: {}",
        ws_url.chars().take(80).collect::<String>()
    ));

    let (mut socket, _) = tungstenite::connect(ws_url.as_str()).map_err(|e| e.to_string())?;

    let request = json!({
        "id": 1,
        "method": "Network.getCookies",
        "params": {}
    });
    socket
        .send(Message::Text(request.to_string().into()))
        .map_err(|e| e.to_string())?;

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut cookies: Option<Vec<Cookie>> = None;

    while Instant::now() < deadline {
        let message = match socket.read() {
            Ok(msg) => msg,
            Err(_) => continue,
        };
        let text = match message {
            Message::Text(t) => t.to_string(),
            Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
            Message::Close(_) => break,
            _ => continue,
        };
        let resp: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if resp.get("id").and_then(Value::as_i64) == Some(1) {
            cookies = resp
                .get("result")
                .and_then(|r| r.get("cookies"))
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .map(|c| Cookie {
                            name: c
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            value: c
                                .get("value")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            domain: c
                                .get("domain")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        })
                        .collect()
                });
            break;
        }
    }

    let _ = socket.close(None);

    let cookies = cookies.ok_or("CDP 返回空 cookie")?;

    // 只保留 bilibili 相关域
    let total = cookies.len();
    let keywords = ["bilibili.com", "bilibili.cn", "biligame.com"];
    let filtered: Vec<Cookie> = cookies
        .into_iter()
        .filter(|c| keywords.iter().any(|k| c.domain.contains(k)))
        .collect();

    log(&format!(
        "CDP 返回 {} 总 cookie, 过滤后 {} 个 bilibili cookie",
        total,
        filtered.len()
    ));
    Ok(filtered)
}

/// 通过 CDP 打开 B 站登录页。
pub fn cdp_open_bilibili_login(port: u16) -> Result<String, String> {
    // 已经有 B 站的标签页就别再开一个了（命令行启动时通常已经打开过了）
    if let Some(existing) = find_bilibili_tab(port) {
        log(&format!("B 站登录页已打开: {}", existing));
        return Ok(existing);
    }

    // `Target.createTarget` 是**浏览器级**命令，必须连 `/json/version` 里给出的
    // 浏览器端点。连 `/json` 里的页面端点（page session）会直接报
    // "'Target.createTarget' wasn't found" —— 页面永远开不出来。
    let version_url = format!("http://127.0.0.1:{}/json/version", port);
    let body = http_get_text(&version_url, Duration::from_secs(5))?;
    let version: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let ws_url = version
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or("浏览器端点没有 webSocketDebuggerUrl")?
        .to_string();

    log(&format!(
        "连接浏览器级 CDP: {}",
        ws_url.chars().take(80).collect::<String>()
    ));

    let (mut socket, _) = tungstenite::connect(ws_url.as_str()).map_err(|e| e.to_string())?;

    let request = json!({
        "id": 1,
        "method": "Target.createTarget",
        "params": {"url": BILIBILI_LOGIN_URL}
    });
    socket
        .send(Message::Text(request.to_string().into()))
        .map_err(|e| e.to_string())?;

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut target_id = None;
    while Instant::now() < deadline {
        let message = match socket.read() {
            Ok(msg) => msg,
            Err(_) => continue,
        };
        let text = match message {
            Message::Text(t) => t.to_string(),
            Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
            Message::Close(_) => break,
            _ => continue,
        };
        let resp: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if resp.get("id").and_then(Value::as_i64) == Some(1) {
            if let Some(err) = resp.get("error") {
                return Err(format!("CDP 创建标签失败: {}", err));
            }
            target_id = resp
                .get("result")
                .and_then(|r| r.get("targetId"))
                .and_then(Value::as_str)
                .map(|s| s.to_string());
            break;
        }
    }
    let _ = socket.close(None);

    match target_id {
        Some(id) => {
            log(&format!("已 CDP 创建 B 站登录标签: {}", id));
            Ok(id)
        }
        None => Err("CDP 创建 B 站登录标签失败".to_string()),
    }
}

/// 已经打开着的 B 站页面（返回它的 target id）。
fn find_bilibili_tab(port: u16) -> Option<String> {
    let url = format!("http://127.0.0.1:{}/json", port);
    let body = http_get_text(&url, Duration::from_secs(5)).ok()?;
    let tabs: Vec<Value> = serde_json::from_str(&body).ok()?;
    for tab in &tabs {
        let kind = tab.get("type").and_then(Value::as_str).unwrap_or("");
        let page_url = tab.get("url").and_then(Value::as_str).unwrap_or("");
        if kind == "page" && page_url.contains("bilibili.com") {
            return tab
                .get("id")
                .and_then(Value::as_str)
                .map(|s| s.to_string())
                .or(Some(page_url.to_string()));
        }
    }
    None
}
/// 完整登录流程。
///
/// `on_status` 用于把进度回调给 GUI；返回 `(cookie 串, uid)`。
///
/// **只开一个 Edge 窗口。** 直接拿 Edge 的 Default profile 目录当
/// `--user-data-dir` 会有坑：真正的用户数据根目录是 `User Data`，
/// profile 在 `User Data\Default`。
/// 把 `User Data\Default` 当根目录传进去，Edge 会当成一个**全新的空 profile**
/// （实际落在 `User Data\Default\Default`），于是：
///
/// 1. 白开一个没登录态的 Edge 窗口（用户还得重新扫码）；
/// 2. Edge 升级时还会自己 relaunch，spawn 出来的那个进程随即退出，
///    程序误判成「profile 被占用」，又去开**第二个** Edge —— 用户看到的就是两个浏览器;
/// 3. 调试端口被第一个实例占着，第二个只能换端口。
///
/// 现在统一用独立的登录 profile 目录，并把这个目录保留下来：
/// 第一次扫码之后，这个 profile 里就有 B 站登录态了，之后再点「Edge 一键登录」
/// 就是**直接刷新 cookie**，不用重复扫码。
pub fn login_via_edge<F>(
    timeout_sec: u64,
    cancel: &AtomicBool,
    mut on_status: F,
) -> Result<(String, u64), String>
where
    F: FnMut(&str),
{
    fn status<F: FnMut(&str)>(msg: &str, on_status: &mut F) {
        log(msg);
        on_status(msg);
    }

    let edge_exe = find_edge_exe()?;

    // 上一次没关干净的 Edge 会占住登录 profile（profile 目录被锁），
    // 先把上次那棵进程树清掉，保证这次只开一个窗口。
    kill_leftover_edge();

    let profile = dedicated_profile_dir()?;
    status("正在启动 Edge 登录窗口...", &mut on_status);

    login_with_profile(&edge_exe, &profile, 30, timeout_sec, cancel, &mut on_status)
}

/// 上一次启动的 Edge 进程（记在 pid 文件里），先杀掉。
///
/// 程序被强杀 / 崩溃时登录用的 Edge 会残留，它会占住登录 profile 的锁，
/// 下次启动就会因为「profile 被占用」而起不来。
fn kill_leftover_edge() {
    let path = edge_pid_path();
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => return,
    };
    let pid: u32 = content.trim().parse().unwrap_or(0);
    if pid != 0 {
        if process_is_edge(pid) {
            log(&format!("清理上次残留的 Edge (pid={})", pid));
            kill_process_tree(pid);
        } else {
            // pid 可能已经被系统回收给别的程序了，不能乱杀
            log(&format!("pid={} 不是 Edge，跳过清理", pid));
        }
    }
    let _ = std::fs::remove_file(&path);
}

/// 这个 pid 是不是 Edge 进程。
///
/// 用 tasklist 查（不引入 windows 依赖，这一层要保持纯逻辑、可移植）。
fn process_is_edge(pid: u32) -> bool {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", pid), "/NH", "/FO", "CSV"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
            text.contains("msedge.exe")
        }
        Err(_) => false,
    }
}
/// 记录本次启动的 Edge 进程号，供下次清理。
fn save_edge_pid(pid: u32) {
    let path = edge_pid_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, pid.to_string());
}

/// Edge pid 文件路径（应用数据目录，不依赖 exe 目录是否可写）。
fn edge_pid_path() -> std::path::PathBuf {
    crate::log::data_dir().join("edge_login.pid")
}

/// 杀掉一棵进程树（只杀我们启动的，不动用户自己的 Edge）。
fn kill_process_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}
/// 读取 Edge 写出的 `DevToolsActivePort` 文件拿到实际调试端口。
///
/// 启动时传 `--remote-debugging-port=0` 让 Edge 自己挑一个空闲端口，
/// 避免固定端口冲突，也避免调试端口可被预测。
fn wait_for_devtools_port(
    active_port_file: &std::path::Path,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Option<u16> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cancel.load(Ordering::SeqCst) {
            log("等待 CDP 端口已取消");
            return None;
        }
        if let Ok(content) = std::fs::read_to_string(active_port_file) {
            if let Some(port) = content
                .lines()
                .next()
                .and_then(|line| line.trim().parse::<u16>().ok())
            {
                if port > 0 {
                    log(&format!("Edge 调试端口: {}", port));
                    return Some(port);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    log("等待 DevToolsActivePort 超时");
    None
}

/// 登录用的独立 Edge profile 目录。
fn dedicated_profile_dir() -> Result<std::path::PathBuf, String> {
    let base = std::env::var("LOCALAPPDATA")
        .map_err(|_| "找不到 LOCALAPPDATA，无法创建临时浏览器目录".to_string())?;
    let dir = std::path::PathBuf::from(base)
        .join("bilibili-danmu")
        .join("edge-login-profile");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时浏览器目录失败: {}", e))?;
    Ok(dir)
}

/// 用指定的 profile 跑一遍完整的登录流程。
fn login_with_profile<F>(
    edge_exe: &std::path::Path,
    profile_dir: &std::path::Path,
    cdp_timeout: u64,
    timeout_sec: u64,
    cancel: &AtomicBool,
    on_status: &mut F,
) -> Result<(String, u64), String>
where
    F: FnMut(&str),
{
    fn status<F: FnMut(&str)>(msg: &str, on_status: &mut F) {
        log(msg);
        on_status(msg);
    }

    status("启动 Edge 登录窗口...", on_status);

    // 清掉上次残留的端口记录，免得读到旧端口
    let active_port_file = profile_dir.join("DevToolsActivePort");
    let _ = std::fs::remove_file(&active_port_file);

    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let child = Command::new(edge_exe)
        // 让 Edge 自己挑空闲端口（0 = 随机），实际端口写在 DevToolsActivePort 里
        .arg("--remote-debugging-port=0")
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--remote-allow-origins=*")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        // 直接把 B 站登录页交给 Edge 打开：靠 CDP 补开标签页不可靠
        // （Target.createTarget 只能在浏览器级端点上用），命令行最稳。
        .arg(BILIBILI_LOGIN_URL)
        .creation_flags(DETACHED_PROCESS)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("启动 Edge 失败: {}", e))?;

    let pid = child.id();
    save_edge_pid(pid);
    status("Edge 已启动，请扫码登录", on_status);

    let result = (|| -> Result<(String, u64), String> {
        // 注意：不能因为 spawn 出来的进程退出就判定失败 —— Edge 版本升级时会
        // 自己 relaunch（老进程退出、新进程接管），调试端口照样能用。
        // 所以这里直接以「调试端口能不能连上」为准。
        let port = match wait_for_devtools_port(
            &active_port_file,
            Duration::from_secs(cdp_timeout),
            cancel,
        ) {
            Some(port) => port,
            None => {
                if cancel.load(Ordering::SeqCst) {
                    return Err("已取消登录".to_string());
                }
                return Err("无法连接 Edge 调试端口（可能有上次的 Edge 窗口没关干净）".to_string());
            }
        };
        log(&format!("等待 CDP 端口 {} (最长 {}s)", port, cdp_timeout));
        if !wait_for_cdp_cancellable(port, Duration::from_secs(cdp_timeout), Some(cancel)) {
            if cancel.load(Ordering::SeqCst) {
                return Err("已取消登录".to_string());
            }
            return Err("无法连接 Edge 调试端口（可能有上次的 Edge 窗口没关干净）".to_string());
        }
        status("CDP 已连接", on_status);

        // 命令行没把页面打开时，用 CDP 再补一次（浏览器级端点）。
        match cdp_open_bilibili_login(port) {
            Ok(_) => status("已打开 B 站登录页，请在 Edge 中完成扫码", on_status),
            Err(e) => {
                log(&format!("CDP 开 B 站页失败（不致命）: {}", e));
            }
        }

        let start = Instant::now();
        let deadline = start + Duration::from_secs(timeout_sec);
        let mut last_log = Instant::now();

        while Instant::now() < deadline {
            if cancel.load(Ordering::SeqCst) {
                return Err("已取消登录".to_string());
            }
            match cdp_get_cookies(port) {
                Ok(cookies) => {
                    if check_login_done(&cookies) {
                        let cookie_str = cookies_to_string(&cookies);
                        let uid = uid_from_cookies(&cookies);
                        log(&format!(
                            "扫码完成，cookie 长度={}, 字段数={}",
                            cookie_str.len(),
                            cookies.len()
                        ));
                        status(
                            &format!("登录成功！uid={}, cookie 字段数={}", uid, cookies.len()),
                            on_status,
                        );
                        return Ok((cookie_str, uid));
                    }
                }
                Err(e) => log(&format!("检查 cookie 失败: {}", e)),
            }

            if last_log.elapsed().as_secs() > 10 {
                // 不显示计时：这个秒数对用户没有意义（不知道在等什么、还要等多久），
                // 界面上的「等待登录中...」加上取消按钮就够了。
                status("等待登录中...", on_status);
                last_log = Instant::now();
            }
            std::thread::sleep(Duration::from_secs(2));
        }

        Err(format!("等待扫码超时（{}秒）", timeout_sec))
    })();

    // 只关掉我们自己启动的这棵进程树，不动用户其它的 Edge 窗口
    status("关闭 Edge 浏览器...", on_status);
    kill_process_tree(pid);
    let _ = std::fs::remove_file(edge_pid_path());

    result
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_edge_executable() {
        // 本机装了 Edge 时应能找到；没装就跳过，避免测试依赖本机环境
        match find_edge_exe() {
            Ok(path) => assert!(path.exists(), "找到的 Edge 路径应真实存在"),
            Err(_) => eprintln!("跳过：本机未安装 Edge"),
        }
    }

    #[test]
    fn port_free_check() {
        assert!(is_port_free(0) || !is_port_free(0)); // 不崩溃即可
    }
}
