//! 独立设置窗口与终端抽屉共用应用内的外观状态。
use super::*;
use egui::{ViewportCommand, ViewportId};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Page {
    Terminal,
    Lock,
    Shortcuts,
    About,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Terminal => "终端",
            Self::Lock => "锁屏密码",
            Self::Shortcuts => "键盘快捷键",
            Self::About => "关于 Sun Shell",
        }
    }
}

pub(super) fn viewport() -> ViewportId {
    ViewportId::from_hash_of("settings")
}

impl SunApp {
    pub(super) fn open_settings(&mut self, page: Option<Page>) {
        if self.screen_lock.visible() {
            return;
        }
        if page.is_some_and(|page| page != Page::Lock) {
            self.screen_lock.clear_form();
        }
        if self.settings.is_some() {
            self.ctx
                .send_viewport_cmd_to(viewport(), ViewportCommand::Minimized(false));
            self.ctx
                .send_viewport_cmd_to(viewport(), ViewportCommand::Focus);
        }
        self.settings = Some(page.or(self.settings).unwrap_or(Page::Terminal));
        self.ctx.request_repaint();
    }

    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut page) = self.settings else {
            return;
        };
        let builder = egui::ViewportBuilder::default()
            .with_title("设置 · Sun Shell")
            .with_inner_size([864., 600.])
            .with_min_inner_size([680., 440.]);
        let mut lock = false;
        let close = ctx.show_viewport_immediate(viewport(), builder, |ui, class| {
            if class != egui::ViewportClass::EmbeddedWindow
                && ui.input(|i| i.viewport().close_requested())
            {
                return true;
            }
            let mods = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
            if ui.input_mut(|i| i.consume_key(mods, egui::Key::P)) {
                lock = true;
                return true;
            }
            let popup = egui::Popup::is_any_open(ui.ctx());
            #[cfg(target_os = "macos")]
            self.edit_settings(ui.ctx());
            self.settings_ui(ui, &mut page);
            !popup && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        });
        if lock {
            self.lock_app();
            return;
        }
        if close || (self.settings == Some(Page::Lock) && page != Page::Lock) {
            self.screen_lock.clear_form();
        }
        self.settings = (!close).then_some(page);
        if close {
            ctx.request_repaint();
        }
    }

    fn settings_ui(&mut self, ui: &mut Ui, page: &mut Page) {
        egui::Panel::left("settings_nav")
            .exact_size(176.)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(Palette::BG_SIDEBAR)
                    .inner_margin(Margin::symmetric(10, 18)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(10.);
                    ui.label(theme::semibold("设置", 16., Palette::TEXT));
                });
                ui.add_space(12.);
                for (tab, icon) in [
                    (
                        Page::Terminal,
                        icons::monitor as fn(&Painter, Rect, Color32),
                    ),
                    (Page::Lock, icons::lock),
                    (Page::Shortcuts, icons::grid),
                    (Page::About, icons::sun_icon),
                ] {
                    if nav_button(ui, tab.title(), icon, *page == tab).clicked() {
                        *page = tab;
                    }
                }
            });

        egui::CentralPanel::no_frame()
            .frame(Frame::new().fill(Palette::BG_WINDOW))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(*page)
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        let pad = ((ui.available_width() - 620.) * 0.5).max(22.);
                        Frame::new()
                            .inner_margin(Margin::symmetric(pad as i8, 24))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(theme::semibold(page.title(), 19., Palette::TEXT));
                                ui.add_space(6.);
                                match page {
                                    Page::Terminal => self.terminal_preferences(ui),
                                    Page::Lock => self.screen_lock.preferences(ui),
                                    Page::Shortcuts => shortcuts_ui(ui),
                                    Page::About => about_ui(ui),
                                }
                            });
                    });
            });
    }

    fn terminal_preferences(&mut self, ui: &mut Ui) {
        management::caption(ui, "更改立即应用到所有终端，重启后恢复默认值。");
        ui.add_space(12.);
        let theme = &TERM_THEMES[self.terminal_theme.min(TERM_THEMES.len() - 1)];
        let font = theme::terminal_font(self.terminal_font_size, self.terminal_ligatures);
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 96.), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 10., theme.bg);
        let origin = rect.left_center() + Vec2::new(18., 0.);
        let prompt = painter.text(
            origin,
            Align2::LEFT_BOTTOM,
            "sun ~ $ ",
            font.clone(),
            theme.ansi[2],
        );
        painter.text(
            prompt.right_bottom(),
            Align2::LEFT_BOTTOM,
            "echo 'a => b'",
            font.clone(),
            theme.fg,
        );
        let line = painter.text(
            origin,
            Align2::LEFT_TOP,
            "a => b ",
            font.clone(),
            theme.ansi[4],
        );
        painter.rect_filled(
            Rect::from_min_size(line.right_top(), Vec2::new(font.size * 0.55, line.height())),
            1.,
            theme.cursor,
        );
        ui.add_space(12.);
        management::card(ui, |ui| {
            ui.label(theme::semibold("字体", 13., Palette::TEXT));
            self.font_controls(ui);
        });
        ui.add_space(14.);
        ui.label(theme::semibold("配色主题", 13., Palette::TEXT));
        ui.add_space(4.);
        let columns = if ui.available_width() >= 498. { 3 } else { 2 };
        for (row, themes) in TERM_THEMES.chunks(columns).enumerate() {
            ui.columns(columns, |cells| {
                for (column, (ui, theme)) in cells.iter_mut().zip(themes).enumerate() {
                    let i = row * columns + column;
                    let selected = i == self.terminal_theme;
                    let (rect, response) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 68.), Sense::click());
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, 8., theme.bg);
                    let stroke = if selected {
                        Stroke::new(2., Palette::ACCENT_HOVER)
                    } else {
                        Stroke::new(
                            1.,
                            if response.hovered() {
                                Palette::TEXT_DIM
                            } else {
                                Palette::BORDER_STRONG
                            },
                        )
                    };
                    painter.rect_stroke(rect, 8., stroke, StrokeKind::Inside);
                    painter.text(
                        rect.min + Vec2::new(13., 12.),
                        Align2::LEFT_TOP,
                        theme.name,
                        theme::font_medium(12.5),
                        theme.fg,
                    );
                    for j in 0..6 {
                        painter.circle_filled(
                            rect.min + Vec2::new(18. + j as f32 * 17., 46.),
                            5.,
                            theme.ansi[1 + j],
                        );
                    }
                    if selected {
                        let center = rect.right_bottom() - Vec2::new(19., 20.);
                        painter.circle_filled(center, 8., Palette::ACCENT);
                        painter.line_segment(
                            [center - Vec2::new(4., 0.), center + Vec2::new(-1., 3.)],
                            Stroke::new(1.5, Color32::WHITE),
                        );
                        painter.line_segment(
                            [center + Vec2::new(-1., 3.), center + Vec2::new(4., -3.)],
                            Stroke::new(1.5, Color32::WHITE),
                        );
                    }
                    if response.clicked() {
                        self.terminal_theme = i;
                    }
                }
            });
        }
        ui.add_space(8.);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if small_button(ui, "恢复默认外观", true).clicked() {
                self.terminal_font_size = 14.;
                self.terminal_ligatures = false;
                self.terminal_theme = 0;
            }
        });
    }
}

