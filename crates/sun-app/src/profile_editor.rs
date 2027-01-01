//! 连接配置编辑：右侧抽屉面板（分区卡片 + 底部连接按钮）。
//!
//! 标题栏 64px 高（卡片色 + 1px 底线）、卡片 12px 圆角、
//! 内边距 20/16、输入框 36px 高 / 10px 圆角 / 1px #424558 描边 / 聚焦 #2192F7、
//! 占位符 13px #5B5E73（垂直居中、左内边距 10px）、底部按钮 36px 高 / 10px 圆角。

use eframe::egui::{
    self, Align, Align2, Color32, FontFamily, FontId, Frame, Layout, Margin, Painter, Pos2, Rect,
    Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};
use sun_core::config::{AuthMethod, Profile};

use crate::app::{action_button_radius, ActionKind};
use crate::icons;
use crate::theme::{self, Palette};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    Password,
    Agent,
    Key,
}

/// 编辑器返回给应用层的动作。
pub enum EditorAction {
    None,
    Cancel,
    Save(Profile),
    SaveAndConnect(Profile),
}

/// 编辑器状态。
pub struct ProfileEditor {
    pub is_new: bool,
    pub working: Profile,
    pub port_text: String,
    pub password: String,
    pub key_path: String,
    pub passphrase: String,
    pub group: String,
    /// 分组下拉列表是否展开。
    pub group_open: bool,
    /// 已有分组路径（归一化，含祖先分组），由应用层注入供下拉选择。
    pub existing_groups: Vec<String>,
    pub jumps: Vec<(String, String)>,
    pub auth_kind: AuthKind,
    pub color_index: usize,
    pub error: Option<String>,
}

impl ProfileEditor {
    pub fn new() -> Self {
        let mut editor = ProfileEditor::from_profile(&Profile::new("", "", "root"));
        editor.is_new = true;
        // 新主机默认保存凭据（本机加密存储）
        editor.working.save_secret = true;
        editor
    }

    pub fn from_profile(p: &Profile) -> Self {
        let (auth_kind, key_path, passphrase) = match &p.auth {
            AuthMethod::Agent => (AuthKind::Agent, String::new(), String::new()),
            AuthMethod::Password => (AuthKind::Password, String::new(), String::new()),
            AuthMethod::PrivateKey {
                key_path,
                passphrase,
            } => (
                AuthKind::Key,
                key_path.clone(),
                passphrase.clone().unwrap_or_default(),
            ),
        };
        let color_index = p
            .color
            .as_deref()
            .and_then(theme::parse_hex)
            .and_then(|c| theme::AVATAR_COLORS.iter().position(|x| *x == c))
            .map(|i| i + 1)
            .unwrap_or(0);
        ProfileEditor {
            is_new: false,
            working: p.clone(),
            port_text: p.port.to_string(),
            password: p.password.clone().unwrap_or_default(),
            key_path,
            passphrase,
            group: p.group.clone().unwrap_or_default(),
            group_open: false,
            existing_groups: Vec::new(),
            jumps: Vec::new(),
            auth_kind,
            color_index,
            error: None,
        }
    }

    /// 注入已有分组列表（用于下拉选择）。
    pub fn with_groups(mut self, groups: Vec<String>) -> Self {
        self.existing_groups = groups;
        self
    }

