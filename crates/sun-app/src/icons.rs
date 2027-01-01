//! 手绘矢量图标（用 egui Painter 直接绘制，无位图资源依赖）。

use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2};

pub fn pencil(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.16);
    // 笔杆：从左下到右上的斜线
    let a = Pos2::new(r.min.x + 1.5, r.max.y - 1.5);
    let b = Pos2::new(r.max.x - 2.5, r.min.y + 1.5);
    painter.line_segment([a, b], Stroke::new(2.0, color));
    // 笔尖
    painter.line_segment([a, Pos2::new(a.x + 4.0, a.y)], Stroke::new(2.0, color));
}

pub fn trash(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.18);
    let stroke = Stroke::new(1.4, color);
    // 盖子
    painter.line_segment(
        [
            Pos2::new(r.min.x + 1.0, r.min.y + r.height() * 0.22),
            Pos2::new(r.max.x - 1.0, r.min.y + r.height() * 0.22),
        ],
        stroke,
    );
    // 提手
    painter.line_segment(
        [
            Pos2::new(r.center().x - r.width() * 0.18, r.min.y + r.height() * 0.22),
            Pos2::new(r.center().x - r.width() * 0.18, r.min.y + r.height() * 0.08),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.center().x + r.width() * 0.18, r.min.y + r.height() * 0.22),
            Pos2::new(r.center().x + r.width() * 0.18, r.min.y + r.height() * 0.08),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.center().x - r.width() * 0.18, r.min.y + r.height() * 0.08),
            Pos2::new(r.center().x + r.width() * 0.18, r.min.y + r.height() * 0.08),
        ],
        stroke,
    );
    // 桶身
    let body = Rect::from_min_max(
        Pos2::new(r.min.x + r.width() * 0.18, r.min.y + r.height() * 0.3),
        Pos2::new(r.max.x - r.width() * 0.18, r.max.y),
    );
    painter.rect_stroke(body, 1.5, stroke, eframe::egui::StrokeKind::Inside);
}

pub fn refresh(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let radius = rect.width() * 0.3;
    let stroke = Stroke::new(1.5, color);
    // 近似圆弧：用多段线画 300° 圆弧
    let mut pts = Vec::new();
    let start = -0.35 * std::f32::consts::TAU;
    for i in 0..=20 {
        let t = start + (i as f32 / 20.0) * 0.82 * std::f32::consts::TAU;
        pts.push(Pos2::new(c.x + radius * t.cos(), c.y + radius * t.sin()));
    }
    painter.add(Shape::line(pts.clone(), stroke));
    // 箭头
    let end = *pts.last().unwrap();
    let prev = pts[pts.len() - 2];
    let dir = (end - prev).normalized();
    let normal = Vec2::new(-dir.y, dir.x);
    let s = 3.2;
    painter.line_segment([end, end - dir * s + normal * s * 0.8], stroke);
    painter.line_segment([end, end - dir * s - normal * s * 0.8], stroke);
}

/// 向上的箭头（返回上一级）。
pub fn arrow_up(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = rect.width() * 0.26;
    let stroke = Stroke::new(1.6, color);
    painter.line_segment([Pos2::new(c.x, c.y + s), Pos2::new(c.x, c.y - s)], stroke);
    painter.line_segment(
        [
            Pos2::new(c.x - s * 0.8, c.y - s * 0.2),
            Pos2::new(c.x, c.y - s),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(c.x + s * 0.8, c.y - s * 0.2),
            Pos2::new(c.x, c.y - s),
        ],
        stroke,
    );
}

/// 向左的箭头（返回）。
pub fn arrow_left(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = rect.width() * 0.28;
    let stroke = Stroke::new(1.6, color);
    painter.line_segment([Pos2::new(c.x + s, c.y), Pos2::new(c.x - s, c.y)], stroke);
    painter.line_segment(
        [
            Pos2::new(c.x - s * 0.2, c.y - s * 0.8),
            Pos2::new(c.x - s, c.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(c.x - s * 0.2, c.y + s * 0.8),
            Pos2::new(c.x - s, c.y),
        ],
        stroke,
    );
}

/// 搜索放大镜。
pub fn search(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.12);
    let radius = r.width() * 0.34;
    let center = Pos2::new(r.min.x + radius, r.min.y + radius);
    let stroke = Stroke::new(1.5, color);
    painter.circle_stroke(center, radius, stroke);
    let handle_start = center + Vec2::splat(radius * 0.72);
    let handle_end = Pos2::new(r.max.x, r.max.y);
    painter.line_segment([handle_start, handle_end], stroke);
}

