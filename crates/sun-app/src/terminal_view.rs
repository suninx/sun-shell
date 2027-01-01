//! 终端视图：把 `vt100` 屏幕网格绘制到 egui，并处理键盘/鼠标输入。

use eframe::egui::{
    Align2, Color32, Event, FontId, Key, Modifiers, Painter, Pos2, Rect, Sense, Stroke, StrokeKind,
    Ui, Vec2,
};
use sun_core::ssh::SessionCommand;
use sun_core::term::Terminal;
use tokio::sync::mpsc::UnboundedSender;
use vt100::Color as VtColor;

use crate::theme::{Palette, TermTheme};

const PAD: f32 = 8.0;
const MIN_FONT_SIZE: f32 = 9.0;
const MAX_FONT_SIZE: f32 = 28.0;

/// 屏幕坐标选择区（行、列），`start <= end`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub start: (u16, u16),
    pub end: (u16, u16),
}

impl Selection {
    fn normalized(a: (u16, u16), b: (u16, u16)) -> Self {
        if a <= b {
            Selection { start: a, end: b }
        } else {
            Selection { start: b, end: a }
        }
    }

    fn contains(&self, row: u16, col: u16) -> bool {
        (row, col) >= self.start && (row, col) <= self.end
    }
}

/// 终端视图状态（每个标签页一份）。
#[derive(Default)]
pub struct TerminalView {
    pub focus_next: bool,
    selection: Option<Selection>,
    dragging: bool,
    sent_size: Option<(u16, u16)>,
}