    /// 校验并构造 Profile。
    fn build(&self) -> Result<Profile, String> {
        let host = self.working.host.trim().to_string();
        if host.is_empty() {
            return Err("请填写主机地址（IP 或域名）".into());
        }
        let username = self.working.username.trim().to_string();
        if username.is_empty() {
            return Err("请填写用户名".into());
        }
        let port: u16 = self
            .port_text
            .trim()
            .parse()
            .map_err(|_| "端口必须是 1-65535 的数字".to_string())?;
        if port == 0 {
            return Err("端口必须是 1-65535 的数字".into());
        }

        if self
            .working
            .jump_id
            .as_ref()
            .is_some_and(|id| !self.jumps.iter().any(|(v, _)| v == id))
        {
            return Err("跳板机配置失效，请重新选择".into());
        }
        let mut profile = self.working.clone();
        // 是否保存凭据由复选框决定；写盘时 ProfileStore 会用本机密钥加密后存储。
        profile.save_secret = self.working.save_secret;
        profile.host = host;
        profile.username = username;
        profile.port = port;
        let name = profile.name.trim().to_string();
        profile.name = if name.is_empty() {
            profile.host.clone()
        } else {
            name
        };
        // 分组路径归一化（如 ` 生产 / Web ` → `生产/Web`），支持 `父/子` 嵌套。
        profile.group =
            Some(sun_core::config::normalize_group(&self.group)).filter(|g| !g.is_empty());

        match self.auth_kind {
            AuthKind::Agent => {
                profile.auth = AuthMethod::Agent;
                profile.password = None;
                profile.save_secret = false;
            }
            AuthKind::Password => {
                profile.auth = AuthMethod::Password;
                profile.password = if self.password.is_empty() {
                    None
                } else {
                    Some(self.password.clone())
                };
            }
            AuthKind::Key => {
                let key_path = self.key_path.trim().to_string();
                if key_path.is_empty() {
                    return Err("请填写私钥文件路径".into());
                }
                profile.password = None;
                profile.auth = AuthMethod::PrivateKey {
                    key_path,
                    passphrase: if self.passphrase.is_empty() {
                        None
                    } else {
                        Some(self.passphrase.clone())
                    },
                };
            }
        }

        profile.color = if self.color_index == 0 {
            None
        } else {
            let c = theme::AVATAR_COLORS[self.color_index - 1];
            Some(format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b()))
        };

