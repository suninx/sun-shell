//! 工具栏、右键和跨窗格拖放共用同一组选中路径。后台刷新可能改变行号。
use super::*;
use std::path::{Path, PathBuf};

pub(super) struct Panes<'a> {
    pub session: Option<Uuid>,
    pub press: Option<(Pos2, egui::Modifiers)>,
    pub local: &'a Path,
    pub files: &'a [LocalEntry],
    pub remote: Option<&'a RemoteSnapshot>,
    pub local_order: Vec<usize>,
    pub remote_order: Vec<usize>,
}

fn primary_event(input: &egui::InputState, down: bool) -> Option<(Pos2, egui::Modifiers)> {
    input.events.iter().rev().find_map(|e| match e {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        } if *pressed == down => Some((*pos, *modifiers)),
        _ => None,
    })
}

/// 快速拖动可能在一帧内按下、移动、松开，此时 egui 不会触发 drag_started。
/// 用实际按下位置命中可见行，避免把松开时指针下的文件当成拖动源。
pub(super) fn primary_press(ui: &Ui) -> Option<(Pos2, egui::Modifiers)> {
    let press = ui.input(|i| {
        if i.pointer.primary_clicked() || i.key_pressed(egui::Key::Escape) {
            return None;
        }
        primary_event(i, true)
    })?;
    (ui.ctx().layer_id_at(press.0) == Some(ui.layer_id())).then_some(press)
}

#[derive(Clone)]
pub(super) struct Batch {
    session: Uuid,
    local: PathBuf,
    remote: String,
    upload: bool,
    items: Arc<[(String, bool, bool)]>,
}

impl Panes<'_> {
    pub fn batch(&self, upload: bool, selected: &Selection) -> Option<Batch> {
        let remote = self.remote?;
        let order = if upload {
            &self.local_order
        } else {
            &self.remote_order
        };
        let items = order
            .iter()
            .copied()
            .filter(|&i| selected.contains(i))
            .map(|i| {
                if upload {
                    let e = &self.files[i];
                    (e.name.clone(), e.is_dir, e.transferable)
                } else {
                    let e = &remote.entries[i];
                    (
                        e.name.clone(),
                        e.is_dir,
                        !e.is_symlink && sftp::transfer_name(&e.name),
                    )
                }
            })
            .collect();
        Some(Batch {
            session: self.session?,
            local: self.local.into(),
            remote: remote.cwd.clone(),
            upload,
            items,
        })
    }

    pub fn row(&self, resp: &Response, menu: Id, upload: bool, selected: &mut Selection, i: usize) {
        if let Some((_, m)) = self
            .press
            .filter(|(pos, _)| resp.enabled() && resp.interact_rect.contains(*pos))
        {
            // 普通拖动立即高亮源行。带修饰键点选则在松开时按原锚点计算选区。
            let mut single = Selection::default();
            let source = if selected.contains(i) {
                &*selected
            } else if m.command || m.ctrl || m.shift {
                single.set(Some(i));
                &single
            } else {
                selected.set(Some(i));
                &*selected
            };
            if let Some(batch) = self.batch(upload, source) {
                egui::DragAndDrop::set_payload(&resp.ctx, batch);
            }
        }
        if !resp.clicked() && !resp.secondary_clicked() {
            return;
        }
        // 松开 Shift / Command 也可能与鼠标松开在同一帧，不能用帧结束时的状态。
        let m = resp
            .ctx
            .input(|i| primary_event(i, false).map_or(i.modifiers, |(_, m)| m));
        let order = if upload {
            &self.local_order
        } else {
            &self.remote_order
        };
        selected.click(
            i,
            order,
            m.command || m.ctrl,
            m.shift,
            resp.secondary_clicked(),
        );
        if resp.secondary_clicked() {
            // 只保留一个菜单快照。菜单 ID 还绑定了两端路径、所点条目和会话。
            let batch = self.batch(upload, selected);
            resp.ctx
                .data_mut(|d| d.insert_temp(menu_key(), (menu, batch)));
        }
    }
}

fn menu_key() -> Id {
    Id::unique("sftp_file_menu_batch")
}

pub(super) fn menu_transfer(
    ui: &mut Ui,
    id: Id,
    blocked: Option<&str>,
    label: &str,
) -> Option<Batch> {
    let batch = ui
        .ctx()
        .data(|d| d.get_temp::<(Id, Option<Batch>)>(menu_key()))
        .filter(|(key, _)| *key == id)
        .and_then(|(_, batch)| batch);
    let count = batch.as_ref().map_or(0, |b| b.items.len());
    let text = if count > 1 {
        format!("{label} ({count})")
    } else {
        label.into()
    };
    if ui
        .add_enabled(blocked.is_none() && count > 0, egui::Button::new(text))
        .on_disabled_hover_text(blocked.unwrap_or("请重新选择要传输的条目"))
        .clicked()
    {
        ui.close();
        batch
    } else {
        None
    }
}

impl Batch {
    fn matches(&self, panes: &Panes<'_>) -> bool {
        panes.session == Some(self.session)
            && panes.local == self.local
            && panes.remote.is_some_and(|r| r.cwd == self.remote)
    }

