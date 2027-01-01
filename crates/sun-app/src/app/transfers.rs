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
}
enum State {
    Waiting,
    Running(u64, Arc<AtomicBool>),
    Finished,
    Cancelled,
    Failed(String),
}

impl Job {
    fn active(&self) -> bool {
        matches!(self.state, State::Waiting | State::Running(..))
    }
    fn cancel(&mut self) {
        match &self.state {
            State::Running(_, flag) => flag.store(true, Ordering::Relaxed),
            State::Waiting => self.state = State::Cancelled,
            _ => {}
        }
    }
    fn retry(&mut self) {
        if matches!(self.state, State::Cancelled | State::Failed(_)) {
            match &mut self.cmd {
                SftpCommand::Upload { overwrite, .. } | SftpCommand::Download { overwrite, .. } => {
                    *overwrite = false
                }
                _ => return,
            }
            self.state = State::Waiting;
        }
    }
    fn label(&self) -> String {
        match &self.cmd {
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
        });
    }
    pub(super) fn receive(&mut self, r: &SftpResponse) {
        let Some(j) = self
            .0
            .iter_mut()
            .find(|j| matches!(j.state,State::Running(id,_) if id==r.id))
        else {
            return;
        };
        j.state = match &r.event {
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
                                        State::Running(_, flag) if flag.load(Ordering::Relaxed) => {
                                            ("正在取消", Palette::AMBER)
                                        }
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
                                        && ui.small_button("重试").clicked()
                                    {
                                        j.retry();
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
    }
}

impl SftpSession {
    pub(super) fn advance_transfers(&mut self, ctx: &egui::Context) {
        if self.status != TabStatus::Connected {
            if self.status != TabStatus::Connecting {
                for j in self.transfers.0.iter_mut().filter(|j| j.active()) {
                    j.cancel();
                    j.state = State::Failed("连接已断开，任务已停止".into());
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
            .find(|j| matches!(j.state, State::Waiting))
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
        let req = self.panel.prepare_command(j.cmd.clone());
        let id = req.id;
        j.state = State::Running(id, req.cancel.clone());
        if self.cmd_tx.send(req).is_err() {
            let err = "传输通道已关闭".to_string();
            self.panel.fail_command(id, false, err.clone());
            j.state = State::Failed(err);
        }
        ctx.request_repaint();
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
        s.transfers.0[1].retry();
        s.advance_transfers(&ctx);
        let req = rx.try_recv().unwrap();
        drop(s);
        assert!(req.cancel.load(Ordering::Relaxed));
        let (mut other, mut out) = session();
        other.advance_transfers(&ctx);
        assert!(out.try_recv().is_err());
    }
}
