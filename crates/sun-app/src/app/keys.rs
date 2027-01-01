use super::*;
use crate::profile_editor::text_field;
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
}
#[derive(Default)]
struct Draft {
    name: String,
    source: Option<PathBuf>,
    old: String,
    pass: String,
    confirm: String,
}

fn link_menu(ui: &mut Ui, path: &std::path::Path, profiles: &[Profile]) -> Option<ProfileEditor> {
    let button = small_button(ui, "关联主机", true);
    let mut editor = None;
    egui::Popup::menu(&button).gap(4.0).width(300.0).show(|ui| {
        management::caption(ui, "在主机编辑页确认并保存");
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
        egui::ScrollArea::vertical()
            .max_height(240.0)
            .show(ui, |ui| {
                for p in profiles {
                    let label = format!("{} · {}", p.name, p.display_target());
                    if ui.add(egui::Button::new(label).truncate()).clicked() {
                        link(p.clone());
                        ui.close();
                    }
                }
            });
    });
    editor
}

impl SunApp {
    pub(super) fn keychain_page(&mut self, ui: &mut Ui) {
        let colors = theme::palette(ui.ctx());
        let Some(dir) = dirs::home_dir().map(|p| p.join(".ssh")) else {
            management::empty(
                ui,
                icons::key,
                "无法定位用户目录",
                "请检查当前用户的主目录设置",
                None,
            );
            return;
        };
        let page = &mut self.keys;
        let mut notice = None;
        if let Some(rx) = &page.pending {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                }
                result => {
                    page.pending = None;
                    page.cache = None;
                    notice = Some(match result {
                        Ok(Ok(())) => ("已保存密钥对".into(), false),
                        Ok(Err(e)) => (e, true),
                        Err(_) => ("密钥任务中断".into(), true),
                    });
                }
            }
        }
        let busy = page.pending.is_some();
        management::toolbar(ui, |ui| {
            if small_button(ui, "刷新", true).clicked() {
                page.cache = None;
            }
            if let Ok(keys) = page.cache.get_or_insert_with(|| local::list(&dir)) {
                management::caption(ui, format!("{} 把密钥", keys.len()));
            }
            if busy {
                ui.spinner();
                management::caption(ui, "正在保存密钥对…");
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let kind = if busy {
                    ActionKind::Disabled
                } else {
                    ActionKind::Primary
                };
                if action_button(ui, "生成 Ed25519", 118.0, 32.0, kind).clicked() && !busy {
                    page.draft = Some(Draft {
                        name: "id_ed25519".into(),
                        ..Default::default()
                    });
                }
                if small_button(ui, "导入私钥", !busy).clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_file() {
                        page.draft = Some(Draft {
                            source: Some(path),
                            name: "id_imported".into(),
                            ..Default::default()
                        });
                    }
                }
            });
        });
        let mut editor = None;
        management::body(ui, "keychain_list", |ui| {
            management::heading(
                ui,
                "SSH 密钥",
                format!(
                    "{} 下的 OpenSSH 密钥 · 可关联到新建或已有主机",
                    dir.display()
                ),
            );
            let keys = match &page.cache {
                Some(Ok(keys)) => keys,
                Some(Err(e)) => {
                    ui.colored_label(colors.red, format!("读取失败 · {e}"));
                    return;
                }
                None => return,
            };
            if keys.is_empty() {
                management::empty(
                    ui,
                    icons::key,
                    "还没有 SSH 密钥",
                    "点击「生成 Ed25519」创建密钥对，或导入已有私钥",
                    None,
                );
            }
            management::grid(ui, keys, |ui, key| {
                ui.push_id(&key.name, |ui| {
                    let (kind, color) = if key.private.is_some() {
                        ("密钥对", colors.accent)
                    } else {
                        (
                            "仅公钥",
                            if colors.dark {
                                colors.border_strong
                            } else {
                                colors.text_sub
                            },
                        )
                    };
                    let algorithm = key.public.split_whitespace().next().unwrap_or_default();
                    management::entry(
                        ui,
                        icons::key,
                        color,
                        &key.name,
                        theme::medium(format!("{kind} · {algorithm}"), 11.5, colors.text_sub),
                        Some(&key.fingerprint),
                        |ui| {
                            if let Some(path) = &key.private {
                                if let Some(form) = link_menu(ui, path, self.store.profiles()) {
                                    editor = Some(form);
                                }
                            }
                            if small_button(ui, "复制公钥", true).clicked() {
                                ui.ctx().copy_text(key.public.clone());
                                notice = Some(("已复制公钥".into(), false));
                            }
                        },
                    );
                });
            });
        });
        if let Some(mut draft) = page.draft.take() {
            let mut save = false;
            let mut cancel = false;
            let modal = management::dialog(ui, "key_draft").show(ui.ctx(), |ui| {
                ui.set_width(400.0);
                let title = if draft.source.is_some() {
                    "导入为 OpenSSH 密钥对"
                } else {
                    "生成 Ed25519 密钥对"
                };
                management::dialog_title(ui, icons::key, title);
                management::caption(ui, "保存到 ~/.ssh，保留源文件和已有密钥");
                ui.add_space(6.0);
                let width = ui.available_width();
                ui.visuals_mut().weak_text_color = Some(colors.text_sub);
                if let Some(path) = &draft.source {
                    ui.add(
                        egui::Label::new(theme::medium(
                            path.display().to_string(),
                            12.0,
                            colors.text_dim,
                        ))
                        .truncate(),
                    );
                    text_field(
                        ui,
                        Some(icons::lock),
                        &mut draft.old,
                        "原口令（未加密请留空）",
                        true,
                        width,
                        36.0,
                    );
                }
                text_field(
                    ui,
                    Some(icons::key),
                    &mut draft.name,
                    "密钥文件名",
                    false,
                    width,
                    36.0,
                );
                text_field(
                    ui,
                    Some(icons::lock),
                    &mut draft.pass,
                    "新私钥口令",
                    true,
                    width,
                    36.0,
                );
                text_field(
                    ui,
                    Some(icons::lock),
                    &mut draft.confirm,
                    "确认口令",
                    true,
                    width,
                    36.0,
                );
                let valid = !draft.pass.is_empty() && draft.pass == draft.confirm;
                management::caption(
                    ui,
                    if !draft.confirm.is_empty() && !valid {
                        "两次输入的口令不一致"
                    } else {
                        "请设置非空口令并妥善保管，私钥将加密保存"
                    },
                );
                (save, cancel) = management::dialog_actions(
                    ui,
                    "保存密钥对",
                    valid && !draft.name.trim().is_empty(),
                );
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
        if let Some((message, error)) = notice {
            self.toast(message, error);
        }
        if let Some(editor) = editor {
            self.open_editor(editor);
        }
    }
}
