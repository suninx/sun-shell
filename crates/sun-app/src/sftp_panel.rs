//! SFTP 状态模型：处理 SFTP 任务回传的事件，维护远端目录状态（供 SFTP 双栏页面使用）。

use std::time::{Duration, Instant};
use sun_core::sftp::{
    basename, join_remote, parent_remote, RemoteEntry, SftpCommand, SftpEvent, SftpRequest,
    SftpResponse, TransferSample,
};

/// 选择保存原始索引，Shift 范围按当前可见排序计算。
#[derive(Default, Clone)]
pub struct Selection {
    indices: std::collections::BTreeSet<usize>,
    anchor: Option<usize>,
}

impl Selection {
    pub fn single(&self) -> Option<usize> {
        self.indices.first().copied().filter(|_| self.len() == 1)
    }

    pub fn len(&self) -> usize {
        self.indices.len()
    }

    pub fn contains(&self, row: usize) -> bool {
        self.indices.contains(&row)
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.indices.iter().copied()
    }

    pub fn set(&mut self, row: Option<usize>) {
        self.indices.clear();
        self.indices.extend(row);
        self.anchor = row;
    }

    pub fn click(&mut self, row: usize, order: &[usize], toggle: bool, range: bool, menu: bool) {
        if menu {
            if !self.contains(row) {
                self.set(Some(row));
            }
            return;
        }
        if range {
            if let Some((start, end)) = self.anchor.and_then(|anchor| {
                Some((
                    order.iter().position(|&i| i == anchor)?,
                    order.iter().position(|&i| i == row)?,
                ))
            }) {
                if !toggle {
                    self.indices.clear();
                }
                self.indices.extend(&order[start.min(end)..=start.max(end)]);
                return;
            }
        }
        if toggle {
            if !self.indices.insert(row) {
                self.indices.remove(&row);
            }
            self.anchor = Some(row);
        } else {
            self.set(Some(row));
        }
    }
}

/// 传输进度。
#[derive(Clone, Debug)]
pub struct Progress {
    pub label: String,
    pub done: u64,
    pub total: u64,
    pub verifying: bool,
}

/// 同一个请求内合并连续的小文件，切换队列任务或校验断点时重新计时。
#[derive(Default)]
struct TransferSpeed {
    since: Option<Instant>,
    bytes: u64,
    measured: Option<(Instant, u64)>,
}

impl TransferSpeed {
    fn record(&mut self, sample: TransferSample) {
        let since = *self.since.get_or_insert(sample.since);
        self.bytes += sample.bytes;
        let elapsed = sample.at.saturating_duration_since(since);
        // 尽快给出首个读数，之后约每半秒更新，避免数字频繁跳动。
        let interval = if self.measured.is_none() { 100 } else { 450 };
        if elapsed >= Duration::from_millis(interval) {
            let rate = (self.bytes as f64 / elapsed.as_secs_f64()).round() as u64;
            self.measured = Some((sample.at, rate));
            self.bytes = 0;
            self.since = Some(sample.at);
        }
    }

    fn current(&self, now: Instant) -> Option<u64> {
        let (at, rate) = self.measured?;
        Some(
            if now.saturating_duration_since(at) >= Duration::from_millis(1500) {
                0
            } else {
                rate
            },
        )
    }
}

/// 远端 SFTP 面板状态。
pub struct SftpPanel {
    pub cwd: String,
    pub entries: Vec<RemoteEntry>,
    pub selected: Selection,
    pub rename: Option<(String, String)>,
    pub tree: Option<sun_core::sftp::DeletePlan>,
    pub tree_error: Option<String>,
    select_after_refresh: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub op_error: Option<String>,
    pub progress: Option<Progress>,
    speed: TransferSpeed,
    pub status: Option<String>,
    /// 成功或失败的文件操作序号，供控制接口判断操作是否完成。
    pub op_seq: u64,
    /// 是否有文件操作正在执行，避免控制接口并发提交多个操作。
    pub operation_pending: bool,
    pub operation: &'static str,
    /// 完成的目录列表序号，供控制接口等待刷新结果。
    pub list_seq: u64,
    /// 下一个分配给 SFTP 命令的请求序号（0 保留给启动初始化）。
    next_req_id: u64,
    /// 当前正在等待响应的目录列表请求序号。
    pub pending_list_id: Option<u64>,
    /// 当前正在等待响应的文件操作请求序号。
    pub pending_op_id: Option<u64>,
}

