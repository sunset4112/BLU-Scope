use crate::{
    capture::{Capture, Event},
    chart::Chart,
    device::{self, Device},
    files,
    signal::{self, Settings},
    trace::{RATES, Trace},
    ui::*,
};
use anyhow::{Context as _, Result};
use eframe::egui::{self, *};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

mod connection;
mod dialog;
mod measurements;
mod standby;
mod updates;
use dialog::{Intent, Prompt};

enum Output {
    Loaded(Trace),
    Saved(String, bool),
    Info(String),
}
type Task = JoinHandle<Result<Output>>;
// Shorten only the label. The complete, verified path always goes to the driver.
fn port_label(port: &str, max_chars: usize) -> String {
    let Some(name) = port.strip_prefix("/dev/") else {
        return format!("BLU  ·  {port}");
    };
    let n = name.chars().count();
    if n <= max_chars {
        return name.to_owned();
    }
    let start: String = name.chars().take(max_chars - 7).collect();
    let end: String = name.chars().skip(n - 6).collect();
    format!("{start}…{end}")
}

fn prefs() -> Option<PathBuf> {
    #[cfg(windows)]
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("BluScopeRust");
    #[cfg(target_os = "linux")]
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|s| PathBuf::from(s).join(".config")))?
        .join("blu-scope");
    #[cfg(target_os = "macos")]
    let dir =
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support/BLU Scope");
    Some(dir.join("settings.json"))
}

// Theme changes are saved independently. They must never persist a pending
// voltage, unsaved calibration edits or session-only confirmations.
fn read_theme(path: Option<&Path>) -> Theme {
    match path.and_then(|p| std::fs::read_to_string(p).ok()) {
        Some(value) if value.trim() == "dark" => Theme::Dark,
        _ => Theme::Light,
    }
}

fn save_theme(path: &Path, theme: Theme) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(path.parent().context("无法确定主题目录")?)?;
    files::atomic(path, |file| {
        file.write_all(if theme == Theme::Dark {
            b"dark"
        } else {
            b"light"
        })?;
        Ok(())
    })
}

