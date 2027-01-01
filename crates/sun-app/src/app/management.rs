//! 侧栏管理页共用主机页的工具栏、内容边距和卡片间距。
use super::*;

type Icon = fn(&Painter, Rect, Color32);

pub(super) fn toolbar(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let colors = theme::palette(ui.ctx());
    Frame::new()
        .fill(colors.bg_sidebar)
        .inner_margin(Margin::symmetric(16, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 32.0),
                Layout::left_to_right(Align::Center),
                add,
            );
        });
}

pub(super) fn search(ui: &mut Ui, query: &mut String, hint: &str) {
    let colors = theme::palette(ui.ctx());
    let width = (ui.available_width() * 0.45).min(400.0);
    Frame::new()
        .fill(colors.bg_search)
        .corner_radius(8.0)
        .inner_margin(Margin::symmetric(10, 0))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(width - 20.0, 32.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let (icon, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    icons::search(ui.painter(), icon, colors.text_dim);
                    ui.visuals_mut().weak_text_color = Some(colors.search_placeholder);
                    let show_clear = !query.is_empty();
                    let extra = if show_clear { 32.0 } else { 0.0 };
                    let response = ui.add(
                        egui::TextEdit::singleline(query)
                            .id_salt(hint)
                            .frame(Frame::new())
                            .align(Align2::LEFT_CENTER)
                            .hint_text(hint)
                            .text_color(colors.text)
                            .desired_width(ui.available_width() - extra),
                    );
                    if show_clear && pane_icon_button(ui, icons::close, "清空搜索").clicked() {
                        query.clear();
                        response.request_focus();
                    }
                },
            );
        });
}

pub(super) fn body(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .inner_margin(Margin::symmetric(16, 0))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id)
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.add_space(14.0);
                    add(ui);
                    ui.add_space(16.0);
                });
        });
}

pub(super) fn caption(ui: &mut Ui, text: impl Into<String>) {
    let colors = theme::palette(ui.ctx());
    ui.label(RichText::new(text).size(12.0).color(colors.text_sub));
}

pub(super) fn heading(ui: &mut Ui, title: &str, hint: impl Into<String>) {
    let colors = theme::palette(ui.ctx());
    ui.label(theme::semibold(title, 13.0, colors.text));
    caption(ui, hint);
    ui.add_space(10.0);
}

pub(super) fn empty(
    ui: &mut Ui,
    icon: Icon,
    title: &str,
    hint: &str,
    action: Option<&str>,
) -> bool {
    let colors = theme::palette(ui.ctx());
    ui.add_space(80.0);
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
        ui.painter().rect_filled(rect, 14.0, colors.bg_card);
        icon(ui.painter(), rect.shrink(16.0), colors.text_sub);
        ui.add_space(12.0);
        ui.label(theme::semibold(title, 16.0, colors.text));
        ui.add_space(2.0);
        ui.label(RichText::new(hint).size(12.5).color(colors.text_sub));
        action.is_some_and(|label| {
            ui.add_space(14.0);
            action_button(ui, label, 112.0, 34.0, ActionKind::Primary).clicked()
        })
    })
    .inner
}

fn card_frame(ui: &Ui) -> Frame {
    let colors = theme::palette(ui.ctx());
    Frame::new()
        .fill(colors.bg_card)
        .corner_radius(8.0)
        .inner_margin(Margin::symmetric(14, 12))
}

pub(super) fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    card_frame(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        add(ui);
    });
}

pub(super) fn grid<T>(ui: &mut Ui, items: &[T], mut add: impl FnMut(&mut Ui, &T)) {
    let gap = 12.0;
    let cols = (((ui.available_width() + gap) / (340.0 + gap)).floor() as usize).clamp(1, 4);
    ui.spacing_mut().item_spacing = Vec2::splat(gap);
    for row in items.chunks(cols) {
        ui.columns(cols, |columns| {
            for (ui, item) in columns.iter_mut().zip(row) {
                add(ui, item);
            }
        });
    }
}

