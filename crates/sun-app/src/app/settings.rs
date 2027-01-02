//! 应用设置窗口。终端外观由终端自己的面板管理。
use super::*;
use egui::{ViewportCommand, ViewportId};

mod themes;

#[cfg(target_os = "macos")]
const DRAG_HEIGHT: f32 = 24.;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Page {
    Themes,
    Lock,
    Shortcuts,
    About,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Themes => "软件主题",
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
        self.settings = Some(page.or(self.settings).unwrap_or(Page::Themes));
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
        #[cfg(target_os = "macos")]
        let builder = builder
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_movable_by_background(false);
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
        let colors = theme::palette(ui.ctx());
        theme::background(ui, self.app_theme);
        #[cfg(target_os = "macos")]
        {
            // 主题延伸到顶边，原生窗口按钮右侧的留白用于拖动。
            let mut drag = ui.max_rect();
            drag.min.x += MAC_TRAFFIC_LIGHTS_W;
            drag.set_height(DRAG_HEIGHT);
            window_drag_area(ui, drag);
        }
        egui::Panel::left("settings_nav")
            .exact_size(176.)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(colors.bg_sidebar)
                    .inner_margin(Margin::symmetric(10, 18)),
            )
            .show(ui, |ui| {
                #[cfg(target_os = "macos")]
                ui.add_space(20.);
                #[cfg(not(target_os = "macos"))]
                {
                    ui.horizontal(|ui| {
                        ui.add_space(10.);
                        ui.label(theme::semibold("设置", 16., colors.text));
                    });
                    ui.add_space(12.);
                }
                for (tab, icon) in [
                    (Page::Themes, icons::palette as fn(&Painter, Rect, Color32)),
                    (Page::Lock, icons::lock),
                    (Page::Shortcuts, icons::grid),
                    (Page::About, icons::sun_icon),
                ] {
                    if nav_button(ui, tab.title(), icon, *page == tab).clicked() {
                        *page = tab;
                    }
                }
            });

        egui::CentralPanel::no_frame().show(ui, |ui| {
            #[cfg(target_os = "macos")]
            ui.add_space(DRAG_HEIGHT);
            egui::ScrollArea::vertical()
                .id_salt(*page)
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    // 宽窗口的左右留白可能超过 Margin 的 i8 范围。
                    let pad = ((ui.available_width() - 620.) * 0.5).floor().max(22.);
                    let bounds = ui.available_rect_before_wrap().shrink2(Vec2::new(pad, 0.));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
                        #[cfg(not(target_os = "macos"))]
                        ui.add_space(24.);
                        ui.set_width(ui.available_width());
                        ui.label(theme::semibold(page.title(), 19., colors.text));
                        ui.add_space(6.);
                        match page {
                            Page::Themes => themes::show(ui, &mut self.app_theme),
                            Page::Lock => self.screen_lock.preferences(ui),
                            Page::Shortcuts => shortcuts_ui(ui),
                            Page::About => about_ui(ui),
                        }
                        ui.add_space(24. - ui.spacing().item_spacing.y);
                    });
                });
        });
    }
}

pub(super) type ShortcutGroup = (&'static str, Vec<(&'static str, String)>);

fn shortcuts_ui(ui: &mut Ui) {
    let colors = theme::palette(ui.ctx());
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
        ui.label(theme::semibold(group, 13., colors.text_dim));
        management::card(ui, |ui| {
            for (title, shortcut) in rows {
                ui.horizontal(|ui| {
                    ui.label(title);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.;
                        for key in shortcut.rsplit('+') {
                            Frame::new()
                                .fill(colors.bg_search)
                                .corner_radius(5.)
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.label(theme::medium(key, 12., colors.text));
                                });
                        }
                    });
                });
            }
        });
    }
}

