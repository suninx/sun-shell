//! 在本地创建 OpenSSH 密钥对。界面只接收公钥和文件路径。
use russh::keys::{ssh_key::LineEnding, Algorithm, HashAlg, PrivateKey, PublicKey};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub struct Identity {
    pub name: String,
    pub private: Option<PathBuf>,
    pub public: String,
    pub fingerprint: String,
}

fn read_key(path: &Path) -> Option<PrivateKey> {
    let info = fs::symlink_metadata(path).ok()?;
    if !info.is_file() || info.len() > 1024 * 1024 {
        return None;
    }
    PrivateKey::from_openssh(fs::read(path).ok()?).ok()
}
pub fn needs_passphrase(path: &str) -> bool {
    read_key(Path::new(path)).is_some_and(|key| key.is_encrypted())
}

pub fn list(dir: &Path) -> std::io::Result<Vec<Identity>> {
    let mut keys = Vec::new();
    if !dir.try_exists()? {
        return Ok(keys);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() || entry.metadata()?.len() > 1024 * 1024 {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let (private, public) = if let Some(stem) = name.strip_suffix(".pub") {
            if read_key(&dir.join(stem)).is_some() {
                continue;
            }
            let Ok(key) = PublicKey::read_openssh_file(&path) else {
                continue;
            };
            (None, key)
        } else {
            let Some(key) = read_key(&path) else { continue };
            (Some(path), key.public_key().clone())
        };
        let Ok(text) = public.to_openssh() else {
            continue;
        };
        keys.push(Identity {
            name,
            private,
            public: text,
            fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
        });
    }
    keys.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(keys)
}

fn create(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    if let Err(e) = file.write_all(data).and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}

pub fn save_pair(
    dir: &Path,
    name: &str,
    source: Option<&Path>,
    old: &str,
    passphrase: &str,
) -> Result<(), String> {
    if name.is_empty()
        || name.starts_with('.')
        || name.ends_with('.')
        || name.ends_with(".pub")
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_.".contains(c))
        || [
            "config",
            "known_hosts",
            "authorized_keys",
            "environment",
            "rc",
        ]
        .contains(&name)
    {
        return Err("请使用字母、数字、点、下划线或短横线组成的独立密钥名".into());
    }
    if passphrase.is_empty() {
        return Err("请设置私钥口令".into());
    }
    let private = dir.join(name);
    let public = dir.join(format!("{name}.pub"));
    if private.symlink_metadata().is_ok() || public.symlink_metadata().is_ok() {
        return Err("已存在同名文件，请更换名称".into());
    }
    let mut rng = rand::rng();
    let key = if let Some(path) = source {
        if !path.is_file() {
            return Err("请选择私钥文件".into());
        }
        russh::keys::load_secret_key(path, (!old.is_empty()).then_some(old))
            .map_err(|_| "导入失败，请检查私钥格式和原口令")?
    } else {
        PrivateKey::random(&mut rng, Algorithm::Ed25519).map_err(|_| "生成密钥失败")?
    };
    let encoded = key
        .encrypt(&mut rng, passphrase)
        .and_then(|k| k.to_openssh(LineEnding::LF))
        .map_err(|_| "无法加密私钥")?;
    let public_text = key.public_key().to_openssh().map_err(|_| "无法导出公钥")?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(dir)
        .map_err(|e| e.to_string())?;
    create(&private, encoded.as_bytes()).map_err(|e| format!("创建私钥失败 · {e}"))?;
    if let Err(e) = create(&public, format!("{public_text}\n").as_bytes()) {
        let _ = fs::remove_file(private);
        return Err(format!("创建公钥失败 · {e}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_generation_and_import_preserve_identity() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let save = |name, source, old| save_pair(&dir, name, source, old, "test pass");
        assert!(save("../outside", None, "").is_err());
        save("id_test", None, "").unwrap();
        let path = dir.join("id_test");
        assert!(needs_passphrase(path.to_str().unwrap()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(save("id_test", None, "").is_err());
        fs::write(dir.join("taken.pub"), "keep").unwrap();
        assert!(save("taken", None, "").is_err());
        assert!(!dir.join("taken").exists());
        assert!(save("copy", Some(&path), "wrong").is_err());
        save("copy", Some(&path), "test pass").unwrap();
        let keys = list(&dir).unwrap();
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].fingerprint, keys[1].fingerprint);
        assert!(keys[0].public.starts_with("ssh-ed25519 "));
        fs::remove_dir_all(dir).unwrap();
    }
}
