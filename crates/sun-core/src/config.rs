//! 连接配置（Profile）的持久化。
//!
//! 配置保存在系统标准配置目录下的 `sun-shell/profiles.json`：
//! - macOS: `~/Library/Application Support/sun-shell/profiles.json`
//! - Linux: `~/.config/sun-shell/profiles.json`
//! - Windows: `%APPDATA%\sun-shell\profiles.json`

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::secret::SecretBox;

/// 认证方式。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthMethod {
    /// 密码认证（密码保存在 `Profile::password`）
    #[default]
    Password,
    Agent,
    /// 公钥认证
    PrivateKey {
        key_path: String,
        #[serde(default)]
        passphrase: Option<String>,
    },
}

/// 一条主机连接配置。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub username: String,
    /// 单跳 ProxyJump，按配置 ID 引用，不复制凭据。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump_id: Option<String>,
    #[serde(default)]
    pub forward_agent: bool,
    #[serde(default)]
    pub forward_x11: bool,
    #[serde(default)]
    pub auth: AuthMethod,
    /// 密码。仅当 `save_secret == true` 时才会写入磁盘。
    #[serde(default)]
    pub password: Option<String>,
    /// 是否将密码/口令明文保存到本地配置文件。
    #[serde(default)]
    pub save_secret: bool,
    /// 侧边栏分组名，可选。
    #[serde(default)]
    pub group: Option<String>,
    /// 卡片强调色（十六进制，如 `#3b82f6`），可选。
    #[serde(default)]
    pub color: Option<String>,
}

fn default_port() -> u16 {
    22
}

impl Profile {
    pub fn new(
        name: impl Into<String>,
        host: impl Into<String>,
        username: impl Into<String>,
    ) -> Self {
        let host = host.into();
        let name = name.into();
        let name = if name.trim().is_empty() {
            host.clone()
        } else {
            name
        };
        Profile {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            host,
            port: 22,
            username: username.into(),
            jump_id: None,
            forward_agent: false,
            forward_x11: false,
            auth: AuthMethod::Password,
            password: None,
            save_secret: false,
            group: None,
            color: None,
        }
    }

    /// 形如 `user@host:port` 的展示串。
    pub fn display_target(&self) -> String {
        if self.port == 22 {
            format!("{}@{}", self.username, self.host)
        } else {
            format!("{}@{}:{}", self.username, self.host, self.port)
        }
    }

    pub fn key_path(&self) -> Option<&str> {
        match &self.auth {
            AuthMethod::PrivateKey { key_path, .. } => Some(key_path.as_str()),
            AuthMethod::Password | AuthMethod::Agent => None,
        }
    }

    pub fn passphrase(&self) -> Option<&str> {
        match &self.auth {
            AuthMethod::PrivateKey { passphrase, .. } => passphrase.as_deref(),
            AuthMethod::Password | AuthMethod::Agent => None,
        }
    }

    /// 返回可安全落盘的副本：**永远不包含任何凭据**（密码、私钥口令、保存标记）。
    ///
    /// 凭据只保留在进程内存中用于本次运行的连接，绝不写入配置文件。
    pub fn sanitized(&self) -> Profile {
        let mut p = self.clone();
        p.password = None;
        p.save_secret = false;
        if let AuthMethod::PrivateKey { passphrase, .. } = &mut p.auth {
            *passphrase = None;
        }
        p
    }

    /// 该配置是否带有凭据（密码 / 私钥口令 / 旧版明文保存标记）。
    pub fn has_credentials(&self) -> bool {
        self.password.is_some()
            || self.save_secret
            || matches!(
                &self.auth,
                AuthMethod::PrivateKey {
                    passphrase: Some(_),
                    ..
                }
            )
    }
}

/// 分组路径归一化：去掉各段首尾空白与空段，用 `/` 连接（如 ` 生产 / Web ` → `生产/Web`）。
pub fn normalize_group(raw: &str) -> String {
    group_parts(raw).join("/")
}

