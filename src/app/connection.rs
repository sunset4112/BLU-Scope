use super::*;

const PORT_WIDTH: f32 = 130.;

#[derive(Debug, PartialEq)]
pub(super) enum CalculationVoltage {
    Preset(u32),
    Output(u32),
    Recorded(u32),
    Manual,
    Unknown,
}

fn selected_port_label(ui: &Ui, port: &str) -> String {
    let colors = palette(ui.ctx());
    let spacing = ui.spacing();
    let available =
        PORT_WIDTH - 2. * spacing.button_padding.x - spacing.icon_width - spacing.icon_spacing - 2.;
    let font = TextStyle::Button.resolve(ui.style());
    let fits = |text: &String| {
        let galley = ui
            .painter()
            .layout_no_wrap(text.clone(), font.clone(), colors.text);
        galley.size().x <= available
    };
    if !port.starts_with("/dev/") {
        let label = format!("BLU · {port}");
        return if fits(&label) { label } else { port.to_owned() };
    }
    (8..=14)
        .rev()
        .map(|limit| port_label(port, limit))
        .find(fits)
        .unwrap_or_else(|| port_label(port, 7))
}

impl App {
    pub(super) fn refresh_devices(&mut self) {
        if !self.idle() || self.connected() {
            return;
        }
        match device::discover() {
            Ok(ports) => self.set_ports(ports),
            Err(e) => self.fail(format!("枚举 BLU 设备失败 · {e:#}")),
        }
    }

    pub(super) fn set_ports(&mut self, ports: Vec<String>) {
        self.ports = ports;
        if !self.port.as_ref().is_some_and(|p| self.ports.contains(p)) {
            self.skip_power_for = None;
            self.port = match self.ports.as_slice() {
                [one] => Some(one.clone()),
                _ => None,
            };
        }
        if let Some(port) = &self.port {
            self.say(format!("已发现 BLU · {port}"));
        } else if self.ports.is_empty() {
            self.say("未发现 BLU 设备");
        } else {
            self.say(format!("发现 {} 台设备，请选择端口", self.ports.len()));
        }
    }

    pub(super) fn connected(&self) -> bool {
        self.device.is_some() || self.power_job.is_some() || self.capture.is_some()
    }

    pub(super) fn output_mv(&self) -> Option<u32> {
        self.device
            .as_ref()
            .and_then(Device::output_mv)
            .or_else(|| self.capture.as_ref().and_then(|job| job.output_mv))
            .or(self.adjusting_from)
    }

    pub(super) fn connect(&mut self) {
        if self.preview || self.connected() || !self.idle() || self.prompt.is_some() {
            return;
        }
        let Some(port) = self.port.clone() else {
            return;
        };
        self.say(format!("正在连接 {port}…"));
        self.connecting = Some(thread::spawn(move || Device::connect(port)));
    }

    pub(super) fn disconnect(&mut self) -> bool {
        self.dismiss_power();
        self.pending_mv = None;
        if let Some(mut device) = self.device.take() {
            let port = device.port.clone();
            if let Err(e) = device.shutdown() {
                self.fail(format!("{port} 断开时发生错误 · {e:#}，请核实实际输出"));
                return false;
            }
            device::journal::note(port.as_str(), "手动断开连接");
            self.say(format!("{port} 已断开"));
        }
        true
    }

