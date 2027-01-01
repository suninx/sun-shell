//! 同一列表展示两种加密文件。记录始终写回来源，读取失败时不迁移或覆盖文件。
use super::*;
use sun_core::templates::TaskTemplate;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Source {
    Snippet,
    Template,
}

#[derive(Default)]
pub(super) struct Library {
    pub items: Vec<Snippet>,
    pub error: Option<String>,
    templates: Vec<Snippet>,
    template_error: Option<String>,
}

fn from_template(item: TaskTemplate) -> Snippet {
    Snippet {
        id: item.id,
        name: item.name,
        text: item.command,
        reason: item.reason,
        timeout: item.timeout,
    }
}

fn as_template(item: &Snippet) -> TaskTemplate {
    TaskTemplate {
        id: item.id,
        name: item.name.clone(),
        command: item.text.clone(),
        reason: item.reason.clone(),
        timeout: item.timeout,
    }
}

impl Library {
    pub fn load(store: &ProfileStore) -> Self {
        let mut library = Self::default();
        match store.load_snippets() {
            Ok(items) => library.items = items,
            Err(e) => library.error = Some(e.to_string()),
        }
        match store.load_templates() {
            Ok(items) => library.templates = items.into_iter().map(from_template).collect(),
            Err(e) => library.template_error = Some(e.to_string()),
        }
        library
    }

    pub fn errors(&self) -> impl Iterator<Item = &String> {
        self.error.iter().chain(&self.template_error)
    }

    pub fn entries(&self) -> impl Iterator<Item = (Source, &Snippet)> {
        self.items
            .iter()
            .map(|item| (Source::Snippet, item))
            .chain(self.templates.iter().map(|item| (Source::Template, item)))
    }

    pub fn len(&self) -> usize {
        self.items.len() + self.templates.len()
    }

    pub fn suggest_name(&self, name: &str) -> String {
        let names: std::collections::HashSet<_> =
            self.entries().map(|(_, item)| item.name.trim()).collect();
        let base = match name.trim() {
            "" => "新片段",
            name => name,
        };
        let mut index = 0;
        loop {
            let suffix = match index {
                0 => String::new(),
                1 => " 副本".into(),
                i => format!(" 副本 {i}"),
            };
            let limit = Snippet::MAX_NAME_LEN - suffix.chars().count();
            let prefix: String = base.chars().take(limit).collect();
            let candidate = format!("{}{suffix}", prefix.trim_end());
            if !names.contains(candidate.as_str()) {
                return candidate;
            }
            index += 1;
        }
    }

    pub fn change(
        &mut self,
        store: &ProfileStore,
        (source, id): (Source, Uuid),
        replacement: Option<Snippet>,
    ) -> anyhow::Result<()> {
        if let Some(item) = &replacement {
            anyhow::ensure!(item.id == id, "片段标识不匹配");
            // 两个文件中原本可能存在同名记录，允许原地编辑，禁止新建同名片段。
            let old_name = self
                .entries()
                .find(|(s, x)| (*s, x.id) == (source, id))
                .map(|(_, x)| x.name.trim());
            if old_name != Some(item.name.trim()) {
                anyhow::ensure!(
                    !self
                        .entries()
                        .any(|(_, x)| x.name.trim() == item.name.trim()),
                    "已有同名片段"
                );
            }
        }
        match source {
            Source::Snippet => {
                anyhow::ensure!(self.error.is_none(), "请先重新加载片段");
                let mut next = self.items.clone();
                if let Some(item) = replacement {
                    if let Some(old) = next.iter_mut().find(|x| x.id == id) {
                        *old = item;
                    } else {
                        next.push(item);
                    }
                } else {
                    next.retain(|x| x.id != id);
                }
                store.save_snippets(&self.items, &next)?;
                self.items = next;
            }
            Source::Template => {
                anyhow::ensure!(self.template_error.is_none(), "请先重新加载模板");
                let old: Vec<_> = self.templates.iter().map(as_template).collect();
                let next =
                    store.change_template(&old, id, replacement.as_ref().map(as_template))?;
                self.templates = next.into_iter().map(from_template).collect();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::test_app;
    use std::fs;

    #[test]
    fn suggested_copy_names_fit_and_avoid_both_files() {
        let mut library = Library::default();
        assert_eq!(library.suggest_name("   "), "新片段");
        let name = "名".repeat(80);
        library.templates.push(Snippet {
            name: name.clone(),
            ..Default::default()
        });
        let copy = library.suggest_name(&name);
        assert_eq!(copy.chars().count(), 80);
        assert!(copy.ends_with(" 副本"));
        library.items.push(Snippet {
            name: copy,
            ..Default::default()
        });
        let next = library.suggest_name(&name);
        assert_eq!(next.chars().count(), 80);
        assert!(next.ends_with(" 副本 2"));
    }

    #[test]
    fn matching_ids_and_names_in_old_files_stay_independent() {
        let app = test_app();
        let store = &app.store;
        let item = Snippet {
            name: "同名".into(),
            text: "printf first".into(),
            ..Default::default()
        };
        let id = item.id;
        let snippets = store.path().with_extension("snippets");
        let templates = store.path().with_extension("tasks");
        store
            .save_snippets(&[], std::slice::from_ref(&item))
            .unwrap();
        let mut old = as_template(&item);
        old.reason = "用途".into();
        old.command = "printf second".into();
        old.timeout = 130;
        store.change_template(&[], id, Some(old)).unwrap();
        let original = fs::read(&snippets).unwrap();
        let mut library = Library::load(store);
        assert_eq!(library.len(), 2);
        let mut edited = library.templates[0].clone();
        assert_eq!(edited.text, "printf second");
        assert_eq!(edited.timeout, 130);
        assert_eq!(edited.reason, "用途");
        edited.timeout = 42;
        library
            .change(store, (Source::Template, id), Some(edited))
            .unwrap();
        assert_eq!(store.load_templates().unwrap()[0].timeout, 42);
        let duplicate = Snippet {
            id: Uuid::new_v4(),
            ..item.clone()
        };
        assert!(library
            .change(store, (Source::Snippet, duplicate.id), Some(duplicate))
            .is_err());
        library.change(store, (Source::Template, id), None).unwrap();
        assert_eq!(fs::read(&snippets).unwrap(), original);
        assert!(store.load_templates().unwrap().is_empty());
        assert!(store.load_snippets().unwrap() == [item]);
        fs::remove_file(snippets).unwrap();
        fs::remove_file(templates).unwrap();
    }

    #[test]
    fn damaged_templates_do_not_prevent_snippet_edits_or_get_overwritten() {
        let app = test_app();
        let store = &app.store;
        let old = store.path().with_extension("tasks");
        fs::write(&old, b"broken").unwrap();
        let mut library = Library::load(store);
        assert_eq!(library.errors().count(), 1);
        let item = Snippet {
            name: "模板".into(),
            text: "printf hello".into(),
            ..Default::default()
        };
        let id = item.id;
        assert!(library
            .change(store, (Source::Template, id), Some(item.clone()))
            .is_err());
        library
            .change(store, (Source::Snippet, id), Some(item))
            .unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"broken");
        store.save_snippets(&library.items, &[]).unwrap();
        assert!(library.change(store, (Source::Snippet, id), None).is_err());
        assert_eq!(library.len(), 1);
        fs::remove_file(old).unwrap();
        fs::remove_file(store.path().with_extension("snippets")).unwrap();
    }
}
