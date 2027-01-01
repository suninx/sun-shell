//! 终端的视图操作留在顶栏，会话状态和 AI 操作跟随各自的窗格。
use super::*;

const BAR_HEIGHT: f32 = 34.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PaneAction {
    None,
    Close,
    Dock,
    Access(Access),
    Interrupt,
    CancelReconnect,
    Brave,
    History,
    PauseAll,
}

pub(super) fn separator(ui: &mut Ui) {
    let colors = theme::palette(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(13., 15.), Sense::hover());
    ui.painter().vline(
        rect.center().x,
        rect.y_range(),
        Stroke::new(1., colors.border_strong),
    );
}

/// 分屏、切换标签和找回独立窗口共用同一份会话选择菜单。
pub(super) fn tab_menu<'a>(
    response: &Response,
    title: &str,
    tabs: impl Iterator<Item = (usize, &'a Tab)>,
    selected: Option<usize>,
) -> Option<usize> {
    let colors = theme::palette(&response.ctx);
    let mut chosen = None;
    egui::Popup::menu(response)
        .id(response.id.with(title))
        .align(egui::RectAlign::BOTTOM_END)
        .gap(8.)
        .show(|ui| {
            ui.set_width(222.);
            ui.label(theme::semibold(title, 12., colors.text_dim));
            let mut tabs = tabs.peekable();
            if tabs.peek().is_none() {
                ui.label(theme::medium(
                    "请先打开第二个终端标签",
                    12.,
                    colors.text_sub,
                ));
                return;
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(300.)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for (i, tab) in tabs {
                        let label = format!("{}  ·  {}", i + 1, tab_title(tab));
                        let target = tab.profile.display_target();
                        let item = egui::Button::selectable(selected == Some(i), label)
                            .right_text(theme::medium(elide(&target, 18), 11., colors.text_sub))
                            .truncate();
                        if ui
                            .add(item)
                            .on_hover_text(format!("{}\n{target}", tab_title(tab)))
                            .clicked()
                        {
                            chosen = Some(i);
                            ui.close();
                        }
                    }
                });
        });
    chosen
}

/// 窄窗格只保留图标，点击区域和悬停提示不变。
pub(super) fn tool(
    ui: &mut Ui,
    icon: fn(&Painter, Rect, Color32),
    label: &str,
    tip: &str,
    accent: Option<Color32>,
) -> Response {
    let colors = theme::palette(ui.ctx());
    let w = if label.is_empty() {
        26.
    } else {
        34. + text_width_est(label, 12.)
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 26.), Sense::click());
    let t = theme::anim(ui, ("terminal_tool", tip), resp.hovered());
    let color = accent.unwrap_or(colors.text_dim);
    let painter = ui.painter_at(rect);
    if accent.is_some() || t > 0. {
        painter.rect_filled(
            rect,
            5.,
            color.gamma_multiply(if accent.is_some() {
                0.14 + 0.10 * t
            } else {
                0.12 * t
            }),
        );
    }
    let fg = theme::lerp_color(color, colors.text, t);
    let center = rect.left_center() + Vec2::new(if label.is_empty() { 13. } else { 14. }, 0.);
    icon(
        &painter,
        Rect::from_center_size(center, Vec2::splat(15.)),
        fg,
    );
    if !label.is_empty() {
        painter.text(
            center + Vec2::new(12., 0.),
            Align2::LEFT_CENTER,
            label,
            theme::font_medium(12.),
            fg,
        );
    }
    resp.on_hover_text(tip)
}

