use super::*;
use sun_core::snippets::Snippet;

enum Target {
    Choose(Option<Uuid>),
    Original(Uuid),
}

pub(in crate::app) struct LaunchPrompt {
    launch: Launch,
    target: Target,
}

impl LaunchPrompt {
    pub(in crate::app) fn snippet(item: &Snippet) -> Self {
        Self {
            launch: Launch {
                command: item.text.clone(),
                task: format!("{} · {}", item.name, &Uuid::new_v4().to_string()[..8]),
                snippet_name: Some(item.name.clone()),
                reason: item.reason.clone(),
                timeout: item.timeout,
            },
            target: Target::Choose(None),
        }
    }

    pub(super) fn repeat(task: &jobs::CommandTask) -> Self {
        Self {
            launch: task.launch.clone(),
            target: Target::Original(task.tab),
        }
    }

    fn selected(&self) -> Option<Uuid> {
        match self.target {
            Target::Choose(id) => id,
            Target::Original(id) => Some(id),
        }
    }
}

fn window_label(index: usize, tab: &Tab) -> String {
    let kind = if tab.detached {
        "独立窗口"
    } else {
        "窗口"
    };
    format!(
        "{kind} {} · {} · {} · {}",
        index + 1,
        tab_title(tab),
        tab.profile.display_target(),
        &tab.id.to_string()[..8]
    )
}

impl SunApp {
    // 每次确认时按窗口 ID 重新检查，不能回退到当前活动窗口。
    fn launch_args(&self, prompt: &LaunchPrompt) -> Result<Value, String> {
        let id = prompt.selected().ok_or("请选择目标窗口")?;
        let tab = self
            .tabs
            .iter()
            .find(|tab| tab.id == id && !tab.local && tab.status == TabStatus::Connected)
            .ok_or("目标 SSH 窗口已关闭或断开")?;
        let args = prompt.launch.args(tab.id);
        self.check_access("exec_command", &args)?;
        self.mcp_settings.check_tool_allowed("exec_command")?;
        self.host_decision("exec_command", &args)?;
        Ok(args)
    }

    pub(in crate::app) fn launch_modal(&mut self, ctx: &egui::Context) {
        let Some(mut prompt) = self.launch.take() else {
            return;
        };
        if prompt.selected().is_some_and(|id| {
            !self
                .tabs
                .iter()
                .any(|t| t.id == id && !t.local && t.status == TabStatus::Connected)
        }) {
            self.toast("目标 SSH 窗口已关闭或断开，未执行", true);
            return;
        }
        let colors = theme::palette(ctx);
        let mut action = (false, false);
        let modal = egui::Modal::new(Id::unique("confirm_job"))
            .frame(Frame::window(&ctx.global_style()))
            .show(ctx, |ui| {
                ui.set_width(520.);
                management::dialog_title(ui, icons::snippets, "后台执行");
                let launch = &prompt.launch;
                ui.add(
                    egui::Label::new(theme::semibold(launch.name(), 13., colors.text)).truncate(),
                );
                management::caption(
                    ui,
                    format!(
                        "独立 SSH 通道 · 超时 {} 秒 · 输出在 MCP 时间线查看",
                        launch.timeout
                    ),
                );
                ui.add_space(4.);
                egui::ScrollArea::vertical()
                    .id_salt(("launch_command", &launch.task))
                    .max_height(200.)
                    .show(ui, |ui| {
                        if !launch.reason.is_empty() {
                            management::caption(ui, &launch.reason);
                        }
                        mcp_code_row(ui, &launch.command);
                    });
                ui.add_space(10.);
                match &mut prompt.target {
                    Target::Choose(target) => {
                        ui.label(theme::medium("选择 SSH 窗口", 13., colors.text));
                        egui::ScrollArea::vertical()
                            .id_salt("launch_targets")
                            .max_height(144.)
                            .show(ui, |ui| {
                                let mut count = 0;
                                for (index, tab) in
                                    self.tabs.iter().enumerate().filter(|(_, t)| {
                                        !t.local && t.status == TabStatus::Connected
                                    })
                                {
                                    count += 1;
                                    ui.push_id(tab.id, |ui| {
                                        ui.radio_value(
                                            target,
                                            Some(tab.id),
                                            window_label(index, tab),
                                        );
                                    });
                                }
                                if count == 0 {
                                    management::caption(ui, "请先连接 SSH 终端。");
                                }
                            });
                    }
                    Target::Original(id) => {
                        if let Some((idx, tab)) =
                            self.tabs.iter().enumerate().find(|(_, t)| t.id == *id)
                        {
                            ui.label(theme::medium("在原窗口重新执行", 13., colors.text));
                            ui.add(egui::Label::new(window_label(idx, tab)).truncate());
                        }
                    }
                }
                let args = self.launch_args(&prompt);
                if let Err(reason) = &args {
                    if prompt.selected().is_some() {
                        ui.colored_label(colors.amber, reason);
                    }
                }
                action = management::dialog_actions(ui, "确认执行", args.is_ok());
            });
        if action.0 {
            match self
                .launch_args(&prompt)
                .and_then(|args| self.start_job(&args, 0, "本地确认", prompt.launch.snippet_name))
            {
                Ok(_) => {
                    self.show_timeline();
                    self.toast("后台任务已启动", false);
                }
                Err(e) => self.toast(e, true),
            }
        } else if !action.1 && !modal.should_close() {
            self.launch = Some(prompt);
        }
    }

