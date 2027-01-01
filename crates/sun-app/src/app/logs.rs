//! 仅保存允许的事件类型和错误分类。终端数据、凭据、文件路径和服务端原文不进入日志。
use super::*;
use chrono::{DateTime, Local};
use sftp::SftpEvent;

const LIMIT: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Ok,
    Failed,
    Closed,
    Cancelled,
}

impl Outcome {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "成功",
            Self::Failed => "失败",
            Self::Closed => "已断开",
            Self::Cancelled => "已取消",
        }
    }
}

struct Entry {
    time: DateTime<Local>,
    host: String,
    action: &'static str,
    outcome: Outcome,
    detail: &'static str,
}

#[derive(Default)]
pub(super) struct EventLog {
    rows: VecDeque<Entry>,
    query: String,
    hours: i64,
    outcome: Option<Outcome>,
}

fn reason(msg: &str) -> &'static str {
    let lower = msg.to_lowercase();
    for (key, detail) in [
        ("超时", "请求超时"),
        ("timeout", "请求超时"),
        ("timed out", "请求超时"),
        ("主机密钥", "主机密钥校验失败"),
        ("known_hosts", "无法保存主机密钥"),
        ("私钥", "无法读取私钥"),
        ("认证", "身份认证失败"),
        ("凭据", "缺少可用凭据"),
        ("permission", "权限不足"),
        ("权限", "权限不足"),
        ("refused", "连接被拒绝"),
        ("已存在", "目标已存在"),
        ("覆盖", "无法覆盖目标"),
        ("no such", "找不到文件或目录"),
        ("not found", "找不到文件或目录"),
        ("不完整", "传输不完整"),
        ("space", "空间不足"),
        ("创建", "无法创建文件或目录"),
        ("读取", "读取失败"),
        ("写入", "写入失败"),
        ("打开", "无法打开文件或通道"),
        ("关闭", "通道已关闭"),
        ("连接", "连接失败"),
    ] {
        if lower.contains(key) {
            return detail;
        }
    }
    "操作失败，详情请查看对应会话"
}

impl EventLog {
    fn add(&mut self, p: &Profile, action: &'static str, outcome: Outcome, detail: &'static str) {
        let host = if p
            .host
            .chars()
            .all(|c| c.is_alphanumeric() || ".:-_%[]".contains(c))
        {
            format!("{} · {}", p.host, p.port)
        } else {
            "已隐藏主机".into()
        };
        self.rows.push_front(Entry {
            time: Local::now(),
            host,
            action,
            outcome,
            detail,
        });
        self.rows.truncate(LIMIT);
    }
    pub(super) fn closed(&mut self, p: &Profile, action: &'static str, status: &TabStatus) {
        if matches!(status, TabStatus::Connecting | TabStatus::Connected) {
            self.add(p, action, Outcome::Closed, "用户关闭会话");
        }
    }
    pub(super) fn connection(&mut self, p: &Profile, event: &SessionEvent, sftp: bool) {
        let action = if sftp { "SFTP 连接" } else { "SSH 连接" };
        match event {
            SessionEvent::Connected { .. } if !sftp => self.add(p, action, Outcome::Ok, ""),
            SessionEvent::Closed { .. } => self.add(
                p,
                if sftp { "SFTP 断开" } else { "SSH 断开" },
                Outcome::Closed,
                "会话结束",
            ),
            SessionEvent::Error(e) => self.add(p, action, Outcome::Failed, reason(e)),
            SessionEvent::HostKeyMismatch { .. } => {
                self.add(p, "主机校验", Outcome::Failed, "主机密钥已变更")
            }
            SessionEvent::HostKeyPersistError { .. } => {
                self.add(p, "主机校验", Outcome::Failed, "无法保存主机密钥")
            }
            _ => {}
        }
    }
    pub(super) fn sftp(&mut self, p: &Profile, r: &SftpResponse, operation: &'static str) {
        let action = match &r.event {
            SftpEvent::Listed { .. } if r.id == 0 => "SFTP 连接",
            SftpEvent::Downloaded { .. } => "下载",
            SftpEvent::Uploaded { .. } => "上传",
            SftpEvent::Deleted { .. } => "删除",
            SftpEvent::Renamed { .. } => "重命名",
            SftpEvent::Mkdir { .. } => "新建目录",
            SftpEvent::Error {
                message,
                operation: op,
            } => {
                let action = if *op {
                    operation
                } else if r.id == 0 {
                    "SFTP 连接"
                } else {
                    "列目录"
                };
                if message == sftp::CANCELLED {
                    self.add(p, action, Outcome::Cancelled, "");
                } else {
                    self.add(p, action, Outcome::Failed, reason(message));
                }
                return;
            }
            _ => return,
        };
        self.add(p, action, Outcome::Ok, "");
    }

