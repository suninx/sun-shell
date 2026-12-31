//! SFTP 文件传输：复用 SSH 会话的 `Handle` 打开 `sftp` 子系统。
//!
//! 每个打开的 SFTP 面板对应一个常驻任务，串行执行命令并回传事件。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use russh::client::Handle;
use russh_sftp::client::{Config as SftpConfig, SftpSession};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::ssh::ClientHandler;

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
#[derive(Debug)]
pub enum SftpCommand {
    Home,
    List { path: String },
    Download { remote: String, local: PathBuf },
    Upload { local: PathBuf, remote_dir: String },
    Delete { path: String, is_dir: bool },
    Mkdir { parent: String, name: String },
    Rename { from: String, to: String },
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
}

/// 带请求序号的 SFTP 事件（启动自动初始化使用 `id = 0`）。
#[derive(Debug)]
pub struct SftpResponse {
    pub id: u64,
    pub event: SftpEvent,
}

/// SFTP 任务回传给界面的事件。
#[derive(Debug)]
pub enum SftpEvent {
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
        Err(message) => emit(
            0,
            &events,
            &notify,
            SftpEvent::Error {
                message,
                operation: false,
            },
        ),
    }

    while let Some(req) = commands.recv().await {
        let is_operation = !req.command.is_listing();
        let req_id = req.id;
        if let Err(message) = handle_command(&session, req_id, req.command, &events, &notify).await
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
) -> Result<(), String> {
    match cmd {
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
        SftpCommand::Download { remote, local } => {
            download(sftp, id, &remote, &local, events, notify).await?;
            emit(id, events, notify, SftpEvent::Downloaded { remote, local });
        }
        SftpCommand::Upload { local, remote_dir } => {
            let name = local
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .ok_or_else(|| "无效的本地文件路径".to_string())?;
            let remote = join_remote(&remote_dir, &name);
            upload(sftp, id, &local, &remote, events, notify).await?;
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

async fn download(
    sftp: &SftpSession,
    id: u64,
    remote: &str,
    local: &std::path::Path,
    events: &mpsc::UnboundedSender<SftpResponse>,
    notify: &Notify,
) -> Result<(), String> {
    let mut remote_file = sftp
        .open(remote)
        .await
        .map_err(|e| format!("打开远端文件失败 {remote}: {e}"))?;
    let total = remote_file
        .metadata()
        .await
        .ok()
        .and_then(|m| m.size)
        .unwrap_or(0);
    let mut local_file = tokio::fs::File::create(local)
        .await
        .map_err(|e| format!("创建本地文件失败 {}: {e}", local.display()))?;

    let label = format!("下载 {}", basename(remote));
    let mut done: u64 = 0;
    let mut last_emit = Instant::now();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = remote_file
            .read(&mut buf)
            .await
            .map_err(|e| format!("读取远端文件失败: {e}"))?;
        if n == 0 {
            break;
        }
        local_file
            .write_all(&buf[..n])
            .await
            .map_err(|e| format!("写入本地文件失败: {e}"))?;
        done += n as u64;
        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            emit(
                id,
                events,
                notify,
                SftpEvent::Progress {
                    label: label.clone(),
                    done,
                    total,
                },
            );
            last_emit = Instant::now();
        }
    }
    local_file
        .flush()
        .await
        .map_err(|e| format!("写入本地文件失败: {e}"))?;
    emit(
        id,
        events,
        notify,
        SftpEvent::Progress {
            label,
            done,
            total: total.max(done),
        },
    );
    Ok(())
}

async fn upload(
    sftp: &SftpSession,
    id: u64,
    local: &std::path::Path,
    remote: &str,
    events: &mpsc::UnboundedSender<SftpResponse>,
    notify: &Notify,
) -> Result<(), String> {
    let mut local_file = tokio::fs::File::open(local)
        .await
        .map_err(|e| format!("打开本地文件失败 {}: {e}", local.display()))?;
    let total = local_file.metadata().await.map(|m| m.len()).unwrap_or(0);
    let mut remote_file = sftp
        .create(remote)
        .await
        .map_err(|e| format!("创建远端文件失败 {remote}: {e}"))?;

    let label = format!("上传 {}", basename(remote));
    let mut done: u64 = 0;
    let mut last_emit = Instant::now();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = local_file
            .read(&mut buf)
            .await
            .map_err(|e| format!("读取本地文件失败: {e}"))?;
        if n == 0 {
            break;
        }
        remote_file
            .write_all(&buf[..n])
            .await
            .map_err(|e| format!("写入远端文件失败: {e}"))?;
        done += n as u64;
        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            emit(
                id,
                events,
                notify,
                SftpEvent::Progress {
                    label: label.clone(),
                    done,
                    total,
                },
            );
            last_emit = Instant::now();
        }
    }
    remote_file
        .flush()
        .await
        .map_err(|e| format!("写入远端文件失败: {e}"))?;
    remote_file
        .close()
        .await
        .map_err(|e| format!("关闭远端文件失败: {e}"))?;
    emit(
        id,
        events,
        notify,
        SftpEvent::Progress {
            label,
            done,
            total: total.max(done),
        },
    );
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