/// 优先为右侧操作留出空间，长名称和副标题省略后可悬停查看全文。
pub(super) fn entry(
    ui: &mut Ui,
    icon: Icon,
    color: Color32,
    title: &str,
    subtitle: RichText,
    fingerprint: Option<&str>,
    actions: impl FnOnce(&mut Ui),
) {
    let colors = theme::palette(ui.ctx());
    let mut frame = card_frame(ui).begin(ui);
    let content = &mut frame.content_ui;
    content.set_width(content.available_width());
    content.spacing_mut().item_spacing = Vec2::splat(8.0);
    content.allocate_ui_with_layout(
        Vec2::new(content.available_width(), 36.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            let (tile, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
            ui.painter().rect_filled(tile, 8.0, color);
            icon(ui.painter(), tile.shrink(8.0), Color32::WHITE);
            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                actions(ui);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(egui::Label::new(theme::semibold(title, 13.0, colors.text)).truncate());
                    ui.add(egui::Label::new(subtitle).truncate());
                });
            });
        },
    );
    if let Some(value) = fingerprint {
        // 一行容纳完整 SHA256 指纹，窄卡片上略微缩小字号。
        let size = if content.available_width() < 316.0 {
            10.0
        } else {
            10.5
        };
        content.add(
            egui::Label::new(
                RichText::new(value)
                    .font(FontId::monospace(size))
                    .color(colors.text_dim),
            )
            .truncate(),
        );
    }
    let rect = frame.frame.outer_rect(content.min_rect());
    let hover = theme::anim(ui, "entry", ui.rect_contains_pointer(rect));
    frame.frame.fill = theme::lerp_color(colors.bg_card, colors.bg_card_hover, hover);
    frame.end(ui);
}

pub(super) fn dialog(ui: &Ui, id: &'static str) -> egui::Modal {
    egui::Modal::new(Id::unique(id)).frame(Frame::window(ui.style()))
}

pub(super) fn dialog_title(ui: &mut Ui, icon: Icon, title: &str) {
    let colors = theme::palette(ui.ctx());
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
        icon(ui.painter(), r.shrink(4.0), colors.accent_hover);
        ui.label(theme::semibold(title, 16.5, colors.text));
    });
    ui.add_space(4.0);
}

pub(super) fn dialog_actions(ui: &mut Ui, label: &str, enabled: bool) -> (bool, bool) {
    ui.add_space(10.0);
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 34.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            let kind = if enabled {
                ActionKind::Primary
            } else {
                ActionKind::Disabled
            };
            let confirm = action_button(ui, label, 104.0, 34.0, kind).clicked() && enabled;
            let cancel = action_button(ui, "取消", 80.0, 34.0, ActionKind::Outline).clicked();
            (confirm, cancel)
        },
    )
    .inner
}

#[cfg(test)]
mod tests {
    use super::super::tests::{click_at, render, render_at, test_app, text_rect};
    use super::*;

    const SIZES: [Vec2; 2] = [Vec2::new(980., 640.), Vec2::new(1280., 820.)];

    #[test]
    fn management_toolbars_fill_the_panel_and_empty_states_are_centered() {
        let mut app = test_app();
        let colors = theme::palette(&app.ctx);
        app.keys.cache = Some(Ok(Vec::new()));
        app.known_hosts_cache = Some(ssh::hosts::HostFile::load(
            app.store.path().with_extension("hosts"),
        ));
        for (page, title) in [
            (View::Keychain, "还没有 SSH 密钥"),
            (View::KnownHosts, "还没有已知主机记录"),
            (View::PortForwarding, "尚未连接 SSH 终端"),
            (View::Snippets, "还没有代码片段"),
            (View::Logs, "暂无日志"),
        ] {
            app.view = page;
            for size in SIZES {
                let shapes = render_at(&mut app, size, vec![]);
                assert!(
                    shapes.iter().any(|s| matches!(&s.shape,
                        egui::Shape::Rect(r) if r.fill == colors.bg_sidebar
                        && (r.rect.left() - SIDEBAR_W).abs() < 1.
                        && (r.rect.top() - TOP_BAR_H).abs() < 1.
                        && (r.rect.right() - size.x).abs() < 1.
                        && r.rect.height() >= 48.
                    )),
                    "{title} {size:?}"
                );
                let text = text_rect(&shapes, title).unwrap();
                assert!((text.center().x - (SIDEBAR_W + size.x) / 2.).abs() < 4.);
                assert!(text.top() > 180. && text.bottom() < size.y);
            }
        }
    }

    #[test]
    fn empty_state_actions_open_hosts_and_snippet_editor() {
        let mut app = test_app();
        app.view = View::PortForwarding;
        let shapes = render(&mut app, vec![]);
        render(
            &mut app,
            click_at(text_rect(&shapes, "前往主机").unwrap().center()),
        );
        assert!(app.view == View::Hosts);
        app.view = View::Snippets;
        let shapes = render(&mut app, vec![]);
        render(
            &mut app,
            click_at(text_rect(&shapes, "新建片段").unwrap().center()),
        );
        let shapes = render(&mut app, vec![]);
        assert!(text_rect(&shapes, "保存片段").is_some());
        render(
            &mut app,
            click_at(text_rect(&shapes, "取消").unwrap().center()),
        );
        assert!(text_rect(&render(&mut app, vec![]), "还没有代码片段").is_some());
    }