/// 向下的箭头（下载）。
/// 太阳 logo：中心圆 + 光芒。
pub fn sun(painter: &Painter, center: Pos2, radius: f32, core: Color32, ray: Color32) {
    for i in 0..8 {
        let angle = i as f32 * std::f32::consts::FRAC_PI_4;
        let inner = radius * 1.25;
        let outer = radius * 1.62;
        let (sin, cos) = angle.sin_cos();
        painter.line_segment(
            [
                Pos2::new(center.x + cos * inner, center.y + sin * inner),
                Pos2::new(center.x + cos * outer, center.y + sin * outer),
            ],
            Stroke::new(radius * 0.16, ray),
        );
    }
    painter.circle_filled(center, radius, core);
}

/// 折叠箭头（向下）。
pub fn chevron_down(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = rect.width() * 0.24;
    let stroke = Stroke::new(1.7, color);
    painter.line_segment(
        [
            Pos2::new(c.x - s, c.y - s * 0.45),
            Pos2::new(c.x, c.y + s * 0.55),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(c.x, c.y + s * 0.55),
            Pos2::new(c.x + s, c.y - s * 0.45),
        ],
        stroke,
    );
}

/// 加号。
pub fn plus(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = rect.width() * 0.30;
    let stroke = Stroke::new(1.8, color);
    painter.line_segment([Pos2::new(c.x - s, c.y), Pos2::new(c.x + s, c.y)], stroke);
    painter.line_segment([Pos2::new(c.x, c.y - s), Pos2::new(c.x, c.y + s)], stroke);
}

/// 服务器（主机）图标：两层机架。
pub fn hosts(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.08);
    let stroke = Stroke::new(1.5, color);
    let h = r.height() * 0.38;
    let top = Rect::from_min_size(r.min, Vec2::new(r.width(), h));
    let bottom = Rect::from_min_size(Pos2::new(r.min.x, r.max.y - h), Vec2::new(r.width(), h));
    painter.rect_stroke(top, 2.5, stroke, eframe::egui::StrokeKind::Inside);
    painter.rect_stroke(bottom, 2.5, stroke, eframe::egui::StrokeKind::Inside);
    painter.circle_filled(Pos2::new(top.min.x + 3.4, top.center().y), 1.0, color);
    painter.circle_filled(Pos2::new(bottom.min.x + 3.4, bottom.center().y), 1.0, color);
    painter.line_segment(
        [
            Pos2::new(top.center().x - 0.5, top.center().y),
            Pos2::new(top.max.x - 3.0, top.center().y),
        ],
        Stroke::new(1.2, color),
    );
    painter.line_segment(
        [
            Pos2::new(bottom.center().x - 0.5, bottom.center().y),
            Pos2::new(bottom.max.x - 3.0, bottom.center().y),
        ],
        Stroke::new(1.2, color),
    );
}

/// 网格（工作区）图标：四个小方块。
pub fn grid(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.14);
    let gap = r.width() * 0.12;
    let s = (r.width() - gap) / 2.0;
    let stroke = Stroke::new(1.5, color);
    for (dx, dy) in [
        (0.0, 0.0),
        (s + gap, 0.0),
        (0.0, s + gap),
        (s + gap, s + gap),
    ] {
        let cell = Rect::from_min_size(Pos2::new(r.min.x + dx, r.min.y + dy), Vec2::splat(s));
        painter.rect_stroke(cell, 2.0, stroke, eframe::egui::StrokeKind::Inside);
    }
}