impl TerminalView {
    /// 绘制终端并处理输入。`connected` 为 false 时不显示光标、不接受输入。
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        term: &mut Terminal,
        cmd_tx: &UnboundedSender<SessionCommand>,
        connected: bool,
        allow_input: bool,
        font_size: &mut f32,
        theme: &TermTheme,
    ) -> bool {
        let mut sent = false;
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());

        let font_id = FontId::monospace(*font_size);
        let (cell_w, cell_h) = ui
            .ctx()
            .fonts_mut(|f| (f.glyph_width(&font_id, 'M'), f.row_height(&font_id)));
        if cell_w <= 0.0 || cell_h <= 0.0 {
            return false;
        }

        // 根据可用区域计算行列数并同步到远端。
        let cols =
            (((rect.width() - 2.0 * PAD) / cell_w).floor() as i64).clamp(2, u16::MAX as i64) as u16;
        let rows = (((rect.height() - 2.0 * PAD) / cell_h).floor() as i64).clamp(2, u16::MAX as i64)
            as u16;
        term.resize(rows, cols);
        // 本地网格可在握手阶段变化。首次连接成功时必须同步一次最新尺寸。
        if !connected {
            self.sent_size = None;
        } else if self.sent_size != Some((rows, cols))
            && cmd_tx.send(SessionCommand::Resize { rows, cols }).is_ok()
        {
            self.sent_size = Some((rows, cols));
        }

        let origin = rect.min + Vec2::splat(PAD);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, theme.bg);

        // ---------- 鼠标交互 ----------
        if response.clicked() {
            response.request_focus();
            self.selection = None;
        }
        if response.drag_started() {
            response.request_focus();
            if let Some(pos) = response.interact_pointer_pos() {
                let cell = cell_at(pos, origin, cell_w, cell_h, rows, cols);
                self.selection = Some(Selection::normalized(cell, cell));
                self.dragging = true;
            }
        }
        if response.dragged() && self.dragging {
            if let Some(pos) = response.interact_pointer_pos() {
                let cell = cell_at(pos, origin, cell_w, cell_h, rows, cols);
                if let Some(sel) = self.selection {
                    self.selection = Some(Selection::normalized(sel.start, cell));
                }
            }
        }
        if response.drag_stopped() {
            self.dragging = false;
        }

        // 滚轮回看历史输出。
        if response.hovered() {
            let delta_y = ui.input(|i| i.smooth_scroll_delta.y);
            if delta_y.abs() > 0.5 {
                let lines = (delta_y / cell_h).round() as isize;
                if lines != 0 {
                    term.scroll(lines);
                }
            }
        }

        if allow_input && std::mem::take(&mut self.focus_next) {
            response.request_focus();
        }
        let focused = allow_input && response.has_focus();

        // ---------- 键盘输入 ----------
        if focused && connected {
            let events = ui.input(|i| i.events.clone());
            let modifiers = ui.input(|i| i.modifiers);
            let app_cursor = term.screen().application_cursor();
            let bracketed_paste = term.screen().bracketed_paste();
            let mut out: Vec<u8> = Vec::new();

            for event in events {
                match event {
                    Event::Text(text) => {
                        // Ctrl/Command 组合由 Key 事件处理，这里只处理普通字符与 Alt 前缀。
                        if modifiers.ctrl || modifiers.command {
                            continue;
                        }
                        if modifiers.alt {
                            out.push(0x1b);
                        }
                        out.extend_from_slice(text.as_bytes());
                    }
                    Event::Paste(text) => {
                        let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
                        if bracketed_paste {
                            out.extend_from_slice(b"\x1b[200~");
                            out.extend_from_slice(normalized.as_bytes());
                            out.extend_from_slice(b"\x1b[201~");
                        } else {
                            out.extend_from_slice(normalized.as_bytes());
                        }
                    }
                    Event::Copy => {
                        // macOS: Cmd+C；其他平台: Ctrl+C。有选区则复制，否则发送中断信号。
                        if self.selection.is_some() {
                            if let Some(text) = self.selection_text(term) {
                                ui.ctx().copy_text(text);
                            }
                            self.selection = None;
                        } else {
                            out.push(0x03);
                        }
                    }
                    Event::Cut => {
                        if self.selection.is_some() {
                            if let Some(text) = self.selection_text(term) {
                                ui.ctx().copy_text(text);
                            }
                            self.selection = None;
                        } else {
                            out.push(0x18);
                        }
                    }
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        // 复制：非 macOS 的 Ctrl+Shift+C / 全平台的 Cmd+Shift+C
                        if key == Key::C && modifiers.shift && (modifiers.ctrl || modifiers.command)
                        {
                            if let Some(text) = self.selection_text(term) {
                                ui.ctx().copy_text(text);
                                self.selection = None;
                            }
                            continue;
                        }
                        // 缩放字号：Ctrl/Cmd + = / - / 0
                        if (modifiers.command || modifiers.ctrl) && !modifiers.alt {
                            match key {
                                Key::Equals | Key::Plus => {
                                    *font_size = (*font_size + 1.0).min(MAX_FONT_SIZE);
                                    continue;
                                }
                                Key::Minus => {
                                    *font_size = (*font_size - 1.0).max(MIN_FONT_SIZE);
                                    continue;
                                }
                                Key::Num0 => {
                                    *font_size = 14.0;
                                    continue;
                                }
                                _ => {}
                            }
                        }
                        if let Some(bytes) = encode_key(key, modifiers, app_cursor) {
                            out.extend_from_slice(&bytes);
                        }
                    }
                    _ => {}
                }
            }

            if !out.is_empty() {
                term.scroll_to_bottom();
                self.selection = None;
                sent = cmd_tx.send(SessionCommand::Input(out)).is_ok();
            }
        }

        // ---------- 绘制 ----------
        let screen = term.screen();
        let scrolled = term.scrollback() > 0;

        // 1) 背景色 + 选区
        for row in 0..rows {
            let y = origin.y + row as f32 * cell_h;
            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut fg = resolve_color(cell.fgcolor(), theme.fg, cell.bold(), theme);
                let mut bg = resolve_color(cell.bgcolor(), theme.bg, false, theme);
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if bg != theme.bg {
                    let w = if cell.is_wide() { 2.0 } else { 1.0 };
                    painter.rect_filled(
                        Rect::from_min_size(
                            Pos2::new(origin.x + col as f32 * cell_w, y),
                            Vec2::new(cell_w * w, cell_h),
                        ),
                        0.0,
                        bg,
                    );
                }
                if let Some(sel) = self.selection {
                    if sel.contains(row, col) {
                        painter.rect_filled(
                            Rect::from_min_size(
                                Pos2::new(origin.x + col as f32 * cell_w, y),
                                Vec2::new(cell_w, cell_h),
                            ),
                            0.0,
                            theme.selection(),
                        );
                    }
                }
            }
        }

        // 2) 文字（把相同样式的连续单元格合并成一次绘制）
        for row in 0..rows {
            let y = origin.y + row as f32 * cell_h;
            let mut run = String::new();
            let mut run_start: u16 = 0;
            let mut run_style: Option<(Color32, bool)> = None; // (fg, underline)

            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut fg = resolve_color(cell.fgcolor(), theme.fg, cell.bold(), theme);
                let mut bg = resolve_color(cell.bgcolor(), theme.bg, false, theme);
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.dim() {
                    fg = fg.gamma_multiply(0.65);
                }
                let style = (fg, cell.underline());
                let contents = cell.contents();

                if run_style != Some(style) {
                    flush_run(
                        &painter, &mut run, run_start, run_style, origin, y, cell_w, cell_h,
                        &font_id,
                    );
                    run_start = col;
                    run_style = Some(style);
                }
                if !contents.is_empty() {
                    run.push_str(contents);
                } else {
                    run.push(' ');
                }
            }
            flush_run(
                &painter, &mut run, run_start, run_style, origin, y, cell_w, cell_h, &font_id,
            );
        }

        // 3) 光标
        if connected && !scrolled && !screen.hide_cursor() {
            let (crow, ccol) = screen.cursor_position();
            if crow < rows && ccol < cols {
                let crect = Rect::from_min_size(
                    Pos2::new(
                        origin.x + ccol as f32 * cell_w,
                        origin.y + crow as f32 * cell_h,
                    ),
                    Vec2::new(cell_w, cell_h),
                );
                if focused {
                    painter.rect_filled(crect, 0.0, theme.cursor);
                    if let Some(cell) = screen.cell(crow, ccol) {
                        let contents = cell.contents();
                        if !contents.trim().is_empty() {
                            painter.text(
                                crect.min,
                                Align2::LEFT_TOP,
                                contents,
                                font_id.clone(),
                                theme.bg,
                            );
                        }
                    }
                } else {
                    painter.rect_stroke(
                        crect,
                        0.0,
                        Stroke::new(1.0, theme.cursor),
                        StrokeKind::Inside,
                    );
                }
            }
        }

        // 4) 滚动位置提示
        if scrolled {
            let sb = term.scrollback();
            let text = format!(" 回看历史 · 上滚 {sb} 行 · 按任意键返回底部 ");
            let galley = painter.layout_no_wrap(
                text,
                FontId::proportional(12.0),
                Color32::from_rgb(0xE6, 0xED, 0xF3),
            );
            let badge = Rect::from_min_size(
                Pos2::new(rect.max.x - galley.size().x - 24.0, rect.max.y - 34.0),
                galley.size() + Vec2::new(16.0, 8.0),
            );
            painter.rect_filled(
                badge,
                6.0,
                Color32::from_rgba_unmultiplied(0x1C, 0x26, 0x36, 235),
            );
            painter.rect_stroke(
                badge,
                6.0,
                Stroke::new(1.0, Palette::BORDER_STRONG),
                StrokeKind::Inside,
            );
            painter.galley(badge.min + Vec2::new(8.0, 4.0), galley, Color32::WHITE);
        }

        // 终端被点击时保持焦点；其它控件抢走焦点后不再接收输入。
        let _ = focused;
        sent
    }

    /// 提取当前选区的文本。
    pub fn selection_text(&self, term: &Terminal) -> Option<String> {
        let sel = self.selection?;
        let screen = term.screen();
        if sel.start == sel.end {
            return None;
        }
        let text = screen.contents_between(sel.start.0, sel.start.1, sel.end.0, sel.end.1);
        let trimmed = text.trim_end().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }
}

