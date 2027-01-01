use super::timeline::Launch;
use super::*;
use sun_core::templates::TaskTemplate;

#[derive(Default)]
pub(super) struct Templates {
    pub open: bool,
    list: Vec<TaskTemplate>,
    error: Option<String>,
    edit: Option<TaskTemplate>,
    remove: Option<Uuid>,
    run: Option<Uuid>,
    target: Option<Uuid>,
}

impl Templates {
    pub fn load(&mut self, store: &ProfileStore) {
        *self = Self {
            open: true,
            ..Default::default()
        };
        match store.load_templates() {
            Ok(items) => self.list = items,
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub fn edit_from_launch(&mut self, store: &ProfileStore, launch: &Launch) {
        self.load(store);
        self.edit = Some(TaskTemplate {
            name: launch.task.chars().take(80).collect(),
            command: launch.command.clone(),
            reason: launch.reason.clone(),
            timeout: launch.timeout,
            ..Default::default()
        });
    }

    fn select(&mut self, id: Uuid) {
        self.run = Some(id);
        self.target = None;
        self.edit = None;
        self.remove = None;
    }
    fn prepare(&self, tabs: &[Tab]) -> Result<Launch, String> {
        let id = self.target.ok_or("请选择目标窗口")?;
        let t = self
            .list
            .iter()
            .find(|t| Some(t.id) == self.run)
            .ok_or("模板不存在")?;
        t.validate().map_err(|e| e.to_string())?;
        let tab = tabs
            .iter()
            .find(|tab| !tab.local && tab.id == id && tab.status == TabStatus::Connected)
            .ok_or("目标窗口已断开，请重新选择")?;
        if tab.access != Access::Open {
            return Err("目标窗口未允许 AI 操作".into());
        }
        Ok(Launch {
            tab: id,
            command: t.command.clone(),
            reason: t.reason.clone(),
            timeout: t.timeout,
            task: format!(
                "{} · {}",
                t.name,
                Uuid::new_v4()
                    .simple()
                    .to_string()
                    .chars()
                    .take(8)
                    .collect::<String>()
            ),
        })
    }
}

impl SunApp {
    pub(super) fn templates_ui(&mut self, ui: &mut Ui) {
        let colors = theme::palette(ui.ctx());
        let state = &mut self.templates;
        let mut change = None;
        let mut preview = false;
        Frame::new().inner_margin(16.).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("← 返回工作区").clicked() {
                    state.open = false;
                }
                ui.heading("任务模板");
                if ui.button("重新加载").clicked() {
                    state.load(&self.store);
                }
                if state.error.is_none() && ui.button("新建模板").clicked() {
                    state.edit = Some(TaskTemplate::default());
                    state.run = None;
                    state.remove = None;
                }
            });
            if let Some(e) = &state.error {
                ui.colored_label(colors.red, e);
                return;
            }
            ui.weak("模板加密保存在本机。每次执行须选定窗口。请勿填写凭据。");
            egui::ScrollArea::vertical()
                .id_salt("templates")
                .show(ui, |ui| {
                    if let Some(edit) = &mut state.edit {
                        ui.separator();
                        ui.label("名称");
                        ui.add(
                            egui::TextEdit::singleline(&mut edit.name)
                                .char_limit(80)
                                .desired_width(400.),
                        );
                        ui.label("说明");
                        ui.add(
                            egui::TextEdit::singleline(&mut edit.reason)
                                .char_limit(512)
                                .desired_width(f32::INFINITY),
                        );
                        ui.label("独立 SSH 命令");
                        ui.add(
                            egui::TextEdit::multiline(&mut edit.command)
                                .code_editor()
                                .desired_rows(5)
                                .desired_width(f32::INFINITY),
                        );
                        let mut cancel = false;
                        ui.horizontal_wrapped(|ui| {
                            ui.label("超时");
                            ui.add(
                                egui::DragValue::new(&mut edit.timeout)
                                    .range(1..=3600)
                                    .suffix(" 秒"),
                            );
                            if ui.button("保存模板").clicked() {
                                edit.name = edit.name.trim().to_owned();
                                change = Some((edit.id, Some(edit.clone())));
                            }
                            cancel = ui.button("取消编辑").clicked();
                        });
                        if cancel {
                            state.edit = None;
                        }
                        return;
                    }
                    if state.list.is_empty() {
                        ui.label("还没有模板。可新建，也可从时间线中的独立命令保存。");
                    }
                    let mut selected = None;
                    for t in &state.list {
                        ui.push_id(t.id, |ui| {
                            ui.add_space(10.);
                            ui.separator();
                            ui.horizontal_wrapped(|ui| {
                                ui.strong(&t.name);
                                ui.weak(format!("超时 {} 秒", t.timeout));
                                if ui.button("选择目标…").clicked() {
                                    selected = Some(t.id);
                                }
                                if ui.button("编辑").clicked() {
                                    state.edit = Some(t.clone());
                                    state.run = None;
                                    state.remove = None;
                                }
                                if ui.button("删除…").clicked() {
                                    state.remove = Some(t.id);
                                    state.run = None;
                                }
                            });
                            if !t.reason.is_empty() {
                                ui.label(&t.reason);
                            }
                            ui.monospace(single_line_preview(&t.command, 96));
                            if state.remove == Some(t.id) {
                                ui.horizontal_wrapped(|ui| {
                                    ui.colored_label(colors.amber, "确认删除此模板？");
                                    if ui.button("确认删除").clicked() {
                                        change = Some((t.id, None));
                                    }
                                    if ui.button("保留").clicked() {
                                        state.remove = None;
                                    }
                                });
                            }
                            if state.run == Some(t.id) {
                                let mut count = 0;
                                for (i, tab) in
                                    self.tabs.iter().enumerate().filter(|(_, t)| {
                                        !t.local && t.status == TabStatus::Connected
                                    })
                                {
                                    count += 1;
                                    let label = format!(
                                        "窗口 {} · {} · {}",
                                        i + 1,
                                        tab_title(tab),
                                        tab.profile.display_target()
                                    );
                                    ui.radio_value(&mut state.target, Some(tab.id), label);
                                }
                                if count == 0 {
                                    ui.label("请先打开一个 SSH 终端。");
                                }
                                ui.horizontal(|ui| {
                                    preview = ui
                                        .add_enabled(
                                            state.target.is_some(),
                                            egui::Button::new("预览并确认…"),
                                        )
                                        .clicked();
                                    if ui.button("取消").clicked() {
                                        state.run = None;
                                        state.target = None;
                                    }
                                });
                            }
                        });
                    }
                    if let Some(id) = selected {
                        state.select(id);
                    }
                });
        });
        if let Some((id, item)) = change {
            match self.store.change_template(&state.list, id, item) {
                Ok(items) => {
                    state.list = items;
                    state.remove = None;
                    state.edit = None;
                    state.run = None;
                    state.target = None;
                    self.toast("模板已更新", false);
                }
                Err(e) => self.toast(e.to_string(), true),
            }
        } else if preview {
            let result = state.prepare(&self.tabs);
            state.target = None;
            match result {
                Ok(launch) => self.launch = Some(launch),
                Err(e) => self.toast(e, true),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_run_needs_an_explicit_live_target_and_confirmation() {
        let mut app = super::super::tests::test_app();
        let item = TaskTemplate {
            name: "demo".into(),
            command: "printf demo".into(),
            ..Default::default()
        };
        let id = item.id;
        app.templates.list.push(item);
        app.templates.open = true;
        app.attach_tab(
            Profile::new("sample", "demo", "demo"),
            mpsc::unbounded_channel().0,
            mpsc::unbounded_channel().1,
        );
        let tab = app.tabs[0].id;
        app.tabs[0].status = TabStatus::Connected;
        app.templates.select(id);
        assert!(app.templates.prepare(&app.tabs).is_err());
        app.templates.target = Some(tab);
        let preview = app.templates.prepare(&app.tabs).unwrap();
        assert_eq!(preview.tab, tab);
        assert_eq!(preview.command, "printf demo");
        app.launch = Some(preview);
        app.view = View::Workspace;
        super::super::tests::test_frame(&mut app);
        assert!(app.jobs.is_empty());
        app.templates.select(id);
        assert!(app.templates.target.is_none());
        app.templates.target = Some(tab);
        app.set_access(0, Access::Paused);
        assert!(app.templates.prepare(&app.tabs).is_err());
        app.close_tab(0);
        assert!(app.templates.prepare(&app.tabs).is_err());
    }
}
