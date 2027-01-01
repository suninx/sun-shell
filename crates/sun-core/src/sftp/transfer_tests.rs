//! 通过内存流验证 SFTP v3 的写入、关闭、重命名和失败清理。
use super::*;
use russh_sftp::{
    extensions,
    protocol::{
        Attrs, Data, Handle as FileHandle, Packet, SftpHandle, Status, StatusCode, Version,
    },
    server,
};
use std::collections::HashMap;
use std::sync::Mutex;

const TARGET: &str = "/dir/file";

#[derive(Default, Clone)]
struct MemoryServer {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    fail_io: bool,
    short_read: bool,
    fail_close: bool,
    posix: bool,
}

impl MemoryServer {
    async fn session(&self) -> SftpSession {
        let (client, server) = tokio::io::duplex(65536);
        server::run(server, self.clone()).await;
        SftpSession::new(client).await.unwrap()
    }

    fn replace(&self, from: &str, to: String) {
        let mut files = self.files.lock().unwrap();
        let bytes = files.remove(from).unwrap();
        files.insert(to, bytes);
    }
}

impl server::Handler for MemoryServer {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        let mut version = Version::new();
        if self.posix {
            version
                .extensions
                .insert(extensions::POSIX_RENAME.into(), "1".into());
        }
        Ok(version)
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<FileHandle, StatusCode> {
        if flags.contains(OpenFlags::WRITE) {
            assert!(path.starts_with("/dir/.sun-shell-"));
            if flags.contains(OpenFlags::CREATE) {
                assert!(flags.contains(OpenFlags::EXCLUDE));
                self.files.lock().unwrap().insert(path.clone(), Vec::new());
            } else {
                assert!(self.files.lock().unwrap().contains_key(&path));
            }
        }
        Ok(FileHandle {
            id,
            handle: path.into(),
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let files = self.files.lock().unwrap();
        let data = files.get(&path).ok_or(StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes {
                size: Some(data.len() as u64),
                ..Default::default()
            },
        })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        self.stat(id, path).await
    }

    async fn fstat(&mut self, id: u32, _: SftpHandle) -> Result<Attrs, StatusCode> {
        let mut response = self.stat(id, TARGET.into()).await?;
        if self.short_read {
            response.attrs.size = response.attrs.size.map(|size| size + 1);
        }
        Ok(response)
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        if self.fail_io {
            return Err(StatusCode::Failure);
        }
        let files = self.files.lock().unwrap();
        let data = &files[std::str::from_utf8(handle.as_bytes()).unwrap()];
        let start = offset as usize;
        if start >= data.len() {
            return Err(StatusCode::Eof);
        }
        Ok(Data {
            id,
            data: data[start..data.len().min(start + len as usize)].to_vec(),
        })
    }

    async fn write(
        &mut self,
        _: u32,
        file: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        if self.fail_io {
            return Err(StatusCode::Failure);
        }
        let mut files = self.files.lock().unwrap();
        let file = files
            .get_mut(std::str::from_utf8(file.as_bytes()).unwrap())
            .unwrap();
        assert_eq!(offset as usize, file.len());
        file.extend(data);
        Err(StatusCode::Ok)
    }

    async fn close(&mut self, _: u32, _: SftpHandle) -> Result<Status, StatusCode> {
        if self.fail_close {
            return Err(StatusCode::Failure);
        }
        Err(StatusCode::Ok)
    }

    async fn remove(&mut self, _: u32, path: String) -> Result<Status, StatusCode> {
        assert_ne!(path, TARGET);
        self.files.lock().unwrap().remove(&path);
        Err(StatusCode::Ok)
    }

    async fn rename(&mut self, _: u32, from: String, to: String) -> Result<Status, StatusCode> {
        assert!(!self.files.lock().unwrap().contains_key(&to));
        self.replace(&from, to);
        Err(StatusCode::Ok)
    }

    async fn extended(
        &mut self,
        _: u32,
        name: String,
        data: Vec<u8>,
    ) -> Result<Packet, StatusCode> {
        assert_eq!(name, extensions::POSIX_RENAME);
        let mut bytes = data.as_slice();
        let mut path = || {
            let len = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
            let name = std::str::from_utf8(&bytes[4..4 + len]).unwrap().to_owned();
            bytes = &bytes[4 + len..];
            name
        };
        self.replace(&path(), path());
        Err(StatusCode::Ok)
    }
}

async fn transfer(session: &SftpSession, cmd: SftpCommand) -> Result<(), String> {
    let notify: Notify = Arc::new(|| {});
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(session, 1, cmd, &tx, &notify, &AtomicBool::new(false), None).await
}

fn test_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sun-shell-transfer-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    dir
}

