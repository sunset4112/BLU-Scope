//! One open BLU port, owned by the UI while idle and by the sampler while recording.
//! Only an explicit user request can reach enable_output.
use crate::signal::{Calibration, MAX_OUTPUT_MV, MIN_OUTPUT_MV};
use anyhow::{Context, Result, ensure};
use serialport::{ClearBuffer, SerialPort, SerialPortType};
use std::{
    io::{ErrorKind, Read, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub mod journal;

const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
const STREAM_TIMEOUT: Duration = Duration::from_millis(30);
const SETTLE: Duration = Duration::from_millis(60);

pub fn discover() -> Result<Vec<String>> {
    #[cfg(target_os = "linux")]
    std::fs::read_dir("/sys/class/tty").context("无法访问系统串口列表")?;
    let devices = serialport::available_ports()?
        .into_iter()
        .filter_map(|info| {
            if let SerialPortType::UsbPort(usb) = info.port_type {
                Some((info.port_name, usb.vid, usb.pid))
            } else {
                None
            }
        });
    Ok(blu_ports(devices))
}

fn blu_ports(devices: impl IntoIterator<Item = (String, u16, u16)>) -> Vec<String> {
    let ports: std::collections::BTreeSet<_> = devices
        .into_iter()
        .filter(|(_, vid, pid)| (*vid, *pid) == (0x15a2, 0x300a))
        .map(|(name, _, _)| name)
        .collect();
    // macOS exposes a dial-in and a callout device for the same serial interface.
    // Prefer the callout path, but never hide an unpaired dial-in port.
    ports
        .iter()
        .filter(|name| {
            !name
                .strip_prefix("/dev/tty.")
                .is_some_and(|suffix| ports.contains(&format!("/dev/cu.{suffix}")))
        })
        .cloned()
        .collect()
}

// Only the operations used by BLU are exposed. Tests use an in-memory wire.
trait Wire: Read + Write + Send {
    fn pending(&self) -> Result<u32>;
    fn discard_input(&self) -> Result<()>;
    fn timeout(&mut self, duration: Duration) -> Result<()>;
    fn settle(&self);
}

impl Wire for Box<dyn SerialPort> {
    fn timeout(&mut self, duration: Duration) -> Result<()> {
        Ok(self.set_timeout(duration)?)
    }
    fn settle(&self) {
        // Issue separate USB writes instead of bursting the configuration and ON command.
        std::thread::sleep(SETTLE);
    }
    fn pending(&self) -> Result<u32> {
        Ok(self.bytes_to_read()?)
    }
    fn discard_input(&self) -> Result<()> {
        Ok(self.clear(ClearBuffer::Input)?)
    }
}

pub struct Device {
    io: Box<dyn Wire>,
    pub port: String,
    pub cal: Calibration,
    // Last successfully sent setpoint. It is not a voltage measurement.
    requested_mv: Option<u32>,
    staged: Option<(u32, Instant)>,
    must_disable: bool,
    unknown: bool,
    streaming: bool,
}

fn voltage_command(mv: u32) -> Result<[u8; 3]> {
    ensure!(
        (MIN_OUTPUT_MV..=MAX_OUTPUT_MV).contains(&mv),
        "供电设置超出范围（{MIN_OUTPUT_MV} 至 {MAX_OUTPUT_MV} mV）"
    );
    let [hi, lo] = (mv as u16).to_be_bytes();
    Ok([0x0d, hi, lo])
}

impl Device {
    pub fn connect(port: String) -> Result<Self> {
        ensure!(
            discover()?.contains(&port),
            "未发现 {port} 对应的 BLU，请刷新设备"
        );
        journal::note(&port, "打开串口 115200 8N1");
        let mut io = serialport::new(&port, 115200)
            .timeout(Duration::from_millis(200))
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::None)
            .stop_bits(serialport::StopBits::One)
            .flow_control(serialport::FlowControl::None)
            .open()
            .with_context(|| format!("{port} 无法打开，请检查端口是否被其他程序占用"))?;
        io.write_data_terminal_ready(true)?;
        io.write_request_to_send(true)?;
        Self::handshake(port, Box::new(io))
    }

    fn handshake(port: String, mut io: Box<dyn Wire>) -> Result<Self> {
        io.discard_input()?;
        io.write_all(&[0x19]).context("请求设备信息失败")?;
        let until = Instant::now() + Duration::from_millis(1800);
        let mut text = Vec::new();
        let mut buf = [0; 512];
        while Instant::now() < until && text.len() < 65536 {
            match io.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => text.extend_from_slice(&buf[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e).context("读取设备信息失败"),
            }
            if text.windows(3).any(|s| s.eq_ignore_ascii_case(b"END")) {
                break;
            }
        }
        let cal = Calibration::parse(&String::from_utf8_lossy(&text));
        ensure!(
            cal.provided != 0 || cal.vdd.is_some(),
            "{port} 未返回可识别的 BLU 设备信息（{} 字节），未发送供电或采集指令",
            text.len()
        );
        let reported = cal
            .vdd
            .map(|value| format!("{value} mV"))
            .unwrap_or_else(|| "未提供".to_owned());
        journal::note(
            &port,
            format!(
                "已读取 {}/13 项校准参数，设备报告 VDD {reported}",
                cal.provided
            ),
        );
        io.timeout(CONTROL_TIMEOUT)
            .context("设置串口控制超时失败")?;
        let mut device = Self {
            io,
            port,
            cal,
            requested_mv: None,
            staged: None,
            must_disable: true,
            unknown: false,
            streaming: false,
        };
        // Establish the OFF state even if the device was already powered.
        device.disable_output()?;
        device.io.settle();
        // Initialize source mode once, during connection. Reassert OFF afterwards.
        device.must_disable = true;
        device.send(&[0x11, 2], "切换供电模式")?;
        device.io.settle();
        device.disable_output()?;
        device.io.discard_input()?;
        Ok(device)
    }

    pub fn output_mv(&self) -> Option<u32> {
        self.requested_mv
    }

    pub fn uncertain(&self) -> bool {
        self.unknown
    }

    fn send(&mut self, bytes: &[u8], step: &str) -> Result<()> {
        let before = Instant::now();
        let result = self.io.write_all(bytes);
        let ms = before.elapsed().as_millis();
        let outcome = match &result {
            Ok(()) => "串口写入成功".to_string(),
            Err(e) => format!("失败 · {:?} · {}", e.kind(), e),
        };
        journal::note(
            &self.port,
            format!("{step}  {bytes:02X?}  {ms} ms  {outcome}"),
        );
        result.with_context(|| format!("{step}失败（{ms} ms）"))
    }

    fn control_write(&mut self, bytes: &[u8], label: &str) -> Result<()> {
        if self.streaming {
            self.io.timeout(CONTROL_TIMEOUT)?;
        }
        self.send(bytes, label)?;
        if self.streaming {
            self.io.timeout(STREAM_TIMEOUT)?;
        }
        Ok(())
    }

    // While streaming, the sampler keeps reading between these two writes.
    // No sleep, reconnect, or input purge is needed in the acquisition loop.
    pub fn prepare_output(&mut self, mv: u32) -> Result<()> {
        ensure!(
            !self.must_disable && !self.unknown && self.staged.is_none(),
            "请先关闭输出"
        );
        let command = voltage_command(mv)?;
        self.must_disable = true;
        if let Err(e) = self.control_write(&command, &format!("设定电压 {mv} mV")) {
            return self.finish_voltage_write(mv, Err(e));
        }
        self.staged = Some((mv, Instant::now() + SETTLE));
        Ok(())
    }

    pub fn staged(&self) -> bool {
        self.staged.is_some()
    }

    pub fn ready_to_enable(&self) -> bool {
        self.staged
            .is_some_and(|(_, deadline)| Instant::now() >= deadline)
    }

    pub fn commit_output(&mut self, cancel: &AtomicBool) -> Result<u32> {
        let (mv, _) = self.staged.take().context("缺少待开启的电压预设")?;
        let attempt = if cancel.load(Ordering::Acquire) {
            Err(anyhow::anyhow!("已取消开启输出"))
        } else {
            self.control_write(&[0x0c, 1], "开启输出")
        };
        self.finish_voltage_write(mv, attempt)?;
        Ok(mv)
    }

    pub fn enable_output(&mut self, mv: u32, cancel: &AtomicBool) -> Result<()> {
        ensure!(!self.streaming, "采集中请使用采集线程的供电控制");
        self.prepare_output(mv)?;
        self.io.settle();
        self.commit_output(cancel)?;
        Ok(())
    }

    /// Set the voltage of an already-enabled output without toggling the supply
    /// or interrupting capture. Only the current owner of the port calls this.
    pub fn change_voltage(&mut self, mv: u32) -> Result<()> {
        ensure!(
            self.requested_mv.is_some() && !self.unknown,
            "输出未开启，无法实时调压"
        );
        let command = voltage_command(mv)?;
        if self.requested_mv == Some(mv) {
            return Ok(());
        }
        let attempt = self.control_write(&command, &format!("实时调压 {mv} mV"));
        self.finish_voltage_write(mv, attempt)
    }

    fn finish_voltage_write(&mut self, mv: u32, attempt: Result<()>) -> Result<()> {
        // A write may fail after delivery. Never automatically replay an ON command.
        if let Err(fault) = attempt {
            return match self.disable_output() {
                Ok(()) => Err(anyhow::anyhow!("{fault:#} · 已补发关闭指令")),
                Err(off) => Err(anyhow::anyhow!("{fault:#} · {off:#} · 输出状态未知")),
            };
        }
        self.requested_mv = Some(mv);
        Ok(())
    }

    pub fn disable_output(&mut self) -> Result<()> {
        self.staged = None;
        self.must_disable = true;
        self.unknown = true;
        if self.streaming {
            self.io.timeout(CONTROL_TIMEOUT)?;
        }
        self.send(&[0x0c, 0], "关闭输出")?;
        self.must_disable = false;
        self.unknown = false;
        self.requested_mv = None;
        if self.streaming {
            self.io.timeout(STREAM_TIMEOUT)?;
        }
        Ok(())
    }

    pub fn pending(&self) -> Result<u32> {
        self.io.pending().context("查询串口状态失败")
    }

    pub fn begin(&mut self) -> Result<()> {
        ensure!(!self.unknown, "输出状态未知，请先关闭输出");
        self.io.discard_input()?;
        self.streaming = true;
        self.send(&[6], "启动采集")?;
        self.io.timeout(STREAM_TIMEOUT)
    }

    pub fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.io.read(buf)
    }

    pub fn end(&mut self) -> Result<()> {
        // A timed stop or trigger during staging must not leave a pending ON.
        if self.staged() {
            self.disable_output()?;
        }
        if self.streaming {
            self.io.timeout(CONTROL_TIMEOUT)?;
            self.send(&[7], "停止采集")?;
            self.streaming = false;
        }
        Ok(())
    }

    pub fn shutdown(&mut self) -> Result<()> {
        let off = if self.must_disable {
            self.disable_output()
        } else {
            Ok(())
        };
        let stop = self.end();
        off.and(stop)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
pub(crate) mod tests;
