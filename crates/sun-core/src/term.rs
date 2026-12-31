//! 终端仿真：对 `vt100` 的薄封装，负责处理 PTY 输出、尺寸变化与回滚。

use std::num::NonZeroU16;

use vt100::{Cell, Color, Parser, Screen};

/// 保留的回滚行数上限。
pub const SCROLLBACK_LEN: usize = 5000;

/// 一个终端屏幕的状态。
pub struct Terminal {
    parser: Parser,
    rows: u16,
    cols: u16,
}

impl Terminal {
    pub fn new(rows: u16, cols: u16) -> Self {
        let rows = rows.max(2);
        let cols = cols.max(2);
        let nz = |v: u16| NonZeroU16::new(v.max(2)).expect("non-zero");
        Terminal {
            parser: Parser::new(nz(rows), nz(cols), SCROLLBACK_LEN),
            rows,
            cols,
        }
    }

    /// 喂入 PTY 原始字节流。
    pub fn process(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn cols(&self) -> u16 {
        self.cols
    }

    /// 调整屏幕尺寸。返回是否真正发生了变化。
    pub fn resize(&mut self, rows: u16, cols: u16) -> bool {
        let rows = rows.max(2);
        let cols = cols.max(2);
        if rows == self.rows && cols == self.cols {
            return false;
        }
        self.rows = rows;
        self.cols = cols;
        let nz = |v: u16| NonZeroU16::new(v.max(2)).expect("non-zero");
        self.parser.set_size(nz(rows), nz(cols));
        true
    }

    pub fn screen(&self) -> &Screen {
        self.parser.screen()
    }

    /// 当前回滚偏移（0 表示在底部实时输出处）。
    pub fn scrollback(&self) -> usize {
        self.parser.screen().scrollback()
    }

    /// 设置回滚偏移，自动夹紧到 [0, 历史行数]。
    pub fn set_scrollback(&mut self, offset: usize) {
        self.parser.screen_mut().set_scrollback(offset);
    }

    /// 向上/向下滚动回滚区。`delta` 为负表示往上看。
    pub fn scroll(&mut self, delta: isize) {
        let cur = self.scrollback() as isize;
        let next = (cur + delta).max(0) as usize;
        self.set_scrollback(next);
    }

    /// 回到实时输出。
    pub fn scroll_to_bottom(&mut self) {
        self.set_scrollback(0);
    }

    /// 当前是否处于回滚查看状态。
    pub fn is_scrolled(&self) -> bool {
        self.scrollback() > 0
    }
}

/// 判断某个单元格是否为"空白"（空格且默认背景）。
pub fn is_blank(cell: &Cell) -> bool {
    if cell.is_wide_continuation() {
        return true;
    }
    let contents = cell.contents();
    contents.trim().is_empty()
        && cell.bgcolor() == Color::Default
        && !cell.inverse()
        && !cell.underline()
}

/// 把字符显示宽度映射到列数（用于宽字符占位）。
pub fn char_width(c: char) -> usize {
    // CJK 及全角字符占两列
    if c.is_ascii() {
        1
    } else {
        let c = c as u32;
        let wide = matches!(
            c,
            0x1100..=0x115F
                | 0x2E80..=0xA4CF
                | 0xAC00..=0xD7A3
                | 0xF900..=0xFAFF
                | 0xFE30..=0xFE4F
                | 0xFF00..=0xFF60
                | 0xFFE0..=0xFFE6
                | 0x1F300..=0x1F64F
                | 0x1F900..=0x1F9FF
                | 0x20000..=0x3FFFD
        );
        if wide {
            2
        } else {
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processes_plain_text() {
        let mut term = Terminal::new(24, 80);
        term.process(b"hello sun");
        let screen = term.screen();
        let cell = screen.cell(0, 0).unwrap();
        assert_eq!(cell.contents(), "h");
        assert_eq!(screen.cell(0, 8).unwrap().contents(), "n");
    }

    #[test]
    fn resize_updates_size() {
        let mut term = Terminal::new(24, 80);
        assert!(term.resize(30, 100));
        assert!(!term.resize(30, 100));
        assert_eq!(term.rows(), 30);
        assert_eq!(term.cols(), 100);
        assert_eq!(term.screen().size().0.get(), 30);
        assert_eq!(term.screen().size().1.get(), 100);
    }

    #[test]
    fn handles_ansi_colors_and_cursor() {
        let mut term = Terminal::new(10, 40);
        term.process(b"\x1b[31mred\x1b[0m");
        let screen = term.screen();
        let cell = screen.cell(0, 0).unwrap();
        assert_eq!(cell.contents(), "r");
        assert_eq!(cell.fgcolor(), Color::Idx(1));
        assert_eq!(screen.cursor_position(), (0, 3));
    }
}