fn cell_at(pos: Pos2, origin: Pos2, cell_w: f32, cell_h: f32, rows: u16, cols: u16) -> (u16, u16) {
    let col = ((pos.x - origin.x) / cell_w)
        .floor()
        .clamp(0.0, (cols - 1) as f32) as u16;
    let row = ((pos.y - origin.y) / cell_h)
        .floor()
        .clamp(0.0, (rows - 1) as f32) as u16;
    (row, col)
}

/// 把一段同色文本画出来，并在需要时补下划线。
#[allow(clippy::too_many_arguments)]
fn flush_run(
    painter: &Painter,
    run: &mut String,
    start_col: u16,
    style: Option<(Color32, bool)>,
    origin: Pos2,
    y: f32,
    cell_w: f32,
    cell_h: f32,
    font_id: &FontId,
) {
    let Some((fg, underline)) = style else {
        run.clear();
        return;
    };
    if run.trim().is_empty() {
        run.clear();
        return;
    }
    let x = origin.x + start_col as f32 * cell_w;
    painter.text(
        Pos2::new(x, y),
        Align2::LEFT_TOP,
        run.as_str(),
        font_id.clone(),
        fg,
    );
    if underline {
        // 粗略按字符宽度估算下划线长度。
        let width = run.chars().count() as f32 * cell_w;
        painter.line_segment(
            [
                Pos2::new(x, y + cell_h - 1.5),
                Pos2::new(x + width, y + cell_h - 1.5),
            ],
            Stroke::new(1.0, fg),
        );
    }
    run.clear();
}