impl Default for SftpPanel {
    fn default() -> Self {
        SftpPanel {
            cwd: "/".into(),
            entries: Vec::new(),
            selected: Selection::default(),
            rename: None,
            tree: None,
            tree_error: None,
            select_after_refresh: None,
            loading: false,
            error: None,
            op_error: None,
            progress: None,
            speed: TransferSpeed::default(),
            status: None,
            op_seq: 0,
            operation_pending: false,
            operation: "文件操作",
            list_seq: 0,
            next_req_id: 1,
            pending_list_id: None,
            pending_op_id: None,
        }
    }
}

impl SftpPanel {
    pub fn bytes_per_second(&self, now: Instant) -> Option<u64> {
        if !self.operation_pending {
            return None;
        }
        self.speed.current(now)
    }

    pub fn rename_command(&self, from: &str, name: &str) -> Result<SftpCommand, &'static str> {
        if self.is_busy() {
            return Err("请等待当前操作完成");
        }
        if name.trim().is_empty() || matches!(name, "." | "..") || name.contains(['/', '\0']) {
            return Err("请输入有效的单个文件名");
        }
        if !self
            .entries
            .iter()
            .any(|e| join_remote(&self.cwd, &e.name) == from)
        {
            return Err("原条目已变化，请重新选择");
        }
        if self.entries.iter().any(|e| e.name == name) {
            return Err("名称已存在，请更换名称");
        }
        Ok(SftpCommand::Rename {
            from: from.into(),
            to: join_remote(&self.cwd, name),
        })
    }

    /// 是否有目录列表或文件操作正在执行。
    pub fn is_busy(&self) -> bool {
        self.loading || self.operation_pending
    }

    /// 标记 SFTP 会话启动时的自动初始化（请求序号 0）。
    pub fn begin_init(&mut self) {
        self.pending_list_id = Some(0);
        self.loading = true;
        self.error = None;
    }

    /// 为即将发送的 SFTP 命令分配请求序号并更新待处理状态。
    pub fn prepare_command(&mut self, command: SftpCommand) -> SftpRequest {
        let id = self.next_req_id;
        self.next_req_id = self.next_req_id.wrapping_add(1).max(1);
        if command.is_listing() {
            self.pending_list_id = Some(id);
            self.loading = true;
            self.error = None;
        } else {
            self.pending_op_id = Some(id);
            self.operation = match &command {
                SftpCommand::ScanFolder(_) => "扫描目录",
                SftpCommand::CopyFolder { plan, .. } if plan.root().upload => "上传目录",
                SftpCommand::CopyFolder { .. } => "下载目录",
                SftpCommand::Upload { .. } => "上传",
                SftpCommand::Download { .. } => "下载",
                SftpCommand::Delete { .. } => "删除",
                SftpCommand::PreviewTree { .. } => "预览目录",
                SftpCommand::DeleteTree(_) => "递归删除",
                SftpCommand::Mkdir { .. } => "新建目录",
                SftpCommand::Rename { .. } => "重命名",
                _ => "文件操作",
            };
            self.operation_pending = true;
            self.error = None;
            self.op_error = None;
            self.progress = None;
            self.speed = TransferSpeed::default();
        }
        SftpRequest {
            id,
            command,
            cancel: Default::default(),
            resume: None,
        }
    }

    /// 命令发送失败时清理对应请求状态。
    pub fn fail_command(&mut self, id: u64, is_listing: bool, error: String) {
        if is_listing {
            if self.pending_list_id == Some(id) {
                self.pending_list_id = None;
                self.loading = false;
            }
        } else {
            if self.pending_op_id == Some(id) {
                self.pending_op_id = None;
                self.operation_pending = false;
            }
            self.progress = None;
            self.status = None;
            self.op_error = Some(error.clone());
        }
        self.error = Some(error);
    }

    /// 处理来自 SFTP 任务的响应；必要时返回一个后续命令（如刷新目录）。
    pub fn handle_response(&mut self, resp: SftpResponse) -> Option<SftpCommand> {
        let id = resp.id;
        match resp.event {
            SftpEvent::Ready { home } => {
                if self.pending_list_id.is_none_or(|p| p == id) {
                    self.cwd = home;
                    self.loading = true;
                    self.error = None;
                }
                None
            }
            SftpEvent::Listed { path, entries } => {
                if self.pending_list_id.is_some_and(|p| p != id) {
                    return None;
                }
                self.pending_list_id = None;
                self.list_seq = self.list_seq.wrapping_add(1);
                self.cwd = path;
                self.entries = entries;
                self.rename = None;
                let selected = self.select_after_refresh.take().and_then(|target| {
                    self.entries
                        .iter()
                        .position(|e| join_remote(&self.cwd, &e.name) == target)
                });
                self.selected.set(selected);
                self.loading = false;
                self.error = None;
                None
            }
            SftpEvent::Downloaded { remote, .. } => {
                if self.pending_op_id.is_some_and(|p| p != id) {
                    return None;
                }
                self.pending_op_id = None;
                self.op_seq = self.op_seq.wrapping_add(1);
                self.operation_pending = false;
                self.progress = None;
                self.status = Some(format!("已下载 {}", basename(&remote)));
                None
            }
            SftpEvent::Uploaded { name, .. } => {
                if self.pending_op_id.is_some_and(|p| p != id) {
                    return None;
                }
                self.pending_op_id = None;
                self.op_seq = self.op_seq.wrapping_add(1);
                self.operation_pending = false;
                self.progress = None;
                self.status = Some(format!("已上传 {name}"));
                Some(SftpCommand::List {
                    path: self.cwd.clone(),
                })
            }
            SftpEvent::FolderReady(_) | SftpEvent::FolderDone { .. } => {
                if self.pending_op_id != Some(id) {
                    return None;
                }
                self.pending_op_id = None;
                self.operation_pending = false;
                self.progress = None;
                self.op_seq = self.op_seq.wrapping_add(1);
                if let SftpEvent::FolderDone { root, report } = resp.event {
                    self.status = Some(format!(
                        "{} · {}",
                        if report.cancelled {
                            "已取消"
                        } else {
                            self.operation
                        },
                        report.summary()
                    ));
                    if root.upload && !self.loading {
                        return Some(SftpCommand::List {
                            path: self.cwd.clone(),
                        });
                    }
                }
                None
            }
            SftpEvent::TreePreview(plan) => {
                if self.pending_op_id != Some(id) {
                    return None;
                }
                self.pending_op_id = None;
                self.operation_pending = false;
                self.op_seq = self.op_seq.wrapping_add(1);
                self.tree = Some(plan);
                None
            }
            SftpEvent::Deleted { path } => {
                if self.pending_op_id.is_some_and(|p| p != id) {
                    return None;
                }
                self.pending_op_id = None;
                self.op_seq = self.op_seq.wrapping_add(1);
                self.operation_pending = false;
                self.status = Some(format!("已删除 {}", basename(&path)));
                if path == self.cwd {
                    // 当前目录被删除：回到父目录。
                    let parent = parent_remote(&path);
                    self.cwd = parent.clone();
                    Some(SftpCommand::List { path: parent })
                } else {
                    Some(SftpCommand::List {
                        path: self.cwd.clone(),
                    })
                }
            }
            SftpEvent::Mkdir { path } => {
                if self.pending_op_id.is_some_and(|p| p != id) {
                    return None;
                }
                self.pending_op_id = None;
                self.op_seq = self.op_seq.wrapping_add(1);
                self.operation_pending = false;
                self.status = Some(format!("已创建 {}", basename(&path)));
                Some(SftpCommand::List {
                    path: self.cwd.clone(),
                })
            }
            SftpEvent::Renamed { to, .. } => {
                if self.pending_op_id.is_some_and(|p| p != id) {
                    return None;
                }
                self.pending_op_id = None;
                self.op_seq = self.op_seq.wrapping_add(1);
                self.operation_pending = false;
                self.status = Some(format!("已重命名为 {}", basename(&to)));
                self.select_after_refresh = Some(to);
                Some(SftpCommand::List {
                    path: self.cwd.clone(),
                })
            }
            SftpEvent::FolderProgress { .. } => {
                if self.pending_op_id == Some(id) {
                    self.progress = None;
                }
                None
            }
            SftpEvent::Progress {
                label,
                done,
                total,
                sample,
            } => {
                if self.pending_op_id == Some(id) {
                    if let Some(sample) = sample {
                        self.speed.record(sample);
                    } else {
                        self.speed = TransferSpeed::default();
                    }
                    self.progress = Some(Progress {
                        label,
                        done,
                        total,
                        verifying: sample.is_none(),
                    });
                }
                None
            }
            SftpEvent::Error { message, operation } => {
                if operation {
                    if self.pending_op_id.is_some_and(|p| p != id) {
                        return None;
                    }
                    self.pending_op_id = None;
                    self.op_seq = self.op_seq.wrapping_add(1);
                    self.operation_pending = false;
                    self.op_error = Some(message.clone());
                    if self.operation == "递归删除" {
                        self.tree_error = Some(message);
                        return Some(SftpCommand::List {
                            path: self.cwd.clone(),
                        });
                    }
                    self.progress = None;
                } else {
                    if self.pending_list_id.is_some_and(|p| p != id) {
                        return None;
                    }
                    self.pending_list_id = None;
                    self.loading = false;
                }
                self.error = Some(message);
                None
            }
        }
    }
}

