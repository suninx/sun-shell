//! 与独立命令任务分开存储的交互式终端片段。
use crate::config::{write_atomic, ProfileStore};
use crate::secret::SecretBox;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snippet {
    pub id: Uuid,
    pub name: String,
    pub text: String,
}

impl Default for Snippet {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            name: String::new(),
            text: String::new(),
        }
    }
}

impl Snippet {
    pub fn input(&self, execute: bool) -> Result<Vec<u8>> {
        ensure!(
            !self.text.trim().is_empty() && self.text.len() <= 65536,
            "片段内容应为 1 至 65536 字节"
        );
        ensure!(
            !self.text.chars().any(|c| c.is_control() && c != '\n'),
            "片段不能包含终端控制字符"
        );
        ensure!(
            execute || !self.text.contains('\n'),
            "多行片段请预览后确认执行"
        );
        let mut input = self.text.replace('\n', "\r").into_bytes();
        if execute && !input.ends_with(b"\r") {
            input.push(b'\r');
        }
        Ok(input)
    }
}

fn validate(items: &[Snippet]) -> Result<()> {
    let mut ids = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    for s in items {
        ensure!(
            !s.name.trim().is_empty() && s.name.chars().count() <= 80,
            "请输入 1 至 80 字符的片段名称"
        );
        ensure!(
            ids.insert(s.id) && names.insert(s.name.trim()),
            "片段名称或标识重复"
        );
        s.input(true)?;
    }
    Ok(())
}

impl ProfileStore {
    pub fn load_snippets(&self) -> Result<Vec<Snippet>> {
        let raw = match std::fs::read_to_string(self.path().with_extension("snippets")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            result => result.context("读取片段失败")?,
        };
        ensure!(SecretBox::is_encrypted(&raw), "片段文件格式无效");
        let plain = self
            .template_key()
            .decrypt(&raw)
            .context("片段解密失败，请检查本机密钥")?;
        let items: Vec<Snippet> = serde_json::from_str(&plain).context("读取片段列表失败")?;
        validate(&items)?;
        Ok(items)
    }

    pub fn save_snippets(&self, previous: &[Snippet], items: &[Snippet]) -> Result<()> {
        validate(items)?;
        ensure!(
            self.load_snippets()? == previous,
            "片段列表已变化，请重新加载"
        );
        let data = self.template_key().encrypt(&serde_json::to_string(items)?);
        ensure!(SecretBox::is_encrypted(&data), "片段加密失败");
        let path = self.path().with_extension("snippets");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_atomic(&path, data.as_bytes()).context("保存片段失败")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snippets_are_encrypted_and_fill_never_submits() {
        let path = std::env::temp_dir().join(format!("{}.json", Uuid::new_v4()));
        let store = ProfileStore::load_from_with_key(&path, SecretBox::from_key([5; 32]));
        let mut s = Snippet {
            name: "示例".into(),
            text: "echo demo".into(),
            ..Default::default()
        };
        assert_eq!(s.input(false).unwrap(), b"echo demo");
        assert_eq!(s.input(true).unwrap(), b"echo demo\r");
        store.save_snippets(&[], &[s.clone()]).unwrap();
        let data = path.with_extension("snippets");
        assert!(!std::fs::read_to_string(&data).unwrap().contains("demo"));
        assert!(store.save_snippets(&[], &[]).is_err());
        let items = store.load_snippets().unwrap();
        s.text = "a\nb".into();
        assert!(s.input(false).is_err());
        assert_eq!(s.input(true).unwrap(), b"a\rb\r");
        store.save_snippets(&items, &[s.clone()]).unwrap();
        s.text = "a\rb".into();
        assert!(s.input(false).is_err());
        s.text = "\x1b[A".into();
        assert!(s.input(true).is_err());
        store
            .save_snippets(&store.load_snippets().unwrap(), &[])
            .unwrap();
        assert!(store.load_snippets().unwrap().is_empty());
        std::fs::remove_file(data).unwrap();
    }
}
