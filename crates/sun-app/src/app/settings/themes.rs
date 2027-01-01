//! 主题预览只绘制示意图，不读取主机、分组或会话内容。
use super::*;

pub(super) fn show(ui: &mut Ui, current: &mut AppTheme) {
    let colors = theme::palette(ui.ctx());
    let width = ui.available_width();
    let scale = (width / 620.)
        .min((ui.ctx().viewport_rect().height() - 280.) / 236.)
        .clamp(0.68, 1.);
    ui.add_space(6. * scale);
    let (preview, _) = ui.allocate_exact_size(Vec2::new(width, 236. * scale), Sense::hover());
    ui.add_space(18. * scale);

    let mut hovered = None;
    management::card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(theme::semibold("内置主题", 14., colors.text));
            management::caption(ui, "悬停预览，点击应用");
        });
        ui.columns(AppTheme::ALL.len(), |columns| {
            for (column, theme) in columns.iter_mut().zip(AppTheme::ALL) {
                let response = tile(column, theme, *current == theme, 36. + 72. * scale);
                if response.hovered() {
                    hovered = Some(theme);
                }
                if response.clicked() && theme != *current {
                    *current = theme;
                    column.ctx().request_repaint_of(ViewportId::ROOT);
                }
            }
        });
    });
    ui.add_space(4.);
    management::caption(
        ui,
        format!("重启后恢复默认主题「{}」。", AppTheme::default().name()),
    );

    // 等卡片响应确定后再绘制，悬停不会改变其他窗口的调色板。
    let sample = hovered.unwrap_or(*current);
    let window = Rect::from_min_size(preview.min, Vec2::new(388., 236.) * scale);
    host_preview(ui.painter(), window, sample);
    let center = Pos2::new((window.right() + preview.right()) * 0.5, preview.center().y);
    let painter = ui.painter();
    painter.text(
        center - Vec2::new(0., 38.),
        Align2::CENTER_CENTER,
        if sample == *current {
            "当前主题"
        } else {
            "正在预览"
        },
        theme::font_medium(12.5),
        colors.text_sub,
    );
    painter.text(
        center - Vec2::new(0., 7.),
        Align2::CENTER_CENTER,
        sample.name(),
        theme::font_semibold(20.),
        colors.text,
    );
    let p = sample.palette();
    for (i, color) in [p.bg_window, p.bg_search, p.selected, p.accent, p.text]
        .into_iter()
        .enumerate()
    {
        let dot = center + Vec2::new((i as f32 - 2.) * 25., 32.);
        painter.circle_filled(dot, 10., color);
        painter.circle_stroke(dot, 10., Stroke::new(1., colors.overlay(46)));
    }
}

fn tile(ui: &mut Ui, theme: AppTheme, selected: bool, height: f32) -> Response {
    let colors = theme::palette(ui.ctx());
    let sample = theme.palette();
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::RadioButton,
            ui.is_enabled(),
            selected,
            theme.name(),
        )
    });
    let painter = ui.painter();
    theme::paint_background(painter, rect, 8., theme);
    let mark = rect.lerp_inside([0.5, 0.4]);
    let sun = sample.text_dim.gamma_multiply(0.62);
    icons::sun(painter, mark, height * 0.095, sun, sun);
    painter.text(
        rect.lerp_inside([0.5, 0.79]),
        Align2::CENTER_CENTER,
        theme.name(),
        theme::font_medium(12.5),
        sample.text,
    );
    let border = if selected {
        Stroke::new(2., colors.focus)
    } else if response.hovered() || response.has_focus() {
        Stroke::new(1.5, colors.accent_hover)
    } else {
        Stroke::new(1., colors.overlay(36))
    };
    painter.rect_stroke(rect, 8., border, StrokeKind::Inside);
    if selected {
        let c = rect.right_top() + Vec2::new(-15., 15.);
        painter.circle_filled(c, 9., colors.accent);
        painter.add(egui::Shape::line(
            vec![
                c - Vec2::new(4., 0.),
                c + Vec2::new(-1., 3.),
                c + Vec2::new(4., -3.),
            ],
            Stroke::new(1.7, Color32::WHITE),
        ));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// 按相同的比例绘制顶栏、侧栏和主机卡片，用短线代替文字。
fn host_preview(painter: &Painter, rect: Rect, theme: AppTheme) {
    let p = theme.palette();
    let scale = rect.width() / 388.;
    let area = |x, y, w, h| {
        Rect::from_min_size(rect.min + Vec2::new(x, y) * scale, Vec2::new(w, h) * scale)
    };
    let block = |x, y, w, h, fill| painter.rect_filled(area(x, y, w, h), 4. * scale, fill);
    let ink = p.overlay(112);
    let muted = p.overlay(55);
    let shadow = egui::epaint::Shadow {
        offset: [0, 5],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(36),
    };
    painter.add(shadow.as_shape(rect, 10.));
    theme::paint_background(painter, rect, 10., theme);
    painter.rect_filled(
        area(0., 0., 388., 24.),
        egui::CornerRadius {
            nw: 10,
            ne: 10,
            ..Default::default()
        },
        p.bg_top,
    );
    for (i, color) in [p.red, p.amber, p.green].into_iter().enumerate() {
        painter.circle_filled(
            area(12. + 9. * i as f32, 12., 0., 0.).min,
            2.7 * scale,
            color,
        );
    }
    block(46., 5., 40., 14., p.selected);
    for (x, w) in [(53., 26.), (96., 23.), (132., 30.)] {
        block(x, 10., w, 4., ink);
    }

    painter.rect_filled(
        area(0., 24., 76., 212.),
        egui::CornerRadius {
            sw: 10,
            ..Default::default()
        },
        p.bg_sidebar,
    );
    block(5., 31., 66., 17., p.selected);
    for (i, width) in [26., 20., 35., 32., 25., 20., 24.].into_iter().enumerate() {
        let y = 36. + 21. * i as f32;
        block(11., y, 7., 7., ink);
        block(24., y + 1.5, width, 4., if i == 0 { ink } else { muted });
    }
    block(11., 217., 7., 7., muted);
    block(24., 218.5, 22., 4., muted);

    block(87., 33., 290., 17., p.bg_search);
    block(95., 40., 81., 3., muted);
    block(339., 36., 35., 11., p.selected);
    block(87., 57., 54., 12., p.selected);
    block(147., 57., 35., 12., p.bg_btn_muted);
    icons::plus(painter, area(364., 57., 12., 12.), p.text_dim);
    block(87., 82., 21., 4., ink);
    block(87., 137., 21., 4., ink);
    let avatars = theme::AVATAR_COLORS;
    for (i, color) in [
        p.accent, p.accent, avatars[4], avatars[1], avatars[0], avatars[2],
    ]
    .into_iter()
    .enumerate()
    {
        let x = 87. + (i % 2) as f32 * 149.;
        let y = [93., 148., 188.][i / 2];
        block(x, y, 141., 33., p.bg_card);
        let avatar = area(x + 8., y + 7., 19., 19.);
        painter.rect_filled(avatar, 5. * scale, color);
        if i < 2 {
            icons::folder(painter, avatar.shrink(4. * scale), Color32::WHITE);
        }
        block(x + 35., y + 10., [50., 37., 62.][i % 3], 4., ink);
        block(x + 35., y + 19., 28., 3., muted);
    }
    painter.rect_stroke(
        rect,
        10.,
        Stroke::new(1., p.overlay(50)),
        StrokeKind::Inside,
    );
}
