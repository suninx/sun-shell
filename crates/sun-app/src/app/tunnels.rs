use super::*;
use crate::profile_editor::text_field;
use ssh::forward::{Mode, Routes, Rule, Tunnel};

#[derive(Default)]
pub(super) struct Forwards {
    pub(super) routes: Routes,
    records: Vec<(Rule, Option<Tunnel>)>,
    mode: u8,
    port: String,
    host: String,
    target: String,
}
fn port(text: &str) -> Option<u16> {
    text.trim().parse::<u16>().ok().filter(|&p| p > 0)
}

impl Forwards {
    pub(super) fn stop_all(&mut self) {
        for (_, t) in &mut self.records {
            if let Some(t) = t {
                t.stop();
            }
        }
    }
    fn rule(&self) -> Option<Rule> {
        let host = self.host.trim();
        let mode = match self.mode {
            2 => Mode::Dynamic,
            _ if host.is_empty() => return None,
            0 => Mode::Local(host.into(), port(&self.target)?),
            _ => Mode::Remote(host.into(), port(&self.target)?),
        };
        Some(Rule {
            mode,
            port: port(&self.port)?,
        })
    }

    fn form(&mut self, ui: &mut Ui) {
        let colors = theme::palette(ui.ctx());
        management::card(ui, |ui| {
            ui.horizontal(|ui| {
                for (n, label) in ["本地转发", "远程转发", "动态 SOCKS5"]
                    .into_iter()
                    .enumerate()
                {
                    if mcp_pill_tab(ui, label, self.mode == n as u8).clicked() {
                        self.mode = n as u8;
                    }
                }
            });
            ui.add_space(4.0);
            ui.visuals_mut().weak_text_color = Some(colors.text_sub);
            ui.horizontal(|ui| {
                let remote = self.mode == 1;
                ui.label(theme::medium(
                    if remote {
                        "远程监听"
                    } else {
                        "本地监听"
                    },
                    12.5,
                    colors.text_dim,
                ));
                text_field(ui, None, &mut self.port, "端口", false, 92.0, 34.0);
                if self.mode != 2 {
                    ui.add_space(8.0);
                    ui.label(theme::medium(
                        if remote {
                            "本地目标"
                        } else {
                            "远程目标"
                        },
                        12.5,
                        colors.text_dim,
                    ));
                    let width = (ui.available_width() - 230.0).clamp(120.0, 360.0);
                    text_field(ui, None, &mut self.host, "主机名或 IP", false, width, 34.0);
                    text_field(ui, None, &mut self.target, "端口", false, 92.0, 34.0);
                } else {
                    management::caption(ui, "SOCKS5 代理仅支持 TCP");
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let rule = self
                        .rule()
                        .filter(|r| !self.records.iter().any(|(k, _)| k == r));
                    let kind = if rule.is_some() {
                        ActionKind::Primary
                    } else {
                        ActionKind::Disabled
                    };
                    let create = action_button(ui, "创建规则", 96.0, 34.0, kind);
                    if let Some(rule) = rule {
                        if create.clicked() {
                            self.records.push((rule, None));
                        }
                    } else {
                        create.on_hover_text("请填写有效端口和所需的目标地址，避免重复规则");
                    }
                });
            });
        });
    }
}

