//! 本地控制协议：GUI 应用与 MCP 桥接进程之间通过 127.0.0.1 TCP 交换按行分隔的 JSON。
//!
//! 应用端只有在环境变量 `SUN_SHELL_CONTROL=1` 时才会监听控制端口，
//! 避免默认情况下暴露本地控制面。

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 默认控制端口。
pub const DEFAULT_CONTROL_PORT: u16 = 47823;

/// 读取控制端口（可用 `SUN_SHELL_CONTROL_PORT` 覆盖）。
pub fn control_port() -> u16 {
    std::env::var("SUN_SHELL_CONTROL_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_CONTROL_PORT)
}

/// 应用收到的请求。
#[derive(Debug, Clone, Deserialize)]
pub struct ControlRequest {
    pub id: u64,
    pub cmd: String,
    #[serde(default)]
    pub args: Value,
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

/// 阻塞式发送一条控制命令并等待响应（供 MCP 桥接进程使用）。
pub fn request(port: u16, cmd: &str, args: Value) -> Result<Value, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("无法连接 Sun Shell 控制端口 127.0.0.1:{port}（应用未启动或未开启 SUN_SHELL_CONTROL=1）: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(45)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let req = serde_json::json!({ "id": 1, "cmd": cmd, "args": args });
    let line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("发送控制命令失败: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader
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
