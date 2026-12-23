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

/// 失败重试的原因（结构化事件，判定不再依赖文案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryKind {
    /// 获取弹幕服务器信息失败。
    FetchInfo,
    /// 服务器列表为空。
    NoServer,
    /// 所有服务器都连不上。
    AllServersFailed,
}

/// 客户端产生的事件。
#[derive(Debug, Clone)]
pub enum DanmuEvent {
    /// 过程提示（连接某台服务器等）。
    Status(String),
    /// 一次尝试失败，等待后重试（网络类问题，不代表登录失效）。
    Retrying {
        kind: RetryKind,
        attempt: u32,
        max: u32,
        wait_secs: u64,
    },
    /// 已连接并完成认证。
    Connected,
    /// 连接断开。
    Disconnected,
    /// 明确的鉴权失败（服务端返回非 0 认证码，或本地 cookie 缺少必要字段）。
    AuthFailed { reason: String },
    /// 重试次数用尽，放弃连接。
    GaveUp { reason: String },
    /// 收到一条弹幕。
    Danmu {
        username: String,
        text: String,
        color: String,
    },
}

/// 单次连接失败的原因。
enum ConnectError {
    /// 服务端明确拒绝认证（认证响应 code != 0）。
    Auth(String),
    /// 网络 / 协议类错误。
    Network,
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
    let mut auth_failure: Option<String> = None;

    'outer: while running.load(Ordering::SeqCst) && reconnect_count < MAX_RECONNECT {
        emit(&events, DanmuEvent::Status("获取服务器信息...".to_string()));

        let info = match api::get_danmu_info(&room_id, &cookie) {
            Some(v) => v,
            None => {
                reconnect_count += 1;
                if reconnect_count < MAX_RECONNECT {
                    emit(
                        &events,
                        DanmuEvent::Retrying {
                            kind: RetryKind::FetchInfo,
                            attempt: reconnect_count,
                            max: MAX_RECONNECT,
                            wait_secs: 5,
                        },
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
                    DanmuEvent::Retrying {
                        kind: RetryKind::NoServer,
                        attempt: reconnect_count,
                        max: MAX_RECONNECT,
                        wait_secs: 5,
                    },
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
                Err(ConnectError::Auth(reason)) => {
                    // 认证被明确拒绝：换服务器也没用，直接上报鉴权失败
                    auth_failure = Some(reason);
                    break 'outer;
                }
                Err(ConnectError::Network) => continue,
            }
        }

        if !connected {
            reconnect_count += 1;
            if reconnect_count < MAX_RECONNECT {
                emit(
                    &events,
                    DanmuEvent::Retrying {
                        kind: RetryKind::AllServersFailed,
                        attempt: reconnect_count,
                        max: MAX_RECONNECT,
                        wait_secs: 10,
                    },
                );
                sleep_interruptible(&running, Duration::from_secs(10));
            }
        }
    }

    if !running.load(Ordering::SeqCst) {
        return;
    }

    if let Some(reason) = auth_failure {
        emit(&events, DanmuEvent::AuthFailed { reason });
        return;
    }

    // 重连次数耗尽
    if reconnect_count >= MAX_RECONNECT {
        if cookie.is_empty() || !cookie.contains("SESSDATA") {
            emit(
                &events,
                DanmuEvent::AuthFailed {
                    reason: "Cookie 中缺少 SESSDATA，请用扫码登录".to_string(),
                },
            );
        } else if uid == 0 {
            emit(
                &events,
                DanmuEvent::AuthFailed {
                    reason: "Cookie 中缺少 DedeUserID，请重新扫码登录".to_string(),
                },
            );
        } else {
            emit(
                &events,
                DanmuEvent::GaveUp {
                    reason: "连接失败：请检查房间号或网络".to_string(),
                },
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
) -> Result<(), ConnectError> {
    let mut request = ws_url
        .into_client_request()
        .map_err(|_| ConnectError::Network)?;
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
        .map_err(|_| ConnectError::Network)?;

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
            .map_err(|_| ConnectError::Network)?;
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
                Err(_) => return Err(ConnectError::Network),
            };

            let data = match message {
                Message::Binary(data) => data.to_vec(),
                Message::Text(text) => text.as_bytes().to_vec(),
                Message::Close(_) => return Err(ConnectError::Network),
                _ => continue,
            };

            for (op, body) in parse_packet(&data) {
                if op == protocol::OP_AUTH_RESPONSE {
                    let resp: Value = serde_json::from_slice(&body)
                        .map_err(|_| ConnectError::Network)?;
                    if resp.get("code").and_then(Value::as_i64) == Some(0) {
                        authenticated = true;
                        break;
                    }
                    // 认证响应非 0：明确的鉴权失败（例如 -101 未登录 / 登录失效）
                    return Err(ConnectError::Auth(format!("认证失败: {}", resp)));
                }
            }

            if authenticated {
                break;
            }
        }
    }

    if !authenticated {
        return Err(ConnectError::Network);
    }

    emit(events, DanmuEvent::Connected);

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
        emit(events, DanmuEvent::Disconnected);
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