impl SunApp {
    pub(super) fn terminal_bar(&mut self, ui: &mut Ui, idx: usize, focused: bool) -> PaneAction {
        let colors = theme::palette(ui.ctx());
        let tab = &self.tabs[idx];
        let split = self.split.is_some_and(|s| s.contains(tab.id));
        let mut action = PaneAction::None;
        let mut focus = false;
        let width = ui.available_width();
        let bg = if split && focused {
            theme::lerp_color(colors.bg_panel, colors.accent, 0.10)
        } else {
            colors.bg_panel
        };
        egui::Panel::bottom(("terminal_status", tab.id))
            .exact_size(BAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(bg)
                    .inner_margin(Margin::symmetric(if width < 300. { 4 } else { 10 }, 0)),
            )
            .show(ui, |ui| {
                let r = ui.max_rect();
                ui.painter().hline(
                    ui.clip_rect().x_range(),
                    r.top(),
                    Stroke::new(1., colors.border),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    if let Some(label) = tab
                        .reconnect
                        .as_ref()
                        .and_then(|r| r.label(Instant::now(), width < 230.))
                    {
                        if tool(
                            ui,
                            icons::stop,
                            if width >= 360. { "取消重连" } else { "" },
                            "取消自动重连",
                            Some(colors.amber),
                        )
                        .clicked()
                        {
                            action = PaneAction::CancelReconnect;
                        }
                        ui.add_space(5.);
                        ui.label(theme::medium(label, 12., colors.amber));
                        ui.add_space(6.);
                    } else if !tab.local {
                        action = self.ai_controls(ui, tab);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if (split || tab.detached)
                            && pane_icon_button(ui, icons::close, "关闭此会话").clicked()
                        {
                            action = PaneAction::Close;
                        }
                        if tab.detached {
                            let label = if width >= 680. { "移回主窗口" } else { "" };
                            if tool(ui, icons::arrow_left, label, "移回主窗口", None).clicked()
                            {
                                action = PaneAction::Dock;
                            }
                            if !self.mcp_paused
                                && pane_icon_button(ui, icons::shield, "全局暂停 AI").clicked()
                            {
                                action = PaneAction::PauseAll;
                            }
                        }
                        focus = session_label(ui, tab, split, focused);
                    });
                });
            });
        if focus {
            self.tabs[idx].view.focus_next = true;
        }
        let tab = &self.tabs[idx];
        if tab.mcp_history_open && !tab.mcp_commands.is_empty() {
            command_history(ui, tab);
        }
        action
    }

    // 开启 Brave 可能放行待确认的关闭请求。所有窗格绘制完后再执行，避免会话索引变化。
    pub(super) fn apply_pane_action(&mut self, idx: usize, action: PaneAction) {
        match action {
            PaneAction::None => return,
            PaneAction::Close => self.close_tab(idx),
            PaneAction::Dock => self.reattach(idx),
            PaneAction::Access(next) => self.set_access(idx, next),
            PaneAction::Interrupt => self.interrupt_tab(idx),
            PaneAction::CancelReconnect => self.disconnect_tab(idx),
            PaneAction::PauseAll => self.pause_all(),
            PaneAction::History => {
                self.tabs[idx].mcp_history_open = !self.tabs[idx].mcp_history_open
            }
            PaneAction::Brave => {
                let tab = &mut self.tabs[idx];
                if self.mcp_paused || tab.access != Access::Open || tab.local {
                    return;
                }
                tab.mcp_brave = !tab.mcp_brave;
                if tab.mcp_brave {
                    let tid = tab.id;
                    self.approve_tab_pending_mcp_auth(self.ctx.clone(), tid);
                    self.toast("已开启当前窗口 Brave 模式", false);
                } else {
                    self.toast("已关闭当前窗口 Brave 模式", false);
                }
            }
        }
        self.ctx.request_repaint();
    }

    fn ai_controls(&self, ui: &mut Ui, tab: &Tab) -> PaneAction {
        let colors = theme::palette(ui.ctx());
        let mut action = PaneAction::None;
        let width = ui.available_width();
        let live = self.control.is_some()
            || tab.is_mcp_controlled()
            || tab.mcp_brave
            || tab.access != Access::Open
            || !tab.mcp_commands.is_empty()
            || self.mcp_paused;
        let wide = width >= 560.;
        if live {
            if tab.status == TabStatus::Connected {
                let label = if wide { "中断 Ctrl+C" } else { "" };
                if tool(
                    ui,
                    icons::stop,
                    label,
                    "暂停本窗口 AI 并发送一次 Ctrl+C，不能保证进程退出",
                    None,
                )
                .clicked()
                {
                    action = PaneAction::Interrupt;
                }
            }
            if !self.mcp_paused && tab.access != Access::Revoked {
                let paused = tab.access == Access::Paused;
                let icon = if paused { icons::resume } else { icons::pause };
                let (label, tip) = if paused {
                    ("恢复", "恢复 AI")
                } else {
                    ("暂停", "暂停 AI，已发送的操作可能仍在执行")
                };
                if tool(ui, icon, if wide { label } else { "" }, tip, None).clicked() {
                    action = PaneAction::Access(if paused { Access::Open } else { Access::Paused });
                }
            }
            if width >= 360. {
                separator(ui);
            }
        }
        let brave = tab.mcp_brave || self.mcp_settings.brave_mode;
        let (label, color) = if self.mcp_paused {
            ("AI 全局已暂停", colors.amber)
        } else if tab.access == Access::Revoked {
            ("AI 权限已收回", colors.text_sub)
        } else if tab.access == Access::Paused {
            ("AI 已暂停", colors.amber)
        } else if tab.is_mcp_controlled() {
            if brave {
                ("AI 控制中 · Brave", colors.amber)
            } else {
                ("AI 控制中", colors.cyan)
            }
        } else if brave {
            ("Brave 已开", colors.amber)
        } else if live {
            ("AI 待命", colors.purple)
        } else {
            ("AI 未启用", colors.text_sub)
        };
        let response = ai_pill(ui, label, color, width < 290.);
        egui::Popup::menu(&response)
            .id(Id::unique(("terminal_ai", tab.id)))
            .align(egui::RectAlign::TOP_END)
            .gap(8.)
            .show(|ui| {
                ui.set_width(208.);
                ui.label(theme::semibold(label, 12.5, color));
                ui.add(
                    egui::Label::new(theme::medium(
                        tab.profile.display_target(),
                        11.5,
                        colors.text_sub,
                    ))
                    .truncate(),
                );
                if let Some(client) = tab.mcp_last_client.as_deref() {
                    ui.add(
                        egui::Label::new(theme::medium(
                            format!("最近客户端 · {client}"),
                            11.5,
                            colors.text_dim,
                        ))
                        .truncate(),
                    );
                }
                ui.separator();
                let selected = self.ai_menu(ui, tab, live);
                if selected != PaneAction::None {
                    action = selected;
                    ui.close();
                }
            });
        if !tab.mcp_commands.is_empty() && width >= 360. {
            let label = if wide {
                history_label(tab)
            } else {
                String::new()
            };
            if tool(
                ui,
                icons::logs,
                &label,
                "AI 命令流",
                tab.mcp_history_open.then_some(colors.cyan),
            )
            .clicked()
            {
                action = PaneAction::History;
            }
        }
        action
    }

    fn ai_menu(&self, ui: &mut Ui, tab: &Tab, live: bool) -> PaneAction {
        let colors = theme::palette(ui.ctx());
        if !tab.mcp_commands.is_empty() && ui.button(history_label(tab)).clicked() {
            return PaneAction::History;
        }
        if self.mcp_paused {
            ui.label(theme::medium("请先恢复全局 MCP", 12., colors.text_dim));
            return PaneAction::None;
        }
        if tab.access == Access::Open {
            let (state, color) = if tab.mcp_brave {
                ("已开启", colors.amber)
            } else {
                ("已关闭", colors.text_sub)
            };
            if ui
                .add(egui::Button::new("窗口 Brave").right_text(theme::medium(state, 12., color)))
                .on_hover_text("开启后，本窗口允许的 MCP 操作将免弹窗确认")
                .clicked()
            {
                return PaneAction::Brave;
            }
            if self.mcp_settings.brave_mode {
                ui.label(theme::medium("全局 Brave 已开启", 11.5, colors.amber));
            }
        }
        if !live {
            ui.label(theme::medium(
                "在 MCP 设置中启用服务",
                11.5,
                colors.text_sub,
            ));
            return PaneAction::None;
        }
        if tab.access == Access::Revoked {
            if ui.button("重新授权 AI").clicked() {
                return PaneAction::Access(Access::Open);
            }
        } else if ui
            .button("收回权限")
            .on_hover_text("停止本窗口的 AI 访问并关闭窗口 Brave")
            .clicked()
        {
            return PaneAction::Access(Access::Revoked);
        }
        ui.separator();
        let shortcut = egui::KeyboardShortcut::new(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::Escape,
        );
        if ui
            .add(
                egui::Button::new("全局暂停 AI").shortcut_text(ui.ctx().format_shortcut(&shortcut)),
            )
            .clicked()
        {
            return PaneAction::PauseAll;
        }
        PaneAction::None
    }
}

