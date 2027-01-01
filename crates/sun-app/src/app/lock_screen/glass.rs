//! 从无文字的布局轮廓生成毛玻璃底图。纹理不包含主机、窗口数或任何会话内容。
use super::*;
use image::{Rgb, RgbImage};

fn backdrop(view: View) -> egui::ColorImage {
    let mut image = RgbImage::from_pixel(320, 200, Rgb([19, 22, 40]));
    let mut block = |x: u32, y: u32, w: u32, h: u32, rgb| {
        for py in y..(y + h).min(200u32) {
            for px in x..(x + w).min(320u32) {
                image.put_pixel(px, py, Rgb(rgb));
            }
        }
    };
    let text = [95, 108, 146];
    let blue = [67, 109, 225];
    let teal = [27, 168, 172];
    let purple = [127, 99, 205];
    block(0, 0, 320, 13, [38, 42, 68]);
    block(18, 4, 21, 5, blue);
    block(43, 4, 32, 4, text);
    match view {
        View::Terminal => {
            for i in 0..13 {
                let y = 19 + i * 12;
                block(6, y, 19, 3, if i % 3 == 0 { teal } else { blue });
                block(27, y, 35 + i * 23 % 88, 3, text);
                block(6, y + 5, 80 + i * 41 % 165, 3, text);
            }
        }
        View::Sftp => {
            for x in [4, 164] {
                block(x, 19, 152, 9, [55, 60, 91]);
                for i in 0..14 {
                    block(x + 3, 33 + i * 10, 5, 5, if i < 4 { blue } else { text });
                    block(x + 12, 33 + i * 10, 24 + i * 13 % 39, 4, text);
                    block(x + 119, 33 + i * 10, 27, 4, text);
                }
            }
            block(0, 185, 320, 15, [48, 53, 81]);
        }
        _ => {
            block(0, 13, 48, 187, [43, 47, 72]);
            block(4, 20, 40, 9, [72, 82, 118]);
            for i in 0..7 {
                block(7, 23 + i * 12, 25, 4, text);
            }
            block(54, 22, 72, 8, text);
            block(282, 21, 30, 10, blue);
            for i in 0..9 {
                let x = 54 + i % 3 * 88;
                let y = 43 + i / 3 * 29;
                block(x, y, 82, 25, [44, 49, 76]);
                block(
                    x + 5,
                    y + 7,
                    10,
                    10,
                    [teal, purple, blue, blue][i as usize % 4],
                );
                block(x + 19, y + 8, 33, 3, text);
                block(x + 19, y + 14, 47, 2, text);
            }
        }
    }
    let mut blurred = image::imageops::blur(&image, 3.1);
    for (x, y, pixel) in blurred.enumerate_pixels_mut() {
        let (u, v) = (x as f32 / 320., y as f32 / 200.);
        let light = |cx: f32, cy: f32| (-7. * ((u - cx).powi(2) + (v - cy).powi(2))).exp();
        let a = light(0.22, 0.12);
        let b = light(0.81, 0.87);
        let c = light(0.02, 0.93);
        let tint = [
            11. * a + 31. * b,
            37. * a + 14. * b + 22. * c,
            85. * a + 70. * b + 32. * c,
        ];
        for (channel, tint) in pixel.0.iter_mut().zip(tint) {
            *channel = (f32::from(*channel) * 0.77 + tint) as u8;
        }
    }
    egui::ColorImage::from_rgb([320, 200], blurred.as_raw())
}

pub(super) fn background(ui: &Ui, view: View) {
    let key = Id::unique("glass_backdrop").with(match view {
        View::Terminal => 1,
        View::Sftp => 2,
        _ => 0,
    });
    let texture = ui
        .ctx()
        .data(|d| d.get_temp::<egui::TextureHandle>(key))
        .unwrap_or_else(|| {
            let handle =
                ui.ctx()
                    .load_texture("glass", backdrop(view), egui::TextureOptions::LINEAR);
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

pub(super) fn panel(ui: &Ui, rect: Rect, title: &str, subtitle: &str) {
    let painter = ui.painter();
    let shadow = egui::epaint::Shadow {
        offset: [0, 12],
        blur: 52,
        spread: 2,
        color: Color32::from_black_alpha(74),
    };
    painter.add(shadow.as_shape(rect, 22.));
    painter.rect_filled(rect, 22., Color32::from_rgba_unmultiplied(43, 50, 78, 203));
    painter.rect_stroke(
        rect,
        22.,
        Stroke::new(1., Color32::from_white_alpha(48)),
        StrokeKind::Inside,
    );
    let center = rect.center_top();
    let badge = Rect::from_center_size(center + Vec2::new(0., 57.), Vec2::splat(58.));
    painter.rect_filled(
        badge,
        18.,
        Color32::from_rgba_unmultiplied(85, 137, 255, 41),
    );
    painter.rect_stroke(
        badge,
        18.,
        Stroke::new(1., Color32::from_rgba_unmultiplied(127, 176, 255, 70)),
        StrokeKind::Inside,
    );
    icons::lock(painter, badge.shrink(11.), Color32::from_rgb(164, 199, 255));
    painter.text(
        center + Vec2::new(0., 111.),
        Align2::CENTER_CENTER,
        title,
        theme::font_semibold(21.),
        theme::LOCK_SCREEN.text,
    );
    painter.text(
        center + Vec2::new(0., 139.),
        Align2::CENTER_CENTER,
        subtitle,
        theme::font_medium(13.),
        Color32::from_rgb(188, 196, 218),
    );
}