/// 密钥图标。
pub fn key(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.08);
    let stroke = Stroke::new(1.5, color);
    let head = Pos2::new(r.min.x + r.width() * 0.28, r.center().y);
    let radius = r.height() * 0.22;
    painter.circle_stroke(head, radius, stroke);
    let start = Pos2::new(head.x + radius, head.y);
    painter.line_segment([start, Pos2::new(r.max.x, head.y)], stroke);
    painter.line_segment(
        [
            Pos2::new(r.max.x - 4.0, head.y),
            Pos2::new(r.max.x - 4.0, head.y + 3.4),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.max.x - 1.2, head.y),
            Pos2::new(r.max.x - 1.2, head.y + 4.4),
        ],
        stroke,
    );
}

/// 端口转发图标：一来一回两个箭头。
pub fn port_forward(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.1);
    let stroke = Stroke::new(1.5, color);
    let y1 = r.min.y + r.height() * 0.28;
    let y2 = r.max.y - r.height() * 0.28;
    painter.line_segment(
        [Pos2::new(r.min.x, y1), Pos2::new(r.max.x - 2.0, y1)],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.max.x - 4.5, y1 - 2.6),
            Pos2::new(r.max.x - 1.5, y1),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.max.x - 4.5, y1 + 2.6),
            Pos2::new(r.max.x - 1.5, y1),
        ],
        stroke,
    );
    painter.line_segment(
        [Pos2::new(r.max.x, y2), Pos2::new(r.min.x + 2.0, y2)],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.min.x + 4.5, y2 - 2.6),
            Pos2::new(r.min.x + 1.5, y2),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.min.x + 4.5, y2 + 2.6),
            Pos2::new(r.min.x + 1.5, y2),
        ],
        stroke,
    );
}

/// 代码片段图标：`</>`。
pub fn snippets(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.1);
    let stroke = Stroke::new(1.5, color);
    let cy = r.center().y;
    let h = r.height() * 0.26;
    painter.line_segment(
        [
            Pos2::new(r.min.x + 4.6, cy - h),
            Pos2::new(r.min.x + 1.4, cy),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.min.x + 1.4, cy),
            Pos2::new(r.min.x + 4.6, cy + h),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.max.x - 4.6, cy - h),
            Pos2::new(r.max.x - 1.4, cy),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.max.x - 1.4, cy),
            Pos2::new(r.max.x - 4.6, cy + h),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.center().x + 1.8, cy - h * 1.25),
            Pos2::new(r.center().x - 1.8, cy + h * 1.25),
        ],
        stroke,
    );
}

/// 盾牌（已知主机）图标。
pub fn shield(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.1);
    let cx = r.center().x;
    let pts = vec![
        Pos2::new(cx, r.min.y),
        Pos2::new(r.max.x, r.min.y + r.height() * 0.16),
        Pos2::new(r.max.x, r.min.y + r.height() * 0.5),
        Pos2::new(cx, r.max.y),
        Pos2::new(r.min.x, r.min.y + r.height() * 0.5),
        Pos2::new(r.min.x, r.min.y + r.height() * 0.16),
        Pos2::new(cx, r.min.y),
    ];
    painter.add(Shape::line(pts, Stroke::new(1.5, color)));
    let check = Stroke::new(1.6, color);
    painter.line_segment(
        [
            Pos2::new(cx - 3.2, r.center().y + 0.4),
            Pos2::new(cx - 0.8, r.center().y + 2.8),
        ],
        check,
    );
    painter.line_segment(
        [
            Pos2::new(cx - 0.8, r.center().y + 2.8),
            Pos2::new(cx + 3.6, r.center().y - 2.2),
        ],
        check,
    );
}

/// 日志图标：文档 + 三行文字。
pub fn logs(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.12);
    let stroke = Stroke::new(1.5, color);
    let body = Rect::from_min_max(
        Pos2::new(r.min.x + r.width() * 0.12, r.min.y),
        Pos2::new(r.max.x, r.max.y),
    );
    painter.rect_stroke(body, 2.5, stroke, eframe::egui::StrokeKind::Inside);
    for i in 0..3 {
        let y = body.min.y + body.height() * (0.28 + i as f32 * 0.22);
        let x1 = body.min.x + body.width() * 0.26;
        let x2 = body.max.x - body.width() * (if i == 2 { 0.34 } else { 0.2 });
        painter.line_segment(
            [Pos2::new(x1, y), Pos2::new(x2, y)],
            Stroke::new(1.3, color),
        );
    }
}

