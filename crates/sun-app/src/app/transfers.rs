//! 桌面端每个 SFTP 会话独享队列。一次只派发一个请求，等待对应操作和目录刷新完成。
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use sun_core::sftp::SftpEvent;

#[derive(Default)]
pub(super) struct Queue(Vec<Job>);
struct Job {
    id: Uuid,
    cmd: SftpCommand,
    state: State,
    restart: bool,
    report: Option<Arc<sftp::FolderReport>>,
    details: bool,
}
enum State {
    Waiting,
    Scanned(Arc<sftp::FolderPlan>),
    Running(u64, Arc<AtomicBool>, bool),
    Finished,
    Cancelled,
    Failed(String),
}

impl Job {
    fn active(&self) -> bool {
        matches!(
            self.state,
            State::Waiting | State::Scanned(_) | State::Running(..)
        )
    }
    fn cancel(&mut self) {
        match &self.state {
            State::Running(_, flag, _) => flag.store(true, Ordering::Relaxed),
            State::Waiting | State::Scanned(_) => self.state = State::Cancelled,
            _ => {}
        }
    }
    fn retry(&mut self, restart: bool) {
        if matches!(self.state, State::Cancelled | State::Failed(_)) {
            match &mut self.cmd {
                SftpCommand::Upload { overwrite, .. } | SftpCommand::Download { overwrite, .. } => {
                    *overwrite = false
                }
                SftpCommand::ScanFolder(_) => {}
                _ => return,
            }
            self.report = None;
            self.details = false;
            self.restart = restart;
            self.state = State::Waiting;
        }
    }
    fn label(&self) -> String {
        match &self.cmd {
            SftpCommand::ScanFolder(root) => {
                if root.upload {
                    format!("上传目录 {} → {}", root.local.display(), root.remote)
                } else {
                    format!("下载目录 {} → {}", root.remote, root.local.display())
                }
            }
            SftpCommand::Upload {
                local, remote_dir, ..
            } => format!("上传 {} → {remote_dir}", local.display()),
            SftpCommand::Download { remote, local, .. } => {
                format!("下载 {remote} → {}", local.display())
            }
            _ => unreachable!(),
        }
    }
    fn conflict(&self, panel: &SftpPanel) -> Option<String> {
        match &self.cmd {
            SftpCommand::Download { local, .. } if local.symlink_metadata().is_ok() => {
                Some(format!("本地文件 {}", local.display()))
            }
            SftpCommand::Upload {
                local, remote_dir, ..
            } if remote_dir == &panel.cwd => {
                let name = local.file_name()?.to_string_lossy();
                panel
                    .entries
                    .iter()
                    .any(|e| e.name == name)
                    .then(|| join_remote(remote_dir, &name))
            }
            _ => None,
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        for j in &mut self.0 {
            j.cancel();
        }
    }
}

impl Queue {
    pub(super) fn active(&self) -> bool {
        self.0.iter().any(Job::active)
    }
    pub(super) fn enqueue(&mut self, cmd: SftpCommand) {
        self.0.push(Job {
            id: Uuid::new_v4(),
            cmd,
            state: State::Waiting,
            restart: false,
            report: None,
            details: false,
        });
    }
    pub(super) fn receive(&mut self, r: &SftpResponse) {
        let Some(j) = self
            .0
            .iter_mut()
            .find(|j| matches!(j.state,State::Running(id,_,_) if id==r.id))
        else {
            return;
        };
        j.state = match &r.event {
            SftpEvent::FolderReady(plan) => {
                if matches!(&j.state,State::Running(_,flag,_) if flag.load(Ordering::Relaxed)) {
                    State::Cancelled
                } else {
                    State::Scanned(plan.clone())
                }
            }
            SftpEvent::FolderDone { report, .. } => {
                j.report = Some(report.clone());
                if report.cancelled {
                    State::Cancelled
                } else if !report.failures.is_empty() {
                    State::Failed("部分条目未传输".into())
                } else {
                    State::Finished
                }
            }
            SftpEvent::Uploaded { .. } | SftpEvent::Downloaded { .. } => State::Finished,
            SftpEvent::Error {
                operation: true,
                message,
            } if message == sftp::CANCELLED => State::Cancelled,
            SftpEvent::Error {
                operation: true,
                message,
            } => State::Failed(message.clone()),
            _ => return,
        };
    }
    pub(super) fn ui(&mut self, ui: &mut Ui, connected: bool) {
        if self.0.is_empty() {
            return;
        }
        let remaining = self.0.iter().filter(|j| j.active()).count();
        let title = format!("传输队列 · {remaining} 项未完成 / 共 {} 项", self.0.len());
        egui::CollapsingHeader::new(title)
            .default_open(true)
            .id_salt("sftp_queue")
            .show(ui, |ui| {
                if ui.small_button("清除已结束任务").clicked() {
                    self.0.retain(Job::active);
                }
                egui::ScrollArea::vertical()
                    .id_salt("sftp_transfer_rows")
                    .max_height(108.)
                    .show(ui, |ui| {
                        for j in &mut self.0 {
                            ui.push_id(j.id, |ui| {
                                ui.horizontal(|ui| {
                                    let (text, color) = match &j.state {
                                        State::Waiting => ("等待中", Palette::TEXT_DIM),
                                        State::Scanned(_) => ("已扫描", Palette::TEXT_DIM),
                                        State::Running(_, flag, _)
                                            if flag.load(Ordering::Relaxed) =>
                                        {
                                            ("正在取消", Palette::AMBER)
                                        }
                                        State::Running(_, _, true) => ("扫描中", Palette::CYAN),
                                        State::Running(..) => ("传输中", Palette::CYAN),
                                        State::Finished => ("已完成", Palette::TEXT),
                                        State::Cancelled => ("已取消", Palette::TEXT_DIM),
                                        State::Failed(_) => ("失败", Palette::RED),
                                    };
                                    ui.colored_label(color, text);
                                    if j.active() && ui.small_button("取消").clicked() {
                                        j.cancel();
                                    }
                                    if connected
                                        && matches!(j.state, State::Failed(_) | State::Cancelled)
                                        && ui
                                            .small_button("重试")
                                            .on_hover_text("若有断点，先校验再续传")
                                            .clicked()
                                    {
                                        j.retry(false);
                                    }
                                    if connected
                                        && matches!(j.state, State::Failed(_))
                                        && ui
                                            .small_button("从头传输")
                                            .on_hover_text("放弃旧断点，重新传输")
                                            .clicked()
                                    {
                                        j.retry(true);
                                    }
                                    if let Some(report) = &j.report {
                                        if ui.small_button("详情").clicked() {
                                            j.details = true;
                                        }
                                        ui.label(report.summary());
                                    }
                                    let mut label = j.label();
                                    if let State::Failed(e) = &j.state {
                                        label.push_str(&format!(" · {e}"));
                                    }
                                    ui.add(egui::Label::new(&label).truncate())
                                        .on_hover_text(&label);
                                });
                            });
                        }
                    });
            });
        for j in &mut self.0 {
            if !j.details {
                continue;
            }
            if let Some(report) = &j.report {
                let modal =
                    egui::Modal::new(Id::unique(("folder_report", j.id))).show(ui.ctx(), |ui| {
                        ui.set_width(450.);
                        ui.heading("目录传输结果");
                        ui.label(j.label());
                        ui.label(report.summary());
                        egui::ScrollArea::vertical()
                            .max_height(240.)
                            .show(ui, |ui| {
                                for message in &report.failures {
                                    ui.colored_label(Palette::RED, message);
                                }
                                for path in &report.skipped {
                                    ui.label(format!("已跳过 · {path}"));
                                }
                            });
                        if ui.button("关闭").clicked() {
                            ui.close();
                        }
                    });
                j.details = !modal.should_close();
            }
        }
    }
}

// 同一配置、身份、方向和两端完整路径才能复用断点。文件名不包含账号和源路径。
fn checkpoint_path(p: &Profile, cmd: &SftpCommand) -> std::path::PathBuf {
    use sha2::{Digest, Sha256};
    let (upload, local, remote) = match cmd {
        SftpCommand::Upload {
            local, remote_dir, ..
        } => (true, local, remote_dir),
        SftpCommand::Download { local, remote, .. } => (false, local, remote),
        SftpCommand::ScanFolder(root) => (root.upload, &root.local, &root.remote),
        _ => unreachable!(),
    };
    let mut hash = Sha256::new();
    for v in [
        p.id.as_bytes(),
        p.username.as_bytes(),
        p.host.as_bytes(),
        &p.port.to_be_bytes(),
        &[u8::from(upload)],
        local.as_os_str().as_encoded_bytes(),
        remote.as_bytes(),
    ] {
        hash.update((v.len() as u64).to_be_bytes());
        hash.update(v);
    }
    let key = hash
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    sun_core::config::config_dir()
        .join("transfers")
        .join(format!("{key}.json"))
}

impl SftpSession {
    pub(super) fn advance_transfers(&mut self, ctx: &egui::Context) {
        if self.status != TabStatus::Connected {
            if self.status != TabStatus::Connecting {
                for j in self.transfers.0.iter_mut().filter(|j| j.active()) {
                    j.state = State::Failed("连接已断开，重新连接后传输同一文件可续传".into());
                }
            }
            return;
        }
        if self.panel.is_busy() {
            return;
        }
        let Some(j) = self
            .transfers
            .0
            .iter_mut()
            .find(|j| matches!(j.state, State::Waiting | State::Scanned(_)))
        else {
            return;
        };
        if let Some(target) = j.conflict(&self.panel) {
            let mut cancel = false;
            let mut confirm = false;
            let modal = egui::Modal::new(Id::unique(("sftp_overwrite", j.id))).show(ctx, |ui| {
                ui.set_width(380.);
                ui.heading("覆盖已有文件？");
                ui.label(self.profile.display_target());
                ui.label(format!("{target} 已存在，传输成功后将替换原文件。"));
                ui.horizontal(|ui| {
                    cancel = small_button(ui, "取消", true).clicked();
                    confirm = small_button(ui, "确认覆盖", true).clicked();
                });
            });
            if cancel || modal.should_close() && !confirm {
                j.cancel();
                ctx.request_repaint();
                return;
            }
            if !confirm {
                return;
            }
            match &mut j.cmd {
                SftpCommand::Upload { overwrite, .. } | SftpCommand::Download { overwrite, .. } => {
                    *overwrite = true
                }
                _ => unreachable!(),
            }
        }
        let command = if let State::Scanned(plan) = &j.state {
            let mut overwrite = Some(false);
            if !plan.conflicts.is_empty() {
                overwrite = None;
                let mut cancel = false;
                let modal =
                    egui::Modal::new(Id::unique(("folder_confirm", j.id))).show(ctx, |ui| {
                        ui.set_width(460.);
                        ui.heading(format!("发现 {} 个同名文件", plan.conflicts.len()));
                        ui.label(self.profile.display_target());
                        ui.label(j.label());
                        ui.label(format!(
                            "共 {} 项，同名目录自动合并。覆盖仅适用于下面列出的普通文件。",
                            plan.len()
                        ));
                        egui::ScrollArea::vertical()
                            .max_height(220.)
                            .show(ui, |ui| {
                                for path in &plan.conflicts {
                                    ui.label(path);
                                }
                                for message in &plan.failures {
                                    ui.colored_label(Palette::RED, message);
                                }
                            });
                        ui.horizontal(|ui| {
                            cancel = small_button(ui, "取消", true).clicked();
                            if small_button(ui, "跳过同名", true).clicked() {
                                overwrite = Some(false);
                            }
                            if small_button(ui, "确认覆盖", true).clicked() {
                                overwrite = Some(true);
                            }
                        });
                    });
                if cancel || (modal.should_close() && overwrite.is_none()) {
                    j.cancel();
                    ctx.request_repaint();
                    return;
                }
            }
            let Some(overwrite) = overwrite else { return };
            SftpCommand::CopyFolder {
                plan: plan.clone(),
                overwrite,
            }
        } else {
            j.cmd.clone()
        };
        let scanning = matches!(command, SftpCommand::ScanFolder(_));
        let mut req = self.panel.prepare_command(command);
        req.resume = Some(sftp::Resume {
            path: checkpoint_path(&self.profile, &j.cmd),
            restart: j.restart,
        });
        let id = req.id;
        j.state = State::Running(id, req.cancel.clone(), scanning);
        if self.cmd_tx.send(req).is_err() {
            let err = "传输通道已关闭".to_string();
            self.panel.fail_command(id, false, err.clone());
            j.state = State::Failed(err);
        }
        ctx.request_repaint();
    }
}

pub(super) fn upload_command(local: std::path::PathBuf, dir: &str, is_dir: bool) -> SftpCommand {
    if is_dir {
        let remote = join_remote(
            dir,
            &local.file_name().unwrap_or_default().to_string_lossy(),
        );
        SftpCommand::ScanFolder(sftp::Folder {
            upload: true,
            local,
            remote,
        })
    } else {
        SftpCommand::Upload {
            local,
            remote_dir: dir.into(),
            overwrite: false,
        }
    }
}

impl Queue {
    fn drop_files(&mut self, paths: Vec<std::path::PathBuf>, dir: &str) -> usize {
        let mut skipped = 0;
        for local in paths {
            let meta = local.symlink_metadata();
            if !meta.as_ref().is_ok_and(|m| m.is_file() || m.is_dir())
                || !local
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(sftp::transfer_name)
            {
                skipped += 1;
                continue;
            }
            self.enqueue(upload_command(local, dir, meta.is_ok_and(|m| m.is_dir())));
        }
        skipped
    }
}

impl SunApp {
    pub(super) fn file_drop(&mut self, ui: &mut Ui, rect: Rect) {
        let (hover, pos, paths) = ui.input_mut(|i| {
            (
                !i.raw.hovered_files.is_empty(),
                i.pointer.hover_pos(),
                std::mem::take(&mut i.raw.dropped_files)
                    .into_iter()
                    .map(|f| f.path().to_owned())
                    .collect::<Vec<_>>(),
            )
        });
        let inside = pos.is_some_and(|p| rect.contains(p));
        let available = self.sftp_session.as_ref().filter(|s| {
            !self.sftp_selecting_host && s.status == TabStatus::Connected && !s.panel.loading
        });
        let blocked = ui.ctx().memory(|m| m.top_modal_layer().is_some());
        if hover && !blocked {
            let hint = match available {
                Some(s) if inside || pos.is_none() => format!(
                    "释放以上传到 {}\n{}",
                    s.profile.display_target(),
                    s.panel.cwd
                ),
                Some(_) => "拖到右侧远端窗格上传".into(),
                None => "请先连接 SFTP 并等候目录加载".into(),
            };
            let paint = ui.painter_at(rect);
            paint.rect_filled(rect, 8., Palette::BG_PANEL.gamma_multiply(0.92));
            paint.rect_stroke(
                rect.shrink(3.),
                8.,
                Stroke::new(2., Palette::CYAN),
                StrokeKind::Inside,
            );
            paint.text(
                rect.center(),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(16.),
                Palette::TEXT,
            );
        }
        let dropped_inside = !paths.is_empty() && !blocked && inside;
        if !paths.is_empty() && !blocked {
            if available.is_none() {
                self.toast("请先连接 SFTP 并等候目录加载", true);
                return;
            }
            if !inside && pos.is_some() {
                self.toast("请拖到右侧远端窗格上传", true);
                return;
            }
            if let Some(sess) = &mut self.sftp_session {
                sess.pending_drop = Some((sess.panel.cwd.clone(), paths));
            }
        }
        let Some(sess) = self.sftp_session.as_mut() else {
            return;
        };
        let Some((dir, paths)) = sess.pending_drop.take() else {
            return;
        };
        if self.sftp_selecting_host
            || sess.status != TabStatus::Connected
            || sess.panel.cwd != dir
            || sess.panel.loading
        {
            self.toast("目标已变化，已取消上传", true);
            return;
        }
        // 部分系统在拖放时不提供鼠标位置，此时先确认实际目标。
        if !dropped_inside {
            let mut yes = false;
            let mut no = false;
            let modal = egui::Modal::new(Id::unique(("drop", sess.id))).show(ui.ctx(), |ui| {
                ui.heading(format!("上传 {} 项？", paths.len()));
                ui.label(format!("{} · {}", sess.profile.display_target(), dir));
                ui.horizontal(|ui| {
                    no = ui.button("取消").clicked();
                    yes = ui.button("加入队列").clicked();
                });
            });
            if no || modal.should_close() {
                return;
            }
            if !yes {
                sess.pending_drop = Some((dir, paths));
                return;
            }
        }
        let skipped = sess.transfers.drop_files(paths, &dir);
        if skipped > 0 {
            self.toast(format!("已跳过 {skipped} 个链接或无效文件"), true);
        }
        ui.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn session() -> (SftpSession, UnboundedReceiver<SftpRequest>) {
        let (cmd_tx, rx) = mpsc::unbounded_channel();
        (
            SftpSession {
                id: Uuid::new_v4(),
                profile: Profile::new("host", "host", "u"),
                status: TabStatus::Connected,
                host_key_warning: None,
                ssh_cmd_tx: mpsc::unbounded_channel().0,
                ssh_ev_rx: mpsc::unbounded_channel().1,
                panel: Default::default(),
                pending_drop: None,
                transfers: Default::default(),
                cmd_tx,
                cmd_rx: None,
                ev_tx: None,
                ev_rx: mpsc::unbounded_channel().1,
            },
            rx,
        )
    }
    #[test]
    fn sftp_multi_selection_queues_both_directions() {
        use super::super::tests::{click_at, render_at, test_app, text_rect};
        let mut app = test_app();
        app.view = View::Sftp;
        app.sftp_local_loaded = true;
        app.sftp_selecting_host = false;
        let (mut sess, _requests) = session();
        sess.panel.cwd = "/dst".into();
        for suffix in ["z", "b", "a"] {
            app.sftp_local_entries.push(LocalEntry {
                name: format!("from-{suffix}"),
                transferable: true,
                is_dir: false,
                size: 0,
                modified: None,
            });
            sess.panel.entries.push(sftp::RemoteEntry {
                name: format!("to-{suffix}"),
                is_dir: false,
                is_symlink: false,
                size: 0,
                modified: None,
            });
        }
        app.sftp_session = Some(sess);
        let size = Vec2::new(980., 740.);
        render_at(&mut app, size, vec![]);
        let mut click = |label: &str, modifiers| {
            let shapes = render_at(&mut app, size, vec![]);
            let rect = text_rect(&shapes, label).unwrap_or_else(|| panic!("missing {label}"));
            assert!(rect.max.x <= size.x);
            let mut events = click_at(rect.center());
            events.insert(0, egui::Event::ModifiersChanged(modifiers));
            for ev in &mut events {
                if let egui::Event::PointerButton { modifiers: m, .. } = ev {
                    *m = modifiers;
                }
            }
            render_at(&mut app, size, events);
        };
        use egui::Modifiers as M;
        click("from-a", M::NONE);
        click("from-z", M::COMMAND);
        click("to-a", M::NONE);
        click("to-z", M::SHIFT);
        click("上传 (2)", M::NONE);
        click("下载 (3)", M::NONE);
        let queue = &app.sftp_session.unwrap().transfers;
        assert_eq!(queue.0.len(), 5);
        assert!(queue.0[..2].iter().all(|job| matches!(&job.cmd, SftpCommand::Upload{local, remote_dir, overwrite:false} if remote_dir=="/dst" && !local.ends_with("from-b"))));
        assert!(queue.0[2..].iter().all(|job| matches!(&job.cmd, SftpCommand::Download{remote, overwrite:false,..} if remote.starts_with("/dst/to-"))));
    }

    #[test]
    fn resume_identity_includes_both_paths_and_login() {
        let mut p = Profile::new("dev", "host", "u");
        let a = SftpCommand::Download {
            remote: "/one".into(),
            local: "/local".into(),
            overwrite: true,
        };
        let b = SftpCommand::Download {
            remote: "/two".into(),
            local: "/local".into(),
            overwrite: true,
        };
        let key = checkpoint_path(&p, &a);
        assert_ne!(key, checkpoint_path(&p, &b));
        p.username = "other".into();
        assert_ne!(key, checkpoint_path(&p, &a));
    }

    #[test]
    fn drop_queues_files_and_folders_without_implicit_overwrite() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let first = dir.join("example");
        std::fs::write(&first, b"example").unwrap();
        let mut q = Queue::default();
        assert_eq!(
            q.drop_files(
                vec![first.clone(), dir.clone(), dir.join("missing")],
                "/chosen"
            ),
            1
        );
        assert_eq!(q.0.len(), 2);
        assert!(
            matches!(&q.0[1].cmd,SftpCommand::ScanFolder(root) if root.upload && root.local==dir)
        );
        assert!(
            matches!(&q.0[0].cmd,SftpCommand::Upload{local,remote_dir,overwrite:false} if local==&first && remote_dir=="/chosen")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn queue_is_serial_cancellable_and_never_moves_to_a_new_session() {
        let ctx = egui::Context::default();
        let (mut s, mut rx) = session();
        for f in ["first", "second", "third"] {
            s.transfers.enqueue(SftpCommand::Upload {
                local: f.into(),
                remote_dir: "/dir".into(),
                overwrite: false,
            });
        }
        s.transfers.0[2].cancel();
        s.advance_transfers(&ctx);
        let req = rx.try_recv().unwrap();
        s.advance_transfers(&ctx);
        assert!(rx.try_recv().is_err());
        s.transfers.0[0].cancel();
        assert!(req.cancel.load(Ordering::Relaxed));
        s.handle_response(SftpResponse {
            id: req.id,
            event: SftpEvent::Error {
                message: sftp::CANCELLED.into(),
                operation: true,
            },
        });
        assert!(matches!(s.transfers.0[0].state, State::Cancelled));
        s.advance_transfers(&ctx);
        let req = rx.try_recv().unwrap();
        assert!(
            matches!(req.command,SftpCommand::Upload{local,..} if local.to_str()==Some("second"))
        );
        s.handle_response(SftpResponse {
            id: req.id,
            event: SftpEvent::Error {
                message: "failed".into(),
                operation: true,
            },
        });
        assert!(matches!(s.transfers.0[1].state, State::Failed(_)));
        s.transfers.0[1].retry(false);
        s.advance_transfers(&ctx);
        let req = rx.try_recv().unwrap();
        drop(s);
        assert!(req.cancel.load(Ordering::Relaxed));
        let (mut other, mut out) = session();
        other.advance_transfers(&ctx);
        assert!(out.try_recv().is_err());
    }
}
