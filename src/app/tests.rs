use super::connection::CalculationVoltage;
use super::*;
use egui::{Event as E, MouseWheelUnit, PointerButton, RawInput};

struct FrameTest {
    ctx: egui::Context,
    app: App,
    time: f64,
    size: Vec2,
}
impl FrameTest {
    fn new() -> Self {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Some("unused.png".into()), None);
        app.preview = false;
        app.shot = None;
        let mut runner = Self {
            ctx,
            app,
            time: 0.,
            size: vec2(1280., 824.),
        };
        for _ in 0..3 {
            runner.frame(vec![]);
        }
        runner
    }
    fn frame(&mut self, events: Vec<E>) {
        let _ = self.paint(events);
    }
    fn find_label(&mut self, label: &str) -> Pos2 {
        fn find(shape: &Shape, label: &str) -> Option<Pos2> {
            match shape {
                Shape::Vec(children) => children.iter().find_map(|child| find(child, label)),
                Shape::Text(t) if t.galley.text().starts_with(label) => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            }
        }
        self.paint(vec![])
            .shapes
            .iter()
            .rev()
            .find_map(|s| find(&s.shape, label))
            .unwrap_or_else(|| panic!("missing label {label}"))
    }
    fn paint(&mut self, events: Vec<E>) -> egui::FullOutput {
        self.time += 1. / 60.;
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.ctx.run(raw, |ctx| self.app.show(ctx))
    }
    fn button(&mut self, p: Pos2, pressed: bool) {
        self.frame(vec![
            E::PointerMoved(p),
            E::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ])
    }
    fn click(&mut self, x: f32, y: f32) {
        let p = pos2(x, y);
        self.frame(vec![E::PointerMoved(p)]);
        self.button(p, true);
        self.button(p, false);
        self.frame(vec![]);
    }
}
#[test]
fn voltage_entry_has_fixed_boundaries_and_preserves_millivolt_precision() {
    let mut test = FrameTest::new();
    let enter = |test: &mut FrameTest, y: f32, value: &str| {
        test.click(211., y);
        for c in value.chars() {
            test.frame(vec![E::Text(c.to_string())]);
        }
        for pressed in [true, false] {
            test.frame(vec![E::Key {
                key: Key::Enter,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }
        test.frame(vec![]);
    };
    let output_y = test.find_label("设定输出电压").y;
    enter(&mut test, output_y, "5.501");
    assert_eq!(test.app.cfg.output_mv, 5100);
    enter(&mut test, output_y, "0.499");
    assert_eq!(test.app.cfg.output_mv, 500);
    enter(&mut test, output_y, "3.333");
    assert_eq!(test.app.cfg.output_mv, 3333);
    assert_eq!(test.app.cfg.volts, 3.3); // The separate legacy file reference is untouched.
    assert_eq!(
        test.app.calculation_voltage(),
        CalculationVoltage::Preset(3333)
    );
    test.find_label("3.333 V");
    assert!(
        test.app.output_mv().is_none() && test.app.port.is_none() && test.app.capture.is_none()
    );
}

#[test]
fn selection_does_not_connect_and_power_requires_confirmation() {
    let mut test = FrameTest::new();
    let app = &mut test.app;
    app.set_ports(vec!["FAKE".into()]);
    assert_eq!(app.port.as_deref(), Some("FAKE"));
    assert!(!app.connected());
    app.start();
    assert!(app.capture.is_none());
    app.switch_output();
    assert!(app.prompt.is_none());
    let (device, log) = device::tests::connected();
    app.device = Some(device);
    app.cfg.output_mv = 4200;
    app.switch_output();
    assert!(matches!(app.prompt, Some(Prompt::Power { mv: 4200, .. })));
    app.prompt = None;
    assert_eq!(*log.lock().unwrap(), [0x19, 0x0c, 0, 0x11, 2, 0x0c, 0]);
    app.switch_output();
    app.confirm_output();
    app.finish_power();
    assert_eq!(app.output_mv(), Some(4200));
    assert!(app.capture.is_none());
    assert_eq!(
        *log.lock().unwrap(),
        [0x19, 0x0c, 0, 0x11, 2, 0x0c, 0, 0x0d, 0x10, 0x68, 0x0c, 1]
    );
    assert!(app.disconnect());
    assert!(app.output_mv().is_none());
    assert!(log.lock().unwrap().ends_with(&[0x0c, 0]));
}

#[test]
fn hardware_buttons_use_the_same_connection_and_keep_power_after_stop() {
    let mut test = FrameTest::new();
    test.app.set_ports(vec!["FAKE".into()]);
    let p = test.find_label("开始采集");
    test.click(p.x, p.y);
    assert!(!test.app.connected() && test.app.capture.is_none());
    let (d, log) = device::tests::connected();
    test.app.connecting = Some(thread::spawn(move || Ok(d)));
    let deadline = Instant::now() + Duration::from_secs(2);
    while test.app.connecting.is_some() && Instant::now() < deadline {
        test.frame(vec![]);
    }
    assert!(test.app.connected());
    assert_eq!(test.app.output_mv(), None);
    test.app.switch_output();
    test.app.confirm_output();
    test.app.finish_power();
    assert!(test.app.capture.is_none());
    let p = test.find_label("开始采集");
    test.click(p.x, p.y);
    assert!(test.app.capture.is_some());
    let deadline = Instant::now() + Duration::from_secs(2);
    while test.app.trace.len() == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
        test.frame(vec![]);
    }
    assert!(test.app.trace.len() > 0 && test.app.trace.label == "FAKE");
    let p = test.find_label("停止采集");
    test.click(p.x, p.y);
    let deadline = Instant::now() + Duration::from_secs(2);
    while test.app.capture.is_some() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
        test.frame(vec![]);
    }
    assert!(test.app.device.is_some());
    assert_eq!(test.app.output_mv(), Some(3300));
    assert!(log.lock().unwrap().ends_with(&[0x0c, 1, 6, 7]));
    let p = test.find_label("关闭输出");
    test.click(p.x, p.y);
    test.app.finish_power();
    assert_eq!(test.app.output_mv(), None);
    assert!(test.app.connected());
    assert!(log.lock().unwrap().ends_with(&[7, 0x0c, 0]));
    let p = test.find_label("断开设备");
    test.click(p.x, p.y);
    assert!(!test.app.connected());
}

#[test]
fn controls_switch_mode_and_capture_a_trigger_from_the_port() {
    let mut test = FrameTest::new();
    test.click_label("触发示波");
    assert!(test.app.cfg.scope);
    test.app.set_ports(vec!["FAKE".into()]);
    test.app.device = Some(device::tests::edge_device());
    test.app.cfg.level_ua = 1.;
    test.app.cfg.limit_s = 1;
    let p = test.find_label("开始采集");
    test.click(p.x, p.y);
    assert!(test.app.capture.is_some());
    let deadline = Instant::now() + Duration::from_secs(3);
    while test.app.capture.is_some() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(12));
        test.frame(vec![]);
    }
    assert!(test.app.capture.is_none(), "{}", test.app.status);
    assert!(test.app.trace.label.starts_with("FAKE"));
    assert_eq!(test.app.trace.trigger, Some(5000));
    assert_eq!(test.app.trace.len(), 20000);
}
#[test]
fn pointer_zoom_select_and_clear() {
    let mut test = FrameTest::new();
    let mut trace = Trace::new("record", 100_000, 0.);
    trace.append(&vec![1.; 96000]).unwrap();
    test.app.set_trace(trace, false);
    test.frame(vec![]);
    let p = pos2(630., 460.);
    test.frame(vec![E::PointerMoved(p)]);
    test.frame(vec![E::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0., 130.),
        modifiers: Modifiers::NONE,
    }]);
    assert!(test.app.chart.view.len() < test.app.trace.len());
    test.click(366., 239.);
    assert!(test.app.chart.selecting);
    test.button(p, true);
    test.frame(vec![E::PointerMoved(pos2(800., 460.))]);
    test.button(pos2(845., 460.), false);
    assert!(
        test.app
            .chart
            .selection
            .as_ref()
            .is_some_and(|s| s.len() > 50)
    );
    test.click(1236., 238.);
    let n = test.app.trace.len();
    assert!(test.app.chart.selection.is_none());
    assert_eq!(test.app.chart.view, 0..n);
}
#[test]
fn recorded_averages_are_written_and_can_be_recovered() -> Result<()> {
    let mut test = FrameTest::new();
    let dir = tempfile::tempdir()?;
    test.app.cfg.hz = 1000;
    test.app.cfg.limit_s = 1;
    test.app.folder = Some(dir.path().into());
    test.app.set_ports(vec!["FAKE".into()]);
    test.app.device = Some(device::tests::connected().0);
    test.app.start();
    let deadline = Instant::now() + Duration::from_secs(4);
    while test.app.capture.is_some() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(30));
        test.frame(vec![]);
    }
    assert_eq!(test.app.trace.len(), 1000, "{}", test.app.status);
    let t = files::open(test.app.trace.recording.as_ref().unwrap(), 1)?;
    assert!(!t.legacy_example);
    assert_eq!(t.hz, 1000);
    assert_eq!(t.len(), 1000);
    assert_eq!(t.all.sum, test.app.trace.all.sum);
    let mean = 16. * 1.0986328125e-5 / 1031.64 * 1e6;
    assert!((t.all.mean() - mean).abs() < 0.01);
    Ok(())
}

