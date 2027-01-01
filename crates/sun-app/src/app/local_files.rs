//! 本地目录列表。系统拒绝访问时保留当前路径，允许用户通过原生对话框重新选择。
use super::*;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

pub(super) const UNAVAILABLE: &str = "请先选择可访问的本地文件夹";

pub(super) enum Action {
    Refresh,
    Open(PathBuf),
    Choose,
}

impl SunApp {
    pub(super) fn local_unavailable(&self) -> bool {
        self.sftp_local_error.is_some() && self.sftp_local_entries.is_empty()
    }

    pub(super) fn local_action(&mut self, action: Action) {
        match action {
            Action::Refresh => {}
            Action::Open(path) => self.sftp_local_dir = path,
            Action::Choose => {
                let mut dialog = rfd::FileDialog::new().set_title("选择本地文件夹");
                if self.sftp_local_dir.is_dir() {
                    dialog = dialog.set_directory(&self.sftp_local_dir);
                } else if let Some(parent) = self.sftp_local_dir.parent() {
                    dialog = dialog.set_directory(parent);
                }
                let Some(path) = dialog.pick_folder() else {
                    return;
                };
                self.sftp_local_dir = path;
            }
        }
        // 通过系统选择器授予访问权限后，即使路径不变也需要重新读取。
        self.refresh_local();
    }

    pub(super) fn refresh_local(&mut self) {
        self.sftp_local_selected.set(None);
        self.sftp_local_entries.clear();
        self.sftp_local_error =
            read_local_dir(&self.sftp_local_dir, &mut self.sftp_local_entries).err();
        // 出错后等用户主动重试，避免每帧访问受保护目录。
        self.sftp_local_loaded = true;
    }
}

/// 保留能读出的条目。列表按用户选中的列排序，读取时无需再次排序。
fn read_local_dir(dir: &Path, out: &mut Vec<LocalEntry>) -> io::Result<()> {
    let mut first_error = None;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            // 列举期间文件已被移走。
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => {
                first_error.get_or_insert(err);
                continue;
            }
        };
        let name = entry.file_name();
        let is_dir = meta.is_dir();
        out.push(LocalEntry {
            transferable: (meta.is_file() || is_dir)
                && name.to_str().is_some_and(sftp::transfer_name),
            name: name.to_string_lossy().into_owned(),
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
            modified: meta.modified().ok(),
        });
    }
    first_error.map_or(Ok(()), Err)
}

pub(super) fn empty_view(ui: &mut Ui, error: Option<&io::Error>) -> Option<Action> {
    let colors = theme::palette(ui.ctx());
    let mut action = None;
    ui.with_layout(Layout::top_down(Align::Center), |ui| {
        let Some(error) = error else {
            ui.add_space(18.);
            ui.label(theme::medium("空目录", 12., colors.text_faint));
            return;
        };
        let denied = error.kind() == ErrorKind::PermissionDenied;
        ui.spacing_mut().item_spacing.y = 6.;
        ui.add_space(((ui.available_height() - 154.) * 0.36).max(0.));
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.), Sense::hover());
        let title = if denied {
            icons::lock(ui.painter(), rect, colors.amber);
            "无权读取此文件夹"
        } else {
            icons::folder(ui.painter(), rect, colors.text_sub);
            "无法读取本地文件夹"
        };
        ui.label(theme::semibold(title, 15., colors.text))
            .on_hover_text(error.to_string());
        if cfg!(target_os = "macos") && denied {
            ui.label(theme::medium(
                "请在系统对话框中重新选择此文件夹。",
                12.5,
                colors.text_dim,
            ));
            ui.label(theme::medium(
                "若仍无法访问，请检查「隐私与安全性」中的「文件与文件夹」。",
                12.,
                colors.text_sub,
            ));
        } else {
            ui.label(theme::medium(error.to_string(), 12.5, colors.text_dim));
        }
        ui.add_space(6.);
        ui.allocate_ui_with_layout(
            Vec2::new(196., 32.),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.;
                if action_button(ui, "选择文件夹…", 116., 32., ActionKind::Primary).clicked()
                {
                    action = Some(Action::Choose);
                }
                if action_button(ui, "重试", 72., 32., ActionKind::Muted).clicked() {
                    action = Some(Action::Refresh);
                }
            },
        );
    });
    action
}
