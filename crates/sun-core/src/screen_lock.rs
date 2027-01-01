//! 应用锁只保护 Sun Shell 的交互入口，独立于 SSH 凭据和密钥盒。
use crate::config::write_atomic;
use argon2::{Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
struct Record {
    hash: String,
    locked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockError {
    WrongPassword,
    InvalidPassword,
    Unavailable,
    Save,
}

impl LockError {
    pub fn message(self) -> &'static str {
        match self {
            Self::WrongPassword => "密码不正确，请重试",
            Self::InvalidPassword => "密码至少 6 位，不能全为空格",
            Self::Unavailable => "无法读取锁屏配置，请检查文件和权限",
            Self::Save => "无法保存锁屏配置，请检查写入权限",
        }
    }
}

/// 只有配置文件确实不存在时才允许首次设密。损坏或不可读时保持锁定。
pub struct ScreenLock {
    path: PathBuf,
    record: Result<Option<Record>, LockError>,
    temporary: bool,
}

impl ScreenLock {
    pub fn open(path: PathBuf) -> Self {
        let record = match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice::<Record>(&data)
                .map_err(|_| LockError::Unavailable)
                .and_then(|r| {
                    Self::parse(&r.hash)?;
                    Ok(Some(r))
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(LockError::Unavailable),
        };
        Self {
            path,
            record,
            temporary: false,
        }
    }

    fn parse(text: &str) -> Result<PasswordHash, LockError> {
        let phc = PasswordHash::new(text).map_err(|_| LockError::Unavailable)?;
        // 仅接受本应用使用的 Argon2id 参数，避免从文件加载任意内存开销。
        if phc.algorithm != argon2::ARGON2ID_IDENT
            || phc.version != Some(19)
            || phc.salt.is_none()
            || phc.hash.as_ref().map(|h| h.len()) != Some(Params::DEFAULT_OUTPUT_LEN)
            || Params::try_from(&phc.params).ok() != Some(Params::DEFAULT)
        {
            return Err(LockError::Unavailable);
        }
        Ok(phc)
    }

    pub fn unavailable(&self) -> bool {
        self.record.is_err()
    }

    pub fn configured(&self) -> bool {
        matches!(self.record, Ok(Some(_)))
    }

    pub fn locked(&self) -> bool {
        match &self.record {
            Ok(r) => self.temporary || r.as_ref().is_some_and(|r| r.locked),
            Err(_) => true,
        }
    }

    pub fn temporary(&self) -> bool {
        self.temporary
    }

    fn verify(&self, password: &str) -> Result<&Record, LockError> {
        let record = self
            .record
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .ok_or(LockError::Unavailable)?;
        Argon2::default()
            .verify_password(password.as_bytes(), &Self::parse(&record.hash)?)
            .map_err(|_| LockError::WrongPassword)?;
        Ok(record)
    }

    fn save(&mut self, record: Record) -> Result<(), LockError> {
        let data = serde_json::to_vec(&record).map_err(|_| LockError::Save)?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|_| LockError::Save)?;
        }
        write_atomic(&self.path, &data).map_err(|_| LockError::Save)?;
        self.record = Ok(Some(record));
        Ok(())
    }

    pub fn set_password(
        &mut self,
        current: &str,
        new: &str,
        lock_now: bool,
    ) -> Result<(), LockError> {
        if self.locked() {
            return Err(LockError::Unavailable);
        }
        if new.trim().is_empty() || new.chars().count() < 6 {
            return Err(LockError::InvalidPassword);
        }
        if self.configured() {
            self.verify(current)?;
        }
        let hash = Argon2::default()
            .hash_password(new.as_bytes())
            .map_err(|_| LockError::Save)?;
        self.save(Record {
            hash: hash.to_string(),
            locked: lock_now,
        })
    }

    /// 已设密时即使无法写入锁定状态，也要保护本次运行中的会话。
    pub fn lock(&mut self) {
        if self.locked() {
            return;
        }
        if let Ok(Some(record)) = &self.record {
            let locked = Record {
                hash: record.hash.clone(),
                locked: true,
            };
            self.temporary = self.save(locked).is_err();
        }
    }

    pub fn unlock(&mut self, password: &str) -> Result<(), LockError> {
        let record = self.verify(password)?;
        // 临时锁没有改动磁盘，验证通过即可恢复会话，无需等待目录恢复可写。
        if self.temporary {
            self.temporary = false;
            return Ok(());
        }
        self.save(Record {
            hash: record.hash.clone(),
            locked: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn path() -> PathBuf {
        std::env::temp_dir().join(format!("sun-lock-{}.json", uuid::Uuid::new_v4()))
    }

    #[test]
    fn password_is_salted_and_lock_survives_restart() {
        let path = path();
        let mut lock = ScreenLock::open(path.clone());
        assert!(!lock.locked() && !lock.configured());
        assert_eq!(
            lock.set_password("", "12345", true),
            Err(LockError::InvalidPassword)
        );
        let password = "Sun test 246";
        lock.set_password("", password, true).unwrap();
        let first = std::fs::read_to_string(&path).unwrap();
        assert!(first.contains("$argon2id$") && !first.contains(password));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let mut lock = ScreenLock::open(path.clone());
        assert!(lock.locked() && lock.configured());
        assert!(lock.set_password("", "bypass", false).is_err());
        assert_eq!(lock.unlock("incorrect"), Err(LockError::WrongPassword));
        assert!(lock.locked());
        lock.unlock(password).unwrap();
        assert!(!ScreenLock::open(path.clone()).locked());
        lock.set_password(password, password, false).unwrap();
        let second = std::fs::read_to_string(&path).unwrap();
        assert_ne!(
            serde_json::from_str::<Record>(&first).unwrap().hash,
            serde_json::from_str::<Record>(&second).unwrap().hash
        );
        assert_eq!(
            lock.set_password("incorrect", "changed", false),
            Err(LockError::WrongPassword)
        );
        lock.set_password(password, "changed", false).unwrap();
        lock.lock();
        assert_eq!(lock.unlock(password), Err(LockError::WrongPassword));
        lock.unlock("changed").unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn temporary_lock_still_requires_password_while_storage_is_unavailable() {
        let path = path();
        let mut lock = ScreenLock::open(path.clone());
        lock.set_password("", "temporary", false).unwrap();
        // 用已有文件作为父目录，跨平台模拟无法创建锁文件。
        lock.path = path.join("unwritable");
        lock.lock();
        assert!(lock.locked() && lock.temporary());
        assert_eq!(lock.unlock("incorrect"), Err(LockError::WrongPassword));
        assert!(lock.locked());
        lock.unlock("temporary").unwrap();
        assert!(!lock.locked() && !lock.temporary());
        assert!(!ScreenLock::open(path.clone()).locked());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_file_stays_locked_and_cannot_be_overwritten() {
        let path = path();
        for bytes in ["invalid", r#"{"locked":false,"hash":"invalid"}"#] {
            std::fs::write(&path, bytes).unwrap();
            let mut lock = ScreenLock::open(path.clone());
            assert!(lock.locked() && lock.unavailable());
            assert!(lock.unlock("123456").is_err());
            assert!(lock.set_password("", "123456", false).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes);
        }
        std::fs::remove_file(path).unwrap();
    }
}
