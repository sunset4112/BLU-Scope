use eframe::egui::*;

pub(super) const BRAND: Color32 = Color32::from_rgb(32, 91, 212);
const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Plot ink, markers and backgrounds are chosen together for each theme.
pub struct Palette {
    pub canvas: Color32,
    pub panel: Color32,
    pub field: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub line: Color32,
    pub accent: Color32,
    pub tint: Color32,
    pub danger: Color32,
    pub success: Color32,
    pub success_bg: Color32,
    pub on_solid: Color32,
    pub disabled: Color32,
    pub disabled_text: Color32,
    pub track: Color32,
    pub plot: Color32,
    pub grid: Color32,
    pub standby_grid: Color32,
    pub wave: Color32,
    pub overview_wave: Color32,
    pub marker: Color32,
    pub backdrop: Color32,
}

const LIGHT: Palette = Palette {
    canvas: rgb(240, 244, 248),
    panel: Color32::WHITE,
    field: rgb(240, 244, 248),
    text: rgb(22, 39, 63),
    muted: rgb(88, 108, 131),
    line: rgb(217, 226, 235),
    accent: BRAND,
    tint: rgb(231, 240, 255),
    danger: rgb(182, 47, 58),
    success: rgb(8, 126, 104),
    success_bg: rgb(213, 246, 234),
    on_solid: Color32::WHITE,
    disabled: rgb(88, 108, 131),
    disabled_text: Color32::WHITE,
    track: rgb(216, 227, 238),
    plot: Color32::WHITE,
    grid: rgb(222, 231, 240),
    standby_grid: rgb(235, 241, 246),
    wave: rgb(0, 122, 111),
    overview_wave: rgb(31, 124, 124),
    marker: rgb(173, 80, 6),
    backdrop: Color32::from_rgba_premultiplied(3, 8, 16, 110),
};

const DARK: Palette = Palette {
    canvas: rgb(15, 23, 36),
    panel: rgb(24, 35, 52),
    field: rgb(34, 49, 71),
    text: rgb(233, 240, 250),
    muted: rgb(163, 183, 207),
    line: rgb(50, 68, 93),
    accent: rgb(125, 178, 255),
    tint: rgb(35, 61, 98),
    danger: rgb(255, 134, 145),
    success: rgb(79, 225, 187),
    success_bg: rgb(19, 67, 64),
    on_solid: rgb(8, 21, 40),
    disabled: rgb(44, 61, 84),
    disabled_text: rgb(174, 193, 217),
    track: rgb(59, 83, 113),
    plot: rgb(8, 17, 30),
    grid: rgb(39, 57, 79),
    standby_grid: rgb(20, 36, 55),
    wave: rgb(65, 231, 196),
    overview_wave: rgb(86, 166, 173),
    marker: super::AMBER,
    backdrop: Color32::from_black_alpha(148),
};

pub fn palette(ctx: &Context) -> &'static Palette {
    colors_for(ctx.theme())
}

pub(super) fn colors_for(theme: Theme) -> &'static Palette {
    match theme {
        Theme::Light => &LIGHT,
        Theme::Dark => &DARK,
    }
}

pub fn apply_theme(ctx: &Context, theme: Theme) {
    ctx.set_theme(theme);
    let native = match theme {
        Theme::Light => SystemTheme::Light,
        Theme::Dark => SystemTheme::Dark,
    };
    ctx.send_viewport_cmd(ViewportCommand::SetTheme(native));
    ctx.request_repaint();
}

pub fn theme_button(ui: &mut Ui) -> Response {
    let colors = palette(ui.ctx());
    let dark = ui.visuals().dark_mode;
    let (label, hint) = if dark {
        ("浅色", "切换到浅色模式")
    } else {
        ("深色", "切换到深色模式")
    };
    let (rect, response) = ui.allocate_exact_size(vec2(76., 33.), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), hint));
    let highlight = response.hovered() || response.has_focus();
    let fill = if highlight { colors.tint } else { colors.panel };
    let border = if highlight {
        colors.accent
    } else {
        colors.line
    };
    let p = ui.painter();
    p.rect(rect, 6., fill, Stroke::new(1_f32, border));
    let center = pos2(rect.left() + 19., rect.center().y);
    if dark {
        let ray = Stroke::new(1.5_f32, super::AMBER);
        p.circle_stroke(center, 4., ray);
        for step in 0..8 {
            let dir = Vec2::angled(step as f32 * std::f32::consts::FRAC_PI_4);
            p.line_segment([center + dir * 6.5, center + dir * 8.5], ray);
        }
    } else {
        p.circle_filled(center, 7.8, colors.accent);
        p.circle_filled(center + vec2(3.5, -3.4), 6.8, fill);
    }
    p.text(
        rect.center() + vec2(10., 0.),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(14.),
        colors.text,
    );
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(hint)
}