fn about_ui(ui: &mut Ui) {
    let colors = theme::palette(ui.ctx());
    ui.add_space(8.);
    management::card(ui, |ui| {
        ui.horizontal(|ui| {
            let (tile, _) = ui.allocate_exact_size(Vec2::splat(58.), Sense::hover());
            ui.painter().rect_filled(tile, 12., colors.bg_top);
            icons::sun(
                ui.painter(),
                tile.center(),
                12.,
                theme::SUN_YELLOW,
                theme::SUN_ORANGE,
            );
            ui.vertical(|ui| {
                ui.label(theme::semibold("Sun Shell", 17., colors.text));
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
        ui.label(theme::semibold("字体许可", 13., colors.text));
        management::caption(ui, "Inter");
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

    fn render_at(app: &mut SunApp, size: Vec2, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut output = app.ctx.clone().run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ui| {
                app.app_theme.palette().apply(ui);
                let mut page = app.settings.unwrap();
                app.settings_ui(ui, &mut page);
                app.settings = Some(page);
            },
        );
        output.textures_delta.clear();
        output
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn settings_top_margin_allows_dragging_beside_window_buttons() {
        let mut app = test_app();
        app.open_settings(None);
        let frame = |app: &mut SunApp, events| render_at(app, Vec2::new(680., 440.), events);
        let shapes = frame(&mut app, vec![]).shapes;
        assert!(text_rect(&shapes, "设置").is_none());
        assert!(text_rect(&shapes, Page::Themes.title()).unwrap().top() > DRAG_HEIGHT);

        let start = Pos2::new(340., 16.);
        let mut press = click_at(start);
        press.pop(); // 按住不松开
        frame(&mut app, press);
        let moved = frame(
            &mut app,
            vec![egui::Event::PointerMoved(start + Vec2::new(24., 0.))],
        );
        assert!(moved.viewport_output[&ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::StartDrag));
    }

    #[test]
    fn settings_open_on_themes_without_terminal_controls() {
        let mut app = test_app();
        app.open_settings(None);
        assert_eq!(app.settings, Some(Page::Themes));
        let frame = |app: &mut SunApp, events| render_at(app, Vec2::new(680., 440.), events).shapes;
        let shapes = frame(&mut app, vec![]);
        for label in ["终端", "sun ~ $", "字号", "编程连字", "恢复默认外观"] {
            assert!(text_rect(&shapes, label).is_none());
        }
        for theme in TERM_THEMES {
            assert!(text_rect(&shapes, theme.name).is_none());
        }
        let about = text_rect(&shapes, Page::About.title()).unwrap();
        let shapes = frame(&mut app, click_at(about.center()));
        assert_eq!(app.settings, Some(Page::About));
        assert!(text_rect(&shapes, "内置主题").is_none());
        assert!(text_rect(&shapes, "字体许可").is_some());
        assert!(text_rect(&shapes, "Inter").is_some());
        assert!(text_rect(&shapes, "JetBrains Mono").is_none());
        let themes = text_rect(&shapes, Page::Themes.title()).unwrap();
        assert!(themes.right() < 176.);
        let shapes = frame(&mut app, click_at(themes.center()));
        assert_eq!(app.settings, Some(Page::Themes));
        assert!(text_rect(&shapes, "内置主题").is_some());
    }

    #[test]
    fn hover_previews_only_and_click_applies_without_moving_cards() {
        for size in [
            Vec2::new(680., 440.),
            Vec2::new(864., 600.),
            Vec2::new(864., 440.),
            Vec2::new(1440., 900.),
        ] {
            let mut app = test_app();
            app.open_settings(None);
            app.terminal_theme = 2;
            app.terminal_font_size = 16.;
            let frame = |app: &mut SunApp, events| render_at(app, size, events).shapes;
            let shapes = frame(&mut app, vec![]);
            let heading = text_rect(&shapes, "内置主题").unwrap();
            let note = text_rect(&shapes, "重启后恢复").unwrap();
            assert!(note.bottom() < size.y);
            let cards = |shapes: &[egui::epaint::ClippedShape]| {
                AppTheme::ALL.map(|theme| text_rect(shapes, theme.name()).unwrap())
            };
            let positions = cards(&shapes);
            assert!(positions[3].center().x - positions[0].center().x <= 452.);
            for (theme, label) in AppTheme::ALL.into_iter().zip(positions) {
                assert!(label.top() > heading.bottom() && label.bottom() < note.top());
                assert!(label.left() > 176. && label.right() < size.x);
                let before = app.app_theme;
                let preview = frame(&mut app, vec![egui::Event::PointerMoved(label.center())]);
                assert_eq!(app.app_theme, before);
                assert!(text_rect(&preview, "正在预览").is_some());
                assert!(preview.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Text(t) if t.galley.text() == theme.name()
                        && t.visual_bounding_rect().bottom() < heading.top()
                )));
                let away = frame(&mut app, vec![egui::Event::PointerMoved(Pos2::ZERO)]);
                assert!(text_rect(&away, "当前主题").is_some());
                assert_eq!(app.app_theme, before);
                frame(&mut app, click_at(label.center()));
                let applied = frame(&mut app, vec![]);
                assert_eq!(app.app_theme, theme);
                assert!(text_rect(&applied, "当前主题").is_some());
                assert_eq!(cards(&applied), positions);
                assert_eq!(app.terminal_theme, 2);
                assert_eq!(app.terminal_font_size, 16.);
            }
        }
    }
}
