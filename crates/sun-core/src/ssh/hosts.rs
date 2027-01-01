//! 编辑已知主机时只移除已确认的行，保留其他行的原始字节和换行符。
use super::*;
use std::{fs, io, sync::Mutex};

pub(super) static EDIT: Mutex<()> = Mutex::new(());

pub struct Record {
    pub host: String,
    pub algorithm: String,
    pub fingerprint: String,
    pub line: usize,
}

pub struct HostFile {
    path: PathBuf,
    bytes: Vec<u8>,
    records: Vec<Record>,
}

impl HostFile {
    pub fn load(path: PathBuf) -> io::Result<Self> {
        let bytes = match fs::read(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            r => r?,
        };
        let records = bytes
            .split(|&b| b == b'\n')
            .enumerate()
            .filter_map(|(i, line)| {
                let text = String::from_utf8_lossy(line);
                let mut fields = text.split_whitespace();
                let host = fields.next()?;
                // 不允许把撤销标记、证书授权行等作为普通信任记录移除。
                if host.starts_with(['#', '@']) {
                    return None;
                }
                let algorithm = fields.next()?;
                let key = russh::keys::parse_public_key_base64(fields.next()?).ok()?;
                if key.algorithm().to_string() != algorithm {
                    return None;
                }
                Some(Record {
                    host: host.into(),
                    algorithm: algorithm.into(),
                    fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
                    line: i + 1,
                })
            })
            .collect();
        Ok(Self {
            path,
            bytes,
            records,
        })
    }
    pub fn records(&self) -> &[Record] {
        &self.records
    }
    pub fn remove(&self, index: usize) -> io::Result<()> {
        let _guard = EDIT.lock().unwrap_or_else(|e| e.into_inner());
        let line = self
            .records
            .get(index)
            .ok_or_else(|| io::Error::other("记录已失效"))?
            .line;
        let path = fs::canonicalize(&self.path)?;
        let mut out = Vec::with_capacity(self.bytes.len());
        for (i, chunk) in self.bytes.split_inclusive(|&b| b == b'\n').enumerate() {
            if i + 1 != line {
                out.extend_from_slice(chunk);
            }
        }
        if fs::read(&path)? != self.bytes {
            return Err(io::Error::other("文件已变化，请刷新并重新核对"));
        }
        crate::config::write_atomic(&path, &out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_remove_selected_record_and_recheck_trust() {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let key =
            russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
                .unwrap();
        let public = key.public_key().to_openssh().unwrap();
        let other = format!("# comment\r\n@revoked host {public}\n\nother {public} note");
        fs::write(&path, format!("host {public}\r\n{other}")).unwrap();
        let file = HostFile::load(path.clone()).unwrap();
        assert_eq!(file.records().len(), 2);
        assert_eq!(
            file.records()[0].fingerprint,
            key.public_key().fingerprint(HashAlg::Sha256).to_string()
        );
        assert!(check_known_hosts_path("host", 22, key.public_key(), &path).unwrap());
        file.remove(0).unwrap();
        assert!(!check_known_hosts_path("host", 22, key.public_key(), &path).unwrap());
        assert!(file.remove(1).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), other);
        fs::remove_file(path).unwrap();
    }
}
