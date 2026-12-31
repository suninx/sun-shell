//! 应用内控制服务：监听 127.0.0.1 控制端口，把命令转交给界面线程执行。
//!
//! 仅在 `SUN_SHELL_CONTROL=1` 时启用（供 MCP 桥接进程 / 自动化测试使用）。

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use eframe::egui;
use serde_json::Value;
use sun_core::control::{control_port, ControlRequest, ControlResponse};

/// 一条待界面线程执行的控制命令。
pub struct ControlCall {
    pub cmd: String,
    pub args: Value,
    pub reply: Sender<Result<Value, String>>,
}

/// 控制服务句柄，由应用每帧轮询 `calls`。
pub struct ControlServer {
    pub calls: Receiver<ControlCall>,
}

fn control_enabled(value: Option<&str>) -> bool {
    value == Some("1")
}

/// 当环境变量 `SUN_SHELL_CONTROL=1` 时启动控制服务。
/// `ctx` 用于在收到命令时唤醒界面重绘，避免应用空闲时命令无人处理。
pub fn start(ctx: egui::Context) -> Option<ControlServer> {
    if !control_enabled(std::env::var("SUN_SHELL_CONTROL").ok().as_deref()) {
        return None;
    }
    let port = control_port();
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[control] 无法监听 127.0.0.1:{port}: {e}");
            return None;
        }
    };
    let (tx, rx) = mpsc::channel::<ControlCall>();

    thread::Builder::new()
        .name("sun-control".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let Ok(reader_stream) = stream.try_clone() else {
                    continue;
                };
                let tx = tx.clone();
                let ctx = ctx.clone();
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
                                let resp = ControlResponse::err(0, format!("无效请求: {e}"));
                                if let Ok(json) = serde_json::to_string(&resp) {
                                    let _ = writeln!(stream, "{json}");
                                    let _ = stream.flush();
                                }
                                continue;
                            }
                        };
                        let (reply_tx, reply_rx) = mpsc::channel();
                        let call = ControlCall {
                            cmd: req.cmd.clone(),
                            args: req.args.clone(),
                            reply: reply_tx,
                        };
                        if tx.send(call).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                        let resp = match reply_rx.recv_timeout(Duration::from_secs(40)) {
                            Ok(Ok(data)) => ControlResponse::ok(req.id, data),
                            Ok(Err(e)) => ControlResponse::err(req.id, e),
                            Err(_) => ControlResponse::err(req.id, "应用未响应（超时）"),
                        };
                        let Ok(json) = serde_json::to_string(&resp) else {
                            continue;
                        };
                        if writeln!(stream, "{json}").is_err() {
                            break;
                        }
                        let _ = stream.flush();
                    }
                });
            }
        })
        .ok()?;

    Some(ControlServer { calls: rx })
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
}
