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
    dirs: Arc<Mutex<std::collections::BTreeSet<String>>>,
    read_dir: bool,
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
            assert!(path.starts_with("/dir/") && basename(&path).starts_with(".sun-shell-"));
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
        if self.dirs.lock().unwrap().contains(&path) {
            let mut attrs = FileAttributes::empty();
            attrs.set_dir(true);
            return Ok(Attrs { id, attrs });
        }
        let files = self.files.lock().unwrap();
        let data = files.get(&path).ok_or(StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes {
                size: Some(data.len() as u64),
                permissions: Some(0o100644),
                ..Default::default()
            },
        })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        self.stat(id, path).await
    }

    async fn mkdir(
        &mut self,
        _: u32,
        path: String,
        _: FileAttributes,
    ) -> Result<Status, StatusCode> {
        self.dirs.lock().unwrap().insert(path);
        Err(StatusCode::Ok)
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<FileHandle, StatusCode> {
        self.read_dir = false;
        Ok(FileHandle {
            id,
            handle: path.into(),
        })
    }

    async fn readdir(
        &mut self,
        id: u32,
        h: SftpHandle,
    ) -> Result<russh_sftp::protocol::Name, StatusCode> {
        if std::mem::replace(&mut self.read_dir, true) {
            return Err(StatusCode::Eof);
        }
        let path = std::str::from_utf8(h.as_bytes()).unwrap();
        let dirs = self.dirs.lock().unwrap();
        let files = self.files.lock().unwrap();
        let names = dirs
            .iter()
            .chain(files.keys())
            .filter(|s| parent_remote(s) == path)
            .map(|s| russh_sftp::protocol::File::dummy(basename(s)))
            .collect::<Vec<_>>();
        if names.is_empty() {
            return Err(StatusCode::Eof);
        }
        Ok(russh_sftp::protocol::Name { id, files: names })
    }

    async fn fstat(&mut self, id: u32, h: SftpHandle) -> Result<Attrs, StatusCode> {
        let mut response = self
            .stat(id, std::str::from_utf8(h.as_bytes()).unwrap().into())
            .await?;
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
        SftpEvent::Progress {
            done: 4,
            sample: None,
            ..
        }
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
    // 续传的网速只统计新数据，校验和最后一次强制上报都不能重复计数。
    let mut transferred = HashMap::<u64, u64>::new();
    while let Ok(response) = rx.try_recv() {
        if let SftpEvent::Progress {
            sample: Some(sample),
            ..
        } = response.event
        {
            *transferred.entry(response.id).or_default() += sample.bytes;
        }
    }
    assert_eq!(transferred[&2], data.len() as u64 - 4);
    assert_eq!(transferred[&3], data.len() as u64 - 5);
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

#[tokio::test]
async fn folder_round_trip_keeps_empty_dirs_and_groups_conflicts() {
    let server = MemoryServer {
        posix: true,
        ..Default::default()
    };
    let s = server.session().await;
    let dir = test_dir();
    let local = dir.join("dir");
    std::fs::create_dir_all(local.join("nested/空目录")).unwrap();
    std::fs::write(local.join("file"), b"original").unwrap();
    std::fs::write(local.join("nested/new"), b"nested").unwrap();
    let up = Folder {
        upload: true,
        local: local.clone(),
        remote: "/dir".into(),
    };
    let notify: Notify = Arc::new(|| {});
    let (tx, mut rx) = mpsc::unbounded_channel();
    let cancel = AtomicBool::new(false);
    let resume = Resume {
        path: dir.join("upload.json"),
        restart: false,
    };
    let t = Transfer {
        id: 1,
        events: &tx,
        notify: &notify,
        cancel: &cancel,
        resume: Some(&resume),
    };
    let plan = up.clone().scan(&s, &t).await.unwrap();
    assert!(server.dirs.lock().unwrap().is_empty());
    let r = plan.copy(&s, false, &t).await;
    assert_eq!((r.files, r.dirs), (2, 3), "{r:?}");
    let mut counts = Vec::new();
    while let Ok(resp) = rx.try_recv() {
        if let SftpEvent::FolderProgress {
            processed,
            total: Some(total),
        } = resp.event
        {
            assert_eq!(total, 5);
            counts.push(processed);
        }
    }
    assert_eq!(counts, [0, 1, 2, 3, 4, 5]);
    assert!(server.dirs.lock().unwrap().contains("/dir/nested/空目录"));
    std::fs::write(local.join("file"), b"changed").unwrap();
    let plan = up.clone().scan(&s, &t).await.unwrap();
    assert_eq!(plan.conflicts, ["file", "nested/new"]);
    let r = plan.copy(&s, false, &t).await;
    assert_eq!(r.skipped.len(), 2);
    assert_eq!(server.files.lock().unwrap()[TARGET], b"original");
    let r = plan.copy(&s, true, &t).await;
    assert_eq!(r.files, 2, "{r:?}");
    assert_eq!(server.files.lock().unwrap()[TARGET], b"changed");
    let down = Folder {
        upload: false,
        local: dir.join("out/dir"),
        remote: "/dir".into(),
    };
    std::fs::create_dir(dir.join("out")).unwrap();
    let plan = down.clone().scan(&s, &t).await.unwrap();
    let r = plan.copy(&s, false, &t).await;
    assert_eq!((r.files, r.dirs), (2, 3), "{r:?}");
    assert!(down.local.join("nested/空目录").is_dir());
    assert_eq!(
        std::fs::read(down.local.join("nested/new")).unwrap(),
        b"nested"
    );
    std::fs::remove_file(down.local.join("file")).unwrap();
    let plan = down.clone().scan(&s, &t).await.unwrap();
    assert_eq!(plan.conflicts, ["nested/new"]);
    std::fs::write(down.local.join("file"), b"late").unwrap();
    let r = plan.copy(&s, true, &t).await;
    assert_eq!(r.failures.len(), 1);
    assert_eq!(r.files, 1);
    assert_eq!(std::fs::read(down.local.join("file")).unwrap(), b"late");
    cancel.store(true, Ordering::Relaxed);
    assert!(plan.copy(&s, true, &t).await.cancelled);
    assert_eq!(down.scan(&s, &t).await.unwrap_err(), CANCELLED);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn folder_does_not_follow_links_or_replace_wrong_types() {
    let server = MemoryServer::default();
    let s = server.session().await;
    let dir = test_dir();
    let root = Folder {
        upload: true,
        local: dir.join("dir"),
        remote: "/dir".into(),
    };
    std::fs::create_dir_all(root.local.join("nested")).unwrap();
    std::fs::write(root.local.join("nested/file"), b"original").unwrap();
    std::fs::write(root.local.join("ok"), b"good").unwrap();
    std::fs::write(root.local.join("blocked"), b"wrong type").unwrap();
    std::os::unix::fs::symlink(&dir, root.local.join("link")).unwrap();
    server
        .dirs
        .lock()
        .unwrap()
        .extend(["/dir".into(), "/dir/blocked".into()]);
    let notify: Notify = Arc::new(|| {});
    let (tx, _rx) = mpsc::unbounded_channel();
    let t = Transfer {
        id: 1,
        events: &tx,
        notify: &notify,
        cancel: &AtomicBool::new(false),
        resume: None,
    };
    let plan = root.clone().scan(&s, &t).await.unwrap();
    assert_eq!(plan.failures.len(), 2);
    std::fs::rename(root.local.join("nested"), dir.join("moved")).unwrap();
    std::os::unix::fs::symlink(dir.join("moved"), root.local.join("nested")).unwrap();
    let r = plan.copy(&s, true, &t).await;
    assert_eq!(r.files, 1, "{r:?}");
    assert_eq!(r.failures.len(), 4);
    assert_eq!(server.files.lock().unwrap().len(), 1);
    assert_eq!(server.files.lock().unwrap()["/dir/ok"], b"good");
    std::fs::remove_dir_all(dir).unwrap();
}
