//! SFTP 文件传输：复用 SSH 会话的 `Handle` 打开 `sftp` 子系统。
//!
//! 每个打开的 SFTP 面板对应一个常驻任务，串行执行命令并回传事件。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use russh::client::Handle;
use russh_sftp::client::{Config as SftpConfig, SftpSession};
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::ssh::ClientHandler;
mod folder;
pub use folder::{transfer_name, Folder, FolderPlan, FolderReport};
mod resume;
mod tree;
pub use resume::Resume;
use resume::{verify_prefix, Checkpoint, Stamp};
use tokio::io::AsyncSeekExt;
pub use tree::DeletePlan;

/// 传输分块大小（读写缓冲）。
const CHUNK: usize = 256 * 1024;
/// 进度事件最小间隔。
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

/// 远端目录项。
#[derive(Clone, Debug)]
pub struct RemoteEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    /// Unix 时间戳（秒）。
    pub modified: Option<u32>,
}

/// 界面发给 SFTP 任务的命令。
#[derive(Clone, Debug)]
pub enum SftpCommand {
    ScanFolder(Folder),
    CopyFolder {
        plan: Arc<FolderPlan>,
        overwrite: bool,
    },
    PreviewTree {
        path: String,
    },
    DeleteTree(DeletePlan),
    Home,
    List {
        path: String,
    },
    Download {
        remote: String,
        local: PathBuf,
        overwrite: bool,
    },
    Upload {
        local: PathBuf,
        remote_dir: String,
        overwrite: bool,
    },
    Delete {
        path: String,
        is_dir: bool,
    },
    Mkdir {
        parent: String,
        name: String,
    },
    Rename {
        from: String,
        to: String,
    },
}

impl SftpCommand {
    /// 是否属于目录读取命令（`Home` / `List`）。
    pub fn is_listing(&self) -> bool {
        matches!(self, SftpCommand::Home | SftpCommand::List { .. })
    }
}

/// 带请求序号的 SFTP 命令，便于界面区分并发或过期响应。
#[derive(Debug)]
pub struct SftpRequest {
    pub id: u64,
    pub command: SftpCommand,
    pub cancel: Arc<AtomicBool>,
    pub resume: Option<Resume>,
}

/// 带请求序号的 SFTP 事件（启动自动初始化使用 `id = 0`）。
#[derive(Debug)]
pub struct SftpResponse {
    pub id: u64,
    pub event: SftpEvent,
}

/// 两次进度上报之间实际写入的数据，不包含已有断点。使用传输线程的时间，避免界面批量收取事件时误测速。
#[derive(Debug, Clone, Copy)]
pub struct TransferSample {
    pub since: Instant,
    pub at: Instant,
    pub bytes: u64,
}

/// SFTP 任务回传给界面的事件。
#[derive(Debug)]
pub enum SftpEvent {
    /// 整个目录的进度，与当前子文件的字节进度分开。扫描时总数未知。
    FolderProgress {
        processed: usize,
        total: Option<usize>,
    },
    FolderReady(Arc<FolderPlan>),
    FolderDone {
        root: Folder,
        report: Arc<FolderReport>,
    },
    TreePreview(DeletePlan),
    /// 子系统就绪，附带远端家目录。
    Ready {
        home: String,
    },
    Listed {
        path: String,
        entries: Vec<RemoteEntry>,
    },
    Downloaded {
        remote: String,
        local: PathBuf,
    },
    Uploaded {
        name: String,
        remote: String,
    },
    Deleted {
        path: String,
    },
    Mkdir {
        path: String,
    },
    Renamed {
        from: String,
        to: String,
    },
    Progress {
        label: String,
        done: u64,
        total: u64,
        /// 断点校验不属于上传或下载。
        sample: Option<TransferSample>,
    },
    Error {
        message: String,
        /// 是否来自文件操作，而非目录导航或初始化。
        operation: bool,
    },
}

type Notify = Arc<dyn Fn() + Send + Sync>;

fn emit(id: u64, events: &mpsc::UnboundedSender<SftpResponse>, notify: &Notify, event: SftpEvent) {
    let _ = events.send(SftpResponse { id, event });
    notify();
}

