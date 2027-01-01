use super::*;
use sun_core::snippets::Snippet;

#[derive(Default)]
pub(super) struct Snippets {
    items: Vec<Snippet>,
    loaded: bool,
    error: Option<String>,
    query: String,
    edit: Option<Snippet>,
    remove: Option<Uuid>,
    preview: Option<(Snippet, Uuid)>,
}

impl Snippets {
    fn load(&mut self, store: &ProfileStore) {
        *self = Self {
            loaded: true,
            ..Default::default()
        };
        match store.load_snippets() {
            Ok(items) => self.items = items,
            Err(e) => self.error = Some(e.to_string()),
        }
    }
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
        let mut change = None;
        let mut send = None;
        Frame::new().inner_margin(18.).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("代码片段");
                ui.add(
                    egui::TextEdit::singleline(&mut state.query)
                        .hint_text("搜索名称或内容")
                        .desired_width(220.),
                );
                if ui.button("重新加载").clicked() {
                    state.load(&self.store);
                }
                if state.error.is_none() && ui.button("新建片段").clicked() {
                    state.edit = Some(Snippet::default());
                    state.remove = None;
                }
            });
            if let Some(e) = &state.error {
                ui.colored_label(Palette::RED, e);
                return;
            }
            ui.add_space(8.);
            if let Some((_, label)) = &target {
                ui.label(format!("当前终端 · {label}"));
            } else {
                ui.weak("请先连接并选中一个终端标签，再返回此页发送片段。");
            }
            ui.weak("片段加密保存在本机。发送将暂停此终端的 AI 操作。请勿保存凭据。");
            egui::ScrollArea::vertical()
                .id_salt("snippets")
                .show(ui, |ui| {
                    if let Some(edit) = &mut state.edit {
                        ui.separator();
                        ui.label("片段名称");
                        ui.add(
                            egui::TextEdit::singleline(&mut edit.name)
                                .char_limit(80)
                                .desired_width(360.),
                        );
                        ui.label("终端输入");
                        ui.add(
                            egui::TextEdit::multiline(&mut edit.text)
                                .code_editor()
                                .desired_rows(6)
                                .desired_width(f32::INFINITY),
                        );
                        let mut cancel = false;
                        ui.horizontal(|ui| {
                            if ui.button("保存片段").clicked() {
                                edit.name = edit.name.trim().into();
                                edit.text = edit.text.replace("\r\n", "\n");
                                change = Some((edit.id, Some(edit.clone())));
                            }
                            cancel = ui.button("取消").clicked();
                        });
                        if cancel {
                            state.edit = None;
                        }
                        return;
                    }
                    let q = state.query.trim().to_lowercase();
                    let mut found = false;
                    for s in &state.items {
                        if !s.name.to_lowercase().contains(&q)
                            && !s.text.to_lowercase().contains(&q)
                        {
                            continue;
                        }
                        found = true;
                        ui.push_id(s.id, |ui| {
                            ui.add_space(10.);
                            ui.separator();
                            ui.horizontal_wrapped(|ui| {
                                ui.strong(&s.name);
                                if let Some((id, _)) = &target {
                                    if ui
                                        .add_enabled(
                                            !s.text.contains('\n'),
                                            egui::Button::new("只填入"),
                                        )
                                        .on_disabled_hover_text("多行片段需要确认执行")
                                        .clicked()
                                    {
                                        send = Some((s.clone(), *id, false));
                                    }
                                    if ui.button("预览执行…").clicked() {
                                        state.preview = Some((s.clone(), *id));
                                    }
                                }
                                if ui.button("编辑").clicked() {
                                    state.edit = Some(s.clone());
                                    state.remove = None;
                                }
                                if state.remove == Some(s.id) {
                                    if ui.button("确认删除").clicked() {
                                        change = Some((s.id, None));
                                    }
                                    if ui.button("取消").clicked() {
                                        state.remove = None;
                                    }
                                } else if ui.button("删除").clicked() {
                                    state.remove = Some(s.id);
                                }
                            });
                            ui.monospace(elide(s.text.lines().next().unwrap_or_default(), 90));
                        });
                    }
                    if !found {
                        ui.label("没有匹配的片段，可点击「新建片段」添加。");
                    }
                });
        });
        if let Some((id, edit)) = change {
            let mut items = state.items.clone();
            if let Some(s) = edit {
                if let Some(old) = items.iter_mut().find(|x| x.id == id) {
                    *old = s;
                } else {
                    items.push(s);
                }
            } else {
                items.retain(|x| x.id != id);
            }
            match self.store.save_snippets(&state.items, &items) {
                Ok(()) => {
                    state.items = items;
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
                let modal = egui::Modal::new(Id::unique("confirm_snippet")).show(ui.ctx(), |ui| {
                    ui.set_width(430.);
                    ui.heading("在交互终端执行片段？");
                    ui.label(label);
                    ui.weak("会接在当前输入之后发送，并按下回车。");
                    egui::ScrollArea::vertical()
                        .max_height(240.)
                        .show(ui, |ui| {
                            ui.monospace(&item.text);
                        });
                    ui.horizontal(|ui| {
                        cancel = ui.button("取消").clicked();
                        if ui.button("确认执行").clicked() {
                            send = Some((item.clone(), id, true));
                        }
                    });
                });
                if !cancel && send.is_none() && !modal.should_close() {
                    state.preview = Some((item, id));
                }
            } else {
                self.toast("目标终端已变化，已取消执行", true);
            }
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
