use super::*;
use sun_core::mcp::{HostPolicy, PolicyMode};

pub(super) fn tool_name<'a>(cmd: &'a str, args: &Value) -> &'a str {
    if cmd == "sftp_toggle" && args["open"] == false {
        return "close_sftp";
    }
    McpSettings::map_control_cmd_to_tool(cmd).unwrap_or(cmd)
}

impl SunApp {
    pub(super) fn policy_profile(&self, cmd: &str, args: &Value) -> Option<&Profile> {
        match cmd {
            "add_profile" => self.store.get(args["id"].as_str()?),
            "connect" | "remove_profile" | "supply_password" | "sftp_toggle" | "sftp_connect"
                if args["profile"].is_string() =>
            {
                let key = args["profile"].as_str()?;
                self.store
                    .profiles()
                    .iter()
                    .find(|p| p.id == key || p.name == key || p.host == key)
            }
            "host_key_reply"
                if self.pending_host_key().is_some_and(|p| {
                    self.sftp_session.as_ref().is_some_and(|s| s.id == p.tab_id)
                }) =>
            {
                self.sftp_session.as_ref().map(|s| &s.profile)
            }
            "sftp_connect" | "sftp_toggle" if args["tab_id"].is_string() => {
                Some(&self.tabs[self.tab_index(args).ok()?].profile)
            }
            c if c.starts_with("sftp_") => self.sftp_session.as_ref().map(|s| &s.profile),
            _ => {
                let (id, _, _) = self.resolve_target_tab(cmd, args)?;
                self.tabs.iter().find(|t| t.id == id).map(|t| &t.profile)
            }
        }
    }

    pub(super) fn host_decision(&self, cmd: &str, args: &Value) -> Result<Option<bool>, String> {
        let now = chrono::Utc::now().timestamp();
        if cmd == "screenshot" {
            let mut ask = false;
            for tab in &self.tabs {
                if let Some(rule) = self.mcp_settings.policy(&tab.profile) {
                    if rule.requires_confirmation("get_screen", now)? {
                        ask = true;
                    }
                }
            }
            if ask {
                return Ok(Some(true));
            }
        }
        let tool = tool_name(cmd, args);
        let Some(profile) = self.policy_profile(cmd, args) else {
            return Ok(None);
        };
        let Some(rule) = self.mcp_settings.policy(profile) else {
            return Ok(None);
        };
        rule.requires_confirmation(tool, now).map(Some)
    }

    pub(super) fn client_state(&self, conn: u64) -> Value {
        let mut state = self.state_json();
        if let Some(s) = &self.sftp_session {
            let visible = match self.host_decision("sftp_list", &Value::Null) {
                Err(_) => false,
                Ok(Some(true)) => self.listing_grants.get(&conn) == Some(&(s.id, s.panel.list_seq)),
                _ => true,
            };
            if !visible || !self.mcp_settings.is_tool_enabled("sftp_list") {
                state["sftp"]["entries"] = json!([]);
            }
        }
        state
    }

