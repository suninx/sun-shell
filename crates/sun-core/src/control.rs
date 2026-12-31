//! 本地控制协议：GUI 应用与 MCP 桥接进程之间通过 127.0.0.1 TCP 交换按行分隔的 JSON。
//!
//! 应用端只有在环境变量 `SUN_SHELL_CONTROL=1` 时才会监听控制端口，
//! 避免默认情况下暴露本地控制面。

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const UNREACHABLE: &str = "无法连接 Sun Shell 控制端口";

/// 只有建立 TCP 连接失败才能推断服务未运行。配对、暂停和授权错误由应用返回。
pub fn listener_unavailable(message: &str) -> bool {
    message.starts_with(UNREACHABLE)
}

/// 默认控制端口。
pub const DEFAULT_CONTROL_PORT: u16 = 47823;

/// 读取控制端口（可用 `SUN_SHELL_CONTROL_PORT` 覆盖）。
pub fn control_port() -> u16 {
    std::env::var("SUN_SHELL_CONTROL_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_CONTROL_PORT)
}

/// 仅在旧客户端省略参数时沿用原覆盖行为，显式传错类型不能放行。
pub fn sftp_overwrite(args: &Value) -> Result<bool, String> {
    match args.get("overwrite") {
        None => Ok(true),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err("overwrite 必须为布尔值".into()),
    }
}

/// 应用收到的请求。
#[derive(Debug, Clone, Deserialize)]
pub struct ControlRequest {
    pub id: u64,
    pub cmd: String,
    #[serde(default)]
    pub args: Value,
    /// 为 `true` 表示来自 MCP 桥接的底层轮询/步骤调用，不单独记入审计日志。
    #[serde(default)]
    pub internal: bool,
}

/// 应用返回的响应。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlResponse {
    pub id: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ControlResponse {
    pub fn ok(id: u64, data: Value) -> Self {
        ControlResponse {
            id,
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(id: u64, error: impl Into<String>) -> Self {
        ControlResponse {
            id,
            ok: false,
            data: None,
            error: Some(error.into()),
        }
    }
}

/// 持久化的本地控制连接（支持同一 TCP 会话连续发送多条命令，供 MCP 服务复用）。
pub struct ControlStream {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    port: u16,
    next_id: u64,
}

impl ControlStream {
    pub fn connect(port: u16) -> Result<Self, String> {
        let writer = TcpStream::connect(("127.0.0.1", port)).map_err(|e| {
            format!("{UNREACHABLE} 127.0.0.1:{port}（应用未启动或未开启 MCP 服务）: {e}")
        })?;
        let _ = writer.set_read_timeout(Some(Duration::from_secs(190)));
        let _ = writer.set_write_timeout(Some(Duration::from_secs(10)));
        let reader_stream = writer
            .try_clone()
            .map_err(|e| format!("克隆控制连接失败: {e}"))?;
        Ok(Self {
            reader: BufReader::new(reader_stream),
            writer,
            port,
            next_id: 1,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn send(&mut self, cmd: &str, args: Value, internal: bool) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let req = serde_json::json!({
            "id": id,
            "cmd": cmd,
            "args": args,
            "internal": internal,
        });
        let line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
        self.writer
            .write_all(line.as_bytes())
            .and_then(|_| self.writer.write_all(b"\n"))
            .and_then(|_| self.writer.flush())
            .map_err(|e| format!("发送控制命令失败: {e}"))?;

        let mut resp_line = String::new();
        self.reader
            .read_line(&mut resp_line)
            .map_err(|e| format!("读取控制响应失败: {e}"))?;
        if resp_line.trim().is_empty() {
            return Err("应用关闭了控制连接".into());
        }
        let resp: ControlResponse =
            serde_json::from_str(&resp_line).map_err(|e| format!("解析控制响应失败: {e}"))?;
        if resp.ok {
            Ok(resp.data.unwrap_or(Value::Null))
        } else {
            Err(resp.error.unwrap_or_else(|| "未知错误".into()))
        }
    }

    pub fn shutdown(&self) {
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }
}

/// 阻塞式发送一条控制命令并等待响应（单次短连接）。
pub fn request(port: u16, cmd: &str, args: Value) -> Result<Value, String> {
    let mut conn = ControlStream::connect(port)?;
    conn.send(cmd, args, false)
}