#[test]
fn setpoint_failure_returns_the_same_connection_and_never_replays_on() {
    let mut frame = FrameTest::new();
    let app = &mut frame.app;
    app.set_ports(vec!["FAKE".into()]);
    let (d, log) = device::tests::fake(device::tests::BLU_REPLY, Some(0x0d));
    app.device = Some(d.unwrap());
    app.cfg.output_mv = 4610;
    app.switch_output();
    app.confirm_output();
    assert!(app.connected() && !app.idle());
    app.finish_power();
    assert!(app.connected() && app.error);
    assert!(app.status.contains("设定电压 4610 mV失败"));
    assert_eq!(app.output_mv(), None);
    assert_eq!(
        *log.lock().unwrap(),
        [0x19, 0x0c, 0, 0x11, 2, 0x0c, 0, 0x0c, 0]
    );
    // The next manual request reuses the port without connecting again.
    app.switch_output();
    app.confirm_output();
    app.finish_power();
    assert_eq!(app.output_mv(), Some(4610));
    assert!(log.lock().unwrap().ends_with(&[0x0d, 0x12, 0x02, 0x0c, 1]));
    assert!(device::journal::text().contains("设定电压 4610 mV"));
}

#[test]
fn uncertain_output_can_only_be_switched_off_until_recovered() {
    let mut frame = FrameTest::new();
    let app = &mut frame.app;
    app.set_ports(vec!["FAKE".into()]);
    let (d, log) = device::tests::fake(device::tests::BLU_REPLY, Some(0x0c));
    app.device = Some(d.unwrap());
    app.switch_output();
    app.confirm_output();
    app.finish_power();
    assert!(app.connected() && app.status.contains("输出状态未知"));
    assert!(app.device.as_ref().unwrap().uncertain());
    app.start();
    assert!(app.capture.is_none());
    app.switch_output();
    app.finish_power();
    assert!(!app.device.as_ref().unwrap().uncertain());
    assert!(log.lock().unwrap().ends_with(&[0x0c, 1, 0x0c, 0]));
    assert_eq!(
        log.lock()
            .unwrap()
            .windows(2)
            .filter(|w| w == &[0x0c, 1])
            .count(),
        1
    );
}

#[test]
fn one_failed_status_check_does_not_disconnect_or_resend_power() {
    let mut frame = FrameTest::new();
    let app = &mut frame.app;
    app.set_ports(vec!["FAKE".into()]);
    let (d, log) = device::tests::connected();
    app.device = Some(d);
    app.switch_output();
    app.confirm_output();
    app.finish_power();
    let n = log.lock().unwrap().len();
    app.handle_port_check(Err(anyhow::anyhow!("transient error")));
    assert!(app.connected());
    app.handle_port_check(Ok(0));
    assert_eq!(app.output_mv(), Some(3300));
    assert_eq!(log.lock().unwrap().len(), n);
    for _ in 0..3 {
        app.handle_port_check(Err(anyhow::anyhow!("removed")));
    }
    assert!(!app.connected() && app.error);
    assert!(log.lock().unwrap().ends_with(&[0x0c, 1, 0x0c, 0]));
}

#[test]
fn diagnostic_window_opens_without_device_access() {
    let mut frame = FrameTest::new();
    let p = frame.find_label("串口诊断");
    frame.click(p.x, p.y);
    assert!(frame.app.diagnostics);
    let _ = frame.find_label("复制记录");
    assert!(frame.app.device.is_none() && frame.app.connecting.is_none());
}

#[test]
fn non_scrolling_sidebar_fits_small_and_normal_windows_in_both_modes() {
    let mut test = FrameTest::new();
    for height in [650., 710., 764., 765., 790., 824., 920.] {
        test.size = vec2(1000., height);
        for scope in [false, true] {
            test.app.cfg.scope = scope;
            test.app.folder = Some("example/recordings/very-long-dir-name".into());
            test.frame(vec![]);
            test.frame(vec![]);
            let last = test.find_label("高级设置与校准");
            let setup = test.find_label(if scope {
                "采集超时"
            } else {
                "清除记录目录"
            });
            let capture = test.find_label("开始采集");
            let view = test.find_label("视图与导出");
            assert!(
                setup.y < capture.y && capture.y < view.y,
                "采集按钮应位于记录或触发设置后、视图选项前"
            );
            assert!(
                last.x < 264. && last.y < height - 46.,
                "height={height} scope={scope} position={last:?}"
            );
            let controls = test.find_label("设定输出电压");
            test.frame(vec![
                E::PointerMoved(pos2(105., 310.)),
                E::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0., -330.),
                    modifiers: Modifiers::NONE,
                },
            ]);
            assert_eq!(test.find_label("设定输出电压"), controls);
            if height == 650. && scope {
                let menu = test.find_label("视图与导出");
                test.click(menu.x, menu.y);
                let _ = test.find_label("CSV 范围");
                test.click(460., 300.);
            }
        }
    }
}