#[tokio::test]
async fn failed_transfers_leave_both_originals_and_remove_staging_files() {
    let dir = test_dir();
    let path = dir.join("file");
    std::fs::write(&path, b"local").unwrap();
    let server = MemoryServer {
        fail_io: true,
        ..Default::default()
    };
    server
        .files
        .lock()
        .unwrap()
        .insert(TARGET.into(), b"remote".to_vec());
    let session = server.session().await;
    for cmd in [
        SftpCommand::Download {
            remote: TARGET.into(),
            local: path.clone(),
            overwrite: true,
        },
        SftpCommand::Upload {
            remote_dir: "/dir".into(),
            local: path.clone(),
            overwrite: true,
        },
    ] {
        assert!(transfer(&session, cmd).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"local");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let files = server.files.lock().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[TARGET], b"remote");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn premature_eof_and_failed_close_prevent_replacement() {
    let dir = test_dir();
    let path = dir.join("file");
    std::fs::write(&path, b"local").unwrap();
    let mut server = MemoryServer {
        short_read: true,
        posix: true,
        ..Default::default()
    };
    server
        .files
        .lock()
        .unwrap()
        .insert(TARGET.into(), b"remote".to_vec());
    let download = SftpCommand::Download {
        remote: TARGET.into(),
        local: path.clone(),
        overwrite: true,
    };
    let err = transfer(&server.session().await, download)
        .await
        .unwrap_err();
    assert!(err.contains("传输不完整"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), b"local");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    server.fail_close = true;
    let upload = SftpCommand::Upload {
        remote_dir: "/dir".into(),
        local: path,
        overwrite: true,
    };
    let err = transfer(&server.session().await, upload).await.unwrap_err();
    assert!(err.contains("关闭远端文件失败"), "{err}");
    let files = server.files.lock().unwrap();
    assert_eq!(files[TARGET], b"remote");
    assert_eq!(files.len(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn successful_transfers_respect_overwrite_and_rename_capabilities() {
    let dir = test_dir();
    let path = dir.join("file");
    let mut server = MemoryServer::default();
    let session = server.session().await;
    let upload = |overwrite| SftpCommand::Upload {
        remote_dir: "/dir".into(),
        local: path.clone(),
        overwrite,
    };
    let download = |overwrite| SftpCommand::Download {
        remote: TARGET.into(),
        local: path.clone(),
        overwrite,
    };
    std::fs::write(&path, b"first").unwrap();
    transfer(&session, upload(false)).await.unwrap();
    std::fs::write(&path, b"second").unwrap();
    assert!(transfer(&session, upload(true))
        .await
        .unwrap_err()
        .contains("不支持原子替换"));
    assert!(transfer(&session, download(false)).await.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"second");
    server.posix = true;
    let session = server.session().await;
    assert!(transfer(&session, upload(false)).await.is_err());
    assert_eq!(server.files.lock().unwrap()[TARGET], b"first");
    transfer(&session, upload(true)).await.unwrap();
    assert_eq!(server.files.lock().unwrap().len(), 1);
    std::fs::write(&path, b"third").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
    }
    transfer(&session, download(true)).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"second");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o750
        );
    }
    std::fs::remove_file(&path).unwrap();
    transfer(&session, download(false)).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"second");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn rename_never_replaces_an_entry_created_after_listing() {
    let server = MemoryServer::default();
    let session = server.session().await;
    server.files.lock().unwrap().insert(TARGET.into(), vec![1]);
    server
        .files
        .lock()
        .unwrap()
        .insert("/dir/new".into(), vec![2]);
    let rename = |to: &str| SftpCommand::Rename {
        from: TARGET.into(),
        to: to.into(),
    };
    assert!(transfer(&session, rename("/dir/new"))
        .await
        .unwrap_err()
        .contains("已存在"));
    transfer(&session, rename("/dir/other")).await.unwrap();
    let files = server.files.lock().unwrap();
    assert_eq!(files["/dir/new"], [2]);
    assert_eq!(files["/dir/other"], [1]);
    assert!(!files.contains_key(TARGET));
}