fn snap(path: &Path, image: &ColorImage) -> Result<()> {
    files::atomic(path, |file| {
        let mut enc = png::Encoder::new(file, image.width() as u32, image.height() as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header()?;
        let pixels: Vec<u8> = image
            .pixels
            .iter()
            .flat_map(|p| p.to_srgba_unmultiplied())
            .collect();
        w.write_image_data(&pixels)?;
        w.finish()?;
        Ok(())
    })
}

pub struct App {
    cfg: Settings,
    theme_path: Option<PathBuf>,
    trace: Arc<Trace>,
    chart: Chart,
    dirty: bool,
    ports: Vec<String>,
    port: Option<String>,
    device: Option<Device>,
    connecting: Option<JoinHandle<Result<Device>>>,
    last_check: Instant,
    link_errors: u8,
    power_job: Option<JoinHandle<(Device, Result<()>)>>,
    cancel_power: Arc<AtomicBool>,
    prompt: Option<Prompt>,
    // Independent runtime preferences. Never serialize them with Settings.
    skip_power_for: Option<String>,
    skip_restart_prompt: bool,
    adjusting_from: Option<u32>,
    pending_mv: Option<u32>,
    last_adjust: Option<Instant>,
    diagnostics: bool,
    folder: Option<PathBuf>,
    status: String,
    error: bool,
    advanced: bool,
    guide: bool,
    updates: updates::Updates,
    shot: Option<PathBuf>,
    preview: bool,
    task: Option<Task>,
    capture: Option<Capture>,
    waiting: bool,
    started: Instant,
    tick: Instant,
    counts: (u64, u64, u64),
    shots: usize,
    record_error: bool,
    frames: u32,
    opening: Option<PathBuf>,
    export_mode: u8,
}
impl App {
    pub fn new(ctx: &egui::Context, preview: Option<PathBuf>, opening: Option<PathBuf>) -> Self {
        let settings_path = if preview.is_none() { prefs() } else { None };
        let theme_path = settings_path
            .as_ref()
            .map(|p| p.with_file_name("theme.txt"));
        style(ctx, read_theme(theme_path.as_deref()));
        let mut cfg = settings_path
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|s| serde_json::from_slice::<Settings>(&s).ok())
            .unwrap_or_default();
        cfg.validate();
        let t = Trace::new("等待采集", cfg.sample_rate(), 0.);
        let mut chart = Chart::default();
        chart.reset(t.len());
        let mut app = Self {
            cfg,
            theme_path,
            trace: Arc::new(t),
            chart,
            dirty: false,
            port: None,
            ports: vec![],
            device: None,
            connecting: None,
            last_check: Instant::now(),
            link_errors: 0,
            power_job: None,
            cancel_power: Arc::new(AtomicBool::new(false)),
            prompt: None,
            skip_power_for: None,
            skip_restart_prompt: false,
            adjusting_from: None,
            pending_mv: None,
            last_adjust: None,
            diagnostics: false,
            folder: None,
            status: "等待连接".into(),
            error: false,
            advanced: false,
            guide: false,
            updates: updates::Updates::default(),
            preview: preview.is_some(),
            shot: preview,
            task: None,
            capture: None,
            waiting: false,
            started: Instant::now(),
            tick: Instant::now(),
            counts: (0, 0, 0),
            shots: 0,
            record_error: false,
            frames: 0,
            opening,
            export_mode: 0,
        };
        // Enumerate only. The user must click Connect before any serial I/O.
        if !cfg!(test) {
            app.refresh_devices();
        }
        app
    }
    fn idle(&self) -> bool {
        self.task.is_none()
            && self.capture.is_none()
            && self.connecting.is_none()
            && self.power_job.is_none()
    }
    fn say(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.error = false;
    }
    fn fail(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.error = true;
    }
    fn set_trace(&mut self, t: Trace, dirty: bool) {
        if t.len() > 0
            && t.levels.is_empty()
            && let Some(v) = t.volts
        {
            self.cfg.volts = v;
        }
        self.chart.reset(t.len());
        self.trace = Arc::new(t);
        self.dirty = dirty;
        self.export_mode = 0;
    }
    fn load(&mut self, path: PathBuf) {
        if !self.idle() || self.prompt.is_some() {
            return;
        }
        let fw = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("blufw"));
        if !fw && self.dirty {
            self.prompt = Some(Prompt::Discard(Intent::Open(path)));
            return;
        }
        self.read_file(path, fw);
    }
    fn read_file(&mut self, path: PathBuf, fw: bool) {
        let fallback = self.cfg.hz;
        self.say("正在读取文件…");
        self.task = Some(thread::spawn(move || {
            if fw {
                Ok(Output::Info(crate::firmware::inspect(&path)?))
            } else {
                Ok(Output::Loaded(files::open(&path, fallback)?))
            }
        }));
    }
    fn open_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("打开记录或检查固件包")
            .add_filter("功耗记录", &["blu2", "csv", "raw"])
            .add_filter("BLU2 会话", &["blu2"])
            .add_filter("CSV 电流表", &["csv"])
            .add_filter("原始会话", &["raw"])
            .add_filter("固件包（仅校验）", &["blufw"])
            .pick_file()
        {
            self.load(path);
        }
    }
    fn export(&mut self, csv: bool) {
        if !self.idle() || self.prompt.is_some() || self.trace.len() == 0 {
            return;
        }
        let r = if !csv {
            self.trace.full()
        } else {
            match self.export_mode {
                0 => self
                    .chart
                    .selection
                    .clone()
                    .unwrap_or_else(|| self.trace.full()),
                1 => self.chart.view.clone(),
                _ => self.trace.full(),
            }
        };
        let ext = if csv { "csv" } else { "blu2" };
        let base = if self.trace.legacy_example {
            "BLU-demo"
        } else {
            "BLU"
        };
        let Some(mut path) = rfd::FileDialog::new()
            .set_file_name(format!(
                "{base}-{}.{ext}",
                chrono::Local::now().format("%Y%m%d-%H%M%S")
            ))
            .add_filter(ext, &[ext])
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension(ext);
        }
        if path
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case(ext))
        {
            self.fail(format!("请使用 .{ext} 扩展名"));
            return;
        }
        if self.trace.recording.as_ref() == Some(&path) {
            self.fail("请选择其他文件，保留原始记录");
            return;
        }
        let t = self.trace.clone();
        let volts = self.cfg.volts;
        self.say(format!("正在写入 {} 个采样点…", r.len()));
        self.task = Some(thread::spawn(move || {
            files::save(&t, &path, r, volts, csv)?;
            Ok(Output::Saved(format!("已保存  {}", path.display()), !csv))
        }));
    }
    fn start(&mut self) {
        self.start_recording(self.skip_restart_prompt);
    }
    fn start_recording(&mut self, discard: bool) {
        if self.preview || self.prompt.is_some() || !self.idle() {
            return;
        }
        if self.device.as_ref().is_some_and(Device::uncertain) || self.link_errors != 0 {
            self.fail("请先检查串口连接并关闭输出");
            return;
        }
        if self.device.is_none()
            || self.port.as_deref() != self.device.as_ref().map(|d| d.port.as_str())
        {
            self.fail("请先连接所选 BLU 设备");
            return;
        }
        if self.dirty && !discard {
            self.prompt = Some(Prompt::Discard(Intent::Start {
                skip_for_session: false,
            }));
            return;
        }
        self.cfg.validate();
        if !self.cfg.scope
            && let Some(d) = &self.folder
            && let Err(e) = crate::space::reserve(d, 0, self.cfg.reserve_mib)
        {
            self.fail(e.to_string());
            return;
        }
        let Some(device) = self.device.take() else {
            return;
        };
        self.say("正在启动采集…");
        self.capture = Some(Capture::start(device, self.cfg.clone()));
        self.counts = (0, 0, 0);
        self.shots = 0;
        self.waiting = self.cfg.scope;
        self.record_error = false;
        self.started = Instant::now();
        self.tick = Instant::now();
    }
    fn on_data(&mut self, e: Event) -> Result<()> {
        if self.record_error {
            return Ok(());
        }
        match e {
            Event::Ready { start, note, volts } => {
                let mut t = Trace::new(
                    self.port.clone().context("缺少采集端口")?,
                    self.cfg.sample_rate(),
                    start as f64,
                );
                t.volts = Some(volts);
                t.note = note.clone();
                if !self.cfg.scope
                    && let Some(dir) = &self.folder
                {
                    t.record_to(dir)?;
                }
                self.set_trace(t, false);
                self.chart.follow = true;
                self.started = Instant::now();
                self.say(note);
            }
            Event::OutputEnabled(mv) => {
                self.say(format!("已请求输出 {:.3} V", f64::from(mv) / 1000.));
            }
            Event::VoltageFailed(message) => {
                self.fail(format!("{message} · 采集继续，请检查设备输出"));
            }
            Event::VoltageChanged(mv) => {
                self.say(format!("已请求调至 {:.3} V", f64::from(mv) / 1000.));
            }
            Event::OutputDisabled => {
                self.say("已请求关闭输出");
            }
            Event::Data(batch) => {
                let t = Arc::get_mut(&mut self.trace).context("记录正在导出")?;
                let n = t.len();
                if self.tick.elapsed() > Duration::from_secs(2) {
                    let path = if let Some(f) = &t.recording {
                        f.parent().unwrap().to_path_buf()
                    } else {
                        std::env::temp_dir()
                    };
                    if t.recording.is_some() || t.len() > 3_500_000 {
                        crate::space::reserve(&path, 0, self.cfg.reserve_mib)?;
                    }
                    self.tick = Instant::now();
                }
                t.append_samples(batch)?;
                self.dirty = true;
                if self.chart.follow {
                    let initial = (t.hz as usize).max(120);
                    let span = if self.chart.view.start == 0 && n < initial {
                        initial
                    } else {
                        self.chart.view.len().max(1)
                    };
                    self.chart.view = t.len().saturating_sub(span)..t.len();
                } else if self.chart.view.is_empty() {
                    self.chart.view = t.full();
                }
            }
            Event::Trigger { start, samples } => {
                let label = self.port.as_deref().context("缺少采集端口")?;
                let mut t = Trace::new(
                    format!("{label} · 触发 {}", self.shots + 1),
                    100_000,
                    start as f64,
                );
                t.trigger = Some(self.cfg.pre_samples());
                t.note = self.trace.note.clone();
                t.append_samples(samples)?;
                self.shots += 1;
                self.set_trace(t, true);
                self.waiting = false;
                self.say(format!("第 {} 次触发 · 保留最新片段", self.shots));
            }
            Event::Progress {
                input,
                missing,
                repeated,
            } => self.counts = (input, missing, repeated),
        }
        Ok(())
    }
    fn poll(&mut self, ctx: &egui::Context) {
        self.poll_connection(ctx);
        if let Some(path) = self.opening.take() {
            self.load(path);
        }
        if self.task.as_ref().is_some_and(|t| t.is_finished()) {
            let result = self
                .task
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("后台任务异常退出")));
            match result {
                Ok(Output::Loaded(t)) => {
                    let msg = if t.note.is_empty() {
                        format!("已载入 {} 个样本", t.len())
                    } else {
                        t.note.clone()
                    };
                    self.set_trace(t, false);
                    self.counts = (0, 0, 0);
                    self.say(msg);
                }
                Ok(Output::Info(note)) => {
                    self.say("固件包校验通过");
                    self.prompt = Some(Prompt::Firmware(note));
                }
                Ok(Output::Saved(s, session)) => {
                    self.say(s);
                    if session {
                        self.dirty = false;
                    }
                }
                Err(e) => self.fail(format!("{e:#}")),
            }
        }
        if let Some(mut job) = self.capture.take() {
            let done = job.finished();
            for e in job.rx.try_iter() {
                match &e {
                    Event::OutputEnabled(mv) => {
                        job.enabling = false;
                        job.output_mv = Some(*mv);
                    }
                    Event::OutputDisabled | Event::VoltageFailed(_) => {
                        job.enabling = false;
                        job.output_mv = None;
                        self.pending_mv = None;
                    }
                    Event::VoltageChanged(mv) => job.output_mv = Some(*mv),
                    _ => {}
                }
                if let Err(err) = self.on_data(e) {
                    self.fail(format!("{err:#}"));
                    self.record_error = true;
                    job.request_stop();
                }
            }
            if done {
                self.dismiss_power();
                self.waiting = false;
                let end = job.join().and_then(|device| {
                    self.device = Some(device);
                    self.trace.sync()
                });
                if let Err(e) = end {
                    let check = if job.output_mv.is_some() {
                        " · 请核实设备供电状态"
                    } else {
                        ""
                    };
                    self.fail(format!("{e:#}{check}"))
                } else if !self.record_error {
                    let mut s = if self.cfg.scope && self.shots == 0 {
                        "已停止，未捕获触发".to_owned()
                    } else {
                        format!("采集完成 · {} 点", self.trace.len())
                    };
                    if self.counts.1 > 0 || self.counts.2 > 0 {
                        s.push_str(&format!(
                            " · 缺口 {} · 重复 {}",
                            self.counts.1, self.counts.2
                        ));
                    }
                    if self.output_mv().is_some() {
                        s.push_str(" · 输出仍开启")
                    } else if job.disabling() {
                        s.push_str(" · 已发送关闭输出指令")
                    }
                    if let Some(f) = &self.trace.recording {
                        s.push_str(&format!(" · {}", f.display()))
                    }
                    self.say(s);
                }
                self.chart.follow = false;
            } else {
                self.capture = Some(job);
            }
        }
        if !self.idle() {
            ctx.request_repaint_after(Duration::from_millis(32));
        }
    }

    fn toggle_theme(&mut self, ctx: &egui::Context) {
        let next = Theme::from_dark_mode(ctx.theme() == Theme::Light);
        apply_theme(ctx, next);
        if let Some(path) = &self.theme_path
            && let Err(err) = save_theme(path, next)
        {
            self.fail(format!("主题已切换，无法保存偏好 · {err}"));
        }
    }

    fn header(&mut self, ctx: &egui::Context) -> bool {
        let colors = palette(ctx);
        let mut toggle = false;
        TopBottomPanel::top("head")
            .exact_height(66.)
            .frame(
                Frame::none()
                    .fill(colors.panel)
                    .inner_margin(Margin::symmetric(21., 0.)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(34., 34.), Sense::hover());
                    mark(ui.painter(), rect);
                    ui.label(
                        RichText::new("BLU Scope")
                            .font(bold(22.))
                            .color(colors.text),
                    );
                    let version = ui.painter().layout_no_wrap(
                        crate::VERSION_LABEL.to_owned(),
                        bold(12.5),
                        colors.accent,
                    );
                    let (badge, response) =
                        ui.allocate_exact_size(version.size() + vec2(16., 7.), Sense::click());
                    response.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), "检查更新")
                    });
                    let highlight = response.hovered() || response.has_focus();
                    if response
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("检查更新")
                        .clicked()
                        && self.prompt.is_none()
                    {
                        self.updates.check(ctx);
                    }
                    ui.painter().rect(
                        badge,
                        6.,
                        colors.tint,
                        if highlight {
                            Stroke::new(1_f32, colors.accent)
                        } else {
                            Stroke::NONE
                        },
                    );
                    ui.painter().galley(
                        badge.center() - version.size() * 0.5,
                        version,
                        colors.accent,
                    );
                    ui.add_space(16.);
                    ui.add_enabled_ui(self.idle(), |ui| {
                        for (name, flag) in [("数据记录", false), ("触发示波", true)] {
                            let (r, res) = ui.allocate_exact_size(vec2(94., 60.), Sense::click());
                            let yes = self.cfg.scope == flag;
                            text(
                                ui.painter(),
                                r.center(),
                                Align2::CENTER_CENTER,
                                name,
                                bold(15.),
                                if yes || res.hovered() {
                                    colors.accent
                                } else {
                                    colors.muted
                                },
                            );
                            if yes {
                                ui.painter().rect_filled(
                                    Rect::from_center_size(
                                        pos2(r.center().x, r.bottom() + 1.5),
                                        vec2(64., 3.),
                                    ),
                                    2.,
                                    colors.accent,
                                );
                            }
                            if res.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                self.cfg.scope = flag;
                            }
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        toggle = theme_button(ui).clicked() && self.prompt.is_none();
                        if action(ui, "帮助", false).clicked() {
                            self.guide = true;
                        }
                        if ui
                            .add_enabled(
                                self.idle(),
                                Button::new("截图")
                                    .min_size(vec2(0., 33.))
                                    .fill(colors.panel)
                                    .stroke(Stroke::new(1f32, colors.line)),
                            )
                            .clicked()
                        {
                            self.shot = rfd::FileDialog::new()
                                .add_filter("PNG", &["png"])
                                .set_file_name("BLU-scope.png")
                                .save_file();
                            if self.shot.is_some() {
                                ctx.send_viewport_cmd(ViewportCommand::Screenshot);
                            }
                        }
                        ui.add_enabled_ui(self.idle() && self.trace.len() > 0, |ui| {
                            if action(ui, "导出 CSV", true)
                                .on_hover_text("按左侧导出范围保存")
                                .clicked()
                            {
                                self.export(true);
                            }
                            if action(ui, "保存会话", false)
                                .on_hover_text("保存所有样本至 BLU2")
                                .clicked()
                            {
                                self.export(false);
                            }
                        });
                        ui.add_enabled_ui(self.idle(), |ui| {
                            if action(ui, "打开文件", false)
                                .on_hover_text("BLU2 / CSV / RAW / BLUFW")
                                .clicked()
                            {
                                self.open_dialog();
                            }
                        });
                    });
                });
            });
        toggle
    }
    fn sidebar(&mut self, ctx: &egui::Context) {
        let colors = palette(ctx);
        let compact = ctx.screen_rect().height() < 765.;
        SidePanel::left("settings")
            .exact_width(265.)
            .resizable(false)
            .frame(
                Frame::none()
                    .fill(colors.panel)
                    .inner_margin(Margin::symmetric(19., if compact { 8. } else { 16. })),
            )
            .show(ctx, |ui| {
                ui.set_max_width(225.);
                ui.spacing_mut().item_spacing.y = if compact { 3. } else { 6. };
                if compact {
                    ui.spacing_mut().interact_size.y = 24.;
                    ui.spacing_mut().button_padding.y = 3.;
                }
                self.source_controls(ui);
                let idle = self.idle();
                ui.add_space(5.);
                ui.separator();
                ui.add_space(2.);
                self.power_controls(ui);
                ui.add_space(3.);
                ui.separator();
                ui.add_space(2.);
                ui.add_enabled_ui(idle, |ui| {
                    if !self.cfg.scope {
                        heading(ui, "记录设置");
                        ui.add_space(2.);
                        row(ui, "保存速率", |ui| {
                            ComboBox::from_id_salt("rates")
                                .width(118.)
                                .selected_text(format_hz(self.cfg.hz))
                                .show_ui(ui, |ui| {
                                    for n in RATES.into_iter().rev() {
                                        ui.selectable_value(&mut self.cfg.hz, n, format_hz(n));
                                    }
                                });
                        });
                    } else {
                        ui.horizontal(|ui| {
                            heading(ui, "触发设置");
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                small(ui, "100 kSa/s");
                            });
                        });
                        ui.horizontal(|ui| {
                            if chip(ui, "上升沿", !self.cfg.falling).clicked() {
                                self.cfg.falling = false;
                            }
                            if chip(ui, "下降沿", self.cfg.falling).clicked() {
                                self.cfg.falling = true;
                            }
                            ui.checkbox(&mut self.cfg.repeat, "连续");
                        });
                        row(ui, "阈值", |ui| {
                            ui.add(
                                DragValue::new(&mut self.cfg.level_ua)
                                    .speed(5.)
                                    .range(-1e9..=1e9)
                                    .suffix(" µA"),
                            );
                        });
                        row(ui, "波形长度", |ui| {
                            ui.add(
                                DragValue::new(&mut self.cfg.length_ms)
                                    .range(1..=10_000)
                                    .suffix(" ms"),
                            );
                        });
                        row(ui, "触发前占比", |ui| {
                            ui.add(
                                DragValue::new(&mut self.cfg.pre_percent)
                                    .range(0..=95)
                                    .suffix(" %"),
                            );
                        });
                    }
                    row(
                        ui,
                        if self.cfg.scope {
                            "采集超时"
                        } else {
                            "记录时长"
                        },
                        |ui| {
                            ui.add(
                                DragValue::new(&mut self.cfg.limit_s)
                                    .speed(1.)
                                    .range(0..=604800)
                                    .custom_formatter(|n, _| {
                                        if n == 0. {
                                            "不限时".into()
                                        } else {
                                            format!("{} 秒", n as u32)
                                        }
                                    }),
                            )
                            .on_hover_text("双击输入秒数，0 表示不限时");
                        },
                    );
                    if !self.cfg.scope {
                        let mb = self.cfg.hz as f64 * 0.0216;
                        small(
                            ui,
                            if mb >= 1000. {
                                format!("预计 {:.2} GB / 小时", mb / 1000.)
                            } else {
                                format!("预计 {mb:.2} MB / 小时")
                            },
                        );
                        if ui
                            .add(
                                Button::new(if self.folder.is_some() {
                                    "清除记录目录"
                                } else {
                                    "选择自动记录目录…"
                                })
                                .min_size(vec2(224., 29.)),
                            )
                            .clicked()
                        {
                            if self.folder.is_some() {
                                self.folder = None
                            } else {
                                self.folder = rfd::FileDialog::new()
                                    .set_title("自动保存可恢复的 RAW 记录")
                                    .pick_folder();
                            }
                        }
                        if let Some(d) = &self.folder {
                            small(ui, abbrev(&d.display().to_string(), 15))
                                .on_hover_text(d.display().to_string());
                        }
                    }
                });
                self.capture_button(ui);
                ui.add_space(3.);
                ui.separator();
                ui.add_space(2.);
                // On short windows keep the sampling and power controls fixed.
                // The view options stay accessible from a single popup.
                if ui.available_height() < 160. {
                    ui.horizontal(|ui| {
                        ui.menu_button("视图与导出", |ui| {
                            ui.set_min_width(220.);
                            self.view_options(ui);
                        });
                        if ui
                            .add_enabled(
                                idle,
                                Button::new("高级设置与校准").min_size(vec2(111., 28.)),
                            )
                            .clicked()
                        {
                            self.advanced = true;
                        }
                    });
                } else {
                    heading(ui, "视图与导出");
                    self.view_options(ui);
                    if ui
                        .add_enabled(
                            idle,
                            Button::new("高级设置与校准").min_size(vec2(224., 31.)),
                        )
                        .clicked()
                    {
                        self.advanced = true;
                    }
                }
            });
    }

    fn capture_button(&mut self, ui: &mut Ui) {
        let colors = palette(ui.ctx());
        let running = self.capture.is_some();
        let (rec_label, bg) = if let Some(c) = &self.capture {
            (
                if c.stopping() {
                    "正在停止…"
                } else {
                    "停止采集"
                },
                colors.danger,
            )
        } else {
            ("开始采集", colors.accent)
        };
        ui.add_space(2.);
        let can_start = self.idle()
            && self.link_errors == 0
            && self
                .device
                .as_ref()
                .is_some_and(|d| !d.uncertain() && Some(&d.port) == self.port.as_ref());
        let (r, res) = ui.allocate_exact_size(
            vec2(224., 42.),
            if can_start || running {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let res = if running || can_start {
            res.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            res.on_hover_text("请先连接设备")
        };
        let disabled = !running && !can_start;
        let fg = if disabled {
            colors.disabled_text
        } else {
            colors.on_solid
        };
        let bg = if disabled {
            colors.disabled
        } else if res.hovered() {
            bg.gamma_multiply(0.88)
        } else {
            bg
        };
        ui.painter().rect_filled(r, 7., bg);
        let at = pos2(r.center().x - 39., r.center().y);
        if running {
            ui.painter()
                .rect_filled(Rect::from_center_size(at, vec2(9., 9.)), 1.5, fg);
        } else {
            ui.painter().add(Shape::convex_polygon(
                vec![at + vec2(-4., -6.), at + vec2(6., 0.), at + vec2(-4., 6.)],
                fg,
                Stroke::NONE,
            ));
        }
        text(
            ui.painter(),
            r.center() + vec2(8., 0.),
            Align2::CENTER_CENTER,
            rec_label,
            bold(15.),
            fg,
        );
        if (running || can_start) && res.clicked() {
            if let Some(c) = &self.capture {
                c.request_stop();
            } else {
                self.start();
            }
        }
    }

    fn view_options(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.cfg.log_axis, "对数 Y 轴");
            ui.checkbox(&mut self.cfg.show_mini, "显示总览");
        });
        ui.checkbox(&mut self.chart.absolute, "显示绝对时间")
            .on_hover_text("仅在会话具有起始时间时可用");
        row(ui, "CSV 范围", |ui| {
            let opts = ["选区或全部", "当前窗口", "全部样本"];
            ComboBox::from_id_salt("exp")
                .width(116.)
                .selected_text(opts[self.export_mode as usize])
                .show_ui(ui, |ui| {
                    for (i, s) in opts.iter().enumerate() {
                        ui.selectable_value(&mut self.export_mode, i as u8, *s);
                    }
                });
        });
    }

    fn body(&mut self, ctx: &egui::Context) {
        let colors = palette(ctx);
        CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(colors.canvas)
                    .inner_margin(Margin::symmetric(22., 16.)),
            )
            .show(ctx, |ui| {
                let n = self.trace.len();
                let t = &self.trace;
                let r = self.chart.measured();
                let s = t
                    .measurements(r.clone(), self.cfg.volts)
                    .unwrap_or_default();
                let seconds = r.len() as f64 / t.hz as f64;
                ui.horizontal(|ui| {
                    self.trace_title(ui);
                });
                ui.add_space(3.);
                self.measurements(ui, s);
                if n == 0 {
                    ui.add_space(8.);
                    self.standby(ui);
                    return;
                }
                ui.add_space(4.);
                ui.horizontal(|ui| {
                    if chip(ui, "平移", !self.chart.selecting).clicked() {
                        self.chart.selecting = false;
                    }
                    if chip(ui, "选区", self.chart.selecting).clicked() {
                        self.chart.selecting = true;
                    }
                    if let Some(sel) = &self.chart.selection {
                        if action(ui, "放大选区", true).clicked() {
                            self.chart.view = sel.clone();
                            self.chart.follow = false;
                        }
                        if action(ui, "清除", false).clicked() {
                            self.chart.selection = None;
                        }
                    } else {
                        ui.checkbox(&mut self.chart.lock_y, "锁定 Y 轴");
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.capture.is_some()
                            && !self.cfg.scope
                            && chip(ui, "跟随", self.chart.follow).clicked()
                        {
                            if self.chart.follow {
                                self.chart.follow = false
                            } else {
                                self.chart.tail(t)
                            }
                        }
                        if action(ui, "全览", false).clicked() {
                            self.chart.fit(n);
                        }
                        if action(ui, "＋", false).on_hover_text("放大").clicked() {
                            self.chart.zoom(n, 0.5, 0.5)
                        }
                        if action(ui, "－", false).on_hover_text("缩小").clicked() {
                            self.chart.zoom(n, 2., 0.5)
                        }
                        if ui.available_width() > 164. {
                            small(
                                ui,
                                if self.chart.selection.is_some() {
                                    "选区统计"
                                } else {
                                    "窗口统计"
                                },
                            );
                        }
                    });
                });
                let mut plot = ui.available_rect_before_wrap();
                plot.max.y -= 35.;
                let mut chart_ui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(plot)
                        .layout(Layout::top_down(Align::Min)),
                );
                let level = self.cfg.scope.then_some(self.cfg.level_ua);
                if let Err(e) = self.chart.draw(
                    &mut chart_ui,
                    t,
                    self.cfg.log_axis,
                    self.cfg.show_mini,
                    level,
                    self.waiting,
                ) {
                    self.status = format!("波形读取失败：{e:#}");
                    self.error = true;
                }
                let p = ui.painter();
                let info = if s.valid == 0 {
                    "无有效样本".into()
                } else {
                    format!(
                        "{}   ·   {}   ·   缺失 {} 点",
                        if self.chart.selection.is_none() {
                            "窗口"
                        } else {
                            "选区"
                        },
                        duration(seconds),
                        s.count - s.valid
                    )
                };
                text(
                    p,
                    plot.left_bottom() + vec2(1., 21.),
                    Align2::LEFT_CENTER,
                    info,
                    FontId::proportional(12.5),
                    if s.count != s.valid {
                        colors.danger
                    } else {
                        colors.muted
                    },
                );
                let tip = if self.chart.selection.is_some() {
                    if s.valid > 0 {
                        format!("有效能量  {:.5} mWh", s.mwh(t.hz))
                    } else {
                        "有效能量  —".into()
                    }
                } else {
                    "滚轮缩放    /    Shift + 拖动选区    /    双击复位".into()
                };
                text(
                    p,
                    plot.right_bottom() + vec2(0., 21.),
                    Align2::RIGHT_CENTER,
                    tip,
                    FontId::proportional(12.5),
                    colors.muted,
                );
            });
    }
    fn dialogs(&mut self, ctx: &egui::Context) {
        let colors = palette(ctx);
        if self.prompt.is_none() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.diagnostics = false;
            self.guide = false;
            self.advanced = false;
            self.updates.open = false;
        }
        if self.prompt.is_none() {
            self.updates.show(ctx);
        }
        if self.diagnostics {
            Window::new("串口诊断")
                .open(&mut self.diagnostics)
                .default_width(610.)
                .resizable(true)
                .collapsible(false)
                .show(ctx, |ui| {
                    let lines = device::journal::text();
                    ui.horizontal(|ui| {
                        small(ui, "最近 120 条操作记录");
                        if action(ui, "复制记录", true).clicked() {
                            ctx.copy_text(lines.clone());
                        }
                    });
                    ui.separator();
                    ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .max_height(340.)
                        .show(ui, |ui| {
                            ui.add(
                                Label::new(RichText::new(&lines).monospace().size(13.))
                                    .selectable(true)
                                    .wrap(),
                            );
                        });
                    ui.separator();
                    small(ui, "指令写入成功不代表实际电压，端子电压需实测。");
                });
        }
        if self.advanced {
            let mut open = true;
            Window::new("高级设置与校准")
                .open(&mut open)
                .anchor(Align2::CENTER_CENTER, [0., 0.])
                .default_width(455.)
                .resizable(false)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.add_enabled_ui(self.idle(), |ui| {
                        ui.set_min_width(406.);
                        heading(ui, "硬件采样");
                        ui.checkbox(&mut self.cfg.clip_negative, "负电流归零");
                        ui.checkbox(&mut self.cfg.filter, "平滑量程切换后的前 3 个样本");
                        small(ui, "平滑处理可能降低短时峰值。");
                        ui.separator();
                        heading(ui, "各量程的软件增益");
                        Grid::new("gains")
                            .num_columns(3)
                            .spacing(vec2(16., 8.))
                            .show(ui, |ui| {
                                for (i, g) in self.cfg.gains.iter_mut().enumerate() {
                                    ui.horizontal(|ui| {
                                        ui.label(format!("R{i}"));
                                        ui.add(
                                            DragValue::new(g)
                                                .range(0.01..=100.)
                                                .speed(0.001)
                                                .fixed_decimals(4),
                                        );
                                    });
                                    if i == 2 || i == 5 {
                                        ui.end_row();
                                    }
                                }
                            });
                        small(ui, "增益仅在本机生效。");
                        row(ui, "记录时最低预留空间", |ui| {
                            ui.add(
                                DragValue::new(&mut self.cfg.reserve_mib)
                                    .range(64..=65536)
                                    .suffix(" MiB"),
                            );
                        });
                        ui.separator();
                        ui.horizontal(|ui| {
                            if action(ui, "保存为启动设置", true).clicked() {
                                let result: Result<()> = (|| {
                                    let path = prefs().context("无法确定配置目录")?;
                                    std::fs::create_dir_all(path.parent().unwrap())?;
                                    files::atomic(&path, |f| {
                                        serde_json::to_writer_pretty(f, &self.cfg)?;
                                        Ok(())
                                    })
                                })();
                                match result {
                                    Ok(()) => self.say("设置已保存，端口与供电开关不持久化"),
                                    Err(e) => self.fail(e.to_string()),
                                }
                            }
                            if ui
                                .add_enabled(
                                    self.output_mv().is_none()
                                        && !self.device.as_ref().is_some_and(Device::uncertain),
                                    Button::new("恢复默认"),
                                )
                                .on_disabled_hover_text("请先关闭输出")
                                .clicked()
                            {
                                self.cfg = Settings::default();
                            }
                            if action(ui, "校验固件包", false).clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .add_filter("BLU 固件", &["blufw"])
                                    .pick_file()
                                {
                                    self.load(p);
                                }
                            }
                        });
                    });
                });
            self.advanced = open;
        }
        if self.guide {
            Window::new("使用帮助")
                .open(&mut self.guide)
                .anchor(Align2::CENTER_CENTER, [0., 0.])
                .default_width(383.)
                .resizable(false)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.set_width(383.);
                    ui.add_space(5.);
                    for (i, (title, body)) in [
                        ("更新", "点击标题旁的版本号，检查 GitHub 新版本。"),
                        ("外观", "点击右上角「深色」或「浅色」，自动记住选择。"),
                        ("连接", "选择端口后点击「连接设备」，输出默认关闭。"),
                        ("供电", "开启后可实时调压，计算电压自动跟随。"),
                        ("采集", "采集时可以开关输出，停止采集会保留供电。"),
                        ("波形", "滚轮缩放，Shift 拖动选区，双击复位。"),
                        (
                            "文件",
                            if cfg!(target_os = "macos") {
                                "Command + O 打开，Command + S 保存。"
                            } else {
                                "Ctrl + O 打开记录，Ctrl + S 保存会话。"
                            },
                        ),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        if i > 0 {
                            ui.separator();
                        }
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(title).color(colors.accent).font(bold(14.)));
                            ui.add_space(6.);
                            ui.label(body);
                        });
                    }
                    ui.add_space(5.);
                });
        }
    }
}
fn voltage_field(ui: &mut Ui, mv: &mut u32) {
    let mut volts = f64::from(*mv) / 1000.;
    let min = f64::from(signal::MIN_OUTPUT_MV) / 1000.;
    let max = f64::from(signal::MAX_OUTPUT_MV) / 1000.;
    let edit = ui
        .add(
            DragValue::new(&mut volts)
                .range(min..=max)
                // Don't lower the output on partial edits, e.g. the "3" in "3.5".
                .update_while_editing(false)
                .fixed_decimals(3)
                .speed(0.01)
                .suffix(" V"),
        )
        .on_hover_text("输出时拖动立即生效，输入后按 Enter。");
    if edit.changed() && volts.is_finite() {
        *mv = ((volts * 1000.).round() as u32).clamp(signal::MIN_OUTPUT_MV, signal::MAX_OUTPUT_MV);
    }
}

