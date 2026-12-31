//! 应用内控制服务与内置 MCP 服务器（HTTP 流 `/mcp`、SSE `/sse` 与本地控制协议共享同一端口）。
//!
//! 启用条件（满足其一即可）：
//! - 环境变量 `SUN_SHELL_CONTROL=1`
//! - 用户在左侧「MCP」选项卡启用 MCP 服务器（持久化于 `mcp.json`）

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use eframe::egui;
use serde_json::{json, Value};
use sun_core::control::{ControlRequest, ControlResponse};
use sun_core::mcp::{audit_output, audit_preview, redact_audit_value};
use sun_core::mcp_rpc::{handle_rpc, McpBackend};
use uuid::Uuid;

const MAX_DISCONNECTED_CONNS: usize = 200;
const MAX_AUDIT_LOGS: usize = 500;
const MAX_AUDIT_BYTES: usize = 4 * 1024 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;

/// 单条控制/MCP 连接记录（活跃中或本次启动后已断开）。
#[derive(Clone, Debug)]
pub struct ControlConnInfo {
    pub id: u64,
    pub peer_addr: String,
    pub client_label: String,
    pub client_version: Option<String>,
    pub client_pid: Option<u32>,
    pub connected_at: DateTime<Local>,
    pub disconnected_at: Option<DateTime<Local>>,
    pub request_count: u64,
    pub active: bool,
}

impl ControlConnInfo {
    pub fn display_name(&self) -> String {
        match &self.client_version {
            Some(ver) if !ver.is_empty() => format!("{} ({ver})", self.client_label),
            _ => self.client_label.clone(),
        }
    }

    pub fn duration_secs(&self) -> i64 {
        let end = self.disconnected_at.unwrap_or_else(Local::now);
        (end - self.connected_at).num_seconds().max(0)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "peer_addr": self.peer_addr,
            "client_label": self.client_label,
            "client_version": self.client_version,
            "pid": self.client_pid,
            "connected_at": self.connected_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            "disconnected_at": self.disconnected_at.map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()),
            "duration_secs": self.duration_secs(),
            "request_count": self.request_count,
            "active": self.active,
        })
    }
}

/// 单条 MCP / 控制命令审计日志（含脱敏后的入参与出参）。
#[derive(Clone, Debug)]
pub struct McpAuditEntry {
    pub seq: u64,
    pub conn_id: u64,
    pub client_label: String,
    pub tool: String,
    pub input: String,
    pub output: String,
    pub ok: bool,
    pub duration_ms: u64,
    pub timestamp: DateTime<Local>,
}

impl McpAuditEntry {
    fn text_bytes(&self) -> usize {
        self.tool.len() + self.client_label.len() + self.input.len() + self.output.len()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "seq": self.seq,
            "conn_id": self.conn_id,
            "client_label": self.client_label,
            "tool": self.tool,
            "ok": self.ok,
            "duration_ms": self.duration_ms,
            "timestamp": self.timestamp.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
            "input": self.input,
            "output": self.output,
        })
    }
}

#[derive(Default)]
struct TelemetryState {
    next_conn_id: u64,
    next_audit_seq: u64,
    active_conns: HashMap<u64, ControlConnInfo>,
    pairing: HashMap<u64, Option<String>>,
    active_streams: HashMap<u64, TcpStream>,
    disconnected_conns: VecDeque<ControlConnInfo>,
    audit_logs: VecDeque<McpAuditEntry>,
    audit_bytes: usize,
}

/// 跨控制服务启停保留的连接与审计状态（仅记录本次应用启动以来）。
#[derive(Default)]
pub struct ControlTelemetry {
    inner: Mutex<TelemetryState>,
}

