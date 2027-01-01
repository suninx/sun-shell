use super::*;
use std::collections::BTreeMap;
use sun_core::mcp::{ClientGrant, ClientScope};
#[derive(Default)]
pub(super) struct Pairings {
    local: BTreeMap<u64, ClientGrant>,
    denied: BTreeSet<u64>,
    pub pending: VecDeque<(Instant, control::ControlCall)>,
    scope: ClientScope,
    remember: bool,
    reviewing: Option<u64>,
}
impl Pairings {
    pub fn clear_pending(&mut self) {
        for (_, call) in self.pending.drain(..) {
            let _ = call.reply.send(Err("配对取消".into()));
        }
    }
}
fn scopes(ui: &mut Ui, scope: &mut ClientScope) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (s, name) in [
            (ClientScope::Read, "只读"),
            (ClientScope::Terminal, "终端"),
            (ClientScope::Full, "全部工具"),
        ] {
            if mcp_chip(ui, name, *scope == s).clicked() {
                *scope = s;
            }
        }
    });
}
impl SunApp {
    pub(super) fn grant(&self, id: u64) -> Result<Option<&ClientGrant>, String> {
        if self.pairs.denied.contains(&id) {
            return Err("客户端授权已撤销，请重新连接".into());
        }
        let hash = self.telemetry.pairing(id)?;
        Ok(self
            .pairs
            .local
            .get(&id)
            .or_else(|| hash.and_then(|h| self.mcp_settings.trusted_clients.get(&h))))
    }
    pub(super) fn check_client(&self, id: u64, tool: &str) -> Result<(), String> {
        self.grant(id)?
            .ok_or("客户端未配对")?
            .check(tool, chrono::Utc::now().timestamp())
    }
    pub(super) fn route_client(&mut self, ctx: &egui::Context, call: control::ControlCall) {
        if self.mcp_paused || self.screen_lock.visible() {
            let _ = call.reply.send(Err("MCP 已全局暂停".into()));
            return;
        }
        let id = call.conn_id;
        if matches!(self.grant(id), Ok(None)) {
            if self.pairs.pending.len() >= 64 {
                let _ = call.reply.send(Err("配对等待队列已满".into()));
                return;
            }
            self.pairs.pending.push_back((Instant::now(), call));
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
            ctx.request_repaint();
            return;
        }
        self.dispatch_call(ctx, call);
    }
    pub(super) fn pairing_modal(&mut self, ctx: &egui::Context) {
        let active = self.telemetry.active_conn_ids();
        self.pairs.local.retain(|k, _| active.contains(k));
        self.pairs.denied.retain(|k| active.contains(k));
        self.pairs.pending.retain(|(t, c)| {
            if !active.contains(&c.conn_id) || t.elapsed().as_secs() >= 40 {
                let _ = c.reply.send(Err("配对超时或连接已关闭".into()));
                false
            } else {
                true
            }
        });
        let Some((_, call)) = self.pairs.pending.front() else {
            self.pairs.remember = false;
            self.pairs.scope = ClientScope::Read;
            self.pairs.reviewing = None;
            return;
        };
        if self.pairs.reviewing != Some(call.conn_id) {
            self.pairs.reviewing = Some(call.conn_id);
            self.pairs.scope = ClientScope::Read;
            self.pairs.remember = false;
        }
        let id = call.conn_id;
        let key = self.telemetry.pairing(id).ok().flatten();
        let mut answer = None;
        ctx.request_repaint_after(Duration::from_secs(1));
        let modal = egui::Modal::new(Id::unique("pair_client")).show(ctx, |ui| {
            ui.set_width(430.);
            ui.heading("允许此客户端接入 MCP？");
            ui.label(format!(
                "#{} · {}  ·  {}",
                id,
                call.client_label,
                call.args["tool"].as_str().unwrap_or(&call.cmd)
            ));
            ui.label("名称由客户端提供，请确认是你刚发起的连接。操作仍受主机和工具设置限制。");
            scopes(ui, &mut self.pairs.scope);
            if let Some(hash) = &key {
                ui.label(format!("配对码摘要 {}", hash.get(..12).unwrap_or_default()));
                ui.checkbox(&mut self.pairs.remember, "记住此配对 7 天");
            } else {
                ui.label("无配对码，仅授权本连接，最长 1 小时。");
            }
            ui.horizontal(|ui| {
                if ui.button("拒绝").clicked() {
                    answer = Some(false);
                }
                if ui.button("允许接入").clicked() {
                    answer = Some(true);
                }
            });
        });
        if modal.should_close() {
            answer = Some(false);
        }
        if let Some(ok) = answer {
            let remember = self.pairs.remember && key.is_some();
            if ok {
                let grant = ClientGrant {
                    label: call.client_label.clone(),
                    scope: self.pairs.scope,
                    expires: chrono::Utc::now().timestamp() + if remember { 604800 } else { 3600 },
                    paused: false,
                };
                if let Some(k) = key.filter(|_| remember) {
                    self.mcp_settings.trusted_clients.insert(k, grant);
                    self.save_mcp_settings();
                } else {
                    self.pairs.local.insert(id, grant);
                }
            } else {
                self.pairs.denied.insert(id);
            }
            self.pairs.remember = false;
            self.pairs.scope = ClientScope::Read;
            for (at, c) in std::mem::take(&mut self.pairs.pending) {
                if c.conn_id == id || matches!(self.grant(c.conn_id), Ok(Some(_))) {
                    self.dispatch_call(ctx, c);
                } else {
                    self.pairs.pending.push_back((at, c));
                }
            }
        }
    }

