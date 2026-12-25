use crate::{
    trace::{Bin, Stats, Trace},
    ui::*,
};
use anyhow::Result;
use eframe::egui::*;
use std::ops::Range;

#[derive(Default)]
struct Cache {
    key: (usize, usize, usize),
    bins: Vec<Bin>,
}
impl Cache {
    fn update(&mut self, t: &Trace, r: Range<usize>, width: f32) -> Result<()> {
        let k = (r.start, r.end, width.max(2.) as usize);
        if k != self.key {
            self.bins = t.bins(r, k.2)?;
            self.key = k
        }
        Ok(())
    }
}
#[derive(Default)]
pub struct Chart {
    pub view: Range<usize>,
    pub selection: Option<Range<usize>>,
    pub follow: bool,
    pub selecting: bool,
    pub absolute: bool,
    pub lock_y: bool,
    y: Option<YAxis>,
    anchor: Option<usize>,
    wave: Cache,
    mini: Cache,
}
// Keep the unit with the bounds, so locking the axis freezes both.
#[derive(Clone, Copy)]
struct YAxis {
    lo: f64,
    hi: f64,
    log: bool,
    scale: f64,
    unit: &'static str,
}
impl YAxis {
    fn new(stats: Stats, log: bool) -> Self {
        let (lo, hi) = axis(stats, log);
        // Axis padding must not push a 990 nA reading into the µA range.
        let peak = f64::from(stats.lo.abs().max(stats.hi.abs()));
        let (scale, unit) = current_scale(peak);
        Self {
            lo,
            hi,
            log,
            scale,
            unit,
        }
    }
    fn tick(&self, y: f64) -> String {
        if self.log {
            let ua = 10f64.powf(y);
            let (scale, unit) = current_scale(ua);
            format!("{} {unit}", axis_num(ua / scale))
        } else {
            axis_num(y / self.scale)
        }
    }
}
fn project(v: f64, log: bool) -> f64 {
    if log { v.max(0.001).log10() } else { v }
}
fn nice(x: f64) -> f64 {
    let k = 10f64.powf(x.log10().floor());
    let r = x / k;
    k * if r <= 1. {
        1.
    } else if r <= 2. {
        2.
    } else if r <= 2.5 {
        2.5
    } else if r <= 5. {
        5.
    } else {
        10.
    }
}
fn axis(s: Stats, log: bool) -> (f64, f64) {
    if s.valid == 0 {
        return if log { (-2., 2.) } else { (-1., 1.) };
    }
    if log {
        let lo = project(s.lo as f64, true).floor();
        let hi = project(s.hi as f64, true).ceil().max(lo + 1.);
        (lo - 0.08, hi + 0.08)
    } else {
        let a = s.lo as f64;
        let b = s.hi as f64;
        let span = if b > a { b - a } else { b.abs().max(1.) * 0.25 };
        (a - 0.08 * span, b + 0.12 * span)
    }
}
fn axis_num(v: f64) -> String {
    if v.abs() > 1e5 || (v != 0. && v.abs() < 0.001) {
        return format!("{v:.1e}");
    }
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}
fn stroke_line(p: &Painter, a: Pos2, b: Pos2, c: Color32, w: f32) {
    p.line_segment([a, b], Stroke::new(w, c));
}
fn tag(p: &Painter, rect: Rect, label: &str, color: Color32, bg: Color32) {
    p.rect_filled(rect, 5., bg);
    text(
        p,
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::monospace(12.),
        color,
    );
}
fn paint_wave(
    p: &Painter,
    rect: Rect,
    bins: &[Bin],
    r: &Range<usize>,
    yr: (f64, f64),
    log: bool,
    mini: bool,
) {
    let colors = palette(p.ctx());
    let p = p.with_clip_rect(p.clip_rect().intersect(rect));
    let project_y = |x: f32| {
        rect.bottom()
            - rect.height()
                * ((project(x as f64, log) - yr.0) / (yr.1 - yr.0)).clamp(-2., 3.) as f32
    };
    let mut last: Option<Pos2> = None;
    let mut poly = vec![];
    let mut mesh = Mesh::default();
    let line = if mini {
        colors.overview_wave
    } else {
        colors.wave
    };
    let top = colors.wave.gamma_multiply(if mini { 0.05 } else { 0.14 });
    let low = colors.wave.gamma_multiply(0.012);
    for b in bins {
        if b.s.valid == 0 {
            last = None;
            if poly.len() >= 2 {
                p.add(Shape::line(
                    std::mem::take(&mut poly),
                    Stroke::new(1.45f32, line),
                ));
            } else {
                poly.clear()
            }
            continue;
        }
        let x = rect.left()
            + rect.width()
                * (((b.from - r.start) as f64 + b.s.count as f64 * 0.5) / r.len() as f64) as f32;
        let at = pos2(x, project_y(b.s.mean() as f32));
        if let Some(prev) = last {
            let id = mesh.vertices.len() as u32;
            for (pt, col) in [
                (prev, top),
                (at, top),
                (pos2(at.x, rect.bottom()), low),
                (pos2(prev.x, rect.bottom()), low),
            ] {
                mesh.colored_vertex(pt, col);
            }
            mesh.add_triangle(id, id + 1, id + 2);
            mesh.add_triangle(id, id + 2, id + 3);
        }
        if b.s.hi != b.s.lo {
            stroke_line(
                &p,
                pos2(x, project_y(b.s.lo)),
                pos2(x, project_y(b.s.hi)),
                line,
                1.0,
            );
        }
        if b.s.valid < b.s.count && !mini {
            stroke_line(
                &p,
                pos2(x, rect.bottom() - 5.),
                pos2(x, rect.bottom()),
                colors.marker,
                1.2,
            );
        }
        if bins.len() < 56 {
            p.circle_filled(at, 2.1, line);
        }
        last = Some(at);
        poly.push(at);
    }
    if !mesh.indices.is_empty() {
        p.add(Shape::mesh(mesh));
    }
    if poly.len() >= 2 {
        p.add(Shape::line(
            poly,
            Stroke::new(if mini { 1f32 } else { 1.55f32 }, line),
        ));
    }
}
impl Chart {
    pub fn reset(&mut self, n: usize) {
        let abs = self.absolute;
        let sel = self.selecting;
        *self = Self {
            view: 0..n,
            absolute: abs,
            selecting: sel,
            ..Self::default()
        };
    }
    pub fn tail(&mut self, t: &Trace) {
        let span = if self.view.is_empty() {
            (t.hz as usize).max(120)
        } else {
            self.view.len().max(1)
        };
        self.view = t.len().saturating_sub(span)..t.len();
        self.follow = true;
    }
    pub fn fit(&mut self, n: usize) {
        self.view = 0..n;
        self.selection = None;
        self.follow = false;
    }
    pub fn measured(&self) -> Range<usize> {
        self.selection.clone().unwrap_or_else(|| self.view.clone())
    }
    pub fn zoom(&mut self, n: usize, factor: f64, anchor: f64) {
        if n == 0 {
            return;
        }
        let span = ((self.view.len() as f64 * factor).round() as usize).clamp(8.min(n), n);
        let a = self.view.start as f64 + anchor * (self.view.len() as f64 - span as f64);
        let start = (a.round() as usize).min(n - span);
        self.view = start..start + span;
        self.follow = false;
    }
    fn x_time(&self, t: &Trace, i: usize) -> String {
        let ms = i as f64 * 1000. / t.hz as f64;
        if self.absolute && t.start_ms > 0. {
            let v = t.start_ms + ms;
            if let Some(dt) = chrono::DateTime::from_timestamp_micros((v * 1000.).round() as i64) {
                return dt
                    .with_timezone(&chrono::Local)
                    .format(if self.view.len() * 10 < t.hz as usize {
                        "%H:%M:%S%.6f"
                    } else {
                        "%H:%M:%S%.3f"
                    })
                    .to_string();
            }
        }
        let rel = if let Some(k) = t.trigger {
            ms - 1000. * k as f64 / t.hz as f64
        } else {
            t.origin_ms + ms
        };
        let span = self.view.len() as f64 * 1000. / t.hz as f64;
        if span >= 60000. {
            format!("{:.1} s", rel / 1000.)
        } else if span >= 3000. {
            format!("{:.3} s", rel / 1000.)
        } else if span < 2. {
            format!("{:.0} µs", rel * 1000.)
        } else if span < 50. {
            format!("{rel:.2} ms")
        } else {
            format!("{} ms", axis_num((rel * 100.).round() / 100.))
        }
    }
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        t: &Trace,
        log: bool,
        mini: bool,
        level: Option<f32>,
        waiting: bool,
    ) -> Result<()> {
        let colors = palette(ui.ctx());
        let size = ui.available_size();
        let (card, _) = ui.allocate_exact_size(size, Sense::hover());
        let p = ui.painter().clone();
        p.rect(card, 12., colors.plot, Stroke::new(1_f32, colors.line));
        let overview = mini && card.height() > 312.;
        let chart = Rect::from_min_max(
            card.min + vec2(73., 51.),
            card.max - vec2(31., if overview { 109. } else { 47. }),
        );
        if chart.width() < 100. || chart.height() < 70. {
            return Ok(());
        }
        let n = t.len();
        if n == 0 || self.view.is_empty() {
            text(
                &p,
                card.center(),
                Align2::CENTER_CENTER,
                if waiting {
                    "等待触发…"
                } else {
                    "等待采样数据…"
                },
                FontId::proportional(18.),
                colors.wave,
            );
            return Ok(());
        }
        let response = ui.interact(
            chart,
            ui.make_persistent_id("plot"),
            Sense::click_and_drag(),
        );
        let (pos, scroll, shift) = ui.input(|i| {
            (
                i.pointer.hover_pos(),
                i.raw_scroll_delta.y,
                i.modifiers.shift,
            )
        });
        let hover = pos.filter(|x| chart.contains(*x) && response.hovered());
        let part = |x: f32| ((x - chart.left()) / chart.width()).clamp(0., 1.) as f64;
        if let Some(pos) = hover {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            if scroll != 0. {
                self.zoom(n, (-scroll as f64 / 260.).clamp(-1., 1.).exp(), part(pos.x));
            }
        }
        if response.double_clicked() {
            self.fit(n);
        } else if response.clicked() {
            self.selection = None;
        }
        if response.drag_started() {
            self.follow = false;
            if shift || self.selecting {
                self.anchor = ui.input(|i| i.pointer.press_origin()).map(|v| {
                    (self.view.start + (part(v.x) * self.view.len() as f64) as usize)
                        .min(self.view.end - 1)
                });
            }
        }
        if response.dragged() || response.drag_stopped() {
            if let Some(a) = self.anchor {
                if let Some(v) = response.interact_pointer_pos() {
                    let k = (self.view.start + (part(v.x) * self.view.len() as f64) as usize)
                        .min(self.view.end - 1);
                    self.selection = Some(a.min(k)..a.max(k) + 1);
                }
            } else {
                let dx = (response.drag_delta().x as f64 / chart.width() as f64
                    * self.view.len() as f64)
                    .round();
                let len = self.view.len();
                let i = ((self.view.start as f64 - dx) as usize).min(n - len);
                self.view = i..i + len;
            }
        }
        if response.drag_stopped() {
            self.anchor = None;
        }
        let stats = t.stats(self.view.clone())?;
        if !self.lock_y || self.y.is_none_or(|axis| axis.log != log) {
            self.y = Some(YAxis::new(stats, log));
        }
        let y_axis = self.y.unwrap();
        let (lo, hi) = (y_axis.lo, y_axis.hi);
        let unit = if log { "对数" } else { y_axis.unit };
        let title = card.min + vec2(21., 24.);
        stroke_line(&p, title, title + vec2(16., 0.), colors.wave, 2.6);
        text(
            &p,
            title + vec2(24., 0.),
            Align2::LEFT_CENTER,
            format!("电流  /  {unit}"),
            FontId::proportional(14.),
            colors.text,
        );
        let status = if waiting {
            "等待触发".into()
        } else if let Some(sel) = &self.selection {
            format!("选区   {}", duration(sel.len() as f64 / t.hz as f64))
        } else {
            format!(
                "窗口   {}     /     {} 点",
                duration(self.view.len() as f64 / t.hz as f64),
                self.view.len()
            )
        };
        text(
            &p,
            card.right_top() + vec2(-23., 24.),
            Align2::RIGHT_CENTER,
            status,
            FontId::proportional(13.),
            if waiting || self.selection.is_some() {
                colors.marker
            } else {
                colors.muted
            },
        );
        let project_y = |v: f64| chart.bottom() - ((v - lo) / (hi - lo)) as f32 * chart.height();
        let step = if log {
            let intervals = (f64::from(chart.height()) / 28.).floor().clamp(2., 15.);
            ((hi.floor() - lo.ceil()) / intervals).ceil().max(1.)
        } else {
            nice((hi - lo) / (chart.height() as f64 / 49.).clamp(3., 8.))
        };
        let first = if log {
            lo.ceil()
        } else {
            (lo / step).ceil() * step
        };
        for j in 0..16 {
            let y = first + j as f64 * step;
            if y > hi {
                break;
            }
            let v = project_y(y);
            stroke_line(
                &p,
                pos2(chart.left(), v),
                pos2(chart.right(), v),
                colors.grid,
                1.,
            );
            let label = y_axis.tick(y);
            text(
                &p,
                pos2(chart.left() - 10., v),
                Align2::RIGHT_CENTER,
                label,
                FontId::monospace(12.5),
                colors.muted,
            );
        }
        let divs = ((chart.width() / if self.absolute { 161. } else { 106. }) as usize)
            .clamp(2, 10)
            .min(self.view.len());
        for j in 0..=divs {
            let i = self.view.start + j * self.view.len() / divs;
            let x = chart.left()
                + chart.width() * ((i - self.view.start) as f32 / self.view.len() as f32);
            stroke_line(
                &p,
                pos2(x, chart.top()),
                pos2(x, chart.bottom()),
                colors.grid,
                0.9,
            );
            let mut center = x;
            let label = self.x_time(t, i);
            let half = label.chars().count() as f32 * 3.55;
            center = center.clamp(card.left() + 11. + half, card.right() - 11. - half);
            text(
                &p,
                pos2(center, chart.bottom() + 17.),
                Align2::CENTER_CENTER,
                label,
                FontId::monospace(12.),
                colors.muted,
            );
        }
        let to_x = |i: usize| {
            chart.left()
                + chart.width()
                    * ((i as f64 - self.view.start as f64) / self.view.len() as f64) as f32
        };
        if let Some(s) = self
            .selection
            .as_ref()
            .filter(|s| s.end > self.view.start && s.start < self.view.end)
        {
            let left = to_x(s.start).max(chart.left());
            let right = to_x(s.end).min(chart.right());
            p.rect_filled(
                Rect::from_x_y_ranges(left..=right, chart.y_range()),
                0.,
                AMBER.gamma_multiply(0.20),
            );
            for x in [left, right] {
                stroke_line(
                    &p,
                    pos2(x, chart.top()),
                    pos2(x, chart.bottom()),
                    colors.marker,
                    1.,
                );
            }
        }
        self.wave
            .update(t, self.view.clone(), chart.width() * 1.5)?;
        paint_wave(&p, chart, &self.wave.bins, &self.view, (lo, hi), log, false);
        if let Some(amp) = level {
            let y = project_y(project(amp as f64, log));
            if chart.y_range().contains(y) {
                let mut x = chart.left();
                while x < chart.right() {
                    stroke_line(&p, pos2(x, y), pos2(x + 5., y), colors.marker, 1.);
                    x += 10.;
                }
                tag(
                    &p,
                    Rect::from_center_size(pos2(chart.right() - 55., y), vec2(108., 20.)),
                    &format!("T {}", current(amp as f64)),
                    colors.on_solid,
                    colors.marker,
                );
            }
        }
        if let Some(i) = t.trigger.filter(|i| self.view.contains(i)) {
            let x = to_x(i);
            stroke_line(
                &p,
                pos2(x, chart.top()),
                pos2(x, chart.bottom()),
                colors.marker,
                1.3,
            );
            tag(
                &p,
                Rect::from_center_size(pos2(x, chart.top()), vec2(22., 18.)),
                "T",
                colors.on_solid,
                colors.marker,
            );
        }
        if let Some(mouse) = hover {
            let k = (self.view.start + (part(mouse.x) * self.view.len() as f64) as usize)
                .min(self.view.end - 1);
            let x = to_x(k);
            let v = t.at(k)? as f64;
            stroke_line(
                &p,
                pos2(x, chart.top()),
                pos2(x, chart.bottom()),
                colors.muted,
                1.,
            );
            if v.is_finite() {
                let v = project_y(project(v, log)).clamp(chart.top(), chart.bottom());
                p.circle(
                    pos2(x, v),
                    4.,
                    colors.wave,
                    Stroke::new(1.5f32, colors.plot),
                );
            }
            let anchor = pos2(
                (x + 13.).min(chart.right() - 164.),
                (mouse.y - 61.).max(chart.top() + 3.),
            );
            p.rect(
                Rect::from_min_size(anchor, vec2(164., 53.)),
                7.,
                colors.panel,
                Stroke::new(1_f32, colors.track),
            );
            text(
                &p,
                anchor + vec2(10., 14.),
                Align2::LEFT_CENTER,
                self.x_time(t, k),
                FontId::monospace(12.),
                colors.text,
            );
            text(
                &p,
                anchor + vec2(10., 35.),
                Align2::LEFT_CENTER,
                if v.is_finite() {
                    current(v)
                } else {
                    "缺失样本".into()
                },
                bold(15.),
                colors.wave,
            );
        }
        if overview {
            let m = Rect::from_min_max(
                pos2(chart.left(), card.bottom() - 63.),
                pos2(chart.right(), card.bottom() - 19.),
            );
            text(
                &p,
                pos2(m.left() - 13., m.center().y),
                Align2::RIGHT_CENTER,
                "总览",
                FontId::proportional(12.),
                colors.muted,
            );
            p.rect_filled(m, 4., colors.field);
            self.mini.update(t, t.full(), m.width())?;
            paint_wave(
                &p,
                m,
                &self.mini.bins,
                &t.full(),
                axis(t.all, log),
                log,
                true,
            );
            let show = |i: usize| m.left() + m.width() * (i as f64 / n as f64) as f32;
            let thumb =
                Rect::from_x_y_ranges(show(self.view.start)..=show(self.view.end), m.y_range());
            p.rect(
                thumb,
                4.,
                colors.wave.gamma_multiply(0.055),
                Stroke::new(1.1f32, colors.overview_wave),
            );
            for x in [thumb.left(), thumb.right()] {
                p.rect_filled(
                    Rect::from_center_size(pos2(x, m.center().y), vec2(4., 18.)),
                    2.,
                    colors.wave,
                );
            }
            let res = ui
                .interact(m, ui.make_persistent_id("minimap"), Sense::click_and_drag())
                .on_hover_cursor(CursorIcon::Grab);
            if (res.clicked() || res.dragged())
                && let Some(x) = res.interact_pointer_pos()
            {
                let span = self.view.len();
                let center =
                    (((x.x - m.left()) / m.width()).clamp(0., 1.) as f64 * n as f64) as usize;
                let k = center.saturating_sub(span / 2).min(n - span);
                self.view = k..k + span;
                self.follow = false;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn current_units_use_absolute_values_and_exact_metric_boundaries() {
        for (ua, unit) in [
            (0., "nA"),
            (0.0004, "nA"),
            (0.001, "nA"),
            (0.999, "nA"),
            (1., "µA"),
            (999., "µA"),
            (1000., "mA"),
            (999_999., "mA"),
            (1_000_000., "A"),
            (2_500_000., "A"),
        ] {
            for v in [ua, -ua] {
                assert_eq!(amps(v).1, unit);
                let mut s = Stats::default();
                s.add(f32::NAN);
                s.add(0.);
                s.add(v as f32);
                assert_eq!(YAxis::new(s, false).unit, unit);
            }
        }
        assert_eq!(current(0.001), "1.000 nA");
        assert_eq!(current(-0.25), "-250.0 nA");
        assert_eq!(current(1000.), "1.000 mA");
        assert_eq!(current(1_000_000.), "1.000 A");
        assert_eq!(amps(f64::NAN).0, "—");
    }

    #[test]
    fn logarithmic_scale_labels_each_decade_and_bottoms_out_at_one_na() {
        let mut s = Stats::default();
        s.add(0.);
        s.add(1_000_000.);
        let y = YAxis::new(s, true);
        assert_eq!(y.lo.ceil(), -3.);
        for (exp, label) in [
            (-3., "1 nA"),
            (-2., "10 nA"),
            (-1., "100 nA"),
            (0., "1 µA"),
            (3., "1 mA"),
            (6., "1 A"),
        ] {
            assert_eq!(y.tick(exp), label);
        }
        assert_eq!(YAxis::new(s, false).tick(1_000_000.), "1");
    }
}