/// 把分组路径拆成层级段（忽略空段）。
pub fn group_parts(raw: &str) -> Vec<&str> {
    raw.split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// 父分组路径；顶层分组返回 `None`。
pub fn group_parent(path: &str) -> Option<String> {
    let parts = group_parts(path);
    if parts.len() <= 1 {
        None
    } else {
        Some(parts[..parts.len() - 1].join("/"))
    }
}

/// 分组层级深度（顶层为 1）。
pub fn group_depth(path: &str) -> usize {
    group_parts(path).len()
}

/// 分组路径的最后一段（叶子名）。
pub fn group_leaf(path: &str) -> &str {
    group_parts(path).last().copied().unwrap_or("")
}

/// 判断主机所属分组 `host_group` 是否位于 `filter` 分组之内（含其子分组）。
pub fn group_within(host_group: &str, filter: &str) -> bool {
    let h = normalize_group(host_group);
    let f = normalize_group(filter);
    if f.is_empty() {
        return true;
    }
    h == f || h.starts_with(&format!("{f}/"))
}

/// 配置文件路径。
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("sun-shell")
}

pub fn profiles_path() -> PathBuf {
    config_dir().join("profiles.json")
}

/// 系统 known_hosts 路径。
pub fn known_hosts_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ssh")
        .join("known_hosts")
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProfilesFile {
    profiles: Vec<Profile>,
}

/// 配置仓库：负责加载/保存/增删改。
#[derive(Clone, Debug)]
pub struct ProfileStore {
    path: PathBuf,
    load_error: Option<String>,
    profiles: Vec<Profile>,
    /// 本机加密密钥盒：凭据写盘前加密、读取后解密（内存中始终是明文）。
    secret: SecretBox,
}

impl ProfileStore {
    /// 从默认路径加载；文件不存在时返回空仓库。
    ///
    /// 若发现配置文件里存在明文凭据或未勾选保存却仍残留的凭据，会立即重写一次，
    /// 把可保存的明文迁移为加密存储（`enc:v1:...`），并清除不应落盘的值。
    pub fn load() -> Self {
        let path = profiles_path();
        let store = Self::load_from(path.clone());
        if store.load_error().is_none() && raw_needs_credential_cleanup(&path) {
            let _ = store.save();
        }
        store
    }

    pub fn load_from(path: impl Into<PathBuf>) -> Self {
        Self::load_from_with_key(path, SecretBox::load_or_create())
    }