fn row(ui: &mut Ui, label: &str, right: impl FnOnce(&mut Ui)) {
    let colors = palette(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(13.5).color(colors.text));
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.show(ctx);
    }
}
impl App {
    fn show(&mut self, ctx: &egui::Context) {
        let colors = palette(ctx);
        self.frames += 1;
        self.poll(ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            self.dismiss_power();
            if self.power_job.is_some() {
                self.cancel_power.store(true, Ordering::Release);
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.say("正在关闭输出，请稍后退出");
            } else if let Some(c) = &self.capture {
                if c.output_mv.is_some() || c.enabling {
                    c.request_disable();
                }
                c.request_stop();
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.say("正在停止采集和输出，请稍后退出");
            } else if !self.idle() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            } else if self.dirty {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.prompt = Some(Prompt::Discard(Intent::Close));
            } else if !self.disconnect() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        }
        if self.idle() && !self.preview && self.prompt.is_none() {
            if let Some(p) = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()))
            {
                self.load(p)
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::O)) {
                self.open_dialog()
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
                self.export(false)
            }
        }
        if self.prompt.is_some() {
            // Only the foreground dialog may consume keyboard input.
            ctx.input_mut(|i| {
                i.events.retain(|e| {
                    !matches!(e,
                        egui::Event::Key {key, ..} if *key != Key::Escape
                    ) && !matches!(e, egui::Event::Text(_) | egui::Event::Paste(_))
                })
            });
        }
        let switch_theme = self.header(ctx);
        TopBottomPanel::bottom("status")
            .exact_height(34.)
            .frame(
                Frame::none()
                    .fill(colors.panel)
                    .inner_margin(Margin::symmetric(20., 0.)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let color = if self.error {
                        colors.danger
                    } else if self.capture.is_some() {
                        colors.success
                    } else {
                        colors.muted
                    };
                    let (r, _) = ui.allocate_exact_size(vec2(9., 9.), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.4, color);
                    let msg = abbrev(&self.status, ((ui.available_width() - 330.) / 13.) as usize);
                    ui.label(RichText::new(msg).size(12.5).color(color))
                        .on_hover_text(&self.status);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                Button::new(
                                    RichText::new("串口诊断").color(colors.accent).size(13.),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            self.diagnostics = true;
                        }
                        if self.capture.is_some() {
                            small(
                                ui,
                                format!(
                                    "{:.1} s   ·   缺口 {} 点",
                                    self.started.elapsed().as_secs_f64(),
                                    self.counts.1
                                ),
                            );
                        } else {
                            small(
                                ui,
                                if self.task.is_some() {
                                    "文件处理中…"
                                } else if self.dirty {
                                    "未保存会话"
                                } else {
                                    match std::env::consts::OS {
                                        "windows" => "Windows  ·  x64",
                                        "macos" if cfg!(target_arch = "aarch64") => {
                                            "macOS  ·  Apple Silicon"
                                        }
                                        "macos" => "macOS  ·  Intel",
                                        "linux" if cfg!(target_arch = "x86_64") => "Linux  ·  x64",
                                        _ => std::env::consts::OS,
                                    }
                                },
                            );
                        }
                    });
                });
            });
        self.sidebar(ctx);
        self.body(ctx);
        self.dialogs(ctx);
        self.prompt_ui(ctx);
        // Finish the current frame with one palette. Repaint with the new theme.
        if switch_theme {
            self.toggle_theme(ctx);
        }
        if self.preview {
            ctx.request_repaint();
            if self.frames >= 5 && self.task.is_none() && self.shot.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::Screenshot);
            }
            if self.frames > 3600 {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        if self.shot.is_some()
            && let Some(image) = ctx.input(|i| {
                i.events.iter().find_map(|e| {
                    if let egui::Event::Screenshot { image, .. } = e {
                        Some(image.clone())
                    } else {
                        None
                    }
                })
            })
        {
            let path = self.shot.take().unwrap();
            match snap(&path, &image) {
                Ok(()) => self.say(format!("已保存截图  {}", path.display())),
                Err(e) => self.fail(e.to_string()),
            }
            if self.preview {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }
}

#[cfg(test)]
mod tests;
