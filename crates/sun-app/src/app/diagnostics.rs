use super::*;
mod sessions;
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
};
#[derive(Default)]
pub(super) struct Diagnostics {
    session_search: String,
    active_only: bool,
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
        let colors = theme::palette(ui.ctx());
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
        let mut enabled = 0;
        let mut warnings = BTreeMap::<String, Vec<&str>>::new();
        for tool in MCP_TOOLS {
            match self.mcp_settings.check_tool_allowed(tool.name) {
                Ok(()) => enabled += 1,
                Err(reason) => {
                    let hint = if self.mcp_settings.is_tool_enabled(tool.name) {
                        format!("{reason}，可在「MCP 服务器」→「命令执行」中调整")
                    } else {
                        "部分工具已停用，可在「公开的工具」中开启".into()
                    };
                    warnings.entry(hint).or_default().push(tool.name);
                }
            }
        }
        mcp_tab_content(ui, "mcp_overview_scroll", |ui| {
            mcp_section_header(ui, "服务概览");
            ui.add_space(12.0);
            let stats = [
                ("客户端连接", active),
                ("在线终端", count),
                ("运行任务", running),
                ("待配对 / 审批", pending),
            ];
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.columns(stats.len(), |columns| {
                    for (column, (label, n)) in columns.iter_mut().zip(stats) {
                        mcp_stat_card(column, label, &n.to_string());
                    }
                });
            });
            ui.add_space(12.0);
            mcp_caption(
                ui,
                &format!(
                    "全局工具可用 {enabled} / {} · 具体操作还受客户端和主机权限限制",
                    MCP_TOOLS.len()
                ),
            );
            for (hint, names) in warnings {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("{hint} · {}", names.join(", ")))
                        .size(12.5)
                        .color(colors.amber),
                );
            }
            if !self.tabs.is_empty() {
                ui.add_space(10.);
                egui::CollapsingHeader::new(theme::semibold(
                    format!("终端会话 ({})", self.tabs.len()),
                    13.,
                    colors.text,
                ))
                .id_salt("overview_sessions")
                .show(ui, |ui| self.sessions_ui(ui));
            }
            if self.mcp_paused {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("MCP 已全局暂停，请点击顶栏「恢复全局 MCP」继续。")
                        .size(12.5)
                        .color(colors.amber),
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
                    .fill(colors.bg_input)
                    .stroke(Stroke::new(1.0, colors.border))
                    .corner_radius(8.0)
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical(|ui| {
                            for row in &self.diagnostics.results {
                                ui.label(
                                    RichText::new(row)
                                        .font(FontId::monospace(12.0))
                                        .color(colors.text),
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
    use super::super::tests::{mcp_test_app, render, render_at, text_rect};
    use super::*;

    #[test]
    fn overview_guidance_distinguishes_tool_and_server_restrictions() {
        let mut app = mcp_test_app(McpSubTab::Overview);
        app.mcp_settings.allow_terminal_input = false;
        app.mcp_settings.allow_remote_write = false;
        let shapes = render(&mut app, vec![]);
        assert!(text_rect(&shapes, "部分工具已停用").is_none());
        for (setting, tool) in [
            ("向终端发送命令", "exec_command"),
            ("远端文件", "sftp_upload"),
        ] {
            assert!(shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t)
                if t.galley.text().contains("「MCP 服务器」→「命令执行」")
                && t.galley.text().contains(setting) && t.galley.text().contains(tool))));
        }

        app.mcp_settings.disabled_tools.insert("send_input".into());
        let shapes = render(&mut app, vec![]);
        let tool_hint = "部分工具已停用，可在「公开的工具」中开启 · send_input";
        assert!(text_rect(&shapes, tool_hint).is_some());
        assert!(text_rect(&shapes, "MCP 设置已关闭").is_some());

        app.mcp_settings.brave_mode = true;
        let shapes = render(&mut app, vec![]);
        assert!(text_rect(&shapes, tool_hint).is_some());
        assert!(text_rect(&shapes, "MCP 设置已关闭").is_none());
        assert!(text_rect(&shapes, &format!("全局工具可用 {} /", MCP_TOOLS.len() - 1)).is_some());
    }

    #[test]
    fn overview_stat_cards_fit_the_content_width() {
        let mut app = mcp_test_app(McpSubTab::Overview);
        let colors = theme::palette(&app.ctx);
        for width in [980., 1280.] {
            let shapes = render_at(&mut app, Vec2::new(width, 640.), vec![]);
            let header = text_rect(&shapes, "服务概览").unwrap();
            let cards: Vec<_> = shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if r.fill == colors.bg_card
                            && r.rect.left() >= SIDEBAR_W
                            && r.rect.top() > header.bottom() =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(cards.len(), 4);
            let right = (width - 24.).min(cards[0].left() + 760.);
            assert!(cards[3].right() <= right + 1., "{cards:?}");
            for pair in cards.windows(2) {
                assert_eq!(pair[0].top(), pair[1].top());
                assert!((pair[1].left() - pair[0].right() - 10.).abs() < 1.);
            }
        }
    }

    #[test]
    fn checks_real_loopback_http_and_sse_without_tool_calls() {
        let tel = ControlTelemetry::new();
        let server = control::start_on_port(egui::Context::default(), 0, tel.clone()).unwrap();
        assert_eq!(transport_check(server.port), (true, true));
        assert!(server.calls.try_recv().is_err());
        assert!(tel.snapshot().2.is_empty());
    }
}