/// 在给定 SSH 连接上打开 SFTP 子系统并处理命令，直到命令通道关闭。
pub async fn run_sftp(
    handle: Arc<Handle<ClientHandler>>,
    mut commands: mpsc::UnboundedReceiver<SftpRequest>,
    events: mpsc::UnboundedSender<SftpResponse>,
    notify: Notify,
) {
    let session = match open_session(&handle).await {
        Ok(s) => s,
        Err(message) => {
            emit(
                0,
                &events,
                &notify,
                SftpEvent::Error {
                    message,
                    operation: false,
                },
            );
            return;
        }
    };

    let home = session
        .canonicalize(".")
        .await
        .unwrap_or_else(|_| "/".to_string());
    emit(0, &events, &notify, SftpEvent::Ready { home: home.clone() });
    // 就绪后立刻列出家目录。
    match list_dir(&session, &home).await {
        Ok(entries) => emit(
            0,
            &events,
            &notify,
            SftpEvent::Listed {
                path: home,
                entries,
            },
        ),
        Err(message) => {
            emit(
                0,
                &events,
                &notify,
                SftpEvent::Error {
                    message,
                    operation: false,
                },
            );
            return;
        }
    }

    while let Some(req) = commands.recv().await {
        let is_operation = !req.command.is_listing();
        let req_id = req.id;
        if let Err(message) = handle_command(
            &session,
            req_id,
            req.command,
            &events,
            &notify,
            &req.cancel,
            req.resume.as_ref(),
        )
        .await
        {
            emit(
                req_id,
                &events,
                &notify,
                SftpEvent::Error {
                    message,
                    operation: is_operation,
                },
            );
        }
    }
}

async fn open_session(handle: &Handle<ClientHandler>) -> Result<SftpSession, String> {
    let channel = handle
        .channel_open_session()
        .await
        .map_err(|e| format!("打开 SFTP 通道失败: {e}"))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| format!("请求 sftp 子系统失败: {e}"))?;
    // 大文件传输调优：更高的写并发 / 更大的写包 / 更宽松的请求超时，
    // 否则默认 10s 的排队超时和 16 个 32KB 写请求会成为吞吐瓶颈。
    let config = SftpConfig {
        max_packet_len: 262_144,
        max_concurrent_reads: 32,
        max_concurrent_writes: 64,
        max_write_packet_len: 65_536,
        request_timeout_secs: 120,
    };
    SftpSession::new_with_config(channel.into_stream(), config)
        .await
        .map_err(|e| format!("初始化 SFTP 会话失败: {e}"))
}

async fn handle_command(
    sftp: &SftpSession,
    id: u64,
    cmd: SftpCommand,
    events: &mpsc::UnboundedSender<SftpResponse>,
    notify: &Notify,
    cancel: &AtomicBool,
    resume: Option<&Resume>,
) -> Result<(), String> {
    let transfer = Transfer {
        id,
        events,
        notify,
        cancel,
        resume,
    };
    match cmd {
        SftpCommand::ScanFolder(root) => {
            let plan = root.scan(sftp, &transfer).await?;
            emit(id, events, notify, SftpEvent::FolderReady(Arc::new(plan)));
        }
        SftpCommand::CopyFolder { plan, overwrite } => {
            let report = plan.copy(sftp, overwrite, &transfer).await;
            emit(
                id,
                events,
                notify,
                SftpEvent::FolderDone {
                    root: plan.root().clone(),
                    report: Arc::new(report),
                },
            );
        }
        SftpCommand::PreviewTree { path } => {
            let plan = DeletePlan::scan(sftp, path).await?;
            emit(id, events, notify, SftpEvent::TreePreview(plan));
        }
        SftpCommand::DeleteTree(plan) => {
            let path = plan.root().to_owned();
            plan.remove(sftp).await?;
            emit(id, events, notify, SftpEvent::Deleted { path });
        }
        SftpCommand::Home => {
            let home = sftp
                .canonicalize(".")
                .await
                .map_err(|e| format!("获取远端家目录失败: {e}"))?;
            let entries = list_dir(sftp, &home).await?;
            emit(
                id,
                events,
                notify,
                SftpEvent::Listed {
                    path: home,
                    entries,
                },
            );
        }
        SftpCommand::List { path } => {
            let entries = list_dir(sftp, &path).await?;
            emit(id, events, notify, SftpEvent::Listed { path, entries });
        }
        SftpCommand::Download {
            remote,
            local,
            overwrite,
        } => {
            let tmp = download(sftp, &remote, &local, &transfer).await?;
            publish_download(&tmp, &local, overwrite).await?;
            emit(id, events, notify, SftpEvent::Downloaded { remote, local });
        }
        SftpCommand::Upload {
            local,
            remote_dir,
            overwrite,
        } => {
            let name = local
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .ok_or_else(|| "无效的本地文件路径".to_string())?;
            let remote = join_remote(&remote_dir, &name);
            upload_file(sftp, &local, &remote, overwrite, &transfer).await?;
            emit(id, events, notify, SftpEvent::Uploaded { name, remote });
        }
        SftpCommand::Delete { path, is_dir } => {
            if is_dir {
                sftp.remove_dir(&path)
                    .await
                    .map_err(|e| format!("删除目录失败 {path}: {e}"))?;
            } else {
                sftp.remove_file(&path)
                    .await
                    .map_err(|e| format!("删除文件失败 {path}: {e}"))?;
            }
            emit(id, events, notify, SftpEvent::Deleted { path });
        }
        SftpCommand::Mkdir { parent, name } => {
            let path = join_remote(&parent, &name);
            sftp.create_dir(&path)
                .await
                .map_err(|e| format!("创建目录失败 {path}: {e}"))?;
            emit(id, events, notify, SftpEvent::Mkdir { path });
        }
        SftpCommand::Rename { from, to } => {
            // 使用标准 SFTP rename 保留目标，包含列表刷新后新出现的条目和悬空链接。
            match sftp.symlink_metadata(&to).await {
                Ok(_) => return Err(format!("目标已存在 {to}")),
                Err(russh_sftp::client::error::Error::Status(status))
                    if status.status_code == russh_sftp::protocol::StatusCode::NoSuchFile => {}
                Err(e) => return Err(format!("无法检查目标 {to}: {e}")),
            }
            sftp.rename(&from, &to)
                .await
                .map_err(|e| format!("重命名失败 {from} -> {to}: {e}"))?;
            emit(id, events, notify, SftpEvent::Renamed { from, to });
        }
    }
    Ok(())
}

