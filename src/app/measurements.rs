use super::*;
use crate::trace::Stats;

impl App {
    pub(super) fn measurements(&self, ui: &mut Ui, stats: Stats) {
        let colors = palette(ui.ctx());
        // Only the first readout follows arriving samples. The other five use the
        // visible window or selection, including when a saved file is open.
        let live = self.capture.as_ref().and_then(Capture::live_ua);
        let valid = stats.valid > 0;
        let data = [
            ("实时电流", live.map(amps)),
            ("平均电流", valid.then(|| amps(stats.mean()))),
            ("峰值电流", valid.then(|| amps(f64::from(stats.hi)))),
            ("最小电流", valid.then(|| amps(f64::from(stats.lo)))),
            (
                "平均功率",
                valid.then(|| scaled(stats.mean_uw(), ["nW", "µW", "mW", "W"])),
            ),
            (
                "有效电量",
                valid.then(|| {
                    scaled(
                        stats.mah(self.trace.hz) * 1000.,
                        ["nAh", "µAh", "mAh", "Ah"],
                    )
                }),
            ),
        ];
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 87.), Sense::hover());
        let p = ui.painter();
        p.rect(area, 10., colors.panel, Stroke::new(1_f32, colors.line));
        let slot = area.width() / data.len() as f32;
        let pad = (slot * 0.1).clamp(10., 19.);
        let size = (slot * 0.15).clamp(19., 25.);
        let unit_font = FontId::proportional(if slot < 125. { 12. } else { 13. });
        let first = Rect::from_min_size(area.min, vec2(slot, area.height()));
        ui.interact(first, ui.id().with("live_current"), Sense::hover())
            .on_hover_text("显示最新采样值，不受保存速率、缩放或选区影响。");
        let power = first.translate(vec2(4. * slot, 0.));
        ui.interact(power, ui.id().with("mean_power"), Sense::hover())
            .on_hover_text(if self.trace.levels.is_empty() && self.trace.len() > 0 {
                "按手动填写的计算电压估算功耗。"
            } else {
                "按采样时的输出电压分段估算功耗，调压不会改变之前的样本。"
            });
        for (i, (label, reading)) in data.into_iter().enumerate() {
            let x = area.left() + slot * i as f32;
            if i > 0 {
                p.vline(
                    x,
                    area.top() + 17. ..=area.bottom() - 17.,
                    Stroke::new(1_f32, colors.line),
                );
            }
            let left = x + pad;
            let title = text(
                p,
                pos2(left, area.top() + 23.),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(13.),
                colors.muted,
            );
            if i == 0 && live.is_some() {
                p.circle_filled(
                    pos2(title.right() + 10., title.center().y),
                    3.5,
                    colors.success,
                );
            }

            let origin = pos2(left, area.top() + 55.);
            let Some((value, unit)) = reading else {
                text(p, origin, Align2::LEFT_CENTER, "—", bold(23.), SUB);
                continue;
            };
            let color = if i == 0 || (i == 1 && live.is_none()) {
                colors.accent
            } else {
                colors.text
            };
            // Keep long signed readings and their units inside narrow columns.
            let suffix = p.layout_no_wrap(unit.into(), unit_font.clone(), colors.muted);
            let room = slot - pad - 12. - suffix.size().x;
            let mut number = p.layout_no_wrap(value.clone(), bold(size), color);
            if number.size().x > room {
                let smaller = (size * room / number.size().x).floor().max(12.);
                number = p.layout_no_wrap(value, bold(smaller), color);
            }
            let unit_at = origin + vec2(number.size().x + 5., 3. - suffix.size().y * 0.5);
            p.galley(origin - vec2(0., number.size().y * 0.5), number, color);
            p.galley(unit_at, suffix, colors.muted);
        }
    }
}