/// 调色板（终端外观）图标。
pub fn palette(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let radius = rect.width() * 0.36;
    painter.circle_stroke(c, radius, Stroke::new(1.4, color));
    for (dx, dy) in [(-0.35, -0.2), (0.05, -0.42), (0.38, -0.05), (-0.12, 0.2)] {
        painter.circle_filled(
            Pos2::new(c.x + dx * radius, c.y + dy * radius),
            radius * 0.16,
            color,
        );
    }
}

/// 用户图标（头部 + 肩部弧线）。
pub fn user(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.08);
    let stroke = Stroke::new(1.4, color);
    let head = Pos2::new(r.center().x, r.min.y + r.height() * 0.28);
    painter.circle_stroke(head, r.height() * 0.18, stroke);
    let mut pts = Vec::new();
    for i in 0..=12 {
        let t = std::f32::consts::PI + (i as f32 / 12.0) * std::f32::consts::PI;
        pts.push(Pos2::new(
            r.center().x + r.width() * 0.36 * t.cos(),
            r.min.y + r.height() * 0.62 - r.height() * 0.26 * t.sin(),
        ));
    }
    painter.add(Shape::line(pts, stroke));
}

/// 锁图标。
pub fn lock(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.12);
    let stroke = Stroke::new(1.4, color);
    let body = Rect::from_min_max(
        Pos2::new(r.min.x + r.width() * 0.08, r.min.y + r.height() * 0.42),
        Pos2::new(r.max.x - r.width() * 0.08, r.max.y),
    );
    painter.rect_stroke(body, 2.0, stroke, eframe::egui::StrokeKind::Inside);
    let c = Pos2::new(r.center().x, r.min.y + r.height() * 0.42);
    let mut pts = Vec::new();
    for i in 0..=12 {
        let t = std::f32::consts::PI + (i as f32 / 12.0) * std::f32::consts::PI;
        pts.push(Pos2::new(
            c.x + r.width() * 0.24 * t.cos(),
            c.y + r.height() * 0.3 * t.sin(),
        ));
    }
    painter.add(Shape::line(pts, stroke));
}

/// 电源（断开连接）图标。
pub fn power(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let radius = rect.width() * 0.32;
    let stroke = Stroke::new(1.6, color);
    let mut pts = Vec::new();
    let start = -std::f32::consts::FRAC_PI_2 + 0.55;
    for i in 0..=24 {
        let t = start + (i as f32 / 24.0) * (std::f32::consts::TAU - 1.1);
        pts.push(Pos2::new(c.x + radius * t.cos(), c.y + radius * t.sin()));
    }
    painter.add(Shape::line(pts, stroke));
    painter.line_segment(
        [
            Pos2::new(c.x, c.y - radius * 1.25),
            Pos2::new(c.x, c.y - radius * 0.1),
        ],
        stroke,
    );
}

/// 两个独立的窗格，与外观抽屉的单边框图标区分。
pub fn split_columns(painter: &Painter, rect: Rect, color: Color32) {
    split_panes(painter, rect, color, 0);
}

pub fn split_rows(painter: &Painter, rect: Rect, color: Color32) {
    split_panes(painter, rect, color, 1);
}

fn split_panes(painter: &Painter, rect: Rect, color: Color32, axis: usize) {
    let mut first = rect.shrink(0.5);
    let mut second = first;
    first.max[axis] = rect.center()[axis] - 1.0;
    second.min[axis] = rect.center()[axis] + 1.0;
    for pane in [first, second] {
        painter.rect_stroke(
            pane,
            1.5,
            Stroke::new(1.35, color),
            eframe::egui::StrokeKind::Inside,
        );
    }
}