/// 人类可读的文件大小。
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Unix 时间戳 → 本地时间字符串。
pub fn format_time(ts: u32) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(ts as i64, 0).single() {
        Some(dt) => dt.format("%Y/%m/%d %H:%M").to_string(),
        None => "-".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_checks_source_conflicts_and_selects_refreshed_path() {
        let entry = |name: &str, is_dir| RemoteEntry {
            name: name.into(),
            is_dir,
            is_symlink: false,
            size: 0,
            modified: None,
        };
        let mut panel = SftpPanel {
            entries: vec![entry("a", true), entry("b", false)],
            ..Default::default()
        };
        for bad in ["", ".", "..", "a", "b", "dir/x", "\0"] {
            assert!(panel.rename_command("/a", bad).is_err());
        }
        assert!(panel.rename_command("/else/a", "c").is_err());
        let cmd = panel.rename_command("/b", "新文件").unwrap();
        let req = panel.prepare_command(cmd);
        assert!(panel.rename_command("/a", "c").is_err());
        panel.handle_response(SftpResponse {
            id: req.id,
            event: SftpEvent::Error {
                message: "权限不足".into(),
                operation: true,
            },
        });
        assert_eq!(panel.error.as_deref(), Some("权限不足"));
        let cmd = panel.rename_command("/a", "c").unwrap();
        let req = panel.prepare_command(cmd);
        let SftpCommand::Rename { from, to } = req.command else {
            panic!()
        };
        assert_eq!(to, "/c");
        let refresh = panel
            .handle_response(SftpResponse {
                id: req.id,
                event: SftpEvent::Renamed { from, to },
            })
            .unwrap();
        let req = panel.prepare_command(refresh);
        panel.handle_response(SftpResponse {
            id: req.id,
            event: SftpEvent::Listed {
                path: "/".into(),
                entries: vec![entry("b", false), entry("c", true)],
            },
        });
        assert_eq!(panel.selected.single(), Some(1));
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1024 * 1024 * 3 / 2), "1.5 MB");
    }

    #[test]
    fn speed_combines_small_files_and_expires_when_stalled() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut speed = TransferSpeed::default();
        let sample = |from, to, bytes| TransferSample {
            since: at(from),
            at: at(to),
            bytes,
        };
        speed.record(sample(0, 40, 40));
        assert_eq!(speed.current(at(40)), None);
        speed.record(sample(80, 120, 80));
        assert_eq!(speed.current(at(120)), Some(1000));
        speed.record(sample(120, 360, 120));
        assert_eq!(speed.current(at(360)), Some(1000));
        speed.record(sample(360, 600, 120));
        assert_eq!(speed.current(at(600)), Some(500));
        assert_eq!(speed.current(at(2200)), Some(0));
        speed.record(sample(600, 2600, 2048));
        assert_eq!(speed.current(at(2600)), Some(1024));
    }

    #[test]
    fn listing_and_operation_sequences_are_independent() {
        let mut panel = SftpPanel::default();
        panel.handle_response(SftpResponse {
            id: 0,
            event: SftpEvent::Listed {
                path: "/home/user".into(),
                entries: Vec::new(),
            },
        });
        assert_eq!(panel.list_seq, 1);
        assert_eq!(panel.op_seq, 0);

        panel.handle_response(SftpResponse {
            id: 0,
            event: SftpEvent::Error {
                message: "目录读取失败".into(),
                operation: false,
            },
        });
        assert_eq!(panel.op_seq, 0);

        panel.handle_response(SftpResponse {
            id: 1,
            event: SftpEvent::Error {
                message: "上传失败".into(),
                operation: true,
            },
        });
        assert_eq!(panel.op_seq, 1);
        assert_eq!(panel.op_error.as_deref(), Some("上传失败"));
    }

    #[test]
    fn stale_responses_are_ignored_and_fail_command_resets_state() {
        let mut panel = SftpPanel::default();
        let req1 = panel.prepare_command(SftpCommand::List {
            path: "/old".into(),
        });
        assert_eq!(req1.id, 1);
        assert!(panel.is_busy());

        let req2 = panel.prepare_command(SftpCommand::List {
            path: "/new".into(),
        });
        assert_eq!(req2.id, 2);

        // 旧请求响应到达不应提前结束 loading 或覆盖目录。
        panel.handle_response(SftpResponse {
            id: req1.id,
            event: SftpEvent::Listed {
                path: "/old".into(),
                entries: Vec::new(),
            },
        });
        assert!(panel.loading);
        assert_eq!(panel.list_seq, 0);

        panel.handle_response(SftpResponse {
            id: req2.id,
            event: SftpEvent::Listed {
                path: "/new".into(),
                entries: Vec::new(),
            },
        });
        assert!(!panel.loading);
        assert_eq!(panel.list_seq, 1);
        assert_eq!(panel.cwd, "/new");

        let op_req = panel.prepare_command(SftpCommand::Mkdir {
            parent: "/new".into(),
            name: "dir".into(),
        });
        assert!(panel.operation_pending);
        assert!(panel.is_busy());
        panel.fail_command(op_req.id, false, "通道关闭".into());
        assert!(!panel.operation_pending);
        assert!(!panel.is_busy());
        assert_eq!(panel.op_error.as_deref(), Some("通道关闭"));
    }
    #[test]
    fn selection_uses_visible_order_and_keeps_group_for_context_menu() {
        let mut sel = Selection::default();
        let order = [4, 1, 3, 0, 2];
        sel.click(0, &order, false, false, false);
        sel.click(1, &order, false, true, false);
        assert_eq!(sel.iter().collect::<Vec<_>>(), [0, 1, 3]);
        sel.click(3, &order, false, false, true);
        assert_eq!(sel.len(), 3);
        sel.click(3, &order, true, false, false);
        assert_eq!(sel.iter().collect::<Vec<_>>(), [0, 1]);
        sel.click(2, &order, true, true, false);
        assert_eq!(sel.iter().collect::<Vec<_>>(), [0, 1, 2, 3]);
        sel.click(4, &order, false, false, true);
        assert_eq!(sel.single(), Some(4));
        sel.set(None);
        sel.click(1, &order, false, true, false);
        assert_eq!(sel.single(), Some(1));
    }
}
