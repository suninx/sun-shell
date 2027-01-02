//! 软件主题、中文字体与独立的终端调色板。

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Visuals,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AppTheme {
    ModernDark,
    ModernLight,
    #[default]
    GlassDark,
    GlassLight,
}

impl AppTheme {
    pub const ALL: [Self; 4] = [
        Self::ModernDark,
        Self::ModernLight,
        Self::GlassDark,
        Self::GlassLight,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::ModernDark => "现代黑",
            Self::ModernLight => "现代白",
            Self::GlassDark => "暮蓝玻璃",
            Self::GlassLight => "晨光玻璃",
        }
    }

    pub fn palette(self) -> &'static Palette {
        match self {
            Self::ModernDark => &MODERN_DARK,
            Self::ModernLight => &MODERN_LIGHT,
            Self::GlassDark => &GLASS_DARK,
            Self::GlassLight => &GLASS_LIGHT,
        }
    }
}

/// 各窗口共用当前 Context 的调色板，预览和测试实例互不影响。
pub fn palette(ctx: &egui::Context) -> Palette {
    ctx.data(|data| data.get_temp(egui::Id::unique("app_palette")))
        .unwrap_or_else(|| *AppTheme::default().palette())
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
    pub bg_top: Color32,
    pub bg_window: Color32,
    pub bg_sidebar: Color32,
    pub bg_panel: Color32,
    pub bg_card: Color32,
    pub bg_card_hover: Color32,
    pub bg_input: Color32,
    pub bg_search: Color32,
    pub bg_btn_muted: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub border_input: Color32,
    pub focus: Color32,
    pub placeholder: Color32,
    pub search_placeholder: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_sub: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub button_hover: Color32,
    pub selected: Color32,
    pub green: Color32,
    pub red: Color32,
    pub amber: Color32,
    pub purple: Color32,
    pub cyan: Color32,
}

impl Palette {
    /// 只在切换时同步 egui 控件与自绘控件，已创建的主视口也在当前帧生效。
    pub fn apply(&self, ui: &mut egui::Ui) {
        if palette(ui.ctx()) != *self {
            set_palette(ui.ctx(), self);
            ui.set_style(ui.ctx().global_style());
        }
    }

    pub fn overlay(&self, alpha: u8) -> Color32 {
        if self.dark {
            Color32::from_white_alpha(alpha)
        } else {
            Color32::from_black_alpha(alpha)
        }
    }

    pub fn error_bg(&self) -> Color32 {
        lerp_color(self.bg_panel, self.red, 0.10)
    }
}

// 现代黑与现代白使用中性的工具栏和编辑区，蓝色表示选中或可交互状态。
const MODERN_DARK: Palette = Palette {
    dark: true,
    bg_top: rgb(0x2B2D30),
    bg_window: rgb(0x1E1F22),
    bg_sidebar: rgb(0x2B2D30),
    bg_panel: rgb(0x2B2D30),
    bg_card: rgb(0x2B2D30),
    bg_card_hover: rgb(0x393B40),
    bg_input: rgb(0x1E1F22),
    bg_search: rgb(0x393B40),
    bg_btn_muted: rgb(0x43454A),
    border: rgb(0x393B40),
    border_strong: rgb(0x6F737A),
    border_input: rgb(0x54575C),
    focus: rgb(0x548AF7),
    placeholder: rgb(0x989DA5),
    search_placeholder: rgb(0xA8ADB5),
    text: rgb(0xDFE1E5),
    text_dim: rgb(0xBEC0C5),
    text_sub: rgb(0xA8ADBD),
    text_faint: rgb(0x969CA6),
    accent: rgb(0x326EE6),
    accent_hover: rgb(0x80AFFF),
    button_hover: rgb(0x2F65CA),
    selected: rgb(0x2E436E),
    green: rgb(0x73C991),
    red: rgb(0xFF8985),
    amber: rgb(0xF2B65A),
    purple: rgb(0xC8A8FF),
    cyan: rgb(0x6ED5EC),
};

const MODERN_LIGHT: Palette = Palette {
    dark: false,
    bg_top: rgb(0xF7F8FA),
    bg_window: rgb(0xF0F1F3),
    bg_sidebar: rgb(0xF7F8FA),
    bg_panel: rgb(0xFFFFFF),
    bg_card: rgb(0xFFFFFF),
    bg_card_hover: rgb(0xE4EDFF),
    bg_input: rgb(0xFFFFFF),
    bg_search: rgb(0xE9EBEF),
    bg_btn_muted: rgb(0xDFE2E8),
    border: rgb(0xD8DADE),
    border_strong: rgb(0x979DA8),
    border_input: rgb(0xB8BCC5),
    focus: rgb(0x3574F0),
    placeholder: rgb(0x666D79),
    search_placeholder: rgb(0x5E6572),
    text: rgb(0x1F2329),
    text_dim: rgb(0x464B54),
    text_sub: rgb(0x565C67),
    text_faint: rgb(0x666D78),
    accent: rgb(0x316BD8),
    accent_hover: rgb(0x215CC5),
    button_hover: rgb(0x255DBE),
    selected: rgb(0xD4E2FF),
    green: rgb(0x146B40),
    red: rgb(0xB42931),
    amber: rgb(0x884600),
    purple: rgb(0x7043B0),
    cyan: rgb(0x006B83),
};

// 蓝、青、紫三处光色沿用锁屏的方向，面板和弹窗使用不透明底色。
const GLASS_DARK: Palette = Palette {
    dark: true,
    bg_top: rgb(0x151B34),
    bg_window: rgb(0x14192F),
    bg_sidebar: Color32::from_rgba_premultiplied(22, 29, 55, 166),
    bg_panel: rgb(0x212944),
    bg_card: Color32::from_rgba_premultiplied(42, 50, 77, 195),
    bg_card_hover: rgb(0x3D4D78),
    bg_input: rgb(0x171E36),
    bg_search: rgb(0x364467),
    bg_btn_muted: rgb(0x404F75),
    border: rgb(0x384569),
    border_strong: rgb(0x667AA4),
    border_input: rgb(0x4D5D85),
    focus: rgb(0x76AEFF),
    placeholder: rgb(0xA0AEC9),
    search_placeholder: rgb(0xBECBE6),
    text: rgb(0xF4F6FB),
    text_dim: rgb(0xC6D2EF),
    text_sub: rgb(0xB5C3E2),
    text_faint: rgb(0xA6B4D4),
    accent: rgb(0x406FE6),
    accent_hover: rgb(0x96BEFF),
    button_hover: rgb(0x345FCF),
    selected: rgb(0x3B5286),
    green: rgb(0x64E4B6),
    red: rgb(0xFF999E),
    amber: rgb(0xFFD078),
    purple: rgb(0xCFB4FF),
    cyan: rgb(0x72E2FF),
};