    pub(in crate::app) fn cancel_job_modal(&mut self, ctx: &egui::Context) {
        let Some(id) = self.cancel_job.take() else {
            return;
        };
        let Some(task) = self.jobs.iter_mut().find(|j| j.id == id && j.job.running()) else {
            self.toast("任务已结束", false);
            return;
        };
        let colors = theme::palette(ctx);
        let mut stop = false;
        let mut keep = false;
        let modal = egui::Modal::new(Id::unique("cancel_job"))
            .frame(Frame::window(&ctx.global_style()))
            .show(ctx, |ui| {
                ui.set_width(480.);
                management::dialog_title(ui, icons::stop, "取消后台任务？");
                ui.add(
                    egui::Label::new(theme::semibold(&task.launch.task, 13., colors.text))
                        .truncate(),
                );
                ui.add(
                    egui::Label::new(format!("{} · {}", task.target, &task.tab.to_string()[..8]))
                        .truncate(),
                );
                egui::ScrollArea::vertical()
                    .id_salt(id)
                    .max_height(200.)
                    .show(ui, |ui| mcp_code_row(ui, &task.launch.command));
                ui.add_space(6.);
                management::caption(
                    ui,
                    "将请求远端终止这条命令并关闭执行通道。远端进程可能继续运行。",
                );
                ui.add_space(10.);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    stop =
                        action_button(ui, "确认取消任务", 116., 34., ActionKind::Primary).clicked();
                    keep = action_button(ui, "继续运行", 88., 34., ActionKind::Outline).clicked();
                });
            });
        if stop {
            if task.job.running() {
                task.job.cancel();
            }
        } else if !keep && !modal.should_close() {
            self.cancel_job = Some(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click_at, render_at, test_app, text_rect};
    use sun_core::mcp::{HostPolicy, PolicyMode};

    fn demo() -> Snippet {
        Snippet {
            name: "检查".into(),
            text: "printf demo".into(),
            reason: "用途".into(),
            timeout: 112,
            ..Default::default()
        }
    }

    fn same_host_windows() -> SunApp {
        let mut app = test_app();
        let profile = Profile::new("同名", "demo", "user");
        for _ in 0..2 {
            app.attach_tab(
                profile.clone(),
                mpsc::unbounded_channel().0,
                mpsc::unbounded_channel().1,
            );
        }
        for t in &mut app.tabs {
            t.status = TabStatus::Connected;
        }
        app
    }

    #[test]
    fn every_launch_requires_an_explicit_live_ssh_window_and_current_permissions() {
        let mut app = same_host_windows();
        let mut prompt = LaunchPrompt::snippet(&demo());
        assert!(app.launch_args(&prompt).is_err());
        let first = app.tabs[0].id;
        prompt.target = Target::Choose(Some(first));
        let args = app.launch_args(&prompt).unwrap();
        assert_eq!(args["tab_id"], first.to_string());
        assert_eq!(args["reason"], "用途");
        assert_eq!(args["command"], "printf demo");
        assert_eq!(args["timeout_secs"], 112);
        let second = LaunchPrompt::snippet(&demo());
        assert!(second.selected().is_none());
        assert_ne!(second.launch.task, prompt.launch.task);
        assert_eq!(second.launch.name(), "检查");
        assert_eq!(second.launch.name(), prompt.launch.name());
        app.set_access(0, Access::Paused);
        assert!(app.launch_args(&prompt).is_err());
        app.set_access(0, Access::Revoked);
        assert!(app.launch_args(&prompt).is_err());
        app.set_access(0, Access::Open);
        app.mcp_paused = true;
        assert!(app.launch_args(&prompt).is_err());
        app.mcp_paused = false;
        app.mcp_settings
            .disabled_tools
            .insert("exec_command".into());
        assert!(app.launch_args(&prompt).is_err());
        app.mcp_settings.disabled_tools.clear();
        app.mcp_settings.host_policies.insert(
            app.tabs[0].profile.id.clone(),
            HostPolicy {
                mode: PolicyMode::Deny,
                ..Default::default()
            },
        );
        assert!(app.launch_args(&prompt).is_err());
        app.mcp_settings.host_policies.clear();
        app.tabs[0].local = true;
        assert!(app.launch_args(&prompt).is_err());
        app.tabs[0].local = false;
        app.tabs[0].status = TabStatus::Connecting;
        assert!(app.launch_args(&prompt).is_err());
        app.close_tab(0);
        assert!(app.launch_args(&prompt).is_err());
        prompt.target = Target::Original(first);
        assert!(app.launch_args(&prompt).is_err());
        assert!(app.jobs.is_empty());
    }

    #[test]
    fn snippet_dialog_selects_by_id_cancels_and_clears_on_lock() {
        let mut app = same_host_windows();
        app.view = View::Snippets;
        let item = demo();
        app.store.save_snippets(&[], &[item]).unwrap();
        let size = Vec2::new(980., 640.);
        let list = render_at(&mut app, size, vec![]);
        let run = text_rect(&list, "后台执行…").unwrap();
        assert!(run.right() < size.x - 16.);
        render_at(&mut app, size, click_at(run.center()));
        let prompt = render_at(&mut app, size, vec![]);
        assert!(app.launch.as_ref().unwrap().selected().is_none());
        let confirm = text_rect(&prompt, "确认执行").unwrap();
        assert!(confirm.bottom() < size.y);
        render_at(&mut app, size, click_at(confirm.center()));
        assert!(app.launch.as_ref().unwrap().selected().is_none());
        let first = text_rect(&prompt, "窗口 1").unwrap();
        render_at(&mut app, size, click_at(first.center()));
        assert_eq!(
            app.launch.as_ref().unwrap().selected(),
            Some(app.tabs[0].id)
        );
        assert!(app.jobs.is_empty());
        render_at(
            &mut app,
            size,
            click_at(text_rect(&prompt, "取消").unwrap().center()),
        );
        assert!(app.launch.is_none() && app.jobs.is_empty());
        app.launch = Some(LaunchPrompt::snippet(&demo()));
        app.cancel_job = Some(Uuid::new_v4());
        app.lock_app();
        assert!(app.launch.is_none() && app.cancel_job.is_none());
        std::fs::remove_file(app.store.path().with_extension("snippets")).unwrap();
    }
}