#[test]
fn live_drag_changes_only_voltage_before_release_then_sends_final_value() {
    let mut test = FrameTest::new();
    let (device, log) = device::tests::connected();
    test.app.set_ports(vec!["FAKE".into()]);
    test.app.device = Some(device);
    let y = test.find_label("0.5 V").y;
    let original = log.lock().unwrap().clone();
    test.click(57., y);
    assert_eq!(test.app.cfg.output_mv, 500);
    assert_eq!(*log.lock().unwrap(), original);
    test.app.switch_output();
    test.app.confirm_output();
    test.app.finish_power();
    assert_eq!(test.app.output_mv(), Some(500));
    assert_eq!(
        test.app.calculation_voltage(),
        CalculationVoltage::Output(500)
    );
    let start = log.lock().unwrap().len();
    test.button(pos2(65., y), true);
    test.frame(vec![E::PointerMoved(pos2(136., y))]);
    test.app.finish_power();
    let intermediate = test.app.output_mv().unwrap();
    assert!(intermediate > 500 && intermediate < 5100, "{intermediate}");
    test.frame(vec![E::PointerMoved(pos2(197., y))]);
    test.button(pos2(202., y), false);
    assert_eq!(test.app.cfg.output_mv, 5100);
    thread::sleep(Duration::from_millis(55));
    test.frame(vec![]);
    test.app.finish_power();
    assert_eq!(test.app.output_mv(), Some(5100));
    assert_eq!(
        test.app.calculation_voltage(),
        CalculationVoltage::Output(5100)
    );
    let bytes = log.lock().unwrap().clone();
    assert!(bytes[start..].chunks_exact(3).all(|w| w[0] == 0x0d));
    assert!(bytes.ends_with(&[0x0d, 0x13, 0xec]));
}

#[test]
fn pending_live_adjustment_is_discarded_when_output_is_stopped() {
    let mut test = FrameTest::new();
    let (device, log) = device::tests::connected();
    test.app.set_ports(vec!["FAKE".into()]);
    test.app.device = Some(device);
    test.app.switch_output();
    test.app.confirm_output();
    test.app.finish_power();
    let initial = log.lock().unwrap().len();
    test.app.pending_mv = Some(3600);
    test.app.pump_voltage(&test.ctx);
    test.app.pending_mv = Some(3900);
    test.app.switch_output();
    test.app.finish_power();
    test.app.pump_voltage(&test.ctx);
    assert!(test.app.pending_mv.is_none() && test.app.output_mv().is_none());
    assert_eq!(log.lock().unwrap()[initial..], [0x0d, 0x0e, 0x10, 0x0c, 0]);
}

#[test]
fn slider_updates_while_acquiring_without_stopping_the_stream() {
    let mut test = FrameTest::new();
    let (device, log) = device::tests::connected();
    test.app.set_ports(vec!["FAKE".into()]);
    test.app.device = Some(device);
    test.app.switch_output();
    test.app.confirm_output();
    test.app.finish_power();
    let start = log.lock().unwrap().len();
    test.app.start();
    test.frame(vec![]);
    let y = test.find_label("5.1 V").y;
    test.click(202., y);
    let until = Instant::now() + Duration::from_secs(2);
    while test.app.output_mv() != Some(5100) && Instant::now() < until {
        thread::sleep(Duration::from_millis(6));
        test.frame(vec![]);
    }
    assert_eq!(test.app.output_mv(), Some(5100));
    assert!(test.app.capture.is_some());
    assert_eq!(log.lock().unwrap()[start..], [6, 0x0d, 0x13, 0xec]);
    test.app.capture.as_ref().unwrap().request_stop();
    let until = Instant::now() + Duration::from_secs(2);
    while test.app.capture.is_some() && Instant::now() < until {
        thread::sleep(Duration::from_millis(5));
        test.frame(vec![]);
    }
    assert_eq!(test.app.device.as_ref().unwrap().output_mv(), Some(5100));
    assert_eq!(log.lock().unwrap()[start..], [6, 0x0d, 0x13, 0xec, 7]);
}

impl FrameTest {
    fn click_label(&mut self, label: &str) {
        let position = self.find_label(label);
        self.click(position.x, position.y);
    }

    fn wait_until(&mut self, condition: impl Fn(&App) -> bool) {
        let until = Instant::now() + Duration::from_secs(2);
        while !condition(&self.app) && Instant::now() < until {
            thread::sleep(Duration::from_millis(6));
            self.frame(vec![]);
        }
        assert!(condition(&self.app), "{}", self.app.status);
    }
}

#[test]
fn start_off_then_enable_adjust_disable_and_reenable_without_restarting_capture() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    let n = log.lock().unwrap().len();
    t.click_label("开始采集");
    t.wait_until(|a| a.trace.label == "FAKE" && a.trace.len() > 0);
    assert_eq!(t.app.calculation_voltage(), CalculationVoltage::Output(0));
    t.find_label("0.000 V");
    t.click_label("开启输出");
    assert!(matches!(
        t.app.prompt,
        Some(Prompt::Power {
            mv: 3300,
            sampling: true,
            ..
        })
    ));
    let before = t.app.trace.len();
    t.wait_until(|a| a.trace.len() > before + 512);
    assert_eq!(&log.lock().unwrap()[n..], &[6]); // unconfirmed, still collecting
    t.click_label("取消");
    assert!(t.app.prompt.is_none());
    assert_eq!(t.app.output_mv(), None);
    t.click_label("开启输出");
    t.click_label("确认开启");
    t.wait_until(|a| a.output_mv() == Some(3300));
    assert_eq!(
        t.app.calculation_voltage(),
        CalculationVoltage::Output(3300)
    );
    t.wait_until(|a| a.trace.levels.last().is_some_and(|s| s.mv == 3300));
    let y = t.find_label("5.1 V").y;
    t.click(202., y);
    t.wait_until(|a| a.output_mv() == Some(5100));
    assert_eq!(
        t.app.calculation_voltage(),
        CalculationVoltage::Output(5100)
    );
    t.wait_until(|a| a.trace.levels.last().is_some_and(|s| s.mv == 5100));
    t.click_label("关闭输出");
    t.wait_until(|a| a.output_mv().is_none());
    assert!(t.app.capture.is_some());
    assert_eq!(t.app.calculation_voltage(), CalculationVoltage::Output(0));
    t.wait_until(|a| a.trace.levels.last().is_some_and(|s| s.mv == 0));
    t.click(57., y);
    assert_eq!(t.app.cfg.output_mv, 500);
    assert_eq!(t.app.calculation_voltage(), CalculationVoltage::Output(0));
    t.click_label("开启输出");
    t.click_label("确认开启");
    t.wait_until(|a| a.output_mv() == Some(500));
    assert_eq!(t.app.calculation_voltage(), CalculationVoltage::Output(500));
    t.wait_until(|a| a.trace.levels.last().is_some_and(|s| s.mv == 500));
    assert_eq!(
        t.app.trace.levels.iter().map(|s| s.mv).collect::<Vec<_>>(),
        [0, 3300, 5100, 0, 500]
    );
    assert!(t.app.trace.len() > before + 512);
    t.click_label("停止采集");
    t.wait_until(|a| a.capture.is_none());
    assert_eq!(t.app.output_mv(), Some(500));
    assert_eq!(
        &log.lock().unwrap()[n..],
        &[
            6, 0x0d, 0x0c, 0xe4, 0x0c, 1, 0x0d, 0x13, 0xec, 0x0c, 0, 0x0d, 0x01, 0xf4, 0x0c, 1, 7
        ]
    );
}

