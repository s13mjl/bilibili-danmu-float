//! 弹幕 WebSocket 客户端。
//!
//! 获取弹幕服务器 → 连接 → 认证 → 心跳 → 接收弹幕，失败最多重连 3 次。

use crate::api;
use crate::protocol::{self, make_packet, parse_danmu_message, parse_packet};
use crate::room::parse_uid_from_cookie;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tungstenite::client::{connect_with_config, IntoClientRequest};
use tungstenite::http::header::{HeaderValue, ORIGIN, USER_AGENT};
use tungstenite::Message;

/// 最大重连次数。
pub const MAX_RECONNECT: u32 = 3;

/// 客户端产生的事件。
#[derive(Debug, Clone)]
pub enum DanmuEvent {
    /// 连接状态变化。
    Status(String),
    /// 收到一条弹幕。
    Danmu {
        username: String,
        text: String,
        color: String,
    },
}

/// 弹幕接收客户端。
pub struct DanmuClient {
    room_id: String,
    cookie: String,
    uid: u64,
    running: Arc<AtomicBool>,
    events: Sender<DanmuEvent>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl DanmuClient {
    /// 创建客户端（尚未开始连接）。事件通过传入的通道发回调用方。
    pub fn new(room_id: &str, cookie: &str, events: Sender<DanmuEvent>) -> Self {
        DanmuClient {
            room_id: room_id.to_string(),
            cookie: cookie.to_string(),
            uid: parse_uid_from_cookie(cookie),
            running: Arc::new(AtomicBool::new(true)),
            events,
            worker: None,
        }
    }

    /// 当前解析出的 uid。
    pub fn uid(&self) -> u64 {
        self.uid
    }

    /// 启动接收线程。
    pub fn start(&mut self) {
        let room_id = self.room_id.clone();
        let cookie = self.cookie.clone();
        let uid = self.uid;
        let running = self.running.clone();
        let events = self.events.clone();

        self.worker = Some(std::thread::spawn(move || {
            run_loop(room_id, cookie, uid, running, events);
        }));
    }

    /// 停止接收线程。
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DanmuClient {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

fn emit(events: &Sender<DanmuEvent>, event: DanmuEvent) {
    let _ = events.send(event);
}

fn run_loop(
    room_id: String,
    cookie: String,
    uid: u64,
    running: Arc<AtomicBool>,
    events: Sender<DanmuEvent>,
) {
    let mut reconnect_count: u32 = 0;

    while running.load(Ordering::SeqCst) && reconnect_count < MAX_RECONNECT {
        emit(&events, DanmuEvent::Status("获取服务器信息...".to_string()));

        let info = match api::get_danmu_info(&room_id, &cookie) {
            Some(v) => v,
            None => {
                reconnect_count += 1;
                if reconnect_count < MAX_RECONNECT {
                    emit(
                        &events,
                        DanmuEvent::Status(format!(
                            "获取失败，5秒后重试 ({}/{})",
                            reconnect_count, MAX_RECONNECT
                        )),
                    );
                    sleep_interruptible(&running, Duration::from_secs(5));
                }
                continue;
            }
        };

        let host_list: Vec<Value> = info
            .get("host_list")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let token = info
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        if host_list.is_empty() {
            reconnect_count += 1;
            if reconnect_count < MAX_RECONNECT {
                emit(
                    &events,
                    DanmuEvent::Status(format!(
                        "无可用服务器，5秒后重试 ({}/{})",
                        reconnect_count, MAX_RECONNECT
                    )),
                );
                sleep_interruptible(&running, Duration::from_secs(5));
            }
            continue;
        }

        let mut connected = false;

        for host_info in &host_list {
            if !running.load(Ordering::SeqCst) {
                return;
            }

            let host = host_info
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let wss_port = host_info
                .get("wss_port")
                .and_then(Value::as_i64)
                .unwrap_or(443);
            let ws_url = format!("wss://{}:{}/sub", host, wss_port);

            emit(
                &events,
                DanmuEvent::Status(format!("连接 {}...", host)),
            );

            match connect_and_receive(&ws_url, &room_id, uid, &token, &cookie, &running, &events) {
                Ok(()) => {
                    // 认证成功后连接断开：外层循环会重新连接
                    connected = true;
                    break;
                }
                Err(_) => continue,
            }
        }

        if !connected {
            reconnect_count += 1;
            if reconnect_count < MAX_RECONNECT {
                emit(
                    &events,
                    DanmuEvent::Status(format!(
                        "所有服务器连接失败，10秒后重试 ({}/{})",
                        reconnect_count, MAX_RECONNECT
                    )),
                );
                sleep_interruptible(&running, Duration::from_secs(10));
            }
        }
    }

    // 重连次数耗尽
    if reconnect_count >= MAX_RECONNECT {
        if cookie.is_empty() || !cookie.contains("SESSDATA") {
            emit(
                &events,
                DanmuEvent::Status("Cookie中缺SESSDATA，请用扫码登录".to_string()),
            );
        } else if uid == 0 {
            emit(
                &events,
                DanmuEvent::Status("Cookie中缺DedeUserID，请重新扫码登录".to_string()),
            );
        } else {
            emit(
                &events,
                DanmuEvent::Status("连接失败：请检查房间号或网络".to_string()),
            );
        }
    }
}

/// 连接、认证、接收弹幕，直到连接断开。
fn connect_and_receive(
    ws_url: &str,
    room_id: &str,
    uid: u64,
    token: &str,
    cookie: &str,
    running: &Arc<AtomicBool>,
    events: &Sender<DanmuEvent>,
) -> Result<(), String> {
    let mut request = ws_url
        .into_client_request()
        .map_err(|e| format!("请求构造失败: {}", e))?;
    {
        let headers = request.headers_mut();
        headers.insert(USER_AGENT, HeaderValue::from_static(api::UA_CHROME));
        headers.insert(ORIGIN, HeaderValue::from_static("https://live.bilibili.com"));
        if !cookie.is_empty() {
            if let Ok(value) = HeaderValue::from_str(cookie) {
                headers.insert("Cookie", value);
            }
        }
    }

    let (socket, _response) = connect_with_config(request, None, 3)
        .map_err(|e| format!("连接失败: {}", e))?;

    // 设置读超时，以便定期发送心跳并检查停止标志
    set_read_timeout(&socket, Duration::from_secs(1));

    let socket = Arc::new(Mutex::new(socket));

    // 认证包
    let auth = json!({
        "uid": uid,
        "roomid": room_id.parse::<i64>().unwrap_or(0),
        "protover": 3,
        "platform": "web",
        "type": 2,
        "key": token
    });
    let auth_packet = make_packet(&auth, protocol::OP_AUTH);

    {
        let mut guard = socket.lock().unwrap();
        guard
            .send(Message::Binary(auth_packet.into()))
            .map_err(|e| format!("发送认证包失败: {}", e))?;
    }

    // 等待认证响应
    let mut authenticated = false;
    {
        let mut guard = socket.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let message = match guard.read() {
                Ok(m) => m,
                Err(tungstenite::Error::Io(ref e))
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(e) => return Err(format!("认证错误: {}", e)),
            };

            let data = match message {
                Message::Binary(data) => data.to_vec(),
                Message::Text(text) => text.as_bytes().to_vec(),
                Message::Close(_) => return Err("连接被关闭".to_string()),
                _ => continue,
            };

            for (op, body) in parse_packet(&data) {
                if op == protocol::OP_AUTH_RESPONSE {
                    let resp: Value = serde_json::from_slice(&body)
                        .map_err(|e| format!("认证响应解析失败: {}", e))?;
                    if resp.get("code").and_then(Value::as_i64) == Some(0) {
                        authenticated = true;
                        break;
                    }
                    return Err(format!("认证失败: {}", resp));
                }
            }

            if authenticated {
                break;
            }
        }
    }

    if !authenticated {
        return Err("认证超时".to_string());
    }

    emit(events, DanmuEvent::Status("已连接".to_string()));

    // 心跳：立即发一次，之后每 30 秒一次
    let mut next_heartbeat = Instant::now();
    let heartbeat_packet = make_packet(&json!({}), protocol::OP_HEARTBEAT);

    loop {
        if !running.load(Ordering::SeqCst) {
            break;
        }

        let mut guard = socket.lock().unwrap();
        let read_result = guard.read();
        drop(guard);

        match read_result {
            Ok(Message::Binary(data)) => {
                for (op, body) in parse_packet(&data) {
                    if op == protocol::OP_SERVER_MESSAGE {
                        if let Some(danmu) = parse_danmu_message(&body) {
                            emit(
                                events,
                                DanmuEvent::Danmu {
                                    username: danmu.username,
                                    text: danmu.text,
                                    color: danmu.color,
                                },
                            );
                        }
                    }
                }
            }
            Ok(Message::Text(text)) => {
                for (op, body) in parse_packet(text.as_bytes()) {
                    if op == protocol::OP_SERVER_MESSAGE {
                        if let Some(danmu) = parse_danmu_message(&body) {
                            emit(
                                events,
                                DanmuEvent::Danmu {
                                    username: danmu.username,
                                    text: danmu.text,
                                    color: danmu.color,
                                },
                            );
                        }
                    }
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                // 超时：检查心跳
            }
            Err(_) => break,
        }

        if Instant::now() >= next_heartbeat {
            let mut guard = socket.lock().unwrap();
            if guard.send(Message::Binary(heartbeat_packet.clone().into())).is_err() {
                break;
            }
            drop(guard);
            next_heartbeat = Instant::now() + Duration::from_secs(30);
        }
    }

    if running.load(Ordering::SeqCst) {
        emit(events, DanmuEvent::Status("连接已断开".to_string()));
    }

    Ok(())
}

/// 设置底层 socket 的读超时。
fn set_read_timeout(socket: &TungsteniteSocket, timeout: Duration) {
    use std::net::TcpStream;
    use tungstenite::stream::MaybeTlsStream;

    fn apply(stream: &TcpStream, timeout: Duration) {
        let _ = stream.set_read_timeout(Some(timeout));
    }

    match socket.get_ref() {
        MaybeTlsStream::Plain(stream) => apply(stream, timeout),
        MaybeTlsStream::NativeTls(stream) => apply(stream.get_ref(), timeout),
        _ => {}
    }
}

/// tungstenite 的阻塞式客户端 socket 类型。
type TungsteniteSocket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

/// 可被停止标志打断的 sleep。
fn sleep_interruptible(running: &Arc<AtomicBool>, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if !running.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
