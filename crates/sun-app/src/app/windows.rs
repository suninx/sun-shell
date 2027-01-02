//! 原生子窗口共用主应用的会话、事件泵和授权状态。
use super::*;
use egui::{ViewportCommand, ViewportId};

pub(super) fn viewport(id: Uuid) -> ViewportId {
    ViewportId::from_hash_of(("terminal", id))
}
pub(super) fn focus(ctx: &egui::Context, id: Uuid) {
    ctx.send_viewport_cmd_to(viewport(id), ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd_to(viewport(id), ViewportCommand::Focus);
}

impl SunApp {
    pub(super) fn focus_session(&mut self, i: usize) {
        self.tabs[i].view.focus_next = true;
        if self.tabs[i].detached {
            focus(&self.ctx, self.tabs[i].id);
        } else {
            self.active = Some(i);
            self.view = View::Terminal;
        }
    }

    pub(super) fn detach(&mut self, i: usize) {
        self.tabs[i].detached = true;
        self.tabs[i].view.focus_next = true;
        if self.split.is_some_and(|s| s.contains(self.tabs[i].id)) {
            self.split = None;
        }
        self.active = self.tabs.iter().position(|t| !t.detached);
        if let Some(next) = self.active {
            // 主窗口换了活动标签，切回该窗口时应能直接输入。
            self.tabs[next].view.focus_next = true;
        } else {
            self.view = View::Hosts;
        }
        self.ctx.request_repaint();
    }
    pub(super) fn reattach(&mut self, i: usize) {
        self.tabs[i].detached = false;
        self.focus_session(i);
        self.ctx
            .send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
        self.ctx
            .send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
        self.ctx.request_repaint();
    }

    pub(super) fn desktop_windows(&mut self, ctx: &egui::Context) {
        if !self.tabs.iter().any(|t| t.detached) {
            return;
        }
        let terminal_theme_index = self.terminal_theme.min(TERM_THEMES.len() - 1);
        let terminal_colors = TERM_THEMES[terminal_theme_index].ui_palette();
        // 主视口销毁会导致整个 eframe 退出，保留它以维持其他系统窗口。
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
        for i in (0..self.tabs.len()).rev() {
            if !self.tabs[i].detached {
                continue;
            }
            let id = self.tabs[i].id;
            let title = if self.screen_lock.visible() {
                "Sun Shell".into()
            } else {
                format!("{} · Sun Shell", tab_title(&self.tabs[i]))
            };
            let builder = egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size([880., 560.])
                .with_min_inner_size([360., 240.]);
            let mut action = terminal_bar::PaneAction::None;
            ctx.show_viewport_immediate(viewport(id), builder, |ui, class| {
                let child = ui.ctx().clone();
                if class != egui::ViewportClass::EmbeddedWindow
                    && child.input(|i| i.viewport().close_requested())
                {
                    if self.screen_lock.visible() {
                        child.send_viewport_cmd(ViewportCommand::CancelClose);
                        child.send_viewport_cmd(ViewportCommand::Minimized(true));
                    } else {
                        action = terminal_bar::PaneAction::Close;
                    }
                    return;
                }
                let mods = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
                if child.input_mut(|i| i.consume_key(mods, egui::Key::Escape)) {
                    self.pause_all();
                }
                if child.input_mut(|i| i.consume_key(mods, egui::Key::P)) {
                    self.lock_app();
                    child.send_viewport_cmd(ViewportCommand::Title("Sun Shell".into()));
                }
                if self.screen_lock.visible() {
                    // 独立终端被锁定时也使用软件主题，避免把终端调色板带到锁屏。
                    let colors = self.software_palette();
                    lock_screen::locked_window(ui, self.screen_lock.setting_up(), &colors);
                    return;
                }
                terminal_colors.apply(ui);
                theme::terminal_background(ui, &TERM_THEMES[terminal_theme_index]);
                self.mcp_pause_banner(ui);
                egui::CentralPanel::no_frame()
                    .frame(Frame::new().fill(terminal_colors.bg_window))
                    .show(ui, |ui| {
                        action = self.terminal_pane(ui, i, child.input(|i| i.focused));
                    });
            });
            self.apply_pane_action(i, action);
            if action == terminal_bar::PaneAction::Close && !self.tabs.iter().any(|t| t.detached) {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moving_a_terminal_preserves_session_and_global_pause() {
        let mut app = super::super::tests::test_app();
        let mut receivers = Vec::new();
        for name in ["one", "two", "three"] {
            let (tx, rx) = mpsc::unbounded_channel();
            app.attach_tab(
                Profile::new(name, name, "me"),
                tx,
                mpsc::unbounded_channel().1,
            );
            receivers.push(rx);
        }
        app.tabs[1].access = Access::Paused;
        let id = app.tabs[1].id;
        app.detach(2);
        app.detach(1);
        assert_eq!(app.active, Some(0));
        app.pause_all();
        super::super::tests::render_at(&mut app, Vec2::new(1200., 820.), vec![]);
        assert!(app.tabs.iter().skip(1).all(|tab| tab.detached));
        for tab in &app.tabs {
            assert!(app
                .check_access("input", &json!({"tab_id":tab.id}))
                .is_err());
        }
        app.close_tab(2);
        assert!(matches!(
            receivers[2].try_recv(),
            Ok(SessionCommand::Disconnect)
        ));
        assert!(receivers[0].try_recv().is_err() && receivers[1].try_recv().is_err());
        app.reattach(1);
        assert!(
            app.active == Some(1) && app.tabs[1].id == id && app.tabs[1].access == Access::Paused
        );
    }
}
