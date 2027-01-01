use super::*;
use std::collections::BTreeMap;
mod launch;
pub(super) use launch::LaunchPrompt;

#[derive(Clone)]
pub(super) struct Launch {
    pub command: String,
    pub timeout: u64,
    pub task: String,
    pub snippet_name: Option<String>,
    pub reason: String,
}
impl Launch {
    pub(super) fn name(&self) -> &str {
        self.snippet_name.as_deref().unwrap_or(&self.task)
    }

    fn args(&self, tab: Uuid) -> Value {
        json!({
            "tab_id": tab,
            "command": self.command,
            "timeout_secs": self.timeout,
            "task_id": self.task,
            "reason": self.reason,
        })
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
    kind: Kind,
}

#[derive(Clone, Copy, Debug, Hash)]
enum Kind {
    Job(Uuid),
    Audit(u64),
}

impl Step {
    fn active(&self) -> bool {
        matches!(self.status.as_str(), "运行中" | "取消中")
    }
}
type Groups = BTreeMap<(u64, String), Vec<Step>>;
fn group_entries(logs: &[control::McpAuditEntry], jobs: &VecDeque<jobs::CommandTask>) -> Groups {
    let mut groups = Groups::new();
    for j in jobs {
        let result = j.job.snapshot();
        let state = match result["status"].as_str() {
            Some("exited") if result["exit_code"] == 0 => "成功",
            Some("exited" | "failed") => "失败",
            Some("cancelling") => "取消中",
            Some("cancelled") => "已取消",
            Some("timed_out") => "超时",
            _ => "运行中",
        };
        groups
            .entry((j.owner, j.launch.task.clone()))
            .or_default()
            .push(Step {
                time: j.at.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
                client: j.client.clone(),
                tool: "exec_command".into(),
                reason: j.launch.reason.clone(),
                status: state.into(),
                duration_ms: result["duration_ms"].as_u64().unwrap_or_default(),
                result: json!({
                    "target": j.target,
                    "job_id": j.id,
                    "command": j.launch.command,
                    "output": result,
                }),
                kind: Kind::Job(j.id),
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
            kind: Kind::Audit(e.seq),
        });
    }
    for steps in groups.values_mut() {
        steps.sort_by(|a, b| a.time.cmp(&b.time));
    }
    groups
}

fn report(conn: u64, name: &str, steps: &[Step]) -> Value {
    json!({
        "connection": conn,
        "task": name,
        "completed": steps.iter().filter(|s| !s.active()).count(),
        "total": steps.len(),
        "steps": steps,
    })
}

// 仅限制展开时的排版开销，报告仍导出任务已保留的所有输出。
fn output_tail(text: &str) -> &str {
    const LIMIT: usize = 16 * 1024;
    let start = text.ceil_char_boundary(text.len().saturating_sub(LIMIT));
    &text[start..]
}

impl SunApp {
    pub(super) fn show_timeline(&mut self) {
        self.view = View::Mcp;
        self.mcp_sub_tab = McpSubTab::Timeline;
        self.timeline_to_top = true;
    }