const GLASS_LIGHT: Palette = Palette {
    bg_top: rgb(0xE5EDFF),
    bg_window: rgb(0xEBF2FF),
    bg_sidebar: Color32::from_rgba_premultiplied(155, 160, 166, 166),
    bg_panel: rgb(0xF5F8FF),
    bg_card: Color32::from_rgba_premultiplied(195, 198, 201, 201),
    bg_card_hover: rgb(0xE4ECFF),
    bg_input: rgb(0xFFFFFF),
    bg_search: rgb(0xFFFFFF),
    bg_btn_muted: rgb(0xD4E0F7),
    border: rgb(0xC4D2EA),
    border_strong: rgb(0x8496BB),
    border_input: rgb(0xA2B4D6),
    focus: rgb(0x406FE6),
    placeholder: rgb(0x627293),
    search_placeholder: rgb(0x607090),
    text: rgb(0x192743),
    text_dim: rgb(0x3B4E72),
    text_sub: rgb(0x4E6185),
    text_faint: rgb(0x566786),
    accent: rgb(0x435DD6),
    accent_hover: rgb(0x334DC3),
    button_hover: rgb(0x344DBF),
    selected: rgb(0xC5D6FF),
    ..MODERN_LIGHT
};

pub fn background(ui: &egui::Ui, theme: AppTheme) {
    paint_background(ui.painter(), ui.max_rect(), 0., theme);
}

/// 终端页面使用终端主题的纯色背景，避免软件主题渐变露在终端周围。
pub fn terminal_background(ui: &egui::Ui, theme: &TermTheme) {
    ui.painter().rect_filled(ui.max_rect(), 0., theme.bg);
}

/// 窗口和主题预览共用同一张渐变纹理，不读取窗口内容。
pub fn paint_background(painter: &egui::Painter, rect: egui::Rect, radius: f32, theme: AppTheme) {
    let ctx = painter.ctx();
    let lights = match theme {
        AppTheme::GlassDark => [0x294475, 0x403464, 0x1E394E],
        AppTheme::GlassLight => [0xCEDFFF, 0xE0D7FB, 0xCBECEF],
        _ => {
            painter.rect_filled(rect, radius, theme.palette().bg_window);
            return;
        }
    };
    let key = egui::Id::unique("app_backdrop").with(theme);
    let texture = ctx
        .data(|data| data.get_temp::<egui::TextureHandle>(key))
        .unwrap_or_else(|| {
            let mut image = egui::ColorImage::filled([128, 80], theme.palette().bg_window);
            for (i, pixel) in image.pixels_mut().iter_mut().enumerate() {
                let x = (i % 128) as f32 / 127.;
                let y = (i / 128) as f32 / 79.;
                for ((cx, cy), color) in [(0.22, 0.12), (0.81, 0.87), (0.02, 0.93)]
                    .into_iter()
                    .zip(lights)
                {
                    let weight = (-6. * ((x - cx).powi(2) + (y - cy).powi(2))).exp();
                    *pixel = lerp_color(*pixel, rgb(color), weight);
                }
            }
            let texture = ctx.load_texture("app_backdrop", image, egui::TextureOptions::LINEAR);
            ctx.data_mut(|data| data.insert_temp(key, texture.clone()));
            texture
        });
    painter.add(
        egui::epaint::RectShape::filled(rect, radius, Color32::WHITE).with_texture(
            texture.id(),
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
        ),
    );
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
    /// 侧边栏中的分组标题。
    pub category: &'static str,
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

    /// 把终端背景和 ANSI 色转换成终端页面使用的界面调色板。
    ///
    /// 终端页的顶栏、标签、状态栏和外观抽屉使用这张调色板，其他页面仍使用
    /// `AppTheme` 的调色板。颜色只在当前帧写入 egui Context，不会持久化软件主题。
    pub fn ui_palette(&self) -> Palette {
        let bg_luma =
            0.2126 * self.bg.r() as f32 + 0.7152 * self.bg.g() as f32 + 0.0722 * self.bg.b() as f32;
        let dark = bg_luma < 150.0;
        let surface = if dark {
            lerp_color(self.bg, self.fg, 0.08)
        } else {
            lerp_color(self.bg, Color32::BLACK, 0.06)
        };
        let surface_hover = if dark {
            lerp_color(self.bg, self.fg, 0.15)
        } else {
            lerp_color(self.bg, self.cursor, 0.14)
        };
        let input = if dark {
            lerp_color(self.bg, Color32::BLACK, 0.10)
        } else {
            lerp_color(self.bg, Color32::WHITE, 0.20)
        };
        let search = if dark {
            lerp_color(self.bg, self.fg, 0.16)
        } else {
            lerp_color(self.bg, Color32::BLACK, 0.08)
        };
        let muted_button = if dark {
            lerp_color(self.bg, self.fg, 0.20)
        } else {
            lerp_color(self.bg, Color32::BLACK, 0.12)
        };
        let border = if dark {
            lerp_color(self.bg, self.fg, 0.22)
        } else {
            lerp_color(self.bg, Color32::BLACK, 0.15)
        };
        let text_dim = self.fg.gamma_multiply(if dark { 0.78 } else { 0.72 });
        let text_sub = self.fg.gamma_multiply(if dark { 0.64 } else { 0.58 });
        let text_faint = self.fg.gamma_multiply(if dark { 0.48 } else { 0.46 });
        Palette {
            dark,
            bg_top: self.bg,
            bg_window: self.bg,
            bg_sidebar: surface,
            bg_panel: surface,
            bg_card: surface,
            bg_card_hover: surface_hover,
            bg_input: input,
            bg_search: search,
            bg_btn_muted: muted_button,
            border,
            border_strong: self.cursor,
            border_input: self.cursor,
            focus: self.cursor,
            placeholder: text_sub,
            search_placeholder: text_dim,
            text: self.fg,
            text_dim,
            text_sub,
            text_faint,
            accent: self.ansi[4],
            accent_hover: self.ansi[12],
            button_hover: self.ansi[4],
            selected: self.cursor.gamma_multiply(if dark { 0.30 } else { 0.18 }),
            green: self.ansi[10],
            red: self.ansi[9],
            amber: self.ansi[11],
            purple: self.ansi[13],
            cyan: self.ansi[14],
        }
    }
}