impl SunApp {
    pub(super) fn tunnels_page(&mut self, ui: &mut Ui) {
        let colors = theme::palette(ui.ctx());
        let available = |t: &Tab| t.handle.is_some() || !t.forwards.records.is_empty();
        let mut selected = self
            .active
            .filter(|&i| self.tabs.get(i).is_some_and(available))
            .or_else(|| self.tabs.iter().position(available));
        management::toolbar(ui, |ui| {
            ui.label(theme::medium("SSH 会话", 12.5, colors.text_dim));
            let Some(index) = selected.as_mut() else {
                management::caption(ui, "未连接");
                return;
            };
            let label = |i: usize, t: &Tab| {
                format!(
                    "{} · {} · {}",
                    i + 1,
                    tab_title(t),
                    t.profile.display_target()
                )
            };
            let width = (ui.available_width() * 0.6).min(480.0);
            ui.visuals_mut().widgets.inactive.weak_bg_fill = colors.bg_search;
            egui::ComboBox::from_id_salt("tunnel_session")
                .width(width)
                .truncate()
                .selected_text(label(*index, &self.tabs[*index]))
                .show_ui(ui, |ui| {
                    ui.set_max_width(width);
                    for (i, tab) in self.tabs.iter().enumerate().filter(|(_, t)| available(t)) {
                        ui.selectable_value(index, i, label(i, tab));
                    }
                });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                management::caption(
                    ui,
                    format!("{} 条规则", self.tabs[*index].forwards.records.len()),
                );
            });
        });
        management::body(ui, "port_forwarding", |ui| {
            management::heading(ui, "端口转发", "仅请求监听 127.0.0.1，关闭标签页时移除规则。远程监听范围受服务器 GatewayPorts 设置影响。");
            let Some(selected) = selected else {
                if management::empty(
                    ui,
                    icons::port_forward,
                    "尚未连接 SSH 终端",
                    "连接主机后，可创建本地、远程或动态 SOCKS5 转发",
                    Some("前往主机"),
                ) {
                    self.view = View::Hosts;
                }
                return;
            };
            self.active = Some(selected);
            let tab = &mut self.tabs[selected];
            let connected = tab.handle.is_some();
            let f = &mut tab.forwards;
            if connected {
                f.form(ui);
            } else {
                ui.colored_label(colors.amber, "会话已断开，请重新连接后再创建或启动规则。");
            }
            if f.records.is_empty() {
                management::empty(
                    ui,
                    icons::port_forward,
                    "还没有转发规则",
                    "选择转发方式并填写端口，创建规则后点击「启动」",
                    None,
                );
                return;
            }
            ui.add_space(14.0);
            ui.label(theme::semibold("转发规则", 13.0, colors.text));
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.y = 12.0;
            let mut remove = None;
            for (i, (rule, tunnel)) in f.records.iter_mut().enumerate() {
                let p = rule.port;
                let title = match &rule.mode {
                    Mode::Local(h, t) => format!("本地 127.0.0.1:{p} → 远程 {h}:{t}"),
                    Mode::Remote(h, t) => format!("远程 127.0.0.1:{p} → 本地 {h}:{t}"),
                    Mode::Dynamic => format!("SOCKS5 · 127.0.0.1:{p} · 仅 TCP"),
                };
                let status = tunnel
                    .as_ref()
                    .map_or_else(|| "未启动".into(), Tunnel::status);
                let color = match status.as_str() {
                    "运行中" => colors.green,
                    "正在启动" => colors.amber,
                    "未启动" | "已停止" => colors.text_sub,
                    _ => colors.red,
                };
                ui.push_id(i, |ui| {
                    management::entry(
                        ui,
                        icons::port_forward,
                        colors.accent,
                        &title,
                        theme::medium(status, 12.0, color),
                        None,
                        |ui| {
                            if let Some(task) = tunnel.as_mut().filter(|t| !t.finished()) {
                                ui.ctx().request_repaint_after(Duration::from_millis(300));
                                if small_button(ui, "停止", true).clicked() {
                                    task.stop();
                                }
                            } else {
                                if small_button(ui, "移除", true).clicked() {
                                    remove = Some(i);
                                }
                                if let Some(handle) = &tab.handle {
                                    if small_button(ui, "启动", true).clicked() {
                                        *tunnel = Some(rule.start(
                                            self.rt.handle(),
                                            handle.clone(),
                                            f.routes.clone(),
                                        ));
                                        ui.ctx().request_repaint();
                                    }
                                }
                            }
                        },
                    );
                });
            }
            if let Some(i) = remove {
                f.records.remove(i);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{click_at, test_app, text_rect};
    use super::*;

    #[test]
    fn forwarding_form_switches_modes_and_rejects_duplicate_rules() {
        let ctx = test_app().ctx;
        let mut forwards = Forwards {
            port: "1080".into(),
            ..Default::default()
        };
        let mut render = |events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(750., 300.))),
                    events,
                    ..Default::default()
                },
                |ui| forwards.form(ui),
            );
            output.textures_delta.clear();
            output.shapes
        };
        let shapes = render(vec![]);
        let create = text_rect(&shapes, "创建规则").unwrap();
        let last = text_rect(&shapes, "远程目标").unwrap();
        assert!(last.right() < create.left() && create.right() < 750.);
        render(click_at(create.center()));
        let mode = text_rect(&shapes, "动态 SOCKS5").unwrap();
        let shapes = render(click_at(mode.center()));
        assert!(text_rect(&shapes, "远程目标").is_none());
        let create = text_rect(&shapes, "创建规则").unwrap().center();
        render(click_at(create));
        render(click_at(create));
        assert_eq!(forwards.records.len(), 1);
        assert_eq!(
            forwards.records[0].0,
            Rule {
                mode: Mode::Dynamic,
                port: 1080
            }
        );
    }
}