pub fn pop_out(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(1.0);
    let c = r.center();
    let stroke = Stroke::new(1.5, color);
    painter.add(Shape::line(
        vec![
            Pos2::new(c.x - 1., r.top()),
            r.left_top(),
            r.left_bottom(),
            r.right_bottom(),
            Pos2::new(r.right(), c.y + 1.),
        ],
        stroke,
    ));
    painter.line_segment([c, r.right_top()], stroke);
    painter.add(Shape::line(
        vec![
            r.right_top() - Vec2::new(5., 0.),
            r.right_top(),
            r.right_top() + Vec2::new(0., 5.),
        ],
        stroke,
    ));
}

pub fn windows(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    let r = rect.shrink(0.5);
    let offset = Vec2::splat(3.5);
    let front = Rect::from_min_max(r.min + offset, r.max);
    painter.rect_stroke(front, 2., stroke, eframe::egui::StrokeKind::Inside);
    painter.add(Shape::line(
        vec![
            Pos2::new(r.left(), front.bottom() - offset.y),
            r.left_top(),
            Pos2::new(front.right() - offset.x, r.top()),
        ],
        stroke,
    ));
}

pub fn pause(painter: &Painter, rect: Rect, color: Color32) {
    for dx in [-2.8, 2.8] {
        let center = rect.center() + Vec2::new(dx, 0.);
        painter.rect_filled(
            Rect::from_center_size(center, Vec2::new(2.5, 10.)),
            1.,
            color,
        );
    }
}

pub fn resume(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    painter.add(Shape::convex_polygon(
        vec![
            c + Vec2::new(-3.5, -5.),
            c + Vec2::new(5., 0.),
            c + Vec2::new(-3.5, 5.),
        ],
        color,
        Stroke::NONE,
    ));
}

pub fn stop(painter: &Painter, rect: Rect, color: Color32) {
    painter.rect_filled(
        Rect::from_center_size(rect.center(), Vec2::splat(9.5)),
        2.,
        color,
    );
}

/// 右侧面板图标（顶栏折叠/展开用）。
pub fn panel_right(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.12);
    let stroke = Stroke::new(1.5, color);
    painter.rect_stroke(r, 3.0, stroke, eframe::egui::StrokeKind::Inside);
    let x = r.min.x + r.width() * 0.62;
    painter.line_segment([Pos2::new(x, r.min.y), Pos2::new(x, r.max.y)], stroke);
}

/// 显示器（本地文件）图标。
pub fn monitor(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.1);
    let stroke = Stroke::new(1.5, color);
    let screen = Rect::from_min_max(r.min, Pos2::new(r.max.x, r.min.y + r.height() * 0.68));
    painter.rect_stroke(screen, 2.5, stroke, eframe::egui::StrokeKind::Inside);
    painter.line_segment(
        [
            Pos2::new(r.center().x, screen.max.y),
            Pos2::new(r.center().x, r.max.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.center().x - r.width() * 0.22, r.max.y),
            Pos2::new(r.center().x + r.width() * 0.22, r.max.y),
        ],
        stroke,
    );
}

/// 折叠箭头（向右，用于路径面包屑）。
pub fn chevron_right(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = rect.width() * 0.22;
    let stroke = Stroke::new(1.5, color);
    painter.line_segment(
        [
            Pos2::new(c.x - s * 0.45, c.y - s),
            Pos2::new(c.x + s * 0.55, c.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(c.x + s * 0.55, c.y),
            Pos2::new(c.x - s * 0.45, c.y + s),
        ],
        stroke,
    );
}

/// 文件夹图标（实心）。
pub fn folder(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.08);
    let tab = Rect::from_min_size(r.min, Vec2::new(r.width() * 0.46, r.height() * 0.34));
    painter.rect_filled(tab, 2.0, color);
    let body = Rect::from_min_max(Pos2::new(r.min.x, r.min.y + r.height() * 0.20), r.max);
    painter.rect_filled(body, 2.5, color);
}

