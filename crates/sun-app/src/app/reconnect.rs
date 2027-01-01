//! SSH 自动重连只保留首次连接时的参数与标签布局。每次拨号创建独立的输入、事件通道。
use super::*;
use tokio::task::AbortHandle;

const DELAYS: [u64; 3] = [2, 5, 10];
// 刚连上又中断时仍计入同一轮，防止短时间反复建连。
const STABLE: Duration = Duration::from_secs(30);

pub(super) struct Reconnect {
    params: SessionParams,
    attempts: usize,
    since: Option<Instant>,
    phase: Phase,
}

enum Phase {
    Idle,
    Waiting(Instant),
    Dialing(AbortHandle),
}

impl Reconnect {
    pub(super) fn new(params: SessionParams) -> Self {
        Self {
            params,
            attempts: 0,
            since: None,
            phase: Phase::Idle,
        }
    }

    pub(super) fn connected(&mut self, now: Instant) -> bool {
        let recovered = matches!(self.phase, Phase::Dialing(_));
        self.phase = Phase::Idle;
        self.since = Some(now);
        recovered
    }

    // 首次连接未成功过不重试。只有意外掉线和本轮拨号的网络错误会进入此处。
    fn schedule(&mut self, now: Instant) -> bool {
        if let Some(since) = self.since.take() {
            if now.saturating_duration_since(since) >= STABLE {
                self.attempts = 0;
            }
        } else if !matches!(self.phase, Phase::Dialing(_)) {
            return false;
        }
        let Some(delay) = DELAYS.get(self.attempts) else {
            return false;
        };
        self.phase = Phase::Waiting(now + Duration::from_secs(*delay));
        true
    }

    pub(super) fn active(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    pub(super) fn label(&self, now: Instant, compact: bool) -> Option<String> {
        let total = DELAYS.len();
        match self.phase {
            Phase::Idle => None,
            Phase::Waiting(at) => {
                let left = at.saturating_duration_since(now).as_secs_f32().ceil() as u64;
                Some(if compact {
                    format!("{left} 秒后重连")
                } else {
                    format!("{left} 秒后重连 · {}/{total}", self.attempts + 1)
                })
            }
            Phase::Dialing(_) if compact => Some("正在重连".into()),
            Phase::Dialing(_) => Some(format!("正在重连 · {}/{total}", self.attempts)),
        }
    }
}

impl Tab {
    pub(super) fn network_error(&mut self, now: Instant, reason: String) {
        self.handle = None;
        self.forwards.stop_all();
        self.mcp_brave = false;
        self.mcp_controlled_by.clear();
        self.mcp_last_client = None;
        self.mcp_pulse_until = None;
        if let Some(retry) = self.reconnect.as_mut() {
            if retry.schedule(now) {
                self.status = TabStatus::Connecting;
                return;
            }
            if retry.attempts >= DELAYS.len() {
                self.status = TabStatus::Failed(format!(
                    "自动重连已停止（已尝试 {} 次） · {reason}",
                    retry.attempts
                ));
                self.reconnect = None;
                return;
            }
        }
        self.reconnect = None;
        self.status = TabStatus::Failed(reason);
    }

    pub(super) fn advance_reconnect(
        &mut self,
        now: Instant,
        rt: &tokio::runtime::Handle,
        ctx: &egui::Context,
    ) {
        let Some(retry) = &mut self.reconnect else {
            return;
        };
        let Phase::Waiting(at) = retry.phase else {
            return;
        };
        if now < at {
            ctx.request_repaint_after((at - now).min(Duration::from_secs(1)));
            return;
        }
        // 不转移旧通道中已排队的按键、粘贴或命令，只同步最新窗口尺寸。
        let mut params = retry.params.clone();
        params.rows = self.term.rows();
        params.cols = self.term.cols();
        let (tx, rx) = mpsc::unbounded_channel();
        let (events, receiver) = mpsc::unbounded_channel();
        self.cmd_tx = tx;
        self.events_rx = receiver;
        self.host_key_warning = None;
        let repaint = ctx.clone();
        let task = rt.spawn(ssh::run_session(
            params,
            rx,
            events,
            Arc::new(move || repaint.request_repaint()),
        ));
        retry.attempts += 1;
        retry.phase = Phase::Dialing(task.abort_handle());
        ctx.request_repaint();
    }

    pub(super) fn stop_session(&mut self) {
        let _ = self.cmd_tx.send(SessionCommand::Disconnect);
        if let Some(retry) = self.reconnect.take().filter(Reconnect::active) {
            if let Phase::Dialing(task) = retry.phase {
                task.abort();
            }
            // 即使连接事件已在途中，取消后也不能让它重新激活此标签。
            self.events_rx = mpsc::unbounded_channel().1;
            self.status = TabStatus::Closed("已取消自动重连".into());
        }
    }
}

impl SunApp {
    pub(super) fn disconnect_tab(&mut self, idx: usize) {
        let tab = &mut self.tabs[idx];
        tab.stop_session();
        let id = tab.id;
        self.cancel_host_key_prompts(id);
        self.ctx.request_repaint();
    }

