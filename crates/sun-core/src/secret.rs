//! 本机凭据加密（AES-256-GCM）。
//!
//! - **密钥**：32 字节随机数，首次运行时自动生成，保存在程序目录下的隐藏文件
//!   `<可执行文件目录>/.runtime/.sun-key`（程序目录不可写时回退到配置目录 `.sun-key`），
//!   文件权限 0600。
//! - **密文**：`enc:v1:<base64(nonce || ciphertext)>`，每次加密使用随机 12 字节 nonce。
//! - **兼容**：旧版本遗留的明文值（不带 `enc:v1:` 前缀）读取时原样返回，
//!   下次保存会自动加密写回。

use std::path::{Path, PathBuf};

use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::{Aead, OsRng};
use aes_gcm::{Aes256Gcm, Key, KeyInit, Nonce};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};

/// 密文前缀。
const PREFIX: &str = "enc:v1:";
/// GCM nonce 长度。
const NONCE_LEN: usize = 12;
/// 密钥长度。
const KEY_LEN: usize = 32;

/// 本机加密密钥盒（持有对称密钥，负责凭据的加解密）。
#[derive(Clone)]
pub struct SecretBox {
    key: [u8; KEY_LEN],
}

impl std::fmt::Debug for SecretBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretBox(<redacted>)")
    }
}

impl SecretBox {
    /// 用指定密钥构造（测试 / 恢复场景）。
    pub fn from_key(key: [u8; KEY_LEN]) -> Self {
        SecretBox { key }
    }

    /// 加载或首次生成密钥。
    ///
    /// 依次尝试：已存在的密钥文件（程序目录 → 配置目录），都不存在时在第一个可写位置生成。
    pub fn load_or_create() -> Self {
        let candidates = key_candidates();
        for path in &candidates {
            if let Some(key) = read_key(path) {
                return SecretBox { key };
            }
        }
        let mut key = [0u8; KEY_LEN];
        OsRng.fill_bytes(&mut key);
        for path in &candidates {
            if write_key(path, &key).is_ok() {
                return SecretBox { key };
            }
        }
        // 极端情况（所有位置都不可写）：退化为本次运行有效的临时密钥，避免明文落盘。
        SecretBox { key }
    }

    /// 加密明文，返回 `enc:v1:<base64>`。加密失败时返回空串（调用方按"无凭据"处理）。
    pub fn encrypt(&self, plain: &str) -> String {
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key));
        let mut nonce = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce);
        match cipher.encrypt(Nonce::from_slice(&nonce), plain.as_bytes()) {
            Ok(ct) => {
                let mut buf = Vec::with_capacity(NONCE_LEN + ct.len());
                buf.extend_from_slice(&nonce);
                buf.extend_from_slice(&ct);
                format!("{PREFIX}{}", B64.encode(buf))
            }
            Err(_) => String::new(),
        }
    }

    /// 解密存储值；不带 `enc:v1:` 前缀的值视为旧版明文，原样返回。
    /// 密文损坏或密钥不匹配时返回 `None`。
    pub fn decrypt(&self, stored: &str) -> Option<String> {
        let Some(b64) = stored.strip_prefix(PREFIX) else {
            return Some(stored.to_string());
        };
        let raw = B64.decode(b64).ok()?;
        if raw.len() <= NONCE_LEN {
            return None;
        }
        let (nonce, ct) = raw.split_at(NONCE_LEN);
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key));
        let pt = cipher.decrypt(Nonce::from_slice(nonce), ct).ok()?;
        String::from_utf8(pt).ok()
    }

    /// 存储值是否为加密格式。
    pub fn is_encrypted(stored: &str) -> bool {
        stored.starts_with(PREFIX)
    }
}

/// 密钥文件的候选路径：优先程序目录下的隐藏位置，其次配置目录。
fn key_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // 隐蔽位置：程序目录下的 .runtime 隐藏目录 + 隐藏文件名
            out.push(dir.join(".runtime").join(".sun-key"));
        }
    }
    out.push(crate::config::config_dir().join(".sun-key"));
    out
}

/// 当前生效的密钥文件路径（已存在优先，否则第一个候选）。
pub fn key_path() -> PathBuf {
    let candidates = key_candidates();
    candidates
        .iter()
        .find(|p| p.exists())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

fn read_key(path: &Path) -> Option<[u8; KEY_LEN]> {
    let text = std::fs::read_to_string(path).ok()?;
    let raw = B64.decode(text.trim()).ok()?;
    if raw.len() != KEY_LEN {
        return None;
    }
    let mut key = [0u8; KEY_LEN];
    key.copy_from_slice(&raw);
    Some(key)
}

fn write_key(path: &Path, key: &[u8; KEY_LEN]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, B64.encode(key))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let sb = SecretBox::from_key([7u8; 32]);
        let ct = sb.encrypt("demo-secret-pw");
        assert!(ct.starts_with("enc:v1:"));
        assert!(!ct.contains("demo-secret-pw"));
        assert_eq!(sb.decrypt(&ct).as_deref(), Some("demo-secret-pw"));

        // 每次加密使用随机 nonce，密文不同
        let ct2 = sb.encrypt("demo-secret-pw");
        assert_ne!(ct, ct2);
        assert_eq!(sb.decrypt(&ct2).as_deref(), Some("demo-secret-pw"));
    }

    #[test]
    fn wrong_key_or_tampered_ciphertext_fails() {
        let a = SecretBox::from_key([1u8; 32]);
        let b = SecretBox::from_key([2u8; 32]);
        let ct = a.encrypt("top-secret");
        assert_eq!(b.decrypt(&ct), None);

        // 篡改密文
        let mut raw = B64.decode(ct.strip_prefix(PREFIX).unwrap()).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        let tampered = format!("{PREFIX}{}", B64.encode(raw));
        assert_eq!(a.decrypt(&tampered), None);
    }

    #[test]
    fn legacy_plaintext_is_accepted() {
        let sb = SecretBox::from_key([3u8; 32]);
        assert!(!SecretBox::is_encrypted("plain-password"));
        assert_eq!(
            sb.decrypt("plain-password").as_deref(),
            Some("plain-password")
        );
        assert!(SecretBox::is_encrypted(&sb.encrypt("x")));
    }
}