        Ok(profile)
    }

    /// 在右侧抽屉面板中渲染表单。
    pub fn show_panel(&mut self, ui: &mut Ui) -> EditorAction {
        let mut action = EditorAction::None;
        let title = if self.is_new {
            "新建主机"
        } else {
            "编辑主机"
        };

        // ---------- 标题栏：卡片色 + 底部 1px 分隔线（64px 高） ----------
        let header = Frame::new()
            .fill(Palette::BG_CARD)
            .inner_margin(Margin::symmetric(16, 0))
            .show(ui, |ui| {
                let w = ui.available_width();
                ui.allocate_ui_with_layout(
                    Vec2::new(w, 64.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.label(theme::semibold(title, 14.0, Palette::TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                            let t = theme::anim(ui, "editor_close", resp.hovered());
                            if t > 0.0 {
                                ui.painter().rect_filled(
                                    rect,
                                    6.0,
                                    Color32::from_white_alpha((t * 18.0) as u8),
                                );
                            }
                            icons::close(
                                ui.painter(),
                                rect.shrink(6.0),
                                theme::lerp_color(Palette::TEXT_SUB, Palette::TEXT, t),
                            );
                            if resp.on_hover_text("关闭").clicked() {
                                action = EditorAction::Cancel;
                            }
                        });
                    },
                );
            });
        let hr = header.response.rect;
        ui.painter().line_segment(
            [
                Pos2::new(hr.min.x, hr.max.y - 0.5),
                Pos2::new(hr.max.x, hr.max.y - 0.5),
            ],
            Stroke::new(1.0, Palette::BORDER),
        );

        // ---------- 表单主体 ----------
        Frame::new()
            .inner_margin(Margin::symmetric(16, 10))
            .show(ui, |ui| {
                let scroll_h = (ui.available_height() - 96.0).max(120.0);
                ScrollArea::vertical()
                    .id_salt("profile_editor_form")
                    .max_height(scroll_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        // 本地配置
                        section_card(ui, 0, |ui| {
                            let w = ui.available_width();
                            ui.allocate_ui_with_layout(
                                Vec2::new(w, 52.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    let (r, _) =
                                        ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                                    icons::folder(ui.painter(), r.shrink(2.0), Palette::TEXT);
                                    ui.add_space(10.0);
                                    ui.label(theme::medium("本地配置", 13.5, Palette::TEXT));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let (r, _) = ui
                                            .allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                                        icons::chevron_down(ui.painter(), r, Palette::TEXT_DIM);
                                    });
                                },
                            );
                        });
                        ui.add_space(10.0);

                        // 地址（左侧蓝色图标块 + 右侧输入框）
                        section_card(ui, 16, |ui| {
                            section_title(ui, "地址");
                            ui.add_space(10.0);
                            let avail = ui.available_width();
                            let tile = 36.0;
                            let gap = 10.0;
                            let mut changed = false;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(tile), Sense::hover());
                                ui.painter().rect_filled(
                                    rect,
                                    8.0,
                                    Color32::from_rgb(0x01, 0x48, 0x78),
                                );
                                icons::hosts(ui.painter(), rect.shrink(9.0), Color32::WHITE);
                                let resp = text_field(
                                    ui,
                                    None,
                                    &mut self.working.host,
                                    "IP 或主机名",
                                    false,
                                    avail - tile - gap,
                                    36.0,
                                );
                                changed = resp.changed();
                            });
                            if changed {
                                self.error = None;
                            }
                        });
                        ui.add_space(10.0);

                        // 通用
                        section_card(ui, 16, |ui| {
                            section_title(ui, "通用");
                            ui.add_space(10.0);
                            let w = ui.available_width();
                            text_field(
                                ui,
                                None,
                                &mut self.working.name,
                                "名称（Label，可选）",
                                false,
                                w,
                                36.0,
                            );
                            ui.add_space(4.0);
                            group_field(
                                ui,
                                &mut self.group,
                                &mut self.group_open,
                                &self.existing_groups,
                                w,
                            );
                            ui.add_space(14.0);
                            ui.label(RichText::new("标识色").size(12.0).color(Palette::TEXT_SUB));
                            ui.add_space(8.0);
                            color_row(ui, &mut self.color_index);
                        });
                        ui.add_space(10.0);

                        // SSH 端口 + 凭据（放在同一张卡片里，用 1px 线分隔）
                        section_card(ui, 16, |ui| {
                            // SSH 在 [22] 端口
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                ui.label(theme::medium("SSH 在", 13.5, Palette::TEXT));
                                let is_default = self.port_text.trim() == "22";
                                port_field(ui, &mut self.port_text, is_default);
                                ui.label(theme::medium("端口", 13.5, Palette::TEXT));
                            });
                            ui.add_space(5.0);
                            let (sep, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 1.0),
                                Sense::hover(),
                            );
                            ui.painter()
                                .rect_filled(sep, 0.0, Color32::from_rgb(0x3F, 0x42, 0x57));
                            ui.add_space(9.0);

                            ui.label("跳板机 · ProxyJump");
                            let jump = &mut self.working.jump_id;
                            let current = jump
                                .as_ref()
                                .map(|id| {
                                    self.jumps
                                        .iter()
                                        .find(|(v, _)| v == id)
                                        .map_or("配置失效，请重新选择", |(_, s)| {
                                            s.as_str()
                                        })
                                })
                                .unwrap_or("直连");
                            egui::ComboBox::from_id_salt("jump")
                                .selected_text(current)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(jump, None, "直连");
                                    for (id, name) in &self.jumps {
                                        ui.selectable_value(jump, Some(id.clone()), name);
                                    }
                                });
                            ui.add_space(10.);
                            section_title(ui, "凭据");
                            ui.add_space(10.0);
                            // 认证方式分段切换（密码 / 私钥）
                            let (seg_rect, _) =
                                ui.allocate_exact_size(Vec2::new(216.0, 30.0), Sense::hover());
                            ui.painter().rect_filled(seg_rect, 8.0, Palette::BG_PANEL);
                            let seg_w = (seg_rect.width() - 6.0) / 3.0;
                            for (i, (label, kind)) in [
                                ("密码", AuthKind::Password),
                                ("私钥", AuthKind::Key),
                                ("Agent", AuthKind::Agent),
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                let r = Rect::from_min_size(
                                    Pos2::new(
                                        seg_rect.min.x + 3.0 + i as f32 * seg_w,
                                        seg_rect.min.y + 3.0,
                                    ),
                                    Vec2::new(seg_w, seg_rect.height() - 6.0),
                                );
                                let resp = ui.interact(
                                    r,
                                    ui.scope_id().with(("auth_chip", label)),
                                    Sense::click(),
                                );
                                let selected = self.auth_kind == kind;
                                let t = theme::anim(ui, ("auth_chip", label), resp.hovered());
                                if selected {
                                    ui.painter().rect_filled(r, 6.0, Palette::BG_SEARCH);
                                } else if t > 0.0 {
                                    ui.painter().rect_filled(
                                        r,
                                        6.0,
                                        Color32::from_white_alpha((t * 12.0) as u8),
                                    );
                                }
                                let color = if selected {
                                    Palette::TEXT
                                } else {
                                    theme::lerp_color(Palette::TEXT_SUB, Palette::TEXT, t)
                                };
                                ui.painter().text(
                                    r.center(),
                                    Align2::CENTER_CENTER,
                                    label,
                                    theme::font_medium(12.5),
                                    color,
                                );
                                if resp.clicked() {
                                    self.auth_kind = kind;
                                }
                            }
                            ui.add_space(12.0);

                            let w = ui.available_width();
                            text_field(
                                ui,
                                Some(icons::user),
                                &mut self.working.username,
                                "用户名",
                                false,
                                w,
                                36.0,
                            );
                            ui.add_space(4.0);
                            match self.auth_kind {
                                AuthKind::Agent => {
                                    ui.weak("使用本机 SSH Agent 中的身份签名，无需保存密码。");
                                }
                                AuthKind::Password => {
                                    text_field(
                                        ui,
                                        Some(icons::lock),
                                        &mut self.password,
                                        "密码",
                                        true,
                                        w,
                                        36.0,
                                    );
                                }
                                AuthKind::Key => {
                                    let browse_w = 72.0;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        text_field(
                                            ui,
                                            Some(icons::file),
                                            &mut self.key_path,
                                            "私钥路径 ~/.ssh/id_ed25519",
                                            false,
                                            w - browse_w - 8.0,
                                            36.0,
                                        );
                                        if action_button_radius(
                                            ui,
                                            "浏览…",
                                            browse_w,
                                            36.0,
                                            ActionKind::Muted,
                                            10.0,
                                        )
                                        .clicked()
                                        {
                                            let start = dirs::home_dir().map(|h| h.join(".ssh"));
                                            let mut dialog = rfd::FileDialog::new();
                                            if let Some(dir) = start {
                                                if dir.exists() {
                                                    dialog = dialog.set_directory(dir);
                                                }
                                            }
                                            if let Some(path) = dialog.pick_file() {
                                                self.key_path = path.to_string_lossy().to_string();
                                            }
                                        }
                                    });
                                    ui.add_space(10.0);
                                    text_field(
                                        ui,
                                        Some(icons::lock),
                                        &mut self.passphrase,
                                        "私钥口令（没有可留空）",
                                        true,
                                        w,
                                        36.0,
                                    );
                                }
                            }
                            ui.add_space(12.0);
                            ui.checkbox(&mut self.working.forward_agent, "转发本机 SSH Agent");
                            if self.working.forward_agent {
                                ui.colored_label(
                                    Palette::AMBER,
                                    "仅对可信主机启用。连接期间，远端可以请求本机 Agent 签名。",
                                );
                            }
                            ui.checkbox(&mut self.working.forward_x11, "转发本机 X11 显示");
                            if self.working.forward_x11 {
                                ui.colored_label(
                                    Palette::AMBER,
                                    "仅对可信主机启用。需要本地 X Server 和 Xauthority 授权。",
                                );
                            }
                            if self.auth_kind != AuthKind::Agent {
                                ui.checkbox(
                                    &mut self.working.save_secret,
                                    RichText::new("保存凭据（本机加密存储）")
                                        .size(12.0)
                                        .color(Palette::TEXT_SUB),
                                );
                                ui.add_space(6.0);
                                // 加密存储说明
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let (r, _) =
                                        ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                                    icons::lock(ui.painter(), r, Palette::TEXT_FAINT);
                                    ui.label(
                                        RichText::new("凭据加密后保存，不以明文写入配置文件")
                                            .size(11.0)
                                            .color(Palette::TEXT_FAINT),
                                    );
                                });
                            }
                        });

                        // 错误提示
                        if let Some(err) = &self.error {
                            ui.add_space(10.0);
                            Frame::new()
                                .fill(Color32::from_rgb(0x3A, 0x1E, 0x26))
                                .stroke(Stroke::new(1.0, Color32::from_rgb(0x6E, 0x3A, 0x44)))
                                .corner_radius(8.0)
                                .inner_margin(Margin::symmetric(12, 9))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(err).size(12.0).color(Palette::RED));
                                });
                        }
                        ui.add_space(10.0);
                    });

                // ---------- 底部：连接按钮（36px 高 / 10px 圆角，主机为空时呈禁用态） ----------
                ui.add_space(10.0);
                let full = ui.available_width();
                let can_connect = !self.working.host.trim().is_empty();
                let kind = if can_connect {
                    ActionKind::Primary
                } else {
                    ActionKind::Disabled
                };
                if action_button_radius(ui, "连接", full, 36.0, kind, 10.0).clicked() {
                    match self.build() {
                        Ok(p) => action = EditorAction::SaveAndConnect(p),
                        Err(e) => self.error = Some(e),
                    }
                }
                ui.add_space(8.0);
                let bw = ((full - 8.0) / 2.0).floor();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if action_button_radius(ui, "仅保存", bw, 32.0, ActionKind::Outline, 8.0)
                        .clicked()
                    {
                        match self.build() {
                            Ok(p) => action = EditorAction::Save(p),
                            Err(e) => self.error = Some(e),
                        }
                    }
                    if action_button_radius(ui, "取消", bw, 32.0, ActionKind::Outline, 8.0)
                        .clicked()
                    {
                        action = EditorAction::Cancel;
                    }
                });
            });

        action
    }
}