#[tokio::test]
async fn cancellation_before_publish_preserves_original_and_cleans_temporary_file() {
    let server = MemoryServer::default();
    server.files.lock().unwrap().insert(TARGET.into(), vec![1]);
    let session = server.session().await;
    let local = test_dir().join("file");
    tokio::fs::write(&local, [2]).await.unwrap();
    for cmd in [
        SftpCommand::Upload {
            local: local.clone(),
            remote_dir: "/dir".into(),
            overwrite: true,
        },
        SftpCommand::Download {
            local: local.clone(),
            remote: TARGET.into(),
            overwrite: true,
        },
    ] {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let notify: Notify = Arc::new(move || flag.store(true, Ordering::Relaxed));
        let (tx, _rx) = mpsc::unbounded_channel();
        assert_eq!(
            handle_command(&session, 1, cmd, &tx, &notify, &cancel, None)
                .await
                .unwrap_err(),
            CANCELLED
        );
        assert_eq!(std::fs::read(&local).unwrap(), [2]);
        assert_eq!(server.files.lock().unwrap().len(), 1);
        assert_eq!(server.files.lock().unwrap()[TARGET], [1]);
        assert_eq!(
            std::fs::read_dir(local.parent().unwrap()).unwrap().count(),
            1
        );
    }
    std::fs::remove_dir_all(local.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn interrupted_transfers_verify_partial_bytes_and_resume_in_both_directions() {
    let dir = test_dir();
    let local = dir.join("file");
    let mut resume = Resume {
        path: dir.join("record.json"),
        restart: false,
    };
    let server = MemoryServer {
        posix: true,
        ..Default::default()
    };
    let session = server.session().await;
    let notify: Notify = Arc::new(|| {});
    let (tx, mut rx) = mpsc::unbounded_channel();
    let cancel = AtomicBool::new(false);
    let data = b"original-data";
    server
        .files
        .lock()
        .unwrap()
        .insert(TARGET.into(), data.to_vec());
    std::fs::write(&local, b"preserve").unwrap();
    let download = || SftpCommand::Download {
        remote: TARGET.into(),
        local: local.clone(),
        overwrite: true,
    };
    let stamp = Stamp::remote(session.metadata(TARGET).await.ok());
    let part = {
        let cp = Checkpoint::open(Some(&resume), stamp).unwrap();
        cp.save().unwrap();
        dir.join(cp.name())
    };
    std::fs::write(&part, b"broken").unwrap();
    let err = handle_command(
        &session,
        1,
        download(),
        &tx,
        &notify,
        &cancel,
        Some(&resume),
    )
    .await
    .unwrap_err();
    assert!(err.contains("从头传输"));
    assert_eq!(std::fs::read(&local).unwrap(), b"preserve");
    std::fs::write(&part, &data[..4]).unwrap();
    handle_command(
        &session,
        2,
        download(),
        &tx,
        &notify,
        &cancel,
        Some(&resume),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&local).unwrap(), data);
    assert!(!resume.path.exists());
    assert!(matches!(
        rx.try_recv().unwrap().event,
        SftpEvent::Progress { done: 4, .. }
    ));
    let upload = || SftpCommand::Upload {
        local: local.clone(),
        remote_dir: "/dir".into(),
        overwrite: true,
    };
    let tmp = {
        let cp = Checkpoint::open(
            Some(&resume),
            Stamp::local(std::fs::metadata(&local).unwrap()),
        )
        .unwrap();
        cp.save().unwrap();
        format!("/dir/{}", cp.name())
    };
    server.files.lock().unwrap().insert(tmp, data[..5].to_vec());
    handle_command(&session, 3, upload(), &tx, &notify, &cancel, Some(&resume))
        .await
        .unwrap();
    assert_eq!(server.files.lock().unwrap()[TARGET], data);
    assert!(!resume.path.exists());
    let cp = Checkpoint::open(Some(&resume), stamp).unwrap();
    cp.save().unwrap();
    drop(cp);
    server
        .files
        .lock()
        .unwrap()
        .insert(TARGET.into(), b"changed".to_vec());
    assert!(handle_command(
        &session,
        4,
        download(),
        &tx,
        &notify,
        &cancel,
        Some(&resume)
    )
    .await
    .is_err());
    resume.restart = true;
    handle_command(
        &session,
        5,
        download(),
        &tx,
        &notify,
        &cancel,
        Some(&resume),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&local).unwrap(), b"changed");
    std::fs::remove_dir_all(dir).unwrap();
}
