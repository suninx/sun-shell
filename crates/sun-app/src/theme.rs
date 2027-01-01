//! 主题：深色暗蓝灰风格，以及中文字体与终端调色板。

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Visuals,
};

/// 界面配色。
pub struct Palette;

impl Palette {
    /// 顶栏（非终端视图）。
    pub const BG_TOP: Color32 = Color32::from_rgb(0x10, 0x12, 0x21);
    /// 内容区底色。
    pub const BG_WINDOW: Color32 = Color32::from_rgb(0x1D, 0x20, 0x33);
    /// 左侧导航 / 主机页头部色带 / 卡片。
    pub const BG_SIDEBAR: Color32 = Color32::from_rgb(0x27, 0x2B, 0x3D);
    /// 抽屉 / 终端外观面板。
    pub const BG_PANEL: Color32 = Color32::from_rgb(0x1A, 0x1D, 0x2F);
    pub const BG_CARD: Color32 = Color32::from_rgb(0x27, 0x2B, 0x3D);
    pub const BG_CARD_HOVER: Color32 = Color32::from_rgb(0x31, 0x36, 0x4D);
    /// 输入框底色（位于卡片上）。
    pub const BG_INPUT: Color32 = Color32::from_rgb(0x1A, 0x1D, 0x2F);
    /// 主机页搜索框（位于头部色带上）。
    pub const BG_SEARCH: Color32 = Color32::from_rgb(0x3E, 0x42, 0x57);
    /// 次级按钮 / 禁用按钮底色。
    pub const BG_BTN_MUTED: Color32 = Color32::from_rgb(0x33, 0x36, 0x4A);
    /// 细分隔线。
    pub const BORDER: Color32 = Color32::from_rgb(0x32, 0x36, 0x4A);
    /// 输入框描边。
    pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x46, 0x4A, 0x60);
    /// 输入框默认描边（#424558）。
    pub const BORDER_INPUT: Color32 = Color32::from_rgb(0x42, 0x45, 0x58);
    /// 输入框聚焦描边（#2192F7）。
    pub const FOCUS: Color32 = Color32::from_rgb(0x21, 0x92, 0xF7);
    /// 占位符 / 禁用文字（卡片、抽屉内输入框）。
    pub const PLACEHOLDER: Color32 = Color32::from_rgb(0x5B, 0x5E, 0x73);
    /// 占位符（浅色搜索框上）。
    pub const PLACEHOLDER_LIGHT: Color32 = Color32::from_rgb(0x8E, 0x91, 0xA5);
    pub const TEXT: Color32 = Color32::from_rgb(0xF4, 0xF6, 0xFB);
    pub const TEXT_DIM: Color32 = Color32::from_rgb(0xA4, 0xA9, 0xBE);
    /// 卡片副标题（比 TEXT_DIM 略暗）。
    pub const TEXT_SUB: Color32 = Color32::from_rgb(0x8F, 0x93, 0xA8);
    pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x70, 0x75, 0x8A);
    pub const ACCENT: Color32 = Color32::from_rgb(0x4C, 0x7D, 0xF7);
    pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0x6B, 0x94, 0xFF);
    /// 黄色强调（新建按钮）。
    pub const YELLOW: Color32 = Color32::from_rgb(0xFF, 0xCB, 0x00);
    pub const GREEN: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
    pub const RED: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);
    pub const AMBER: Color32 = Color32::from_rgb(0xFB, 0xBF, 0x24);
    pub const PURPLE: Color32 = Color32::from_rgb(0xA7, 0x8B, 0xFA);
    pub const CYAN: Color32 = Color32::from_rgb(0x22, 0xD3, 0xEE);
    pub const PINK: Color32 = Color32::from_rgb(0xF4, 0x72, 0xB6);
    pub const ORANGE: Color32 = Color32::from_rgb(0xFB, 0x92, 0x3C);

    /// 半透明强调色（选中背景，预乘 alpha）。
    pub const ACCENT_SOFT: Color32 = Color32::from_rgba_premultiplied(22, 37, 74, 76);
}