    pub(super) fn policy_ui(&mut self, ui: &mut Ui) {
        let mut changed = false;
        mcp_tab_content(ui, "policies_scroll", |ui| {
            mcp_section_header(ui, "主机和分组权限");
            ui.add_space(12.0);
            mcp_caption(
                ui,
                "主机优先，其次取最近的上级分组。未配置时使用全局设置。取消勾选的操作始终禁止。",
            );
            ui.add_space(14.0);
            let groups = self
                .store
                .all_groups()
                .into_iter()
                .map(|g| (true, g.clone(), format!("分组 · {g}")));
            let hosts = self.store.profiles().iter().map(|p| {
                (
                    false,
                    p.id.clone(),
                    format!(
                        "{} · {} · {}",
                        p.group.as_deref().unwrap_or("未分组"),
                        p.name,
                        p.display_target()
                    ),
                )
            });
            for (group, id, label) in groups.chain(hosts) {
                let policies = if group {
                    &mut self.mcp_settings.group_policies
                } else {
                    &mut self.mcp_settings.host_policies
                };
                ui.push_id((group, &id), |ui| {
                    let mut custom = policies.contains_key(&id);
                    Frame::new()
                        .fill(Palette::BG_CARD)
                        .corner_radius(8.0)
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                ui.label(
                                    RichText::new(&label)
                                        .font(theme::font_semibold(13.0))
                                        .color(Palette::TEXT),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if !custom {
                                        ui.label(
                                            RichText::new("继承全局")
                                                .size(12.0)
                                                .color(Palette::TEXT_FAINT),
                                        );
                                    }
                                    mcp_checkbox(ui, &mut custom, "独立策略", true);
                                });
                            });
                            if !custom {
                                if policies.contains_key(&id) {
                                    policies.remove(&id);
                                    changed = true;
                                }
                            } else {
                                if !policies.contains_key(&id) {
                                    policies.insert(id.clone(), HostPolicy::default());
                                    changed = true;
                                }
                                if let Some(rule) = policies.get_mut(&id) {
                                    let before = rule.clone();
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        for (mode, name) in [
                                            (PolicyMode::Deny, "禁止"),
                                            (PolicyMode::ReadOnly, "只读"),
                                            (PolicyMode::Confirm, "逐次确认"),
                                            (PolicyMode::Allow, "免确认"),
                                        ] {
                                            if mcp_chip(ui, name, rule.mode == mode).clicked() {
                                                rule.mode = mode;
                                            }
                                        }
                                        ui.add_space(4.0);
                                        if small_button(ui, "授权 15 分钟", true).clicked() {
                                            rule.mode = PolicyMode::Until(
                                                chrono::Utc::now().timestamp() + 900,
                                            );
                                        }
                                        if let PolicyMode::Until(end) = rule.mode {
                                            let left = end - chrono::Utc::now().timestamp();
                                            let text = if left > 0 {
                                                format!("剩余 {} 分钟", (left + 59) / 60)
                                            } else {
                                                "已到期 · 禁止".into()
                                            };
                                            ui.label(RichText::new(text).size(12.0).color(
                                                if left > 0 {
                                                    Palette::TEXT_SUB
                                                } else {
                                                    Palette::AMBER
                                                },
                                            ));
                                            ui.ctx().request_repaint_after(Duration::from_secs(1));
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 10.0;
                                        ui.label(
                                            RichText::new("禁用操作")
                                                .size(12.0)
                                                .color(Palette::TEXT_SUB),
                                        );
                                        for (key, label) in [
                                            ("get_screen", "读屏"),
                                            ("send_input", "输入"),
                                            ("sftp_list", "列目录"),
                                            ("sftp_download", "下载"),
                                            ("sftp_upload", "上传 / 建目录"),
                                            ("sftp_delete", "删除 / 改名"),
                                        ] {
                                            let mut enabled = !rule.blocked.contains(key);
                                            if mcp_checkbox(ui, &mut enabled, label, true) {
                                                if enabled {
                                                    rule.blocked.remove(key);
                                                } else {
                                                    rule.blocked.insert(key.into());
                                                }
                                            }
                                        }
                                    });
                                    changed |= before != *rule;
                                }
                            }
                        });
                    ui.add_space(8.0);
                });
            }
        });
        if changed {
            self.deny_pending(|_| true);
            self.listing_grants.clear();
            self.grants.clear();
            self.save_mcp_settings();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nearest_group_and_host_override_global_brave() {
        let mut app = super::super::tests::test_app();
        let mut p = Profile::new("sample", "demo", "user");
        p.group = Some("a/b/c".into());
        app.attach_tab(
            p.clone(),
            mpsc::unbounded_channel().0,
            mpsc::unbounded_channel().1,
        );
        app.mcp_settings.brave_mode = true;
        let rule = |mode| HostPolicy {
            mode,
            ..Default::default()
        };
        app.mcp_settings
            .group_policies
            .insert("a".into(), rule(PolicyMode::Deny));
        assert!(app.host_decision("screen", &json!({})).is_err());
        app.mcp_settings
            .group_policies
            .insert("a/b".into(), rule(PolicyMode::ReadOnly));
        assert_eq!(app.host_decision("screen", &json!({})), Ok(Some(false)));
        assert!(app.host_decision("input", &json!({})).is_err());
        app.mcp_settings
            .host_policies
            .insert(p.id.clone(), rule(PolicyMode::Confirm));
        assert_eq!(app.host_decision("input", &json!({})), Ok(Some(true)));
        for tool in [
            "get_screen",
            "send_input",
            "sftp_list",
            "sftp_upload",
            "sftp_download",
            "sftp_delete",
        ] {
            let mut r = rule(PolicyMode::Allow);
            r.blocked.insert(tool.into());
            assert!(r.requires_confirmation(tool, 10).is_err());
        }
        assert!(rule(PolicyMode::Until(10))
            .requires_confirmation("get_screen", 10)
            .is_err());
        assert_eq!(
            rule(PolicyMode::Until(10)).requires_confirmation("send_input", 9),
            Ok(false)
        );
    }
}
