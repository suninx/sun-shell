use super::*;
use std::collections::BTreeMap;

#[derive(Clone)]
pub(super) struct Launch {
    pub tab: Uuid,
    pub command: String,
    pub timeout: u64,
    pub task: String,
    pub reason: String,
}
impl Launch {
    pub fn args(&self) -> Value {
        json!({"tab_id":self.tab,"command":self.command,"timeout_secs":self.timeout,"task_id":self.task,"reason":self.reason})
    }
}
#[derive(serde::Serialize)]
struct Step {
    time: String,
    client: String,
    tool: String,
    reason: String,
    status: String,
    duration_ms: u64,
    result: Value,
    #[serde(skip)]
    repeat: Option<Launch>,
}
type Groups = BTreeMap<(u64, String), Vec<Step>>;
fn group_entries(logs: &[control::McpAuditEntry], jobs: &VecDeque<jobs::CommandTask>) -> Groups {
    let mut groups = Groups::new();
    for j in jobs {
        let result = j.job.snapshot();
        let state = match result["status"].as_str() {
            Some("exited") if result["exit_code"] == 0 => "成功",
            Some("exited" | "failed") => "失败",
            Some("cancelled") => "已取消",
            Some("timed_out") => "超时",
            _ => "运行中",
        };
        groups.entry((j.owner,j.launch.task.clone())).or_default().push(Step{
            time:j.at.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),client:j.client.clone(),tool:"exec_command".into(),reason:j.launch.reason.clone(),
            status:state.into(),duration_ms:result["duration_ms"].as_u64().unwrap_or_default(),
            result:json!({"target":j.target,"job_id":j.id,"command":j.launch.command,"output":result}),
            repeat:(!j.job.running()).then(||j.launch.clone())
        });
    }
    for e in logs.iter().rev() {
        let input = serde_json::from_str::<Value>(&e.input).unwrap_or(Value::Null);
        let out = serde_json::from_str::<Value>(&e.output).unwrap_or_else(|_| json!(e.output));
        let job = jobs.iter().find(|j| {
            j.owner == e.conn_id
                && (input["job_id"] == j.id.to_string() || out["job_id"] == j.id.to_string())
        });
        if job.is_some() && e.tool == "exec_command" && e.ok {
            continue;
        }
        let task = input["task_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| job.map(|j| j.launch.task.as_str()))
            .map(str::to_string)
            .unwrap_or_else(|| format!("操作 #{}", e.seq));
        let status = if !e.ok
            || out["ok"] == false
            || matches!(
                out["status"].as_str(),
                Some("failed" | "timed_out" | "closed")
            ) {
            "失败"
        } else if matches!(e.tool.as_str(), "send_input" | "input" | "exec_command") {
            "已发送"
        } else {
            "调用完成"
        };
        groups.entry((e.conn_id, task)).or_default().push(Step {
            time: e.timestamp.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
            client: e.client_label.clone(),
            tool: e.tool.clone(),
            reason: input["reason"].as_str().unwrap_or_default().into(),
            status: status.into(),
            duration_ms: e.duration_ms,
            result: json!({"parameters":input,"response":out}),
            repeat: None,
        });
    }
    for steps in groups.values_mut() {
        steps.sort_by(|a, b| a.time.cmp(&b.time));
    }
    groups
}

fn report(conn: u64, name: &str, steps: &[Step]) -> Value {
    json!({"connection":conn,"task":name,"completed":steps.iter().filter(|s|s.status!="运行中").count(),"total":steps.len(),"steps":steps})
}