#[test]
fn stopping_while_confirming_does_not_turn_on_after_recording() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    let n = log.lock().unwrap().len();
    t.click_label("开始采集");
    t.wait_until(|a| a.trace.label == "FAKE");
    t.click_label("开启输出");
    assert!(matches!(
        t.app.prompt,
        Some(Prompt::Power {
            mv: 3300,
            sampling: true,
            ..
        })
    ));
    // A timer or trigger can finish the recording while the prompt is open.
    t.app.capture.as_ref().unwrap().request_stop();
    t.wait_until(|a| a.capture.is_none());
    assert!(t.app.prompt.is_none() && t.app.output_mv().is_none());
    assert_eq!(&log.lock().unwrap()[n..], &[6, 7]);
}

#[test]
fn power_can_cycle_in_trigger_mode_while_waiting_for_the_trigger() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    t.app.cfg.scope = true;
    let n = log.lock().unwrap().len();
    t.click_label("开始采集");
    t.wait_until(|a| a.trace.label == "FAKE");
    t.click_label("开启输出");
    t.click_label("确认开启");
    t.wait_until(|a| a.output_mv() == Some(3300));
    t.click_label("关闭输出");
    t.wait_until(|a| a.output_mv().is_none());
    assert!(t.app.capture.is_some() && t.app.waiting);
    assert_eq!(
        &log.lock().unwrap()[n..],
        &[6, 0x0d, 0x0c, 0xe4, 0x0c, 1, 0x0c, 0]
    );
}

#[test]
fn empty_startup_and_no_recording_without_a_device() {
    let mut t = FrameTest::new();
    assert_eq!(t.app.trace.len(), 0);
    assert!(t.app.chart.view.is_empty() && t.app.trace.recording.is_none());
    t.find_label("未发现设备");
    for scope in [false, true] {
        t.app.cfg.scope = scope;
        t.click_label("开始采集");
        t.app.start();
        t.click_label("开启输出");
        assert!(t.app.idle() && !t.app.connected() && t.app.prompt.is_none());
        assert_eq!(t.app.trace.len(), 0);
    }
    t.app.set_ports(vec!["FAKE".into(), "SECOND".into()]);
    assert!(t.app.port.is_none());
    t.find_label("选择端口");
    t.app.set_ports(vec!["FAKE".into()]);
    t.find_label("等待连接");
    assert!(!t.app.connected());
}

#[test]
fn compact_power_prompt_cancel_escape_confirm_and_turn_off_when_idle() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    t.app.cfg.output_mv = 4200;
    let n = log.lock().unwrap().len();
    for size in [vec2(1000., 650.), vec2(1280., 824.)] {
        t.size = size;
        t.click_label("开启输出");
        t.find_label("开启电压输出");
        t.find_label("BLU  ·  FAKE");
        let v = t.find_label("4.200 V");
        let yes = t.find_label("确认开启");
        let no = t.find_label("取消");
        let check = t.find_label("本次不再提示");
        assert!(check.x < size.x / 2. && v.y < check.y && check.y + 18. < no.y);
        assert!(v.x > size.x / 2. && v.y < yes.y && no.x < yes.x && yes.y < size.y);
        t.click_label("取消");
        assert!(t.app.prompt.is_none());
    }
    t.app.cfg.output_mv = 5100;
    t.click_label("开启输出");
    t.find_label("超过 5.0 V");
    t.frame(vec![E::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert!(t.app.prompt.is_none());
    t.click_label("开启输出");
    t.click_label("开始采集");
    assert!(t.app.capture.is_none() && t.app.prompt.is_none());
    assert_eq!(log.lock().unwrap().len(), n);
    t.click_label("开启输出");
    t.click_label("确认开启");
    t.wait_until(|a| a.output_mv() == Some(5100));
    t.click_label("关闭输出");
    t.wait_until(|a| a.idle());
    assert!(t.app.prompt.is_none() && t.app.output_mv().is_none());
    assert_eq!(
        &log.lock().unwrap()[n..],
        &[0x0d, 0x13, 0xec, 0x0c, 1, 0x0c, 0]
    );
}

#[test]
fn a_stale_power_prompt_cannot_apply_to_another_port_or_voltage() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    let n = log.lock().unwrap().len();
    t.app.switch_output();
    t.app.cfg.output_mv = 4000;
    t.app.confirm_output();
    t.app.switch_output();
    t.app.port = Some("OTHER".into());
    t.app.confirm_output();
    assert!(t.app.prompt.is_none() && t.app.idle());
    t.app.port = Some("FAKE".into());
    t.app.switch_output();
    t.app
        .handle_port_check(Err(anyhow::anyhow!("link failure")));
    t.app.confirm_output();
    assert_eq!(log.lock().unwrap().len(), n);
    assert!(t.app.output_mv().is_none() && t.app.prompt.is_none());
}

#[test]
fn files_open_offline_and_cancel_preserves_unsaved_work() -> Result<()> {
    let mut t = FrameTest::new();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("log.csv");
    std::fs::write(&path, "Timestamp(ms),Current(uA)\n0,1\n1,2\n2,3")?;
    t.app.load(path.clone());
    t.wait_until(|a| a.idle());
    assert_eq!(t.app.trace.len(), 3);
    assert!(!t.app.connected());
    t.app.dirty = true;
    let original = t.app.trace.clone();
    t.app.load(path.clone());
    t.frame(vec![]);
    t.find_label("当前记录尚未保存");
    t.click_label("取消");
    assert!(t.app.dirty && Arc::ptr_eq(&original, &t.app.trace));
    t.app.load(dir.path().join("missing.csv"));
    t.frame(vec![]);
    t.click_label("继续打开");
    t.wait_until(|a| a.idle());
    assert!(t.app.error && t.app.dirty && Arc::ptr_eq(&original, &t.app.trace));
    t.app.load(path);
    t.frame(vec![]);
    t.click_label("继续打开");
    t.wait_until(|a| a.idle());
    assert!(!t.app.dirty && !t.app.error && !t.app.connected());
    assert!(!Arc::ptr_eq(&original, &t.app.trace));
    Ok(())
}

#[test]
fn unsaved_prompt_cannot_restart_capture_or_toggle_power_without_confirmation() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    let n = log.lock().unwrap().len();
    t.app.dirty = true;
    t.click_label("开始采集");
    t.click_label("取消");
    assert!(t.app.dirty && t.app.idle());
    assert_eq!(log.lock().unwrap().len(), n);
    t.click_label("开始采集");
    t.click_label("继续采集");
    t.wait_until(|a| a.trace.len() > 0);
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
    assert_eq!(&log.lock().unwrap()[n..], &[6, 7]);
}

