use super::*;
use sun_core::snippets::Snippet;

mod library;
use library::{Library, Source};

#[derive(Default)]
pub(super) struct Snippets {
    library: Library,
    loaded: bool,
    query: String,
    edit: Option<(Source, Snippet)>,
    remove: Option<(Source, Uuid)>,
    preview: Option<(Snippet, Uuid)>,
}

impl Snippets {
    fn load(&mut self, store: &ProfileStore) {
        self.library = Library::load(store);
        self.loaded = true;
        self.clear_prompts();
    }

    pub(super) fn clear_prompts(&mut self) {
        self.preview = None;
        self.remove = None;
    }

    pub(super) fn edit_from_launch(
        &mut self,
        store: &ProfileStore,
        launch: &timeline::Launch,
    ) -> Result<(), String> {
        if self.edit.is_some() {
            return Err("请先保存或取消正在编辑的片段".into());
        }
        self.load(store);
        if let Some(error) = &self.library.error {
            return Err(error.clone());
        }
        self.query.clear();
        self.edit = Some((
            Source::Snippet,
            Snippet {
                name: self.library.suggest_name(launch.name()),
                text: launch.command.clone(),
                reason: launch.reason.clone(),
                timeout: launch.timeout,
                ..Default::default()
            },
        ));
        Ok(())
    }
}

fn snippet_editor(ui: &mut Ui, edit: &mut Snippet, is_new: bool) -> (bool, bool) {
    let colors = theme::palette(ui.ctx());
    let mut actions = (false, false);
    management::body(ui, "snippet_editor", |ui| {
        management::heading(
            ui,
            if is_new {
                "新建片段"
            } else {
                "编辑片段"
            },
            "片段加密保存在本机，请勿保存凭据。",
        );
        management::card(ui, |ui| {
            ui.label(theme::medium("片段名称", 12.5, colors.text_dim));
            let input = Frame::new()
                .fill(colors.bg_input)
                .corner_radius(8.0)
                .inner_margin(Margin::symmetric(10, 8));
            ui.visuals_mut().weak_text_color = Some(colors.text_sub);
            ui.add(
                egui::TextEdit::singleline(&mut edit.name)
                    .char_limit(Snippet::MAX_NAME_LEN)
                    .hint_text("输入名称，最多 80 个字符")
                    .frame(input)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(4.0);
            ui.label(theme::medium("说明", 12.5, colors.text_dim));
            ui.add(
                egui::TextEdit::singleline(&mut edit.reason)
                    .char_limit(512)
                    .hint_text("选填，记录命令用途")
                    .frame(input)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(4.);
            ui.label(theme::medium("命令", 12.5, colors.text_dim));
            input.show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 480.).clamp(120., 200.))
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut edit.text)
                                .code_editor()
                                .hint_text("输入单行或多行命令")
                                .frame(Frame::new())
                                .desired_rows(7)
                                .desired_width(f32::INFINITY),
                        );
                    });
            });
            ui.horizontal(|ui| {
                ui.label(theme::medium("后台超时", 12.5, colors.text_dim));
                ui.add(
                    egui::DragValue::new(&mut edit.timeout)
                        .range(1..=3600)
                        .suffix(" 秒"),
                );
                management::caption(ui, "仅用于后台执行，每次运行前选择 SSH 窗口。");
            });
            let valid = !edit.name.trim().is_empty() && !edit.text.trim().is_empty();
            actions = management::dialog_actions(ui, "保存片段", valid);
        });
    });
    actions
}

impl SunApp {
    fn send_snippet(&mut self, item: &Snippet, target: Uuid, execute: bool) -> anyhow::Result<()> {
        let bytes = item.input(execute)?;
        let idx = self
            .active
            .filter(|&i| {
                self.tabs
                    .get(i)
                    .is_some_and(|t| t.id == target && t.status == TabStatus::Connected)
            })
            .ok_or_else(|| anyhow::anyhow!("目标终端已断开或切换，请重新选择"))?;
        if self.tabs[idx].access == Access::Open {
            self.set_access(idx, Access::Paused);
        }
        self.tabs[idx]
            .cmd_tx
            .send(SessionCommand::Input(bytes))
            .map_err(|_| anyhow::anyhow!("终端已关闭"))?;
        self.view = View::Terminal;
        Ok(())
    }