/// 在两种颜色间线性插值（用于悬停过渡动画）。
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

/// 悬停 / 激活过渡进度（0..1），带 120ms 缓动。
pub fn anim(ui: &egui::Ui, salt: impl egui::AsIdSalt, on: bool) -> f32 {
    ui.ctx()
        .animate_bool_with_time(ui.scope_id().with(salt), on, 0.12)
}

/// 中等字重（Inter Medium）。
pub fn font_medium(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("inter-medium".into()))
}

/// 半粗字重（Inter SemiBold）。
pub fn font_semibold(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("inter-semibold".into()))
}

/// 中等字重文本。
pub fn medium(text: impl Into<String>, size: f32, color: Color32) -> egui::RichText {
    egui::RichText::new(text.into())
        .font(font_medium(size))
        .color(color)
}

/// 半粗文本。
pub fn semibold(text: impl Into<String>, size: f32, color: Color32) -> egui::RichText {
    egui::RichText::new(text.into())
        .font(font_semibold(size))
        .color(color)
}

/// 终端配色主题。
pub struct TermTheme {
    pub name: &'static str,
    pub bg: Color32,
    pub fg: Color32,
    pub cursor: Color32,
    /// 标准 16 色。
    pub ansi: [Color32; 16],
}

impl TermTheme {
    /// 选区高亮色（基于光标色半透明）。
    pub fn selection(&self) -> Color32 {
        Color32::from_rgba_unmultiplied(self.cursor.r(), self.cursor.g(), self.cursor.b(), 88)
    }

    /// 256 色索引 → RGB。
    pub fn indexed(&self, idx: u8) -> Color32 {
        match idx {
            0..=15 => self.ansi[idx as usize],
            16..=231 => {
                let i = idx - 16;
                let r = i / 36;
                let g = (i % 36) / 6;
                let b = i % 6;
                let conv = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Color32::from_rgb(conv(r), conv(g), conv(b))
            }
            232..=255 => {
                let v = 8 + (idx - 232) * 10;
                Color32::from_rgb(v, v, v)
            }
        }
    }
}

