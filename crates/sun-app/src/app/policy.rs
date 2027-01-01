use super::*;
use sun_core::mcp::{HostPolicy, PolicyMode};

pub(super) fn tool_name<'a>(cmd: &'a str, args: &Value) -> &'a str {
    if cmd == "sftp_toggle" && args["open"] == false {
        return "close_sftp";
    }
    McpSettings::map_control_cmd_to_tool(cmd).unwrap_or(cmd)
}

fn policy_operations(ui: &mut Ui, rule: &mut HostPolicy) {
    let colors = theme::palette(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.label(RichText::new("允许操作").size(12.0).color(colors.text_sub));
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
        let colors = theme::palette(ui.ctx());
        let mut changed = false;
        mcp_tab_content(ui, "policies_scroll", |ui| {
            mcp_section_header(ui, "主机和分组权限");
            ui.add_space(12.0);
            mcp_caption(
                ui,
                "主机优先，其次取最近的上级分组。未配置时使用全局设置。取消勾选的操作始终禁止，勾选的操作仍受策略模式限制。",
            );
            ui.add_space(14.0);
            let groups = self
                .store
                .all_groups()
                .into_iter()
                .map(|g| (true, group_parent(&g), format!("分组 · {g}"), g));
            let hosts = self.store.profiles().iter().map(|p| {
                (
                    false,
                    p.group.clone(),
                    format!(
                        "{} · {} · {}",
                        p.group.as_deref().unwrap_or("未分组"),
                        p.name,
                        p.display_target()
                    ),
                    p.id.clone(),
                )
            });
            for (group, parent, label, id) in groups.chain(hosts) {
                ui.push_id((group, &id), |ui| {
                    Frame::new()
                        .fill(colors.bg_card)
                        .corner_radius(8.0)
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            let policies = if group {
                                &mut self.mcp_settings.group_policies
                            } else {
                                &mut self.mcp_settings.host_policies
                            };
                            let mut custom = policies.contains_key(&id);
                            mcp_card_header(ui, label, |ui| {
                                mcp_checkbox(ui, &mut custom, "独立策略", true);
                            });
                            if !custom {
                                changed |= policies.remove(&id).is_some();
                                let source = parent
                                    .as_deref()
                                    .and_then(|path| self.mcp_settings.group_policy(path))
                                    .map_or_else(
                                        || "继承全局".to_string(),
                                        |(path, _)| format!("继承分组 · {path}"),
                                    );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(source).size(12.0).color(colors.text_faint),
                                    )
                                    .truncate(),
                                );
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
                                                    colors.text_sub
                                                } else {
                                                    colors.amber
                                                },
                                            ));
                                            ui.ctx().request_repaint_after(Duration::from_secs(1));
                                        }
                                    });
                                    ui.add_space(8.0);
                                    policy_operations(ui, rule);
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
    use super::super::tests::{click_at, mcp_test_app, render, text_rect};
    use super::*;

    #[test]
    fn policy_cards_show_the_effective_group_or_global_source() {
        let mut app = mcp_test_app(McpSubTab::Policies);
        let mut host = Profile::new("sample", "demo", "user");
        host.group = Some(" a / b / c ".into());
        app.store.upsert(host.clone());
        let sources = |app: &mut SunApp| {
            render(app, vec![])
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) if t.galley.text().starts_with("继承") => {
                        Some(t.galley.text().to_owned())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // a、a/b、a/b/c 和主机均未设置策略。
        assert_eq!(sources(&mut app), ["继承全局"; 4]);
        for path in ["a", "a/b"] {
            app.mcp_settings
                .group_policies
                .insert(path.into(), HostPolicy::default());
        }
        assert_eq!(sources(&mut app), ["继承分组 · a/b"; 2]);
        app.mcp_settings
            .group_policies
            .insert("a/b/c".into(), HostPolicy::default());
        assert_eq!(sources(&mut app), ["继承分组 · a/b/c"]);
        app.mcp_settings.group_policies.remove("a/b/c");
        app.mcp_settings
            .host_policies
            .insert(host.id, HostPolicy::default());
        assert_eq!(sources(&mut app), ["继承分组 · a/b"]);
        app.mcp_settings.group_policies.remove("a/b");
        assert_eq!(sources(&mut app), ["继承分组 · a"; 2]);
    }

    #[test]
    fn allowed_operations_checkbox_blocks_when_unchecked() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut rule = HostPolicy {
            mode: PolicyMode::Allow,
            ..Default::default()
        };
        let draw = |rule: &mut HostPolicy, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    policy_operations(ui, rule);
                },
            );
            output.textures_delta.clear();
            output.shapes
        };
        let shapes = draw(&mut rule, vec![]);
        assert!(text_rect(&shapes, "允许操作").is_some());
        let pos = text_rect(&shapes, "删除 / 改名").unwrap().center();
        draw(&mut rule, click_at(pos));
        for tool in ["sftp_delete", "sftp_rename"] {
            assert!(rule.requires_confirmation(tool, 0).is_err());
        }
        assert_eq!(rule.requires_confirmation("sftp_list", 0), Ok(false));
        draw(&mut rule, click_at(pos));
        assert!(rule.blocked.is_empty());
    }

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
