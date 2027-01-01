use super::*;
use sun_core::job::Job;

pub(super) struct CommandTask {
    pub id: Uuid,
    pub tab: Uuid,
    pub owner: u64,
    pub job: Job,
    pub client: String,
    pub target: String,
    pub at: chrono::DateTime<chrono::Local>,
    pub launch: super::timeline::Launch,
}
pub(super) struct Wait {
    pub args: Value,
    pub conn_id: u64,
    pub deadline: Instant,
    pub reply: std::sync::mpsc::Sender<Result<Value, String>>,
}

impl SunApp {
    pub(super) fn start_job(
        &mut self,
        args: &Value,
        owner: u64,
        label: &str,
        snippet_name: Option<String>,
    ) -> Result<Value, String> {
        let idx = self.tab_index(args)?;
        let tab = &mut self.tabs[idx];
        let handle = tab
            .handle
            .clone()
            .filter(|_| tab.status == TabStatus::Connected)
            .ok_or("请先连接终端")?;
        let command = args["command"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 65536)
            .ok_or("请提供 1 至 65536 字节命令")?;
        let secs = match args.get("timeout_secs") {
            Some(v) => v
                .as_u64()
                .filter(|s| (1..=3600).contains(s))
                .ok_or("超时范围为 1 至 3600 秒")?,
            None => 60,
        };
        if self.jobs.len() >= 100 {
            let i = self
                .jobs
                .iter()
                .position(|j| !j.job.running())
                .ok_or("运行任务数量已达上限")?;
            self.jobs.remove(i);
        }
        let ctx = self.ctx.clone();
        let id = Uuid::new_v4();
        let job = Job::start(
            self.rt.handle(),
            handle,
            command.to_owned(),
            Duration::from_secs(secs),
            move || ctx.request_repaint(),
        );
        if owner != 0 {
            tab.mark_mcp(owner, label);
            tab.mcp_commands.push_front(AiCommandRecord {
                time: chrono::Local::now(),
                client_label: label.to_owned(),
                command: command.to_owned(),
                enter: true,
            });
            tab.mcp_commands.truncate(100);
        }
        self.jobs.push_back(CommandTask {
            id,
            tab: tab.id,
            owner,
            client: label.into(),
            target: tab.profile.display_target(),
            at: chrono::Local::now(),
            launch: super::timeline::Launch {
                command: command.into(),
                timeout: secs,
                snippet_name,
                task: args["task_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&id.to_string())
                    .chars()
                    .take(128)
                    .collect(),
                reason: args["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(512)
                    .collect(),
            },
            job,
        });
        Ok(json!({"job_id":id,"tab_id":tab.id,"status":"running","timeout_secs":secs}))
    }

    pub(super) fn job_result(
        &mut self,
        cmd: &str,
        args: &Value,
        owner: u64,
    ) -> Result<Value, String> {
        let task = self
            .jobs
            .iter_mut()
            .find(|j| j.owner == owner && args["job_id"] == j.id.to_string())
            .ok_or("当前连接找不到任务")?;
        if !self.tabs.iter().any(|t| t.id == task.tab) {
            return Err("任务所属窗口已关闭".into());
        }
        if cmd == "cancel_command" {
            task.job.cancel();
        }
        let mut result = task.job.snapshot();
        result["job_id"] = json!(task.id);
        result["tab_id"] = json!(task.tab);
        Ok(result)
    }

    pub(super) fn pump_waits(&mut self) {
        for w in std::mem::take(&mut self.waits) {
            if let Err(e) = self.check_client(w.conn_id, "wait_output") {
                let _ = w.reply.send(Err(e));
                continue;
            }
            let res = self
                .mcp_settings
                .check_tool_allowed("wait_output")
                .and_then(|_| self.handle_control("wait_output", &w.args, w.conn_id, ""));
            let mut result = match res {
                Err(e) => {
                    let _ = w.reply.send(Err(e));
                    continue;
                }
                Ok(v) => v,
            };
            let matched = w.args["text"].as_str().is_some_and(|needle| {
                ["stdout", "stderr"]
                    .iter()
                    .any(|k| result[*k].as_str().is_some_and(|v| v.contains(needle)))
            });
            let running = matches!(result["status"].as_str(), Some("running" | "cancelling"));
            if running && !matched && Instant::now() < w.deadline {
                self.waits.push(w);
                self.ctx.request_repaint_after(Duration::from_millis(120));
            } else {
                result["matched"] = json!(matched);
                result["wait_timed_out"] = json!(running && !matched);
                let _ = w.reply.send(Ok(result));
            }
        }
    }
}