fn ai_pill(ui: &mut Ui, label: &str, color: Color32, compact: bool) -> Response {
    let w = if compact {
        32.
    } else {
        text_width_est(label, 12.) + 50.
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.), Sense::click());
    let hover = theme::anim(ui, "ai_status", resp.hovered());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6., color.gamma_multiply(0.105 + 0.09 * hover));
    let center = rect.left_center() + Vec2::new(16., 0.);
    icons::bot(
        &painter,
        Rect::from_center_size(center, Vec2::splat(15.)),
        color,
    );
    if !compact {
        painter.text(
            center + Vec2::new(13., 0.),
            Align2::LEFT_CENTER,
            label,
            theme::font_semibold(12.),
            color,
        );
        let c = rect.right_center() - Vec2::new(12., 0.);
        painter.add(egui::Shape::line(
            vec![
                c + Vec2::new(-3., 1.5),
                c - Vec2::new(0., 1.5),
                c + Vec2::new(3., 1.5),
            ],
            Stroke::new(1.35, color),
        ));
    }
    resp.on_hover_text(format!("{label} · AI 权限与 Brave 设置"))
}

fn history_label(tab: &Tab) -> String {
    let text = if tab.mcp_history_open {
        "收起记录"
    } else {
        "AI 命令流"
    };
    format!("{text} ({})", tab.mcp_commands.len())
}

