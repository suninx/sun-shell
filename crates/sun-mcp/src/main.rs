//! Sun Shell MCP 服务器（Stdio 传输）：通过本地控制端口驱动 Sun Shell 桌面应用。
//!
//! 用法：
//! - `sun-shell-mcp`：以 MCP stdio 服务器方式运行（供 AI 客户端接入）。
//! - `sun-shell-mcp call <tool> '<json args>'`：命令行直接调用某个工具，便于调试。
//! - `sun-shell-mcp tools`：列出所有工具名。
//!
//! 环境变量：
//! - `SUN_SHELL_CONTROL_PORT`：控制端口，默认读取 mcp.json 或 47823。
//! - `SUN_SHELL_BIN`：`sun-shell` 可执行文件路径，默认取本程序同目录下的 `sun-shell`。
//! - `SUN_SHELL_KNOWN_HOSTS`：覆盖应用使用的 known_hosts 路径（测试用）。

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use sun_core::control::{control_port, ControlStream};
use sun_core::mcp::McpSettings;
use sun_core::mcp_rpc::{all_tool_schemas, handle_rpc, invoke_tool, McpBackend, McpCallAudit};

struct PersistentClient {
    stream: Option<ControlStream>,
    client_name: Option<String>,
    client_version: Option<String>,
}

impl PersistentClient {
    fn new() -> Self {
        Self {
            stream: None,
            client_name: None,
            client_version: None,
        }
    }

    fn hello_args(&self) -> Value {
        json!({
            "client": self.client_name.as_deref().unwrap_or("sun-shell-mcp"),
            "version": self.client_version,
            "pid": std::process::id(),
            "token": std::env::var("SUN_SHELL_PAIRING_TOKEN").ok(),
        })
    }

    fn ensure_stream(&mut self, port: u16) -> Result<&mut ControlStream, String> {
        let port_changed = self.stream.as_ref().is_some_and(|s| s.port() != port);
        if port_changed {
            if let Some(old) = self.stream.take() {
                old.shutdown();
            }
        }
        if self.stream.is_none() {
            let mut s = ControlStream::connect(port)?;
            s.send("_mcp_hello", self.hello_args(), true)?;
            self.stream = Some(s);
        }
        Ok(self.stream.as_mut().expect("stream initialized"))
    }

    fn send(&mut self, port: u16, cmd: &str, args: Value, internal: bool) -> Result<Value, String> {
        let s = self.ensure_stream(port)?;
        match s.send(cmd, args.clone(), internal) {
            Ok(v) => Ok(v),
            Err(e)
                if e.starts_with("发送控制命令失败")
                    || e.starts_with("读取控制响应失败")
                    || e.starts_with("解析控制响应失败")
                    || e == "应用关闭了控制连接" =>
            {
                self.stream = None;
                // 可能已执行但回包丢失。只对可安全重复的查询重试一次。
                if !matches!(cmd, "state" | "screen" | "mcp_audit_log") {
                    return Err(format!("{e}，{cmd} 的执行结果未知，未自动重试"));
                }
                let result = self.ensure_stream(port)?.send(cmd, args, internal);
                if result.is_err() {
                    self.stream = None;
                }
                result
            }
            Err(e) => Err(e),
        }
    }
}

fn client_cell() -> &'static Mutex<PersistentClient> {
    static CELL: OnceLock<Mutex<PersistentClient>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(PersistentClient::new()))
}

fn close_control_session() {
    if let Some(old) = client_cell().lock().unwrap().stream.take() {
        old.shutdown();
    }
}

fn port() -> u16 {
    if std::env::var_os("SUN_SHELL_CONTROL_PORT").is_some() {
        control_port()
    } else {
        McpSettings::load().port
    }
}

struct StdioBackend;

fn launch_probe(state: Result<Value, String>) -> Result<Option<Value>, String> {
    match state {
        Ok(v) => Ok(Some(v)),
        Err(e) if sun_core::control::listener_unavailable(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

impl McpBackend for StdioBackend {
    fn port(&self) -> u16 {
        port()
    }

    fn control(&mut self, cmd: &str, args: Value) -> Result<Value, String> {
        client_cell().lock().unwrap().send(port(), cmd, args, true)
    }

    fn launch_app(&mut self) -> Result<Value, String> {
        if let Some(s) = launch_probe(self.control("state", json!({})))? {
            return Ok(json!({
                "launched": false,
                "running": true,
                "port": port(),
                "tabs": s["tabs"].as_array().map(|a| a.len()).unwrap_or(0),
            }));
        }
        let bin = app_binary()?;
        let log_path = std::env::temp_dir().join("sun-shell-app.log");
        let out = std::fs::File::create(&log_path).map_err(|e| format!("创建日志文件失败: {e}"))?;
        let err = out
            .try_clone()
            .map_err(|e| format!("创建日志文件失败: {e}"))?;

        let mut cmd = Command::new(&bin);
        cmd.env_remove("SUN_SHELL_PAIRING_TOKEN")
            .env("SUN_SHELL_CONTROL", "1")
            .env("SUN_SHELL_CONTROL_PORT", port().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err));
        if let Ok(kh) = std::env::var("SUN_SHELL_KNOWN_HOSTS") {
            cmd.env("SUN_SHELL_KNOWN_HOSTS", kh);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("启动 {} 失败: {e}", bin.display()))?;

        let mut last_err = String::new();
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(200));
            match self.control("state", json!({})) {
                Ok(_) => {
                    return Ok(json!({
                        "launched": true,
                        "pid": child.id(),
                        "port": port(),
                        "log": log_path,
                    }));
                }
                Err(e) if sun_core::control::listener_unavailable(&e) => last_err = e,
                Err(e) => return Err(e),
            }
        }
        Err(format!(
            "已启动应用（pid {}）但控制端口未就绪: {last_err}",
            child.id()
        ))
    }
}

