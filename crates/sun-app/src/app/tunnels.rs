use super::*;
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
}

impl SunApp {
    pub(super) fn tunnels_page(&mut self, ui: &mut Ui) {
        ui.heading("端口转发");
        ui.weak("仅请求监听 127.0.0.1，规则随标签页关闭而移除。远程监听范围受服务器 GatewayPorts 设置影响。");
        if !self
            .tabs
            .iter()
            .any(|t| t.handle.is_some() || !t.forwards.records.is_empty())
        {
            ui.label("请先连接一个 SSH 终端。");
            return;
        }
        let mut selected = self
            .active
            .filter(|&i| {
                self.tabs
                    .get(i)
                    .is_some_and(|t| t.handle.is_some() || !t.forwards.records.is_empty())
            })
            .or_else(|| {
                self.tabs
                    .iter()
                    .position(|t| t.handle.is_some() || !t.forwards.records.is_empty())
            })
            .unwrap();
        let label = |i: usize, t: &Tab| {
            format!(
                "{} · {} · {}",
                i + 1,
                t.profile.name,
                t.profile.display_target()
            )
        };
        egui::ComboBox::from_id_salt("tunnel_session")
            .selected_text(label(selected, &self.tabs[selected]))
            .show_ui(ui, |ui| {
                for (i, tab) in self.tabs.iter().enumerate() {
                    if tab.handle.is_some() || !tab.forwards.records.is_empty() {
                        ui.selectable_value(&mut selected, i, label(i, tab));
                    }
                }
            });
        self.active = Some(selected);
        let tab = &mut self.tabs[selected];
        let f = &mut tab.forwards;
        ui.separator();
        ui.add_enabled_ui(tab.handle.is_some(), |ui| {
            ui.horizontal_wrapped(|ui| {
                for (n, label) in ["本地", "远程", "动态 SOCKS5"].into_iter().enumerate() {
                    ui.selectable_value(&mut f.mode, n as u8, label);
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(if f.mode == 1 {
                    "远程监听"
                } else {
                    "本地监听"
                });
                ui.add(
                    egui::TextEdit::singleline(&mut f.port)
                        .desired_width(85.)
                        .hint_text("端口"),
                );
                if f.mode != 2 {
                    ui.label(if f.mode == 1 {
                        "本地目标"
                    } else {
                        "远程目标"
                    });
                    ui.add(
                        egui::TextEdit::singleline(&mut f.host)
                            .desired_width(150.)
                            .hint_text("主机名或 IP"),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut f.target)
                            .desired_width(85.)
                            .hint_text("端口"),
                    );
                }
                let rule = f.rule().filter(|r| !f.records.iter().any(|(k, _)| k == r));
                if ui
                    .add_enabled(rule.is_some(), egui::Button::new("创建规则"))
                    .on_disabled_hover_text("请填写目标和有效端口，避免重复规则")
                    .clicked()
                {
                    f.records.push((rule.unwrap(), None));
                }
            });
        });
        let mut remove = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (i, (rule, tunnel)) in f.records.iter_mut().enumerate() {
                ui.separator();
                let p = rule.port;
                ui.strong(match &rule.mode {
                    Mode::Local(h, t) => format!("本地 127.0.0.1:{p} → 远程 {h}:{t}"),
                    Mode::Remote(h, t) => format!("远程 127.0.0.1:{p} → 本地 {h}:{t}"),
                    Mode::Dynamic => format!("SOCKS5 · 127.0.0.1:{p} · 仅 TCP"),
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        tunnel
                            .as_ref()
                            .map_or_else(|| "未启动".into(), Tunnel::status),
                    );
                    if let Some(task) = tunnel.as_mut().filter(|t| !t.finished()) {
                        ui.ctx().request_repaint_after(Duration::from_millis(300));
                        if ui.button("停止").clicked() {
                            task.stop();
                        }
                    } else {
                        if let Some(handle) = &tab.handle {
                            if ui.button("启动").clicked() {
                                *tunnel = Some(rule.start(
                                    self.rt.handle(),
                                    handle.clone(),
                                    f.routes.clone(),
                                ));
                                ui.ctx().request_repaint();
                            }
                        }
                        if ui.button("移除").clicked() {
                            remove = Some(i);
                        }
                    }
                });
            }
        });
        if let Some(i) = remove {
            f.records.remove(i);
        }
    }
}