    pub(super) fn clients_ui(&mut self, ui: &mut Ui) {
        let active = self.telemetry.active_conn_ids();
        let mut dirty = false;
        let mut affected = BTreeSet::new();
        mcp_tab_content(ui, "clients_scroll", |ui| {
            mcp_section_header(ui, &format!("配对与授权 · 在线连接 {}", active.len()));
            ui.add_space(12.0);
            mcp_caption(ui, "每个客户端使用独立配对码，接入时按传输方式提供：");
            ui.add_space(8.0);
            mcp_code_row(ui, "stdio        SUN_SHELL_PAIRING_TOKEN=<配对码>");
            ui.add_space(6.0);
            mcp_code_row(ui, "HTTP / SSE   Authorization: Bearer <配对码>");
            ui.add_space(10.0);
            if small_button(ui, "生成并复制新配对码", true).clicked() {
                ui.ctx().copy_text(Uuid::new_v4().to_string());
                self.toast("配对码已复制，请将它保存在客户端配置中", false);
            }
            ui.add_space(12.0);
            mcp_caption(ui, "只读可查询会话、屏幕和目录。终端可连接和执行命令。");
            mcp_caption(ui, "全部工具包含 SFTP 写入、配置修改和审计。");

            ui.add_space(20.0);
            mcp_section_header(ui, "临时授权（仅本次连接有效）");
            ui.add_space(12.0);
            let mut local_rows = 0;
            self.pairs.local.retain(|id, g| {
                if !active.contains(id) {
                    return false;
                }
                let before = g.clone();
                let remove = grant_row(ui, &format!("#{id}"), g);
                local_rows += 1;
                if before != *g || remove {
                    affected.insert(*id);
                }
                if remove {
                    self.pairs.denied.insert(*id);
                }
                !remove
            });
            if local_rows == 0 {
                mcp_caption(ui, "暂无临时授权。");
            }

            ui.add_space(20.0);
            mcp_section_header(ui, "已记住的配对");
            ui.add_space(12.0);
            let mut trusted_rows = 0;
            self.mcp_settings.trusted_clients.retain(|hash, g| {
                let before = g.clone();
                let remove = grant_row(ui, hash.get(..12).unwrap_or_default(), g);
                trusted_rows += 1;
                if remove || before != *g {
                    dirty = true;
                    for id in &active {
                        if self.telemetry.pairing(*id).ok().flatten().as_ref() == Some(hash) {
                            affected.insert(*id);
                            if remove {
                                self.pairs.denied.insert(*id);
                            }
                        }
                    }
                }
                !remove
            });
            if trusted_rows == 0 {
                mcp_caption(
                    ui,
                    "暂无已记住的配对。配对时勾选「记住此配对 7 天」后自动保存。",
                );
            }
        });
        if dirty {
            self.save_mcp_settings();
        }
        if !affected.is_empty() {
            self.grants.retain(|(id, _, _), _| !affected.contains(id));
            self.deny_pending(|p| affected.contains(&p.conn_id));
        }
    }
}
fn grant_row(ui: &mut Ui, key: &str, grant: &mut ClientGrant) -> bool {
    let colors = theme::palette(ui.ctx());
    let mut remove = false;
    ui.push_id(key, |ui| {
        let until = chrono::DateTime::from_timestamp(grant.expires, 0)
            .filter(|_| grant.expires < i64::MAX / 2)
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|| "长期".into());
        Frame::new()
            .fill(colors.bg_card)
            .corner_radius(8.0)
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                mcp_card_header(ui, format!("{key} · {}", grant.label), |ui| {
                    ui.label(
                        RichText::new(format!("到期 {until}"))
                            .size(12.0)
                            .color(colors.text_faint),
                    );
                    remove = small_button(ui, "撤销", true).clicked();
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    mcp_checkbox(ui, &mut grant.paused, "暂停", true);
                    ui.add_space(4.0);
                    scopes(ui, &mut grant.scope);
                });
            });
        ui.add_space(6.0);
    });
    remove
}