fn app_binary() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("SUN_SHELL_BIN") {
        let path = PathBuf::from(p);
        if path.exists() {
            return Ok(path);
        }
        return Err(format!(
            "SUN_SHELL_BIN 指向的文件不存在: {}",
            path.display()
        ));
    }
    let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
    let dir = exe
        .parent()
        .ok_or_else(|| "无法获取当前程序所在目录".to_string())?;
    let name = if cfg!(windows) {
        "sun-shell.exe"
    } else {
        "sun-shell"
    };
    let candidate = dir.join(name);
    if candidate.exists() {
        Ok(candidate)
    } else {
        Err(format!(
            "找不到 sun-shell 可执行文件（期望在 {}）。请先 `cargo build` 或设置 SUN_SHELL_BIN。",
            candidate.display()
        ))
    }
}

fn record_audit(audit: McpCallAudit) {
    if let Ok(mut g) = client_cell().lock() {
        let _ = g.send(
            port(),
            "_mcp_audit",
            json!({
                "tool": audit.tool,
                "args": audit.args,
                "output": audit.output,
                "ok": audit.ok,
                "duration_ms": audit.duration_ms,
            }),
            true,
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("call") => {
            let name = args.get(2).cloned().unwrap_or_default();
            let params: Value = args
                .get(3)
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            let mut backend = StdioBackend;
            let (res, duration_ms) = invoke_tool(&name, &params, &mut backend);
            let ok = res.is_ok();
            let output = match &res {
                Ok(t) => t.clone(),
                Err(e) => e.clone(),
            };
            record_audit(McpCallAudit {
                output: sun_core::mcp::audit_output(&name, &output, ok),
                tool: name,
                args: params,
                ok,
                duration_ms,
            });
            match res {
                Ok(text) => println!("{text}"),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        }
        Some("tools") => {
            for t in all_tool_schemas() {
                println!(
                    "{} - {}",
                    t["name"].as_str().unwrap_or(""),
                    t["description"].as_str().unwrap_or("")
                );
            }
        }
        _ => serve_stdio(),
    }
}

fn serve_stdio() {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let keepalive = std::thread::Builder::new()
        .name("mcp-keepalive".into())
        .spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok(mut g) = client_cell().try_lock() {
                    if g.client_name.is_some() && g.stream.is_none() {
                        let _ = g.ensure_stream(port());
                    }
                }
                for _ in 0..15 {
                    if stop_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        })
        .ok();

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut backend = StdioBackend;

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":format!("Parse error: {e}")}});
                let _ = writeln!(out, "{err}");
                let _ = out.flush();
                continue;
            }
        };

        let outcome = handle_rpc(&msg, &mut backend);
        if let Some((client_name, client_version)) = outcome.client_info {
            if let Ok(mut g) = client_cell().lock() {
                g.client_name = Some(client_name);
                g.client_version = client_version;
                let hello = g.hello_args();
                if let Some(s) = g.stream.as_mut() {
                    let _ = s.send("_mcp_hello", hello, true);
                } else {
                    let _ = g.ensure_stream(port());
                }
            }
        }
        if let Some(audit) = outcome.audit {
            record_audit(audit);
        }
        if let Some(resp) = outcome.response {
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
    }

    stop.store(true, Ordering::Relaxed);
    close_control_session();
    if let Some(h) = keepalive {
        let _ = h.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;
    use std::net::TcpListener;

    #[test]
    fn launch_only_when_listener_is_unreachable() {
        for msg in [
            "客户端未配对",
            "客户端授权已撤销，请重新连接",
            "MCP 已全局暂停",
            "审批超时或客户端已断开",
        ] {
            assert_eq!(launch_probe(Err(msg.into())), Err(msg.to_owned()));
        }
        assert_eq!(
            launch_probe(Ok(json!({"tabs":[]}))),
            Ok(Some(json!({"tabs":[]})))
        );
        assert_eq!(
            launch_probe(Err("无法连接 Sun Shell 控制端口 127.0.0.1".into())),
            Ok(None)
        );
    }

    #[test]
    fn lost_reply_does_not_replay_input_and_next_query_reconnects() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        let receiver = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = server.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let reader = BufReader::new(stream.try_clone().unwrap());
                for line in reader.lines() {
                    let msg: Value = serde_json::from_str(&line.unwrap()).unwrap();
                    if msg["cmd"] != "_mcp_hello" {
                        seen.push(msg["cmd"].as_str().unwrap().to_owned());
                        if index == 0 {
                            // 已收到输入，故意丢失第一次回包。
                            break;
                        }
                    }
                    let response = json!({"id": msg["id"], "ok": true, "data": {}});
                    writeln!(stream, "{response}").unwrap();
                    if seen.len() == 2 {
                        break;
                    }
                }
            }
            seen
        });
        let mut client = PersistentClient::new();
        let err = client
            .send(port, "input", json!({"text":"demo"}), true)
            .unwrap_err();
        assert!(err.contains("未自动重试"));
        client.send(port, "state", json!({}), true).unwrap();
        assert_eq!(receiver.join().unwrap(), ["input", "state"]);
    }
}