    pub(super) fn snippets_page(&mut self, ui: &mut Ui) {
        let colors = theme::palette(ui.ctx());
        let state = &mut self.snippets;
        if !state.loaded {
            state.load(&self.store);
        }
        let target = self
            .active
            .and_then(|i| self.tabs.get(i))
            .filter(|t| t.status == TabStatus::Connected)
            .map(|t| {
                (
                    t.id,
                    format!(
                        "{} · {} · {}",
                        tab_title(t),
                        t.profile.display_target(),
                        &t.id.to_string()[..8]
                    ),
                )
            });
        let ssh_available = self
            .tabs
            .iter()
            .any(|t| !t.local && t.status == TabStatus::Connected);
        let mut change = None;
        let mut send = None;
        let mut timeline = false;
        management::toolbar(ui, |ui| {
            if state.edit.is_some() {
                ui.label(theme::semibold("代码片段", 13.0, colors.text));
            } else {
                management::search(ui, &mut state.query, "搜索名称、说明或命令");
                if small_button(ui, "重新加载", true).clicked() {
                    state.load(&self.store);
                }
                timeline = small_button(ui, "任务时间线", true).clicked();
            }
            if state.library.error.is_none() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if state.edit.is_none()
                        && state.library.len() > 0
                        && action_button(ui, "新建片段", 96.0, 32.0, ActionKind::Primary).clicked()
                    {
                        state.edit = Some((Source::Snippet, Snippet::default()));
                        state.remove = None;
                    }
                    management::caption(ui, format!("{} 个片段", state.library.len()));
                });
            }
        });
        if let Some((source, edit)) = &mut state.edit {
            let is_new = !state
                .library
                .entries()
                .any(|(kind, s)| kind == *source && s.id == edit.id);
            let (save, cancel) = snippet_editor(ui, edit, is_new);
            if save {
                edit.name = edit.name.trim().into();
                edit.text = edit.text.replace("\r\n", "\n");
                change = Some(((*source, edit.id), Some(edit.clone())));
            } else if cancel {
                state.edit = None;
            }
        } else {
            management::body(ui, "snippets", |ui| {
                for error in state.library.errors() {
                    ui.colored_label(colors.red, error);
                }
                if state.library.len() == 0 {
                    if state.library.error.is_some() {
                        return;
                    }
                    if management::empty(
                        ui,
                        icons::snippets,
                        "还没有代码片段",
                        "保存常用命令，填入当前终端或在 SSH 窗口后台执行",
                        Some("新建片段"),
                    ) {
                        state.edit = Some((Source::Snippet, Snippet::default()));
                    }
                    return;
                }
                let q = state.query.trim().to_lowercase();
                let mut found = false;
                ui.label(theme::semibold("代码片段", 13.0, colors.text));
                if let Some((_, label)) = &target {
                    ui.add(
                        egui::Label::new(theme::medium(
                            format!("当前终端 · {label}"),
                            12.0,
                            colors.text_dim,
                        ))
                        .truncate(),
                    );
                    management::caption(
                        ui,
                        "填入或预览执行会暂停当前终端的 AI 操作。后台执行使用独立 SSH 通道。",
                    );
                } else {
                    management::caption(
                        ui,
                        if ssh_available {
                            "可选择已连接的 SSH 窗口后台执行。"
                        } else {
                            "连接终端后可以填入或预览执行，后台执行需要 SSH 连接。"
                        },
                    );
                }
                ui.add_space(6.0);
                ui.spacing_mut().item_spacing.y = 12.0;
                for (source, s) in state.library.entries() {
                    let key = (source, s.id);
                    if !q.is_empty()
                        && !s.name.to_lowercase().contains(&q)
                        && !s.text.to_lowercase().contains(&q)
                        && !s.reason.to_lowercase().contains(&q)
                    {
                        continue;
                    }
                    found = true;
                    ui.push_id(key, |ui| {
                        let first = s.text.lines().next().unwrap_or_default();
                        let mut preview = elide(first, 120);
                        if s.text.contains('\n') {
                            preview.push_str(" …");
                        }
                        management::entry(
                            ui,
                            icons::snippets,
                            colors.accent,
                            &s.name,
                            RichText::new(preview)
                                .font(FontId::monospace(12.0))
                                .color(colors.text_dim),
                            None,
                            |ui| {
                                if state.remove == Some(key) {
                                    if small_button(ui, "取消", true).clicked() {
                                        state.remove = None;
                                    }
                                    if small_button(ui, "确认删除", true).clicked() {
                                        change = Some((key, None));
                                    }
                                    return;
                                }
                                if pane_icon_button(ui, icons::trash, "删除片段").clicked() {
                                    state.remove = Some(key);
                                }
                                if pane_icon_button(ui, icons::pencil, "编辑片段").clicked() {
                                    state.edit = Some((source, s.clone()));
                                    state.remove = None;
                                }
                                let run = small_button(ui, "后台执行…", ssh_available);
                                if !ssh_available {
                                    run.on_hover_text("请先连接一个 SSH 终端");
                                } else if run
                                    .on_hover_text(format!("选择 SSH 窗口，超时 {} 秒", s.timeout))
                                    .clicked()
                                {
                                    self.launch = Some(timeline::LaunchPrompt::snippet(s));
                                }
                                if let Some((id, _)) = &target {
                                    // 旧模板可能含有不适合直接发送到终端的控制字符。
                                    let interactive = s.supports_input();
                                    if small_button(ui, "预览执行…", interactive).clicked() {
                                        state.preview = Some((s.clone(), *id));
                                    }
                                    let single = interactive && !s.text.contains('\n');
                                    let fill = small_button(ui, "只填入", single);
                                    if !single {
                                        fill.on_hover_text(if interactive {
                                            "多行片段需要确认执行"
                                        } else {
                                            "含控制字符的命令仅支持后台执行"
                                        });
                                    } else if fill.clicked() {
                                        send = Some((s.clone(), *id, false));
                                    }
                                }
                            },
                        );
                    });
                }
                if !found
                    && management::empty(
                        ui,
                        icons::search,
                        "没有匹配的片段",
                        "试试其他名称或命令内容",
                        Some("清空搜索"),
                    )
                {
                    state.query.clear();
                }
            });
        }
        if let Some((key, edit)) = change {
            match state.library.change(&self.store, key, edit) {
                Ok(()) => {
                    state.query.clear();
                    state.remove = None;
                    state.edit = None;
                }
                Err(e) => {
                    self.toast(e.to_string(), true);
                    return;
                }
            }
        }
        if let Some((item, id)) = state.preview.take() {
            if let Some((_, label)) = target.filter(|(tid, _)| *tid == id) {
                let mut cancel = false;
                let modal = management::dialog(ui, "confirm_snippet").show(ui.ctx(), |ui| {
                    ui.set_width(480.0);
                    management::dialog_title(ui, icons::snippets, "在交互终端执行片段？");
                    ui.label(theme::medium(label, 13.0, colors.text_dim));
                    management::caption(ui, "片段会接在当前输入之后发送，并按下回车。");
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            mcp_code_row(ui, &item.text);
                        });
                    let confirm;
                    (confirm, cancel) = management::dialog_actions(ui, "确认执行", true);
                    if confirm {
                        send = Some((item.clone(), id, true));
                    }
                });
                if !cancel && send.is_none() && !modal.should_close() {
                    state.preview = Some((item, id));
                }
            } else {
                self.toast("目标终端已变化，已取消执行", true);
            }
        }
        if timeline {
            self.show_timeline();
        }
        if let Some((item, id, execute)) = send {
            if let Err(e) = self.send_snippet(&item, id, execute) {
                self.toast(e.to_string(), true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_from_timeline_keeps_user_names_metadata_and_unsaved_edits() {
        use crate::app::tests::{click_at, render_at, test_app, text_rect};
        let mut app = test_app();
        app.view = View::Snippets;
        let launch = timeline::Launch {
            task: "检查 · 1234abcd".into(),
            snippet_name: Some("检查".into()),
            reason: "查看状态".into(),
            command: "printf demo".into(),
            timeout: 137,
        };
        app.snippets.edit_from_launch(&app.store, &launch).unwrap();
        let (_, draft) = app.snippets.edit.as_ref().unwrap();
        assert_eq!(draft.name, "检查");
        assert_eq!(draft.text, launch.command);
        assert_eq!(draft.reason, launch.reason);
        assert_eq!(draft.timeout, launch.timeout);
        let size = Vec2::new(980., 640.);
        let editor = render_at(&mut app, size, vec![]);
        let save = text_rect(&editor, "保存片段").unwrap();
        assert!(save.bottom() < size.y, "{save:?}");
        render_at(&mut app, size, click_at(save.center()));
        assert!(app.snippets.edit.is_none());
        app.snippets.edit_from_launch(&app.store, &launch).unwrap();
        let (_, draft) = app.snippets.edit.as_mut().unwrap();
        assert_eq!(draft.name, "检查 副本");
        draft.name = "未保存".into();
        let mcp = timeline::Launch {
            snippet_name: None,
            ..launch
        };
        assert!(app.snippets.edit_from_launch(&app.store, &mcp).is_err());
        assert_eq!(app.snippets.edit.take().unwrap().1.name, "未保存");
        app.snippets.edit_from_launch(&app.store, &mcp).unwrap();
        assert_eq!(app.snippets.edit.unwrap().1.name, "检查 · 1234abcd");
        let saved = app.store.load_snippets().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].name, "检查");
        std::fs::remove_file(app.store.path().with_extension("snippets")).unwrap();
    }

    #[test]
    fn multiline_snippet_requires_preview_and_cancel_sends_nothing() {
        use super::super::tests::{click_at, render, test_app, text_rect};
        let mut app = test_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.attach_tab(
            Profile::new("test", "host", "user"),
            tx,
            mpsc::unbounded_channel().1,
        );
        app.tabs[0].status = TabStatus::Connected;
        app.view = View::Snippets;
        app.snippets.loaded = true;
        app.snippets.library.items.push(Snippet {
            name: "多行测试".into(),
            text: "line one\nline two".into(),
            ..Default::default()
        });
        let shapes = render(&mut app, vec![]);
        render(
            &mut app,
            click_at(text_rect(&shapes, "只填入").unwrap().center()),
        );
        assert!(rx.try_recv().is_err());
        render(
            &mut app,
            click_at(text_rect(&shapes, "预览执行").unwrap().center()),
        );
        let prompt = render(&mut app, vec![]);
        assert!(text_rect(&prompt, "line one\nline two").is_some());
        render(
            &mut app,
            click_at(text_rect(&prompt, "取消").unwrap().center()),
        );
        assert!(app.snippets.preview.is_none());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn snippet_preview_is_bound_to_live_tab_and_pauses_ai() {
        let mut app = super::super::tests::test_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let id = app.attach_tab(
            Profile::new("test", "host", "user"),
            tx,
            mpsc::unbounded_channel().1,
        );
        let s = Snippet {
            name: "one".into(),
            text: "test".into(),
            ..Default::default()
        };
        assert!(app.send_snippet(&s, id, true).is_err());
        app.tabs[0].status = TabStatus::Connected;
        assert!(app.send_snippet(&s, Uuid::new_v4(), true).is_err());
        assert!(rx.try_recv().is_err());
        app.send_snippet(&s, id, false).unwrap();
        assert!(app.tabs[0].access == Access::Paused);
        assert!(matches!(rx.try_recv(),Ok(SessionCommand::Input(data)) if data==b"test"));
    }
}