    #[test]
    fn key_grid_preserves_the_fingerprint_and_link_menu_for_long_names() {
        let mut app = test_app();
        app.view = View::Keychain;
        let fingerprint = format!("SHA256:{}", "a".repeat(43));
        app.keys.cache = Some(Ok((0..3)
            .map(|i| ssh::keys::Identity {
                name: format!("key-{i}-{}", "密钥".repeat(20)),
                private: Some(format!("demo-{i}").into()),
                public: "ssh-ed25519 example".into(),
                fingerprint: fingerprint.clone(),
            })
            .collect()));
        for size in SIZES {
            let shapes = render_at(&mut app, size, vec![]);
            let title = text_rect(&shapes, "key-0-").unwrap();
            let copy = text_rect(&shapes, "复制公钥").unwrap();
            let link = text_rect(&shapes, "关联主机").unwrap();
            let next = text_rect(&shapes, "key-1-").unwrap();
            let last = text_rect(&shapes, "key-2-").unwrap();
            assert!(shapes.iter().all(|s| !matches!(&s.shape, egui::Shape::Text(t)
                if t.galley.text() == "关联主机" && t.visual_bounding_rect().right() > size.x - 16.)));
            assert!(
                title.right() < copy.left()
                    && copy.right() < link.left()
                    && link.right() < next.left()
            );
            assert_eq!(last.top() > title.bottom(), size.x == 980.);
            assert!(shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t)
                if t.galley.text() == fingerprint && !t.galley.elided)));
        }
        let shapes = render(&mut app, vec![]);
        render(
            &mut app,
            click_at(text_rect(&shapes, "关联主机").unwrap().center()),
        );
        let menu = render(&mut app, vec![]);
        render(
            &mut app,
            click_at(text_rect(&menu, "新建主机").unwrap().center()),
        );
        assert!(app.view == View::Hosts);
        assert_eq!(app.editor.unwrap().key_path, "demo-0");
    }

    #[test]
    fn filtered_host_confirmation_targets_the_original_record() {
        let mut app = test_app();
        let path = app.store.path().with_extension("known_hosts");
        let key =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f";
        let first = format!("first {key}\n# comment\n");
        std::fs::write(&path, format!("{first}second,alias {key}\n")).unwrap();
        app.view = View::KnownHosts;
        app.host_search = "alias".into();
        app.known_hosts_cache = Some(ssh::hosts::HostFile::load(path.clone()));
        let shapes = render(&mut app, vec![]);
        assert!(text_rect(&shapes, "second,alias").is_some());
        assert!(text_rect(&shapes, "first").is_none());
        let copy = text_rect(&shapes, "复制指纹").unwrap();
        render(&mut app, click_at(copy.right_center() + Vec2::new(28., 0.)));
        assert_eq!(app.host_remove, Some(1));
        let prompt = render(&mut app, vec![]);
        assert!(text_rect(&prompt, "第 3 行").is_some());
        let confirm = text_rect(&prompt, "确认移除").unwrap();
        render(&mut app, click_at(confirm.center()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn event_columns_align_and_unmatched_filters_can_be_reset() {
        let mut app = test_app();
        app.view = View::Logs;
        let event = SessionEvent::Error("timeout".into());
        for host in ["short.test".to_string(), "long.".repeat(30)] {
            app.logs
                .connection(&Profile::new("test", host, "demo"), &event, false);
        }
        for size in SIZES {
            let shapes = render_at(&mut app, size, vec![]);
            let short = text_rect(&shapes, "short.test").unwrap();
            let long = text_rect(&shapes, "long.").unwrap();
            let action = text_rect(&shapes, "SSH 连接").unwrap();
            assert!((short.left() - long.left()).abs() < 3. && long.right() < action.left());
            assert!(text_rect(&shapes, "请求超时").unwrap().right() < size.x - 16.);
        }
        let shapes = render(&mut app, vec![]);
        render(
            &mut app,
            click_at(text_rect(&shapes, "成功").unwrap().center()),
        );
        let shapes = render(&mut app, vec![]);
        render(
            &mut app,
            click_at(text_rect(&shapes, "重置筛选").unwrap().center()),
        );
        assert!(text_rect(&render(&mut app, vec![]), "short.test").is_some());
    }
}