/// 分区卡片：12px 圆角、卡片底色、左右 20px / 上下 `vpad` 内边距（0 表示由内容自定高度）。
fn section_card(ui: &mut Ui, vpad: i8, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(Palette::BG_CARD)
        .corner_radius(12.0)
        .inner_margin(Margin {
            left: 20,
            right: 20,
            top: vpad,
            bottom: vpad,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// 分区标题（白色 SemiBold 13.5）。
fn section_title(ui: &mut Ui, text: &str) {
    ui.label(theme::semibold(text, 13.5, Palette::TEXT));
}

/// 表单输入框：36px 高、10px 圆角、与卡片同底、1px #424558 描边、聚焦变 #2192F7。
/// 占位符颜色来自全局 `weak_text_color`（#5B5E73），垂直居中、左内边距 10px。
pub(crate) fn text_field(
    ui: &mut Ui,
    icon: Option<fn(&Painter, Rect, Color32)>,
    value: &mut String,
    hint: &str,
    password: bool,
    width: f32,
    height: f32,
) -> Response {
    let width = width.max(40.0);
    let vpad = ((height - 28.0) / 2.0).max(0.0) as i8;
    let frame = Frame::new()
        .fill(Palette::BG_CARD)
        .corner_radius(10.0)
        .inner_margin(Margin::symmetric(10, 0))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2((width - 20.0).max(20.0), height),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if let Some(icon) = icon {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        icon(ui.painter(), r, Palette::TEXT_SUB);
                    }
                    ui.add(
                        TextEdit::singleline(value)
                            .frame(Frame::new().inner_margin(Margin::symmetric(0, vpad)))
                            .align(Align2::LEFT_CENTER)
                            .password(password)
                            .hint_text(RichText::new(hint).font(FontId::proportional(13.0)))
                            .font(FontId::proportional(13.0))
                            .text_color(Palette::TEXT)
                            .desired_width(f32::INFINITY),
                    )
                },
            )
            .inner
        });
    let rect = frame.response.rect;
    let edit_resp = frame.inner;
    let border = if edit_resp.has_focus() {
        Palette::FOCUS
    } else if frame.response.hovered() {
        Color32::from_rgb(0x56, 0x5A, 0x70)
    } else {
        Palette::BORDER_INPUT
    };
    ui.painter()
        .rect_stroke(rect, 10.0, Stroke::new(1.0, border), StrokeKind::Inside);
    edit_resp
}