fn session_label(ui: &mut Ui, tab: &Tab, split: bool, focused: bool) -> bool {
    let colors = theme::palette(ui.ctx());
    let (color, status) = match tab.status {
        TabStatus::Connecting
            if tab
                .reconnect
                .as_ref()
                .is_some_and(reconnect::Reconnect::active) =>
        {
            (colors.amber, "网络中断")
        }
        TabStatus::Connecting => (colors.amber, "连接中…"),
        TabStatus::Connected => (colors.green, "已连接"),
        TabStatus::Closed(_) => (colors.text_faint, "已结束"),
        TabStatus::Failed(_) => (colors.red, "连接失败"),
    };
    let width = ui.available_width();
    let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.), Sense::hover());
    ui.painter().circle_filled(dot.center(), 3., color);
    let name = if tab.local {
        "本地终端 · 仅限手动操作".to_string()
    } else if split {
        tab_title(tab)
    } else {
        tab.profile.display_target()
    };
    let info = format!(
        "{} · {status}\n{}",
        tab_title(tab),
        tab.profile.display_target()
    );
    if width < 40. {
        return ui
            .interact(dot, ui.scope_id().with("pane_dot"), Sense::click())
            .on_hover_text(info)
            .clicked();
    }
    ui.spacing_mut().item_spacing.x = 8.;
    let fg = if focused {
        colors.text
    } else {
        colors.text_dim
    };
    let max_w = (ui.available_width() * 0.55).max(ui.available_width().min(130.));
    let name = ui
        .allocate_ui_with_layout(
            Vec2::new(max_w, 20.),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(theme::medium(name, 12., fg))
                        .truncate()
                        .sense(Sense::click()),
                )
                .on_hover_text(info)
            },
        )
        .inner;
    if ui.available_width() > 95. {
        ui.label(theme::medium(status, 11.5, colors.text_sub));
    }
    if ui.available_width() > 110. && tab.is_mcp_controlled() {
        separator(ui);
        let client = tab.mcp_last_client.as_deref().unwrap_or("MCP");
        let preview = if let Some(rec) = tab.mcp_commands.front() {
            format!(
                "{}   [{}]  > {}",
                client,
                rec.time.format("%H:%M:%S"),
                single_line_preview(&rec.command, 72)
            )
        } else {
            client.to_string()
        };
        ui.add(
            egui::Label::new(
                RichText::new(preview)
                    .font(FontId::monospace(11.5))
                    .color(colors.text_dim),
            )
            .truncate(),
        );
    }
    name.clicked()
}

