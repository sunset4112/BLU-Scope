use super::*;

pub(super) enum Intent {
    Start { skip_for_session: bool },
    Open(PathBuf),
    Close,
}
pub(super) enum Prompt {
    Power {
        port: String,
        mv: u32,
        sampling: bool,
        skip_for_session: bool,
    },
    Discard(Intent),
    Firmware(String),
}

impl App {
    pub(super) fn prompt_ui(&mut self, ctx: &egui::Context) {
        if let Some(Prompt::Power {
            port, mv, sampling, ..
        }) = self.prompt.as_ref()
            && !self.valid_request(port, *mv, *sampling)
        {
            self.prompt = None;
            return;
        }
        let Some(yes) = self.prompt.as_mut().and_then(|p| p.draw(ctx)) else {
            return;
        };
        if !yes {
            if let Some(Prompt::Power { port, .. }) = self.prompt.as_ref() {
                device::journal::note(port, "已取消开启输出");
            }
            self.prompt = None;
        } else if matches!(self.prompt, Some(Prompt::Power { .. })) {
            self.confirm_output();
        } else if let Some(Prompt::Discard(action)) = self.prompt.take()
            && self.idle()
        {
            // Keep the old trace marked dirty until the replacement actually succeeds.
            match action {
                Intent::Open(path) => self.read_file(path, false),
                Intent::Start { skip_for_session } => {
                    self.start_recording(true);
                    // A failed preflight must leave the old trace and reminder intact.
                    if self.capture.is_some() {
                        self.skip_restart_prompt = skip_for_session;
                    }
                }
                Intent::Close => {
                    if self.disconnect() {
                        self.dirty = false;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                }
            }
        }
        ctx.request_repaint();
    }
}

impl Prompt {
    fn draw(&mut self, ctx: &egui::Context) -> Option<bool> {
        let colors = palette(ctx);
        let (title, primary, color, size) = match self {
            Self::Power { .. } => (
                "开启电压输出？",
                "确认开启",
                colors.accent,
                vec2(380., 280.),
            ),
            Self::Discard(intent) => (
                "当前记录尚未保存",
                match intent {
                    Intent::Start { .. } => "继续采集",
                    Intent::Open(_) => "继续打开",
                    Intent::Close => "退出",
                },
                colors.danger,
                vec2(
                    380.,
                    if matches!(intent, Intent::Start { .. }) {
                        214.
                    } else {
                        178.
                    },
                ),
            ),
            Self::Firmware(_) => ("固件包校验通过", "知道了", colors.success, vec2(480., 178.)),
        };
        let screen = ctx.screen_rect();
        let card = Rect::from_center_size(screen.center(), size);
        let escape = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        Area::new(Id::new("confirmation_overlay"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .default_size(screen.size())
            .constrain(false)
            .movable(false)
            .fade_in(false)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                let shade = ui.interact(screen, ui.id().with("backdrop"), Sense::click());
                let outside = shade.clicked()
                    && shade
                        .interact_pointer_pos()
                        .is_some_and(|p| !card.contains(p));
                let p = ui.painter();
                p.rect_filled(screen, 0., colors.backdrop);
                let shadow = epaint::Shadow {
                    offset: vec2(0., 12.),
                    blur: 42.,
                    spread: 1.,
                    color: Color32::from_black_alpha(63),
                };
                p.add(shadow.as_shape(card, 16.));
                p.rect_filled(card, 16., colors.panel);
                let at = |x, y| card.min + vec2(x, y);
                let icon = at(41., 40.);
                p.circle_filled(icon, 18., color.gamma_multiply(0.1));
                let pen = Stroke::new(2.1_f32, color);
                match self {
                    Self::Power { port, mv, .. } => {
                        let arc = (0..=40)
                            .map(|n| {
                                let a = -0.94 + 5.022 * n as f32 / 40.;
                                icon + vec2(0., 1.) + Vec2::angled(a) * 9.
                            })
                            .collect();
                        p.add(Shape::line(arc, pen));
                        p.vline(icon.x, icon.y - 10. ..=icon.y + 1., pen);
                        let panel = Rect::from_min_max(at(24., 76.), at(size.x - 24., 138.));
                        ui.interact(panel, ui.id().with("port_name"), Sense::hover())
                            .on_hover_text(port.as_str());
                        p.rect_filled(panel, 9., colors.tint);
                        text(
                            p,
                            at(40., 107.),
                            Align2::LEFT_CENTER,
                            port_label(port, 18),
                            bold(15.),
                            colors.text,
                        );
                        text(
                            p,
                            at(size.x - 40., 105.),
                            Align2::RIGHT_CENTER,
                            format!("{:.3} V", f64::from(*mv) / 1000.),
                            bold(26.),
                            colors.accent,
                        );
                        let (note, ink) = if *mv > 5000 {
                            ("超过 5.0 V，尚未实测，请核对额定电压。", colors.danger)
                        } else {
                            ("请确认被测设备支持该电压。", colors.muted)
                        };
                        text(
                            p,
                            at(24., 160.),
                            Align2::LEFT_CENTER,
                            note,
                            FontId::proportional(14.),
                            ink,
                        );
                    }
                    Self::Discard(intent) => {
                        p.vline(icon.x, icon.y - 8. ..=icon.y + 3., pen);
                        p.circle_filled(icon + vec2(0., 8.), 1.5, color);
                        text(
                            p,
                            at(24., 85.),
                            Align2::LEFT_CENTER,
                            if matches!(intent, Intent::Start { .. }) {
                                "重新采集将丢弃当前未保存的波形。"
                            } else {
                                "继续操作将丢弃未保存的波形。"
                            },
                            FontId::proportional(14.),
                            colors.muted,
                        );
                    }
                    Self::Firmware(note) => {
                        p.add(Shape::line(
                            vec![
                                icon + vec2(-8., 0.),
                                icon + vec2(-2., 6.),
                                icon + vec2(9., -6.),
                            ],
                            pen,
                        ));
                        text(
                            p,
                            at(24., 85.),
                            Align2::LEFT_CENTER,
                            note,
                            FontId::proportional(13.),
                            colors.muted,
                        );
                    }
                }
                text(
                    p,
                    at(71., 39.),
                    Align2::LEFT_CENTER,
                    title,
                    bold(19.),
                    colors.text,
                );
                let reminder = match self {
                    Self::Power {
                        skip_for_session, ..
                    } => Some((
                        skip_for_session,
                        "power_reminder",
                        "仅本次运行的当前端口有效",
                    )),
                    Self::Discard(Intent::Start { skip_for_session }) => Some((
                        skip_for_session,
                        "restart_reminder",
                        "仅在本次运行中跳过重新采集确认",
                    )),
                    _ => None,
                };
                if let Some((skip_for_session, id, hint)) = reminder {
                    let mut row = ui.new_child(
                        UiBuilder::new()
                            .id_salt(id)
                            .max_rect(Rect::from_min_size(
                                at(24., size.y - 105.),
                                vec2(size.x - 48., 28.),
                            ))
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    row.spacing_mut().interact_size.y = 26.;
                    row.spacing_mut().icon_width = 16.;
                    row.spacing_mut().icon_spacing = 8.;
                    let widgets = &mut row.visuals_mut().widgets;
                    for w in [
                        &mut widgets.inactive,
                        &mut widgets.hovered,
                        &mut widgets.active,
                    ] {
                        w.rounding = Rounding::same(4.);
                        w.bg_fill = if *skip_for_session {
                            colors.accent
                        } else {
                            colors.panel
                        };
                        w.bg_stroke = Stroke::new(
                            1.2_f32,
                            if *skip_for_session || w.expansion > 0. {
                                colors.accent
                            } else {
                                SUB
                            },
                        );
                        w.fg_stroke = Stroke::new(1.8_f32, colors.on_solid);
                    }
                    row.checkbox(
                        skip_for_session,
                        RichText::new("本次不再提示").color(colors.text).size(14.),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(hint);
                }
                let button = |label: &str, bg, fg, border| {
                    Button::new(RichText::new(label).font(bold(14.)).color(fg))
                        .rounding(8.)
                        .fill(bg)
                        .stroke(Stroke::new(1_f32, border))
                };
                let y = size.y - 63.;
                let w = (size.x - 60.) / 2.;
                let cancel = !matches!(self, Self::Firmware(_))
                    && ui
                        .put(
                            Rect::from_min_size(at(24., y), vec2(w, 40.)),
                            button("取消", colors.panel, colors.text, colors.line),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .clicked();
                let confirm = ui
                    .put(
                        Rect::from_min_size(at(size.x - 24. - w, y), vec2(w, 40.)),
                        button(primary, color, colors.on_solid, color),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked();
                if escape || cancel || outside {
                    Some(false)
                } else if confirm && ui.is_visible() {
                    Some(true)
                } else {
                    None
                }
            })
            .inner
    }
}
