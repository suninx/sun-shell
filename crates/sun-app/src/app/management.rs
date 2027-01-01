//! 侧栏管理页共用主机页的工具栏、内容边距和卡片间距。
use super::*;

type Icon = fn(&Painter, Rect, Color32);

pub(super) fn toolbar(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(Palette::BG_SIDEBAR)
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
    ui.label(RichText::new(text).size(12.0).color(Palette::TEXT_SUB));
}

pub(super) fn heading(ui: &mut Ui, title: &str, hint: impl Into<String>) {
    ui.label(theme::semibold(title, 13.0, Palette::TEXT));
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
    ui.add_space(80.0);
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
        ui.painter().rect_filled(rect, 14.0, Palette::BG_CARD);
        icon(ui.painter(), rect.shrink(16.0), Palette::TEXT_SUB);
        ui.add_space(12.0);
        ui.label(theme::semibold(title, 16.0, Palette::TEXT));
        ui.add_space(2.0);
        ui.label(RichText::new(hint).size(12.5).color(Palette::TEXT_SUB));
        action.is_some_and(|label| {
            ui.add_space(14.0);
            action_button(ui, label, 112.0, 34.0, ActionKind::Primary).clicked()
        })
    })
    .inner
}

fn card_frame() -> Frame {
    Frame::new()
        .fill(Palette::BG_CARD)
        .corner_radius(8.0)
        .inner_margin(Margin::symmetric(14, 12))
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
    let mut frame = card_frame().begin(ui);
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
                    ui.add(
                        egui::Label::new(theme::semibold(title, 13.0, Palette::TEXT)).truncate(),
                    );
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
                    .color(Palette::TEXT_DIM),
            )
            .truncate(),
        );
    }
    let rect = frame.frame.outer_rect(content.min_rect());
    let hover = theme::anim(ui, "entry", ui.rect_contains_pointer(rect));
    frame.frame.fill = theme::lerp_color(Palette::BG_CARD, Palette::BG_CARD_HOVER, hover);
    frame.end(ui);
}

pub(super) fn dialog(ui: &Ui, id: &'static str) -> egui::Modal {
    egui::Modal::new(Id::unique(id)).frame(Frame::window(ui.style()))
}

pub(super) fn dialog_title(ui: &mut Ui, icon: Icon, title: &str) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
        icon(ui.painter(), r.shrink(4.0), Palette::ACCENT_HOVER);
        ui.label(theme::semibold(title, 16.5, Palette::TEXT));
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
}
