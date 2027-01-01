//! 以一个目录为队列单位。先只读扫描，再按用户确认的清单逐项执行。
use super::*;
use std::path::Path;
use tokio::fs;

#[derive(Clone, Debug)]
pub struct Folder {
    pub upload: bool,
    pub local: PathBuf,
    pub remote: String,
}

#[derive(Debug)]
struct Item {
    relative: String,
    dir: bool,
    conflict: bool,
}

#[derive(Debug)]
pub struct FolderPlan {
    root: Folder,
    items: Vec<Item>,
    pub conflicts: Vec<String>,
    pub failures: Vec<String>,
}

#[derive(Debug, Default)]
pub struct FolderReport {
    pub files: usize,
    pub dirs: usize,
    pub skipped: Vec<String>,
    pub failures: Vec<String>,
    pub cancelled: bool,
}

impl FolderReport {
    pub fn summary(&self) -> String {
        format!(
            "{} 个文件 · {} 个目录 · 跳过 {} · 失败 {}",
            self.files,
            self.dirs,
            self.skipped.len(),
            self.failures.len()
        )
    }
}

/// 远端的一个分量只能对应本地的一个普通文件名。
pub fn transfer_name(name: &str) -> bool {
    #[cfg(windows)]
    {
        let base = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        if name.contains(':')
            || name.ends_with(['.', ' '])
            || matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (base.starts_with("COM") || base.starts_with("LPT"))
                && base.len() == 4
                && base.as_bytes()[3].is_ascii_digit()
        {
            return false;
        }
    }
    tree::component(name)
}

#[derive(PartialEq, Eq)]
enum Kind {
    Missing,
    File,
    Dir,
}

async fn local_kind(path: &Path) -> Result<Kind, String> {
    match fs::symlink_metadata(path).await {
        Ok(m) if m.is_dir() => Ok(Kind::Dir),
        Ok(m) if m.is_file() => Ok(Kind::File),
        Ok(_) => Err("不跟随链接或特殊文件".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Kind::Missing),
        Err(e) => Err(format!("无法检查本地路径 · {e}")),
    }
}

async fn remote_kind(s: &SftpSession, path: &str) -> Result<Kind, String> {
    match s.symlink_metadata(path).await {
        Ok(m) if m.is_dir() => Ok(Kind::Dir),
        Ok(m) if m.is_regular() => Ok(Kind::File),
        Ok(_) => Err("不跟随链接或特殊文件".into()),
        Err(russh_sftp::client::error::Error::Status(status))
            if status.status_code == russh_sftp::protocol::StatusCode::NoSuchFile =>
        {
            Ok(Kind::Missing)
        }
        Err(e) => Err(format!("无法检查远端路径 · {e}")),
    }
}

impl Folder {
    fn child(&self, relative: &str) -> Self {
        if relative.is_empty() {
            return self.clone();
        }
        Self {
            upload: self.upload,
            local: self.local.join(relative),
            remote: join_remote(&self.remote, relative),
        }
    }

    // 检查两边的上级目录，尤其是扫描与确认之间被替换成链接的目录。
    async fn inspect(
        &self,
        s: &SftpSession,
        root: &Folder,
        new_parent: bool,
    ) -> Result<(Kind, Kind), String> {
        if self.upload || !new_parent {
            for parent in self
                .local
                .ancestors()
                .skip(1)
                .take_while(|p| p.starts_with(&root.local))
            {
                if local_kind(parent).await? != Kind::Dir {
                    return Err("本地上级目录已变化".into());
                }
            }
        }
        if !self.upload || !new_parent {
            tree::check_parents(s, &self.remote).await?;
        }
        let source = if self.upload {
            local_kind(&self.local).await?
        } else {
            remote_kind(s, &self.remote).await?
        };
        let target = if new_parent {
            Kind::Missing
        } else if self.upload {
            remote_kind(s, &self.remote).await?
        } else {
            local_kind(&self.local).await?
        };
        if source == Kind::Missing {
            return Err("源路径已不存在".into());
        }
        if target != Kind::Missing && source != target {
            return Err("同名文件和目录类型冲突，已保留原条目".into());
        }
        Ok((source, target))
    }

    async fn children(
        &self,
        s: &SftpSession,
        transfer: &Transfer<'_>,
    ) -> Result<Vec<String>, String> {
        if !self.upload {
            return s
                .read_dir(&self.remote)
                .await
                .map(|list| list.map(|e| e.file_name()).collect())
                .map_err(|e| format!("无法读取远端目录 · {e}"));
        }
        let mut dir = fs::read_dir(&self.local).await.map_err(|e| e.to_string())?;
        let mut names = Vec::new();
        while let Some(entry) = dir.next_entry().await.map_err(|e| e.to_string())? {
            transfer.check()?;
            names.push(entry.file_name().into_string().unwrap_or_default());
        }
        Ok(names)
    }

