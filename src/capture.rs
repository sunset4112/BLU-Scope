use crate::{
    device::Device,
    signal::{Decoder, Mean, Scope, Settings},
    trace::{NATIVE, Samples},
};
use anyhow::{Result, bail};
use std::{
    io::ErrorKind,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub enum Event {
    Ready {
        start: i64,
        note: String,
        volts: f64,
    },
    OutputEnabled(u32),
    OutputDisabled,
    VoltageChanged(u32),
    VoltageFailed(String),
    Data(Samples),
    Trigger {
        start: i64,
        samples: Samples,
    },
    Progress {
        input: u64,
        missing: u64,
        repeated: u64,
    },
}
fn post(tx: &SyncSender<Event>, e: Event) -> Result<()> {
    tx.try_send(e)
        .map_err(|_| anyhow::anyhow!("显示或写盘队列已满，采集停止。请检查磁盘速度"))
}
// The sampling thread is the sole writer to the port until the recording ends.
#[derive(Default)]
struct PowerRequests {
    enable: AtomicU32,
    disable: AtomicBool,
    voltage: AtomicU32,
}

impl PowerRequests {
    fn service(&self, d: &mut Device, stop: &AtomicBool, tx: &SyncSender<Event>) -> Result<()> {
        let enable = self.enable.swap(0, Ordering::AcqRel);
        if self.disable.load(Ordering::Acquire) {
            if d.output_mv().is_some() || d.staged() || enable != 0 {
                d.disable_output()?;
                post(tx, Event::OutputDisabled)?;
            }
            return Ok(());
        }
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let operation = if enable != 0 {
            d.prepare_output(enable).map(|_| None)
        } else if d.ready_to_enable() {
            d.commit_output(&self.disable)
                .map(|mv| Some(Event::OutputEnabled(mv)))
        } else if d.output_mv().is_some() {
            let mv = self.voltage.swap(0, Ordering::AcqRel);
            if mv == 0 || self.disable.load(Ordering::Acquire) {
                return Ok(());
            }
            d.change_voltage(mv)
                .map(|_| Some(Event::VoltageChanged(mv)))
        } else {
            return Ok(());
        };
        match operation {
            Ok(Some(event)) => post(tx, event),
            Ok(None) => Ok(()),
            Err(e) if d.output_mv().is_none() && !d.uncertain() => {
                self.voltage.store(0, Ordering::Release);
                post(tx, Event::VoltageFailed(format!("{e:#}")))
            }
            Err(e) => Err(e),
        }
    }
}

/// One fresh reading per capture, independent of decimation and trigger buffers.
/// The sampler never waits for the UI or adds meter updates to the recording queue.
#[derive(Default)]
struct LiveCurrent(Mutex<Option<(Instant, f32)>>);

impl LiveCurrent {
    fn publish(&self, received: Instant, ua: f32) {
        if let Ok(mut slot) = self.0.try_lock() {
            *slot = ua.is_finite().then_some((received, ua));
        }
    }

    fn read(&self) -> Option<f64> {
        let (received, ua) = (*self.0.lock().ok()?)?;
        (received.elapsed() < Duration::from_millis(500)).then_some(f64::from(ua))
    }
}

pub struct Capture {
    pub rx: Receiver<Event>,
    stop: Arc<AtomicBool>,
    power: Arc<PowerRequests>,
    live: Arc<LiveCurrent>,
    pub enabling: bool,
    task: Option<JoinHandle<Result<Device>>>,
    pub output_mv: Option<u32>,
}
impl Capture {
    pub fn start(mut device: Device, cfg: Settings) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let power = Arc::new(PowerRequests::default());
        let requests = power.clone();
        let live = Arc::new(LiveCurrent::default());
        let meter = live.clone();
        let flag = stop.clone();
        let output_mv = device.output_mv();
        let (tx, rx) = sync_channel(512);
        let task = thread::spawn(move || {
            // Return the same live port on normal stop. On error Device::drop
            // attempts to turn off the output, and we never silently reconnect.
            run(&mut device, cfg, &flag, &requests, &meter, &tx)?;
            Ok(device)
        });
        Self {
            rx,
            stop,
            power,
            live,
            enabling: false,
            task: Some(task),
            output_mv,
        }
    }
    pub fn live_ua(&self) -> Option<f64> {
        if self.stopping() || self.finished() {
            return None;
        }
        self.live.read()
    }

    pub fn can_enable(&self) -> bool {
        self.output_mv.is_none() && !self.enabling && !self.stopping() && !self.finished()
    }
    pub fn request_enable(&mut self, mv: u32) -> bool {
        if !self.can_enable()
            || !(crate::signal::MIN_OUTPUT_MV..=crate::signal::MAX_OUTPUT_MV).contains(&mv)
        {
            return false;
        }
        self.enabling = true;
        self.power.voltage.store(0, Ordering::Release);
        // Disarm the previous OFF latch only for a new confirmed request.
        self.power.disable.store(false, Ordering::Release);
        self.power.enable.store(mv, Ordering::Release);
        true
    }
    pub fn request_voltage(&self, mv: u32) {
        if self.output_mv.is_some() && !self.disabling() && !self.stopping() {
            self.power.voltage.store(mv, Ordering::Release);
        }
    }
    pub fn request_disable(&self) {
        self.power.disable.store(true, Ordering::Release);
        self.power.voltage.store(0, Ordering::Release);
    }
    pub fn disabling(&self) -> bool {
        self.power.disable.load(Ordering::Acquire)
    }
    pub fn request_stop(&self) {
        if self.enabling {
            self.request_disable();
        }
        self.stop.store(true, Ordering::Release);
    }
    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    pub fn finished(&self) -> bool {
        self.task.as_ref().is_none_or(|t| t.is_finished())
    }
    pub fn join(&mut self) -> Result<Device> {
        let Some(task) = self.task.take() else {
            bail!("采集已结束")
        };
        let mut device = task
            .join()
            .map_err(|_| anyhow::anyhow!("采集线程异常退出"))??;
        // An OFF click may race the final sample or a single-shot trigger.
        if device.output_mv().is_some() {
            if self.disabling() {
                device.disable_output()?;
            } else {
                // A timed recording can end during the last slider drag.
                let mv = self.power.voltage.swap(0, Ordering::AcqRel);
                if mv != 0 {
                    device.change_voltage(mv)?;
                }
            }
        }
        Ok(device)
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        if self.task.is_some() {
            self.request_disable();
            self.request_stop();
            let _ = self.join();
        }
    }
}