#[test]
fn firmware_result_is_dismissed_without_touching_the_current_trace() {
    let mut t = FrameTest::new();
    t.app.prompt = Some(Prompt::Firmware("CRC32 通过".into()));
    t.frame(vec![]);
    t.click_label("知道了");
    assert!(t.app.prompt.is_none() && t.app.trace.len() == 0 && t.app.idle());
}

#[test]
fn session_checkbox_needs_explicit_acceptance_and_a_current_request() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    let n = log.lock().unwrap().len();
    for dismiss in 0..4 {
        t.click_label("开启输出");
        assert!(matches!(
            t.app.prompt,
            Some(Prompt::Power {
                skip_for_session: false,
                ..
            })
        ));
        t.click_label("本次不再提示");
        assert!(matches!(
            t.app.prompt,
            Some(Prompt::Power {
                skip_for_session: true,
                ..
            })
        ));
        assert!(t.app.skip_power_for.is_none());
        match dismiss {
            0 => t.click_label("取消"),
            1 => t.frame(vec![E::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]),
            2 => t.click(950., 220.),
            _ => {
                t.app.cfg.output_mv = 3500;
                t.app.confirm_output();
            }
        }
        assert!(t.app.prompt.is_none() && t.app.skip_power_for.is_none());
    }
    assert_eq!(log.lock().unwrap().len(), n);
    t.click_label("开启输出");
    t.click_label("本次不再提示");
    t.click_label("本次不再提示");
    t.click_label("确认开启");
    t.wait_until(|a| a.output_mv() == Some(3500));
    t.click_label("关闭输出");
    t.wait_until(|a| a.idle());
    t.click_label("开启输出");
    assert!(matches!(
        t.app.prompt,
        Some(Prompt::Power {
            skip_for_session: false,
            ..
        })
    ));
}

#[test]
fn session_opt_out_from_idle_works_in_capture_and_always_needs_an_on_click() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    let n = log.lock().unwrap().len();
    let cfg_before = serde_json::to_vec(&t.app.cfg).unwrap();
    t.click_label("开启输出");
    t.click_label("本次不再提示");
    t.click_label("确认开启");
    t.wait_until(|a| a.output_mv() == Some(3300));
    assert_eq!(t.app.skip_power_for.as_deref(), Some("FAKE"));
    assert_eq!(serde_json::to_vec(&t.app.cfg).unwrap(), cfg_before);
    t.click_label("关闭输出");
    t.wait_until(|a| a.idle());
    t.click_label("开始采集");
    t.wait_until(|a| a.trace.len() > 0);
    assert_eq!(t.app.output_mv(), None);
    assert_eq!(
        &log.lock().unwrap()[n..],
        &[0x0d, 0x0c, 0xe4, 0x0c, 1, 0x0c, 0, 6]
    );
    t.app.cfg.output_mv = 4100;
    t.click_label("开启输出");
    assert!(t.app.prompt.is_none());
    t.wait_until(|a| a.output_mv() == Some(4100));
    t.click_label("关闭输出");
    t.wait_until(|a| a.output_mv().is_none());
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
    t.click_label("开启输出");
    assert!(t.app.prompt.is_none());
    t.wait_until(|a| a.output_mv() == Some(4100));
    assert_eq!(
        &log.lock().unwrap()[n..],
        &[
            0x0d, 0x0c, 0xe4, 0x0c, 1, 0x0c, 0, 6, 0x0d, 0x10, 0x04, 0x0c, 1, 0x0c, 0, 7, 0x0d,
            0x10, 0x04, 0x0c, 1
        ]
    );
    assert!(FrameTest::new().app.skip_power_for.is_none());
}

#[test]
fn trigger_mode_can_suppress_future_confirmations_without_bypassing_port_checks() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    t.app.cfg.scope = true;
    t.click_label("开始采集");
    t.wait_until(|a| a.trace.label == "FAKE");
    t.click_label("开启输出");
    t.click_label("本次不再提示");
    t.click_label("确认开启");
    t.wait_until(|a| a.output_mv() == Some(3300));
    t.click_label("关闭输出");
    t.wait_until(|a| a.output_mv().is_none());
    t.click_label("开启输出");
    assert!(t.app.prompt.is_none());
    t.wait_until(|a| a.output_mv() == Some(3300));
    assert!(t.app.waiting);
    t.click_label("关闭输出");
    t.wait_until(|a| a.output_mv().is_none());
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
    let n = log.lock().unwrap().len();
    t.app.cfg.output_mv = 5101;
    t.app.switch_output();
    t.app.cfg.output_mv = 3300;
    t.app.handle_port_check(Err(anyhow::anyhow!("link error")));
    t.app.switch_output();
    assert!(t.app.idle() && t.app.prompt.is_none());
    assert_eq!(log.lock().unwrap().len(), n);
    t.app.handle_port_check(Ok(0));
    assert!(t.app.disconnect());
    t.app.set_ports(vec!["OTHER".into()]);
    let (mut other, other_log) = device::tests::connected();
    other.port = "OTHER".into();
    t.app.device = Some(other);
    let m = other_log.lock().unwrap().len();
    t.click_label("开启输出");
    assert!(matches!(
        t.app.prompt,
        Some(Prompt::Power {
            skip_for_session: false,
            ..
        })
    ));
    assert_eq!(other_log.lock().unwrap().len(), m);
}

#[test]
fn restart_confirmation_is_optional_only_for_the_current_run() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    let n = log.lock().unwrap().len();
    let settings = serde_json::to_vec(&t.app.cfg).unwrap();

    t.click_label("开始采集");
    t.wait_until(|a| a.trace.len() > 0);
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
    assert!(t.app.dirty);
    let old = t.app.trace.clone();
    t.click_label("开始采集");
    assert!(matches!(
        t.app.prompt,
        Some(Prompt::Discard(Intent::Start {
            skip_for_session: false
        }))
    ));
    t.click_label("本次不再提示");
    assert!(t.app.dirty && !t.app.skip_restart_prompt && t.app.idle());
    assert_eq!(&log.lock().unwrap()[n..], &[6, 7]);
    t.click_label("继续采集");
    t.wait_until(|a| !Arc::ptr_eq(&a.trace, &old) && a.trace.len() > 0);
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
    assert!(t.app.skip_restart_prompt && t.app.dirty);
    assert_eq!(serde_json::to_vec(&t.app.cfg).unwrap(), settings);

    let previous = t.app.trace.clone();
    t.click_label("开始采集");
    assert!(t.app.prompt.is_none());
    t.wait_until(|a| !Arc::ptr_eq(&a.trace, &previous) && a.trace.len() > 0);
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
    assert_eq!(&log.lock().unwrap()[n..], &[6, 7, 6, 7, 6, 7]);
    assert!(t.app.dirty && t.app.skip_power_for.is_none());

    // Opening, closing, and enabling output must still prompt.
    let latest = t.app.trace.clone();
    t.app.load("other.csv".into());
    t.frame(vec![]);
    t.find_label("继续打开");
    t.click_label("取消");
    t.time += 1. / 60.;
    let mut raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, t.size)),
        time: Some(t.time),
        ..Default::default()
    };
    raw.viewports
        .entry(ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    let _ = t.ctx.run(raw, |ctx| t.app.show(ctx));
    assert!(matches!(t.app.prompt, Some(Prompt::Discard(Intent::Close))));
    t.click_label("取消");
    t.click_label("开启输出");
    t.find_label("确认开启");
    t.click_label("取消");
    assert!(t.app.dirty && Arc::ptr_eq(&latest, &t.app.trace));
    assert!(t.app.output_mv().is_none());
    assert!(!FrameTest::new().app.skip_restart_prompt);
}

