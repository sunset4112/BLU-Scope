use super::*;
#[test]
fn voltage_command_checks_limits_before_encoding_millivolts() -> Result<()> {
    assert!(voltage_command(499).is_err());
    assert_eq!(voltage_command(500)?, [0x0d, 0x01, 0xf4]);
    assert_eq!(voltage_command(5000)?, [0x0d, 0x13, 0x88]);
    assert_eq!(voltage_command(5100)?, [0x0d, 0x13, 0xec]);
    assert!(voltage_command(5101).is_err());
    assert!(voltage_command(u32::MAX).is_err());
    Ok(())
}

use crate::capture::{Capture, Event};
use crate::signal::Settings;
use std::io::{self, Cursor};
use std::sync::{Arc, Mutex};

type Log = Arc<Mutex<Vec<u8>>>;
struct FakePort {
    reply: Cursor<Vec<u8>>,
    sent: Log,
    streaming: bool,
    edge_after: Option<usize>,
    fail: Option<u8>,
    control_timeout: Duration,
    settled: std::cell::Cell<bool>,
    fail_off: bool,
    last_voltage: Option<Instant>,
}
impl Read for FakePort {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if !self.streaming {
            let n = dst.len().min(5); // Deliberately fragment the metadata.
            return self.reply.read(&mut dst[..n]);
        }
        assert_eq!(self.control_timeout, Duration::from_millis(30));
        std::thread::sleep(Duration::from_millis(2));
        for (index, bytes) in dst.chunks_exact_mut(4).enumerate() {
            let adc = match self.edge_after.as_mut() {
                Some(0) => 40,
                Some(left) => {
                    *left -= 1;
                    4
                }
                None => 4,
            };
            bytes.copy_from_slice(&(((index as u32 % 64) << 18) | adc).to_le_bytes());
        }
        Ok(dst.len())
    }
}
impl Write for FakePort {
    fn write(&mut self, src: &[u8]) -> io::Result<usize> {
        if src != [0x19] {
            assert_eq!(self.control_timeout, Duration::from_secs(2));
        }
        if src == [0x0c, 1] {
            assert!(
                self.settled.get() || self.last_voltage.is_some_and(|t| t.elapsed() >= SETTLE),
                "voltage and output writes must be separated"
            );
            if self.fail == Some(0x0c) {
                // Simulate an indeterminate write outcome: the command was accepted
                // just before Windows signalled a timeout.
                self.sent.lock().unwrap().extend_from_slice(src);
                self.fail = None;
                self.fail_off = true;
                return Err(io::Error::new(ErrorKind::TimedOut, "ON timeout"));
            }
        }
        if src == [0x0c, 0] && self.fail_off {
            self.fail_off = false;
            return Err(io::Error::new(ErrorKind::TimedOut, "OFF timeout"));
        }
        if src.first() == Some(&0x0d) {
            self.settled.set(false);
            self.last_voltage = Some(Instant::now());
        }
        if src.first() == self.fail.as_ref() && self.fail != Some(0x0c) {
            self.fail = None;
            return Err(io::Error::new(ErrorKind::BrokenPipe, "test write failed"));
        }
        self.sent.lock().unwrap().extend_from_slice(src);
        match src {
            [6] => self.streaming = true,
            [7] => self.streaming = false,
            _ => (),
        }
        Ok(src.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Wire for FakePort {
    fn timeout(&mut self, duration: Duration) -> Result<()> {
        self.control_timeout = duration;
        Ok(())
    }
    fn settle(&self) {
        self.settled.set(true);
    }

    fn pending(&self) -> Result<u32> {
        Ok(1024)
    }
    fn discard_input(&self) -> Result<()> {
        Ok(())
    }
}
pub(crate) fn fake(reply: &[u8], fail: Option<u8>) -> (Result<Device>, Log) {
    port_with_edge(reply, fail, None)
}
pub(crate) fn edge_device() -> Device {
    port_with_edge(BLU_REPLY, None, Some(6000)).0.unwrap()
}
fn port_with_edge(
    reply: &[u8],
    fail: Option<u8>,
    edge_after: Option<usize>,
) -> (Result<Device>, Log) {
    let log = Log::default();
    let wire = FakePort {
        edge_after,
        reply: Cursor::new(reply.to_vec()),
        sent: log.clone(),
        streaming: false,
        fail,
        fail_off: false,
        last_voltage: None,
        control_timeout: Duration::ZERO,
        settled: std::cell::Cell::new(false),
    };
    (Device::handshake("FAKE".into(), Box::new(wire)), log)
}
pub(crate) const BLU_REPLY: &[u8] = b"R1: 100\rVDD: 3300\rEND";
pub(crate) fn connected() -> (Device, Log) {
    let (d, log) = fake(BLU_REPLY, None);
    (d.unwrap(), log)
}

#[test]
fn connect_forces_off_and_manual_enable_does_not_sample() -> Result<()> {
    let (mut d, log) = connected();
    assert_eq!(d.cal.vdd, Some(3300));
    assert_eq!(d.output_mv(), None);
    assert_eq!(*log.lock().unwrap(), [0x19, 0x0c, 0, 0x11, 2, 0x0c, 0]);
    assert!(d.enable_output(499, &AtomicBool::new(false)).is_err());
    assert!(d.enable_output(5101, &AtomicBool::new(false)).is_err());
    assert_eq!(*log.lock().unwrap(), [0x19, 0x0c, 0, 0x11, 2, 0x0c, 0]);
    d.enable_output(5100, &AtomicBool::new(false))?;
    assert_eq!(d.output_mv(), Some(5100));
    assert_eq!(
        *log.lock().unwrap(),
        [0x19, 0x0c, 0, 0x11, 2, 0x0c, 0, 0x0d, 0x13, 0xec, 0x0c, 1]
    );
    d.disable_output()?;
    assert_eq!(d.output_mv(), None);
    assert!(log.lock().unwrap().ends_with(&[0x0c, 0]));
    Ok(())
}

#[test]
fn repeated_sampling_preserves_manual_power_until_disconnect() -> Result<()> {
    let (mut d, log) = connected();
    d.enable_output(3300, &AtomicBool::new(false))?;
    for _ in 0..2 {
        let mut job = Capture::start(d, Settings::default());
        assert!(
            matches!(job.rx.recv_timeout(Duration::from_secs(2))?, Event::Ready{volts,..} if volts==3.3)
        );
        assert!(matches!(
            job.rx.recv_timeout(Duration::from_secs(2))?,
            Event::Data(_)
        ));
        job.request_stop();
        d = job.join()?;
        assert_eq!(d.output_mv(), Some(3300));
    }
    assert_eq!(
        *log.lock().unwrap(),
        [
            0x19, 0x0c, 0, 0x11, 2, 0x0c, 0, 0x0d, 0x0c, 0xe4, 0x0c, 1, 6, 7, 6, 7
        ]
    );
    drop(d);
    assert!(log.lock().unwrap().ends_with(&[7, 0x0c, 0]));
    Ok(())
}

#[test]
fn power_off_works_while_capturing_without_stopping() -> Result<()> {
    let (mut d, log) = connected();
    d.enable_output(3300, &AtomicBool::new(false))?;
    let mut job = Capture::start(d, Settings::default());
    assert!(matches!(
        job.rx.recv_timeout(Duration::from_secs(2))?,
        Event::Ready { .. }
    ));
    job.request_disable();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(
        job.rx.recv_timeout(Duration::from_secs(2))?,
        Event::OutputDisabled
    ) {
        assert!(Instant::now() < deadline);
    }
    assert!(matches!(
        job.rx.recv_timeout(Duration::from_secs(2))?,
        Event::Data(_)
    ));
    job.request_stop();
    let d = job.join()?;
    assert_eq!(d.output_mv(), None);
    assert!(log.lock().unwrap().ends_with(&[6, 0x0c, 0, 7]));
    Ok(())
}

#[test]
fn no_implicit_power_on_when_sampling_and_no_writes_on_bad_metadata() -> Result<()> {
    let (bad, log) = fake(b"Unknown\r\nEND", None);
    assert!(bad.is_err());
    assert_eq!(*log.lock().unwrap(), [0x19]);
    let (d, log) = connected();
    let mut job = Capture::start(d, Settings::default());
    assert!(matches!(
        job.rx.recv_timeout(Duration::from_secs(2))?,
        Event::Ready { .. }
    ));
    job.request_stop();
    assert_eq!(job.join()?.output_mv(), None);
    assert_eq!(
        *log.lock().unwrap(),
        [0x19, 0x0c, 0, 0x11, 2, 0x0c, 0, 6, 7]
    );
    Ok(())
}

#[test]
fn failed_voltage_write_never_enables_and_shutdown_retries_off() -> Result<()> {
    let (d, log) = fake(BLU_REPLY, Some(0x0d));
    let mut d = d?;
    assert!(d.enable_output(3300, &AtomicBool::new(false)).is_err());
    assert_eq!(d.output_mv(), None);
    drop(d);
    assert_eq!(
        *log.lock().unwrap(),
        [0x19, 0x0c, 0, 0x11, 2, 0x0c, 0, 0x0c, 0]
    );
    Ok(())
}

#[test]
fn off_requested_after_last_sample_still_reaches_the_port() -> Result<()> {
    let (mut d, log) = connected();
    d.enable_output(3300, &AtomicBool::new(false))?;
    let mut job = Capture::start(d, Settings::default());
    assert!(matches!(
        job.rx.recv_timeout(Duration::from_secs(2))?,
        Event::Ready { .. }
    ));
    job.request_stop();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !job.finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(job.finished());
    assert!(log.lock().unwrap().ends_with(&[6, 7]));
    job.request_disable();
    let d = job.join()?;
    assert!(log.lock().unwrap().ends_with(&[6, 7, 0x0c, 0]));
    assert_eq!(d.output_mv(), None);
    Ok(())
}

#[test]
fn serial_start_failure_attempts_to_switch_off_and_releases_the_port() -> Result<()> {
    let (d, log) = fake(BLU_REPLY, Some(6));
    let mut d = d?;
    d.enable_output(3300, &AtomicBool::new(false))?;
    let mut job = Capture::start(d, Settings::default());
    assert!(job.join().is_err());
    assert!(log.lock().unwrap().ends_with(&[0x0c, 1, 0x0c, 0, 7]));
    Ok(())
}

#[test]
fn timed_recording_preserves_previously_enabled_output() -> Result<()> {
    let (mut d, log) = connected();
    d.enable_output(1800, &AtomicBool::new(false))?;
    let mut job = Capture::start(
        d,
        Settings {
            limit_s: 1,
            ..Settings::default()
        },
    );
    let d = job.join()?;
    assert_eq!(d.output_mv(), Some(1800));
    assert!(log.lock().unwrap().ends_with(&[0x0c, 1, 6, 7]));
    Ok(())
}

#[test]
fn cancelling_during_configuration_skips_on_and_requests_off() {
    let (mut d, log) = connected();
    assert!(d.enable_output(3300, &AtomicBool::new(true)).is_err());
    assert!(log.lock().unwrap().ends_with(&[0x0d, 0x0c, 0xe4, 0x0c, 0]));
    assert_eq!(d.output_mv(), None);
}

#[test]
fn only_enabled_output_accepts_live_voltage_and_rejects_out_of_bounds() -> Result<()> {
    let (mut device, log) = connected();
    assert!(device.change_voltage(3300).is_err());
    device.enable_output(3300, &AtomicBool::new(false))?;
    let n = log.lock().unwrap().len();
    assert!(device.change_voltage(5101).is_err());
    assert!(device.change_voltage(499).is_err());
    device.change_voltage(3300)?;
    assert_eq!(log.lock().unwrap().len(), n);
    device.change_voltage(5100)?;
    device.change_voltage(500)?;
    assert_eq!(
        log.lock().unwrap()[n..],
        [0x0d, 0x13, 0xec, 0x0d, 0x01, 0xf4]
    );
    device.disable_output()?;
    assert!(device.change_voltage(2000).is_err());
    Ok(())
}

#[test]
fn live_write_error_attempts_off_once_and_keeps_a_responding_port() -> Result<()> {
    let (device, log) = fake(BLU_REPLY, Some(0x0d));
    let mut d = device?;
    // Start the mock with a previously enabled output, and fail its next voltage write.
    d.requested_mv = Some(3300);
    d.must_disable = true;
    let mut job = Capture::start(d, Settings::default());
    assert!(matches!(
        job.rx.recv_timeout(Duration::from_secs(2))?,
        Event::Ready { .. }
    ));
    job.request_voltage(3900);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !matches!(
        job.rx.recv_timeout(Duration::from_secs(2))?,
        Event::VoltageFailed(_)
    ) {
        assert!(Instant::now() < deadline);
    }
    assert!(matches!(
        job.rx.recv_timeout(Duration::from_secs(2))?,
        Event::Data(batch) if batch.levels.len()==1 && batch.levels[0].mv == 0
    ));
    job.request_stop();
    let d = job.join()?;
    assert_eq!(d.output_mv(), None);
    assert!(log.lock().unwrap().ends_with(&[6, 0x0c, 0, 7]));
    Ok(())
}

#[test]
fn stop_during_staged_voltage_cancels_without_energizing() -> Result<()> {
    let (mut device, log) = connected();
    device.begin()?;
    device.prepare_output(3300)?;
    assert!(device.staged() && device.output_mv().is_none());
    device.end()?;
    assert!(!device.staged());
    assert!(device.commit_output(&AtomicBool::new(false)).is_err());
    assert!(
        log.lock()
            .unwrap()
            .ends_with(&[6, 0x0d, 0x0c, 0xe4, 0x0c, 0, 7])
    );
    Ok(())
}

#[test]
fn failed_in_stream_setup_keeps_sampling_without_enabling_output() -> Result<()> {
    let (device, log) = fake(BLU_REPLY, Some(0x0d));
    let mut c = Capture::start(device?, Settings::default());
    assert!(matches!(
        c.rx.recv_timeout(Duration::from_secs(2))?,
        Event::Ready { .. }
    ));
    assert!(!c.request_enable(5101));
    assert!(c.request_enable(3300));
    assert!(!c.request_enable(3300));
    let until = Instant::now() + Duration::from_secs(2);
    while !matches!(
        c.rx.recv_timeout(Duration::from_secs(2))?,
        Event::VoltageFailed(_)
    ) {
        assert!(Instant::now() < until);
    }
    assert!(matches!(
        c.rx.recv_timeout(Duration::from_secs(2))?,
        Event::Data(_)
    ));
    c.request_stop();
    assert_eq!(c.join()?.output_mv(), None);
    assert!(log.lock().unwrap().ends_with(&[6, 0x0c, 0, 7]));
    Ok(())
}

#[test]
fn scope_reads_a_trigger_from_the_port_and_returns_the_connection() -> Result<()> {
    let mut job = Capture::start(
        edge_device(),
        Settings {
            scope: true,
            length_ms: 60,
            level_ua: 1.,
            limit_s: 1,
            ..Settings::default()
        },
    );
    let device = job.join()?;
    assert_eq!(device.port, "FAKE");
    let shot = job
        .rx
        .try_iter()
        .find_map(|e| match e {
            Event::Trigger { samples, .. } => Some(samples.values),
            _ => None,
        })
        .unwrap();
    assert_eq!(shot.len(), 6000);
    assert!(shot[1499] < 1. && shot[1500] >= 1.);
    Ok(())
}

#[test]
fn usb_filter_preserves_full_paths_and_prefers_mac_callout_ports() {
    let result = blu_ports([
        ("COM14".into(), 0x15a2, 0x300a),
        ("COM14".into(), 0x15a2, 0x300a),
        ("COM4".into(), 0x15a2, 0x300b),
        ("/dev/ttyACM0".into(), 0x15a2, 0x300a),
        ("/dev/ttyUSB0".into(), 0x15a1, 0x300a),
        ("/dev/tty.usbmodem1401".into(), 0x15a2, 0x300a),
        ("/dev/cu.usbmodem1401".into(), 0x15a2, 0x300a),
        ("/dev/tty.usbmodem2201".into(), 0x15a2, 0x300a),
    ]);
    assert_eq!(
        result,
        [
            "/dev/cu.usbmodem1401",
            "/dev/tty.usbmodem2201",
            "/dev/ttyACM0",
            "COM14"
        ]
    );
}