/// 可选的终端主题。
pub const TERM_THEMES: [TermTheme; 6] = [
    TermTheme {
        name: "Sun Dark",
        bg: Color32::from_rgb(0x14, 0x17, 0x29),
        fg: Color32::from_rgb(0xD7, 0xDC, 0xEB),
        cursor: Color32::from_rgb(0x6F, 0xE3, 0x9E),
        ansi: [
            Color32::from_rgb(0x23, 0x26, 0x3A),
            Color32::from_rgb(0xE0, 0x6C, 0x75),
            Color32::from_rgb(0x6B, 0xD5, 0x8F),
            Color32::from_rgb(0xE5, 0xC0, 0x7B),
            Color32::from_rgb(0x61, 0xAF, 0xEF),
            Color32::from_rgb(0xC6, 0x78, 0xDD),
            Color32::from_rgb(0x56, 0xB6, 0xC2),
            Color32::from_rgb(0xC8, 0xCC, 0xDA),
            Color32::from_rgb(0x5C, 0x63, 0x70),
            Color32::from_rgb(0xFF, 0x7B, 0x86),
            Color32::from_rgb(0x8B, 0xE9, 0xA8),
            Color32::from_rgb(0xFF, 0xD6, 0x8A),
            Color32::from_rgb(0x82, 0xC0, 0xFF),
            Color32::from_rgb(0xD8, 0x9B, 0xEA),
            Color32::from_rgb(0x7C, 0xD5, 0xE0),
            Color32::from_rgb(0xFF, 0xFF, 0xFF),
        ],
    },
    TermTheme {
        name: "Tokyo Night",
        bg: Color32::from_rgb(0x1A, 0x1B, 0x26),
        fg: Color32::from_rgb(0xC0, 0xCA, 0xF5),
        cursor: Color32::from_rgb(0x7A, 0xA2, 0xF7),
        ansi: [
            Color32::from_rgb(0x15, 0x16, 0x1E),
            Color32::from_rgb(0xF7, 0x76, 0x8E),
            Color32::from_rgb(0x9E, 0xCE, 0x6A),
            Color32::from_rgb(0xE0, 0xAF, 0x68),
            Color32::from_rgb(0x7A, 0xA2, 0xF7),
            Color32::from_rgb(0xBB, 0x9A, 0xF7),
            Color32::from_rgb(0x7D, 0xCF, 0xFF),
            Color32::from_rgb(0xA9, 0xB1, 0xD6),
            Color32::from_rgb(0x41, 0x48, 0x68),
            Color32::from_rgb(0xF7, 0x76, 0x8E),
            Color32::from_rgb(0x9E, 0xCE, 0x6A),
            Color32::from_rgb(0xE0, 0xAF, 0x68),
            Color32::from_rgb(0x7A, 0xA2, 0xF7),
            Color32::from_rgb(0xBB, 0x9A, 0xF7),
            Color32::from_rgb(0x7D, 0xCF, 0xFF),
            Color32::from_rgb(0xC0, 0xCA, 0xF5),
        ],
    },
    TermTheme {
        name: "Catppuccin Mocha",
        bg: Color32::from_rgb(0x1E, 0x1E, 0x2E),
        fg: Color32::from_rgb(0xCD, 0xD6, 0xF4),
        cursor: Color32::from_rgb(0xF5, 0xE0, 0xDC),
        ansi: [
            Color32::from_rgb(0x45, 0x47, 0x5A),
            Color32::from_rgb(0xF3, 0x8B, 0xA8),
            Color32::from_rgb(0xA6, 0xE3, 0xA1),
            Color32::from_rgb(0xF9, 0xE2, 0xAF),
            Color32::from_rgb(0x89, 0xB4, 0xFA),
            Color32::from_rgb(0xF5, 0xC2, 0xE7),
            Color32::from_rgb(0x94, 0xE2, 0xD5),
            Color32::from_rgb(0xBA, 0xC2, 0xDE),
            Color32::from_rgb(0x58, 0x5B, 0x70),
            Color32::from_rgb(0xF3, 0x8B, 0xA8),
            Color32::from_rgb(0xA6, 0xE3, 0xA1),
            Color32::from_rgb(0xF9, 0xE2, 0xAF),
            Color32::from_rgb(0x89, 0xB4, 0xFA),
            Color32::from_rgb(0xF5, 0xC2, 0xE7),
            Color32::from_rgb(0x94, 0xE2, 0xD5),
            Color32::from_rgb(0xA6, 0xAD, 0xC8),
        ],
    },
    TermTheme {
        name: "Gruvbox Dark",
        bg: Color32::from_rgb(0x28, 0x28, 0x28),
        fg: Color32::from_rgb(0xEB, 0xDB, 0xB2),
        cursor: Color32::from_rgb(0xFE, 0x80, 0x19),
        ansi: [
            Color32::from_rgb(0x28, 0x28, 0x28),
            Color32::from_rgb(0xCC, 0x24, 0x1D),
            Color32::from_rgb(0x98, 0x97, 0x1A),
            Color32::from_rgb(0xD7, 0x99, 0x21),
            Color32::from_rgb(0x45, 0x85, 0x88),
            Color32::from_rgb(0xB1, 0x62, 0x86),
            Color32::from_rgb(0x68, 0x9D, 0x6A),
            Color32::from_rgb(0xA8, 0x99, 0x84),
            Color32::from_rgb(0x92, 0x83, 0x74),
            Color32::from_rgb(0xFB, 0x49, 0x34),
            Color32::from_rgb(0xB8, 0xBB, 0x26),
            Color32::from_rgb(0xFA, 0xBD, 0x2F),
            Color32::from_rgb(0x83, 0xA5, 0x98),
            Color32::from_rgb(0xD3, 0x86, 0x9B),
            Color32::from_rgb(0x8E, 0xC0, 0x7C),
            Color32::from_rgb(0xEB, 0xDB, 0xB2),
        ],
    },
    TermTheme {
        name: "Solarized Light",
        bg: Color32::from_rgb(0xFD, 0xF6, 0xE3),
        fg: Color32::from_rgb(0x65, 0x7B, 0x83),
        cursor: Color32::from_rgb(0x58, 0x6E, 0x75),
        ansi: [
            Color32::from_rgb(0x07, 0x36, 0x42),
            Color32::from_rgb(0xDC, 0x32, 0x2F),
            Color32::from_rgb(0x85, 0x99, 0x00),
            Color32::from_rgb(0xB5, 0x89, 0x00),
            Color32::from_rgb(0x26, 0x8B, 0xD2),
            Color32::from_rgb(0xD3, 0x36, 0x82),
            Color32::from_rgb(0x2A, 0xA1, 0x98),
            Color32::from_rgb(0xEE, 0xE8, 0xD5),
            Color32::from_rgb(0x00, 0x2B, 0x36),
            Color32::from_rgb(0xCB, 0x4B, 0x16),
            Color32::from_rgb(0x58, 0x6E, 0x75),
            Color32::from_rgb(0x65, 0x7B, 0x83),
            Color32::from_rgb(0x83, 0x94, 0x96),
            Color32::from_rgb(0x6C, 0x71, 0xC4),
            Color32::from_rgb(0x93, 0xA1, 0xA1),
            Color32::from_rgb(0xFD, 0xF6, 0xE3),
        ],
    },
    TermTheme {
        name: "Dracula",
        bg: Color32::from_rgb(0x28, 0x2A, 0x36),
        fg: Color32::from_rgb(0xF8, 0xF8, 0xF2),
        cursor: Color32::from_rgb(0xF8, 0xF8, 0xF2),
        ansi: [
            Color32::from_rgb(0x21, 0x22, 0x2C),
            Color32::from_rgb(0xFF, 0x55, 0x55),
            Color32::from_rgb(0x50, 0xFA, 0x7B),
            Color32::from_rgb(0xF1, 0xFA, 0x8C),
            Color32::from_rgb(0xBD, 0x93, 0xF9),
            Color32::from_rgb(0xFF, 0x79, 0xC6),
            Color32::from_rgb(0x8B, 0xE9, 0xFD),
            Color32::from_rgb(0xF8, 0xF8, 0xF2),
            Color32::from_rgb(0x62, 0x72, 0xA4),
            Color32::from_rgb(0xFF, 0x6E, 0x6E),
            Color32::from_rgb(0x69, 0xFF, 0x94),
            Color32::from_rgb(0xFF, 0xFF, 0xA5),
            Color32::from_rgb(0xD6, 0xAC, 0xFF),
            Color32::from_rgb(0xFF, 0x92, 0xDF),
            Color32::from_rgb(0xA4, 0xFF, 0xFF),
            Color32::from_rgb(0xFF, 0xFF, 0xFF),
        ],
    },
];

