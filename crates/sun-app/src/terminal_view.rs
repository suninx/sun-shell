//! 终端视图：把 `vt100` 屏幕网格绘制到 egui，并处理键盘/鼠标输入。

use eframe::egui::{
    text::{ByteIndex, LayoutJob, LayoutSection, TextFormat},
    Color32, Event, FontId, Key, Modifiers, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    Vec2,
};
use sun_core::ssh::SessionCommand;
use sun_core::term::Terminal;
use tokio::sync::mpsc::UnboundedSender;
use vt100::Color as VtColor;

use crate::theme::{self, TermTheme};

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
    #[cfg(target_os = "macos")]
    fn screen(term: &Terminal) -> Self {
        Self {
            start: (0, 0),
            end: (term.rows().saturating_sub(1), term.cols().saturating_sub(1)),
        }
    }

    fn normalized(a: (u16, u16), b: (u16, u16)) -> Self {
        if a <= b {
            Selection { start: a, end: b }
        } else {
            Selection { start: b, end: a }
        }
    }

    fn from_drag(screen: &vt100::Screen, anchor: (u16, u16), tip: (u16, u16)) -> Self {
        let mut sel = Self::normalized(anchor, tip);
        // 从全角字符的后半格起选时，也要选中它的起始格。
        if screen
            .cell(sel.start.0, sel.start.1)
            .is_some_and(vt100::Cell::is_wide_continuation)
        {
            sel.start.1 = sel.start.1.saturating_sub(1);
        }
        sel
    }

    fn contains(&self, row: u16, col: u16) -> bool {
        (row, col) >= self.start && (row, col) <= self.end
    }
}