#[test]
fn dismissing_a_checked_restart_prompt_never_discards_data_or_silences_it() {
    let mut t = FrameTest::new();
    let (d, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(d);
    t.app.skip_power_for = Some("FAKE".into());
    let mut previous = Trace::new("last", 1000, 0.);
    previous.append(&[0.001, 0.002, 0.003]).unwrap();
    t.app.set_trace(previous, true);
    let old = t.app.trace.clone();
    let n = log.lock().unwrap().len();
    for action in 0..4 {
        t.size = if action % 2 == 0 {
            vec2(1000., 650.)
        } else {
            vec2(1280., 824.)
        };
        t.click_label("开始采集");
        assert!(matches!(
            t.app.prompt,
            Some(Prompt::Discard(Intent::Start {
                skip_for_session: false
            }))
        ));
        let note = t.find_label("重新采集将丢弃");
        let check = t.find_label("本次不再提示");
        let cancel = t.find_label("取消");
        assert!(note.y + 15. < check.y && check.y + 20. < cancel.y);
        t.click_label("本次不再提示");
        assert!(matches!(
            t.app.prompt,
            Some(Prompt::Discard(Intent::Start {
                skip_for_session: true
            }))
        ));
        match action {
            0 => t.click_label("取消"),
            1 => t.frame(vec![E::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]),
            2 => t.click(920., 260.),
            _ => {
                t.app
                    .handle_port_check(Err(anyhow::anyhow!("connection interrupted")));
                t.click_label("继续采集");
                t.app.handle_port_check(Ok(0));
            }
        }
        assert!(t.app.prompt.is_none() && t.app.idle() && !t.app.skip_restart_prompt);
        assert!(t.app.dirty && Arc::ptr_eq(&old, &t.app.trace));
        assert_eq!(t.app.skip_power_for.as_deref(), Some("FAKE"));
    }
    assert_eq!(log.lock().unwrap().len(), n);
}

#[test]
fn unchecked_restart_still_prompts_and_opt_out_also_works_in_trigger_mode() {
    let mut t = FrameTest::new();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(device::tests::connected().0);
    t.app.dirty = true;
    t.click_label("开始采集");
    t.click_label("本次不再提示");
    t.click_label("本次不再提示");
    t.click_label("继续采集");
    t.wait_until(|a| a.trace.len() > 0);
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
    assert!(t.app.dirty && !t.app.skip_restart_prompt);
    let last = t.app.trace.clone();
    t.click_label("开始采集");
    t.click_label("本次不再提示");
    t.click_label("继续采集");
    t.wait_until(|a| !Arc::ptr_eq(&last, &a.trace) && a.trace.len() > 0);
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
    assert!(t.app.dirty && t.app.skip_restart_prompt);
    t.click_label("触发示波");
    t.click_label("开始采集");
    assert!(t.app.prompt.is_none() && t.app.waiting && t.app.capture.is_some());
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
}

#[test]
fn visible_peak_drives_axis_unit_and_lock_holds_it_across_views() {
    let mut t = FrameTest::new();
    let mut trace = Trace::new("units", 1000, 0.);
    for peak in [0.99_f32, 999., 999_999., 1_000_000.] {
        trace
            .append(&[0., peak, 0., peak, 0., peak, 0., peak])
            .unwrap();
    }
    t.app.set_trace(trace, false);
    for (index, unit) in ["nA", "µA", "mA", "A"].into_iter().enumerate() {
        t.app.chart.view = index * 8..index * 8 + 8;
        t.find_label(&format!("电流  /  {unit}"));
    }
    t.app.chart.lock_y = true;
    t.app.chart.view = 0..8;
    t.find_label("电流  /  A");
    t.app.chart.lock_y = false;
    t.find_label("电流  /  nA");
    t.app.chart.fit(t.app.trace.len());
    t.app.cfg.log_axis = true;
    for unit in ["1 nA", "1 µA", "1 mA", "1 A"] {
        t.find_label(unit);
    }
    assert_eq!(t.app.trace.at(31).unwrap(), 1_000_000.);
}

impl FrameTest {
    fn first_currents(&mut self) -> [String; 2] {
        let live = self.find_label("实时电流");
        let avg = self.find_label("平均电流");
        let peak = self.find_label("峰值电流");
        let slot = avg.x - live.x;
        assert!(slot > 100. && (peak.x - avg.x - slot).abs() < 2.);
        assert!((avg.y - live.y).abs() < 1.);
        let mut readings = [vec![], vec![]];
        for s in self.paint(vec![]).shapes {
            if let Shape::Text(t) = s.shape {
                let r = t.visual_bounding_rect();
                let index = ((r.center().x - live.x + 32.) / slot).floor() as isize;
                if (0..2).contains(&index) && (r.center().y - live.y - 32.).abs() < 9. {
                    assert!(
                        r.right() < live.x - 32. + slot * (index + 1) as f32,
                        "{}",
                        t.galley.text()
                    );
                    readings[index as usize].push(t.galley.text().to_owned());
                }
            }
        }
        readings.map(|parts| parts.join(" "))
    }
}

#[test]
fn live_current_uses_all_four_units_while_waiting_for_trigger() {
    for (mult, unit) in [
        (1.25e-9, "nA"),
        (1.25e-6, "µA"),
        (1.25e-3, "mA"),
        (1.25, "A"),
    ] {
        let mut t = FrameTest::new();
        t.size = vec2(1000., 650.);
        t.app.cfg.scope = true;
        t.app.cfg.level_ua = 1e9;
        let reply = format!("R0: 16\rADC_mult: {mult}\rEND");
        let (d, log) = device::tests::fake(reply.as_bytes(), None);
        t.app.set_ports(vec!["FAKE".into()]);
        t.app.device = Some(d.unwrap());
        let n = log.lock().unwrap().len();
        assert_eq!(t.first_currents(), ["—", "—"]);
        t.click_label("开始采集");
        t.wait_until(|a| a.capture.as_ref().and_then(Capture::live_ua).is_some());
        assert!(t.app.waiting && t.app.trace.len() == 0);
        assert_eq!(
            t.first_currents(),
            [format!("1.250 {unit}"), "—".to_owned()]
        );
        t.click_label("停止采集");
        t.wait_until(|a| a.idle());
        assert_eq!(t.first_currents(), ["—", "—"]);
        assert_eq!(&log.lock().unwrap()[n..], &[6, 7]);
    }
}

#[test]
fn live_current_works_before_the_first_low_rate_average() {
    let mut t = FrameTest::new();
    t.app.cfg.hz = 1;
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(device::tests::edge_device());
    t.click_label("开始采集");
    t.wait_until(|a| {
        a.capture
            .as_ref()
            .and_then(Capture::live_ua)
            .is_some_and(|v| v > 1.)
    });
    assert_eq!(t.app.trace.len(), 0);
    let [live, avg] = t.first_currents();
    assert!(live.ends_with(" µA"), "{live}");
    assert_eq!(avg, "—");
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
    assert_eq!(t.first_currents()[0], "—");
}

#[test]
fn live_display_ignores_selection_and_old_trace_after_stop() {
    let mut t = FrameTest::new();
    t.app.cfg.hz = 1000;
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(device::tests::edge_device());
    t.click_label("开始采集");
    t.wait_until(|a| a.trace.len() > 75);
    let latest = current(t.app.trace.at(70).unwrap() as f64);
    let earlier = current(t.app.trace.at(0).unwrap() as f64);
    assert!(latest.ends_with(" µA") && earlier.ends_with(" nA"));
    t.app.chart.follow = false;
    t.app.chart.view = 0..50;
    t.app.chart.selection = Some(10..20);
    assert_eq!(t.first_currents(), [latest.clone(), earlier.clone()]);
    t.app.chart.zoom(t.app.trace.len(), 0.5, 0.5);
    assert_eq!(t.first_currents()[0], latest);
    t.click_label("停止采集");
    t.wait_until(|a| a.idle());
    assert_eq!(t.first_currents(), ["—".to_string(), earlier]);
    let mut file = Trace::new("history", 1000, 0.);
    file.append(&[35., 35.]).unwrap();
    t.app.set_trace(file, false);
    assert_eq!(t.first_currents(), ["—", "35.00 µA"]);
}

#[test]
fn header_shows_package_version_beside_title_without_moving_tabs_offscreen() {
    let mut t = FrameTest::new();
    for width in [1000., 1280.] {
        t.size = vec2(width, 650.);
        let title = t.find_label("BLU Scope");
        let version = t.find_label(crate::VERSION_LABEL);
        let mode = t.find_label("数据记录");
        let scope = t.find_label("触发示波");
        let open = t.find_label("打开文件");
        assert!(title.x < version.x && version.x < mode.x && scope.x + 90. < open.x);
        assert!((version.y - title.y).abs() < 6.);
    }
    assert_eq!(port_label("/dev/ttyACM0", 14), "ttyACM0");
    let label = port_label("/dev/cu.usbmodemABC123456", 14);
    assert!(label.chars().count() <= 14 && label.ends_with("123456"));
}

#[test]
fn long_serial_paths_keep_connection_controls_within_the_sidebar() {
    let mut t = FrameTest::new();
    t.size = vec2(1000., 650.);
    let normal = t.find_label("连接设备").x;
    for port in ["COM14", "COM128", "COM1234"] {
        t.app.set_ports(vec![port.to_owned()]);
        let frame = t.paint(vec![]);
        assert!(
            frame.shapes.iter().any(|s| match &s.shape {
                Shape::Text(txt) => {
                    txt.pos.x < 150.
                        && txt.pos.y < 160.
                        && txt.galley.text().ends_with(port)
                        && !txt.galley.elided
                }
                _ => false,
            }),
            "clipped {port}"
        );
    }
    for port in [
        "/dev/cu.usbmodemABC123456",
        "/dev/ttyACM0",
        "/dev/tty.WWWWWWWWWWWWWWWWW",
    ] {
        t.app.set_ports(vec![port.to_owned()]);
        let button = t.find_label("连接设备");
        assert!((button.x - normal).abs() < 2., "{port}: {button:?}");
        assert_eq!(t.app.port.as_deref(), Some(port));
    }
}

#[test]
fn theme_switch_fits_both_sizes_and_preserves_the_trace() {
    let mut t = FrameTest::new();
    let mut trace = Trace::new("record", 1_000, 0.);
    trace.append(&[2.; 512]).unwrap();
    t.app.set_trace(trace, true);
    t.app.chart.selection = Some(10..120);
    let original = Arc::clone(&t.app.trace);
    let original_view = t.app.chart.view.clone();
    for size in [vec2(1000., 650.), vec2(1280., 824.)] {
        t.size = size;
        for (label, theme) in [("深色", Theme::Dark), ("浅色", Theme::Light)] {
            let button = t.find_label(label);
            let help = t.find_label("帮助");
            let files = t.find_label("打开文件");
            let scope = t.find_label("触发示波");
            assert!(help.x + 50. < button.x && button.x < size.x - 28.);
            assert!((help.y - button.y).abs() < 4. && scope.x + 90. < files.x);
            t.click(button.x, button.y);
            assert_eq!(t.ctx.theme(), theme);
            let colors = palette(&t.ctx);
            assert_eq!(t.ctx.style().visuals.panel_fill, colors.panel);
            assert_eq!(t.ctx.style().visuals.dark_mode, theme == Theme::Dark);
            let frame = t.paint(vec![]);
            for fill in [colors.panel, colors.canvas, colors.plot] {
                assert!(
                    frame.shapes.iter().any(|s| matches!(
                        &s.shape, Shape::Rect(r) if r.fill == fill && r.rect.width() > 200.
                    )),
                    "missing {fill:?} in {theme:?}"
                );
            }
            assert!(Arc::ptr_eq(&original, &t.app.trace) && t.app.dirty);
            assert_eq!(t.app.chart.view, original_view);
            assert_eq!(t.app.chart.selection, Some(10..120));
        }
    }
}

#[test]
fn theme_storage_is_independent_from_voltage_and_confirmation_settings() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("theme.txt");
    let settings = folder.path().join("settings.json");
    let saved = br#"{"output_mv":3000}"#;
    std::fs::write(&settings, saved)?;
    assert_eq!(read_theme(Some(&path)), Theme::Light);
    let mut t = FrameTest::new();
    assert!(t.app.theme_path.is_none());
    t.app.theme_path = Some(path.clone());
    t.app.cfg.output_mv = 5100;
    t.app.skip_power_for = Some("FAKE".into());
    t.app.skip_restart_prompt = true;
    for (label, theme) in [("深色", Theme::Dark), ("浅色", Theme::Light)] {
        t.click_label(label);
        assert_eq!(read_theme(Some(&path)), theme);
        assert_eq!(std::fs::read(&settings)?, saved);
        assert_eq!(t.app.cfg.output_mv, 5100);
        assert!(t.app.skip_restart_prompt);
        assert_eq!(t.app.skip_power_for.as_deref(), Some("FAKE"));
    }
    std::fs::write(&path, "unknown")?;
    assert_eq!(read_theme(Some(&path)), Theme::Light);
    Ok(())
}