#[cfg(test)]
impl Pairings {
    pub(super) fn trust_test(&mut self, id: u64) {
        self.local.insert(
            id,
            ClientGrant {
                label: "demo".into(),
                scope: ClientScope::Full,
                expires: i64::MAX,
                paused: false,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{mcp_test_app, render, text_rect};
    use super::*;

    #[test]
    fn remembered_client_is_online_without_a_temporary_grant() {
        let mut app = mcp_test_app(McpSubTab::Clients);
        let server = control::start_on_port(app.ctx.clone(), 0, app.telemetry.clone()).unwrap();
        let mut client = sun_core::control::ControlStream::connect(server.port).unwrap();
        app.control = Some(server);
        let hello = client
            .send(
                "_mcp_hello",
                json!({"client":"demo","token":Uuid::new_v4()}),
                true,
            )
            .unwrap();
        let conn = hello["conn_id"].as_u64().unwrap();
        let key = app.telemetry.pairing(conn).unwrap().unwrap();
        app.mcp_settings.trusted_clients.insert(
            key.clone(),
            ClientGrant {
                label: "demo".into(),
                scope: ClientScope::Read,
                expires: i64::MAX,
                paused: false,
            },
        );
        assert!(app.check_client(conn, "get_screen").is_ok());
        assert!(app.pairs.local.is_empty());
        let shapes = render(&mut app, vec![]);
        assert!(text_rect(&shapes, "配对与授权 · 在线连接 1").is_some());
        assert!(text_rect(&shapes, "尚无客户端连接").is_none());
        assert!(text_rect(&shapes, "暂无临时授权").is_some());
        let grant = format!("{} · demo", &key[..12]);
        assert!(text_rect(&shapes, &grant).is_some());

        app.telemetry.disconnect_all();
        let shapes = render(&mut app, vec![]);
        assert!(text_rect(&shapes, "配对与授权 · 在线连接 0").is_some());
        assert!(text_rect(&shapes, &grant).is_some());
    }

    #[test]
    fn paired_loopback_rechecks_pause_for_shared_control_transport() {
        let mut app = super::super::tests::test_app();
        let ctx = app.ctx.clone();
        let server = control::start_on_port(ctx.clone(), 0, app.telemetry.clone()).unwrap();
        let port = server.port;
        app.control = Some(server);
        let (tx, rx) = std::sync::mpsc::channel();
        let client = std::thread::spawn(move || {
            let mut c = sun_core::control::ControlStream::connect(port).unwrap();
            let identity = c
                .send(
                    "_mcp_hello",
                    json!({"client":"demo","token":Uuid::new_v4()}),
                    true,
                )
                .unwrap();
            tx.send(identity["conn_id"].as_u64().unwrap()).unwrap();
            let result = c.send("state", json!({}), true).unwrap();
            assert!(result["tabs"].is_array());
            let denied = c.send("state", json!({}), true).unwrap_err();
            assert!(denied.contains("暂停"));
        });
        let id = rx.recv_timeout(Duration::from_secs(4)).unwrap();
        let until = Instant::now() + Duration::from_secs(4);
        while app.pairs.pending.is_empty() && Instant::now() < until {
            app.pump_control(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        let (_, call) = app.pairs.pending.pop_front().expect("首次访问需要配对");
        assert_eq!(call.conn_id, id);
        app.pairs.trust_test(id);
        app.route_client(&ctx, call);
        app.pause_all();
        while !client.is_finished() && Instant::now() < until {
            app.pump_control(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(client.is_finished());
        client.join().unwrap();
    }

    #[test]
    fn first_use_requires_pairing_and_names_do_not_share_permissions() {
        let mut app = super::super::tests::test_app();
        let a = app
            .telemetry
            .register_conn_with_label("demo".into(), "demo", None);
        let b = app
            .telemetry
            .register_conn_with_label("demo".into(), "demo", None);
        let (tx, rx) = std::sync::mpsc::channel();
        app.route_client(
            &app.ctx.clone(),
            control::ControlCall {
                cmd: "state".into(),
                args: json!({}),
                conn_id: a,
                client_label: "demo".into(),
                reply: tx,
            },
        );
        assert!(rx.try_recv().is_err());
        assert_eq!(app.pairs.pending.len(), 1);
        app.pairs.local.insert(
            a,
            ClientGrant {
                label: "demo".into(),
                scope: ClientScope::Read,
                expires: i64::MAX,
                paused: false,
            },
        );
        assert!(app.check_client(a, "get_screen").is_ok());
        assert!(app.check_client(b, "get_screen").is_err());
        assert!(app.check_client(a, "send_input").is_err());
        let g = app.pairs.local.get_mut(&a).unwrap();
        g.paused = true;
        assert!(g.check("state", 1).is_err());
        g.paused = false;
        g.expires = 1;
        assert!(g.check("state", 1).is_err());
        app.pairs.denied.insert(a);
        assert!(app.grant(a).is_err());
    }
}
