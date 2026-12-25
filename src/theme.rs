//! 配色、字型與手繪圖示。暖灰底、炭黑字；顏色只留給標籤與放假日。

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Painter, Pos2,
    Rect, Response, Role, Sense, Stroke, TextStyle, Theme, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub struct Pal {
    pub dark: bool,
    pub bg: Color32,
    pub surface: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub red: Color32,
    pub link: Color32,
    pub hover: Color32,
    pub selected: Color32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const LIGHT: Pal = Pal {
    dark: false,
    bg: rgb(251, 250, 248),
    surface: rgb(255, 255, 255),
    line: rgb(228, 226, 222),
    text: rgb(47, 52, 55),
    muted: rgb(105, 103, 99),
    faint: rgb(168, 165, 160),
    red: rgb(176, 58, 46),
    link: rgb(31, 104, 153),
    hover: rgb(241, 239, 235),
    selected: rgb(234, 231, 225),
};

pub const DARK: Pal = Pal {
    dark: true,
    bg: rgb(30, 30, 29),
    surface: rgb(40, 40, 38),
    line: rgb(58, 57, 54),
    text: rgb(232, 230, 226),
    muted: rgb(165, 162, 156),
    faint: rgb(108, 106, 101),
    red: rgb(236, 138, 122),
    link: rgb(134, 187, 224),
    hover: rgb(45, 45, 43),
    selected: rgb(56, 55, 52),
};

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

impl Pal {
    pub fn of(ui: &Ui) -> Self {
        if ui.visuals().dark_mode { DARK } else { LIGHT }
    }
    /// 標籤的淡底色。
    pub fn tint(&self, c: Color32) -> Color32 {
        mix(c, self.bg, if self.dark { 0.68 } else { 0.82 })
    }
    /// 淡底上的標籤文字色。
    pub fn ink(&self, c: Color32) -> Color32 {
        if self.dark {
            mix(c, Color32::WHITE, 0.62)
        } else {
            mix(c, Color32::BLACK, 0.38)
        }
    }
}

pub fn color(c: [u8; 3]) -> Color32 {
    rgb(c[0], c[1], c[2])
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

/// 載入微軟正黑體；找不到時退回 egui 內建字型（中文會缺字）。
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let mut load = |name: &str, files: &[&str]| {
        let bytes = files
            .iter()
            .find_map(|f| std::fs::read(format!(r"{dir}\Fonts\{f}")).ok())?;
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_owned(bytes)));
        Some(name.to_owned())
    };
    let regular = load("jhenghei", &["msjh.ttc", "mingliu.ttc", "simsun.ttc"]);
    let bold = load("jhenghei-bold", &["msjhbd.ttc"]).or_else(|| regular.clone());
    // Windows 內建的圖示字型：前者是 Windows 11，後者是 Windows 10，字碼相同。
    let glyphs = load("glyphs", &["SegoeIcons.ttf", "segmdl2.ttf"]);
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.insert(
        FontFamily::Name("glyphs".into()),
        glyphs.into_iter().chain(fallback.clone()).collect(),
    );
    for (family, first) in [
        (FontFamily::Proportional, &regular),
        (FontFamily::Monospace, &regular),
        (FontFamily::Name("bold".into()), &bold),
    ] {
        fonts.families.insert(
            family,
            first.iter().cloned().chain(fallback.clone()).collect(),
        );
    }
    ctx.set_fonts(fonts);
}