fn pairing_digest(token: Option<&str>) -> Option<String> {
    use sha2::{Digest, Sha256};
    let key = token?.parse::<Uuid>().ok()?;
    if key.get_version_num() != 4 {
        return None;
    }
    Some(
        Sha256::digest(key.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

impl ControlTelemetry {
    fn bind_token(&self, id: u64, token: Option<&str>) -> bool {
        let hash = pairing_digest(token);
        let mut g = self.inner.lock().unwrap();
        if !g.active_conns.contains_key(&id) {
            return false;
        }
        g.pairing.entry(id).or_insert_with(|| hash.clone()) == &hash
    }
    pub fn pairing(&self, id: u64) -> Result<Option<String>, String> {
        let g = self.inner.lock().unwrap();
        if !g.active_conns.contains_key(&id) {
            return Err("客户端连接已关闭".into());
        }
        Ok(g.pairing.get(&id).cloned().flatten())
    }

    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub(crate) fn register_conn_with_label(
        &self,
        peer_addr: String,
        label: &str,
        stream: Option<TcpStream>,
    ) -> u64 {
        let mut g = self.inner.lock().unwrap();
        g.next_conn_id += 1;
        let id = g.next_conn_id;
        g.active_conns.insert(
            id,
            ControlConnInfo {
                id,
                peer_addr,
                client_label: label.to_string(),
                client_version: None,
                client_pid: None,
                connected_at: Local::now(),
                disconnected_at: None,
                request_count: 0,
                active: true,
            },
        );
        if let Some(s) = stream {
            g.active_streams.insert(id, s);
        }
        id
    }

    fn register_conn(&self, peer_addr: String, stream: TcpStream) -> u64 {
        self.register_conn_with_label(peer_addr, "控制客户端", Some(stream))
    }

    fn update_hello(
        &self,
        conn_id: u64,
        client: String,
        version: Option<String>,
        pid: Option<u32>,
    ) {
        let mut g = self.inner.lock().unwrap();
        if let Some(info) = g.active_conns.get_mut(&conn_id) {
            if !client.trim().is_empty() {
                info.client_label = client;
            }
            info.client_version = version.filter(|v| !v.trim().is_empty());
            info.client_pid = pid;
        }
    }

    fn mark_disconnected(&self, conn_id: u64) {
        let mut g = self.inner.lock().unwrap();
        g.active_streams.remove(&conn_id);
        g.pairing.remove(&conn_id);
        if let Some(mut info) = g.active_conns.remove(&conn_id) {
            info.active = false;
            info.disconnected_at = Some(Local::now());
            g.disconnected_conns.push_front(info);
            while g.disconnected_conns.len() > MAX_DISCONNECTED_CONNS {
                g.disconnected_conns.pop_back();
            }
        }
    }

    pub(crate) fn record_audit(
        &self,
        conn_id: u64,
        tool: String,
        input: String,
        output: String,
        ok: bool,
        duration_ms: u64,
    ) {
        let mut g = self.inner.lock().unwrap();
        let client_label = if let Some(info) = g.active_conns.get_mut(&conn_id) {
            info.request_count += 1;
            info.display_name()
        } else {
            format!("#{conn_id}")
        };
        g.next_audit_seq += 1;
        let seq = g.next_audit_seq;
        let entry = McpAuditEntry {
            seq,
            conn_id,
            client_label: audit_preview(&client_label),
            tool: audit_preview(&tool),
            input: audit_preview(&input),
            output: audit_output(&tool, &output, ok),
            ok,
            duration_ms,
            timestamp: Local::now(),
        };
        g.audit_bytes += entry.text_bytes();
        g.audit_logs.push_front(entry);
        while g.audit_logs.len() > MAX_AUDIT_LOGS || g.audit_bytes > MAX_AUDIT_BYTES {
            if let Some(old) = g.audit_logs.pop_back() {
                g.audit_bytes -= old.text_bytes();
            }
        }
    }

    pub fn snapshot(
        &self,
    ) -> (
        Vec<ControlConnInfo>,
        Vec<ControlConnInfo>,
        Vec<McpAuditEntry>,
    ) {
        let g = self.inner.lock().unwrap();
        let mut active: Vec<ControlConnInfo> = g.active_conns.values().cloned().collect();
        active.sort_by_key(|c| std::cmp::Reverse(c.id));
        let disconnected: Vec<ControlConnInfo> = g.disconnected_conns.iter().cloned().collect();
        let logs: Vec<McpAuditEntry> = g.audit_logs.iter().cloned().collect();
        (active, disconnected, logs)
    }

    pub fn active_conn_ids(&self) -> std::collections::HashSet<u64> {
        let g = self.inner.lock().unwrap();
        g.active_conns.keys().copied().collect()
    }

    fn client_label(&self, conn_id: u64) -> String {
        let g = self.inner.lock().unwrap();
        g.active_conns
            .get(&conn_id)
            .map(|c| c.display_name())
            .unwrap_or_else(|| format!("#{conn_id}"))
    }

    /// GUI 本地操作：主动断开指定活跃 MCP 连接。
    pub fn disconnect_conn(&self, conn_id: u64) {
        let stream = {
            let g = self.inner.lock().unwrap();
            g.active_streams
                .get(&conn_id)
                .and_then(|s| s.try_clone().ok())
        };
        if let Some(s) = stream {
            let _ = s.shutdown(Shutdown::Both);
        } else {
            // HTTP Streamable 会话没有常驻 socket 时直接标记断开
            self.mark_disconnected(conn_id);
        }
    }

    pub fn disconnect_all(&self) {
        let (streams, ids): (Vec<TcpStream>, Vec<u64>) = {
            let g = self.inner.lock().unwrap();
            (
                g.active_streams
                    .values()
                    .filter_map(|s| s.try_clone().ok())
                    .collect(),
                g.active_conns.keys().copied().collect(),
            )
        };
        for s in streams {
            let _ = s.shutdown(Shutdown::Both);
        }
        for id in ids {
            self.mark_disconnected(id);
        }
    }

    /// GUI 本地操作：清空本次的审计日志与已断开历史。
    pub fn clear_history(&self) {
        let mut g = self.inner.lock().unwrap();
        g.audit_logs.clear();
        g.audit_bytes = 0;
        g.disconnected_conns.clear();
    }
}

enum SseMsg {
    Message(String),
    Close,
}

#[derive(Clone)]
struct SseSession {
    conn_id: u64,
    tx: Sender<SseMsg>,
}

#[derive(Default)]
struct HttpHub {
    sse_sessions: Mutex<HashMap<String, SseSession>>,
    http_sessions: Mutex<HashMap<String, u64>>,
}

impl HttpHub {
    fn close_all(&self) {
        let txs: Vec<Sender<SseMsg>> = {
            let mut g = self.sse_sessions.lock().unwrap();
            g.drain().map(|(_, s)| s.tx).collect()
        };
        for tx in txs {
            let _ = tx.send(SseMsg::Close);
        }
        self.http_sessions.lock().unwrap().clear();
    }
}

struct InProcessBackend {
    port: u16,
    conn_id: u64,
    tx: Sender<ControlCall>,
    ctx: egui::Context,
    tel: Arc<ControlTelemetry>,
}

impl McpBackend for InProcessBackend {
    fn port(&self) -> u16 {
        self.port
    }

    fn control(&mut self, cmd: &str, args: Value) -> Result<Value, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let call = ControlCall {
            cmd: cmd.to_string(),
            args,
            conn_id: self.conn_id,
            client_label: self.tel.client_label(self.conn_id),
            reply: reply_tx,
        };
        self.tx
            .send(call)
            .map_err(|_| "Sun Shell 应用控制通道已关闭".to_string())?;
        self.ctx.request_repaint();
        reply_rx
            .recv_timeout(Duration::from_secs(180))
            .map_err(|_| "应用响应超时".to_string())?
    }

    fn launch_app(&mut self) -> Result<Value, String> {
        let s = self.control("state", json!({}))?;
        Ok(json!({
            "launched": false,
            "running": true,
            "port": self.port,
            "tabs": s["tabs"].as_array().map(|a| a.len()).unwrap_or(0),
        }))
    }
}

/// 一条待界面线程执行的控制命令。
pub struct ControlCall {
    pub cmd: String,
    pub args: Value,
    pub conn_id: u64,
    pub client_label: String,
    pub reply: Sender<Result<Value, String>>,
}

/// 控制服务句柄，由应用每帧轮询 `calls`；Drop 或调用 `stop` 时释放端口。
pub struct ControlServer {
    pub calls: Receiver<ControlCall>,
    pub port: u16,
    telemetry: Arc<ControlTelemetry>,
    hub: Arc<HttpHub>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ControlServer {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.hub.close_all();
        self.telemetry.disconnect_all();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn control_enabled(value: Option<&str>) -> bool {
    value == Some("1")
}

/// 是否通过环境变量强制开启控制端口。
pub fn env_control_forced() -> bool {
    control_enabled(std::env::var("SUN_SHELL_CONTROL").ok().as_deref())
}

fn format_pretty_json(val: &Value) -> String {
    serde_json::to_string_pretty(val).unwrap_or_else(|_| val.to_string())
}

fn format_output_field(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => format_pretty_json(other),
    }
}

fn looks_like_http(prefix: &[u8]) -> bool {
    [
        b"GET ".as_slice(),
        b"POST".as_slice(),
        b"DELE".as_slice(),
        b"OPTI".as_slice(),
        b"HEAD".as_slice(),
    ]
    .iter()
    .any(|m| prefix.starts_with(m))
}

struct ParsedHttp {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_http_request(stream: &mut TcpStream) -> Result<ParsedHttp, String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut req_line = String::new();
    reader
        .read_line(&mut req_line)
        .map_err(|e| format!("读取请求行失败: {e}"))?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");

    let (path, query_str) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), q),
        None => (raw_target.to_string(), ""),
    };
    let mut query = HashMap::new();
    for pair in query_str.split('&').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            query.insert(k.to_string(), v.to_string());
        } else {
            query.insert(pair.to_string(), String::new());
        }
    }

    let mut headers = HashMap::new();
    for _ in 0..64 {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| format!("读取请求头失败: {e}"))?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY_BYTES {
        return Err("请求体过大".into());
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|e| format!("读取请求体失败: {e}"))?;
    }

    Ok(ParsedHttp {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut resp = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Headers: Content-Type, Mcp-Session-Id, Authorization\r\n\
         Access-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\n\
         Connection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        resp.push_str(&format!("{k}: {v}\r\n"));
    }
    resp.push_str("\r\n");
    let _ = stream.write_all(resp.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn handle_http_conn(
    mut stream: TcpStream,
    peer: std::net::SocketAddr,
    port: u16,
    tx: Sender<ControlCall>,
    ctx: egui::Context,
    tel: Arc<ControlTelemetry>,
    hub: Arc<HttpHub>,
) {
    let req = match read_http_request(&mut stream) {
        Ok(r) => r,
        Err(e) => {
            write_http_response(&mut stream, "400 Bad Request", &[], e.as_bytes());
            return;
        }
    };

    if req.method == "OPTIONS" {
        write_http_response(&mut stream, "204 No Content", &[], b"");
        return;
    }

    let token = req
        .headers
        .get("authorization")
        .and_then(|s| s.strip_prefix("Bearer "));
    match (req.method.as_str(), req.path.as_str()) {
        // ---------- SSE 传输 (/sse + /messages) ----------
        ("GET", "/sse") => {
            let session_id = Uuid::new_v4().to_string();
            let Ok(track_stream) = stream.try_clone() else {
                return;
            };
            let conn_id = tel.register_conn_with_label(
                peer.to_string(),
                "MCP 客户端 (SSE)",
                Some(track_stream),
            );
            tel.bind_token(conn_id, token);
            let (sse_tx, sse_rx) = mpsc::channel::<SseMsg>();
            hub.sse_sessions.lock().unwrap().insert(
                session_id.clone(),
                SseSession {
                    conn_id,
                    tx: sse_tx,
                },
            );
            ctx.request_repaint();

            let header = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/event-stream\r\n\
                 Cache-Control: no-cache\r\n\
                 Connection: keep-alive\r\n\
                 Access-Control-Allow-Origin: *\r\n\r\n\
                 event: endpoint\r\ndata: /messages?sessionId={session_id}\r\n\r\n"
            );
            if stream.write_all(header.as_bytes()).is_ok()
                && stream.flush().is_ok()
                && !req.headers.contains_key("x-sun-shell-diagnostic")
            {
                loop {
                    match sse_rx.recv_timeout(Duration::from_secs(15)) {
                        Ok(SseMsg::Message(payload)) => {
                            let frame = format!("event: message\ndata: {payload}\n\n");
                            if stream.write_all(frame.as_bytes()).is_err()
                                || stream.flush().is_err()
                            {
                                break;
                            }
                        }
                        Ok(SseMsg::Close) => break,
                        Err(RecvTimeoutError::Timeout) => {
                            if stream.write_all(b": keepalive\n\n").is_err()
                                || stream.flush().is_err()
                            {
                                break;
                            }
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            }

            hub.sse_sessions.lock().unwrap().remove(&session_id);
            tel.mark_disconnected(conn_id);
            ctx.request_repaint();
        }

        ("POST", "/messages") => {
            let Some(session_id) = req.query.get("sessionId").cloned() else {
                write_http_response(&mut stream, "400 Bad Request", &[], b"missing sessionId");
                return;
            };
            let Some(sess) = hub.sse_sessions.lock().unwrap().get(&session_id).cloned() else {
                write_http_response(&mut stream, "404 Not Found", &[], b"unknown sessionId");
                return;
            };
            if !tel.bind_token(sess.conn_id, token) {
                write_http_response(&mut stream, "403 Forbidden", &[], b"pairing mismatch");
                return;
            }
            let msg: Value = match serde_json::from_slice(&req.body) {
                Ok(v) => v,
                Err(e) => {
                    write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        &[],
                        format!("invalid json: {e}").as_bytes(),
                    );
                    return;
                }
            };
            write_http_response(&mut stream, "202 Accepted", &[], b"Accepted");

            let tx_rpc = tx.clone();
            let ctx_rpc = ctx.clone();
            let tel_rpc = Arc::clone(&tel);
            thread::spawn(move || {
                let mut backend = InProcessBackend {
                    port,
                    conn_id: sess.conn_id,
                    tx: tx_rpc,
                    ctx: ctx_rpc.clone(),
                    tel: Arc::clone(&tel_rpc),
                };
                let outcome = handle_rpc(&msg, &mut backend);
                if let Some((name, ver)) = outcome.client_info {
                    tel_rpc.update_hello(sess.conn_id, format!("{name} (SSE)"), ver, None);
                    ctx_rpc.request_repaint();
                }
                if let Some(audit) = outcome.audit {
                    let input = format_pretty_json(&redact_audit_value(&audit.args));
                    tel_rpc.record_audit(
                        sess.conn_id,
                        audit.tool,
                        input,
                        audit.output,
                        audit.ok,
                        audit.duration_ms,
                    );
                    ctx_rpc.request_repaint();
                }
                if let Some(resp) = outcome.response {
                    if let Ok(text) = serde_json::to_string(&resp) {
                        let _ = sess.tx.send(SseMsg::Message(text));
                    }
                }
            });
        }

        // ---------- Streamable HTTP 传输 (/mcp 或 /stream) ----------
        ("POST", "/mcp") | ("POST", "/stream") => {
            let msg: Value = match serde_json::from_slice(&req.body) {
                Ok(v) => v,
                Err(e) => {
                    let err = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":format!("Parse error: {e}")}});
                    let body = serde_json::to_vec(&err).unwrap_or_default();
                    write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        &[("Content-Type", "application/json")],
                        &body,
                    );
                    return;
                }
            };

            let req_sid = req.headers.get("mcp-session-id").cloned();
            let (session_id, conn_id) = {
                let mut g = hub.http_sessions.lock().unwrap();
                if let Some(sid) = req_sid.filter(|s| g.contains_key(s)) {
                    let cid = g[&sid];
                    (sid, cid)
                } else {
                    let sid = Uuid::new_v4().to_string();
                    let cid =
                        tel.register_conn_with_label(peer.to_string(), "MCP 客户端 (HTTP)", None);
                    tel.bind_token(cid, token);
                    g.insert(sid.clone(), cid);
                    ctx.request_repaint();
                    (sid, cid)
                }
            };

            if !tel.bind_token(conn_id, token) {
                write_http_response(&mut stream, "403 Forbidden", &[], b"pairing mismatch");
                return;
            }
            let mut backend = InProcessBackend {
                port,
                conn_id,
                tx,
                ctx: ctx.clone(),
                tel: Arc::clone(&tel),
            };
            let outcome = handle_rpc(&msg, &mut backend);
            if let Some((name, ver)) = outcome.client_info {
                tel.update_hello(conn_id, format!("{name} (HTTP)"), ver, None);
                ctx.request_repaint();
            }
            if let Some(audit) = outcome.audit {
                let input = format_pretty_json(&redact_audit_value(&audit.args));
                tel.record_audit(
                    conn_id,
                    audit.tool,
                    input,
                    audit.output,
                    audit.ok,
                    audit.duration_ms,
                );
                ctx.request_repaint();
            }

            if let Some(resp) = outcome.response {
                let body = serde_json::to_vec(&resp).unwrap_or_default();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Mcp-Session-Id", session_id.as_str()),
                    ],
                    &body,
                );
            } else {
                write_http_response(
                    &mut stream,
                    "202 Accepted",
                    &[("Mcp-Session-Id", session_id.as_str())],
                    b"",
                );
            }
        }

        ("DELETE", "/mcp") | ("DELETE", "/stream") => {
            if let Some(sid) = req.headers.get("mcp-session-id") {
                let mut sessions = hub.http_sessions.lock().unwrap();
                if let Some(cid) = sessions.get(sid).copied() {
                    if !tel.bind_token(cid, token) {
                        write_http_response(&mut stream, "403 Forbidden", &[], b"pairing mismatch");
                        return;
                    }
                    sessions.remove(sid);
                    tel.mark_disconnected(cid);
                    ctx.request_repaint();
                }
            }
            write_http_response(&mut stream, "200 OK", &[], b"");
        }

        ("GET", "/mcp") | ("GET", "/stream") => {
            write_http_response(
                &mut stream,
                "405 Method Not Allowed",
                &[("Allow", "POST, DELETE, OPTIONS")],
                b"Use POST /mcp or GET /sse",
            );
        }

        _ => {
            write_http_response(&mut stream, "404 Not Found", &[], b"Not Found");
        }
    }
}