/// 可选的终端主题。
pub const TERM_THEMES: [TermTheme; 26] = [
    TermTheme {
        category: "开源风格",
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
        category: "开源风格",
        name: "Tokyo Night Light",
        bg: Color32::from_rgb(0xE1, 0xE2, 0xE7),
        fg: Color32::from_rgb(0x37, 0x60, 0xBF),
        cursor: Color32::from_rgb(0x2E, 0x7D, 0xE9),
        ansi: [
            Color32::from_rgb(0x0F, 0x0F, 0x14),
            Color32::from_rgb(0xF5, 0x2A, 0x65),
            Color32::from_rgb(0x58, 0x75, 0x39),
            Color32::from_rgb(0x8C, 0x6C, 0x3E),
            Color32::from_rgb(0x2E, 0x7D, 0xE9),
            Color32::from_rgb(0x98, 0x54, 0xF1),
            Color32::from_rgb(0x00, 0x71, 0x97),
            Color32::from_rgb(0x61, 0x72, 0xB0),
            Color32::from_rgb(0xA8, 0xB1, 0xC2),
            Color32::from_rgb(0xF5, 0x2A, 0x65),
            Color32::from_rgb(0x58, 0x75, 0x39),
            Color32::from_rgb(0x8C, 0x6C, 0x3E),
            Color32::from_rgb(0x2E, 0x7D, 0xE9),
            Color32::from_rgb(0x98, 0x54, 0xF1),
            Color32::from_rgb(0x00, 0x71, 0x97),
            Color32::from_rgb(0x37, 0x60, 0xBF),
        ],
    },
    TermTheme {
        category: "开源风格",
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
        category: "开源风格",
        name: "Catppuccin Latte",
        bg: Color32::from_rgb(0xEF, 0xF1, 0xF5),
        fg: Color32::from_rgb(0x4C, 0x4F, 0x69),
        cursor: Color32::from_rgb(0xDC, 0x8A, 0x78),
        ansi: [
            Color32::from_rgb(0x5C, 0x5F, 0x77),
            Color32::from_rgb(0xD2, 0x0F, 0x39),
            Color32::from_rgb(0x40, 0xA0, 0x2B),
            Color32::from_rgb(0xDF, 0x8E, 0x1D),
            Color32::from_rgb(0x1E, 0x66, 0xF5),
            Color32::from_rgb(0xEA, 0x76, 0xCB),
            Color32::from_rgb(0x17, 0x92, 0x99),
            Color32::from_rgb(0xAC, 0xB0, 0xBE),
            Color32::from_rgb(0x6C, 0x6F, 0x85),
            Color32::from_rgb(0xD2, 0x0F, 0x39),
            Color32::from_rgb(0x40, 0xA0, 0x2B),
            Color32::from_rgb(0xDF, 0x8E, 0x1D),
            Color32::from_rgb(0x1E, 0x66, 0xF5),
            Color32::from_rgb(0xEA, 0x76, 0xCB),
            Color32::from_rgb(0x17, 0x92, 0x99),
            Color32::from_rgb(0xBC, 0xC0, 0xCC),
        ],
    },
    TermTheme {
        category: "开源风格",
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
        category: "开源风格",
        name: "Gruvbox Light",
        bg: Color32::from_rgb(0xFB, 0xF1, 0xC7),
        fg: Color32::from_rgb(0x3C, 0x38, 0x36),
        cursor: Color32::from_rgb(0xAF, 0x3A, 0x03),
        ansi: [
            Color32::from_rgb(0x3C, 0x38, 0x36),
            Color32::from_rgb(0x9D, 0x00, 0x06),
            Color32::from_rgb(0x79, 0x74, 0x0E),
            Color32::from_rgb(0xB5, 0x76, 0x14),
            Color32::from_rgb(0x07, 0x66, 0x78),
            Color32::from_rgb(0x8F, 0x3F, 0x71),
            Color32::from_rgb(0x42, 0x7B, 0x58),
            Color32::from_rgb(0x92, 0x83, 0x74),
            Color32::from_rgb(0x7C, 0x6F, 0x64),
            Color32::from_rgb(0xCC, 0x24, 0x1D),
            Color32::from_rgb(0x98, 0x97, 0x1A),
            Color32::from_rgb(0xD7, 0x99, 0x21),
            Color32::from_rgb(0x45, 0x85, 0x88),
            Color32::from_rgb(0xB1, 0x62, 0x86),
            Color32::from_rgb(0x68, 0x9D, 0x6A),
            Color32::from_rgb(0xEB, 0xDB, 0xB2),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "Solarized Dark",
        bg: Color32::from_rgb(0x00, 0x2B, 0x36),
        fg: Color32::from_rgb(0xEE, 0xE8, 0xD5),
        cursor: Color32::from_rgb(0x93, 0xA1, 0xA1),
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
        category: "开源风格",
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
        category: "开源风格",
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
    TermTheme {
        category: "开源风格",
        name: "Dracula Light",
        bg: Color32::from_rgb(0xF8, 0xF8, 0xF2),
        fg: Color32::from_rgb(0x28, 0x2A, 0x36),
        cursor: Color32::from_rgb(0xBD, 0x93, 0xF9),
        ansi: [
            Color32::from_rgb(0x28, 0x2A, 0x36),
            Color32::from_rgb(0xD3, 0x2F, 0x2F),
            Color32::from_rgb(0x38, 0x8E, 0x3C),
            Color32::from_rgb(0xB8, 0x86, 0x0B),
            Color32::from_rgb(0x19, 0x76, 0xD2),
            Color32::from_rgb(0x7B, 0x1F, 0xA2),
            Color32::from_rgb(0x00, 0x83, 0x8F),
            Color32::from_rgb(0x62, 0x72, 0xA4),
            Color32::from_rgb(0x44, 0x47, 0x5A),
            Color32::from_rgb(0xE5, 0x39, 0x35),
            Color32::from_rgb(0x43, 0xA0, 0x47),
            Color32::from_rgb(0xFD, 0xD8, 0x35),
            Color32::from_rgb(0x21, 0x96, 0xF3),
            Color32::from_rgb(0x9C, 0x27, 0xB0),
            Color32::from_rgb(0x00, 0xAC, 0xC1),
            Color32::from_rgb(0x28, 0x2A, 0x36),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "Nord",
        bg: Color32::from_rgb(0x2E, 0x34, 0x40),
        fg: Color32::from_rgb(0xD8, 0xDE, 0xE9),
        cursor: Color32::from_rgb(0x88, 0xC0, 0xD0),
        ansi: [
            Color32::from_rgb(0x3B, 0x42, 0x52),
            Color32::from_rgb(0xBF, 0x61, 0x6A),
            Color32::from_rgb(0xA3, 0xBE, 0x8C),
            Color32::from_rgb(0xEB, 0xCB, 0x8B),
            Color32::from_rgb(0x81, 0xA1, 0xC1),
            Color32::from_rgb(0xB4, 0x8E, 0xAD),
            Color32::from_rgb(0x88, 0xC0, 0xD0),
            Color32::from_rgb(0xE5, 0xE9, 0xF0),
            Color32::from_rgb(0x4C, 0x56, 0x6A),
            Color32::from_rgb(0xBF, 0x61, 0x6A),
            Color32::from_rgb(0xA3, 0xBE, 0x8C),
            Color32::from_rgb(0xEB, 0xCB, 0x8B),
            Color32::from_rgb(0x81, 0xA1, 0xC1),
            Color32::from_rgb(0xB4, 0x8E, 0xAD),
            Color32::from_rgb(0x8F, 0xBC, 0xBB),
            Color32::from_rgb(0xEC, 0xEF, 0xF4),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "Nord Light",
        bg: Color32::from_rgb(0xEC, 0xEF, 0xF4),
        fg: Color32::from_rgb(0x2E, 0x34, 0x40),
        cursor: Color32::from_rgb(0x5E, 0x81, 0xAC),
        ansi: [
            Color32::from_rgb(0x3B, 0x42, 0x52),
            Color32::from_rgb(0xBF, 0x61, 0x6A),
            Color32::from_rgb(0xA3, 0xBE, 0x8C),
            Color32::from_rgb(0xD0, 0x87, 0x70),
            Color32::from_rgb(0x5E, 0x81, 0xAC),
            Color32::from_rgb(0xB4, 0x8E, 0xAD),
            Color32::from_rgb(0x88, 0xC0, 0xD0),
            Color32::from_rgb(0x4C, 0x56, 0x6A),
            Color32::from_rgb(0x4C, 0x56, 0x6A),
            Color32::from_rgb(0xBF, 0x61, 0x6A),
            Color32::from_rgb(0xA3, 0xBE, 0x8C),
            Color32::from_rgb(0xD0, 0x87, 0x70),
            Color32::from_rgb(0x81, 0xA1, 0xC1),
            Color32::from_rgb(0xB4, 0x8E, 0xAD),
            Color32::from_rgb(0x8F, 0xBC, 0xBB),
            Color32::from_rgb(0x2E, 0x34, 0x40),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "One Dark",
        bg: Color32::from_rgb(0x28, 0x2C, 0x34),
        fg: Color32::from_rgb(0xAB, 0xB2, 0xBF),
        cursor: Color32::from_rgb(0x52, 0x8B, 0xFF),
        ansi: [
            Color32::from_rgb(0x28, 0x2C, 0x34),
            Color32::from_rgb(0xE0, 0x6C, 0x75),
            Color32::from_rgb(0x98, 0xC3, 0x79),
            Color32::from_rgb(0xD1, 0x9A, 0x66),
            Color32::from_rgb(0x61, 0xAF, 0xEF),
            Color32::from_rgb(0xC6, 0x78, 0xDD),
            Color32::from_rgb(0x56, 0xB6, 0xC2),
            Color32::from_rgb(0xAB, 0xB2, 0xBF),
            Color32::from_rgb(0x5C, 0x63, 0x70),
            Color32::from_rgb(0xE0, 0x6C, 0x75),
            Color32::from_rgb(0x98, 0xC3, 0x79),
            Color32::from_rgb(0xE5, 0xC0, 0x7B),
            Color32::from_rgb(0x61, 0xAF, 0xEF),
            Color32::from_rgb(0xC6, 0x78, 0xDD),
            Color32::from_rgb(0x56, 0xB6, 0xC2),
            Color32::from_rgb(0xFF, 0xFF, 0xFF),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "One Light",
        bg: Color32::from_rgb(0xFA, 0xFA, 0xFA),
        fg: Color32::from_rgb(0x38, 0x3A, 0x42),
        cursor: Color32::from_rgb(0x40, 0x78, 0xF2),
        ansi: [
            Color32::from_rgb(0x38, 0x3A, 0x42),
            Color32::from_rgb(0xE4, 0x56, 0x49),
            Color32::from_rgb(0x50, 0xA1, 0x4F),
            Color32::from_rgb(0xC1, 0x84, 0x01),
            Color32::from_rgb(0x40, 0x78, 0xF2),
            Color32::from_rgb(0xA6, 0x26, 0xA4),
            Color32::from_rgb(0x01, 0x84, 0xBC),
            Color32::from_rgb(0xA0, 0xA1, 0xA7),
            Color32::from_rgb(0x4F, 0x52, 0x5E),
            Color32::from_rgb(0xCA, 0x12, 0x43),
            Color32::from_rgb(0x40, 0xA0, 0x70),
            Color32::from_rgb(0x98, 0x68, 0x01),
            Color32::from_rgb(0x01, 0x84, 0xBC),
            Color32::from_rgb(0xA6, 0x26, 0xA4),
            Color32::from_rgb(0x09, 0x97, 0xB3),
            Color32::from_rgb(0xFA, 0xFA, 0xFA),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "Monokai",
        bg: Color32::from_rgb(0x27, 0x28, 0x22),
        fg: Color32::from_rgb(0xF8, 0xF8, 0xF2),
        cursor: Color32::from_rgb(0xF9, 0x26, 0x72),
        ansi: [
            Color32::from_rgb(0x27, 0x28, 0x22),
            Color32::from_rgb(0xF9, 0x26, 0x72),
            Color32::from_rgb(0xA6, 0xE2, 0x2E),
            Color32::from_rgb(0xE6, 0xDB, 0x74),
            Color32::from_rgb(0x66, 0xD9, 0xEF),
            Color32::from_rgb(0xAE, 0x81, 0xFF),
            Color32::from_rgb(0x66, 0xD9, 0xEF),
            Color32::from_rgb(0xF8, 0xF8, 0xF2),
            Color32::from_rgb(0x75, 0x71, 0x5E),
            Color32::from_rgb(0xF9, 0x26, 0x72),
            Color32::from_rgb(0xA6, 0xE2, 0x2E),
            Color32::from_rgb(0xE6, 0xDB, 0x74),
            Color32::from_rgb(0x66, 0xD9, 0xEF),
            Color32::from_rgb(0xAE, 0x81, 0xFF),
            Color32::from_rgb(0xA6, 0xE2, 0x2E),
            Color32::from_rgb(0xF9, 0xF8, 0xF5),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "Monokai Light",
        bg: Color32::from_rgb(0xFA, 0xFA, 0xF8),
        fg: Color32::from_rgb(0x27, 0x28, 0x22),
        cursor: Color32::from_rgb(0xF9, 0x26, 0x72),
        ansi: [
            Color32::from_rgb(0x27, 0x28, 0x22),
            Color32::from_rgb(0xF9, 0x26, 0x72),
            Color32::from_rgb(0x66, 0x99, 0x00),
            Color32::from_rgb(0xA6, 0x7F, 0x59),
            Color32::from_rgb(0x00, 0x66, 0xB8),
            Color32::from_rgb(0xAE, 0x81, 0xFF),
            Color32::from_rgb(0x00, 0x80, 0x80),
            Color32::from_rgb(0x75, 0x71, 0x5E),
            Color32::from_rgb(0x5E, 0x5D, 0x5A),
            Color32::from_rgb(0xF9, 0x26, 0x72),
            Color32::from_rgb(0x66, 0x99, 0x00),
            Color32::from_rgb(0xA6, 0x7F, 0x59),
            Color32::from_rgb(0x00, 0x66, 0xB8),
            Color32::from_rgb(0xAE, 0x81, 0xFF),
            Color32::from_rgb(0x00, 0x80, 0x80),
            Color32::from_rgb(0x27, 0x28, 0x22),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "GitHub Dark",
        bg: Color32::from_rgb(0x0D, 0x11, 0x17),
        fg: Color32::from_rgb(0xE6, 0xED, 0xF3),
        cursor: Color32::from_rgb(0x2F, 0x81, 0xF7),
        ansi: [
            Color32::from_rgb(0x48, 0x4F, 0x58),
            Color32::from_rgb(0xFF, 0x7B, 0x72),
            Color32::from_rgb(0x3F, 0xB9, 0x50),
            Color32::from_rgb(0xD2, 0x99, 0x22),
            Color32::from_rgb(0x58, 0xA6, 0xFF),
            Color32::from_rgb(0xBC, 0x8C, 0xFF),
            Color32::from_rgb(0x39, 0xC5, 0xCF),
            Color32::from_rgb(0xB1, 0xBA, 0xC4),
            Color32::from_rgb(0x6E, 0x76, 0x81),
            Color32::from_rgb(0xFF, 0xA1, 0x98),
            Color32::from_rgb(0x56, 0xD3, 0x64),
            Color32::from_rgb(0xE3, 0xB3, 0x41),
            Color32::from_rgb(0x79, 0xC0, 0xFF),
            Color32::from_rgb(0xD2, 0xA8, 0xFF),
            Color32::from_rgb(0x56, 0xD4, 0xDD),
            Color32::from_rgb(0xF0, 0xF6, 0xFC),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "GitHub Light",
        bg: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        fg: Color32::from_rgb(0x24, 0x29, 0x2F),
        cursor: Color32::from_rgb(0x09, 0x69, 0xDA),
        ansi: [
            Color32::from_rgb(0x24, 0x29, 0x2F),
            Color32::from_rgb(0xCF, 0x22, 0x2E),
            Color32::from_rgb(0x11, 0x63, 0x29),
            Color32::from_rgb(0x4D, 0x2D, 0x00),
            Color32::from_rgb(0x09, 0x69, 0xDA),
            Color32::from_rgb(0x82, 0x50, 0xDF),
            Color32::from_rgb(0x1B, 0x7C, 0x83),
            Color32::from_rgb(0x6E, 0x77, 0x81),
            Color32::from_rgb(0x57, 0x60, 0x6A),
            Color32::from_rgb(0xA4, 0x0E, 0x26),
            Color32::from_rgb(0x1A, 0x7F, 0x37),
            Color32::from_rgb(0x95, 0x38, 0x00),
            Color32::from_rgb(0x21, 0x8B, 0xFF),
            Color32::from_rgb(0xA4, 0x75, 0xF9),
            Color32::from_rgb(0x31, 0x92, 0xAA),
            Color32::from_rgb(0x8C, 0x95, 0x9F),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "Rosé Pine",
        bg: Color32::from_rgb(0x19, 0x17, 0x24),
        fg: Color32::from_rgb(0xE0, 0xDE, 0xF4),
        cursor: Color32::from_rgb(0xEB, 0xBC, 0xBA),
        ansi: [
            Color32::from_rgb(0x26, 0x23, 0x3A),
            Color32::from_rgb(0xEB, 0x6F, 0x92),
            Color32::from_rgb(0x9C, 0xCF, 0xD8),
            Color32::from_rgb(0xF6, 0xC1, 0x77),
            Color32::from_rgb(0x31, 0x74, 0x8F),
            Color32::from_rgb(0xC4, 0xA7, 0xE7),
            Color32::from_rgb(0x9C, 0xCF, 0xD8),
            Color32::from_rgb(0xE0, 0xDE, 0xF4),
            Color32::from_rgb(0x6E, 0x6A, 0x86),
            Color32::from_rgb(0xEB, 0x6F, 0x92),
            Color32::from_rgb(0x9C, 0xCF, 0xD8),
            Color32::from_rgb(0xF6, 0xC1, 0x77),
            Color32::from_rgb(0x31, 0x74, 0x8F),
            Color32::from_rgb(0xC4, 0xA7, 0xE7),
            Color32::from_rgb(0xEB, 0xBC, 0xBA),
            Color32::from_rgb(0xE0, 0xDE, 0xF4),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "Rosé Pine Dawn",
        bg: Color32::from_rgb(0xFA, 0xF4, 0xED),
        fg: Color32::from_rgb(0x57, 0x52, 0x79),
        cursor: Color32::from_rgb(0xD7, 0x82, 0x7E),
        ansi: [
            Color32::from_rgb(0xF2, 0xE9, 0xDE),
            Color32::from_rgb(0xB4, 0x63, 0x7A),
            Color32::from_rgb(0x28, 0x69, 0x83),
            Color32::from_rgb(0xEA, 0x9D, 0x34),
            Color32::from_rgb(0x56, 0x94, 0x9F),
            Color32::from_rgb(0x90, 0x7A, 0xA9),
            Color32::from_rgb(0xD7, 0x82, 0x7E),
            Color32::from_rgb(0x57, 0x52, 0x79),
            Color32::from_rgb(0x98, 0x93, 0xA5),
            Color32::from_rgb(0xB4, 0x63, 0x7A),
            Color32::from_rgb(0x28, 0x69, 0x83),
            Color32::from_rgb(0xEA, 0x9D, 0x34),
            Color32::from_rgb(0x56, 0x94, 0x9F),
            Color32::from_rgb(0x90, 0x7A, 0xA9),
            Color32::from_rgb(0xD7, 0x82, 0x7E),
            Color32::from_rgb(0x57, 0x52, 0x79),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "Everforest Dark",
        bg: Color32::from_rgb(0x2D, 0x35, 0x3B),
        fg: Color32::from_rgb(0xD3, 0xC6, 0xAA),
        cursor: Color32::from_rgb(0xA7, 0xC0, 0x80),
        ansi: [
            Color32::from_rgb(0x47, 0x52, 0x58),
            Color32::from_rgb(0xE6, 0x7E, 0x80),
            Color32::from_rgb(0xA7, 0xC0, 0x80),
            Color32::from_rgb(0xDB, 0xBC, 0x7F),
            Color32::from_rgb(0x7F, 0xBB, 0xB3),
            Color32::from_rgb(0xD6, 0x99, 0xB6),
            Color32::from_rgb(0x83, 0xC0, 0x92),
            Color32::from_rgb(0xD3, 0xC6, 0xAA),
            Color32::from_rgb(0x56, 0x63, 0x5F),
            Color32::from_rgb(0xF8, 0x89, 0x89),
            Color32::from_rgb(0xA7, 0xC0, 0x80),
            Color32::from_rgb(0xDB, 0xBC, 0x7F),
            Color32::from_rgb(0x7F, 0xBB, 0xB3),
            Color32::from_rgb(0xD6, 0x99, 0xB6),
            Color32::from_rgb(0x83, 0xC0, 0x92),
            Color32::from_rgb(0xE7, 0xD7, 0xB0),
        ],
    },
    TermTheme {
        category: "开源风格",
        name: "Everforest Light",
        bg: Color32::from_rgb(0xFD, 0xF6, 0xE3),
        fg: Color32::from_rgb(0x5C, 0x6A, 0x72),
        cursor: Color32::from_rgb(0x8D, 0xA1, 0x01),
        ansi: [
            Color32::from_rgb(0x5C, 0x6A, 0x72),
            Color32::from_rgb(0xF8, 0x55, 0x52),
            Color32::from_rgb(0x8D, 0xA1, 0x01),
            Color32::from_rgb(0xDF, 0xA0, 0x00),
            Color32::from_rgb(0x3A, 0x94, 0xC5),
            Color32::from_rgb(0xDF, 0x69, 0xBA),
            Color32::from_rgb(0x35, 0xA7, 0x7C),
            Color32::from_rgb(0x93, 0x9F, 0x91),
            Color32::from_rgb(0x82, 0x91, 0x81),
            Color32::from_rgb(0xF8, 0x55, 0x52),
            Color32::from_rgb(0x8D, 0xA1, 0x01),
            Color32::from_rgb(0xDF, 0xA0, 0x00),
            Color32::from_rgb(0x3A, 0x94, 0xC5),
            Color32::from_rgb(0xDF, 0x69, 0xBA),
            Color32::from_rgb(0x35, 0xA7, 0x7C),
            Color32::from_rgb(0x5C, 0x6A, 0x72),
        ],
    },
    TermTheme {
        category: "基础主题",
        name: "现代黑 · 终端",
        bg: Color32::from_rgb(0x1E, 0x1F, 0x22),
        fg: Color32::from_rgb(0xDF, 0xE1, 0xE5),
        cursor: Color32::from_rgb(0x54, 0x8A, 0xF7),
        ansi: [
            Color32::from_rgb(0x1E, 0x1F, 0x22),
            Color32::from_rgb(0xB4, 0x29, 0x31),
            Color32::from_rgb(0x14, 0x6B, 0x40),
            Color32::from_rgb(0x88, 0x46, 0x00),
            Color32::from_rgb(0x31, 0x6B, 0xD8),
            Color32::from_rgb(0x70, 0x43, 0xB0),
            Color32::from_rgb(0x00, 0x6B, 0x83),
            Color32::from_rgb(0xDF, 0xE1, 0xE5),
            Color32::from_rgb(0x6F, 0x73, 0x7A),
            Color32::from_rgb(0xFF, 0x89, 0x85),
            Color32::from_rgb(0x73, 0xC9, 0x91),
            Color32::from_rgb(0xF2, 0xB6, 0x5A),
            Color32::from_rgb(0x80, 0xAF, 0xFF),
            Color32::from_rgb(0xC8, 0xA8, 0xFF),
            Color32::from_rgb(0x6E, 0xD5, 0xEC),
            Color32::from_rgb(0xFF, 0xFF, 0xFF),
        ],
    },
    TermTheme {
        category: "基础主题",
        name: "现代白 · 终端",
        bg: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        fg: Color32::from_rgb(0x1F, 0x23, 0x29),
        cursor: Color32::from_rgb(0x35, 0x74, 0xF0),
        ansi: [
            Color32::from_rgb(0x1F, 0x23, 0x29),
            Color32::from_rgb(0xB4, 0x29, 0x31),
            Color32::from_rgb(0x14, 0x6B, 0x40),
            Color32::from_rgb(0x88, 0x46, 0x00),
            Color32::from_rgb(0x31, 0x6B, 0xD8),
            Color32::from_rgb(0x70, 0x43, 0xB0),
            Color32::from_rgb(0x00, 0x6B, 0x83),
            Color32::from_rgb(0x66, 0x6D, 0x79),
            Color32::from_rgb(0x5E, 0x65, 0x72),
            Color32::from_rgb(0xD1, 0x24, 0x2F),
            Color32::from_rgb(0x1A, 0x7F, 0x37),
            Color32::from_rgb(0x9A, 0x67, 0x00),
            Color32::from_rgb(0x35, 0x74, 0xF0),
            Color32::from_rgb(0x82, 0x50, 0xDF),
            Color32::from_rgb(0x0A, 0x7B, 0x83),
            Color32::from_rgb(0x1F, 0x23, 0x29),
        ],
    },
    TermTheme {
        category: "基础主题",
        name: "暮蓝玻璃 · 终端",
        bg: Color32::from_rgb(0x14, 0x19, 0x2F),
        fg: Color32::from_rgb(0xF4, 0xF6, 0xFB),
        cursor: Color32::from_rgb(0x76, 0xAE, 0xFF),
        ansi: [
            Color32::from_rgb(0x21, 0x29, 0x44),
            Color32::from_rgb(0xFF, 0x99, 0x9E),
            Color32::from_rgb(0x64, 0xE4, 0xB6),
            Color32::from_rgb(0xFF, 0xD0, 0x78),
            Color32::from_rgb(0x76, 0xAE, 0xFF),
            Color32::from_rgb(0xCF, 0xB4, 0xFF),
            Color32::from_rgb(0x72, 0xE2, 0xFF),
            Color32::from_rgb(0xC6, 0xD2, 0xEF),
            Color32::from_rgb(0x38, 0x45, 0x69),
            Color32::from_rgb(0xFF, 0x99, 0x9E),
            Color32::from_rgb(0x64, 0xE4, 0xB6),
            Color32::from_rgb(0xFF, 0xD0, 0x78),
            Color32::from_rgb(0x96, 0xBE, 0xFF),
            Color32::from_rgb(0xCF, 0xB4, 0xFF),
            Color32::from_rgb(0x72, 0xE2, 0xFF),
            Color32::from_rgb(0xFF, 0xFF, 0xFF),
        ],
    },
    TermTheme {
        category: "基础主题",
        name: "晨光玻璃 · 终端",
        bg: Color32::from_rgb(0xF5, 0xF8, 0xFF),
        fg: Color32::from_rgb(0x19, 0x27, 0x43),
        cursor: Color32::from_rgb(0x40, 0x6F, 0xE6),
        ansi: [
            Color32::from_rgb(0x2A, 0x35, 0x50),
            Color32::from_rgb(0xB4, 0x29, 0x31),
            Color32::from_rgb(0x14, 0x6B, 0x40),
            Color32::from_rgb(0x88, 0x46, 0x00),
            Color32::from_rgb(0x43, 0x5D, 0xD6),
            Color32::from_rgb(0x70, 0x43, 0xB0),
            Color32::from_rgb(0x00, 0x6B, 0x83),
            Color32::from_rgb(0x62, 0x72, 0x93),
            Color32::from_rgb(0x84, 0x96, 0xBB),
            Color32::from_rgb(0xB4, 0x29, 0x31),
            Color32::from_rgb(0x14, 0x6B, 0x40),
            Color32::from_rgb(0x88, 0x46, 0x00),
            Color32::from_rgb(0x33, 0x4D, 0xC3),
            Color32::from_rgb(0x70, 0x43, 0xB0),
            Color32::from_rgb(0x00, 0x6B, 0x83),
            Color32::from_rgb(0x19, 0x27, 0x43),
        ],
    },
];

/// 终端外观面板的展示顺序。四套与 Sun Shell 软件主题对应的配色排在最前。
pub const DEFAULT_TERMINAL_THEME: usize = 22;

pub const TERM_THEME_ORDER: [usize; 26] = [
    DEFAULT_TERMINAL_THEME,
    23,
    24,
    25,
    0,
    1,
    2,
    3,
    4,
    5,
    6,
    7,
    8,
    9,
    10,
    11,
    12,
    13,
    14,
    15,
    16,
    17,
    18,
    19,
    20,
    21,
];

/// 主机的标识色与软件主题独立，包括未显式指定颜色的既有配置。
pub const AVATAR_COLORS: [Color32; 8] = [
    rgb(0x4C7DF7),
    rgb(0xA78BFA),
    rgb(0x4ADE80),
    rgb(0xFBBF24),
    rgb(0x22D3EE),
    rgb(0xF472B6),
    rgb(0xFB923C),
    rgb(0xF87171),
];

pub const SUN_YELLOW: Color32 = rgb(0xFFCB00);
pub const SUN_ORANGE: Color32 = rgb(0xFB923C);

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
    ctx.all_styles_mut(install_layout);
    set_palette(ctx, AppTheme::default().palette());
}

fn set_palette(ctx: &egui::Context, colors: &Palette) {
    let mode = if colors.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("app_palette"), *colors));
    ctx.set_theme(mode);
    ctx.style_mut_of(mode, |style| style.visuals = make_visuals(colors));
}

fn install_layout(style: &mut egui::Style) {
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
}

fn make_visuals(colors: &Palette) -> Visuals {
    let mut v = if colors.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.panel_fill = colors.bg_window;
    v.window_fill = colors.bg_panel;
    v.window_stroke = Stroke::new(1.0, colors.border);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = colors.bg_input;
    v.faint_bg_color = colors.bg_card;
    v.override_text_color = Some(colors.text);
    // egui 的 TextEdit 占位符固定取 weak_text_color（会忽略 hint_text 自带颜色）。
    v.weak_text_color = Some(colors.placeholder);
    v.hyperlink_color = colors.accent_hover;
    v.selection.bg_fill = colors
        .accent
        .gamma_multiply(if colors.dark { 0.47 } else { 0.23 });
    v.selection.stroke = Stroke::new(1.0, colors.accent_hover);
    v.error_fg_color = colors.red;
    v.warn_fg_color = colors.amber;

    let r = CornerRadius::same(8);
    v.widgets.noninteractive.bg_fill = colors.bg_window;
    v.widgets.noninteractive.weak_bg_fill = colors.bg_window;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, colors.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, colors.text_dim);
    v.widgets.noninteractive.corner_radius = r;

    v.widgets.inactive.bg_fill = colors.bg_card;
    v.widgets.inactive.weak_bg_fill = colors.bg_card;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, colors.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, colors.text);
    v.widgets.inactive.corner_radius = r;

    v.widgets.hovered.bg_fill = colors.bg_card_hover;
    v.widgets.hovered.weak_bg_fill = colors.bg_card_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, colors.border_strong);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, colors.text);
    v.widgets.hovered.corner_radius = r;

    v.widgets.active.bg_fill = colors.selected;
    v.widgets.active.weak_bg_fill = colors.selected;
    v.widgets.active.bg_stroke = Stroke::new(1.0, colors.accent_hover);
    v.widgets.active.fg_stroke = Stroke::new(1.0, colors.text);
    v.widgets.active.corner_radius = r;

    v.widgets.open.bg_fill = colors.bg_card_hover;
    v.widgets.open.weak_bg_fill = colors.bg_card_hover;
    v.widgets.open.bg_stroke = Stroke::new(1.0, colors.border_strong);
    v.widgets.open.fg_stroke = Stroke::new(1.0, colors.text);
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

// 内置 Inter 字体采用 SIL OFL 1.1，随应用提供完整许可文本。
pub const FONT_LICENSE: &str = include_str!("../assets/fonts/Inter-LICENSE.txt");

pub fn terminal_font(size: f32) -> egui::FontId {
    egui::FontId::monospace(size)
}

// 在两列里留出上下行和左右字形的间距。
pub const TERMINAL_CJK_SCALE: f32 = 1.1;
const MONO_ITALIC: &str = "sun-mono-italic";

pub fn terminal_italic(size: f32) -> egui::FontId {
    egui::FontId::new(size, FontFamily::Name(MONO_ITALIC.into()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_themes_have_unique_names_and_cover_software_themes() {
        let mut names = std::collections::BTreeSet::new();
        for theme in &TERM_THEMES {
            assert!(
                names.insert(theme.name),
                "duplicate terminal theme: {}",
                theme.name
            );
            let fg = egui::Rgba::from(theme.fg);
            let bg = egui::Rgba::from(theme.bg);
            let luminance = |color: egui::Rgba| {
                let convert = |value: f32| {
                    if value <= 0.04045 {
                        value / 12.92
                    } else {
                        ((value + 0.055) / 1.055).powf(2.4)
                    }
                };
                let [r, g, b, _] = color.to_array();
                0.2126 * convert(r) + 0.7152 * convert(g) + 0.0722 * convert(b)
            };
            let (a, b) = (luminance(fg), luminance(bg));
            assert!(
                (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 3.0,
                "{} has insufficient foreground contrast",
                theme.name
            );
        }
        assert_eq!(TERM_THEMES.len(), 26);
        assert_eq!(TERM_THEMES[0].category, "开源风格");
        assert_eq!(TERM_THEMES[22].category, "基础主题");
        assert_eq!(
            &TERM_THEME_ORDER[..5],
            &[DEFAULT_TERMINAL_THEME, 23, 24, 25, 0]
        );

        for (dark, light) in [
            ("Tokyo Night", "Tokyo Night Light"),
            ("Catppuccin Mocha", "Catppuccin Latte"),
            ("Gruvbox Dark", "Gruvbox Light"),
            ("Solarized Dark", "Solarized Light"),
            ("Dracula", "Dracula Light"),
            ("Nord", "Nord Light"),
            ("One Dark", "One Light"),
            ("Monokai", "Monokai Light"),
            ("GitHub Dark", "GitHub Light"),
            ("Rosé Pine", "Rosé Pine Dawn"),
            ("Everforest Dark", "Everforest Light"),
        ] {
            assert!(TERM_THEMES.iter().any(|theme| theme.name == dark));
            assert!(TERM_THEMES.iter().any(|theme| theme.name == light));
        }

        for (name, bg, fg, cursor) in [
            (
                "现代黑 · 终端",
                MODERN_DARK.bg_window,
                MODERN_DARK.text,
                MODERN_DARK.focus,
            ),
            (
                "现代白 · 终端",
                MODERN_LIGHT.bg_panel,
                MODERN_LIGHT.text,
                MODERN_LIGHT.focus,
            ),
            (
                "暮蓝玻璃 · 终端",
                GLASS_DARK.bg_window,
                GLASS_DARK.text,
                GLASS_DARK.focus,
            ),
            (
                "晨光玻璃 · 终端",
                GLASS_LIGHT.bg_panel,
                GLASS_LIGHT.text,
                GLASS_LIGHT.focus,
            ),
        ] {
            let theme = TERM_THEMES.iter().find(|theme| theme.name == name).unwrap();
            assert_eq!((theme.bg, theme.fg, theme.cursor), (bg, fg, cursor));
        }
    }

    #[test]
    fn software_theme_text_contrasts_with_its_background() {
        let luminance = |color: Color32| {
            let c = egui::Rgba::from(color);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        for theme in AppTheme::ALL {
            let p = theme.palette();
            for (fg, bg) in [
                (p.text, p.bg_top),
                (p.text, p.selected),
                (p.text_dim, p.bg_window.blend(p.bg_sidebar)),
                (p.text_sub, p.bg_window.blend(p.bg_card)),
                (p.placeholder, p.bg_input),
                (p.search_placeholder, p.bg_search),
                (Color32::WHITE, p.accent),
                (Color32::WHITE, p.button_hover),
                (p.green, p.bg_panel),
                (p.amber, p.bg_panel),
                (p.red, p.bg_panel),
            ] {
                let (a, b) = (luminance(fg), luminance(bg));
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(
                    contrast >= 4.5,
                    "{theme:?} {fg:?} on {bg:?} = {contrast:.2}"
                );
            }
        }
    }
}