/// 文件图标（带折角的文档）。
pub fn file(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.14);
    let stroke = Stroke::new(1.4, color);
    let fold = r.width() * 0.34;
    let pts = vec![
        Pos2::new(r.min.x, r.min.y),
        Pos2::new(r.max.x - fold, r.min.y),
        Pos2::new(r.max.x, r.min.y + fold),
        Pos2::new(r.max.x, r.max.y),
        Pos2::new(r.min.x, r.max.y),
        Pos2::new(r.min.x, r.min.y),
    ];
    painter.add(Shape::line(pts, stroke));
    painter.line_segment(
        [
            Pos2::new(r.max.x - fold, r.min.y),
            Pos2::new(r.max.x - fold, r.min.y + fold),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(r.max.x - fold, r.min.y + fold),
            Pos2::new(r.max.x, r.min.y + fold),
        ],
        stroke,
    );
}

/// 关闭（×）。
pub fn close(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.22);
    let stroke = Stroke::new(1.5, color);
    painter.line_segment(
        [Pos2::new(r.min.x, r.min.y), Pos2::new(r.max.x, r.max.y)],
        stroke,
    );
    painter.line_segment(
        [Pos2::new(r.max.x, r.min.y), Pos2::new(r.min.x, r.max.y)],
        stroke,
    );
}

/// MCP 服务图标：节点互联桥。
pub fn mcp(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.12);
    let stroke = Stroke::new(1.5, color);
    let rad = r.width() * 0.15;
    let left = Pos2::new(r.min.x + rad, r.center().y);
    let top_r = Pos2::new(r.max.x - rad, r.min.y + rad);
    let bot_r = Pos2::new(r.max.x - rad, r.max.y - rad);

    for target in [top_r, bot_r] {
        let dir = (target - left).normalized();
        painter.line_segment([left + dir * rad, target - dir * rad], stroke);
    }
    painter.circle_stroke(left, rad, stroke);
    painter.circle_stroke(top_r, rad, stroke);
    painter.circle_stroke(bot_r, rad, stroke);
}

/// 机器人（Bot / AI 接管）图标：天线 + 圆角机身 + 双眼。
pub fn bot(painter: &Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width() * 0.08);
    let stroke = Stroke::new(1.4, color);
    // 天线
    let ant_top = Pos2::new(r.center().x, r.min.y + r.height() * 0.06);
    let head_top = Pos2::new(r.center().x, r.min.y + r.height() * 0.28);
    painter.line_segment([ant_top, head_top], stroke);
    painter.circle_filled(ant_top, (r.width() * 0.09).max(1.2), color);
    // 头部方框
    let head = Rect::from_min_max(
        Pos2::new(r.min.x + r.width() * 0.06, head_top.y),
        Pos2::new(r.max.x - r.width() * 0.06, r.max.y - r.height() * 0.06),
    );
    painter.rect_stroke(head, 3.0, stroke, eframe::egui::StrokeKind::Inside);
    // 双眼
    let eye_y = head.min.y + head.height() * 0.44;
    let eye_dx = head.width() * 0.22;
    let eye_r = (r.width() * 0.09).max(1.2);
    painter.circle_filled(Pos2::new(head.center().x - eye_dx, eye_y), eye_r, color);
    painter.circle_filled(Pos2::new(head.center().x + eye_dx, eye_y), eye_r, color);
    // 嘴巴横线
    let mouth_y = head.min.y + head.height() * 0.74;
    painter.line_segment(
        [
            Pos2::new(head.center().x - eye_dx * 0.8, mouth_y),
            Pos2::new(head.center().x + eye_dx * 0.8, mouth_y),
        ],
        Stroke::new(1.2, color),
    );
}

/// 设置：三根带圆形滑块的调节杆。
pub fn settings(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    for (row, offset) in [(0.2, 0.35), (0.5, 0.68), (0.8, 0.45)] {
        let center = rect.lerp_inside(Vec2::new(offset, row));
        let edge = Vec2::new(1.8, 0.);
        painter.line_segment(
            [rect.lerp_inside(Vec2::new(0.06, row)), center - edge],
            stroke,
        );
        painter.line_segment(
            [center + edge, rect.lerp_inside(Vec2::new(0.94, row))],
            stroke,
        );
        painter.circle_stroke(center, 1.7, stroke);
    }
}

pub fn sun_icon(painter: &Painter, rect: Rect, color: Color32) {
    sun(painter, rect.center(), rect.width() * 0.28, color, color);
}