    fn filtered(&self) -> impl Iterator<Item = &Entry> {
        let start = Local::now() - chrono::Duration::hours(self.hours);
        let query = self.query.trim().to_lowercase();
        self.rows.iter().filter(move |r| {
            (self.hours == 0 || r.time >= start)
                && self.outcome.is_none_or(|o| r.outcome == o)
                && r.host.to_lowercase().contains(&query)
        })
    }

    pub(super) fn ui(&mut self, ui: &mut Ui) {
        Frame::new().inner_margin(18.).show(ui, |ui| {
            ui.heading("连接与传输日志");
            ui.weak("仅在本次运行中保留最近 1000 条事件，已省略账号、命令和文件路径。");
            ui.add_space(10.);
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("搜索主机或端口"));
                for (h, label) in [
                    (0, "全部时间"),
                    (1, "1 小时"),
                    (24, "24 小时"),
                    (168, "7 天"),
                ] {
                    ui.selectable_value(&mut self.hours, h, label);
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.outcome, None, "全部结果");
                for o in [
                    Outcome::Ok,
                    Outcome::Failed,
                    Outcome::Closed,
                    Outcome::Cancelled,
                ] {
                    ui.selectable_value(&mut self.outcome, Some(o), o.label());
                }
                if ui.button("清空日志").clicked() {
                    self.rows.clear();
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                let mut any = false;
                for r in self.filtered() {
                    any = true;
                    ui.horizontal_wrapped(|ui| {
                        ui.weak(r.time.format("%m-%d %H:%M:%S").to_string());
                        ui.colored_label(
                            if r.outcome == Outcome::Failed {
                                Palette::RED
                            } else {
                                Palette::CYAN
                            },
                            r.outcome.label(),
                        );
                        ui.strong(r.action);
                        ui.label(&r.host);
                        ui.weak(r.detail);
                    });
                }
                if !any {
                    ui.weak("暂无符合条件的事件");
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn log_filters_out_secrets_data_progress_and_stale_entries() {
        let mut log = EventLog::default();
        let p = Profile::new("secret", "db.test", "secret");
        log.connection(&p, &SessionEvent::Data(b"secret".to_vec()), false);
        log.connection(
            &p,
            &SessionEvent::Error("读取私钥失败 /secret".into()),
            false,
        );
        log.sftp(
            &p,
            &SftpResponse {
                id: 1,
                event: SftpEvent::Downloaded {
                    remote: "/secret".into(),
                    local: "secret".into(),
                },
            },
            "下载",
        );
        assert_eq!(log.rows.len(), 2);
        assert!(log
            .rows
            .iter()
            .all(|r| !r.host.contains("secret") && !r.detail.contains("secret")));
        log.query = "DB.".into();
        log.outcome = Some(Outcome::Failed);
        assert_eq!(log.filtered().next().unwrap().detail, "无法读取私钥");
        log.rows[1].time -= chrono::Duration::hours(2);
        log.hours = 1;
        assert_eq!(log.filtered().count(), 0);
        log.query = "other".into();
        log.outcome = None;
        assert_eq!(log.filtered().count(), 0);
    }
}
