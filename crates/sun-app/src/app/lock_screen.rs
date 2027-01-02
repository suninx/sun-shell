//! 所有窗口共用一把应用锁。锁定时只绘制锁屏，不渲染业务控件或捕获屏幕。
use super::*;
use egui::{ViewportCommand, ViewportId};
use sun_core::screen_lock::{LockError, ScreenLock};
use zeroize::Zeroizing;

mod glass;

#[derive(Default)]
struct Form {
    current: Zeroizing<String>,
    new: Zeroizing<String>,
    confirm: Zeroizing<String>,
    error: Option<&'static str>,
    saved: bool,
    focus: bool,
    #[cfg(target_os = "macos")]
    settings_field: Option<Id>,
}

pub(super) struct LockScreen {
    lock: ScreenLock,
    setup: bool,
    form: Form,
    failures: u8,
    retry_at: Option<Instant>,
}

impl LockScreen {
    pub(super) fn new(store: &ProfileStore) -> Self {
        Self {
            lock: ScreenLock::open(store.path().with_extension("screen-lock.json")),
            setup: false,
            form: Form {
                focus: true,
                ..Default::default()
            },
            failures: 0,
            retry_at: None,
        }
    }

    pub(super) fn visible(&self) -> bool {
        self.setup || self.lock.locked()
    }

    pub(super) fn setting_up(&self) -> bool {
        self.setup
    }

    #[cfg(target_os = "macos")]
    pub(super) fn settings_field(&self) -> Option<Id> {
        self.form.settings_field
    }

    pub(super) fn clear_form(&mut self) {
        self.form = Form {
            focus: true,
            ..Default::default()
        };
    }

    fn cooldown(&self) -> u64 {
        self.retry_at
            .and_then(|t| t.checked_duration_since(Instant::now()))
            .map_or(0, |wait| wait.as_secs() + 1)
    }

    fn submit(&mut self) {
        if self.cooldown() > 0 {
            return;
        }
        let form = &self.form;
        let result = if self.lock.locked() {
            self.lock.unlock(&form.current)
        } else {
            if form.new != form.confirm {
                self.form.error = Some("两次输入的密码不一致");
                return;
            }
            self.lock.set_password(&form.current, &form.new, self.setup)
        };
        match result {
            Ok(()) => {
                self.setup = false;
                self.failures = 0;
                self.retry_at = None;
                self.clear_form();
                self.form.saved = !self.lock.locked();
            }
            Err(error) => {
                if error == LockError::WrongPassword {
                    self.form.current = Default::default();
                    self.form.focus = true;
                    self.failures += 1;
                    if self.failures == 5 {
                        self.retry_at = Some(Instant::now() + Duration::from_secs(30));
                        self.failures = 0;
                    }
                }
                self.form.error = Some(error.message());
            }
        }
    }

    fn notice(&self, colors: &theme::Palette) -> (&'static str, Color32) {
        if let Some(error) = self.form.error {
            (error, colors.red)
        } else if self.lock.temporary() {
            ("锁定状态未能保存，仅本次运行有效", colors.amber)
        } else if self.form.saved {
            ("锁屏密码已保存", colors.green)
        } else if !self.lock.locked() {
            ("密码仅用于本机，忘记后无法在应用内找回", colors.text_dim)
        } else {
            ("", colors.text_dim)
        }
    }

    fn fields(&mut self, ui: &mut Ui, preferences: bool) -> bool {
        let colors = theme::palette(ui.ctx());
        ui.visuals_mut().weak_text_color = Some(colors.text_dim);
        let changing = preferences && self.lock.configured();
        let unlock = self.lock.locked();
        let mut focus = std::mem::take(&mut self.form.focus);
        let mut submit = false;
        let mut changed = false;
        if changing || unlock {
            let hint = if changing {
                "当前锁屏密码"
            } else {
                "输入锁屏密码"
            };
            let response = password_field(ui, hint, &mut self.form.current, focus);
            changed |= response.changed();
            let next = entered(&response);
            submit = unlock && next;
            focus = changing && next;
        }
        if !unlock {
            let response = password_field(ui, "新密码，至少 6 位", &mut self.form.new, focus);
            changed |= response.changed();
            let next = entered(&response);
            let response = password_field(ui, "再次输入新密码", &mut self.form.confirm, next);
            changed |= response.changed();
            submit |= entered(&response);
        }
        if changed {
            self.form.error = None;
            self.form.saved = false;
        }
        submit
    }