/// 分组选择器：与输入框同款外观，可手动输入（支持 `父/子` 嵌套），
/// 也可展开下拉列表直接选择已有分组（树形缩进展示）。
fn group_field(
    ui: &mut Ui,
    value: &mut String,
    open: &mut bool,
    existing: &[String],
    width: f32,
) -> Response {
    let width = width.max(40.0);
    let height: f32 = 36.0;
    let vpad = ((height - 28.0) / 2.0).max(0.0) as i8;
    let frame = Frame::new()
        .fill(Palette::BG_CARD)
        .corner_radius(10.0)
        .inner_margin(Margin::symmetric(10, 0))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2((width - 20.0).max(20.0), height),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    icons::folder(ui.painter(), r, Palette::TEXT_SUB);
                    let edit_w = (width - 20.0 - 14.0 - 8.0 - 16.0 - 8.0).max(20.0);
                    let edit = ui.add(
                        TextEdit::singleline(value)
                            .frame(Frame::new().inner_margin(Margin::symmetric(0, vpad)))
                            .align(Align2::LEFT_CENTER)
                            .hint_text(
                                RichText::new("分组（Parent Group，可选）")
                                    .font(FontId::proportional(13.0)),
                            )
                            .font(FontId::proportional(13.0))
                            .text_color(Palette::TEXT)
                            .desired_width(edit_w),
                    );
                    let (chev_rect, chev_resp) =
                        ui.allocate_exact_size(Vec2::new(16.0, 24.0), Sense::click());
                    let t = theme::anim(ui, "group_chev", chev_resp.hovered() || *open);
                    if t > 0.0 {
                        ui.painter().rect_filled(
                            chev_rect,
                            5.0,
                            Color32::from_white_alpha((t * 16.0) as u8),
                        );
                    }
                    icons::chevron_down(
                        ui.painter(),
                        chev_rect.shrink(2.0),
                        theme::lerp_color(Palette::TEXT_SUB, Palette::TEXT, t),
                    );
                    if chev_resp.on_hover_text("选择已有分组").clicked() {
                        *open = !*open;
                    }
                    edit
                },
            )
            .inner
        });
    let rect = frame.response.rect;
    let edit_resp = frame.inner;
    let border = if edit_resp.has_focus() || *open {
        Palette::FOCUS
    } else if frame.response.hovered() {
        Color32::from_rgb(0x56, 0x5A, 0x70)
    } else {
        Palette::BORDER_INPUT
    };
    ui.painter()
        .rect_stroke(rect, 10.0, Stroke::new(1.0, border), StrokeKind::Inside);

    // 下拉列表：已有分组（树形，可点击选择）
    let anchor = ui.interact(
        rect,
        ui.scope_id().with("group_picker_anchor"),
        Sense::hover(),
    );
    let was_open = *open;
    let mut is_open = *open;
    let mut picked: Option<String> = None;
    let mut close_after = false;
    egui::Popup::from_response(&anchor)
        .open_bool(&mut is_open)
        .width(width)
        .gap(4.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(
            Frame::new()
                .fill(Palette::BG_CARD)
                .stroke(Stroke::new(1.0, Palette::BORDER_STRONG))
                .corner_radius(10.0)
                .inner_margin(Margin::symmetric(6, 6)),
        )
        .show(|ui| {
            ui.set_width(width - 12.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            let filter = value.trim().to_lowercase();
            let current = sun_core::config::normalize_group(value);
            // 清空分组
            let resp = group_row(ui, 0, "不分组", current.is_empty(), "none");
            if resp.on_hover_text("清空分组").clicked() {
                picked = Some(String::new());
                close_after = true;
            }
            // 过滤：匹配输入内容的项，外加当前值的祖先与自身（保持树形上下文）。
            let items: Vec<&String> = existing
                .iter()
                .filter(|g| {
                    filter.is_empty()
                        || g.to_lowercase().contains(&filter)
                        || current == **g
                        || current.starts_with(&format!("{g}/"))
                })
                .collect();
            if items.is_empty() {
                ui.add_space(4.0);
                let hint = if existing.is_empty() {
                    "还没有分组，输入「父/子」可创建嵌套分组"
                } else {
                    "没有匹配的分组，直接输入即可创建"
                };
                ui.label(RichText::new(hint).size(11.5).color(Palette::TEXT_SUB));
                ui.add_space(4.0);
            } else {
                // 分组很多时限制列表高度并可滚动
                let list_h = (items.len() as f32 * 32.0).min(224.0);
                ScrollArea::vertical()
                    .id_salt("group_picker_list")
                    .max_height(list_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for g in items {
                            let depth = sun_core::config::group_depth(g);
                            let leaf = sun_core::config::group_leaf(g).to_string();
                            let selected = current == *g;
                            let resp = group_row(ui, depth, &leaf, selected, g);
                            if resp.on_hover_text(g.as_str()).clicked() {
                                picked = Some(g.clone());
                                close_after = true;
                            }
                        }
                    });
            }
            ui.add_space(4.0);
            let (sep, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
            ui.painter().rect_filled(sep, 0.0, Palette::BORDER);
            ui.add_space(4.0);
            ui.label(
                RichText::new("输入 父/子 可创建嵌套分组")
                    .size(11.0)
                    .color(Palette::TEXT_FAINT),
            );
        });
    if close_after {
        is_open = false;
    }
    // 点击输入框：未展开时展开，已展开时（视为点击了列表外部）收起。
    if (edit_resp.clicked() || edit_resp.gained_focus()) && !was_open {
        is_open = true;
    }
    *open = is_open;
    if let Some(p) = picked {
        *value = p;
    }
    edit_resp
}

/// 分组下拉列表的一行：按层级缩进 + 文件夹图标 + 名称。
fn group_row(ui: &mut Ui, depth: usize, label: &str, selected: bool, key: &str) -> Response {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::click());
    let t = theme::anim(ui, ("group_row", key), resp.hovered());
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 6.0, Palette::ACCENT_SOFT);
    } else if t > 0.0 {
        painter.rect_filled(rect, 6.0, Color32::from_white_alpha((t * 12.0) as u8));
    }
    let indent = 8.0 + depth as f32 * 14.0;
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + indent + 7.0, rect.center().y),
        Vec2::splat(14.0),
    );
    icons::folder(
        &painter,
        icon_rect,
        if selected {
            Palette::ACCENT_HOVER
        } else {
            Palette::TEXT_SUB
        },
    );
    let color = if selected {
        Palette::ACCENT_HOVER
    } else {
        theme::lerp_color(Palette::TEXT_DIM, Palette::TEXT, t)
    };
    painter.text(
        Pos2::new(rect.min.x + indent + 14.0 + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        elide_label(label, 22),
        theme::font_medium(12.5),
        color,
    );
    resp
}

