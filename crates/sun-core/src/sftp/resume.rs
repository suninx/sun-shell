//! 断点仅记录随机临时文件名和源文件属性。恢复时逐字节核对已经写入的部分。
use super::*;
use serde::{Deserialize, Serialize};

pub(super) const CHANGED: &str = "源文件或临时文件已变化，请选择从头传输";

#[derive(Debug)]
pub struct Resume {
    pub path: PathBuf,
    pub restart: bool,
}

impl Resume {
    // 根断点已绑定会话身份、方向和两端路径，每个子文件独享断点。
    pub(super) fn child(&self, relative: &str) -> Self {
        use sha2::{Digest, Sha256};
        let hash = Sha256::new()
            .chain_update(self.path.as_os_str().as_encoded_bytes())
            .chain_update([0])
            .chain_update(relative.as_bytes())
            .finalize();
        let key = hash.iter().map(|b| format!("{b:02x}")).collect::<String>();
        Self {
            path: self.path.with_file_name(format!("{key}.json")),
            restart: self.restart,
        }
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
pub(super) struct Stamp {
    pub size: Option<u64>,
    modified: Option<u128>,
}

impl Stamp {
    pub fn remote(m: Option<FileAttributes>) -> Self {
        Self {
            size: m.as_ref().and_then(|m| m.size),
            modified: m.and_then(|m| m.mtime).map(u128::from),
        }
    }
    pub fn local(m: std::fs::Metadata) -> Self {
        Self {
            size: Some(m.len()),
            modified: m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|t| t.as_nanos()),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    id: uuid::Uuid,
    stamp: Stamp,
}

pub(super) struct Checkpoint<'a> {
    record: Record,
    path: Option<&'a std::path::Path>,
    pub existing: bool,
    pub restart: bool,
    _lock: Option<std::fs::File>,
}
impl<'a> Checkpoint<'a> {
    pub fn open(resume: Option<&'a Resume>, stamp: Stamp) -> Result<Self, String> {
        let mut cp = Self {
            record: Record {
                id: uuid::Uuid::new_v4(),
                stamp,
            },
            path: None,
            existing: false,
            restart: false,
            _lock: None,
        };
        let Some(r) = resume else {
            return Ok(cp);
        };
        let path = &r.path;
        std::fs::create_dir_all(path.parent().ok_or("无效断点路径")?).map_err(|e| e.to_string())?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            // 按散列前缀复用少量锁文件，避免每传输一项都遗留一个空文件。
            .open(path.with_file_name(format!(
                    "{}.lock",
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .chars()
                        .take(2)
                        .collect::<String>()
                )))
            .map_err(|e| e.to_string())?;
        lock.try_lock().map_err(|_| "断点被占用，请稍后重试")?;
        cp._lock = Some(lock);
        cp.path = Some(path);
        match std::fs::read(path) {
            Ok(data) => {
                let old: Record = serde_json::from_slice(&data).map_err(|_| "无效的断点记录")?;
                if !r.restart && old.stamp != stamp {
                    return Err(CHANGED.into());
                }
                cp.record.id = old.id;
                cp.existing = true;
                cp.restart = r.restart;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
        Ok(cp)
    }
    pub fn name(&self) -> String {
        format!(".sun-shell-{}.part", self.record.id)
    }
    pub fn save(&self) -> Result<(), String> {
        if let Some(p) = self.path {
            crate::config::write_atomic(
                p,
                &serde_json::to_vec(&self.record).map_err(|e| e.to_string())?,
            )
            .map_err(|e| format!("无法保存断点 {e}"))?;
        }
        Ok(())
    }
    pub fn keep(&self, error: &str) -> bool {
        self.path.is_some_and(|p| p.exists()) && error != CANCELLED
    }
    pub fn clear(&self) {
        if let Some(p) = self.path {
            let _ = std::fs::remove_file(p);
        }
    }
}

pub(super) async fn verify_prefix(
    source: &mut (impl AsyncRead + Unpin),
    part: &mut (impl AsyncRead + Unpin),
    offset: u64,
    total: Option<u64>,
    t: &Transfer<'_>,
) -> Result<(), String> {
    if offset == 0 {
        return Ok(());
    }
    if total.is_none_or(|n| offset > n) {
        return Err(CHANGED.into());
    }
    let (mut a, mut b) = (vec![0; CHUNK], vec![0; CHUNK]);
    let mut done = 0;
    while done < offset {
        t.check()?;
        let n = (offset - done).min(CHUNK as u64) as usize;
        source
            .read_exact(&mut a[..n])
            .await
            .map_err(|e| format!("核对源文件失败 {e}"))?;
        part.read_exact(&mut b[..n])
            .await
            .map_err(|e| format!("核对断点失败 {e}"))?;
        if a[..n] != b[..n] {
            return Err(CHANGED.into());
        }
        done += n as u64;
        if done == offset || done % (8 * 1024 * 1024) == 0 {
            emit(
                t.id,
                t.events,
                t.notify,
                SftpEvent::Progress {
                    label: "校验断点".into(),
                    done,
                    total: offset,
                    sample: None,
                },
            );
        }
    }
    Ok(())
}
