use eframe::egui::*;
mod theme;
use theme::{BRAND, colors_for};
pub use theme::{apply_theme, palette, theme_button};

pub const WAVE: Color32 = Color32::from_rgb(65, 231, 196);
pub const AMBER: Color32 = Color32::from_rgb(255, 191, 87);
pub const SUB: Color32 = Color32::from_rgb(150, 173, 198);
pub const WHITE: Color32 = Color32::WHITE;
pub fn style(ctx: &Context, initial: Theme) {
    let mut fonts = FontDefinitions::default();
    #[cfg(windows)]
    {
        let root = std::path::PathBuf::from(
            std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()),
        )
        .join("Fonts");
        for (face, family, files) in [
            ("body", FontFamily::Proportional, &["segoeui.ttf"][..]),
            ("numbers", FontFamily::Monospace, &["consola.ttf"][..]),
            (
                "heading",
                FontFamily::Name("Heading".into()),
                &["segoeuib.ttf", "arialbd.ttf"][..],
            ),
            (
                "cjk",
                FontFamily::Proportional,
                &["msyh.ttc", "Deng.ttf", "simhei.ttf"][..],
            ),
        ] {
            if let Some(data) = files.iter().find_map(|f| std::fs::read(root.join(f)).ok()) {
                fonts
                    .font_data
                    .insert(face.into(), FontData::from_owned(data));
                if face == "cjk" {
                    for f in fonts.families.values_mut() {
                        f.push(face.into());
                    }
                } else {
                    fonts
                        .families
                        .entry(family)
                        .or_default()
                        .insert(0, face.into());
                }
            }
        }
    }
    #[cfg(unix)]
    {
        // Bundled regular-weight subset keeps the Chinese UI independent of system fonts.
        fonts.font_data.insert(
            "noto-sc".into(),
            FontData::from_static(include_bytes!("../assets/NotoSansSC-UI.ttf")),
        );
        for family in fonts.families.values_mut() {
            family.push("noto-sc".into());
        }
    }
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    fonts
        .families
        .entry(FontFamily::Name("Heading".into()))
        .or_default()
        .extend(fallback);
    ctx.set_fonts(fonts);
    for theme in [Theme::Light, Theme::Dark] {
        ctx.set_style_of(theme, themed_style(theme));
    }
    apply_theme(ctx, initial);
}
fn themed_style(theme: Theme) -> Style {
    let colors = colors_for(theme);
    let mut style = theme.default_style();
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(14.));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(14.));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(12.));
    style.text_styles.insert(TextStyle::Heading, bold(19.));
    style.spacing.item_spacing = vec2(8., 8.);
    style.spacing.interact_size = vec2(40., 30.);
    style.spacing.button_padding = vec2(10., 5.);
    style.spacing.combo_width = 110.;
    style.spacing.combo_height = 260.;
    style.visuals.widgets.inactive.rounding = Rounding::same(5.);
    style.spacing.slider_width = 145.;
    style.visuals.panel_fill = colors.panel;
    style.visuals.window_fill = colors.panel;
    style.visuals.window_highlight_topmost = false;
    style.visuals.window_stroke = Stroke::new(1f32, colors.line);
    style.visuals.extreme_bg_color = colors.field;
    style.visuals.selection.bg_fill = colors.accent;
    style.visuals.selection.stroke = Stroke::new(1f32, colors.on_solid);
    style.visuals.widgets.noninteractive.fg_stroke.color = colors.text;
    style.visuals.widgets.noninteractive.bg_stroke.color = colors.line;
    style.visuals.widgets.inactive.fg_stroke.color = colors.text;
    style.visuals.widgets.inactive.weak_bg_fill = colors.field;
    style.visuals.widgets.inactive.bg_fill = colors.track;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1f32, colors.line);
    style.visuals.widgets.hovered.weak_bg_fill = colors.tint;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1f32, colors.accent);
    style.visuals.widgets.active.weak_bg_fill = colors.tint;
    style.visuals.hyperlink_color = colors.accent;
    style.spacing.window_margin = Margin::symmetric(20., 16.);
    style.visuals.window_rounding = Rounding::same(14.);
    style.visuals.window_shadow = epaint::Shadow {
        offset: vec2(0., 8.),
        blur: 36.,
        spread: 1.,
        color: Color32::from_black_alpha(38),
    };
    if theme == Theme::Dark {
        let v = &mut style.visuals;
        v.faint_bg_color = colors.field;
        v.code_bg_color = colors.field;
        v.warn_fg_color = AMBER;
        v.error_fg_color = colors.danger;
        v.window_shadow.color = Color32::from_black_alpha(105);
        v.widgets.noninteractive.bg_fill = colors.panel;
        v.widgets.noninteractive.weak_bg_fill = colors.panel;
        for w in [
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.bg_fill = colors.track;
            w.weak_bg_fill = colors.tint;
            w.fg_stroke.color = colors.text;
            w.bg_stroke = Stroke::new(1_f32, colors.accent);
        }
    }
    style
}
pub fn bold(s: f32) -> FontId {
    FontId::new(s, FontFamily::Name("Heading".into()))
}
pub fn text(
    p: &Painter,
    xy: Pos2,
    anchor: Align2,
    s: impl ToString,
    font: FontId,
    color: Color32,
) -> Rect {
    p.text(xy, anchor, s, font, color)
}
pub fn heading(ui: &mut Ui, label: &str) {
    let colors = palette(ui.ctx());
    ui.label(RichText::new(label).font(bold(15.)).color(colors.text));
}
pub fn small(ui: &mut Ui, label: impl Into<String>) -> Response {
    let colors = palette(ui.ctx());
    ui.label(RichText::new(label).size(12.5).color(colors.muted))
}
pub fn action(ui: &mut Ui, label: &str, primary: bool) -> Response {
    let colors = palette(ui.ctx());
    let color = if primary { colors.accent } else { colors.text };
    ui.add(
        Button::new(RichText::new(label).color(color).size(14.))
            .min_size(vec2(0., 33.))
            .rounding(6.)
            .stroke(Stroke::new(
                1f32,
                if primary { colors.tint } else { colors.line },
            ))
            .fill(if primary { colors.tint } else { colors.panel }),
    )
}
pub fn chip(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let colors = palette(ui.ctx());
    let (r, resp) = ui.allocate_exact_size(
        vec2(
            ui.fonts(|f| {
                f.layout_no_wrap(label.into(), FontId::proportional(13.), colors.text)
                    .size()
                    .x
            }) + 21.,
            28.,
        ),
        Sense::click(),
    );
    ui.painter().rect_filled(
        r,
        6.,
        if selected {
            colors.tint
        } else if resp.hovered() {
            colors.field
        } else {
            colors.panel
        },
    );
    text(
        ui.painter(),
        r.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(13.),
        if selected {
            colors.accent
        } else {
            colors.muted
        },
    );
    resp.on_hover_cursor(CursorIcon::PointingHand)
}
pub fn format_hz(hz: u32) -> String {
    if hz >= 1000 && hz.is_multiple_of(1000) {
        format!("{} kSa/s", hz / 1000)
    } else {
        format!("{hz} Sa/s")
    }
}
pub fn duration(s: f64) -> String {
    if !s.is_finite() {
        return "—".into();
    }
    if s.abs() >= 3600. {
        format!("{:.2} h", s / 3600.)
    } else if s.abs() >= 60. {
        format!("{:.2} min", s / 60.)
    } else if s.abs() >= 1. {
        format!("{s:.3} s")
    } else if s.abs() >= 0.001 {
        format!("{:.2} ms", s * 1000.)
    } else {
        format!("{:.1} µs", s * 1e6)
    }
}
/// All recorded currents are in µA. Only the presentation layer changes units.
const CURRENT_UNITS: [&str; 4] = ["nA", "µA", "mA", "A"];
fn engineering_scale(x: f64, units: [&str; 4]) -> (f64, &str) {
    if !x.is_finite() {
        (1., units[1])
    } else if x.abs() >= 1_000_000. {
        (1_000_000., units[3])
    } else if x.abs() >= 1000. {
        (1000., units[2])
    } else if x.abs() >= 1. {
        (1., units[1])
    } else {
        (0.001, units[0])
    }
}
pub fn current_scale(ua: f64) -> (f64, &'static str) {
    engineering_scale(ua, CURRENT_UNITS)
}
pub fn scaled(x: f64, units: [&str; 4]) -> (String, &str) {
    // Power and charge keep their base display units at zero.
    if x == 0. {
        return ("0.000".into(), units[1]);
    }
    format_measurement(x, engineering_scale(x, units))
}
fn format_measurement(x: f64, (scale, unit): (f64, &str)) -> (String, &str) {
    if !x.is_finite() {
        return ("—".into(), unit);
    }
    let value = if x == 0. { 0. } else { x / scale };
    let v = if value.abs() >= 10000. {
        format!("{value:.1e}")
    } else if value.abs() >= 100. {
        format!("{value:.1}")
    } else if value.abs() >= 10. {
        format!("{value:.2}")
    } else {
        format!("{value:.3}")
    };
    (v, unit)
}
pub fn amps(x: f64) -> (String, &'static str) {
    format_measurement(x, current_scale(x))
}
pub fn current(x: f64) -> String {
    let (v, u) = amps(x);
    format!("{v} {u}")
}
pub fn abbrev(x: &str, n: usize) -> String {
    if x.chars().count() > n {
        format!(
            "{}…",
            x.chars().take(n.saturating_sub(1)).collect::<String>()
        )
    } else {
        x.into()
    }
}
pub fn mark(p: &Painter, r: Rect) {
    p.rect_filled(r, 8., BRAND);
    let w = r.width();
    let h = r.height();
    p.add(Shape::line(
        [
            (0.12, 0.57),
            (0.31, 0.57),
            (0.42, 0.25),
            (0.56, 0.76),
            (0.68, 0.42),
            (0.76, 0.57),
            (0.89, 0.57),
        ]
        .into_iter()
        .map(|(x, y)| r.min + vec2(w * x, h * y))
        .collect(),
        Stroke::new(2.3f32, WHITE),
    ));
}
pub fn icon() -> IconData {
    let n = 64;
    let mut rgba = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let (u, v) = (x as f32 / 63., y as f32 / 63.);
            let dx = (u - 0.5).abs() - 0.31;
            let dy = (v - 0.5).abs() - 0.31;
            if dx.max(0.).hypot(dy.max(0.)) > 0.19 {
                continue;
            }
            let mut color = BRAND;
            for edge in [
                (0.12, 0.57),
                (0.31, 0.57),
                (0.42, 0.25),
                (0.56, 0.76),
                (0.68, 0.42),
                (0.76, 0.57),
                (0.89, 0.57),
            ]
            .windows(2)
            {
                let a = vec2(edge[0].0, edge[0].1);
                let b = vec2(edge[1].0, edge[1].1) - a;
                let q = vec2(u, v) - a;
                if (q - b * ((q.dot(b) / b.length_sq()).clamp(0., 1.))).length() < 0.03 {
                    color = WHITE
                }
            }
            rgba[(y * n + x) * 4..][..4].copy_from_slice(&color.to_array());
        }
    }
    IconData {
        width: n as u32,
        height: n as u32,
        rgba,
    }
}