    pub(super) fn clear_session_work(&mut self, id: Uuid) {
        self.grants.retain(|(_, tid, _), _| *tid != id);
        self.deny_pending(|p| p.target_tab_id == Some(id));
        for j in self.jobs.iter_mut().filter(|j| j.tab == id) {
            j.job.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{click_at, render, test_app, text_rect};
    use super::*;

    fn fixture(
        connected: bool,
    ) -> (
        SunApp,
        UnboundedSender<SessionEvent>,
        UnboundedReceiver<SessionCommand>,
    ) {
        let mut app = test_app();
        let (events, receiver) = mpsc::unbounded_channel();
        let (tx, commands) = mpsc::unbounded_channel();
        app.attach_tab(Profile::new("demo", "127.0.0.1", "user"), tx, receiver);
        let tab = &mut app.tabs[0];
        let mut retry = Reconnect::new(build_session_params(&tab.profile));
        if connected {
            retry.connected(Instant::now());
            tab.status = TabStatus::Connected;
        }
        tab.reconnect = Some(retry);
        (app, events, commands)
    }

    #[test]
    fn reconnect_only_after_established_ssh_network_loss() {
        let (mut app, events, _) = fixture(false);
        events
            .send(SessionEvent::NetworkError("连接失败".into()))
            .unwrap();
        app.pump_events();
        assert!(app.tabs[0].reconnect.is_none());
        assert!(matches!(app.tabs[0].status, TabStatus::Failed(_)));
        for event in [
            SessionEvent::Closed {
                reason: "正常退出".into(),
            },
            SessionEvent::Error("密钥不匹配".into()),
        ] {
            let (mut app, events, _) = fixture(true);
            events.send(event).unwrap();
            app.pump_events();
            assert!(app.tabs[0].reconnect.is_none());
        }
        let (mut app, events, mut commands) = fixture(true);
        app.disconnect_tab(0);
        events
            .send(SessionEvent::NetworkError("断开".into()))
            .unwrap();
        app.pump_events();
        assert!(matches!(
            commands.try_recv(),
            Ok(SessionCommand::Disconnect)
        ));
        assert!(app.tabs[0].reconnect.is_none());
    }

    #[test]
    fn reconnect_cancel_button_clears_countdown_and_old_permissions() {
        let (mut app, events, mut commands) = fixture(true);
        let id = app.tabs[0].id;
        app.tabs[0].access = Access::Paused;
        app.tabs[0].mcp_brave = true;
        app.grants.insert(
            (5, id, "send_input".into()),
            Instant::now() + Duration::from_secs(60),
        );
        events
            .send(SessionEvent::NetworkError("网络中断".into()))
            .unwrap();
        app.pump_events();
        assert!(app.grants.is_empty());
        assert!(!app.tabs[0].mcp_brave);
        assert!(app.tabs[0].access == Access::Paused);
        assert!(app
            .handle_control("input", &json!({"tab_id":id,"text":"old"}), 0, "test")
            .is_err());
        render(&mut app, vec![]);
        let shapes = render(&mut app, vec![egui::Event::Text("discard".into())]);
        let cancel = text_rect(&shapes, "取消重连").unwrap().center();
        assert!(commands.try_recv().is_err());
        render(&mut app, click_at(cancel));
        assert_eq!(app.tabs[0].id, id);
        assert!(app.tabs[0].reconnect.is_none());
        assert!(matches!(app.tabs[0].status, TabStatus::Closed(_)));
    }

    #[test]
    fn reconnect_is_bounded_even_if_connections_flap() {
        let (mut app, _, _) = fixture(true);
        let now = Instant::now();
        let tab = &mut app.tabs[0];
        for (index, seconds) in DELAYS.into_iter().enumerate() {
            tab.network_error(now, "network".into());
            let r = tab.reconnect.as_mut().unwrap();
            assert!(matches!(r.phase,Phase::Waiting(at) if at==now+Duration::from_secs(seconds)));
            r.attempts += 1;
            r.phase = Phase::Dialing(app.rt.spawn(async {}).abort_handle());
            if index == 1 {
                assert!(r.connected(now));
            }
        }
        tab.network_error(now, "network".into());
        assert!(tab.reconnect.is_none());
        assert!(matches!(&tab.status,TabStatus::Failed(s) if s.contains("3 次")));
    }

    #[test]
    fn reconnect_uses_new_channels_and_can_abort_during_handshake() {
        let (mut app, events, mut previous) = fixture(true);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let tab = &mut app.tabs[0];
        tab.reconnect.as_mut().unwrap().params.port = listener.local_addr().unwrap().port();
        tab.cmd_tx
            .send(SessionCommand::Input(b"old".to_vec()))
            .unwrap();
        let old = tab.cmd_tx.clone();
        let now = Instant::now();
        tab.network_error(now, "lost".into());
        tab.advance_reconnect(now, app.rt.handle(), &app.ctx);
        assert!(tab.cmd_tx.same_channel(&old));
        tab.advance_reconnect(now + Duration::from_secs(2), app.rt.handle(), &app.ctx);
        assert!(!tab.cmd_tx.same_channel(&old));
        assert!(matches!(previous.try_recv(),Ok(SessionCommand::Input(data)) if data==b"old"));
        assert!(events
            .send(SessionEvent::Data(b"obsolete".to_vec()))
            .is_err());
        let retry = tab.reconnect.as_ref().unwrap();
        assert_eq!(retry.attempts, 1);
        let Phase::Dialing(task) = &retry.phase else {
            panic!("not dialing")
        };
        let task = task.clone();
        let id = tab.id;
        app.handle_control("disconnect", &json!({"tab_id":id}), 0, "test")
            .unwrap();
        for _ in 0..100 {
            if task.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(task.is_finished());
        app.pump_events();
        assert!(app.tabs[0].reconnect.is_none());
        assert!(matches!(app.tabs[0].status, TabStatus::Closed(_)));
    }
}
