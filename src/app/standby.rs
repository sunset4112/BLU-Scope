use super::*;

impl App {
    pub(super) fn trace_title(&self, ui: &mut Ui) {
        let colors = palette(ui.ctx());
        let t = &self.trace;
        let empty = t.len() == 0;
        let live = self.capture.is_some();
        let (tag, title) = if live {
            (
                "采集中",
                self.port.as_deref().filter(|_| empty).unwrap_or(&t.label),
            )
        } else if empty {
            ("待机", "电流波形")
        } else if t.legacy_example {
            ("旧示例", t.label.as_str())
        } else {
            ("已停止", t.label.as_str())
        };
        let width = if tag.chars().count() > 2 { 63. } else { 48. };
        let (r, _) = ui.allocate_exact_size(vec2(width, 24.), Sense::hover());
        let (bg, fg) = if live {
            (colors.success_bg, colors.success)
        } else {
            (colors.tint, colors.accent)
        };
        ui.painter().rect_filled(r, 5., bg);
        text(
            ui.painter(),
            r.center(),
            Align2::CENTER_CENTER,
            tag,
            FontId::proportional(13.),
            fg,
        );
        let label = abbrev(title, if ui.available_width() > 800. { 33 } else { 20 });
        let heading = ui.label(RichText::new(label).font(bold(18.)).color(colors.text));
        if !empty {
            heading.on_hover_text(format!("{}\n{}", t.label, t.note));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let info = if empty {
                format!(
                    "{}    /    {}",
                    if self.cfg.scope {
                        "触发示波"
                    } else {
                        "数据记录"
                    },
                    format_hz(self.cfg.sample_rate())
                )
            } else {
                format!(
                    "{}    /    {}    /    {} 点",
                    format_hz(t.hz),
                    duration(t.len() as f64 / t.hz as f64),
                    t.len()
                )
            };
            ui.label(RichText::new(info).size(13.).color(colors.muted));
        });
    }

    fn standby_message(&self) -> (&'static str, String) {
        if self.task.is_some() {
            ("正在读取文件", String::new())
        } else if self.connecting.is_some() {
            ("正在连接", self.port.clone().unwrap_or_default())
        } else if self.link_errors > 0 {
            ("正在检查连接", "请检查 USB 连接".into())
        } else if self.waiting {
            (
                "等待触发",
                format!(
                    "{}  ·  {}",
                    if self.cfg.falling {
                        "下降沿"
                    } else {
                        "上升沿"
                    },
                    current(f64::from(self.cfg.level_ua))
                ),
            )
        } else if self.capture.is_some() {
            ("等待数据", "正在接收设备数据".into())
        } else if self.connected() {
            ("等待采集", "点击左侧「开始采集」查看波形".into())
        } else if let Some(port) = &self.port {
            ("等待连接", format!("在左侧连接 {port}，或打开已有记录"))
        } else if self.ports.is_empty() {
            ("未发现设备", "接入 USB 后点击「刷新设备」".into())
        } else {
            ("选择设备", "在左侧选择端口并连接".into())
        }
    }

    pub(super) fn standby(&self, ui: &mut Ui) {
        let colors = palette(ui.ctx());
        let (r, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let p = ui.painter();
        let center = r.center();
        p.rect(r, 12., colors.plot, Stroke::new(1_f32, colors.line));
        // Faint graticule only. No axis values or trace until there are samples.
        let step = 48.;
        let nx = (r.width() / (2. * step)) as i32;
        let ny = (r.height() / (2. * step)) as i32;
        let grid = Stroke::new(1_f32, colors.standby_grid);
        for col in -nx..=nx {
            let x = center.x + step * col as f32;
            if x < r.left() + 10. || x > r.right() - 10. {
                continue;
            }
            p.vline(x, r.top() + 1. ..=r.bottom() - 1., grid);
        }
        for row in -ny..=ny {
            let y = center.y + step * row as f32;
            if y < r.top() + 10. || y > r.bottom() - 10. {
                continue;
            }
            p.hline(r.left() + 1. ..=r.right() - 1., y, grid);
        }
        // Keep only the graticule behind a centered dialog.
        if self.prompt.is_some() || self.guide || self.advanced {
            return;
        }
        // Soften the grid behind the status message.
        let mut mesh = Mesh::default();
        mesh.colored_vertex(center, colors.plot);
        let radius = vec2(
            320_f32.min(r.width() * 0.48),
            230_f32.min(r.height() * 0.48),
        );
        for i in 0..=64 {
            let dir = Vec2::angled(std::f32::consts::TAU * i as f32 / 64.);
            mesh.colored_vertex(center + radius * dir, Color32::TRANSPARENT);
            if i > 0 {
                mesh.add_triangle(0, i, i + 1);
            }
        }
        p.add(mesh);

        let c = center - vec2(0., 35.);
        p.circle_filled(c, 33., colors.success_bg);
        p.circle_stroke(c, 33., Stroke::new(1_f32, colors.wave.gamma_multiply(0.25)));
        let pen = Stroke::new(2.2_f32, colors.wave);
        if self.connected() {
            let screen = Rect::from_center_size(c - vec2(0., 2.), vec2(31., 22.));
            p.rect_stroke(screen, 4., pen);
            p.vline(c.x, c.y + 9. ..=c.y + 14., pen);
            p.hline(c.x - 7. ..=c.x + 7., c.y + 14., pen);
            p.circle_filled(c - vec2(0., 2.), 3., colors.wave);
        } else {
            let plug = Rect::from_min_max(c + vec2(-10., -6.), c + vec2(10., 8.));
            p.rect_stroke(
                plug,
                Rounding {
                    nw: 1.,
                    ne: 1.,
                    sw: 5.,
                    se: 5.,
                },
                pen,
            );
            p.rect_stroke(
                Rect::from_min_max(c + vec2(-7., -16.), c + vec2(7., -6.)),
                1.,
                pen,
            );
            for dx in [-3., 3.] {
                p.vline(c.x + dx, c.y - 13. ..=c.y - 10., pen);
            }
            p.vline(c.x, c.y + 8. ..=c.y + 16., pen);
        }
        let (title, detail) = self.standby_message();
        text(
            p,
            center + vec2(0., 28.),
            Align2::CENTER_CENTER,
            title,
            bold(21.),
            colors.text,
        );
        text(
            p,
            center + vec2(0., 61.),
            Align2::CENTER_CENTER,
            detail,
            FontId::proportional(14.),
            colors.muted,
        );
    }
}
