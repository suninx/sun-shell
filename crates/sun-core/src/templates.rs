//! 本地任务模板。只持久化操作内容，不绑定窗口或 SSH 凭据。
use crate::{
    config::{write_atomic, ProfileStore},
    secret::SecretBox,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskTemplate {
    pub id: Uuid,
    pub name: String,
    pub command: String,
    pub reason: String,
    pub timeout: u64,
}

impl Default for TaskTemplate {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            name: String::new(),
            command: String::new(),
            reason: String::new(),
            timeout: 60,
        }
    }
}

impl TaskTemplate {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty() && self.name.chars().count() <= 80,
            "模板名称应为 1 至 80 字符"
        );
        ensure!(
            !self.command.trim().is_empty()
                && self.command.len() <= 65536
                && !self.command.contains('\0'),
            "命令应为 1 至 65536 字节且不含空字符"
        );
        ensure!(self.reason.chars().count() <= 512, "说明不能超过 512 字符");
        ensure!(
            (1..=3600).contains(&self.timeout),
            "命令超时应为 1 至 3600 秒"
        );
        Ok(())
    }
}

impl ProfileStore {
    pub fn load_templates(&self) -> Result<Vec<TaskTemplate>> {
        let path = self.path().with_extension("tasks");
        let raw = match std::fs::read_to_string(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            result => result.context("读取模板失败")?,
        };
        ensure!(SecretBox::is_encrypted(&raw), "模板格式无效，请恢复原文件");
        let plain = self
            .template_key()
            .decrypt(&raw)
            .context("无法解密模板，请检查本机密钥或恢复备份")?;
        let list: Vec<TaskTemplate> = serde_json::from_str(&plain).context("模板格式无效")?;
        let mut ids = std::collections::BTreeSet::new();
        for item in &list {
            item.validate()?;
            ensure!(ids.insert(item.id), "模板标识重复");
        }
        Ok(list)
    }

    /// 写入前重新读取以避免覆盖其它窗口的变更；加密失败时不发布。
    pub fn change_template(
        &self,
        previous: &[TaskTemplate],
        id: Uuid,
        replacement: Option<TaskTemplate>,
    ) -> Result<Vec<TaskTemplate>> {
        let mut items = self.load_templates()?;
        ensure!(items == previous, "本地模板已变化，请重新加载");
        let index = items.iter().position(|t| t.id == id);
        if let Some(t) = replacement {
            ensure!(t.id == id, "模板标识不匹配");
            t.validate()?;
            ensure!(
                !items
                    .iter()
                    .any(|i| i.id != id && i.name.trim() == t.name.trim()),
                "已有同名模板"
            );
            if let Some(idx) = index {
                items[idx] = t;
            } else {
                items.push(t);
            }
        } else {
            items.remove(index.context("未找到模板")?);
        }
        let path = self.path().with_extension("tasks");
        let encrypted = self.template_key().encrypt(&serde_json::to_string(&items)?);
        ensure!(SecretBox::is_encrypted(&encrypted), "模板加密失败");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_atomic(&path, encrypted.as_bytes()).context("保存模板失败")?;
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_crud_validation_and_damaged_file_protection() {
        let path = std::env::temp_dir().join(format!("demo-{}.json", Uuid::new_v4()));
        let store = ProfileStore::load_from_with_key(&path, SecretBox::from_key([3; 32]));
        let mut item = TaskTemplate {
            name: "示例".into(),
            command: "printf sample".into(),
            ..Default::default()
        };
        let list = store
            .change_template(&[], item.id, Some(item.clone()))
            .unwrap();
        assert!(!std::fs::read_to_string(path.with_extension("tasks"))
            .unwrap()
            .contains("sample"));
        assert!(store.change_template(&[], item.id, None).is_err());
        item.timeout = 0;
        assert!(store
            .change_template(&list, item.id, Some(item.clone()))
            .is_err());
        item.timeout = 30;
        item.command = "printf updated".into();
        let list = store
            .change_template(&list, item.id, Some(item.clone()))
            .unwrap();
        assert_eq!(store.load_templates().unwrap()[0].command, "printf updated");
        assert!(store
            .change_template(&list, item.id, None)
            .unwrap()
            .is_empty());
        let data = path.with_extension("tasks");
        std::fs::write(&data, b"broken").unwrap();
        assert!(store.change_template(&[], item.id, Some(item)).is_err());
        assert_eq!(std::fs::read_to_string(&data).unwrap(), "broken");
        std::fs::remove_file(data).unwrap();
    }
}
