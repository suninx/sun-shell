use super::*;
pub(super) fn preview(tool: &str, args: &Value) -> String {
    let val = |k: &str| args[k].as_str().unwrap_or("—");
    let overwrite = if args["overwrite"] == false {
        "禁止覆盖"
    } else {
        "允许覆盖"
    };
    let desc = match tool {
        "send_input" => format!(
            "输入{} {}",
            if args["enter"] == true {
                "并回车"
            } else {
                "不回车"
            },
            val("text")
        ),
        "exec_command" => format!(
            "独立执行 · {} 秒超时 · {}",
            args["timeout_secs"].as_u64().unwrap_or(60),
            val("command")
        ),
        "sftp_upload" => format!(
            "上传 {} → {} · {overwrite}",
            val("local"),
            val("remote_dir")
        ),
        "sftp_download" => format!("下载 {} → {} · {overwrite}", val("remote"), val("local")),
        "sftp_delete" => format!("删除 {} · 无法撤销", val("path")),
        "sftp_rename" => format!("重命名 {} → {}", val("from"), val("to")),
        "screenshot" => format!("保存窗口截图至 {}", val("path")),
        "host_key_reply" => {
            if args["accept"] == true {
                "接受并保存主机密钥".into()
            } else {
                "拒绝主机密钥".into()
            }
        }
        _ => format!("操作 · {tool}"),
    };
    single_line_preview(&desc, 140)
}

impl SunApp {
    pub(super) fn approval_target(&self, call: &control::ControlCall) -> Value {
        let profile = self
            .policy_profile(&call.cmd, &call.args)
            .map(|p| json!([p.id, p.host, p.port, p.username, p.group]));
        let tab = self.resolve_target_tab(&call.cmd, &call.args).map(|v| v.0);
        let sftp = call
            .cmd
            .starts_with("sftp_")
            .then(|| self.sftp_session.as_ref().map(|s| s.id));
        let key = (call.cmd == "host_key_reply")
            .then(|| self.pending_host_key().map(|p| (&p.fingerprint, p.tab_id)));
        json!([profile, tab, sftp, key])
    }
    pub(super) fn expire_approvals(&mut self) {
        let active = self.telemetry.active_conn_ids();
        self.grants
            .retain(|(id, _, _), until| active.contains(id) && Instant::now() < *until);
        let valid = |p: &McpAuthPrompt| {
            if p.requested.elapsed().as_secs() >= 70 || !active.contains(&p.conn_id) {
                let _ = p.call.reply.send(Err("审批超时或客户端已断开".into()));
                false
            } else {
                true
            }
        };
        if self.mcp_auth_prompt.as_ref().is_some_and(|p| !valid(p)) {
            self.mcp_auth_prompt = None;
        }
        self.mcp_auth_queue.retain(valid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timed_approval_is_limited_to_original_connection_tab_and_tool() {
        let mut app = super::super::tests::test_app();
        let ctx = app.ctx.clone();
        for name in ["first", "second"] {
            app.attach_tab(
                Profile::new(name, "demo", "demo"),
                mpsc::unbounded_channel().0,
                mpsc::unbounded_channel().1,
            );
        }
        let conn = app
            .telemetry
            .register_conn_with_label("demo".into(), "demo", None);
        let make = || control::ControlCall {
            cmd: "input".into(),
            args: json!({"text":"sample","enter":true}),
            conn_id: conn,
            client_label: "demo".into(),
            reply: std::sync::mpsc::channel().0,
        };
        app.pairs.trust_test(conn);
        app.active = Some(0);
        app.dispatch_call(&ctx, make());
        assert_eq!(app.mcp_auth_queue.len(), 1);
        app.active = Some(1);
        app.resolve_mcp_auth(&ctx, McpAuthDecision::Timed);
        assert!(app
            .grants
            .contains_key(&(conn, app.tabs[0].id, "send_input".into())));
        app.dispatch_call(&ctx, make());
        assert_eq!(app.mcp_auth_queue.len(), 1);
        app.active = Some(0);
        app.dispatch_call(&ctx, make());
        assert_eq!(app.mcp_auth_queue.len(), 1);
        let mut different = make();
        different.cmd = "exec_command".into();
        app.dispatch_call(&ctx, different);
        assert_eq!(app.mcp_auth_queue.len(), 2);
        app.resolve_mcp_auth(&ctx, McpAuthDecision::DenyAll);
        assert!(app.mcp_auth_queue.is_empty());
        app.set_access(0, Access::Paused);
        assert!(app.grants.is_empty());
    }
}