/// 头像可选颜色。
pub const AVATAR_COLORS: [Color32; 8] = [
    Palette::ACCENT,
    Palette::PURPLE,
    Palette::GREEN,
    Palette::AMBER,
    Palette::CYAN,
    Palette::PINK,
    Palette::ORANGE,
    Palette::RED,
];

/// 根据字符串稳定地挑选一个头像色。
pub fn avatar_color(seed: &str) -> Color32 {
    let mut h: u32 = 2166136261;
    for b in seed.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    AVATAR_COLORS[(h as usize) % AVATAR_COLORS.len()]
}

/// 解析 `#rrggbb` 颜色。
pub fn parse_hex(s: &str) -> Option<Color32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some(Color32::from_rgb(r, g, b))
}

/// 安装字体与全局样式。
pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);

    ctx.set_theme(egui::ThemePreference::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.visuals = make_visuals();
    style.text_styles = [
        (
            egui::TextStyle::Heading,
            egui::FontId::new(18.0, FontFamily::Proportional),
        ),
        (
            egui::TextStyle::Body,
            egui::FontId::new(13.0, FontFamily::Proportional),
        ),
        (
            egui::TextStyle::Monospace,
            egui::FontId::new(13.0, FontFamily::Monospace),
        ),
        (
            egui::TextStyle::Button,
            egui::FontId::new(13.0, FontFamily::Proportional),
        ),
        (
            egui::TextStyle::Small,
            egui::FontId::new(11.5, FontFamily::Proportional),
        ),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.window_margin = egui::Margin::same(18);
    style.spacing.menu_margin = egui::Margin::same(8);
    style.spacing.interact_size.y = 28.0;
    let mut scroll = egui::style::ScrollStyle::thin();
    scroll.floating = true;
    style.spacing.scroll = scroll;
    ctx.set_style_of(egui::Theme::Dark, style);
}

fn make_visuals() -> Visuals {
    let mut v = Visuals::dark();
    v.panel_fill = Palette::BG_WINDOW;
    v.window_fill = Palette::BG_WINDOW;
    v.window_stroke = Stroke::new(1.0, Palette::BORDER);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = Palette::BG_INPUT;
    v.faint_bg_color = Palette::BG_CARD;
    v.override_text_color = Some(Palette::TEXT);
    // egui 的 TextEdit 占位符固定取 weak_text_color（会忽略 hint_text 自带颜色）。
    v.weak_text_color = Some(Palette::PLACEHOLDER);
    v.hyperlink_color = Palette::ACCENT_HOVER;
    v.selection.bg_fill = Color32::from_rgba_unmultiplied(0x4C, 0x7D, 0xF7, 120);
    v.selection.stroke = Stroke::new(1.0, Palette::ACCENT_HOVER);
    v.error_fg_color = Palette::RED;
    v.warn_fg_color = Palette::AMBER;

    let r = CornerRadius::same(8);
    v.widgets.noninteractive.bg_fill = Palette::BG_WINDOW;
    v.widgets.noninteractive.weak_bg_fill = Palette::BG_WINDOW;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Palette::BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Palette::TEXT_DIM);
    v.widgets.noninteractive.corner_radius = r;

    v.widgets.inactive.bg_fill = Palette::BG_CARD;
    v.widgets.inactive.weak_bg_fill = Palette::BG_CARD;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, Palette::BORDER);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, Palette::TEXT);
    v.widgets.inactive.corner_radius = r;

    v.widgets.hovered.bg_fill = Palette::BG_CARD_HOVER;
    v.widgets.hovered.weak_bg_fill = Palette::BG_CARD_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x55, 0x5B, 0x77));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, Palette::TEXT);
    v.widgets.hovered.corner_radius = r;

    v.widgets.active.bg_fill = Palette::ACCENT;
    v.widgets.active.weak_bg_fill = Palette::ACCENT;
    v.widgets.active.bg_stroke = Stroke::new(1.0, Palette::ACCENT_HOVER);
    v.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    v.widgets.active.corner_radius = r;

    v.widgets.open.bg_fill = Palette::BG_CARD_HOVER;
    v.widgets.open.weak_bg_fill = Palette::BG_CARD_HOVER;
    v.widgets.open.bg_stroke = Stroke::new(1.0, Palette::BORDER_STRONG);
    v.widgets.open.fg_stroke = Stroke::new(1.0, Palette::TEXT);
    v.widgets.open.corner_radius = r;
    v
}