/// 按字符数截断过长名称。
fn elide_label(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        out.push('…');
        out
    }
}

/// SSH 端口输入框：80x28、8px 圆角，默认值 22 以占位符灰显示。
fn port_field(ui: &mut Ui, value: &mut String, is_default: bool) -> Response {
    let width = 80.0;
    let frame = Frame::new()
        .fill(Palette::BG_CARD)
        .corner_radius(8.0)
        .inner_margin(Margin::symmetric(10, 0))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(width - 20.0, 28.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add(
                        TextEdit::singleline(value)
                            .frame(Frame::new().inner_margin(Margin::symmetric(0, 0)))
                            .align(Align2::LEFT_CENTER)
                            .font(FontId::new(13.0, FontFamily::Monospace))
                            .text_color(if is_default {
                                Palette::PLACEHOLDER
                            } else {
                                Palette::TEXT
                            })
                            .desired_width(f32::INFINITY),
                    )
                },
            )
            .inner
        });
    let rect = frame.response.rect;
    let edit_resp = frame.inner;
    let border = if edit_resp.has_focus() {
        Palette::FOCUS
    } else if frame.response.hovered() {
        Color32::from_rgb(0x56, 0x5A, 0x70)
    } else {
        Palette::BORDER_INPUT
    };
    ui.painter()
        .rect_stroke(rect, 8.0, Stroke::new(1.0, border), StrokeKind::Inside);
    edit_resp
}

fn color_row(ui: &mut Ui, color_index: &mut usize) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        // 自动
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), Sense::click());
        let selected = *color_index == 0;
        let painter = ui.painter();
        painter.circle_filled(rect.center(), 9.0, Palette::BG_BTN_MUTED);
        painter.circle_stroke(
            rect.center(),
            9.0,
            Stroke::new(
                1.0,
                if selected {
                    Palette::TEXT
                } else {
                    Palette::BORDER_STRONG
                },
            ),
        );
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "A",
            theme::font_medium(9.0),
            Palette::TEXT_DIM,
        );
        if resp.on_hover_text("自动").clicked() {
            *color_index = 0;
        }
        for (i, color) in theme::AVATAR_COLORS.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), Sense::click());
            let sel = *color_index == i + 1;
            let p = ui.painter();
            if sel {
                p.circle_stroke(r.center(), 10.5, Stroke::new(1.6, Palette::TEXT));
            }
            p.circle_filled(r.center(), 8.0, *color);
            if resp.clicked() {
                *color_index = i + 1;
            }
        }
    });
}