pub fn install_style(ctx: &egui::Context) {
    for (theme, p) in [(Theme::Light, LIGHT), (Theme::Dark, DARK)] {
        ctx.style_mut_of(theme, |s| {
            s.text_styles = [
                (TextStyle::Small, regular(11.5)),
                (TextStyle::Body, regular(13.5)),
                (TextStyle::Button, regular(13.5)),
                (TextStyle::Monospace, regular(13.0)),
                (TextStyle::Heading, bold(18.0)),
            ]
            .into();
            s.spacing.item_spacing = vec2(8.0, 7.0);
            s.spacing.button_padding = vec2(10.0, 5.0);
            s.spacing.interact_size.y = 28.0;
            s.spacing.menu_margin = Margin::same(8);
            let v = &mut s.visuals;
            v.panel_fill = p.bg;
            v.window_fill = p.surface;
            v.window_stroke = Stroke::new(1.0, p.line);
            v.window_corner_radius = CornerRadius::same(10);
            v.menu_corner_radius = CornerRadius::same(8);
            v.extreme_bg_color = if p.dark { p.bg } else { p.surface };
            v.faint_bg_color = p.hover;
            v.error_fg_color = p.red;
            v.hyperlink_color = p.link;
            v.override_text_color = None;
            v.weak_text_color = Some(p.muted);
            v.window_shadow.color = Color32::from_black_alpha(if p.dark { 70 } else { 24 });
            v.popup_shadow = v.window_shadow;
            v.selection.bg_fill = if p.dark {
                rgb(72, 78, 84)
            } else {
                rgb(212, 219, 225)
            };
            v.slider_trailing_fill = true;
            v.selection.stroke = Stroke::new(1.0, p.text);
            let radius = CornerRadius::same(6);
            for (w, fill, line) in [
                (&mut v.widgets.noninteractive, p.surface, p.line),
                (&mut v.widgets.inactive, p.surface, p.line),
                (&mut v.widgets.hovered, p.hover, p.faint),
                (&mut v.widgets.active, p.selected, p.muted),
                (&mut v.widgets.open, p.hover, p.faint),
            ] {
                w.bg_fill = fill;
                w.weak_bg_fill = fill;
                w.bg_stroke = Stroke::new(1.0, line);
                w.fg_stroke = Stroke::new(1.0, p.text);
                w.corner_radius = radius;
                w.expansion = 0.0;
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Prev,
    Next,
    Plus,
    Close,
    Search,
    Gear,
    Panel,
    /// 縮小到工作列。
    Minimize,
    /// 開啟網址。
    Link,
    Up,
    Down,
    Expand,
}

pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    icon_button_sized(ui, icon, label, 28.0).on_hover_text(label)
}

/// 沒有提示文字的版本：給小視窗用，提示框會蓋掉整個內容。
pub fn icon_button_sized(ui: &mut Ui, icon: Icon, label: &str, size: f32) -> Response {
    let p = Pal::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(rect, 6.0, p.hover);
    }
    paint_icon(
        ui.painter(),
        icon,
        rect.center(),
        if resp.hovered() { p.text } else { p.muted },
    );
    resp
}

pub fn paint_icon(g: &Painter, icon: Icon, c: Pos2, color: Color32) {
    let s = Stroke::new(1.6, color);
    let l = |a: (f32, f32), b: (f32, f32)| {
        g.line_segment([c + vec2(a.0, a.1), c + vec2(b.0, b.1)], s);
    };
    match icon {
        Icon::Prev => {
            l((2.0, -5.0), (-3.0, 0.0));
            l((-3.0, 0.0), (2.0, 5.0));
        }
        Icon::Next => {
            l((-2.0, -5.0), (3.0, 0.0));
            l((3.0, 0.0), (-2.0, 5.0));
        }
        Icon::Plus => {
            l((-5.5, 0.0), (5.5, 0.0));
            l((0.0, -5.5), (0.0, 5.5));
        }
        Icon::Close => {
            l((-4.0, -4.0), (4.0, 4.0));
            l((-4.0, 4.0), (4.0, -4.0));
        }
        Icon::Minimize => l((-5.0, 3.0), (5.0, 3.0)),
        Icon::Search => {
            g.circle_stroke(c + vec2(-1.0, -1.0), 4.5, s);
            l((2.4, 2.4), (6.0, 6.0));
        }
        Icon::Gear => {
            // 三條滑桿：比齒輪在小尺寸下清楚。
            for (y, x) in [(-4.5, 2.0), (0.0, -2.5), (4.5, 1.0)] {
                l((-6.0, y), (6.0, y));
                g.circle_filled(c + vec2(x, y), 2.3, color);
            }
        }
        Icon::Up => {
            l((-5.0, 2.0), (0.0, -3.0));
            l((0.0, -3.0), (5.0, 2.0));
        }
        Icon::Down => {
            l((-5.0, -2.0), (0.0, 3.0));
            l((0.0, 3.0), (5.0, -2.0));
        }
        Icon::Expand => {
            for s in [1.0, -1.0] {
                l((1.0 * s, -5.0 * s), (5.0 * s, -5.0 * s));
                l((5.0 * s, -5.0 * s), (5.0 * s, -s));
                l((5.0 * s, -5.0 * s), (1.2 * s, -1.2 * s));
            }
        }
        Icon::Link => {
            // 方框右上角伸出箭頭。
            for (a, b) in [
                ((-0.5, -4.0), (-4.5, -4.0)),
                ((-4.5, -4.0), (-4.5, 4.5)),
                ((-4.5, 4.5), (4.0, 4.5)),
                ((4.0, 4.5), (4.0, 0.5)),
                ((-0.5, 0.5), (4.8, -4.8)),
                ((1.6, -4.8), (4.8, -4.8)),
                ((4.8, -4.8), (4.8, -1.6)),
            ] {
                l(a, b);
            }
        }
        Icon::Panel => {
            g.rect_stroke(
                Rect::from_center_size(c, vec2(13.0, 11.0)),
                2.0,
                s,
                egui::StrokeKind::Middle,
            );
            l((2.0, -5.5), (2.0, 5.5));
        }
    }
}

/// 系統圖示字型的字碼。
pub mod glyph {
    pub const VIEW: &str = "\u{E7B3}";
    pub const PIN: &str = "\u{E718}";
    pub const DOCK: &str = "\u{E90E}";
    pub const COLOR: &str = "\u{E790}";
    pub const TAG: &str = "\u{E8EC}";
    pub const CALENDAR: &str = "\u{E787}";
    pub const PEOPLE: &str = "\u{E716}";
    pub const SEARCH: &str = "\u{E721}";
    pub const MOON: &str = "\u{E708}";
    pub const SUN: &str = "\u{E706}";
    pub const STAR: &str = "\u{E734}";
    pub const CHECKLIST: &str = "\u{E9D5}";
    pub const FLAG: &str = "\u{E7C1}";
    pub const SYNC: &str = "\u{E895}";
    pub const FILE: &str = "\u{E8A5}";
    pub const MINIMIZE: &str = "\u{E921}";
    pub const SMALL: &str = "\u{E8BF}";
    pub const WINDOW: &str = "\u{E737}";
    pub const LOCK: &str = "\u{E72E}";
    pub const POWER: &str = "\u{E7E8}";
    pub const PLAY: &str = "\u{E768}";
    pub const SIDE: &str = "\u{E8AB}";
    pub const CLOCK: &str = "\u{E916}";
    pub const CONTRAST: &str = "\u{E793}";
    pub const OPACITY: &str = "\u{EB42}";
    pub const FONT: &str = "\u{E8E9}";
    pub const MOTION: &str = "\u{E945}";
    pub const WEEK: &str = "\u{E8C0}";
    pub const OPEN: &str = "\u{E8E5}";
    pub const SAVE: &str = "\u{E74E}";
    pub const HISTORY: &str = "\u{E81C}";
    pub const FOLDER: &str = "\u{E8B7}";
    pub const KEYBOARD: &str = "\u{E765}";
    pub const DOWNLOAD: &str = "\u{E896}";
    pub const SHIELD: &str = "\u{EA18}";
}

pub fn paint_glyph(g: &Painter, at: Pos2, glyph: &str, size: f32, color: Color32) {
    g.text(
        at,
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::new(size, FontFamily::Name("glyphs".into())),
        color,
    );
}

fn focus_ring(ui: &Ui, resp: &Response, r: Rect, radius: f32, p: &Pal) {
    if resp.has_focus() {
        ui.painter().rect_stroke(
            r.expand(2.5),
            radius + 2.5,
            Stroke::new(1.5, p.text),
            egui::StrokeKind::Outside,
        );
    }
}

/// 開關。`name` 給螢幕報讀使用。
pub fn switch(ui: &mut Ui, on: &mut bool, name: &str) -> Response {
    let p = Pal::of(ui);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 21.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, *on, name));
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let r = rect.height() / 2.0;
    let edge = if resp.hovered() { p.text } else { p.muted };
    ui.painter().rect(
        rect,
        r,
        mix(p.surface, p.text, t),
        Stroke::new(1.0, mix(edge, p.text, t)),
        egui::StrokeKind::Inside,
    );
    let x = egui::lerp(rect.left() + r..=rect.right() - r, t);
    ui.painter().circle_filled(
        pos2(x, rect.center().y),
        5.0 + t * 1.5,
        mix(p.muted, p.surface, t),
    );
    focus_ring(ui, &resp, rect, r, &p);
    resp
}