pub(super) type ShortcutGroup = (&'static str, Vec<(&'static str, String)>);

fn shortcuts_ui(ui: &mut Ui) {
    #[cfg(target_os = "macos")]
    let groups = macos::shortcuts();
    #[cfg(not(target_os = "macos"))]
    let groups: Vec<ShortcutGroup> = vec![(
        "应用",
        vec![
            ("锁定 Sun Shell", "Ctrl+Shift+P".into()),
            ("截图预览", "Ctrl+Shift+S".into()),
            ("全局暂停 MCP", "Ctrl+Shift+Esc".into()),
        ],
    )];
    let modifier = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    let terminal = (
        "终端",
        vec![
            ("复制选区", format!("{modifier}+Shift+C")),
            ("增大字号", format!("{modifier}+=")),
            ("减小字号", format!("{modifier}+-")),
            ("重置字号", format!("{modifier}+0")),
        ],
    );
    for (group, rows) in groups.into_iter().chain([terminal]) {
        ui.add_space(10.);
        ui.label(theme::semibold(group, 13., Palette::TEXT_DIM));
        management::card(ui, |ui| {
            for (title, shortcut) in rows {
                ui.horizontal(|ui| {
                    ui.label(title);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.;
                        for key in shortcut.rsplit('+') {
                            Frame::new()
                                .fill(Palette::BG_SEARCH)
                                .corner_radius(5.)
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.label(theme::medium(key, 12., Palette::TEXT));
                                });
                        }
                    });
                });
            }
        });
    }
}