    fn submit_button(&self, ui: &mut Ui, label: &str, width: f32) -> bool {
        let remaining = self.cooldown();
        if remaining > 0 {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
            action_button(
                ui,
                &format!("{remaining} 秒后重试"),
                width,
                40.,
                ActionKind::Disabled,
            );
            return false;
        }
        action_button(ui, label, width, 40., ActionKind::Primary).clicked()
    }

    pub(super) fn preferences(&mut self, ui: &mut Ui) {
        let colors = theme::palette(ui.ctx());
        management::caption(
            ui,
            "点击顶栏的锁或使用快捷键锁定所有窗口。锁定后重新启动仍需验证密码。",
        );
        ui.add_space(12.);
        management::card(ui, |ui| {
            let label = if self.lock.configured() {
                "修改密码"
            } else {
                "设置密码"
            };
            ui.label(theme::semibold(label, 13., colors.text));
            let enter = self.fields(ui, true);
            #[cfg(target_os = "macos")]
            {
                self.form.settings_field = ui
                    .memory(|m| m.focused())
                    .filter(|id| egui::text_edit::TextEditState::load(ui.ctx(), *id).is_some());
            }
            ui.add_space(2.);
            let save = ui
                .horizontal_wrapped(|ui| {
                    let save = self.submit_button(ui, label, 120.);
                    let (notice, color) = self.notice(&colors);
                    ui.label(theme::medium(notice, 12., color));
                    save
                })
                .inner;
            if enter || save {
                self.submit();
                ui.ctx().request_repaint();
            }
        });
    }
}

fn password_field(ui: &mut Ui, hint: &'static str, value: &mut String, focus: bool) -> Response {
    let colors = theme::palette(ui.ctx());
    let id = ui.make_persistent_id(hint);
    let mut output = egui::TextEdit::singleline(value)
        .id(id)
        .frame(
            Frame::new()
                .fill(if colors.dark {
                    Color32::from_black_alpha(68)
                } else {
                    colors.bg_input
                })
                .corner_radius(9.)
                .inner_margin(Margin::symmetric(13, 10)),
        )
        .align(Align2::LEFT_CENTER)
        .password(true)
        .hint_text(theme::medium(hint, 13., colors.text_dim))
        .font(FontId::proportional(14.))
        .desired_width(f32::INFINITY)
        .show(ui);
    // 防止重新打开同一个控件后通过撤销恢复旧密码。
    output.state.clear_undoer();
    let response = output.response.response;
    if focus {
        response.request_focus();
    }
    let stroke = if response.has_focus() {
        colors.accent_hover
    } else {
        colors.overlay(38)
    };
    ui.painter().rect_stroke(
        response.rect,
        9.,
        Stroke::new(1., stroke),
        StrokeKind::Inside,
    );
    response
}

fn entered(response: &Response) -> bool {
    // egui 的 lost_focus 会持续两帧。连续回车时，只让本帧开始时聚焦的输入框处理提交。
    response.ctx.input(|i| i.key_pressed(egui::Key::Enter))
        && response
            .ctx
            .memory(|m| m.had_focus_last_frame(response.id) && !m.has_focus(response.id))
}

fn focus_main(ctx: &egui::Context) {
    ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
    ctx.request_repaint_of(ViewportId::ROOT);
}

impl SunApp {
    pub(super) fn lock_app(&mut self) {
        focus_main(&self.ctx);
        if self.screen_lock.visible() {
            self.screen_lock.form.focus = true;
            return;
        }
        self.screenshots.cancel();
        self.settings = None;
        self.toast = None;
        self.grants.clear();
        self.listing_grants.clear();
        self.deny_pending(|_| true);
        self.pairs.clear_pending();
        self.launch = None;
        self.cancel_job = None;
        self.snippets.clear_prompts();
        egui::Popup::close_all(&self.ctx);
        self.ctx.memory_mut(|m| m.stop_text_input());
        self.screen_lock.clear_form();
        self.screen_lock.setup = !self.screen_lock.lock.configured();
        if !self.screen_lock.setup {
            self.screen_lock.lock.lock();
        }
    }

    pub(super) fn lock_page(&mut self, ui: &mut Ui) {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let rect = ui.max_rect();
            let bar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), TOP_BAR_H));
            if ui
                .interact(bar, Id::unique("lock_drag"), Sense::drag())
                .drag_started()
            {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let colors = theme::palette(ui.ctx());
            glass::background(ui, self.view, &colors);
            self.screen_lock.panel(ui);
        });
        if !self.screen_lock.visible() {
            ui.memory_mut(|m| m.stop_text_input());
            self.screen_lock.clear_form();
            self.toast = None;
            for (i, tab) in self.tabs.iter_mut().enumerate() {
                if tab.detached || (self.view == View::Terminal && self.active == Some(i)) {
                    tab.view.focus_next = true;
                }
            }
            ui.ctx().request_repaint();
        }
    }
}

