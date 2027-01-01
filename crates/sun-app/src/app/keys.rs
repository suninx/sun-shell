use super::*;
use ssh::keys::{self as local, Identity};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
};

#[derive(Default)]
pub(super) struct KeyPage {
    pub(super) cache: Option<std::io::Result<Vec<Identity>>>,
    draft: Option<Draft>,
    pending: Option<Receiver<Result<(), String>>>,
    message: String,
}
#[derive(Default)]
struct Draft {
    name: String,
    source: Option<PathBuf>,
    old: String,
    pass: String,
    confirm: String,
}

impl SunApp {
    pub(super) fn keychain_page(&mut self, ui: &mut Ui) {
        let Some(dir) = dirs::home_dir().map(|p| p.join(".ssh")) else {
            ui.label("无法定位用户目录");
            return;
        };
        let page = &mut self.keys;
        if let Some(rx) = &page.pending {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                }
                result => {
                    page.pending = None;
                    page.cache = None;
                    page.message = match result {
                        Ok(Ok(())) => "已保存密钥对".into(),
                        Ok(Err(e)) => e,
                        Err(_) => "密钥任务中断".into(),
                    };
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.heading("SSH 密钥");
            if ui.button("刷新").clicked() {
                page.cache = None;
            }
            ui.add_enabled_ui(page.pending.is_none(), |ui| {
                if ui.button("生成 Ed25519").clicked() {
                    page.draft = Some(Draft {
                        name: "id_ed25519".into(),
                        ..Default::default()
                    });
                }
                if ui.button("导入私钥").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_file() {
                        page.draft = Some(Draft {
                            source: Some(path),
                            name: "id_imported".into(),
                            ..Default::default()
                        });
                    }
                }
            });
            if page.pending.is_some() {
                ui.spinner();
            } else {
                ui.label(&page.message);
            }
        });
        ui.weak(dir.display().to_string());
        let mut editor = None;
        match page.cache.get_or_insert_with(|| local::list(&dir)) {
            Err(e) => {
                ui.label(format!("读取失败 · {e}"));
            }
            Ok(keys) => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if keys.is_empty() {
                        ui.label("暂无 OpenSSH 密钥，可生成或导入密钥对。");
                    }
                    for key in keys {
                        ui.separator();
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(&key.name);
                            if ui.button("复制公钥").clicked() {
                                ui.ctx().copy_text(key.public.clone());
                                page.message = "已复制公钥".into();
                            }
                            if let Some(path) = &key.private {
                                ui.menu_button("关联主机", |ui| {
                                    ui.weak("在主机编辑页确认并保存");
                                    let mut link = |mut profile: Profile| {
                                        profile.password = None;
                                        profile.auth = AuthMethod::PrivateKey {
                                            key_path: path.display().to_string(),
                                            passphrase: None,
                                        };
                                        profile.save_secret = false;
                                        let mut form = ProfileEditor::from_profile(&profile);
                                        form.is_new = profile.host.is_empty();
                                        editor = Some(form);
                                    };
                                    if ui.button("新建主机").clicked() {
                                        link(Profile::new("", "", ""));
                                        ui.close();
                                    }
                                    for p in self.store.profiles() {
                                        if ui
                                            .button(format!("{} · {}", p.name, p.display_target()))
                                            .clicked()
                                        {
                                            link(p.clone());
                                            ui.close();
                                        }
                                    }
                                });
                            } else {
                                ui.weak("仅公钥");
                            }
                        });
                        ui.monospace(&key.fingerprint);
                    }
                });
            }
        }
        if let Some(mut draft) = page.draft.take() {
            let mut save = false;
            let mut cancel = false;
            let modal = egui::Modal::new(Id::unique("key_draft")).show(ui.ctx(), |ui| {
                ui.set_width(380.);
                if let Some(path) = &draft.source {
                    ui.heading("导入为 OpenSSH 密钥对");
                    ui.label(path.display().to_string());
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.old)
                            .password(true)
                            .hint_text("原口令（未加密请留空）"),
                    );
                } else {
                    ui.heading("生成 Ed25519 密钥对");
                }
                ui.label("保存到 ~/.ssh，保留源文件和已有密钥");
                ui.add(egui::TextEdit::singleline(&mut draft.name).hint_text("密钥文件名"));
                ui.add(
                    egui::TextEdit::singleline(&mut draft.pass)
                        .password(true)
                        .hint_text("新私钥口令"),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut draft.confirm)
                        .password(true)
                        .hint_text("确认口令"),
                );
                let valid = !draft.pass.is_empty() && draft.pass == draft.confirm;
                if !valid {
                    ui.weak("请填写两次相同的非空口令");
                }
                ui.horizontal(|ui| {
                    cancel = ui.button("取消").clicked();
                    save = ui
                        .add_enabled(valid, egui::Button::new("保存密钥对"))
                        .clicked();
                });
            });
            if save {
                let (tx, rx) = std::sync::mpsc::channel();
                page.pending = Some(rx);
                self.rt.spawn_blocking(move || {
                    let _ = tx.send(local::save_pair(
                        &dir,
                        draft.name.trim(),
                        draft.source.as_deref(),
                        &draft.old,
                        &draft.pass,
                    ));
                });
            } else if !cancel && !modal.should_close() {
                page.draft = Some(draft);
            }
        }
        if let Some(editor) = editor {
            self.open_editor(editor);
        }
    }
}