/// 终端视图状态（每个标签页一份）。
#[derive(Default)]
pub struct TerminalView {
    pub focus_next: bool,
    #[cfg(target_os = "macos")]
    pub focused: bool,
    selection: Option<Selection>,
    drag_anchor: Option<(u16, u16)>,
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
        ligatures: bool,
        theme: &TermTheme,
    ) -> bool {
        let mut sent = false;
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());

        let font_id = theme::terminal_font(*font_size, ligatures);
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
        if term.resize(rows, cols) {
            self.selection = None;
            self.drag_anchor = None;
        }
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
            self.drag_anchor = ui
                .input(|i| i.pointer.press_origin())
                .map(|pos| cell_at(pos, origin, cell_w, cell_h, rows, cols));
        }
        if response.dragged() || response.drag_stopped() {
            if let (Some(anchor), Some(pos)) = (self.drag_anchor, response.interact_pointer_pos()) {
                let tip = cell_at(pos, origin, cell_w, cell_h, rows, cols);
                self.selection = Some(Selection::from_drag(term.screen(), anchor, tip));
            }
        }
        if response.drag_stopped() {
            self.drag_anchor = None;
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
        #[cfg(target_os = "macos")]
        {
            self.focused = focused;
        }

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
                    Event::Copy | Event::Cut => {
                        // 菜单项禁用后，AppKit 仍可能把快捷键交给 winit。
                        // macOS 的 Ctrl+C/X 由下方 Key 处理，⌘C/X 不能产生控制字符。
                        if cfg!(target_os = "macos") && event == Event::Cut {
                            continue;
                        }
                        if self.selection.is_some() {
                            if let Some(text) = self.take_selection(term) {
                                ui.ctx().copy_text(text);
                            }
                        } else if !cfg!(target_os = "macos") {
                            out.push(if event == Event::Copy { 0x03 } else { 0x18 });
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
                            if let Some(text) = self.take_selection(term) {
                                ui.ctx().copy_text(text);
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

        let cursor = (connected && !scrolled && !screen.hide_cursor()).then(|| {
            let (row, col) = screen.cursor_position();
            if screen
                .cell(row, col)
                .is_some_and(vt100::Cell::is_wide_continuation)
            {
                (row, col.saturating_sub(1))
            } else {
                (row, col)
            }
        });

        // 先绘制整行背景，再画字形，防止相邻单元的背景盖住跨列字形。
        let mut runs: Vec<TextRun> = Vec::new();
        for row in 0..rows {
            let y = origin.y + row as f32 * cell_h;
            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let columns = if cell.is_wide() { 2 } else { 1 };
                let rect = Rect::from_min_size(
                    Pos2::new(origin.x + col as f32 * cell_w, y),
                    Vec2::new(cell_w * columns as f32, cell_h),
                );
                let mut fg = resolve_color(cell.fgcolor(), theme.fg, cell.bold(), theme);
                let mut bg = resolve_color(cell.bgcolor(), theme.bg, false, theme);
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.dim() {
                    fg = fg.gamma_multiply(0.65);
                }
                if bg != theme.bg {
                    painter.rect_filled(rect, 0.0, bg);
                }
                let selected = self.selection.is_some_and(|sel| sel.contains(row, col));
                if selected {
                    painter.rect_filled(rect, 0.0, theme.selection());
                }
                let on_cursor = cursor == Some((row, col));
                if on_cursor {
                    if focused {
                        painter.rect_filled(rect, 0.0, theme.cursor);
                        fg = theme.bg;
                    } else {
                        painter.rect_stroke(
                            rect,
                            0.0,
                            Stroke::new(1.0, theme.cursor),
                            StrokeKind::Inside,
                        );
                    }
                }

                let contents = cell.contents();
                if contents.is_empty() && !cell.underline() {
                    continue;
                }
                let style = RunStyle {
                    fg,
                    underline: cell.underline(),
                    italic: cell.italic(),
                    selected,
                };
                // 光标、选区边缘、全角字符和组合字符都是独立的排版边界。
                let joinable = !on_cursor && columns == 1 && contents.len() == 1;
                if let Some(last) = runs.last_mut().filter(|run| {
                    joinable && run.joinable && run.start + run.columns == col && run.style == style
                }) {
                    last.columns += 1;
                    last.text.push_str(contents);
                } else {
                    runs.push(TextRun {
                        start: col,
                        columns,
                        text: contents.to_owned(),
                        style,
                        joinable,
                    });
                }
            }
            for run in runs.drain(..) {
                let rect = Rect::from_min_size(
                    Pos2::new(origin.x + run.start as f32 * cell_w, y),
                    Vec2::new(cell_w * run.columns as f32, cell_h),
                );
                run.paint(&painter, rect, &font_id, ligatures);
            }
        }

        // 滚动位置提示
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
                Stroke::new(1.0, Color32::from_rgb(0x46, 0x4A, 0x60)),
                StrokeKind::Inside,
            );
            painter.galley(badge.min + Vec2::new(8.0, 4.0), galley, Color32::WHITE);
        }

        sent
    }

    #[cfg(target_os = "macos")]
    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    #[cfg(target_os = "macos")]
    pub fn select_screen(&mut self, term: &Terminal) {
        self.selection = Some(Selection::screen(term));
    }

    pub fn take_selection(&mut self, term: &Terminal) -> Option<String> {
        let text = self.selection_text(term);
        self.selection = None;
        text
    }

    /// 提取当前选区的文本。
    pub fn selection_text(&self, term: &Terminal) -> Option<String> {
        let sel = self.selection?;
        let screen = term.screen();
        // 全选不把终端下方的空白行一起复制，避免粘贴时多出一串回车。
        #[cfg(target_os = "macos")]
        if sel == Selection::screen(term) {
            let text = screen.contents();
            return (!text.is_empty()).then_some(text);
        }
        // 选区包含末格，vt100 的 end_col 为开区间。
        let end_col = sel.end.1.saturating_add(1).min(term.cols());
        let text = screen.contents_between(sel.start.0, sel.start.1, sel.end.0, end_col);
        (!text.is_empty()).then_some(text)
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

#[derive(Clone, Copy, PartialEq)]
struct RunStyle {
    fg: Color32,
    underline: bool,
    italic: bool,
    selected: bool,
}

struct TextRun {
    start: u16,
    columns: u16,
    text: String,
    style: RunStyle,
    joinable: bool,
}

impl TextRun {
    fn paint(self, painter: &Painter, rect: Rect, font: &FontId, ligatures: bool) {
        let color = self.style.fg;
        if !self.text.trim().is_empty() {
            let mut format = TextFormat::simple(font.clone(), color);
            format.line_height = Some(rect.height());
            if self.style.italic {
                let italic = theme::terminal_italic(font.size, ligatures);
                let available = painter.ctx().fonts_mut(|fonts| {
                    fonts.definitions().families.contains_key(&italic.family)
                        && fonts.has_glyphs(&italic, &self.text)
                        && (fonts.glyph_width(&italic, 'M') - fonts.glyph_width(font, 'M')).abs()
                            < 0.01
                });
                if available {
                    format.font_id = italic;
                } else {
                    // 缺字或字宽不匹配时，仅倾斜字形，仍使用原字体的网格尺寸。
                    format.italics = true;
                }
            }
            let wide = self.columns == 2 && !self.joinable;
            let synthetic = format.italics;
            if wide && synthetic {
                // 给倾斜后的全角字形留出侧边空间。
                format.font_id.size /= theme::TERMINAL_CJK_SCALE;
            }
            let job = if ligatures || !self.joinable || self.columns == 1 {
                LayoutJob::simple_format(self.text, format)
            } else {
                // egui 只在同一 section 内塑形。关闭连字仍批量绘制整段 ASCII。
                let sections = (0..self.text.len())
                    .map(|i| LayoutSection::new(ByteIndex(i)..ByteIndex(i + 1), format.clone()))
                    .collect();
                LayoutJob {
                    text: self.text,
                    sections,
                    ..Default::default()
                }
            };
            let galley = painter.layout_job(job);
            let mut pos = rect.min;
            if wide {
                pos.x += (rect.width() - galley.size().x) * 0.5;
            }
            if synthetic && galley.mesh_bounds.is_positive() {
                // egui 将字形上边缘右移高度的 1/4，补偿一半使倾斜围绕中心。
                pos.x -= galley.mesh_bounds.height() * 0.125;
            }
            painter.galley(pos, galley, color);
        }
        if self.style.underline {
            let y = rect.bottom() - 1.5;
            painter.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                Stroke::new(1.0, color),
            );
        }
    }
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
    use eframe::egui;

    fn frame(
        ctx: &egui::Context,
        view: &mut TerminalView,
        term: &mut Terminal,
        ligatures: bool,
        events: Vec<Event>,
    ) -> egui::FullOutput {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(440., 180.))),
                events,
                ..Default::default()
            },
            |ui| {
                view.show(
                    ui,
                    term,
                    &tx,
                    true,
                    true,
                    &mut 14.0,
                    ligatures,
                    &theme::TERM_THEMES[0],
                );
            },
        );
        output.textures_delta.clear();
        output
    }

    fn texts(output: &egui::FullOutput) -> Vec<&egui::epaint::TextShape> {
        output
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(t) => Some(t),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn ligature_shapes_two_columns_and_splits_at_cursor() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut term = Terminal::new(3, 20);
        let mut view = TerminalView::default();
        term.process(b"->");
        let off = frame(&ctx, &mut view, &mut term, false, vec![]);
        assert_eq!(texts(&off)[0].galley.job.sections.len(), 2);

        let on = frame(&ctx, &mut view, &mut term, true, vec![]);
        let arrow = texts(&on)[0];
        assert_eq!(arrow.galley.text(), "->");
        assert_eq!(arrow.galley.job.sections.len(), 1);
        let w = ctx.fonts_mut(|fonts| fonts.glyph_width(&theme::terminal_font(14.0, true), 'M'));
        assert!((arrow.galley.size().x - 2.0 * w).abs() < 0.1);
        assert_eq!(term.screen().cursor_position(), (0, 2));

        term.process(b"\x1b[D");
        let split = frame(&ctx, &mut view, &mut term, true, vec![]);
        let parts = texts(&split);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].galley.text(), "-");
        assert_eq!(parts[1].galley.text(), ">");
        assert!((parts[1].pos.x - arrow.pos.x - w).abs() < 0.1);
        // 同一字体的实际光栅字形发生改变，排除仅合并绘制调用的情况。
        assert!(parts
            .iter()
            .zip(&arrow.galley.rows[0].glyphs)
            .any(|(part, glyph)| part.galley.rows[0].glyphs[0].uv_rect.size != glyph.uv_rect.size));
        assert_eq!(term.screen().contents(), "->");
    }

    #[test]
    fn reverse_drag_keeps_original_anchor_and_copies_inclusive_columns() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut term = Terminal::new(3, 20);
        let mut view = TerminalView::default();
        term.process("中->x".as_bytes());
        let first = frame(&ctx, &mut view, &mut term, true, vec![]);
        let arrow = texts(&first)[1];
        let w = ctx.fonts_mut(|fonts| fonts.glyph_width(&theme::terminal_font(14.0, true), 'M'));
        let pos = |col: f32| arrow.pos + Vec2::new(w * (col + 0.5), 6.);
        let button = |pressed, pos| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut drag = |events| frame(&ctx, &mut view, &mut term, true, events);
        drag(vec![Event::PointerMoved(pos(1.)), button(true, pos(1.))]);
        drag(vec![Event::PointerMoved(pos(-1.))]);
        drag(vec![Event::PointerMoved(pos(0.))]);
        let marked = drag(vec![button(false, pos(0.))]);
        assert_eq!(texts(&marked)[1].galley.text(), "->");
        let copied = drag(vec![Event::Copy]);
        assert!(copied
            .platform_output
            .commands
            .iter()
            .any(|c| matches!(c, egui::OutputCommand::CopyText(s) if s=="->")));
        view.selection = Some(Selection::from_drag(term.screen(), (0, 1), (0, 2)));
        assert_eq!(view.selection_text(&term).as_deref(), Some("中-"));
        let partial = frame(&ctx, &mut view, &mut term, true, vec![]);
        assert_eq!(texts(&partial)[1].galley.text(), "-");
        assert_eq!(texts(&partial)[2].galley.text(), ">x");
    }

    #[test]
    fn italic_mixed_text_keeps_cursor_and_underline_on_vt_columns() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut term = Terminal::new(3, 20);
        let mut view = TerminalView {
            focus_next: true,
            ..Default::default()
        };
        term.process("A\x1b[3;4mf->中e\u{301}\x1b[23mB\x1b[24mC\x1b[1;5H".as_bytes());
        let output = frame(&ctx, &mut view, &mut term, true, vec![]);
        let parts = texts(&output);
        assert_eq!(
            parts.iter().map(|t| t.galley.text()).collect::<Vec<_>>(),
            ["A", "f->", "中", "e\u{301}", "B", "C"]
        );
        let regular = theme::terminal_font(14., true);
        let italic = theme::terminal_italic(14., true);
        let (w, h) = ctx.fonts_mut(|f| (f.glyph_width(&regular, 'M'), f.row_height(&regular)));
        let format = |i: usize| &parts[i].galley.job.sections[0].format;
        assert_eq!(format(0).font_id, regular);
        assert_eq!(format(1).font_id, italic);
        assert!(!format(1).italics);
        assert!(format(2).italics);
        assert_eq!(format(2).color, theme::TERM_THEMES[0].bg);
        assert_eq!(format(4).font_id, regular);
        assert!(!format(4).italics);
        let origin = parts[0].pos;
        let column = |n: f32| origin.x + w * n;
        assert!((parts[4].pos.x - column(7.)).abs() < 0.1);
        assert!((parts[5].pos.x - column(8.)).abs() < 0.1);
        assert!(output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Rect(r)
                if r.fill == theme::TERM_THEMES[0].cursor && (r.rect.min.x-column(4.)).abs()<0.1
                && (r.rect.width() - 2.*w).abs()<0.1
            )));
        let lines = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::LineSegment { points, .. } => Some(points),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), 4);
        for (line, (from, to)) in lines.iter().zip([(1., 4.), (4., 6.), (6., 7.), (7., 8.)]) {
            assert!((line[0].x - column(from)).abs() < 0.1);
            assert!((line[1].x - column(to)).abs() < 0.1);
            assert!((line[0].y - (origin.y + h - 1.5)).abs() < 0.1);
        }
    }

    #[test]
    fn missing_italic_face_uses_synthesis_until_sgr_reset() {
        // 默认 egui 字库未注册终端斜体。
        let ctx = egui::Context::default();
        let mut term = Terminal::new(3, 20);
        let mut view = TerminalView::default();
        term.process(b"R\x1b[3mfi\x1b[23mR\x1b[3mI\x1b[0mR");
        let output = frame(&ctx, &mut view, &mut term, false, vec![]);
        let parts = texts(&output);
        assert_eq!(parts.len(), 5);
        for (part, expected) in parts.iter().zip([false, true, false, true, false]) {
            assert!(part
                .galley
                .job
                .sections
                .iter()
                .all(|s| s.format.italics == expected));
        }
        assert_eq!(parts[1].galley.job.sections.len(), 2);
        assert_eq!(term.screen().contents(), "RfiRIR");
        assert_eq!(term.screen().cursor_position(), (0, 6));
    }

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