fn run(
    d: &mut Device,
    mut cfg: Settings,
    stop: &AtomicBool,
    power: &PowerRequests,
    live: &LiveCurrent,
    tx: &SyncSender<Event>,
) -> Result<()> {
    cfg.validate();
    let note = format!("{} · 采集中", d.port);
    let volts = f64::from(d.output_mv().unwrap_or(0)) / 1000.;
    let mut decoder = Decoder::new(d.cal.clone());
    let mut avg = Mean::new(cfg.hz);
    let mut scope = Scope::new(&cfg);
    let mut raw = vec![0u8; 32768];
    let mut decoded = Vec::with_capacity(16384);
    let mut total = 0u64;
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    d.begin()?;
    let start = chrono::Utc::now().timestamp_millis();
    post(tx, Event::Ready { start, note, volts })?;
    let begun = Instant::now();
    let mut received = begun;
    let mut reported = begun;
    let cap = u64::from(cfg.limit_s) * u64::from(NATIVE);
    'outer: while !stop.load(Ordering::Acquire) {
        decoded.clear();
        power.service(d, stop, tx)?;
        let w = d.pending()?.clamp(256, 32768) as usize;
        match d.read(&mut raw[..w]) {
            Ok(n) if n > 0 => {
                received = Instant::now();
                decoder.feed(&raw[..n], &cfg, &mut decoded);
            }
            Err(e)
                if !matches!(
                    e.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                ) =>
            {
                return Err(e.into());
            }
            _ => {
                if received.elapsed() > Duration::from_secs(3) {
                    bail!("3 秒内未收到数据，采集结束")
                }
                thread::sleep(Duration::from_millis(1));
                continue;
            }
        }
        // The port is owned by this thread. Only completed writes affect the next batch.
        let mv = d.output_mv().unwrap_or(0);
        let mut batch = Samples::default();
        if !cfg.scope {
            batch
                .values
                .reserve(decoded.len() / (NATIVE / cfg.hz) as usize);
        }
        let mut latest = None;
        for &v in &decoded {
            latest = Some(v);
            total += 1;
            if cfg.scope {
                if let Some(samples) = scope.push(v, mv, &cfg) {
                    let record_start = start + ((total - samples.values.len() as u64) / 100) as i64;
                    post(
                        tx,
                        Event::Trigger {
                            start: record_start,
                            samples,
                        },
                    )?;
                    if !cfg.repeat {
                        break 'outer;
                    }
                }
            } else {
                avg.push(v, mv, &mut batch);
            }
            if cap > 0 && total >= cap {
                break;
            }
        }
        if let Some(ua) = latest {
            live.publish(received, ua);
        }
        if !batch.values.is_empty() {
            post(tx, Event::Data(batch))?;
        }
        if reported.elapsed() >= Duration::from_millis(160) {
            post(
                tx,
                Event::Progress {
                    input: total,
                    missing: decoder.gaps,
                    repeated: decoder.duplicates,
                },
            )?;
            reported = Instant::now();
        }
        if cap > 0 && total >= cap {
            break;
        }
    }
    d.end()?;
    post(
        tx,
        Event::Progress {
            input: total,
            missing: decoder.gaps,
            repeated: decoder.duplicates,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_readouts_expire_without_data_and_never_reuse_invalid_samples() {
        let meter = LiveCurrent::default();
        assert_eq!(meter.read(), None);
        meter.publish(Instant::now(), 0.);
        assert_eq!(meter.read(), Some(0.));
        meter.publish(Instant::now(), -0.125);
        assert_eq!(meter.read(), Some(-0.125));
        meter.publish(Instant::now(), f32::NAN);
        assert_eq!(meter.read(), None);
        meter.publish(Instant::now(), f32::INFINITY);
        assert_eq!(meter.read(), None);
        meter.publish(Instant::now() - Duration::from_millis(501), 32.);
        assert_eq!(meter.read(), None);
    }
}