fn resolve_color(c: VtColor, default: Color32, bold: bool, theme: &TermTheme) -> Color32 {
    match c {
        VtColor::Default => default,
        VtColor::Idx(i) => {
            let i = if bold && i < 8 { i + 8 } else { i };
            theme.indexed(i)
        }
        VtColor::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

/// 把 egui 按键编码成终端字节序列。
pub fn encode_key(key: Key, modifiers: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let shift = modifiers.shift;
    let alt = modifiers.alt;
    let ctrl = modifiers.ctrl;
    let mod_num = 1 + (shift as u8) + (alt as u8) * 2 + (ctrl as u8) * 4;

    let csi = |final_ch: char| -> Vec<u8> {
        if mod_num > 1 {
            format!("\x1b[1;{mod_num}{final_ch}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{final_ch}").into_bytes()
        } else {
            format!("\x1b[{final_ch}").into_bytes()
        }
    };
    let tilde = |code: u32| -> Vec<u8> {
        if mod_num > 1 {
            format!("\x1b[{code};{mod_num}~").into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        }
    };
    let ss3 = |final_ch: char| -> Vec<u8> {
        if mod_num > 1 {
            format!("\x1b[1;{mod_num}{final_ch}").into_bytes()
        } else {
            format!("\x1bO{final_ch}").into_bytes()
        }
    };

    // 方向键与 Home/End
    match key {
        Key::ArrowUp => return Some(csi('A')),
        Key::ArrowDown => return Some(csi('B')),
        Key::ArrowRight => return Some(csi('C')),
        Key::ArrowLeft => return Some(csi('D')),
        Key::Home => return Some(csi('H')),
        Key::End => return Some(csi('F')),
        Key::F1 => return Some(ss3('P')),
        Key::F2 => return Some(ss3('Q')),
        Key::F3 => return Some(ss3('R')),
        Key::F4 => return Some(ss3('S')),
        Key::PageUp => return Some(tilde(5)),
        Key::PageDown => return Some(tilde(6)),
        Key::Insert => return Some(tilde(2)),
        Key::Delete => return Some(tilde(3)),
        Key::F5 => return Some(tilde(15)),
        Key::F6 => return Some(tilde(17)),
        Key::F7 => return Some(tilde(18)),
        Key::F8 => return Some(tilde(19)),
        Key::F9 => return Some(tilde(20)),
        Key::F10 => return Some(tilde(21)),
        Key::F11 => return Some(tilde(23)),
        Key::F12 => return Some(tilde(24)),
        Key::Enter => {
            return Some(if alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            });
        }
        Key::Backspace => {
            return Some(if alt {
                b"\x1b\x7f".to_vec()
            } else {
                vec![0x7f]
            });
        }
        Key::Tab => {
            return Some(if shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            });
        }
        Key::Escape => return Some(vec![0x1b]),
        _ => {}
    }

    if ctrl {
        // Ctrl + 字符 → 控制字符
        let code: Option<u8> = match key {
            Key::A => Some(0x01),
            Key::B => Some(0x02),
            Key::C => Some(0x03),
            Key::D => Some(0x04),
            Key::E => Some(0x05),
            Key::F => Some(0x06),
            Key::G => Some(0x07),
            Key::H => Some(0x08),
            Key::I => Some(0x09),
            Key::J => Some(0x0a),
            Key::K => Some(0x0b),
            Key::L => Some(0x0c),
            Key::M => Some(0x0d),
            Key::N => Some(0x0e),
            Key::O => Some(0x0f),
            Key::P => Some(0x10),
            Key::Q => Some(0x11),
            Key::R => Some(0x12),
            Key::S => Some(0x13),
            Key::T => Some(0x14),
            Key::U => Some(0x15),
            Key::V => Some(0x16),
            Key::W => Some(0x17),
            Key::X => Some(0x18),
            Key::Y => Some(0x19),
            Key::Z => Some(0x1a),
            Key::OpenBracket => Some(0x1b),
            Key::Backslash => Some(0x1c),
            Key::CloseBracket => Some(0x1d),
            Key::OpenCurlyBracket => Some(0x1e),
            Key::Minus => Some(0x1f),
            Key::Slash => Some(0x1f),
            Key::Space | Key::Backtick | Key::Num2 => Some(0x00),
            Key::Num3 => Some(0x1b),
            Key::Num4 => Some(0x1c),
            Key::Num5 => Some(0x1d),
            Key::Num6 => Some(0x1e),
            Key::Num7 => Some(0x1f),
            Key::Num8 => Some(0x7f),
            _ => None,
        };
        if let Some(c) = code {
            return Some(if alt { vec![0x1b, c] } else { vec![c] });
        }
        // 未映射的 Ctrl 组合：不发送，避免误输入。
        return None;
    }

    // Alt + 可打印字符交给 Event::Text 处理；其余修饰键组合忽略。
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_normalizes() {
        let s = Selection::normalized((5, 10), (2, 3));
        assert_eq!(s.start, (2, 3));
        assert_eq!(s.end, (5, 10));
        assert!(s.contains(3, 0));
        assert!(!s.contains(1, 0));
    }

    #[test]
    fn encodes_control_keys() {
        let none = Modifiers::NONE;
        assert_eq!(encode_key(Key::Enter, none, false), Some(vec![b'\r']));
        assert_eq!(
            encode_key(Key::ArrowUp, none, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_key(Key::ArrowUp, none, true),
            Some(b"\x1bOA".to_vec())
        );
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        assert_eq!(encode_key(Key::C, ctrl, false), Some(vec![0x03]));
        assert_eq!(encode_key(Key::A, ctrl, false), Some(vec![0x01]));
    }
}
