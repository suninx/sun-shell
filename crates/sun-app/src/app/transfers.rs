//! 桌面端每个 SFTP 会话独享队列。一次只派发一个请求，等待对应操作和目录刷新完成。
use super::*;
mod drawer;
use std::sync::atomic::{AtomicBool, Ordering};
use sun_core::sftp::SftpEvent;

#[derive(Default)]
pub(super) struct Queue {
    jobs: Vec<Job>,
    expanded: bool,
    focus_current: bool,
    cleared_at: Option<u64>,
}
struct Job {
    id: Uuid,
    cmd: SftpCommand,
    state: State,
    restart: bool,
    report: Option<Arc<sftp::FolderReport>>,
    details: bool,
    folder_progress: Option<(usize, Option<usize>)>,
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
            self.folder_progress = None;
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
        for j in &mut self.jobs {
            j.cancel();
        }
    }
}

impl Queue {
    pub(super) fn active(&self) -> bool {
        self.jobs.iter().any(Job::active)
    }
    pub(super) fn enqueue(&mut self, cmd: SftpCommand) {
        self.jobs.push(Job {
            id: Uuid::new_v4(),
            cmd,
            state: State::Waiting,
            restart: false,
            report: None,
            details: false,
            folder_progress: None,
        });
    }
    pub(super) fn receive(&mut self, r: &SftpResponse) {
        let Some(j) = self
            .jobs
            .iter_mut()
            .find(|j| matches!(j.state,State::Running(id,_,_) if id==r.id))
        else {
            return;
        };
        j.state = match &r.event {
            SftpEvent::FolderProgress { processed, total } => {
                j.folder_progress = Some((*processed, *total));
                return;
            }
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
    fn reports(&mut self, ui: &Ui) {
        let colors = theme::palette(ui.ctx());
        for j in &mut self.jobs {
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
                                    ui.colored_label(colors.red, message);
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
        let colors = theme::palette(ctx);
        if self.status != TabStatus::Connected {
            if self.status != TabStatus::Connecting {
                for j in self.transfers.jobs.iter_mut().filter(|j| j.active()) {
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
            .jobs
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
                                    ui.colored_label(colors.red, message);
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
        j.folder_progress = None;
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
        let colors = theme::palette(ui.ctx());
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
            paint.rect_filled(rect, 8., colors.bg_panel.gamma_multiply(0.92));
            paint.rect_stroke(
                rect.shrink(3.),
                8.,
                Stroke::new(2., colors.cyan),
                StrokeKind::Inside,
            );
            paint.text(
                rect.center(),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(16.),
                colors.text,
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
    use super::super::tests::{click_at, render_at, test_app, text_rect};
    use egui::{Event, Modifiers as M, PointerButton};
    const SIZE: Vec2 = Vec2::new(980., 740.);

    fn file_app() -> (SunApp, UnboundedReceiver<SftpRequest>) {
        let mut app = test_app();
        app.view = View::Sftp;
        app.sftp_local_loaded = true;
        app.sftp_selecting_host = false;
        let (mut sess, requests) = session();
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
        render_at(&mut app, SIZE, vec![]);
        (app, requests)
    }
    fn point(app: &mut SunApp, label: &str) -> Pos2 {
        let shapes = render_at(app, SIZE, vec![]);
        let rect = text_rect(&shapes, label).unwrap_or_else(|| panic!("missing {label}"));
        assert!(rect.max.x <= SIZE.x);
        rect.center()
    }
    fn click(app: &mut SunApp, label: &str, modifiers: M, button: PointerButton) {
        let pos = point(app, label);
        let mut events = click_at(pos);
        events.insert(0, Event::ModifiersChanged(modifiers));
        for ev in &mut events {
            if let Event::PointerButton {
                modifiers: m,
                button: b,
                ..
            } = ev
            {
                *m = modifiers;
                *b = button;
            }
        }
        render_at(app, SIZE, events);
    }

    #[test]
    fn double_clicking_a_local_folder_loads_its_contents() {
        let (mut app, _requests) = file_app();
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let downloads = dir.join("Downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::write(downloads.join("安装包.txt"), b"sample").unwrap();
        app.local_action(local_files::Action::Open(dir.clone()));
        let pos = point(&mut app, "Downloads");
        let mut events = click_at(pos);
        events.extend(click_at(pos));
        render_at(&mut app, SIZE, events);
        assert_eq!(app.sftp_local_dir, downloads);
        assert!(app.sftp_local_error.is_none());
        point(&mut app, "安装包.txt");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_folder_error_is_distinct_from_empty_and_retry_reloads_the_same_path() {
        let (mut app, _requests) = file_app();
        click(&mut app, "from-a", M::NONE, PointerButton::Primary);
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        app.local_action(local_files::Action::Open(dir.clone()));
        assert!(app.local_unavailable());
        assert_eq!(app.sftp_local_selected.len(), 0);
        let shapes = render_at(&mut app, SIZE, vec![]);
        assert!(text_rect(&shapes, "无法读取本地文件夹").is_some());
        assert!(text_rect(&shapes, "空目录").is_none());
        assert!(text_rect(&shapes, "from-a").is_none());

        std::fs::create_dir(&dir).unwrap();
        click(&mut app, "重试", M::NONE, PointerButton::Primary);
        assert_eq!(app.sftp_local_dir, dir);
        assert!(app.sftp_local_error.is_none());
        point(&mut app, "空目录");
        std::fs::write(dir.join("测试.txt"), b"test").unwrap();
        std::fs::write(dir.join(".hidden"), b"test").unwrap();
        app.local_action(local_files::Action::Open(dir.clone()));
        point(&mut app, "测试.txt");
        point(&mut app, ".hidden");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_permission_denied_shows_recovery_actions_and_blocks_downloads() {
        let (mut app, mut requests) = file_app();
        app.sftp_local_error = Some(std::io::ErrorKind::PermissionDenied.into());
        // 个别条目失败时，其余条目仍可见。
        point(&mut app, "部分条目读取失败");
        point(&mut app, "from-b");
        app.sftp_local_entries.clear();
        let remote = point(&mut app, "to-z");
        for label in ["无权读取此文件夹", "选择文件夹", "重试"] {
            assert!(point(&mut app, label).x < SIZE.x / 2.);
        }
        click(&mut app, "to-z", M::NONE, PointerButton::Primary);
        click(&mut app, "下载", M::NONE, PointerButton::Primary);
        let target = Pos2::new(90., 460.);
        let shapes = drag_to(&mut app, "to-z", target);
        assert!(text_rect(&shapes, local_files::UNAVAILABLE).is_some());
        release(&mut app, target);
        assert!(app.sftp_session.as_ref().unwrap().transfers.jobs.is_empty());
        assert!(requests.try_recv().is_err());
        assert_eq!(point(&mut app, "to-z"), remote);
    }

    #[test]
    fn sftp_transfer_bar_stays_put_through_progress_and_expansion() {
        let (mut app, mut requests) = file_app();
        let positions =
            |app: &mut SunApp| ["from-a", "to-a", "传输队列"].map(|label| point(app, label).y);
        let initial = positions(&mut app);
        assert!(initial[2] > SIZE.y - 44.);
        click(&mut app, "from-a", M::NONE, PointerButton::Primary);
        click(&mut app, "上传", M::NONE, PointerButton::Primary);
        let id = requests.try_recv().unwrap().id;
        assert_eq!(positions(&mut app), initial);
        let start = Instant::now();
        let progress = |done, offset, bytes| SftpResponse {
            id,
            event: SftpEvent::Progress {
                label: "from-a".into(),
                done,
                total: 100,
                sample: Some(sftp::TransferSample {
                    since: start + Duration::from_millis(offset),
                    at: start + Duration::from_millis(offset + 500),
                    bytes,
                }),
            },
        };
        app.sftp_session
            .as_mut()
            .unwrap()
            .handle_response(progress(50, 0, 50));
        assert_eq!(positions(&mut app), initial);
        point(&mut app, "上传中");
        point(&mut app, "50%");
        assert!(point(&mut app, "100 B/s").y > SIZE.y - 44.);
        click(&mut app, "传输队列", M::NONE, PointerButton::Primary);
        assert_eq!(positions(&mut app), initial);
        let header = point(&mut app, "目标位置");
        let speed = point(&mut app, "实时速度");
        assert!(point(&mut app, "100 B/s").y < SIZE.y - 44.);
        assert!(point(&mut app, "已加入上传队列").y < header.y);
        app.sftp_session
            .as_mut()
            .unwrap()
            .handle_response(progress(90, 500, 40));
        assert_eq!(point(&mut app, "目标位置"), header);
        assert_eq!(point(&mut app, "实时速度"), speed);
        point(&mut app, "80 B/s");
        point(&mut app, "90%");
        app.sftp_session
            .as_mut()
            .unwrap()
            .handle_response(SftpResponse {
                id,
                event: SftpEvent::Uploaded {
                    name: "from-a".into(),
                    remote: "/dst/from-a".into(),
                },
            });
        point(&mut app, "已完成");
        assert!(text_rect(&render_at(&mut app, SIZE, vec![]), "80 B/s").is_none());
        click(&mut app, "清除已结束", M::NONE, PointerButton::Primary);
        point(&mut app, "暂无传输任务");
        point(&mut app, "拖到另一侧上传或下载");
        assert_eq!(point(&mut app, "目标位置"), header);
        assert_eq!(positions(&mut app), initial);
        click(&mut app, "收起", M::NONE, PointerButton::Primary);
        assert_eq!(positions(&mut app), initial);
        assert!(text_rect(&render_at(&mut app, SIZE, vec![]), "目标位置").is_none());
    }

    #[test]
    fn download_speed_only_appears_on_the_active_row_and_resets_between_jobs() {
        let (mut app, mut requests) = file_app();
        app.sftp_local_dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        click(&mut app, "to-a", M::NONE, PointerButton::Primary);
        click(&mut app, "to-b", M::COMMAND, PointerButton::Primary);
        click(&mut app, "下载", M::NONE, PointerButton::Primary);
        click(&mut app, "传输队列", M::NONE, PointerButton::Primary);
        let first = requests.try_recv().unwrap().id;
        let now = Instant::now();
        let progress = |id, bytes| SftpResponse {
            id,
            event: SftpEvent::Progress {
                label: "下载".into(),
                done: bytes,
                total: 8 * 1024 * 1024,
                sample: Some(sftp::TransferSample {
                    since: now,
                    at: now + Duration::from_millis(500),
                    bytes,
                }),
            },
        };
        app.sftp_session
            .as_mut()
            .unwrap()
            .handle_response(progress(first, 1024 * 1024));
        let row = point(&mut app, "下载  ·  to-a");
        assert!((point(&mut app, "2.0 MB/s").y - row.y).abs() < 2.);
        app.sftp_session
            .as_mut()
            .unwrap()
            .handle_response(SftpResponse {
                id: first,
                event: SftpEvent::Downloaded {
                    remote: "/dst/to-a".into(),
                    local: app.sftp_local_dir.join("to-a"),
                },
            });
        render_at(&mut app, SIZE, vec![]);
        let second = requests.try_recv().unwrap().id;
        app.sftp_session
            .as_mut()
            .unwrap()
            .handle_response(progress(first, 1024 * 1024));
        assert!(text_rect(&render_at(&mut app, SIZE, vec![]), "2.0 MB/s").is_none());
        app.sftp_session
            .as_mut()
            .unwrap()
            .handle_response(progress(second, 512));
        let row = point(&mut app, "下载  ·  to-b");
        assert!((point(&mut app, "1.0 KB/s").y - row.y).abs() < 2.);
    }

    #[test]
    fn sftp_context_menu_queues_selection() {
        let (mut app, mut requests) = file_app();
        click(&mut app, "from-a", M::NONE, PointerButton::Primary);
        click(&mut app, "from-z", M::COMMAND, PointerButton::Primary);
        click(&mut app, "from-z", M::NONE, PointerButton::Secondary);
        render_at(&mut app, SIZE, vec![]);
        click(&mut app, "上传到远端", M::NONE, PointerButton::Primary);
        assert_eq!(app.sftp_session.as_ref().unwrap().transfers.jobs.len(), 2);
        assert!(matches!(
            requests.try_recv().unwrap().command,
            SftpCommand::Upload { .. }
        ));
    }

    #[test]
    fn context_menu_survives_same_directory_refresh() {
        let (mut app, mut requests) = file_app();
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        for file in &app.sftp_local_entries {
            std::fs::write(dir.join(&file.name), b"").unwrap();
        }
        app.sftp_local_dir = dir.clone();
        click(&mut app, "from-a", M::NONE, PointerButton::Primary);
        click(&mut app, "from-z", M::COMMAND, PointerButton::Primary);
        click(&mut app, "from-z", M::NONE, PointerButton::Secondary);
        render_at(&mut app, SIZE, vec![]);
        // 下载完成后会刷新本地列表。模拟排序变化，确认菜单不会丢失选择或上传新行。
        std::fs::write(dir.join("from-0"), b"").unwrap();
        app.sftp_local_loaded = false;
        render_at(&mut app, SIZE, vec![]);
        click(&mut app, "上传到远端", M::NONE, PointerButton::Primary);
        std::fs::remove_dir_all(&dir).unwrap();
        let queue = &app.sftp_session.as_ref().unwrap().transfers.jobs;
        assert_eq!(queue.len(), 2);
        for (job, name) in queue.iter().zip(["from-a", "from-z"]) {
            assert!(matches!(&job.cmd,SftpCommand::Upload{local, ..} if local == &dir.join(name)));
        }
        assert!(requests.try_recv().is_ok());
    }

    fn drag_to(app: &mut SunApp, label: &str, target: Pos2) -> Vec<egui::epaint::ClippedShape> {
        let mut events = click_at(point(app, label));
        events.pop();
        render_at(app, SIZE, events);
        render_at(app, SIZE, vec![Event::PointerMoved(target)])
    }

    fn release(app: &mut SunApp, pos: Pos2) {
        render_at(app, SIZE, vec![click_at(pos).pop().unwrap()]);
    }

    #[test]
    fn sftp_fast_selection_and_drag_use_the_original_pointer_events() {
        let (mut app, _requests) = file_app();
        click(&mut app, "from-a", M::NONE, PointerButton::Primary);
        let mut select = click_at(point(&mut app, "from-b"));
        for ev in &mut select {
            if let Event::PointerButton { modifiers, .. } = ev {
                *modifiers = M::SHIFT;
            }
        }
        select.push(Event::ModifiersChanged(M::NONE));
        render_at(&mut app, SIZE, select);
        assert_eq!(app.sftp_local_selected.len(), 2);

        // 有时一次重绘就收到整个拖动序列，有时最后的移动和松开合在下一帧。
        for (source, dest, same_frame) in [("from-b", "to-b", true), ("to-z", "from-z", false)] {
            let mut press = click_at(point(&mut app, source));
            press.pop();
            let mut release = click_at(point(&mut app, dest));
            release.remove(1);
            if same_frame {
                press.extend(release);
                render_at(&mut app, SIZE, press);
            } else {
                render_at(&mut app, SIZE, press);
                render_at(&mut app, SIZE, release);
            }
        }
        let queue = &app.sftp_session.as_ref().unwrap().transfers.jobs;
        assert_eq!(queue.len(), 3);
        assert!(
            matches!(&queue[0].cmd, SftpCommand::Upload{local,..} if local.ends_with("from-a"))
        );
        assert!(
            matches!(&queue[1].cmd, SftpCommand::Upload{local,..} if local.ends_with("from-b"))
        );
        assert!(matches!(&queue[2].cmd, SftpCommand::Download{remote,..} if remote=="/dst/to-z"));
    }

    #[test]
    fn sftp_drag_both_directions_keeps_selected_files_and_folders() {
        let (mut app, _requests) = file_app();
        app.sftp_local_entries[2].is_dir = true;
        app.sftp_session.as_mut().unwrap().panel.entries[2].is_dir = true;
        let left = Pos2::new(230., 480.);
        let right = Pos2::new(780., 480.);
        for (source, other, target, hint) in [
            ("from-a", "from-z", right, "释放以上传 2 项到 /dst"),
            ("to-a", "to-z", left, "释放以下载 2 项到"),
        ] {
            click(&mut app, source, M::NONE, PointerButton::Primary);
            click(&mut app, other, M::COMMAND, PointerButton::Primary);
            let shapes = drag_to(&mut app, source, target);
            assert!(text_rect(&shapes, hint).is_some(), "{hint}");
            release(&mut app, target);
        }
        let queue = &app.sftp_session.as_ref().unwrap().transfers.jobs;
        assert_eq!(queue.len(), 4);
        assert!(
            matches!(&queue[0].cmd, SftpCommand::ScanFolder(f) if f.upload && f.remote=="/dst/from-a")
        );
        assert!(
            matches!(&queue[1].cmd, SftpCommand::Upload{local, remote_dir, overwrite:false} if local.ends_with("from-z") && remote_dir=="/dst")
        );
        assert!(
            matches!(&queue[2].cmd, SftpCommand::ScanFolder(f) if !f.upload && f.local == app.sftp_local_dir.join("to-a"))
        );
        assert!(
            matches!(&queue[3].cmd, SftpCommand::Download{local,remote, overwrite:false} if local.ends_with("to-z") && remote=="/dst/to-z")
        );
    }

    #[test]
    fn sftp_drag_rejects_same_side_escape_and_changed_target() {
        let (mut app, _requests) = file_app();
        let left = Pos2::new(230., 480.);
        let right = Pos2::new(780., 480.);
        drag_to(&mut app, "from-a", left);
        release(&mut app, left);
        drag_to(&mut app, "from-a", right);
        render_at(
            &mut app,
            SIZE,
            vec![Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: M::NONE,
            }],
        );
        release(&mut app, right);
        drag_to(&mut app, "from-z", right);
        app.sftp_session.as_mut().unwrap().panel.cwd = "/new".into();
        release(&mut app, right);
        drag_to(&mut app, "to-a", left);
        app.sftp_session.as_mut().unwrap().id = Uuid::new_v4();
        release(&mut app, left);
        assert!(app.sftp_session.as_ref().unwrap().transfers.jobs.is_empty());
        drag_to(&mut app, "to-b", left);
        release(&mut app, left);
        let queue = &app.sftp_session.as_ref().unwrap().transfers.jobs;
        assert_eq!(queue.len(), 1);
        assert!(matches!(&queue[0].cmd, SftpCommand::Download{remote,..} if remote=="/new/to-b"));
    }

    #[test]
    fn sftp_multi_selection_queues_both_directions() {
        let (mut app, _requests) = file_app();
        let mut select =
            |label: &str, modifiers| click(&mut app, label, modifiers, PointerButton::Primary);
        select("from-a", M::NONE);
        select("from-z", M::COMMAND);
        select("to-a", M::NONE);
        select("to-z", M::SHIFT);
        select("上传 (2)", M::NONE);
        select("下载 (3)", M::NONE);
        let queue = &app.sftp_session.unwrap().transfers;
        assert_eq!(queue.jobs.len(), 5);
        assert!(queue.jobs[..2].iter().all(|job| matches!(&job.cmd, SftpCommand::Upload{local, remote_dir, overwrite:false} if remote_dir=="/dst" && !local.ends_with("from-b"))));
        assert!(queue.jobs[2..].iter().all(|job| matches!(&job.cmd, SftpCommand::Download{remote, overwrite:false,..} if remote.starts_with("/dst/to-"))));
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
        assert_eq!(q.jobs.len(), 2);
        assert!(
            matches!(&q.jobs[1].cmd,SftpCommand::ScanFolder(root) if root.upload && root.local==dir)
        );
        assert!(
            matches!(&q.jobs[0].cmd,SftpCommand::Upload{local,remote_dir,overwrite:false} if local==&first && remote_dir=="/chosen")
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
        s.transfers.jobs[2].cancel();
        s.advance_transfers(&ctx);
        let req = rx.try_recv().unwrap();
        s.advance_transfers(&ctx);
        assert!(rx.try_recv().is_err());
        s.transfers.jobs[0].cancel();
        assert!(req.cancel.load(Ordering::Relaxed));
        s.handle_response(SftpResponse {
            id: req.id,
            event: SftpEvent::Error {
                message: sftp::CANCELLED.into(),
                operation: true,
            },
        });
        assert!(matches!(s.transfers.jobs[0].state, State::Cancelled));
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
        assert!(matches!(s.transfers.jobs[1].state, State::Failed(_)));
        s.transfers.jobs[1].retry(false);
        s.advance_transfers(&ctx);
        let req = rx.try_recv().unwrap();
        drop(s);
        assert!(req.cancel.load(Ordering::Relaxed));
        let (mut other, mut out) = session();
        other.advance_transfers(&ctx);
        assert!(out.try_recv().is_err());
    }
}