    pub(super) fn timeline_ui(&mut self, ui: &mut Ui) {
        let colors = theme::palette(ui.ctx());
        mcp_tab_content(ui, "timeline_scroll", |ui| {
            if std::mem::take(&mut self.timeline_to_top) {
                ui.scroll_to_cursor_animation(
                    Some(Align::Min),
                    egui::style::ScrollAnimation::none(),
                );
            }
            mcp_section_header(ui, "任务时间线");
            ui.add_space(12.0);
            mcp_caption(
                ui,
                "运行中的任务置顶 · 客户端说明仅供参考 · 报告含命令和输出，请检查后分享",
            );
            ui.add_space(14.0);
            let groups = group_entries(&self.telemetry.snapshot().2, &self.jobs);
            if groups.is_empty() {
                Frame::new()
                    .fill(colors.bg_card)
                    .corner_radius(8.0)
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("尚无任务")
                                    .font(theme::font_semibold(13.0))
                                    .color(colors.text),
                            );
                            ui.add_space(4.0);
                            mcp_caption(
                                ui,
                                "从代码片段后台执行命令，或通过 MCP 调用工具后，在这里查看进度与结果。",
                            );
                            ui.add_space(8.0);
                        });
                    });
            }
            let mut rows: Vec<_> = groups.into_iter().collect();
            rows.sort_by(|a, b| {
                b.1.iter()
                    .any(Step::active)
                    .cmp(&a.1.iter().any(Step::active))
                    .then_with(|| b.1.last().unwrap().time.cmp(&a.1.last().unwrap().time))
            });
            for ((conn, name), steps) in rows {
                let total = steps.len();
                let done = steps.iter().filter(|s| !s.active()).count();
                if done < total {
                    ui.ctx().request_repaint_after(Duration::from_millis(400));
                }
                ui.push_id((conn, &name), |ui| {
                    Frame::new()
                        .fill(colors.bg_card)
                        .corner_radius(8.0)
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            let title = if conn == 0 {
                                format!("{} · {name}", steps[0].client)
                            } else {
                                format!("#{conn} · {} · {name}", steps[0].client)
                            };
                            mcp_card_header(ui, title, |ui| {
                                let running = done < total;
                                ui.label(
                                    RichText::new(format!("{done}/{total} 步已结束"))
                                        .size(12.0)
                                        .color(if running {
                                            colors.amber
                                        } else {
                                            colors.text_sub
                                        }),
                                );
                                if small_button(ui, "导出 JSON", true).clicked() {
                                    if let Some(path) = rfd::FileDialog::new()
                                        .set_file_name("sun-shell-report.json")
                                        .save_file()
                                    {
                                        let body =
                                            serde_json::to_vec_pretty(&report(conn, &name, &steps))
                                                .unwrap();
                                        match std::fs::write(path, body) {
                                            Ok(_) => self.toast("已导出任务报告", false),
                                            Err(e) => self.toast(format!("导出失败 {e}"), true),
                                        }
                                    }
                                }
                            });
                            ui.add_space(4.0);
                            // 只在展示时把活动任务放在前面，报告仍按时间顺序导出。
                            let active = steps.iter().filter(|s| s.active());
                            let history = steps.iter().filter(|s| !s.active());
                            for step in active.chain(history) {
                                ui.push_id(step.kind, |ui| match step.kind {
                                    Kind::Job(id) => self.timeline_job(ui, step, id),
                                    Kind::Audit(_) => audit_step(ui, step),
                                });
                            }
                        });
                    ui.add_space(8.0);
                });
            }
        });
    }

    fn timeline_job(&mut self, ui: &mut Ui, step: &Step, id: Uuid) {
        let Some(job) = self.jobs.iter().find(|j| j.id == id) else {
            return;
        };
        let colors = theme::palette(ui.ctx());
        let window = self.tabs.iter().position(|t| t.id == job.tab);
        let target = format!("{} · {}", job.target, &job.tab.to_string()[..8]);
        let mut focus = false;
        let mut save = false;
        let mut repeat = false;
        mcp_card_header(ui, target, |ui| {
            if step.active() {
                if small_button(ui, "取消任务…", step.status == "运行中").clicked() {
                    self.cancel_job = Some(id);
                }
            } else {
                let online = window.is_some_and(|i| self.tabs[i].status == TabStatus::Connected);
                repeat = small_button(ui, "重新执行…", online)
                    .on_hover_text(if online {
                        "在原窗口确认后执行"
                    } else {
                        "原窗口已关闭或断开"
                    })
                    .clicked();
                save = small_button(ui, "保存为片段…", true).clicked();
            }
            focus = small_button(ui, "定位窗口", window.is_some()).clicked();
        });
        let color = match step.status.as_str() {
            "成功" => colors.green,
            "失败" | "超时" => colors.red,
            "已取消" => colors.text_sub,
            _ => colors.amber,
        };
        ui.horizontal(|ui| {
            ui.label(theme::medium(&step.status, 12.5, color));
            mcp_caption(
                ui,
                &format!(
                    "{}  ·  {:.1} 秒  ·  超时 {} 秒",
                    step.time,
                    step.duration_ms as f64 / 1000.,
                    job.launch.timeout
                ),
            );
        });
        egui::CollapsingHeader::new(
            RichText::new(single_line_preview(&job.launch.command, 80))
                .font(FontId::monospace(12.))
                .color(colors.text_dim),
        )
        .id_salt("command_output")
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(260.)
                .stick_to_bottom(step.active())
                .id_salt("output")
                .show(ui, |ui| {
                    if !step.reason.is_empty() {
                        mcp_caption(ui, &format!("说明 · {}", step.reason));
                    }
                    mcp_code_row(ui, &job.launch.command);
                    let output = &step.result["output"];
                    if let Some(code) = output["exit_code"].as_u64() {
                        mcp_caption(ui, &format!("退出码 · {code}"));
                    }
                    if let Some(error) = output["error"].as_str() {
                        ui.colored_label(colors.red, error);
                    }
                    for key in ["stdout", "stderr"] {
                        if let Some(text) = output[key].as_str().filter(|s| !s.is_empty()) {
                            let preview = output_tail(text);
                            if preview.len() < text.len() {
                                mcp_caption(
                                    ui,
                                    &format!("{key} · 仅显示末尾，更多内容可导出 JSON 查看"),
                                );
                            } else {
                                mcp_caption(ui, key);
                            }
                            mcp_code_row(ui, preview);
                        }
                    }
                    if output["truncated"] == true {
                        mcp_caption(ui, "输出超过保留上限，已截断。");
                    }
                });
        });
        if focus {
            if let Some(i) = window {
                self.focus_session(i);
            }
        } else if repeat {
            self.launch = Some(LaunchPrompt::repeat(job));
        } else if save {
            match self.snippets.edit_from_launch(&self.store, &job.launch) {
                Ok(()) => self.view = View::Snippets,
                Err(e) => self.toast(e, true),
            }
        }
    }
}