    pub(super) fn poll_connection(&mut self, ctx: &egui::Context) {
        if self.connecting.as_ref().is_some_and(|t| t.is_finished()) {
            let result = self
                .connecting
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("连接线程异常退出")));
            match result {
                Ok(d) => {
                    self.say(format!("已连接 {} · 已请求关闭输出", d.port));
                    self.last_check = Instant::now();
                    self.link_errors = 0;
                    self.device = Some(d);
                }
                Err(e) => {
                    device::journal::note(
                        self.port.as_deref().unwrap_or("BLU"),
                        format!("连接失败 · {e:#}"),
                    );
                    self.fail(format!("连接失败 · {e:#}"));
                }
            }
        }
        if self.power_job.as_ref().is_some_and(|job| job.is_finished()) {
            self.finish_power();
        }
        if self.device.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
            if self.last_check.elapsed() >= Duration::from_millis(500) {
                self.last_check = Instant::now();
                if let Some(d) = self.device.as_ref() {
                    self.handle_port_check(d.pending());
                }
            }
        }
    }

    pub(super) fn handle_port_check(&mut self, check: Result<u32>) {
        let Some(d) = &self.device else { return };
        let port = d.port.clone();
        match check {
            Ok(_) => {
                if self.link_errors > 0 {
                    device::journal::note(&port, "串口状态查询已恢复");
                    self.say(format!("{port} 串口状态查询已恢复 · 请核实实际输出"));
                }
                self.link_errors = 0;
            }
            Err(e) => {
                self.pending_mv = None;
                self.dismiss_power();
                self.link_errors += 1;
                let msg = format!("串口检查失败 {}/3 · {e:#}", self.link_errors);
                device::journal::note(&port, &msg);
                if self.link_errors >= 3 {
                    self.device = None;
                    self.link_errors = 0;
                    self.fail(format!(
                        "{port} {msg} · 已释放端口，请核实实际输出后重新连接"
                    ));
                } else {
                    self.fail(format!("{port} {msg} · 正在复查"));
                }
            }
        }
    }

    pub(super) fn finish_power(&mut self) {
        let Some(job) = self.power_job.take() else {
            return;
        };
        let adjusted = self.adjusting_from.take().is_some();
        let Ok((mut device, mut result)) = job.join() else {
            self.pending_mv = None;
            self.fail("电源操作异常退出，请检查设备实际输出");
            return;
        };
        // A close request may arrive just after the worker sent the ON command.
        if self.cancel_power.load(Ordering::Acquire)
            && result.is_ok()
            && device.output_mv().is_some()
        {
            result = device.disable_output();
        }
        let port = device.port.clone();
        let active = device.output_mv();
        if active.is_none() || result.is_err() {
            self.pending_mv = None;
        }
        let unknown = device.uncertain();
        self.device = Some(device);
        self.last_check = Instant::now();
        match result {
            Ok(()) => match active {
                Some(mv) if adjusted => self.say(format!(
                    "{port} 已发送 {:.3} V 调压指令",
                    f64::from(mv) / 1000.
                )),
                Some(mv) => self.say(format!("{port} 已请求输出 {:.3} V", f64::from(mv) / 1000.)),
                None => self.say(format!("{port} 已请求关闭输出")),
            },
            Err(e) => {
                let next = if unknown {
                    "请检查实际输出并重试关闭"
                } else {
                    "端口保留，详见串口诊断"
                };
                device::journal::note(&port, format!("电源操作失败 · {e:#}"));
                self.fail(format!("{port} · {e:#} · {next}"));
            }
        }
    }

    pub(super) fn dismiss_power(&mut self) {
        if matches!(self.prompt, Some(Prompt::Power { .. })) {
            self.prompt = None;
        }
    }

    fn can_enable_output(&self) -> bool {
        if self.preview
            || self.link_errors != 0
            || self.port.is_none()
            || !(signal::MIN_OUTPUT_MV..=signal::MAX_OUTPUT_MV).contains(&self.cfg.output_mv)
        {
            return false;
        }
        if let Some(c) = &self.capture {
            return c.can_enable();
        }
        self.idle()
            && self.device.as_ref().is_some_and(|d| {
                Some(&d.port) == self.port.as_ref() && d.output_mv().is_none() && !d.uncertain()
            })
    }

    pub(super) fn valid_request(&self, port: &str, mv: u32, sampling: bool) -> bool {
        self.can_enable_output()
            && self.port.as_deref() == Some(port)
            && self.cfg.output_mv == mv
            && sampling == self.capture.is_some()
    }

    pub(super) fn switch_output(&mut self) {
        self.pending_mv = None;
        self.last_adjust = None;
        if self.adjusting_from.is_some() {
            self.cancel_power.store(true, Ordering::Release);
            self.say("正在关闭输出…");
        } else if let Some(c) = &self.capture
            && (c.output_mv.is_some() || c.enabling)
        {
            c.request_disable();
            self.say("正在关闭输出…");
        } else if self
            .device
            .as_ref()
            .is_some_and(|d| d.output_mv().is_some() || d.uncertain())
        {
            self.run_power(None);
        } else if self.prompt.is_none()
            && self.can_enable_output()
            && let Some(port) = &self.port
        {
            if self.skip_power_for.as_ref() == Some(port) {
                // Still requires an explicit click and all the usual connection and voltage checks.
                self.enable_requested_output(self.cfg.output_mv);
            } else {
                self.prompt = Some(Prompt::Power {
                    port: port.clone(),
                    mv: self.cfg.output_mv,
                    sampling: self.capture.is_some(),
                    skip_for_session: false,
                });
            }
        }
    }

    pub(super) fn confirm_output(&mut self) {
        let Some(Prompt::Power {
            port,
            mv,
            sampling,
            skip_for_session,
        }) = self.prompt.as_ref()
        else {
            return;
        };
        if !self.valid_request(port, *mv, *sampling) {
            self.prompt = None;
            return;
        }
        if *skip_for_session {
            self.skip_power_for = Some(port.clone());
        }
        let mv = *mv;
        self.prompt = None;
        self.enable_requested_output(mv);
    }

    fn enable_requested_output(&mut self, mv: u32) {
        if let Some(c) = self.capture.as_mut() {
            if c.request_enable(mv) {
                self.cancel_power.store(false, Ordering::Release);
                device::journal::note(
                    self.port.as_deref().unwrap_or("BLU"),
                    format!("采集期间手动开启 {mv} mV"),
                );
                self.say("正在开启输出…");
            }
        } else {
            self.run_power(Some(mv));
        }
    }

    fn run_power(&mut self, enable_mv: Option<u32>) {
        let Some(mut device) = self.device.take() else {
            return;
        };
        let action = if let Some(mv) = enable_mv {
            format!("正在设定 {mv} mV 并开启输出…")
        } else {
            "正在关闭输出…".to_string()
        };
        device::journal::note(&device.port, &action);
        self.say(action);
        self.cancel_power.store(false, Ordering::Release);
        let cancel = self.cancel_power.clone();
        self.power_job = Some(thread::spawn(move || {
            let result = if let Some(mv) = enable_mv {
                device.enable_output(mv, &cancel)
            } else {
                device.disable_output()
            };
            (device, result)
        }));
    }

    pub(super) fn source_controls(&mut self, ui: &mut Ui) {
        let colors = palette(ui.ctx());
        let idle = self.idle();
        let connected = self.connected();
        ui.horizontal(|ui| {
            heading(ui, "设备连接");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if connected {
                    if self.link_errors > 0 {
                        ui.label(RichText::new("检查连接中").color(colors.danger).size(13.));
                    } else {
                        ui.label(RichText::new("已连接").color(colors.success).size(13.));
                    }
                } else if ui
                    .add_enabled(
                        idle,
                        Button::new(RichText::new("刷新设备").color(colors.accent).size(13.))
                            .frame(false),
                    )
                    .clicked()
                {
                    self.refresh_devices();
                }
            });
        });
        ui.horizontal(|ui| {
            ui.add_enabled_ui(idle && !connected && !self.ports.is_empty(), |ui| {
                let was = self.port.clone();
                // ComboBox::width is a minimum. Keep long Unix paths from widening the sidebar.
                ui.set_max_width(PORT_WIDTH);
                ui.spacing_mut().button_padding.x = 7.;
                let selected = self
                    .port
                    .as_deref()
                    .map(|port| selected_port_label(ui, port));
                ComboBox::from_id_salt("source")
                    .width(PORT_WIDTH)
                    .truncate()
                    .height(215.)
                    .selected_text(selected.unwrap_or_else(|| {
                        if self.ports.is_empty() {
                            "未发现设备".into()
                        } else {
                            "选择端口".into()
                        }
                    }))
                    .show_ui(ui, |ui| {
                        for p in &self.ports {
                            ui.selectable_value(&mut self.port, Some(p.clone()), port_label(p, 36))
                                .on_hover_text(p);
                        }
                    })
                    .response
                    .on_hover_text(self.port.as_deref().unwrap_or("选择端口"));
                if was != self.port
                    && let Some(port) = &self.port
                {
                    self.skip_power_for = None;
                    self.say(format!("已选择 {port}"));
                }
            });
            let label = if connected {
                "断开设备"
            } else if self.connecting.is_some() {
                "连接中…"
            } else {
                "连接设备"
            };
            let button = Button::new(RichText::new(label).size(13.5).color(if connected {
                colors.text
            } else {
                colors.accent
            }))
            .fill(if connected { colors.field } else { colors.tint })
            .min_size(vec2(85., 32.));
            if ui
                .add_enabled(idle && self.port.is_some(), button)
                .on_hover_text(if connected {
                    "断开前会尝试关闭输出"
                } else {
                    "连接后先关闭设备输出，不启动采集"
                })
                .clicked()
            {
                if connected {
                    self.disconnect();
                } else {
                    self.connect();
                }
            }
        });
    }

    /// Coalesce drag events, keeping the last value even when the pointer stops.
    /// The UI never queues a history of intermediate voltages for the device.
    pub(super) fn pump_voltage(&mut self, ctx: &egui::Context) {
        let Some(mv) = self.pending_mv else { return };
        if self.output_mv().is_none()
            || self.link_errors != 0
            || self.cancel_power.load(Ordering::Acquire)
        {
            self.pending_mv = None;
            return;
        }
        if self.power_job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(8));
            return;
        }
        let delay = Duration::from_millis(40);
        if let Some(last) = self.last_adjust {
            let wait = delay.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                ctx.request_repaint_after(wait);
                return;
            }
        }
        self.pending_mv = None;
        if let Some(job) = &self.capture {
            if !job.disabling() && !job.stopping() {
                job.request_voltage(mv);
                self.last_adjust = Some(Instant::now());
            } else if !job.disabling() {
                // Wait for the same port to come back from the sampling thread.
                self.pending_mv = Some(mv);
            }
            return;
        }
        if self.output_mv() == Some(mv) {
            return;
        }
        let Some(mut device) = self.device.take() else {
            return;
        };
        if device.uncertain() {
            self.device = Some(device);
            return;
        }
        self.adjusting_from = device.output_mv();
        self.last_adjust = Some(Instant::now());
        self.power_job = Some(thread::spawn(move || {
            let outcome = device.change_voltage(mv);
            (device, outcome)
        }));
        ctx.request_repaint_after(Duration::from_millis(8));
    }

    pub(super) fn power_controls(&mut self, ui: &mut Ui) {
        let colors = palette(ui.ctx());
        let active = self.output_mv();
        let adjusting = self.adjusting_from.is_some();
        let confirming = matches!(self.prompt, Some(Prompt::Power { .. }));
        let enabling = self.capture.as_ref().is_some_and(|c| c.enabling);
        let can_enable_live =
            self.capture.as_ref().is_some_and(Capture::can_enable) && self.port.is_some();
        let closing = (self.capture.as_ref().is_some_and(|c| c.disabling())
            && (active.is_some() || enabling))
            || (adjusting && self.cancel_power.load(Ordering::Acquire));
        let unknown = self.device.as_ref().is_some_and(Device::uncertain);
        let (state, color) = if self.power_job.is_some() && !adjusting {
            ("正在写入", colors.accent)
        } else if unknown {
            ("输出状态未知", colors.danger)
        } else if self.link_errors != 0 {
            ("检查连接中", colors.danger)
        } else if closing {
            ("正在关闭", colors.danger)
        } else if enabling {
            ("正在开启", colors.accent)
        } else if confirming {
            ("等待确认", colors.accent)
        } else if adjusting || self.pending_mv.is_some() {
            ("调压中", colors.danger)
        } else if active.is_some() {
            ("实时调压", colors.danger)
        } else if self.connected() {
            ("已请求关闭", colors.success)
        } else if self.connecting.is_some() {
            ("正在连接", colors.muted)
        } else {
            ("未连接", colors.muted)
        };
        ui.horizontal(|ui| {
            heading(ui, "设备供电");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(state).color(color).size(13.))
                    .on_hover_text("状态来自串口指令，实际输出电压需要测量确认。");
            });
        });
        let before = self.cfg.output_mv;
        let editable = !unknown
            && !confirming
            && !enabling
            && !closing
            && self.link_errors == 0
            && (self.idle()
                || can_enable_live
                || active.is_some() && !self.capture.as_ref().is_some_and(|c| c.stopping()));
        ui.add_enabled_ui(editable, |ui| {
            row(ui, "设定输出电压", |ui| {
                voltage_field(ui, &mut self.cfg.output_mv)
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                ui.spacing_mut().slider_width = 151.;
                ui.spacing_mut().interact_size.y = 20.;
                small(ui, "0.5 V");
                ui.add(
                    Slider::new(
                        &mut self.cfg.output_mv,
                        signal::MIN_OUTPUT_MV..=signal::MAX_OUTPUT_MV,
                    )
                    .show_value(false)
                    .clamping(SliderClamping::Edits)
                    .step_by(10.)
                    .trailing_fill(true),
                )
                .on_hover_text(if active.is_some() {
                    "拖动实时调压，松手后保留最终值"
                } else {
                    "左右拖动预设电压，不会开启输出"
                });
                small(ui, "5.1 V");
            });
        });
        if self.cfg.output_mv != before && active.is_some() && editable {
            self.pending_mv = Some(self.cfg.output_mv);
        }
        let enabled = !closing
            && !confirming
            && (active.is_some() || enabling || unknown || self.can_enable_output());
        let (label, fill, fg) = match active {
            _ if confirming => ("等待确认".to_owned(), colors.field, colors.muted),
            _ if closing => ("正在关闭…".to_owned(), colors.field, colors.muted),
            _ if enabling => ("取消开启".to_owned(), colors.danger, colors.on_solid),
            _ if self.power_job.is_some() && !adjusting => {
                ("正在发送指令…".to_owned(), colors.field, colors.muted)
            }
            _ if unknown => ("重试关闭输出".to_owned(), colors.danger, colors.on_solid),
            Some(mv) => (
                format!("关闭输出   ·   {:.3} V", f64::from(mv) / 1000.),
                colors.danger,
                colors.on_solid,
            ),
            None => ("开启输出".to_owned(), colors.tint, colors.accent),
        };
        let b = Button::new(RichText::new(label).color(fg).size(14.))
            .fill(fill)
            .min_size(vec2(224., 34.));
        if ui
            .vertical_centered(|ui| ui.add_enabled(enabled, b))
            .inner
            .on_disabled_hover_text(if !self.connected() {
                "请先连接设备"
            } else {
                "正在处理设备指令或等待确认"
            })
            .clicked()
        {
            self.switch_output();
        }
        self.pump_voltage(ui.ctx());
        self.calculation_voltage_row(ui);
    }

    // Keep the device preset and the offline reference separate. Changing the
    // latter must never schedule a command, even if a device is connected.
    pub(super) fn calculation_voltage(&self) -> CalculationVoltage {
        use CalculationVoltage::*;
        if let Some(job) = &self.capture {
            return Output(job.output_mv.unwrap_or(0));
        }
        if self.trace.len() > 0 && self.trace.levels.is_empty() {
            return Manual;
        }
        if !self.connected()
            && let Some(step) = self
                .trace
                .voltage_at(self.chart.measured().end.saturating_sub(1))
        {
            return Recorded(step.mv);
        }
        if self.device.as_ref().is_some_and(Device::uncertain) {
            return Unknown;
        }
        self.output_mv()
            .map(Output)
            .unwrap_or(Preset(self.cfg.output_mv))
    }

    fn calculation_voltage_row(&mut self, ui: &mut Ui) {
        let colors = palette(ui.ctx());
        row(ui, "计算电压", |ui| {
            use CalculationVoltage::*;
            let (mv, source, hint) = match self.calculation_voltage() {
                Manual => {
                    ui.add(
                        DragValue::new(&mut self.cfg.volts)
                            .speed(0.01)
                            .range(0.001..=1000.)
                            .fixed_decimals(3)
                            .suffix(" V"),
                    )
                    .on_hover_text("这份记录没有分段电压，可手动设置功耗估算值。");
                    small(ui, "手动");
                    return;
                }
                Unknown => {
                    small(ui, "输出状态未知");
                    return;
                }
                Preset(mv) => (mv, "预设", "待机时跟随预设，采集中关闭输出按 0 V 计算。"),
                Recorded(mv) => (
                    mv,
                    "记录",
                    "显示选区或窗口末尾的记录电压，功耗按各段电压计算。",
                ),
                Output(mv) => (
                    mv,
                    "自动",
                    "根据成功写入的输出指令估算，调压不改变历史功耗。",
                ),
            };
            ui.label(
                RichText::new(format!("{:.3} V", f64::from(mv) / 1000.))
                    .font(bold(14.))
                    .color(colors.text),
            )
            .on_hover_text(hint);
            small(ui, source).on_hover_text(hint);
        });
    }
}