    /// 用指定密钥加载（测试 / 迁移场景）。
    pub fn load_from_with_key(path: impl Into<PathBuf>, secret: SecretBox) -> Self {
        let path = path.into();
        let loaded = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str::<ProfilesFile>(&text)
                .map(|f| f.profiles)
                .map_err(|e| format!("解析主机配置失败 {}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("读取主机配置失败 {}: {e}", path.display())),
        };
        let (mut profiles, load_error) = match loaded {
            Ok(profiles) => (profiles, None),
            Err(e) => (
                Vec::new(),
                Some(format!("{e}。已禁止覆盖，请修复后重新启动")),
            ),
        };
        // 只恢复明确勾选保存的凭据。未勾选时即使文件里残留旧值，也不能继续用于连接。
        for p in &mut profiles {
            if p.save_secret {
                if let Some(stored) = p.password.take() {
                    p.password = secret.decrypt(&stored).filter(|s| !s.is_empty());
                }
                if let AuthMethod::PrivateKey { passphrase, .. } = &mut p.auth {
                    if let Some(stored) = passphrase.take() {
                        *passphrase = secret.decrypt(&stored).filter(|s| !s.is_empty());
                    }
                }
            } else {
                p.password = None;
                if let AuthMethod::PrivateKey { passphrase, .. } = &mut p.auth {
                    *passphrase = None;
                }
            }
        }
        ProfileStore {
            path,
            load_error,
            profiles,
            secret,
        }
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    /// 保存成功后才发布变更，避免失败的编辑在下次保存时意外落盘。
    pub fn upsert_and_save(&mut self, profile: Profile) -> Result<()> {
        let mut next = self.clone();
        next.upsert(profile);
        next.save()?;
        *self = next;
        Ok(())
    }

    pub fn remove_and_save(&mut self, id: &str) -> Result<()> {
        let mut next = self.clone();
        next.remove(id).context("找不到要删除的主机配置")?;
        next.save()?;
        *self = next;
        Ok(())
    }

    pub(crate) fn template_key(&self) -> &SecretBox {
        &self.secret
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    /// 所有已使用的分组路径（归一化，含中间祖先分组），按字典序排列。
    pub fn all_groups(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        for p in &self.profiles {
            let Some(raw) = p.group.as_deref() else {
                continue;
            };
            let norm = normalize_group(raw);
            if norm.is_empty() {
                continue;
            }
            let parts = group_parts(&norm);
            let mut acc = String::new();
            for part in parts {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(part);
                set.insert(acc.clone());
            }
        }
        set.into_iter().collect()
    }

    pub fn get(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn upsert(&mut self, profile: Profile) {
        match self.profiles.iter_mut().find(|p| p.id == profile.id) {
            Some(existing) => *existing = profile,
            None => self.profiles.push(profile),
        }
    }

    pub fn remove(&mut self, id: &str) -> Option<Profile> {
        let idx = self.profiles.iter().position(|p| p.id == id)?;
        Some(self.profiles.remove(idx))
    }

    /// 把配置写回磁盘：勾选"保存凭据"的主机，密码/口令使用本机密钥加密后写入
    /// （`enc:v1:...`），未勾选的凭据不落盘。
    ///
    /// 使用同目录临时文件 + `sync_all` + 原子替换，避免异常中断造成配置截断。
    pub fn save(&self) -> Result<()> {
        if let Some(error) = self.load_error() {
            anyhow::bail!("{error}");
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建配置目录失败: {}", parent.display()))?;
        }
        let file = ProfilesFile {
            profiles: self.profiles.iter().map(|p| self.seal(p)).collect(),
        };
        let json = serde_json::to_string_pretty(&file)?;
        write_atomic(&self.path, json.as_bytes())
            .with_context(|| format!("写入配置文件失败: {}", self.path.display()))?;
        Ok(())
    }

    /// 写盘前处理凭据：勾选保存的加密后写入，未勾选的剔除。
    fn seal(&self, p: &Profile) -> Profile {
        let mut out = p.clone();
        if p.save_secret {
            out.password = p
                .password
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| self.secret.encrypt(s));
            if let AuthMethod::PrivateKey { passphrase, .. } = &mut out.auth {
                *passphrase = passphrase
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|s| self.secret.encrypt(s));
            }
        } else {
            out.password = None;
            if let AuthMethod::PrivateKey { passphrase, .. } = &mut out.auth {
                *passphrase = None;
            }
        }
        out
    }
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_else(|| "profiles.json".into());
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", uuid::Uuid::new_v4()));

    let result = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    result
}

/// 配置文件里是否存在需要清理或迁移的凭据。
fn raw_needs_credential_cleanup(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(file) = serde_json::from_str::<ProfilesFile>(&text) else {
        return false;
    };
    file.profiles.iter().any(|p| {
        let pw_needs_cleanup = p
            .password
            .as_deref()
            .map(|s| !s.is_empty() && (!p.save_secret || !SecretBox::is_encrypted(s)))
            .unwrap_or(false);
        let pp_needs_cleanup = matches!(
            &p.auth,
            AuthMethod::PrivateKey { passphrase: Some(s), .. }
                if !s.is_empty() && (!p.save_secret || !SecretBox::is_encrypted(s))
        );
        pw_needs_cleanup || pp_needs_cleanup
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitized_strips_all_credentials() {
        let mut p = Profile::new("prod", "example.com", "root");
        p.password = Some("secret".into());
        p.save_secret = true;
        assert_eq!(p.sanitized().password, None);
        assert!(!p.sanitized().save_secret);
        assert!(!p.sanitized().has_credentials());

        p.auth = AuthMethod::PrivateKey {
            key_path: "/tmp/id_ed25519".into(),
            passphrase: Some("pw".into()),
        };
        p.password = None;
        let clean = p.sanitized();
        assert_eq!(clean.passphrase(), None);
        assert!(!clean.has_credentials());
    }

    #[test]
    fn credentials_are_encrypted_at_rest() {
        let dir = std::env::temp_dir().join(format!("sun-shell-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("profiles.json");
        let key = SecretBox::from_key([9u8; 32]);
        let mut store = ProfileStore::load_from_with_key(&path, key.clone());
        let mut p = Profile::new("box", "10.0.0.1", "root");
        p.password = Some("secret-pw".into());
        p.save_secret = true;
        let id = p.id.clone();
        store.upsert(p);
        // 另一台未勾选保存凭据的主机
        let mut q = Profile::new("tmp", "10.0.0.2", "root");
        q.password = Some("not-saved".into());
        q.save_secret = false;
        let qid = q.id.clone();
        store.upsert(q);
        store.save().unwrap();

        // 内存里仍保留明文（供本次运行连接使用）
        assert_eq!(
            store.get(&id).unwrap().password.as_deref(),
            Some("secret-pw")
        );

        // 磁盘上：勾选的凭据是密文，未勾选的完全不落盘
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            !raw.contains("secret-pw"),
            "配置文件不应包含明文密码: {raw}"
        );
        assert!(
            !raw.contains("not-saved"),
            "未勾选保存的凭据不应落盘: {raw}"
        );
        assert!(raw.contains("enc:v1:"), "凭据应以密文形式保存: {raw}");

        // 同一密钥可解密回明文
        let reloaded = ProfileStore::load_from_with_key(&path, key);
        assert_eq!(
            reloaded.get(&id).unwrap().password.as_deref(),
            Some("secret-pw")
        );
        assert!(reloaded.get(&id).unwrap().save_secret);
        assert_eq!(reloaded.get(&qid).unwrap().password, None);

        // 密钥不匹配：解密失败，密码视为没有
        let wrong = ProfileStore::load_from_with_key(&path, SecretBox::from_key([1u8; 32]));
        assert_eq!(wrong.get(&id).unwrap().password, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_plaintext_is_migrated_to_ciphertext() {
        let dir = std::env::temp_dir().join(format!("sun-shell-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("profiles.json");
        // 模拟旧版本写下的明文配置
        let legacy = r#"{
  "profiles": [
    {
      "id": "11111111-2222-3333-4444-555555555555",
      "name": "old",
      "host": "10.0.0.9",
      "port": 22,
      "username": "root",
      "auth": { "type": "password" },
      "password": "old-plain-pw",
      "save_secret": true
    }
  ]
}"#;
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, legacy).unwrap();
        assert!(raw_needs_credential_cleanup(&path));

        let key = SecretBox::from_key([5u8; 32]);
        let store = ProfileStore::load_from_with_key(&path, key.clone());
        // 旧明文可读取
        assert_eq!(
            store.profiles()[0].password.as_deref(),
            Some("old-plain-pw")
        );
        // 重新保存后迁移为密文
        store.save().unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("old-plain-pw"));
        assert!(raw.contains("enc:v1:"));
        assert!(!raw_needs_credential_cleanup(&path));
        let again = ProfileStore::load_from_with_key(&path, key);
        assert_eq!(
            again.profiles()[0].password.as_deref(),
            Some("old-plain-pw")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn group_paths_support_nesting() {
        assert_eq!(normalize_group(" 生产 / Web / 前端 "), "生产/Web/前端");
        assert_eq!(normalize_group("//生产//"), "生产");
        assert_eq!(normalize_group("   "), "");

        assert_eq!(group_parts("生产/Web"), vec!["生产", "Web"]);
        assert_eq!(group_parent("生产/Web"), Some("生产".to_string()));
        assert_eq!(group_parent("生产"), None);
        assert_eq!(group_depth("生产/Web/前端"), 3);
        assert_eq!(group_depth(""), 0);
        assert_eq!(group_leaf("生产/Web"), "Web");
        assert_eq!(group_leaf("生产"), "生产");

        assert!(group_within("生产/Web", "生产"));
        assert!(group_within("生产", "生产"));
        assert!(!group_within("生产/Web", "生产/数据"));
        assert!(!group_within("生产环境", "生产"));
        assert!(group_within("", ""));
        assert!(group_within("任意", ""));
    }

    #[test]
    fn all_groups_includes_ancestors() {
        let dir = std::env::temp_dir().join(format!("sun-shell-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("profiles.json");
        let mut store = ProfileStore::load_from(&path);
        for (host, group) in [
            ("10.0.0.1", "生产/Web"),
            ("10.0.0.2", "生产/数据/主库"),
            ("10.0.0.3", "测试"),
            ("10.0.0.4", ""),
        ] {
            let mut p = Profile::new("", host, "root");
            p.group = Some(group.to_string()).filter(|g| !g.is_empty());
            store.upsert(p);
        }
        assert_eq!(
            store.all_groups(),
            vec!["测试", "生产", "生产/Web", "生产/数据", "生产/数据/主库"]
        );
    }

    #[test]
    fn store_roundtrip() {
        let dir = std::env::temp_dir().join(format!("sun-shell-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("profiles.json");
        let mut store = ProfileStore::load_from(&path);
        let p = Profile::new("box", "10.0.0.1", "ubuntu");
        let id = p.id.clone();
        store.upsert(p);
        store.save().unwrap();

        let reloaded = ProfileStore::load_from(&path);
        assert_eq!(reloaded.profiles().len(), 1);
        assert_eq!(reloaded.get(&id).unwrap().host, "10.0.0.1");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_file_is_read_only_and_preserved_on_later_edits() {
        let path = std::env::temp_dir().join(format!("sun-shell-{}.json", uuid::Uuid::new_v4()));
        for raw in [
            r#"{"profiles":[{"id":"ok","name":"a","username":"a","host":"a"},{"id":"bad","name":"b","host":"b"}]}"#,
            r#"{"unrecognized":true}"#,
            "{",
        ] {
            std::fs::write(&path, raw).unwrap();
            let mut store = ProfileStore::load_from_with_key(&path, SecretBox::from_key([2; 32]));
            assert!(store.load_error().is_some());
            assert!(store.upsert_and_save(Profile::new("c", "c", "c")).is_err());
            store.upsert(Profile::new("d", "d", "d"));
            assert!(store.save().is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn failed_save_rolls_back_edits_and_removals() {
        let path = std::env::temp_dir().join(format!("sun-shell-{}", uuid::Uuid::new_v4()));
        let mut store = ProfileStore::load_from_with_key(&path, SecretBox::from_key([3; 32]));
        let mut p = Profile::new("db", "old", "user");
        store.upsert(p.clone());
        std::fs::create_dir(&path).unwrap();
        p.host = "new".into();
        assert!(store.upsert_and_save(p.clone()).is_err());
        assert!(store.remove_and_save(&p.id).is_err());
        assert_eq!(store.get(&p.id).unwrap().host, "old");
        std::fs::remove_dir(path).unwrap();
    }

    #[test]
    fn save_is_atomic_and_cleans_temp_files() {
        let dir = std::env::temp_dir().join(format!("sun-shell-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("profiles.json");
        let mut store = ProfileStore::load_from(&path);
        store.upsert(Profile::new("first", "10.0.0.1", "root"));
        store.save().unwrap();
        store.upsert(Profile::new("second", "10.0.0.2", "root"));
        store.save().unwrap();

        let leftover_tmp: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftover_tmp.is_empty());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // 目标不可替换时应报错且清理临时文件。
        let dir_target = dir.join("occupied");
        std::fs::create_dir_all(&dir_target).unwrap();
        let bad_store = ProfileStore::load_from(&dir_target);
        assert!(bad_store.save().is_err());
        let leftover_after_err: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftover_after_err.is_empty());

        let _ = std::fs::remove_dir_all(dir);
    }
}