fn audit_step(ui: &mut Ui, step: &Step) {
    let colors = theme::palette(ui.ctx());
    egui::CollapsingHeader::new(
        RichText::new(format!(
            "{}   {}   {}   {} ms",
            step.time, step.tool, step.status, step.duration_ms
        ))
        .size(12.)
        .color(colors.text_sub),
    )
    .id_salt("audit")
    .show(ui, |ui| {
        if !step.reason.is_empty() {
            mcp_caption(ui, &format!("客户端说明 · {}", step.reason));
        }
        mcp_code_row(
            ui,
            &sun_core::mcp::audit_preview(
                &serde_json::to_string_pretty(&step.result).unwrap_or_default(),
            ),
        );
    });
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_preview_follows_latest_complete_characters() {
        assert_eq!(output_tail("完整输出"), "完整输出");
        let text = format!("{}最后一行", "字".repeat(8000));
        let tail = output_tail(&text);
        assert!((16 * 1024 - 2..=16 * 1024).contains(&tail.len()));
        assert!(tail.ends_with("最后一行"));
    }

    #[test]
    fn old_workspace_link_opens_timeline_without_controls_for_audit_rows() {
        use crate::app::tests::{mcp_test_app, render, text_rect};
        let mut app = mcp_test_app(McpSubTab::Overview);
        app.view = View::Hosts;
        app.handle_control("set_ui", &json!({"view": "workspace"}), 1, "demo")
            .unwrap();
        assert!(app.view == View::Mcp && app.mcp_sub_tab == McpSubTab::Timeline);
        let conn = app
            .telemetry
            .register_conn_with_label("demo".into(), "demo", None);
        app.telemetry.record_audit(
            conn,
            "exec_command".into(),
            json!({"task_id":"old"}).to_string(),
            "{}".into(),
            true,
            20,
        );
        let timeline = render(&mut app, vec![]);
        assert!(text_rect(&timeline, "导出 JSON").is_some());
        for action in ["取消任务", "重新执行", "保存为片段", "定位窗口"] {
            assert!(text_rect(&timeline, action).is_none());
        }
    }

    #[test]
    fn cancellation_in_progress_is_not_completed_in_reports() {
        let steps = ["已取消", "取消中", "运行中"].map(|status| Step {
            time: String::new(),
            client: "本地确认".into(),
            tool: "exec_command".into(),
            reason: String::new(),
            status: status.into(),
            duration_ms: 0,
            result: Value::Null,
            kind: Kind::Job(Uuid::new_v4()),
        });
        let data = report(0, "检查", &steps);
        assert_eq!(data["completed"], 1);
        assert_eq!(data["total"], 3);
        assert!(data["steps"][0].get("kind").is_none());
    }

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