impl SunApp {
    pub(super) fn timeline_ui(&mut self, ui: &mut Ui) {
        mcp_tab_content(ui, "timeline_scroll", |ui| {
            mcp_section_header(ui, "任务时间线");
            ui.add_space(12.0);
            mcp_caption(
                ui,
                "按客户端连接与任务分组 · 客户端说明仅供参考 · 报告含命令和输出，请检查后分享",
            );
            ui.add_space(14.0);
            let groups = group_entries(&self.telemetry.snapshot().2, &self.jobs);
            if groups.is_empty() {
                Frame::new()
                    .fill(Palette::BG_CARD)
                    .corner_radius(8.0)
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("尚无任务")
                                    .font(theme::font_semibold(13.0))
                                    .color(Palette::TEXT),
                            );
                            ui.add_space(4.0);
                            mcp_caption(
                                ui,
                                "调用工具时可提供 task_id 和 reason，执行过程会记录在这里。",
                            );
                            ui.add_space(8.0);
                        });
                    });
            }
            let mut rows: Vec<_> = groups.into_iter().collect();
            rows.sort_by(|a, b| b.1.last().unwrap().time.cmp(&a.1.last().unwrap().time));
            for ((conn, name), steps) in rows {
                let total = steps.len();
                let done = steps.iter().filter(|s| s.status != "运行中").count();
                if done < total {
                    ui.ctx().request_repaint_after(Duration::from_millis(400));
                }
                ui.push_id((conn, &name), |ui| {
                    Frame::new()
                        .fill(Palette::BG_CARD)
                        .corner_radius(8.0)
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.label(
                                    RichText::new(format!(
                                        "#{} · {} · {}",
                                        conn,
                                        steps[0].client,
                                        single_line_preview(&name, 60)
                                    ))
                                    .font(theme::font_semibold(13.0))
                                    .color(Palette::TEXT),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let running = done < total;
                                    ui.label(
                                        RichText::new(format!("{done}/{total} 步已结束"))
                                            .size(12.0)
                                            .color(if running {
                                                Palette::AMBER
                                            } else {
                                                Palette::TEXT_SUB
                                            }),
                                    );
                                    if small_button(ui, "导出 JSON", true).clicked() {
                                        if let Some(path) = rfd::FileDialog::new()
                                            .set_file_name("sun-shell-report.json")
                                            .save_file()
                                        {
                                            let body = serde_json::to_vec_pretty(&report(
                                                conn, &name, &steps,
                                            ))
                                            .unwrap();
                                            match std::fs::write(path, body) {
                                                Ok(_) => self.toast("已导出任务报告", false),
                                                Err(e) => self.toast(format!("导出失败 {e}"), true),
                                            }
                                        }
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            for (i, step) in steps.iter().enumerate() {
                                egui::CollapsingHeader::new(
                                    RichText::new(format!(
                                        "{}   {}   {}   {} ms",
                                        step.time, step.tool, step.status, step.duration_ms
                                    ))
                                    .size(12.0)
                                    .color(Palette::TEXT_SUB),
                                )
                                .id_salt(i)
                                .show(ui, |ui| {
                                    if !step.reason.is_empty() {
                                        mcp_caption(ui, &format!("客户端说明 · {}", step.reason));
                                    }
                                    if let Some(launch) = &step.repeat {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            if small_button(ui, "保存为模板…", true).clicked()
                                            {
                                                self.templates
                                                    .edit_from_launch(&self.store, launch);
                                                self.view = View::Workspace;
                                            }
                                            if small_button(ui, "重新执行…", true).clicked() {
                                                self.launch = Some(launch.clone());
                                            }
                                        });
                                    }
                                    Frame::new()
                                        .fill(Palette::BG_INPUT)
                                        .corner_radius(7.0)
                                        .inner_margin(Margin::symmetric(10, 8))
                                        .show(ui, |ui| {
                                            ui.set_min_width(ui.available_width());
                                            ui.label(
                                                RichText::new(sun_core::mcp::audit_preview(
                                                    &serde_json::to_string_pretty(&step.result)
                                                        .unwrap_or_default(),
                                                ))
                                                .font(FontId::monospace(11.5))
                                                .color(Palette::TEXT_SUB),
                                            );
                                        });
                                });
                            }
                        });
                    ui.add_space(8.0);
                });
            }
        });
    }

    pub(super) fn launch_modal(&mut self, ctx: &egui::Context) {
        let Some(launch) = self.launch.take() else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|t| t.id == launch.tab) else {
            self.toast("原窗口已关闭，未执行", true);
            return;
        };
        let mut run = false;
        let mut cancel = false;
        let modal = egui::Modal::new(Id::unique("confirm_job")).show(ctx, |ui| {
            ui.set_width(460.);
            ui.heading("确认执行独立命令");
            ui.strong(&launch.task);
            if !launch.reason.is_empty() {
                ui.label(&launch.reason);
            }
            ui.label(format!(
                "{} · {} · {} 秒超时",
                tab_title(tab),
                tab.profile.display_target(),
                launch.timeout
            ));
            egui::ScrollArea::vertical()
                .max_height(250.)
                .show(ui, |ui| {
                    ui.monospace(&launch.command);
                });
            ui.horizontal(|ui| {
                cancel = ui.button("取消").clicked();
                run = ui.button("确认执行").clicked();
            });
        });
        if run {
            let args = launch.args();
            let result = self
                .check_access("exec_command", &args)
                .and_then(|_| self.mcp_settings.check_tool_allowed("exec_command"))
                .and_then(|_| self.host_decision("exec_command", &args))
                .and_then(|_| self.start_job(&args, 0, "本地确认"));
            match result {
                Ok(_) => {
                    self.templates.open = false;
                    self.view = View::Mcp;
                    self.mcp_sub_tab = McpSubTab::Timeline;
                    self.toast("任务已启动", false);
                }
                Err(e) => self.toast(e, true),
            }
        } else if !cancel && !modal.should_close() {
            self.launch = Some(launch);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_groups_connections_and_does_not_claim_terminal_exit() {
        let logs = [1, 1, 2].map(|conn_id| control::McpAuditEntry {
            conn_id,
            client_label: "demo".into(),
            seq: 1,
            tool: "send_input".into(),
            input: json!({"task_id":"shared","reason":"example"}).to_string(),
            output: "{}".into(),
            ok: true,
            duration_ms: 11,
            timestamp: chrono::Local::now(),
        });
        let groups = group_entries(&logs, &VecDeque::new());
        assert_eq!(groups.len(), 2);
        let data = report(1, "shared", &groups[&(1, "shared".into())]);
        assert_eq!(data["completed"], 2);
        assert_eq!(data["steps"][0]["reason"], "example");
        assert_eq!(data["steps"][0]["status"], "已发送");
        assert_eq!(data["steps"][0]["duration_ms"], 11);
    }
}
