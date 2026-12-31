use super::*;
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
};
#[derive(Default)]
pub(super) struct Diagnostics {
    results: Vec<String>,
    pending: Option<std::sync::mpsc::Receiver<Vec<String>>>,
}
fn request(port: u16, line: &str, headers: &str, body: &str) -> std::io::Result<String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let timeout = Duration::from_secs(2);
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write!(stream,"{line} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nX-Sun-Shell-Diagnostic: 1\r\n{headers}Content-Length: {}\r\n\r\n{body}",body.len())?;
    let mut response = String::new();
    stream.take(65536).read_to_string(&mut response)?;
    Ok(response)
}
fn transport_check(port: u16) -> (bool, bool) {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string();
    let http = request(port, "POST /mcp", "", &body).is_ok_and(|r| {
        if let Some(id) = r
            .lines()
            .find_map(|l| l.strip_prefix("Mcp-Session-Id: "))
            .and_then(|id| id.parse::<Uuid>().ok())
        {
            let _ = request(
                port,
                "DELETE /mcp",
                &format!("Mcp-Session-Id: {id}\r\n"),
                "",
            );
        }
        r.split_once("\r\n\r\n")
            .and_then(|(_, b)| serde_json::from_str::<Value>(b).ok())
            .is_some_and(|v| v["id"] == 1 && v["result"].is_object())
    });
    let sse = request(port, "GET /sse", "", "").is_ok_and(|r| {
        r.contains("text/event-stream")
            && r.contains("event: endpoint")
            && r.contains("/messages?sessionId=")
    });
    (http, sse)
}
impl SunApp {
    pub(super) fn overview_ui(&mut self, ui: &mut Ui) {
        if let Some(rx) = &self.diagnostics.pending {
            match rx.try_recv() {
                Ok(lines) => {
                    self.diagnostics.results = lines;
                    self.diagnostics.pending = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.diagnostics.pending = None;
                    self.diagnostics.results = vec!["诊断中断，请重试".into()];
                }
                _ => {}
            }
        }
        let port = self.control.as_ref().map(|s| s.port);
        let pending = self.pairs.pending.len()
            + self.mcp_auth_queue.len()
            + usize::from(self.mcp_auth_prompt.is_some());
        let count = self
            .tabs
            .iter()
            .filter(|t| t.status == TabStatus::Connected)
            .count();
        let active = self.telemetry.active_conn_ids().len();
        let running = self.jobs.iter().filter(|j| j.job.running()).count();
        let enabled = MCP_TOOLS
            .iter()
            .filter(|t| self.mcp_settings.check_tool_allowed(t.name).is_ok())
            .count();
        let disabled_names: Vec<&str> = MCP_TOOLS
            .iter()
            .filter(|t| self.mcp_settings.check_tool_allowed(t.name).is_err())
            .map(|t| t.name)
            .collect();
        mcp_tab_content(ui, "mcp_overview_scroll", |ui| {
            mcp_section_header(ui, "服务概览");
            ui.add_space(12.0);
            let card_w = ((ui.available_width() - 30.0) / 4.0).max(120.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.spacing_mut().item_spacing.y = 10.0;
                for (label, n) in [
                    ("客户端连接", active),
                    ("在线终端", count),
                    ("运行任务", running),
                    ("待配对 / 审批", pending),
                ] {
                    mcp_stat_card(ui, label, &n.to_string(), card_w);
                }
            });
            ui.add_space(12.0);
            mcp_caption(
                ui,
                &format!(
                    "全局工具可用 {enabled} / {} · 具体操作还受客户端和主机权限限制",
                    MCP_TOOLS.len()
                ),
            );
            if !disabled_names.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "部分工具已停用，如需使用请在「公开的工具」中开启 · {}",
                        disabled_names.join(", ")
                    ))
                    .size(12.5)
                    .color(Palette::AMBER),
                );
            }
            if self.mcp_paused {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("MCP 已全局暂停，请点击顶栏「恢复全局 MCP」继续。")
                        .size(12.5)
                        .color(Palette::AMBER),
                );
            }
            if port.is_none() {
                ui.add_space(8.0);
                mcp_caption(
                    ui,
                    "未监听，请在「MCP 服务器」页启用服务。若端口被占用，请更换端口并更新客户端配置。",
                );
            }
            ui.add_space(20.0);
            mcp_section_header(ui, "接入诊断");
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if self.diagnostics.pending.is_some() {
                    ui.spinner();
                    mcp_caption(ui, "正在检查本地端口与各客户端配置…");
                } else if small_button(ui, "运行诊断", true).clicked() {
                    let (tx, rx) = std::sync::mpsc::channel();
                    self.diagnostics.pending = Some(rx);
                    self.diagnostics.results.clear();
                    self.mcp_client_statuses = None;
                    let configured = self.mcp_settings.port;
                    let ctx = self.ctx.clone();
                    self.rt.spawn_blocking(move || {
                        let mut results = Vec::new();
                        if let Some(port) = port {
                            let (http, sse) = transport_check(port);
                            results.push(format!(
                                "本地端口 {port} · HTTP {} · SSE {}",
                                if http {
                                    "响应正常"
                                } else {
                                    "异常，请重启服务"
                                },
                                if sse {
                                    "握手正常"
                                } else {
                                    "异常，请核对服务端口"
                                }
                            ));
                        }
                        let binary = mcp_binary_command();
                        results.push(
                            if std::path::Path::new(&binary).is_file() {
                                "stdio 桥接文件存在"
                            } else {
                                "未定位 stdio 桥接文件，请检查安装路径或 PATH"
                            }
                            .to_string(),
                        );
                        for kind in MCP_CLIENTS {
                            results.push(format!(
                                "{} · {}",
                                kind.label(),
                                sun_core::mcp::client_diagnostic(kind, port.unwrap_or(configured))
                            ));
                        }
                        let _ = tx.send(results);
                        ctx.request_repaint();
                    });
                } else if self.diagnostics.results.is_empty() {
                    mcp_caption(ui, "检查本地端口、stdio 桥接与各客户端配置状态。");
                }
            });
            if !self.diagnostics.results.is_empty() {
                ui.add_space(10.0);
                Frame::new()
                    .fill(Palette::BG_INPUT)
                    .stroke(Stroke::new(1.0, Palette::BORDER))
                    .corner_radius(8.0)
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical(|ui| {
                            for row in &self.diagnostics.results {
                                ui.label(
                                    RichText::new(row)
                                        .font(FontId::monospace(12.0))
                                        .color(Palette::TEXT),
                                );
                            }
                        });
                    });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_real_loopback_http_and_sse_without_tool_calls() {
        let tel = ControlTelemetry::new();
        let server = control::start_on_port(egui::Context::default(), 0, tel.clone()).unwrap();
        assert_eq!(transport_check(server.port), (true, true));
        assert!(server.calls.try_recv().is_err());
        assert!(tel.snapshot().2.is_empty());
    }
}