fn about_ui(ui: &mut Ui) {
    ui.add_space(8.);
    management::card(ui, |ui| {
        ui.horizontal(|ui| {
            let (tile, _) = ui.allocate_exact_size(Vec2::splat(58.), Sense::hover());
            ui.painter().rect_filled(tile, 12., Palette::BG_TOP);
            icons::sun(
                ui.painter(),
                tile.center(),
                12.,
                Palette::YELLOW,
                Palette::ORANGE,
            );
            ui.vertical(|ui| {
                ui.label(theme::semibold("Sun Shell", 17., Palette::TEXT));
                management::caption(
                    ui,
                    concat!(
                        "版本 ",
                        env!("CARGO_PKG_VERSION"),
                        "   ·   ",
                        env!("CARGO_PKG_LICENSE")
                    ),
                );
            });
        });
        ui.separator();
        ui.label("SSH 客户端、本地终端和 SFTP 文件管理");
    });
    ui.add_space(16.);
    management::card(ui, |ui| {
        ui.label(theme::semibold("字体许可", 13., Palette::TEXT));
        management::caption(ui, "Inter 与 JetBrains Mono");
        ui.collapsing("SIL Open Font License 1.1", |ui| {
            ui.add(egui::Label::new(theme::FONT_LICENSE).wrap());
        });
    });
}

#[cfg(test)]
mod tests {
    use super::super::tests::{click_at, test_app, text_rect};
    use super::*;

    #[test]
    fn opening_again_preserves_the_page_and_lock_closes_it() {
        let mut app = test_app();
        app.open_settings(Some(Page::Shortcuts));
        app.open_settings(None);
        assert_eq!(app.settings, Some(Page::Shortcuts));
        app.lock_app();
        assert_eq!(app.settings, None);
    }

    #[test]
    fn settings_preview_changes_the_terminal_and_fits_small_windows() {
        let mut app = test_app();
        let render = |app: &mut SunApp, width, events| {
            let mut output = app.ctx.clone().run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut page = Page::Terminal;
                    app.settings_ui(ui, &mut page);
                },
            );
            output.textures_delta.clear();
            output.shapes
        };
        for width in [680., 864.] {
            let shapes = render(&mut app, width, vec![]);
            for theme in TERM_THEMES {
                let rect = text_rect(&shapes, theme.name).unwrap();
                assert!(rect.left() > 176. && rect.right() < width);
            }
        }
        let shapes = render(&mut app, 864., vec![]);
        let shapes = render(
            &mut app,
            864.,
            click_at(text_rect(&shapes, "Solarized Light").unwrap().center()),
        );
        assert_eq!(TERM_THEMES[app.terminal_theme].name, "Solarized Light");
        let shapes = render(
            &mut app,
            864.,
            click_at(text_rect(&shapes, "编程连字").unwrap().center()),
        );
        assert!(app.terminal_ligatures);
        let reset = text_rect(&shapes, "恢复默认外观").unwrap();
        assert!(reset.bottom() < 600.);
        render(&mut app, 864., click_at(reset.center()));
        assert!(!app.terminal_ligatures);
        assert_eq!(app.terminal_theme, 0);
    }
}