    pub(super) async fn scan(
        self,
        s: &SftpSession,
        transfer: &Transfer<'_>,
    ) -> Result<FolderPlan, String> {
        if !tree::valid(&self.remote)
            || self.local.file_name().and_then(|v| v.to_str()) != Some(basename(&self.remote))
            || !transfer_name(basename(&self.remote))
        {
            return Err("无效的传输目录".into());
        }
        let mut plan = FolderPlan {
            root: self,
            items: Vec::new(),
            conflicts: Vec::new(),
            failures: Vec::new(),
        };
        let mut last_update = Instant::now();
        let mut stack = vec![(String::new(), false)];
        while let Some((relative, new_parent)) = stack.pop() {
            transfer.check()?;
            if last_update.elapsed() >= PROGRESS_INTERVAL {
                transfer.folder_progress(plan.len() + plan.failures.len(), None);
                last_update = Instant::now();
            }
            let path = plan.root.child(&relative);
            let name = if relative.is_empty() {
                basename(&path.remote)
            } else {
                &relative
            };
            let (source, target) = match path.inspect(s, &plan.root, new_parent).await {
                Ok(kinds) => kinds,
                Err(e) => {
                    plan.failures.push(format!("{name} · {e}"));
                    continue;
                }
            };
            let dir = source == Kind::Dir;
            if relative.is_empty() && !dir {
                return Err("所选目录已变化，请刷新".into());
            }
            if dir {
                let mut names = match path.children(s, transfer).await {
                    Ok(names) => names,
                    Err(e) => {
                        transfer.check()?;
                        plan.failures.push(format!("{name} · {e}"));
                        continue;
                    }
                };
                names.sort_unstable();
                names.dedup();
                for child in names.into_iter().rev() {
                    if !transfer_name(&child) {
                        plan.failures.push(format!("{name}/{child:?} · 无效文件名"));
                        continue;
                    }
                    let child = if relative.is_empty() {
                        child
                    } else {
                        join_remote(&relative, &child)
                    };
                    stack.push((child, target == Kind::Missing));
                }
            }
            let conflict = target == Kind::File;
            if conflict {
                plan.conflicts.push(relative.clone());
            }
            plan.items.push(Item {
                relative,
                dir,
                conflict,
            });
        }
        transfer.check()?;
        Ok(plan)
    }

    async fn copy_item(
        &self,
        s: &SftpSession,
        root: &Folder,
        item: &Item,
        transfer: &Transfer<'_>,
    ) -> Result<(), String> {
        let (source, target) = self.inspect(s, root, false).await?;
        transfer.check()?;
        if (source == Kind::Dir) != item.dir {
            return Err("源条目类型已变化".into());
        }
        if item.dir {
            if target == Kind::Missing {
                if self.upload {
                    s.create_dir(&self.remote)
                        .await
                        .map_err(|e| e.to_string())?;
                } else {
                    fs::create_dir(&self.local)
                        .await
                        .map_err(|e| e.to_string())?;
                }
            }
            return Ok(());
        }
        if target == Kind::File && !item.conflict {
            return Err("扫描后新增同名文件，未覆盖".into());
        }
        let resume = transfer.resume.map(|r| r.child(&item.relative));
        let t = Transfer {
            resume: resume.as_ref(),
            ..*transfer
        };
        if self.upload {
            upload_file(s, &self.local, &self.remote, item.conflict, &t).await
        } else {
            let tmp = download(s, &self.remote, &self.local, &t).await?;
            publish_download(&tmp, &self.local, item.conflict).await
        }
    }
}

impl Transfer<'_> {
    fn folder_progress(&self, processed: usize, total: Option<usize>) {
        emit(
            self.id,
            self.events,
            self.notify,
            SftpEvent::FolderProgress { processed, total },
        );
    }
}

impl FolderPlan {
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn root(&self) -> &Folder {
        &self.root
    }

    pub(super) async fn copy(
        &self,
        s: &SftpSession,
        overwrite: bool,
        t: &Transfer<'_>,
    ) -> FolderReport {
        let mut report = FolderReport {
            failures: self.failures.clone(),
            ..Default::default()
        };
        for (index, item) in self.items.iter().enumerate() {
            if t.check().is_err() {
                report.cancelled = true;
                break;
            }
            if item.conflict && !overwrite {
                report.skipped.push(item.relative.clone());
                continue;
            }
            // 在子文件的第一个字节事件之前切换到新条目，进度条不随文件切换归零。
            t.folder_progress(index, Some(self.len()));
            let path = self.root.child(&item.relative);
            match path.copy_item(s, &self.root, item, t).await {
                Ok(()) if item.dir => report.dirs += 1,
                Ok(()) => report.files += 1,
                Err(e) if e == CANCELLED => {
                    report.cancelled = true;
                    break;
                }
                Err(e) => report.failures.push(format!("{} · {e}", path.remote)),
            }
        }
        if !report.cancelled {
            t.folder_progress(self.len(), Some(self.len()));
        }
        report
    }
}
