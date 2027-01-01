use super::*;

#[derive(Clone, Copy)]
enum Action {
    Focus,
    Access(Access),
    TakeOver,
}
impl SunApp {
    fn session_action(&mut self, id: Uuid, action: Action) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        match action {
            Action::Access(mode) => self.set_access(i, mode),
            Action::TakeOver | Action::Focus => {
                if matches!(action, Action::TakeOver) {
                    self.set_access(i, Access::Revoked);
                }
                self.focus_session(i);
            }
        }
    }

    pub(super) fn sessions_ui(&mut self, ui: &mut Ui) {
        let colors = theme::palette(ui.ctx());
        let (clients, _, _) = self.telemetry.snapshot();
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            management::search(
                ui,
                &mut self.diagnostics.session_search,
                "搜索窗口、主机或客户端",
            );
            mcp_checkbox(
                ui,
                &mut self.diagnostics.active_only,
                "仅 AI 控制或任务运行中",
                true,
            );
        });
        mcp_caption(
            ui,
            "人工接管会收回该窗口的 AI 权限。已启动的后台任务请在时间线中取消。",
        );
        let query = self.diagnostics.session_search.trim().to_lowercase();
        let mut shown = 0;
        for tab in &self.tabs {
            let count = self
                .jobs
                .iter()
                .filter(|j| j.tab == tab.id && j.job.running())
                .count();
            if self.diagnostics.active_only && !tab.is_mcp_controlled() && count == 0 {
                continue;
            }
            let mut detail = clients
                .iter()
                .filter(|c| tab.mcp_controlled_by.contains(&c.id))
                .map(|c| format!("#{} {}", c.id, c.display_name()))
                .collect::<Vec<_>>()
                .join("、");
            if detail.is_empty() {
                if let Some(name) = &tab.mcp_last_client {
                    detail = format!("最近 · {name}");
                }
            }
            let target = format!(
                "{} · {} · {}",
                tab_title(tab),
                tab.profile.display_target(),
                &tab.id.to_string()[..8]
            );
            if !format!("{target} {detail}").to_lowercase().contains(&query) {
                continue;
            }
            shown += 1;
            ui.add_space(6.);
            ui.push_id(tab.id, |ui| {
                management::card(ui, |ui| {
                    mcp_card_header(ui, target, |ui| {
                        if small_button(ui, "打开终端", true).clicked() {
                            action = Some((tab.id, Action::Focus));
                        }
                        if tab.local {
                            return;
                        }
                        if tab.access != Access::Revoked
                            && small_button(ui, "人工接管", true).clicked()
                        {
                            action = Some((tab.id, Action::TakeOver));
                        }
                        let (label, next) = match tab.access {
                            Access::Open => ("暂停 AI", Access::Paused),
                            Access::Paused => ("恢复 AI", Access::Open),
                            Access::Revoked => ("重新授权 AI", Access::Open),
                        };
                        if small_button(ui, label, true).clicked() {
                            action = Some((tab.id, Action::Access(next)));
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let state = match tab.status {
                            TabStatus::Connected => "在线",
                            TabStatus::Connecting => "连接中",
                            TabStatus::Failed(_) => "失败",
                            TabStatus::Closed(_) => "已断开",
                        };
                        mcp_caption(ui, state);
                        let (label, color) = match tab.access {
                            _ if tab.local => ("本地终端仅限手动操作", colors.text_sub),
                            Access::Revoked => ("人工接管", colors.amber),
                            Access::Paused => ("窗口暂停", colors.amber),
                            Access::Open if self.mcp_paused => ("全局暂停", colors.amber),
                            Access::Open if tab.is_mcp_controlled() => ("AI 控制中", colors.cyan),
                            Access::Open => ("待命", colors.text_sub),
                        };
                        ui.label(theme::medium(label, 12., color));
                        if count > 0 {
                            mcp_caption(ui, &format!("{count} 项运行中"));
                        }
                        if !detail.is_empty() {
                            mcp_caption(ui, &single_line_preview(&detail, 96));
                        }
                    });
                    if let Some(last) = tab.mcp_commands.front() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(single_line_preview(&last.command, 100))
                                    .font(FontId::monospace(12.))
                                    .color(colors.text_dim),
                            )
                            .truncate(),
                        );
                    }
                });
            });
        }
        if shown == 0 {
            mcp_caption(ui, "没有符合条件的窗口。");
        }
        if let Some((id, a)) = action {
            self.session_action(id, a);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switching_and_taking_over_bind_to_window_even_on_same_host() {
        let mut app = crate::app::tests::test_app();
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
        app.view = View::Mcp;
        app.mcp_sub_tab = McpSubTab::Overview;
        crate::app::tests::test_frame(&mut app);
        app.session_action(id, Action::TakeOver);
        assert_eq!(app.active, Some(0));
        assert_eq!(app.view, View::Terminal);
        assert!(app.tabs[0].access == Access::Revoked && !app.tabs[0].mcp_brave);
        assert!(app.tabs[1].access == Access::Open);
        app.close_tab(0);
        app.session_action(id, Action::Access(Access::Paused));
        assert!(app.tabs[0].access == Access::Open);
    }
}