/// 並排的幾個選項擇一。`title` 是這組選項的名稱，給螢幕報讀使用。
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    value: &mut T,
    title: &str,
    options: &[(T, &str)],
) {
    let p = Pal::of(ui);
    let texts: Vec<_> = options
        .iter()
        .map(|(v, name)| {
            let c = if v == value { p.text } else { p.muted };
            ui.painter()
                .layout_no_wrap((*name).to_owned(), regular(12.5), c)
        })
        .collect();
    let total: f32 = texts.iter().map(|g| g.size().x + 20.0).sum::<f32>() + 4.0;
    let (rect, base) = ui.allocate_exact_size(vec2(total, 30.0), Sense::hover());
    ui.painter().rect(
        rect,
        7.0,
        p.bg,
        Stroke::new(1.0, p.line),
        egui::StrokeKind::Inside,
    );
    let mut x = rect.left() + 2.0;
    let before = *value;
    for (k, ((v, name), g)) in options.iter().zip(texts).enumerate() {
        let r = Rect::from_min_size(pos2(x, rect.top() + 2.0), vec2(g.size().x + 20.0, 26.0));
        x = r.right();
        let resp = ui.interact(r, base.id.with(k), Sense::click());
        resp.widget_info(|| {
            WidgetInfo::selected(
                Role::RadioButton,
                true,
                *v == before,
                format!("{title}：{name}"),
            )
        });
        if *v == before {
            ui.painter().rect(
                r,
                5.0,
                p.selected,
                Stroke::new(1.0, p.faint),
                egui::StrokeKind::Inside,
            );
        } else if resp.hovered() {
            ui.painter().rect_filled(r, 5.0, p.hover);
        }
        ui.painter().galley(r.center() - g.size() / 2.0, g, p.text);
        focus_ring(ui, &resp, r.shrink(2.0), 5.0, &p);
        if resp.clicked() {
            *value = *v;
        }
    }
}

/// 給沒有可見標題的輸入框一個名稱，供螢幕報讀使用。
pub fn named(r: Response, name: &str) -> Response {
    r.ctx.accesskit_node_builder(r.id, |n| n.set_label(name));
    r
}

/// 主要動作按鈕：炭黑實心。
pub fn primary(ui: &Ui, text: &str) -> egui::Button<'static> {
    let p = Pal::of(ui);
    let label = egui::RichText::new(text).color(p.bg);
    egui::Button::new(label).fill(p.text).stroke(Stroke::NONE)
}

pub fn small(p: &Pal, s: impl Into<String>) -> egui::RichText {
    egui::RichText::new(s).size(11.5).color(p.muted)
}

/// 單行文字，超出寬度以「…」截斷。
pub fn text_in(
    ui: &Ui,
    pos: Pos2,
    max_width: f32,
    text: &str,
    font: FontId,
    color: Color32,
) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(text.replace('\n', " "), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(0.0));
    let g = ui.painter().layout_job(job);
    let w = g.size().x;
    ui.painter()
        .galley(pos2(pos.x, pos.y - g.size().y / 2.0), g, color);
    w
}