fn command_history(ui: &mut Ui, tab: &Tab) {
    let colors = theme::palette(ui.ctx());
    let height = (ui.available_height() * 0.40).min(140.);
    egui::Panel::bottom(("ai_history", tab.id))
        .resizable(false)
        .exact_size(height)
        .frame(
            Frame::new()
                .fill(colors.bg_panel)
                .inner_margin(Margin::symmetric(12, 6)),
        )
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for rec in &tab.mcp_commands {
                        let mut row = egui::text::LayoutJob::default();
                        for (text, color) in [
                            (
                                rec.time.format("%H:%M:%S%.3f  ").to_string(),
                                colors.text_sub,
                            ),
                            (format!("{}  ", rec.client_label), colors.cyan),
                            (
                                format!(
                                    "> {}{}",
                                    rec.command,
                                    if rec.enter { "" } else { " (无回车)" }
                                ),
                                colors.text,
                            ),
                        ] {
                            row.append(
                                &text,
                                0.,
                                egui::TextFormat::simple(FontId::monospace(11.5), color),
                            );
                        }
                        ui.add(egui::Label::new(row).wrap());
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::super::tests::{click_at, render, test_app, text_rect};
    use super::*;

    fn terminal() -> (SunApp, UnboundedReceiver<SessionCommand>) {
        let mut app = test_app();
        let (tx, rx) = mpsc::unbounded_channel();
        app.attach_tab(
            Profile::new("demo", "host", "me"),
            tx,
            mpsc::unbounded_channel().1,
        );
        let tab = &mut app.tabs[0];
        tab.status = TabStatus::Connected;
        tab.mcp_commands.push_front(AiCommandRecord {
            time: chrono::Local::now(),
            client_label: "Demo".into(),
            command: "uptime".into(),
            enter: true,
        });
        (app, rx)
    }

    fn click(app: &mut SunApp, label: &str) {
        let shapes = render(app, vec![]);
        let pos = text_rect(&shapes, label)
            .unwrap_or_else(|| panic!("未找到 {label}"))
            .center();
        render(app, click_at(pos));
    }

    #[test]
    fn status_and_actions_share_the_footer_and_only_interrupt_sends_input() {
        let (mut app, mut rx) = terminal();
        let shapes = render(&mut app, vec![]);
        for label in ["me@host", "已连接", "AI 待命", "暂停", "中断 Ctrl+C"] {
            let rect = text_rect(&shapes, label).unwrap();
            assert!(
                rect.top() >= 820. - BAR_HEIGHT && rect.bottom() <= 820.,
                "{label} {rect:?}"
            );
        }
        let rows = app.tabs[0].term.rows();
        click(&mut app, "AI 命令流");
        assert!(app.tabs[0].mcp_history_open);
        click(&mut app, "收起记录");
        assert!(app.tabs[0].term.rows() < rows);
        click(&mut app, "暂停");
        assert!(app.tabs[0].access == Access::Paused);
        assert_eq!(app.tabs[0].term.rows(), rows);
        click(&mut app, "恢复");
        assert!(app.tabs[0].access == Access::Open);
        while let Ok(command) = rx.try_recv() {
            assert!(matches!(command, SessionCommand::Resize { .. }));
        }
        click(&mut app, "中断 Ctrl+C");
        assert!(app.tabs[0].access == Access::Paused);
        assert!(matches!(rx.try_recv(), Ok(SessionCommand::Input(bytes)) if bytes == [3]));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn ai_menu_respects_revocation_and_global_pause() {
        let (mut app, _rx) = terminal();
        click(&mut app, "AI 待命");
        click(&mut app, "窗口 Brave");
        assert!(app.tabs[0].mcp_brave);
        click(&mut app, "Brave 已开");
        click(&mut app, "收回权限");
        assert!(app.tabs[0].access == Access::Revoked && !app.tabs[0].mcp_brave);
        click(&mut app, "AI 权限已收回");
        click(&mut app, "重新授权 AI");
        assert!(app.tabs[0].access == Access::Open);
        click(&mut app, "AI 待命");
        click(&mut app, "全局暂停 AI");
        assert!(app.mcp_paused);
        click(&mut app, "AI 全局已暂停");
        let shapes = render(&mut app, vec![]);
        assert!(text_rect(&shapes, "请先恢复全局 MCP").is_some());
        assert!(text_rect(&shapes, "窗口 Brave").is_none());
    }

    #[test]
    fn local_session_has_no_ai_actions() {
        let (mut app, _rx) = terminal();
        app.tabs[0].local = true;
        app.tabs[0].access = Access::Revoked;
        let shapes = render(&mut app, vec![]);
        assert!(text_rect(&shapes, "本地终端 · 仅限手动操作").is_some());
        assert!(text_rect(&shapes, "AI ").is_none());
        assert!(text_rect(&shapes, "中断").is_none());
    }
}