impl LockScreen {
    fn panel(&mut self, ui: &mut Ui) {
        let setup = self.setup;
        let broken = self.lock.unavailable();
        let size = Vec2::new(
            384.,
            if setup {
                372.
            } else if broken {
                230.
            } else {
                314.
            },
        );
        let rect = Rect::from_center_size(ui.max_rect().center(), size);
        let (title, subtitle) = if broken {
            ("Sun Shell 已锁定", "锁屏配置不可用，请检查配置文件后重启")
        } else if setup {
            ("设置锁屏密码", "设置后将立即锁定 Sun Shell 的所有窗口")
        } else {
            ("Sun Shell 已锁定", "后台任务继续运行，新的 AI 请求已暂停")
        };
        let colors = theme::palette(ui.ctx());
        glass::panel(ui, rect, title, subtitle, &colors);
        if broken {
            return;
        }
        let inner = rect.shrink(32.);
        let fields = Rect::from_min_max(rect.min + Vec2::new(32., 166.), inner.max);
        let enter = ui
            .scope_builder(egui::UiBuilder::new().max_rect(fields), |ui| {
                ui.spacing_mut().item_spacing.y = 12.;
                self.fields(ui, false)
            })
            .inner;
        let (notice, color) = self.notice(&colors);
        ui.painter().text(
            Pos2::new(rect.center().x, inner.bottom() - 59.),
            Align2::CENTER_CENTER,
            notice,
            theme::font_medium(12.),
            color,
        );
        let buttons = Rect::from_min_size(
            inner.left_bottom() - Vec2::new(0., 40.),
            Vec2::new(inner.width(), 40.),
        );
        let mut cancel = false;
        let save = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(buttons)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    if setup {
                        ui.spacing_mut().item_spacing.x = 12.;
                        cancel = action_button(ui, "取消", 96., 40., ActionKind::Outline).clicked();
                    }
                    self.submit_button(
                        ui,
                        if setup { "设置并锁定" } else { "解锁" },
                        ui.available_width(),
                    )
                },
            )
            .inner;
        if setup && (cancel || ui.input(|i| i.key_pressed(egui::Key::Escape))) {
            self.setup = false;
        } else if save || enter {
            self.submit();
            ui.ctx().request_repaint();
        }
    }
}

