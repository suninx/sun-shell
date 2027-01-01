use super::*;

#[derive(Default)]
pub(super) struct Workspace {
    search: String,
    active_only: bool,
    cancel: Option<Uuid>,
}
#[derive(Clone, Copy)]
enum Action {
    Focus,
    Access(Access),
    TakeOver,
}
impl SunApp {
    fn workspace_action(&mut self, id: Uuid, action: Action) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        match action {
            Action::Access(mode) => self.set_access(i, mode),
            Action::TakeOver | Action::Focus => {
                if matches!(action, Action::TakeOver) {
                    self.set_access(i, Access::Revoked);
                }
                self.active = Some(i);
                self.view = View::Terminal;
            }
        }
    }

    pub(super) fn workspace_ui(&mut self, ui: &mut Ui) {
        let (clients, _, _) = self.telemetry.snapshot();
        let running = self.jobs.iter().filter(|j| j.job.running()).count();
        let mut action = None;
        let mut open = None;
        ui.ctx()
            .request_repaint_after(Duration::from_millis(if running == 0 { 1000 } else { 400 }));
        Frame::new().inner_margin(16.).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("AI 工作区");
                ui.label(format!(
                    "{} 个窗口 · {} 个客户端 · {} 项运行中",
                    self.tabs.len(),
                    clients.len(),
                    running
                ));
                if ui.button("任务模板").clicked() {
                    self.templates.load(&self.store);
                }
                if ui.button("任务时间线").clicked() {
                    open = Some(McpSubTab::Timeline);
                }
                if ui.button("客户端权限").clicked() {
                    open = Some(McpSubTab::Clients);
                }
                if !self.mcp_paused && ui.button("全局暂停").clicked() {
                    self.pause_all();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.workspace.search)
                        .hint_text("搜索窗口、主机或客户端")
                        .desired_width(240.),
                );
                ui.checkbox(&mut self.workspace.active_only, "仅 AI 控制或任务运行中");
            });
            let query = self.workspace.search.trim().to_lowercase();
            egui::ScrollArea::vertical()
                .id_salt("workspace")
                .show(ui, |ui| {
                    ui.add_space(8.);
                    ui.strong("终端会话");
                    ui.weak("人工接管会收回本窗口的 AI 权限。已启动的独立命令需单独取消。");
                    let mut shown = 0;
                    for tab in &self.tabs {
                        let count = self
                            .jobs
                            .iter()
                            .filter(|j| j.tab == tab.id && j.job.running())
                            .count();
                        if self.workspace.active_only && !tab.is_mcp_controlled() && count == 0 {
                            continue;
                        }
                        let names = clients
                            .iter()
                            .filter(|c| tab.mcp_controlled_by.contains(&c.id))
                            .map(|c| format!("#{} {}", c.id, c.display_name()))
                            .collect::<Vec<_>>();
                        let mut detail = names.join("、");
                        if detail.is_empty() {
                            if let Some(name) = &tab.mcp_last_client {
                                detail = format!("最近 · {name}");
                            }
                        }
                        let target =
                            format!("{} · {}", tab_title(tab), tab.profile.display_target());
                        if !format!("{target} {detail}").to_lowercase().contains(&query) {
                            continue;
                        }
                        shown += 1;
                        ui.add_space(6.);
                        ui.push_id(tab.id, |ui| {
                            Frame::new()
                                .inner_margin(12.)
                                .corner_radius(8.)
                                .fill(Palette::BG_CARD)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal_wrapped(|ui| {
                                        ui.strong(&target);
                                        let state = match tab.status {
                                            TabStatus::Connected => "在线",
                                            TabStatus::Connecting => "连接中",
                                            TabStatus::Failed(_) => "失败",
                                            TabStatus::Closed(_) => "已断开",
                                        };
                                        ui.weak(state);
                                        let (label, color) = match tab.access {
                                            Access::Revoked => ("人工接管", Palette::AMBER),
                                            Access::Paused => ("窗口暂停", Palette::AMBER),
                                            Access::Open if self.mcp_paused => {
                                                ("全局暂停", Palette::AMBER)
                                            }
                                            Access::Open if tab.is_mcp_controlled() => {
                                                ("AI 控制中", Palette::CYAN)
                                            }
                                            Access::Open => ("待命", Palette::TEXT_SUB),
                                        };
                                        ui.colored_label(color, label);
                                        if count > 0 {
                                            ui.label(format!("{count} 项运行中"));
                                        }
                                    });
                                    if !detail.is_empty() {
                                        ui.label(single_line_preview(&detail, 96));
                                    }
                                    if let Some(last) = tab.mcp_commands.front() {
                                        ui.monospace(single_line_preview(&last.command, 100));
                                    }
                                    ui.horizontal_wrapped(|ui| {
                                        if ui.button("打开终端").clicked() {
                                            action = Some((tab.id, Action::Focus));
                                        }
                                        if tab.local {
                                            ui.weak("本地终端仅限手动操作");
                                            return;
                                        }
                                        let (label, next) = match tab.access {
                                            Access::Open => ("暂停 AI", Access::Paused),
                                            Access::Paused => ("恢复 AI", Access::Open),
                                            Access::Revoked => ("重新授权 AI", Access::Open),
                                        };
                                        if ui.button(label).clicked() {
                                            action = Some((tab.id, Action::Access(next)));
                                        }
                                        if ui.button("人工接管").clicked() {
                                            action = Some((tab.id, Action::TakeOver));
                                        }
                                    });
                                });
                        });
                    }
                    if shown == 0 {
                        ui.weak(if self.tabs.is_empty() {
                            "连接一台主机后，窗口将显示在这里。"
                        } else {
                            "没有符合条件的窗口。"
                        });
                    }
                    ui.add_space(14.);
                    ui.strong("独立命令任务");
                    if running == 0 {
                        ui.weak("没有运行中的命令，可在时间线查看已结束的任务。");
                    }
                    for task in self.jobs.iter_mut().rev().filter(|t| t.job.running()) {
                        let result = task.job.snapshot();
                        ui.push_id(task.id, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spinner();
                                ui.label(format!(
                                    "{} · {} · {} · {} ms",
                                    task.launch.task,
                                    task.client,
                                    task.target,
                                    result["duration_ms"]
                                ));
                                if ui.button("定位窗口").clicked() {
                                    action = Some((task.tab, Action::Focus));
                                }
                                if self.workspace.cancel == Some(task.id) {
                                    if ui.button("确认取消任务").clicked() {
                                        task.job.cancel();
                                        self.workspace.cancel = None;
                                    }
                                    if ui.button("保留").clicked() {
                                        self.workspace.cancel = None;
                                    }
                                } else if ui.button("取消任务…").clicked() {
                                    self.workspace.cancel = Some(task.id);
                                }
                            });
                            ui.collapsing(single_line_preview(&task.launch.command, 100), |ui| {
                                for key in ["stdout", "stderr"] {
                                    ui.label(key);
                                    ui.monospace(sun_core::mcp::audit_preview(
                                        result[key].as_str().unwrap_or_default(),
                                    ));
                                }
                            });
                        });
                    }
                    ui.add_space(14.);
                    ui.strong("客户端连接");
                    if clients.is_empty() {
                        ui.weak("暂无客户端连接");
                    }
                    for c in &clients {
                        let state = match self.grant(c.id) {
                            Ok(Some(g)) if g.paused => "已暂停",
                            Ok(Some(g)) if g.expires <= chrono::Utc::now().timestamp() => "已过期",
                            Ok(Some(_)) => "已配对",
                            Ok(None) => "待配对",
                            Err(_) => "已撤销",
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!(
                                "#{} · {} · {state} · {} 次调用",
                                c.id,
                                c.display_name(),
                                c.request_count
                            ));
                            if ui.button("查看审计").clicked() {
                                self.mcp_audit_conn_filter = Some(c.id);
                                self.mcp_audit_search.clear();
                                self.mcp_audit_status_filter = AuditStatusFilter::All;
                                open = Some(McpSubTab::Audit);
                            }
                        });
                    }
                });
        });
        if let Some((id, a)) = action {
            self.workspace_action(id, a);
        }
        if let Some(page) = open {
            self.view = View::Mcp;
            self.mcp_sub_tab = page;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switching_and_taking_over_bind_to_window_even_on_same_host() {
        let mut app = super::super::tests::test_app();
        let p = Profile::new("sample", "sample", "user");
        for _ in 0..2 {
            app.attach_tab(
                p.clone(),
                mpsc::unbounded_channel().0,
                mpsc::unbounded_channel().1,
            );
        }
        let id = app.tabs[0].id;
        app.tabs[0].mcp_brave = true;
        app.tabs[0].mark_mcp(1, "demo");
        app.view = View::Workspace;
        super::super::tests::test_frame(&mut app);
        app.workspace_action(id, Action::TakeOver);
        assert_eq!(app.active, Some(0));
        assert_eq!(app.view, View::Terminal);
        assert!(app.tabs[0].access == Access::Revoked && !app.tabs[0].mcp_brave);
        assert!(app.tabs[1].access == Access::Open);
        app.close_tab(0);
        app.workspace_action(id, Action::Access(Access::Paused));
        assert!(app.tabs[0].access == Access::Open);
    }
}