    pub fn enqueue(&self, app: &mut SunApp, panes: &Panes<'_>) {
        if !self.matches(panes) || app.sftp_selecting_host || app.sftp_local_dir != self.local {
            app.toast("传输目录已变化，请重新选择", true);
            return;
        }
        if app.local_unavailable() {
            app.toast(local_files::UNAVAILABLE, true);
            return;
        }
        let Some(sess) = app.sftp_session.as_mut().filter(|s| {
            s.id == self.session
                && s.status == TabStatus::Connected
                && s.panel.cwd == self.remote
                && !s.panel.loading
        }) else {
            app.toast("请先连接 SFTP 并等候目录加载", true);
            return;
        };
        // 刷新后按名称和类型复核，不把同一行的新条目当作原来的文件。
        let available: std::collections::HashSet<_> = if self.upload {
            panes
                .files
                .iter()
                .filter(|e| e.transferable)
                .map(|e| (e.name.as_str(), e.is_dir))
                .collect()
        } else {
            sess.panel
                .entries
                .iter()
                .filter(|e| !e.is_symlink)
                .map(|e| (e.name.as_str(), e.is_dir))
                .collect()
        };
        let mut added = 0;
        for (name, dir, valid) in self.items.iter() {
            if !valid || !available.contains(&(name.as_str(), *dir)) {
                continue;
            }
            let local = self.local.join(name);
            let cmd = if self.upload {
                transfers::upload_command(local, &self.remote, *dir)
            } else {
                let remote = join_remote(&self.remote, name);
                if *dir {
                    SftpCommand::ScanFolder(sftp::Folder {
                        upload: false,
                        remote,
                        local,
                    })
                } else {
                    SftpCommand::Download {
                        remote,
                        local,
                        overwrite: false,
                    }
                }
            };
            sess.transfers.enqueue(cmd);
            added += 1;
        }
        let skipped = self.items.len() - added;
        let action = if self.upload { "上传" } else { "下载" };
        let mut message = format!("已加入{action}队列 · {added} 项");
        if skipped > 0 {
            message.push_str(&format!(" · 跳过 {skipped} 个链接、特殊文件或已变化的条目"));
        }
        app.toast(message, skipped > 0);
        app.ctx.request_repaint();
    }
}

pub(super) fn drop_between_panes(
    ui: &Ui,
    panes: &Panes<'_>,
    local: Rect,
    remote: Rect,
    blocked: Option<&str>,
) -> Option<Batch> {
    let colors = theme::palette(ui.ctx());
    let payload = egui::DragAndDrop::payload::<Batch>(ui.ctx())?;
    if ui.ctx().memory(|m| m.top_modal_layer().is_some()) || !payload.matches(panes) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        return None;
    }
    let (target, action, dir) = if payload.upload {
        (remote, "上传", payload.remote.as_str().into())
    } else {
        (local, "下载", payload.local.to_string_lossy())
    };
    if let Some((pos, _)) = ui.input(|i| primary_event(i, false)) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        return (target.contains(pos) && ui.ctx().layer_id_at(pos) == Some(ui.layer_id()))
            .then(|| (*payload).clone());
    }
    if !ui.input(|i| i.pointer.is_decidedly_dragging()) {
        return None;
    }
    let inside = ui.rect_contains_pointer(target);
    let pos = ui.input(|i| i.pointer.hover_pos())?;
    let active = inside && blocked.is_none();
    ui.ctx().set_cursor_icon(if active {
        egui::CursorIcon::Copy
    } else {
        egui::CursorIcon::Grabbing
    });
    let paint = ui.painter_at(target);
    let color = if active {
        colors.focus
    } else {
        colors.border_strong
    };
    if active {
        paint.rect_filled(target, 0., colors.accent.gamma_multiply(0.08));
    }
    paint.rect_stroke(
        target.shrink(2.),
        5.,
        Stroke::new(2., color),
        StrokeKind::Inside,
    );
    let hint = if let Some(reason) = blocked {
        reason.to_owned()
    } else if inside {
        format!(
            "释放以{action} {} 项到 {}",
            payload.items.len(),
            elide(&dir, 28)
        )
    } else {
        let side = if payload.upload { "右" } else { "左" };
        format!("拖到{side}侧{action} · {} 项", payload.items.len())
    };
    let galley = paint.layout_no_wrap(hint, theme::font_medium(12.), colors.text);
    let bounds = ui.clip_rect().shrink(6.);
    let size = galley.size() + Vec2::new(26., 16.);
    let mut origin = pos + Vec2::new(14., 16.);
    if origin.y + size.y > bounds.bottom() {
        origin.y = pos.y - size.y - 12.;
    }
    let rect = Rect::from_min_size(origin.min(bounds.max - size).max(bounds.min), size);
    let p = ui.painter();
    p.rect_filled(rect, 7., colors.bg_top);
    p.rect_stroke(rect, 7., Stroke::new(1., color), StrokeKind::Inside);
    p.galley(rect.min + Vec2::new(13., 8.), galley, colors.text);
    None
}