/// 在指定端口启动控制服务；端口被占用时返回可读错误信息。
pub fn start_on_port(
    ctx: egui::Context,
    port: u16,
    telemetry: Arc<ControlTelemetry>,
) -> Result<ControlServer, String> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("无法监听 127.0.0.1:{port}: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let _ = listener.set_nonblocking(true);
    let (tx, rx) = mpsc::channel::<ControlCall>();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let tel_bg = Arc::clone(&telemetry);
    let hub = Arc::new(HttpHub::default());
    let hub_bg = Arc::clone(&hub);

    let handle = thread::Builder::new()
        .name(format!("sun-control-{port}"))
        .spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, peer)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let mut peek = [0u8; 8];
                        let n = stream.peek(&mut peek).unwrap_or(0);
                        let _ = stream.set_read_timeout(None);

                        if n > 0 && looks_like_http(&peek[..n]) {
                            let tx = tx.clone();
                            let ctx = ctx.clone();
                            let tel_http = Arc::clone(&tel_bg);
                            let hub_http = Arc::clone(&hub_bg);
                            thread::spawn(move || {
                                handle_http_conn(stream, peer, port, tx, ctx, tel_http, hub_http);
                            });
                            continue;
                        }

                        let Ok(reader_stream) = stream.try_clone() else {
                            continue;
                        };
                        let Ok(track_stream) = stream.try_clone() else {
                            continue;
                        };
                        let conn_id = tel_bg.register_conn(peer.to_string(), track_stream);
                        ctx.request_repaint();

                        let tx = tx.clone();
                        let ctx = ctx.clone();
                        let tel_conn = Arc::clone(&tel_bg);
                        thread::spawn(move || {
                            let reader = BufReader::new(reader_stream);
                            for line in reader.lines() {
                                let Ok(line) = line else { break };
                                if line.trim().is_empty() {
                                    continue;
                                }
                                let req: ControlRequest = match serde_json::from_str(&line) {
                                    Ok(r) => r,
                                    Err(e) => {
                                        let resp =
                                            ControlResponse::err(0, format!("无效请求: {e}"));
                                        if let Ok(json) = serde_json::to_string(&resp) {
                                            let _ = writeln!(stream, "{json}");
                                            let _ = stream.flush();
                                        }
                                        continue;
                                    }
                                };

                                // MCP 客户端握手注册信息（不阻塞界面线程，也不刷入审计日志）
                                if req.cmd == "_mcp_hello" {
                                    let client = req
                                        .args
                                        .get("client")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("MCP 客户端")
                                        .to_string();
                                    let version = req
                                        .args
                                        .get("version")
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.to_string());
                                    let pid = req
                                        .args
                                        .get("pid")
                                        .and_then(|v| v.as_u64())
                                        .and_then(|p| u32::try_from(p).ok());
                                    if !tel_conn.bind_token(conn_id, req.args["token"].as_str()) {
                                        break;
                                    }
                                    tel_conn.update_hello(conn_id, client, version, pid);
                                    ctx.request_repaint();
                                    let resp =
                                        ControlResponse::ok(req.id, json!({ "conn_id": conn_id }));
                                    if let Ok(json) = serde_json::to_string(&resp) {
                                        if writeln!(stream, "{json}").is_err() {
                                            break;
                                        }
                                        let _ = stream.flush();
                                    }
                                    continue;
                                }

                                // 来自 sun-shell-mcp 工具调用的端到端审计上报
                                if req.cmd == "_mcp_audit" {
                                    let tool = req
                                        .args
                                        .get("tool")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("unknown")
                                        .to_string();
                                    let raw_input =
                                        req.args.get("args").cloned().unwrap_or(Value::Null);
                                    let input = format_pretty_json(&redact_audit_value(&raw_input));
                                    let output = format_output_field(req.args.get("output"));
                                    let ok = req
                                        .args
                                        .get("ok")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(true);
                                    let duration_ms = req
                                        .args
                                        .get("duration_ms")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(0);
                                    tel_conn.record_audit(
                                        conn_id,
                                        tool,
                                        input,
                                        output,
                                        ok,
                                        duration_ms,
                                    );
                                    ctx.request_repaint();
                                    let resp = ControlResponse::ok(req.id, json!({ "ok": true }));
                                    if let Ok(json) = serde_json::to_string(&resp) {
                                        if writeln!(stream, "{json}").is_err() {
                                            break;
                                        }
                                        let _ = stream.flush();
                                    }
                                    continue;
                                }

                                let started = Instant::now();
                                let (reply_tx, reply_rx) = mpsc::channel();
                                let call = ControlCall {
                                    cmd: req.cmd.clone(),
                                    args: req.args.clone(),
                                    conn_id,
                                    client_label: tel_conn.client_label(conn_id),
                                    reply: reply_tx,
                                };
                                if tx.send(call).is_err() {
                                    break;
                                }
                                ctx.request_repaint();
                                let raw_res = reply_rx.recv_timeout(Duration::from_secs(180));
                                let duration_ms = started.elapsed().as_millis() as u64;

                                let resp = match &raw_res {
                                    Ok(Ok(data)) => ControlResponse::ok(req.id, data.clone()),
                                    Ok(Err(e)) => ControlResponse::err(req.id, e.clone()),
                                    Err(_) => ControlResponse::err(req.id, "应用未响应（超时）"),
                                };

                                // 直接通过 TCP 调用的控制命令（非 internal 轮询）也记录到审计日志
                                if !req.internal && req.cmd != "state" {
                                    let input = format_pretty_json(&redact_audit_value(&req.args));
                                    let (ok, output) = match &raw_res {
                                        Ok(Ok(data)) => (true, format_pretty_json(data)),
                                        Ok(Err(e)) => (false, e.clone()),
                                        Err(_) => (false, "应用未响应（超时）".to_string()),
                                    };
                                    tel_conn.record_audit(
                                        conn_id,
                                        req.cmd.clone(),
                                        input,
                                        output,
                                        ok,
                                        duration_ms,
                                    );
                                    ctx.request_repaint();
                                }

                                let Ok(json) = serde_json::to_string(&resp) else {
                                    continue;
                                };
                                if writeln!(stream, "{json}").is_err() {
                                    break;
                                }
                                let _ = stream.flush();
                            }
                            tel_conn.mark_disconnected(conn_id);
                            ctx.request_repaint();
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(40));
                    }
                    Err(_) => break,
                }
            }
        })
        .map_err(|e| format!("启动控制线程失败: {e}"))?;

    Ok(ControlServer {
        calls: rx,
        port,
        telemetry,
        hub,
        stop,
        handle: Some(handle),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_listener_requires_explicit_one() {
        assert!(control_enabled(Some("1")));
        assert!(!control_enabled(Some("0")));
        assert!(!control_enabled(Some("")));
        assert!(!control_enabled(None));
    }

    #[test]
    fn audit_queries_do_not_nest_and_retained_text_is_bounded() {
        let tel = ControlTelemetry::new();
        for _ in 0..6 {
            let output = json!({"audit_logs": tel.snapshot().2.iter().map(McpAuditEntry::to_json).collect::<Vec<_>>()});
            tel.record_audit(
                1,
                "mcp_audit_log".into(),
                "{}".into(),
                output.to_string(),
                true,
                1,
            );
        }
        assert!(tel
            .snapshot()
            .2
            .iter()
            .all(|e| !e.output.contains("audit_logs")));
        let large = "测".repeat(6000);
        for _ in 0..300 {
            tel.record_audit(1, "screen".into(), large.clone(), large.clone(), true, 1);
        }
        let logs = tel.snapshot().2;
        assert!(logs[0].output.ends_with("（已截断）"));
        assert!(logs.iter().map(McpAuditEntry::text_bytes).sum::<usize>() <= MAX_AUDIT_BYTES);
        tel.clear_history();
        assert_eq!(tel.inner.lock().unwrap().audit_bytes, 0);
    }

    #[test]
    fn telemetry_tracks_active_disconnected_and_audit() {
        let tel = ControlTelemetry::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server_stream, peer) = listener.accept().unwrap();

        let id = tel.register_conn(peer.to_string(), server_stream);
        tel.update_hello(id, "Claude Code".into(), Some("2.1.0".into()), Some(1234));
        tel.record_audit(
            id,
            "send_input".into(),
            "{\n  \"text\": \"ls\"\n}".into(),
            "ok".into(),
            true,
            18,
        );

        let (active, disc, logs) = tel.snapshot();
        assert_eq!(active.len(), 1);
        assert!(disc.is_empty());
        assert_eq!(logs.len(), 1);
        assert_eq!(active[0].request_count, 1);
        assert_eq!(logs[0].tool, "send_input");

        drop(client);
        tel.mark_disconnected(id);
        let (active2, disc2, _) = tel.snapshot();
        assert!(active2.is_empty());
        assert_eq!(disc2.len(), 1);
        assert!(!disc2[0].active);
    }
}

#[cfg(test)]
mod pairing_tests {
    use super::*;
    #[test]
    fn pairing_key_is_bound_once_and_absent_from_metadata() {
        let tel = ControlTelemetry::new();
        let id = tel.register_conn_with_label("demo".into(), "demo", None);
        let key = Uuid::new_v4().to_string();
        assert!(tel.bind_token(id, Some(&key)));
        assert!(!tel.bind_token(id, None));
        let digest = tel.pairing(id).unwrap().unwrap();
        assert_ne!(digest, key);
        let info = tel.snapshot().0[0].to_json().to_string();
        assert!(!info.contains(&key) && !info.contains(&digest));
        tel.mark_disconnected(id);
        assert!(tel.pairing(id).is_err());
    }
}