pub(super) fn locked_window(ui: &mut Ui, setup: bool, colors: &theme::Palette) {
    // 独立终端也可以在主窗口开始绘制之后发起锁屏。
    colors.apply(ui);
    egui::CentralPanel::no_frame().show(ui, |ui| {
        glass::background(ui, View::Terminal, colors);
        let card = Rect::from_center_size(ui.max_rect().center(), Vec2::new(308., 218.));
        let title = if setup {
            "正在设置锁屏密码"
        } else {
            "Sun Shell 已锁定"
        };
        glass::panel(ui, card, title, "请在主窗口中继续", colors);
        let button =
            Rect::from_center_size(card.center() + Vec2::new(0., 68.), Vec2::new(138., 36.));
        ui.scope_builder(egui::UiBuilder::new().max_rect(button), |ui| {
            if action_button(ui, "显示主窗口", 138., 36., ActionKind::Primary).clicked() {
                focus_main(ui.ctx());
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::super::tests::{render, test_app, text_rect};
    use super::*;
    use egui::{Event, Key, Modifiers};

    fn press(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn lock_screen_follows_the_selected_theme_and_restores_it() {
        let mut app = test_app();
        app.app_theme = AppTheme::ModernLight;
        render(&mut app, vec![]);
        assert!(!app.ctx.global_style().visuals.dark_mode);
        app.lock_app();
        render(&mut app, vec![]);
        assert!(!app.ctx.global_style().visuals.dark_mode);
        assert_eq!(theme::palette(&app.ctx), *app.app_theme.palette());
        render(&mut app, vec![press(Key::Escape)]);
        render(&mut app, vec![]);
        assert_eq!(app.app_theme, AppTheme::ModernLight);
        assert!(!app.ctx.global_style().visuals.dark_mode);
        assert_eq!(
            theme::palette(&app.ctx).bg_window,
            app.app_theme.palette().bg_window
        );
    }

    #[test]
    fn lock_screen_uses_the_software_theme_on_the_terminal_page() {
        let mut app = test_app();
        app.attach_tab(
            Profile::new("demo", "localhost", "u"),
            mpsc::unbounded_channel().0,
            mpsc::unbounded_channel().1,
        );
        app.app_theme = AppTheme::ModernLight;
        app.terminal_theme = 1;
        app.view = View::Terminal;
        render(&mut app, vec![]);
        let expected = *app.app_theme.palette();
        app.lock_app();
        render(&mut app, vec![]);
        assert_eq!(theme::palette(&app.ctx), expected);
        assert!(!app.ctx.global_style().visuals.dark_mode);
    }

    #[test]
    fn first_lock_requires_confirmation_cancel_drops_password() {
        let mut app = test_app();
        app.lock_app();
        let screen = &mut app.screen_lock;
        screen.form.new.push_str("only half");
        screen.submit();
        assert_eq!(screen.form.error, Some("两次输入的密码不一致"));
        assert!(screen.setup && !screen.lock.configured());
        render(&mut app, vec![press(Key::Escape)]);
        assert!(!app.screen_lock.visible());
        assert!(app.screen_lock.form.new.is_empty());
        assert!(!app.store.path().with_extension("screen-lock.json").exists());
    }

    #[test]
    fn unlock_requires_password_and_never_sends_it_to_the_terminal() {
        let mut app = test_app();
        let (tx, mut commands) = mpsc::unbounded_channel();
        let (events, rx) = mpsc::unbounded_channel();
        let id = app.attach_tab(
            Profile::new("secret-name", "secret-ip", "secret-login"),
            tx,
            rx,
        );
        events.send(SessionEvent::LocalReady).unwrap();
        render(&mut app, vec![]);
        let password = "my-test-only";
        app.lock_app();
        render(&mut app, vec![]);
        render(
            &mut app,
            vec![Event::Text(password.into()), press(Key::Enter)],
        );
        render(
            &mut app,
            vec![Event::Text(password.into()), press(Key::Enter)],
        );
        assert!(app.screen_lock.lock.locked() && !app.screen_lock.setup);
        assert!(app.screen_lock.form.new.is_empty() && app.screen_lock.form.confirm.is_empty());
        app.lock_app();
        app.pause_all();
        app.open_settings(None);
        app.request_shot(None);
        events
            .send(SessionEvent::Data(b"secret-output".to_vec()))
            .unwrap();
        let shapes = render(&mut app, vec![press(Key::Escape)]);
        assert!(app.settings.is_none() && app.screen_lock.lock.locked());
        assert!(app
            .check_access("send_input", &json!({"tab_id":id}))
            .is_err());
        assert!(text_rect(&shapes, "Sun Shell 已锁定").is_some());
        for label in ["secret-", "恢复全局 MCP", "截图预览", "取消", "SFTP"] {
            assert!(text_rect(&shapes, label).is_none(), "{label}");
        }
        assert!(app.tabs[0]
            .term
            .screen()
            .contents()
            .contains("secret-output"));
        app.lock_app();
        render(&mut app, vec![]);
        render(
            &mut app,
            vec![Event::Text("incorrect".into()), press(Key::Enter)],
        );
        assert!(app.screen_lock.lock.locked() && app.screen_lock.form.current.is_empty());
        render(&mut app, vec![]);
        let shapes = render(&mut app, vec![Event::Text(password.into())]);
        assert!(text_rect(&shapes, password).is_none());
        render(&mut app, vec![press(Key::Enter)]);
        render(&mut app, vec![]);
        assert!(!app.screen_lock.visible() && app.screen_lock.form.current.is_empty());
        assert!(app.mcp_paused, "解锁不能撤销手动暂停");
        assert_eq!(app.tabs[0].id, id);
        assert!(app.tabs[0].view.focused);
        while let Ok(command) = commands.try_recv() {
            assert!(!matches!(command, SessionCommand::Input(_)));
        }
        std::fs::remove_file(app.store.path().with_extension("screen-lock.json")).unwrap();
    }

    #[test]
    fn repeated_failures_throttle_across_ui_changes() {
        let mut app = test_app();
        app.screen_lock
            .lock
            .set_password("", "demo-test", false)
            .unwrap();
        app.lock_app();
        for _ in 0..5 {
            app.screen_lock.form.current.push_str("incorrect");
            app.screen_lock.submit();
        }
        app.lock_app();
        let screen = &mut app.screen_lock;
        assert!(screen.cooldown() > 0);
        screen.form.current.push_str("demo-test");
        screen.submit();
        assert!(screen.lock.locked());
        screen.retry_at = Some(Instant::now() - Duration::from_secs(1));
        screen.submit();
        assert!(!screen.visible());
        std::fs::remove_file(app.store.path().with_extension("screen-lock.json")).unwrap();
    }
}
