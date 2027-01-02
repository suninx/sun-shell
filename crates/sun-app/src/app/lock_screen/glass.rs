//! 从无文字的布局轮廓生成毛玻璃底图。纹理不包含主机、窗口数或任何会话内容。
use super::*;
use image::{Rgb, RgbImage};

fn rgb(color: Color32) -> [u8; 3] {
    [color.r(), color.g(), color.b()]
}

fn backdrop(view: View, colors: &theme::Palette) -> egui::ColorImage {
    let bg = colors.bg_window;
    let panel = colors.bg_panel;
    let sidebar = colors.bg_sidebar;
    let card = colors.bg_card;
    let text = colors.text_faint;
    let accent = colors.accent;
    let cyan = colors.cyan;
    let purple = colors.purple;
    let top = theme::lerp_color(bg, panel, 0.6);
    let muted = theme::lerp_color(bg, text, if colors.dark { 0.28 } else { 0.12 });
    let mut image = RgbImage::from_pixel(320, 200, Rgb(rgb(bg)));
    let mut block = |x: u32, y: u32, w: u32, h: u32, rgb| {
        for py in y..(y + h).min(200u32) {
            for px in x..(x + w).min(320u32) {
                image.put_pixel(px, py, Rgb(rgb));
            }
        }
    };
    block(0, 0, 320, 13, rgb(top));
    block(18, 4, 21, 5, rgb(accent));
    block(43, 4, 32, 4, rgb(text));
    match view {
        View::Terminal => {
            for i in 0..13 {
                let y = 19 + i * 12;
                block(6, y, 19, 3, rgb(if i % 3 == 0 { cyan } else { accent }));
                block(27, y, 35 + i * 23 % 88, 3, rgb(text));
                block(6, y + 5, 80 + i * 41 % 165, 3, rgb(muted));
            }
        }
        View::Sftp => {
            for x in [4, 164] {
                block(x, 19, 152, 9, rgb(card));
                for i in 0..14 {
                    block(
                        x + 3,
                        33 + i * 10,
                        5,
                        5,
                        rgb(if i < 4 { accent } else { text }),
                    );
                    block(x + 12, 33 + i * 10, 24 + i * 13 % 39, 4, rgb(text));
                    block(x + 119, 33 + i * 10, 27, 4, rgb(muted));
                }
            }
            block(0, 185, 320, 15, rgb(panel));
        }
        _ => {
            block(0, 13, 48, 187, rgb(sidebar));
            block(4, 20, 40, 9, rgb(card));
            for i in 0..7 {
                block(7, 23 + i * 12, 25, 4, rgb(text));
            }
            block(54, 22, 72, 8, rgb(text));
            block(282, 21, 30, 10, rgb(accent));
            for i in 0..9 {
                let x = 54 + i % 3 * 88;
                let y = 43 + i / 3 * 29;
                block(x, y, 82, 25, rgb(card));
                block(
                    x + 5,
                    y + 7,
                    10,
                    10,
                    [rgb(cyan), rgb(purple), rgb(accent), rgb(accent)][i as usize % 4],
                );
                block(x + 19, y + 8, 33, 3, rgb(text));
                block(x + 19, y + 14, 47, 2, rgb(muted));
            }
        }
    }
    let mut blurred = image::imageops::blur(&image, 3.1);
    let glow = [accent, purple, cyan];
    let strength = if colors.dark { 0.24 } else { 0.10 };
    for (x, y, pixel) in blurred.enumerate_pixels_mut() {
        let (u, v) = (x as f32 / 320., y as f32 / 200.);
        let light = |cx: f32, cy: f32| (-7. * ((u - cx).powi(2) + (v - cy).powi(2))).exp();
        let a = light(0.22, 0.12);
        let b = light(0.81, 0.87);
        let c = light(0.02, 0.93);
        let tint = [
            f32::from(glow[0].r()) * a + f32::from(glow[1].r()) * b + f32::from(glow[2].r()) * c,
            f32::from(glow[0].g()) * a + f32::from(glow[1].g()) * b + f32::from(glow[2].g()) * c,
            f32::from(glow[0].b()) * a + f32::from(glow[1].b()) * b + f32::from(glow[2].b()) * c,
        ];
        for (channel, tint) in pixel.0.iter_mut().zip(tint) {
            *channel = (f32::from(*channel) * (1. - strength) + tint * strength).min(255.) as u8;
        }
    }
    egui::ColorImage::from_rgb([320, 200], blurred.as_raw())
}

pub(super) fn background(ui: &Ui, view: View, colors: &theme::Palette) {
    let key = Id::unique("glass_backdrop")
        .with(match view {
            View::Terminal => 1,
            View::Sftp => 2,
            _ => 0,
        })
        .with((
            colors.bg_window.to_array(),
            colors.bg_panel.to_array(),
            colors.bg_sidebar.to_array(),
            colors.bg_card.to_array(),
            colors.text_faint.to_array(),
            colors.accent.to_array(),
            colors.purple.to_array(),
            colors.cyan.to_array(),
        ));
    let texture = ui
        .ctx()
        .data(|d| d.get_temp::<egui::TextureHandle>(key))
        .unwrap_or_else(|| {
            let handle = ui.ctx().load_texture(
                "glass",
                backdrop(view, colors),
                egui::TextureOptions::LINEAR,
            );
            ui.ctx().data_mut(|d| d.insert_temp(key, handle.clone()));
            handle
        });
    ui.painter().image(
        texture.id(),
        ui.max_rect(),
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
        Color32::WHITE,
    );
}

pub(super) fn panel(ui: &Ui, rect: Rect, title: &str, subtitle: &str, colors: &theme::Palette) {
    let painter = ui.painter();
    let shadow = egui::epaint::Shadow {
        offset: [0, 12],
        blur: 52,
        spread: 2,
        color: Color32::from_black_alpha(if colors.dark { 74 } else { 42 }),
    };
    painter.add(shadow.as_shape(rect, 22.));
    painter.rect_filled(rect, 22., colors.bg_card);
    painter.rect_stroke(
        rect,
        22.,
        Stroke::new(1., colors.border),
        StrokeKind::Inside,
    );
    let center = rect.center_top();
    let badge = Rect::from_center_size(center + Vec2::new(0., 57.), Vec2::splat(58.));
    painter.rect_filled(
        badge,
        18.,
        colors
            .accent
            .gamma_multiply(if colors.dark { 0.24 } else { 0.12 }),
    );
    painter.rect_stroke(
        badge,
        18.,
        Stroke::new(1., colors.accent_hover.gamma_multiply(0.52)),
        StrokeKind::Inside,
    );
    icons::lock(painter, badge.shrink(11.), colors.accent_hover);
    painter.text(
        center + Vec2::new(0., 111.),
        Align2::CENTER_CENTER,
        title,
        theme::font_semibold(21.),
        colors.text,
    );
    painter.text(
        center + Vec2::new(0., 139.),
        Align2::CENTER_CENTER,
        subtitle,
        theme::font_medium(13.),
        colors.text_dim,
    );
}