async fn list_dir(sftp: &SftpSession, path: &str) -> Result<Vec<RemoteEntry>, String> {
    let mut entries: Vec<RemoteEntry> = sftp
        .read_dir(path)
        .await
        .map_err(|e| format!("读取目录失败 {path}: {e}"))?
        .map(|entry| {
            let meta = entry.metadata();
            RemoteEntry {
                name: entry.file_name(),
                is_dir: meta.is_dir(),
                is_symlink: meta.is_symlink(),
                size: meta.size.unwrap_or(0),
                modified: meta.mtime,
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

pub const CANCELLED: &str = "传输已取消";

struct Transfer<'a> {
    id: u64,
    events: &'a mpsc::UnboundedSender<SftpResponse>,
    notify: &'a Notify,
    cancel: &'a AtomicBool,
    resume: Option<&'a Resume>,
}

impl Transfer<'_> {
    fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }
}

/// 写入同目录独占临时文件。传输、刷新及关闭全部成功后，调用方才发布目标。
async fn download(
    sftp: &SftpSession,
    remote: &str,
    local: &std::path::Path,
    transfer: &Transfer<'_>,
) -> Result<PathBuf, String> {
    transfer.check()?;
    let mut source = sftp
        .open(remote)
        .await
        .map_err(|e| format!("打开远端文件失败 {remote}: {e}"))?;
    let stamp = Stamp::remote(source.metadata().await.ok());
    let total = stamp.size;
    let cp = Checkpoint::open(transfer.resume, stamp)?;
    let tmp = local.with_file_name(cp.name());
    let mut offset = 0;
    let mut reuse = false;
    if cp.existing {
        match tokio::fs::symlink_metadata(&tmp).await {
            Ok(m) if m.is_file() => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if m.nlink() != 1 {
                        return Err("续传文件存在其他硬链接，拒绝写入".into());
                    }
                }
                offset = m.len();
                reuse = true;
            }
            Ok(_) => return Err("续传目标不是普通文件".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
        if cp.restart && reuse {
            reuse = false;
            tokio::fs::remove_file(&tmp)
                .await
                .map_err(|e| e.to_string())?;
            offset = 0;
        }
    }
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).read(reuse).create_new(!reuse);
    #[cfg(unix)]
    options.mode(0o600);
    let mut dest = options
        .open(&tmp)
        .await
        .map_err(|e| format!("创建本地临时文件失败 {}: {e}", tmp.display()))?;
    let result = async {
        if reuse {
            let m = dest.metadata().await.map_err(|e| e.to_string())?;
            if !m.is_file() || m.len() != offset {
                return Err(resume::CHANGED.into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let path_info = tokio::fs::symlink_metadata(&tmp)
                    .await
                    .map_err(|e| e.to_string())?;
                if m.nlink() != 1 || (m.ino(), m.dev()) != (path_info.ino(), path_info.dev()) {
                    return Err(resume::CHANGED.into());
                }
            }
        }
        cp.save()?;
        verify_prefix(&mut source, &mut dest, offset, total, transfer).await?;
        copy_progress(
            &mut source,
            &mut dest,
            total,
            format!("下载 {}", basename(remote)),
            transfer,
            offset,
        )
        .await?;
        if transfer.resume.is_some() && stamp != Stamp::remote(source.metadata().await.ok()) {
            return Err(resume::CHANGED.into());
        }
        source
            .close()
            .await
            .map_err(|e| format!("关闭远端文件失败: {e}"))?;
        dest.sync_all()
            .await
            .map_err(|e| format!("同步本地文件失败: {e}"))
    }
    .await;
    drop(dest);
    if let Err(e) = result.and_then(|_| transfer.check()) {
        if !cp.keep(&e) {
            let _ = tokio::fs::remove_file(&tmp).await;
            cp.clear();
        }
        return Err(e);
    }
    cp.clear();
    Ok(tmp)
}

async fn replace_download(tmp: &std::path::Path, local: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match tokio::fs::symlink_metadata(local).await {
            Ok(meta) if meta.is_file() => {
                let mode = meta.permissions().mode() & 0o777;
                tokio::fs::set_permissions(tmp, std::fs::Permissions::from_mode(mode)).await?;
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    tokio::fs::rename(tmp, local).await
}

async fn publish_download(
    tmp: &std::path::Path,
    local: &std::path::Path,
    overwrite: bool,
) -> Result<(), String> {
    let result = if overwrite {
        replace_download(tmp, local).await
    } else {
        // 原子地创建新目录项，防止传输期间出现的同名文件被覆盖。
        tokio::fs::hard_link(tmp, local).await
    };
    if !overwrite || result.is_err() {
        let _ = tokio::fs::remove_file(tmp).await;
    }
    result.map_err(|e| format!("保存下载文件失败 {}: {e}", local.display()))
}

async fn upload_file(
    sftp: &SftpSession,
    local: &std::path::Path,
    remote: &str,
    overwrite: bool,
    transfer: &Transfer<'_>,
) -> Result<(), String> {
    let tmp = upload(sftp, local, remote, transfer).await?;
    if let Err(e) = publish_upload(sftp, &tmp, remote, overwrite).await {
        let _ = sftp.remove_file(&tmp).await;
        return Err(e);
    }
    Ok(())
}

async fn upload(
    sftp: &SftpSession,
    local: &std::path::Path,
    remote: &str,
    transfer: &Transfer<'_>,
) -> Result<String, String> {
    transfer.check()?;
    let mut source = tokio::fs::File::open(local)
        .await
        .map_err(|e| format!("打开本地文件失败 {}: {e}", local.display()))?;
    let stamp = Stamp::local(source.metadata().await.map_err(|e| e.to_string())?);
    let total = stamp.size;
    let cp = Checkpoint::open(transfer.resume, stamp)?;
    let tmp = cp.name();
    let tmp = match remote.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/{tmp}"),
        None => tmp,
    };
    let mut attrs = FileAttributes::empty();
    // 替换已有文件时保留其普通权限位，避免可执行文件丢失执行权限。
    attrs.permissions = sftp
        .metadata(remote)
        .await
        .ok()
        .and_then(|m| m.permissions)
        .map(|m| m & 0o777);
    let mut offset = 0;
    let mut flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
    if cp.existing {
        match sftp.symlink_metadata(&tmp).await {
            Ok(m) if !m.is_symlink() && !m.is_dir() => {
                if cp.restart {
                    sftp.remove_file(&tmp)
                        .await
                        .map_err(|e| format!("清理断点失败 {e}"))?;
                } else {
                    offset = m.size.ok_or("无法读取续传长度")?;
                    let mut part = sftp
                        .open(&tmp)
                        .await
                        .map_err(|e| format!("无法打开续传文件 {e}"))?;
                    verify_prefix(&mut source, &mut part, offset, total, transfer).await?;
                    part.close().await.map_err(|e| e.to_string())?;
                    flags = OpenFlags::WRITE;
                }
            }
            Ok(_) => return Err("续传目标不是普通文件".into()),
            Err(russh_sftp::client::error::Error::Status(s))
                if s.status_code == russh_sftp::protocol::StatusCode::NoSuchFile => {}
            Err(e) => return Err(format!("读取断点失败 {e}")),
        }
    }
    let mut dest = sftp
        .open_with_flags_and_attributes(&tmp, flags, attrs)
        .await
        .map_err(|e| format!("创建远端临时文件失败 {tmp}: {e}"))?;
    let result = async {
        cp.save()?;
        if offset > 0 {
            dest.seek(std::io::SeekFrom::Start(offset))
                .await
                .map_err(|e| e.to_string())?;
        }
        copy_progress(
            &mut source,
            &mut dest,
            total,
            format!("上传 {}", basename(remote)),
            transfer,
            offset,
        )
        .await?;
        if transfer.resume.is_some()
            && stamp != Stamp::local(source.metadata().await.map_err(|e| e.to_string())?)
        {
            return Err(resume::CHANGED.into());
        }
        Ok(())
    }
    .await;
    let close = dest
        .close()
        .await
        .map_err(|e| format!("关闭远端文件失败: {e}"));
    if let Err(e) = result.and(close).and_then(|_| transfer.check()) {
        if !cp.keep(&e) {
            let _ = sftp.remove_file(&tmp).await;
            cp.clear();
        }
        return Err(e);
    }
    cp.clear();
    Ok(tmp)
}

async fn publish_upload(
    sftp: &SftpSession,
    tmp: &str,
    remote: &str,
    overwrite: bool,
) -> Result<(), String> {
    if overwrite
        && sftp
            .posix_rename(tmp, remote)
            .await
            .map_err(|e| format!("原子替换远端文件失败 {remote}: {e}"))?
    {
        return Ok(());
    }
    // SFTP v3 标准 rename 仅用于新增文件，绝不先删除原文件。
    if sftp
        .try_exists(remote)
        .await
        .map_err(|e| format!("检查远端目标失败 {remote}: {e}"))?
    {
        return Err(if overwrite {
            format!("服务器不支持原子替换，已保留原文件 {remote}")
        } else {
            format!("远端文件已存在，未覆盖 {remote}")
        });
    }
    sftp.rename(tmp, remote)
        .await
        .map_err(|e| format!("保存远端文件失败 {remote}: {e}"))
}

async fn copy_progress(
    source: &mut (impl AsyncRead + Unpin),
    dest: &mut (impl AsyncWrite + Unpin),
    total: Option<u64>,
    label: String,
    transfer: &Transfer<'_>,
    mut done: u64,
) -> Result<(), String> {
    let (id, events, notify) = (transfer.id, transfer.events, transfer.notify);
    let mut last_emit = Instant::now();
    let mut last_done = done;
    let mut report = |done: u64, finished: bool| {
        let at = Instant::now();
        if !finished && at.duration_since(last_emit) < PROGRESS_INTERVAL {
            return;
        }
        let sample = TransferSample {
            since: last_emit,
            at,
            bytes: done - last_done,
        };
        emit(
            id,
            events,
            notify,
            SftpEvent::Progress {
                label: label.clone(),
                done,
                total: if finished { done } else { total.unwrap_or(0) },
                sample: Some(sample),
            },
        );
        last_emit = at;
        last_done = done;
    };
    let mut buf = vec![0u8; CHUNK];
    loop {
        transfer.check()?;
        let n = source
            .read(&mut buf)
            .await
            .map_err(|e| format!("{label} 读取失败: {e}"))?;
        if n == 0 {
            break;
        }
        transfer.check()?;
        dest.write_all(&buf[..n])
            .await
            .map_err(|e| format!("{label} 写入失败: {e}"))?;
        done += n as u64;
        report(done, false);
    }
    dest.flush()
        .await
        .map_err(|e| format!("{label} 写入失败: {e}"))?;
    if let Some(expected) = total {
        if done != expected {
            return Err(format!(
                "{label} 传输不完整，预期 {expected} 字节，实际 {done} 字节"
            ));
        }
    }
    report(done, true);
    Ok(())
}

/// 拼接远端 POSIX 路径。
pub fn join_remote(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// 取路径最后一段。
pub fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// 返回上一级目录。
pub fn parent_remote(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(idx) => trimmed[..idx].to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_and_navigates() {
        assert_eq!(join_remote("/", "etc"), "/etc");
        assert_eq!(join_remote("/home", "ubuntu"), "/home/ubuntu");
        assert_eq!(join_remote("/home/", "ubuntu"), "/home/ubuntu");
        assert_eq!(parent_remote("/home/ubuntu"), "/home");
        assert_eq!(parent_remote("/home"), "/");
        assert_eq!(parent_remote("/"), "/");
        assert_eq!(basename("/var/log/syslog"), "syslog");
    }
}

#[cfg(test)]
mod transfer_tests;