#[test]
fn switching_theme_during_live_power_and_capture_never_writes_to_the_port() {
    let mut t = FrameTest::new();
    let (device, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(device);
    t.click_label("深色");
    t.click_label("开启输出");
    t.find_label("开启电压输出");
    t.click_label("确认开启");
    t.wait_until(|app| app.output_mv() == Some(3300));
    t.click_label("开始采集");
    t.wait_until(|app| app.trace.len() > 20);
    let before = t.app.trace.len();
    let sent = log.lock().unwrap().clone();
    for label in ["浅色", "深色"] {
        t.click_label(label);
        assert!(t.app.capture.is_some());
        assert_eq!(t.app.output_mv(), Some(3300));
    }
    t.wait_until(|app| app.trace.len() > before);
    assert_eq!(*log.lock().unwrap(), sent);
    t.click_label("关闭输出");
    t.wait_until(|app| app.output_mv().is_none());
    t.click_label("停止采集");
    t.wait_until(|app| app.idle());
}

impl FrameTest {
    fn wait_for_label(&mut self, label: &str) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let output = self.paint(vec![]);
            if output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(txt) if txt.galley.text() == label))
            {
                return;
            }
            thread::sleep(Duration::from_millis(6));
        }
        panic!("expected label {label}");
    }
}

