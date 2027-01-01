//! 递归删除只操作用户预览过的条目。使用 lstat，遇到链接只删除链接本身。
use super::*;
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    File,
    Link,
    Dir,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeletePlan {
    root: String,
    entries: Vec<(String, Kind)>,
}

pub(super) fn component(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(char::is_control)
}
pub(super) fn valid(path: &str) -> bool {
    path.strip_prefix('/')
        .is_some_and(|s| s.split('/').all(component))
}
async fn inspect(s: &SftpSession, path: &str) -> Result<Kind, String> {
    let m = s
        .symlink_metadata(path)
        .await
        .map_err(|e| format!("检查失败 {path} · {e}"))?;
    if m.permissions.is_none() {
        return Err(format!("无法确认条目类型 {path}"));
    }
    Ok(if m.is_symlink() {
        Kind::Link
    } else if m.is_dir() {
        Kind::Dir
    } else {
        Kind::File
    })
}

pub(super) async fn check_parents(s: &SftpSession, path: &str) -> Result<(), String> {
    for (i, _) in path.match_indices('/').skip(1) {
        if inspect(s, &path[..i]).await? != Kind::Dir {
            return Err(format!("上级目录已变化或包含链接 {}", &path[..i]));
        }
    }
    Ok(())
}

impl DeletePlan {
    pub fn root(&self) -> &str {
        &self.root
    }
    pub fn paths(&self) -> impl ExactSizeIterator<Item = (&str, &'static str)> {
        self.entries.iter().map(|(p, k)| {
            (
                p.as_str(),
                match k {
                    Kind::Dir => "目录",
                    Kind::File => "文件",
                    Kind::Link => "符号链接",
                },
            )
        })
    }
    pub(super) async fn scan(s: &SftpSession, root: String) -> Result<Self, String> {
        if !valid(&root) {
            return Err("禁止递归删除根目录或含特殊路径分量的目录".into());
        }
        check_parents(s, &root).await?;
        let mut stack = vec![root.clone()];
        let mut entries = Vec::new();
        while let Some(path) = stack.pop() {
            if path != root {
                check_parents(s, &path).await?;
            }
            let kind = inspect(s, &path).await?;
            if path == root && kind != Kind::Dir {
                return Err("所选目录已变化，请刷新".into());
            }
            if kind == Kind::Dir {
                for child in s
                    .read_dir(&path)
                    .await
                    .map_err(|e| format!("无法预览 {path} · {e}"))?
                {
                    let name = child.file_name();
                    if !component(&name) {
                        return Err("目录中存在无法安全识别的文件名".into());
                    }
                    stack.push(join_remote(&path, &name));
                }
            }
            entries.push((path, kind));
        }
        entries.sort_unstable();
        entries.reverse(); // 子路径总在其父目录前。
        Ok(Self { root, entries })
    }
    pub(super) async fn remove(self, s: &SftpSession) -> Result<(), String> {
        if Self::scan(s, self.root.clone()).await? != self {
            return Err("目录内容已变化，请重新预览".into());
        }
        let mut failed = Vec::new();
        for (path, kind) in self.entries {
            let result = async {
                check_parents(s, &path).await?;
                if inspect(s, &path).await? != kind {
                    return Err("类型已变化".to_string());
                }
                if kind == Kind::Dir {
                    s.remove_dir(&path).await
                } else {
                    s.remove_file(&path).await
                }
                .map_err(|e| e.to_string())
            }
            .await;
            if let Err(e) = result {
                failed.push(format!("{path} · {e}"));
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "有 {} 项未删除\n{}",
                failed.len(),
                failed.join("\n")
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh_sftp::{
        protocol::{Attrs, File, Handle, Name, SftpHandle, Status, StatusCode},
        server,
    };
    #[derive(Default)]
    struct TreeServer {
        removed: Arc<std::sync::Mutex<Vec<String>>>,
        changed: Arc<AtomicBool>,
        read: bool,
    }
    impl server::Handler for TreeServer {
        type Error = StatusCode;
        fn unimplemented(&self) -> StatusCode {
            StatusCode::OpUnsupported
        }
        async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
            let mut attrs = FileAttributes::empty();
            match path.as_str() {
                "/root" | "/root/d" => attrs.set_dir(true),
                "/root/link" => attrs.set_symlink(true),
                _ => attrs.set_regular(true),
            }
            Ok(Attrs { id, attrs })
        }
        async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
            assert!(matches!(path.as_str(), "/root" | "/root/d"));
            self.read = false;
            Ok(Handle {
                id,
                handle: path.into(),
            })
        }
        async fn readdir(&mut self, id: u32, h: SftpHandle) -> Result<Name, StatusCode> {
            if std::mem::replace(&mut self.read, true) {
                return Err(StatusCode::Eof);
            }
            let mut names = if h.as_bytes() == b"/root" {
                vec!["d", "link"]
            } else {
                vec!["safe", "denied"]
            };
            if self.changed.load(Ordering::Relaxed) {
                names.push("added");
            }
            Ok(Name {
                id,
                files: names.into_iter().map(File::dummy).collect(),
            })
        }
        async fn close(&mut self, _: u32, _: SftpHandle) -> Result<Status, StatusCode> {
            Err(StatusCode::Ok)
        }
        async fn remove(&mut self, _: u32, path: String) -> Result<Status, StatusCode> {
            if path.ends_with("denied") {
                return Err(StatusCode::PermissionDenied);
            }
            self.removed.lock().unwrap().push(path);
            Err(StatusCode::Ok)
        }
        async fn rmdir(&mut self, _: u32, _: String) -> Result<Status, StatusCode> {
            Err(StatusCode::Failure)
        }
    }

    #[tokio::test]
    async fn preview_rechecks_tree_skips_link_targets_and_reports_each_failure() {
        let server = TreeServer::default();
        let removed = server.removed.clone();
        let changed = server.changed.clone();
        let (a, b) = tokio::io::duplex(65536);
        server::run(b, server).await;
        let s = SftpSession::new(a).await.unwrap();
        let plan = DeletePlan::scan(&s, "/root".into()).await.unwrap();
        assert_eq!(plan.paths().len(), 5);
        assert!(plan
            .paths()
            .any(|(p, k)| p == "/root/link" && k == "符号链接"));
        changed.store(true, Ordering::Relaxed);
        assert!(plan
            .clone()
            .remove(&s)
            .await
            .unwrap_err()
            .contains("已变化"));
        assert!(removed.lock().unwrap().is_empty());
        changed.store(false, Ordering::Relaxed);
        let err = plan.remove(&s).await.unwrap_err();
        assert!(err.contains("/root/d/denied"));
        assert!(err.contains("3 项未删除"));
        assert_eq!(*removed.lock().unwrap(), ["/root/link", "/root/d/safe"]);
    }

    #[test]
    fn validates_delete_root_and_never_orders_parent_before_child() {
        for p in ["/", "", "a", "/a//b", "/a/..", "/a/./b", "/a\\b", "/a\nx"] {
            assert!(!valid(p));
        }
        assert!(valid("/a/目录"));
        let mut names = ["/a", "/a/b", "/a/aa", "/a/b/c"];
        names.sort_unstable();
        names.reverse();
        assert_eq!(names, ["/a/b/c", "/a/b", "/a/aa", "/a"]);
    }
}