/// 字体候选：(路径, 集合内索引)。
type FontCandidate = (&'static str, u32);

fn first_font_with_index(candidates: &[FontCandidate]) -> Option<(Vec<u8>, u32)> {
    candidates
        .iter()
        .find_map(|(path, idx)| std::fs::read(path).ok().map(|b| (b, *idx)))
}

/// 内置 Inter 字体（SIL OFL 1.1，见 assets/fonts/Inter-LICENSE.txt）。
const INTER_REGULAR: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
const INTER_MEDIUM: &[u8] = include_bytes!("../assets/fonts/Inter-Medium.ttf");
const INTER_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");

// 两个内置字体家族共用 SIL OFL 1.1，随应用提供完整许可文本。
pub const FONT_LICENSE: &str = concat!(
    "Copyright 2020 The JetBrains Mono Project Authors (https://github.com/JetBrains/JetBrainsMono)\n",
    include_str!("../assets/fonts/Inter-LICENSE.txt"),
);

pub fn terminal_font(size: f32, ligatures: bool) -> egui::FontId {
    if ligatures {
        egui::FontId::new(
            size,
            FontFamily::Name(betamax_fonts::JETBRAINS_MONO_FAMILY.into()),
        )
    } else {
        egui::FontId::monospace(size)
    }
}

// 在两列里留出上下行和左右字形的间距。
pub const TERMINAL_CJK_SCALE: f32 = 1.1;
const MONO_ITALIC: &str = "sun-mono-italic";
const LIGATURE_ITALIC: &str = "JetBrains Mono Italic";

pub fn terminal_italic(size: f32, ligatures: bool) -> egui::FontId {
    let name = if ligatures {
        LIGATURE_ITALIC
    } else {
        MONO_ITALIC
    };
    egui::FontId::new(size, FontFamily::Name(name.into()))
}

// 集合内不假定字形顺序，只匹配当前等宽字体同字重的斜体。
fn system_italic(regular: &FontData, path: &str, sibling: Option<&str>) -> Option<FontData> {
    use skrifa::{attribute::Style, FontRef, MetadataProvider};
    let weight = FontRef::from_index(regular.bytes(), regular.index)
        .ok()?
        .attributes()
        .weight;
    let data = if let Some(name) = sibling {
        let path = std::path::Path::new(path).with_file_name(name);
        FontData::from_owned(std::fs::read(path).ok()?)
    } else {
        regular.clone()
    };
    let face = FontRef::fonts(data.bytes()).flatten().find(|face| {
        let attrs = face.attributes();
        attrs.style != Style::Normal && attrs.weight == weight
    })?;
    Some(FontData {
        index: face.ttc_index().unwrap_or(0),
        ..data
    })
}

// 斜体单独注册，不带正体回退，以便精确判断哪些字符需要合成。
fn install_italic(fonts: &mut FontDefinitions, name: &str, data: FontData) {
    fonts.font_data.insert(name.into(), Arc::new(data));
    fonts
        .families
        .insert(FontFamily::Name(name.into()), vec![name.into()]);
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // 默认字体列表里的 emoji 回退（去掉 Ubuntu / Hack，让 Inter 接管拉丁字符）。
    let emoji: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|n| n.to_lowercase().contains("emoji"))
        .collect();

    // Inter：Regular / Medium / SemiBold 三个字重。
    fonts.font_data.insert(
        "inter-regular".into(),
        Arc::new(FontData::from_static(INTER_REGULAR)),
    );
    fonts.font_data.insert(
        "inter-medium".into(),
        Arc::new(FontData::from_static(INTER_MEDIUM)),
    );
    fonts.font_data.insert(
        "inter-semibold".into(),
        Arc::new(FontData::from_static(INTER_SEMIBOLD)),
    );

    // 等宽字体：优先系统原生等宽字体（Menlo / SF Mono / Consolas / DejaVu）。
    let mono_candidates = [
        ("/System/Library/Fonts/Menlo.ttc", None),
        (
            "/System/Library/Fonts/SFNSMono.ttf",
            Some("SFNSMonoItalic.ttf"),
        ),
        ("/System/Library/Fonts/Supplemental/Menlo.ttc", None),
        ("C:\\Windows\\Fonts\\consola.ttf", Some("consolai.ttf")),
        (
            "C:\\Windows\\Fonts\\cascadia-mono.ttf",
            Some("cascadia-mono-italic.ttf"),
        ),
        (
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            Some("DejaVuSansMono-Oblique.ttf"),
        ),
        (
            "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
            Some("LiberationMono-Italic.ttf"),
        ),
        (
            "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
            Some("NotoSansMono-Italic.ttf"),
        ),
    ];
    let mut mono_family = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    for (path, sibling) in mono_candidates {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let data = FontData::from_owned(bytes);
        if let Some(italic) = system_italic(&data, path, sibling) {
            install_italic(&mut fonts, MONO_ITALIC, italic);
        }
        fonts.font_data.insert("sun-mono".into(), Arc::new(data));
        mono_family.insert(0, "sun-mono".into());
        break;
    }

    // 中文字体：界面与终端共用，作为回退字体。
    let cjk_candidates: &[FontCandidate] = &[
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
        ("/System/Library/Fonts/PingFang.ttc", 0),
        ("/System/Library/Fonts/STHeiti Light.ttc", 0),
        ("/System/Library/Fonts/Supplemental/Arial Unicode.ttf", 0),
        ("C:\\Windows\\Fonts\\msyh.ttc", 0),
        ("C:\\Windows\\Fonts\\msyh.ttf", 0),
        ("C:\\Windows\\Fonts\\simhei.ttf", 0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0),
        ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
        (
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
            0,
        ),
    ];
    let mut cjk_name: Option<String> = None;
    if let Some((bytes, index)) = first_font_with_index(cjk_candidates) {
        // 界面用：原始比例。
        let mut prop = FontData::from_owned(bytes.clone());
        prop.index = index;
        fonts.font_data.insert("sun-cjk".into(), Arc::new(prop));
        cjk_name = Some("sun-cjk".into());

        // 终端中文回退，绘制时在两个半角单元内居中。
        let mut mono = FontData::from_owned(bytes);
        mono.index = index;
        mono.tweak.scale = TERMINAL_CJK_SCALE;
        fonts
            .font_data
            .insert("sun-cjk-mono".into(), Arc::new(mono));
        mono_family.push("sun-cjk-mono".into());
    }
    // 编程连字只替换终端的首选字体，保留系统等宽与中文回退。
    let name = betamax_fonts::JETBRAINS_MONO_FAMILY;
    fonts.font_data.insert(
        name.into(),
        Arc::new(FontData::from_static(betamax_fonts::JETBRAINS_MONO)),
    );
    install_italic(
        &mut fonts,
        LIGATURE_ITALIC,
        FontData::from_static(betamax_fonts::JETBRAINS_MONO_ITALIC),
    );
    let mut ligature_family = mono_family.clone();
    ligature_family.insert(0, name.into());
    fonts
        .families
        .insert(FontFamily::Name(name.into()), ligature_family);
    fonts.families.insert(FontFamily::Monospace, mono_family);

    // 比例字体家族：Inter + 中文回退 + emoji。
    let build = |primary: &str| {
        let mut list = vec![primary.to_string()];
        if let Some(cjk) = &cjk_name {
            list.push(cjk.clone());
        }
        list.extend(emoji.iter().cloned());
        list
    };
    fonts
        .families
        .insert(FontFamily::Proportional, build("inter-regular"));
    fonts.families.insert(
        FontFamily::Name("inter-medium".into()),
        build("inter-medium"),
    );
    fonts.families.insert(
        FontFamily::Name("inter-semibold".into()),
        build("inter-semibold"),
    );

    ctx.set_fonts(fonts);
}