#[test]
fn update_check_can_retry_and_only_opens_github_on_request() {
    use std::sync::atomic::AtomicUsize;
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let mut t = FrameTest::new();
    t.app.updates = updates::Updates::new(|| {
        if CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(updates::CheckError::Network)
        } else {
            Ok(semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap())
        }
    });
    t.frame(vec![]);
    assert!(!t.app.updates.open);
    assert_eq!(CALLS.load(Ordering::SeqCst), 0);
    t.click_label(crate::VERSION_LABEL);
    t.wait_for_label("暂时无法连接 GitHub");
    t.click_label("重试");
    t.wait_for_label("已是最新版本");
    assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    assert!(t.paint(vec![]).platform_output.open_url.is_none());
    let link = t.find_label("查看 GitHub 发布页");
    t.frame(vec![E::PointerMoved(link)]);
    t.button(link, true);
    let output = t.paint(vec![E::PointerButton {
        pos: link,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    assert_eq!(
        output.platform_output.open_url.unwrap().url,
        "https://github.com/sunset4112/BLU-Scope/releases/latest"
    );
    t.frame(vec![E::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert!(!t.app.updates.open);
}

#[test]
fn checking_a_newer_release_during_capture_preserves_sampling_and_output() {
    let mut t = FrameTest::new();
    t.size = vec2(1000., 650.);
    t.app.updates = updates::Updates::new(|| Ok(semver::Version::new(9, 10, 0)));
    let (device, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(device);
    t.click_label("开启输出");
    t.click_label("确认开启");
    t.wait_until(|app| app.output_mv() == Some(3300));
    t.click_label("开始采集");
    t.wait_until(|app| app.trace.len() > 20);
    let before = t.app.trace.len();
    let sent = log.lock().unwrap().clone();
    t.click_label(crate::VERSION_LABEL);
    t.wait_for_label("发现新版本");
    t.wait_until(|app| app.trace.len() > before);
    assert!(t.app.capture.is_some());
    assert_eq!(t.app.output_mv(), Some(3300));
    assert_eq!(*log.lock().unwrap(), sent);
    t.click_label("关闭输出");
    t.wait_until(|app| app.output_mv().is_none());
    t.click_label("停止采集");
    t.wait_until(|app| app.idle());
}

#[test]
fn standby_and_active_waveform_follow_the_selected_theme() {
    let mut t = FrameTest::new();
    for active in [false, true] {
        if active {
            let mut trace = Trace::new("record", 1_000, 0.);
            trace.append(&[1., 3., 2., 5.]).unwrap();
            t.app.set_trace(trace, false);
        }
        for theme in [Theme::Light, Theme::Dark] {
            apply_theme(&t.ctx, theme);
            let p = palette(&t.ctx);
            let light = theme == Theme::Light;
            assert_eq!(
                p.plot.r() > 225 && p.plot.g() > 225 && p.plot.b() > 225,
                light
            );
            assert_eq!(p.field.g() > 200, light);
            for color in [p.wave, p.marker, p.muted, p.text, p.overview_wave] {
                assert!(p.plot.g().abs_diff(color.g()) > 85);
            }
            let frame = t.paint(vec![]);
            assert!(frame.shapes.iter().any(|s| matches!(
                &s.shape, Shape::Rect(r) if r.rect.width() > 600. && r.rect.height() > 300.
                    && r.fill == p.plot
            )));
        }
    }
}

#[test]
fn imported_voltage_is_local_to_the_record_and_cannot_change_the_device() -> Result<()> {
    let mut t = FrameTest::new();
    t.app.cfg.output_mv = 2400;
    let mut legacy = Trace::new("old.blu2", 1000, 0.);
    legacy.volts = Some(12.);
    legacy.append(&[1000., 1000.])?;
    t.app.set_trace(legacy, false);
    assert_eq!(t.app.calculation_voltage(), CalculationVoltage::Manual);
    assert_eq!(
        t.app.trace.measurements(0..2, t.app.cfg.volts)?.mean_uw(),
        12000.
    );
    let mut trace = Trace::new("levels.blu2", 1000, 0.);
    let mut samples = crate::trace::Samples::default();
    samples.push(1000., 1800, None);
    samples.push(1000., 3300, None);
    trace.append_samples(samples)?;
    t.app.set_trace(trace, false);
    assert_eq!(
        t.app.calculation_voltage(),
        CalculationVoltage::Recorded(3300)
    );
    t.app.chart.selection = Some(0..1);
    assert_eq!(
        t.app.calculation_voltage(),
        CalculationVoltage::Recorded(1800)
    );
    assert_eq!(
        t.app.trace.measurements(0..2, t.app.cfg.volts)?.mean_uw(),
        2550.
    );
    assert_eq!(t.app.cfg.output_mv, 2400);
    assert_eq!(t.app.cfg.volts, 12.);
    assert!(t.app.pending_mv.is_none() && t.app.output_mv().is_none());
    Ok(())
}

#[test]
fn calculation_readout_follows_presets_without_turning_on_output() {
    let mut t = FrameTest::new();
    let (device, log) = device::tests::connected();
    t.app.set_ports(vec!["FAKE".into()]);
    t.app.device = Some(device);
    let original = log.lock().unwrap().clone();
    for size in [vec2(1000., 650.), vec2(1280., 824.)] {
        t.size = size;
        for (end, label) in [(57., "0.500 V"), (202., "5.100 V")] {
            let y = t.find_label("5.1 V").y;
            t.click(end, y);
            let row = t.find_label("计算电压");
            let value = t.find_label(label);
            assert!((row.y - value.y).abs() < 5. && row.x < value.x);
            assert!(t.app.output_mv().is_none());
            assert!(t.app.pending_mv.is_none());
        }
        t.click_label("深色");
        t.find_label("预设");
        t.click_label("浅色");
    }
    assert_eq!(*log.lock().unwrap(), original);
}
