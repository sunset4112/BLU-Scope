use crate::trace::{NATIVE, Samples};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const MIN_OUTPUT_MV: u32 = 500;
pub const MAX_OUTPUT_MV: u32 = 5_100;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub hz: u32,
    pub volts: f64,
    pub output_mv: u32,
    pub scope: bool,
    pub falling: bool,
    pub repeat: bool,
    pub level_ua: f32,
    pub length_ms: u32,
    pub pre_percent: u32,
    pub limit_s: u32,
    pub filter: bool,
    pub clip_negative: bool,
    pub gains: [f64; 6],
    pub reserve_mib: u64,
    pub log_axis: bool,
    pub show_mini: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            hz: 100_000,
            volts: 3.3,
            output_mv: 3300,
            scope: false,
            falling: false,
            repeat: false,
            level_ua: 5000.,
            length_ms: 200,
            pre_percent: 25,
            limit_s: 0,
            filter: false,
            clip_negative: true,
            gains: [1.; 6],
            reserve_mib: 1024,
            log_axis: false,
            show_mini: true,
        }
    }
}
impl Settings {
    pub fn validate(&mut self) {
        if !crate::trace::RATES.contains(&self.hz) {
            self.hz = NATIVE;
        }
        self.volts = self.volts.clamp(0.001, 1000.);
        self.output_mv = self.output_mv.clamp(MIN_OUTPUT_MV, MAX_OUTPUT_MV);
        self.level_ua = self.level_ua.clamp(-1e9, 1e9);
        self.length_ms = self.length_ms.clamp(1, 10_000);
        self.pre_percent = self.pre_percent.min(95);
        self.limit_s = self.limit_s.min(604800);
        self.reserve_mib = self.reserve_mib.clamp(64, 65536);
        for g in &mut self.gains {
            *g = g.clamp(0.01, 100.);
        }
    }
    pub fn sample_rate(&self) -> u32 {
        if self.scope { NATIVE } else { self.hz }
    }
    pub fn pre_samples(&self) -> usize {
        (self.length_ms * self.pre_percent) as usize
    }
}

#[derive(Clone)]
pub struct Calibration {
    r: [f64; 6],
    offset: [f64; 6],
    mult: f64,
    pub vdd: Option<u32>,
    pub provided: usize,
}
impl Default for Calibration {
    fn default() -> Self {
        Self {
            r: [1031.64, 101.65, 10.15, 0.94, 0.099, 0.009],
            offset: [0.; 6],
            mult: 1.0986328125e-5,
            vdd: None,
            provided: 0,
        }
    }
}
impl Calibration {
    pub fn parse(text: &str) -> Self {
        let mut c = Self::default();
        let mut mask = 0u32;
        for row in text.split(['\r', '\n']) {
            let Some((k, v)) = row.split_once(':') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let Ok(value) = v.trim().parse::<f64>() else {
                continue;
            };
            if !value.is_finite() {
                continue;
            }
            if key == "adc_mult" && value > 0. {
                c.mult = value;
                mask |= 1 << 12
            } else if key == "vdd" && (0.0..=f64::from(MAX_OUTPUT_MV)).contains(&value) {
                c.vdd = Some(value.round() as u32)
            } else if let Some(n) = key
                .strip_prefix('r')
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&i| i < 6 && value > 0.)
            {
                c.r[n] = value;
                mask |= 1 << n
            } else if let Some(n) = key
                .strip_prefix('o')
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&i| i < 6)
            {
                c.offset[n] = value;
                mask |= 1 << (n + 6)
            }
        }
        c.provided = mask.count_ones() as usize;
        c
    }
}

/// Streaming decoder. A partial word is carried into the next read.
/// Counter jumps are estimates modulo 64, not a reliable count after a long gap.
pub struct Decoder {
    cal: Calibration,
    carry: [u8; 4],
    filled: usize,
    last: Option<u8>,
    prev_range: Option<usize>,
    fast: Option<f64>,
    slow: Option<f64>,
    settle: u8,
    pub gaps: u64,
    pub duplicates: u64,
}
impl Decoder {
    pub fn new(cal: Calibration) -> Self {
        Self {
            cal,
            carry: [0; 4],
            filled: 0,
            last: None,
            prev_range: None,
            fast: None,
            slow: None,
            settle: 0,
            gaps: 0,
            duplicates: 0,
        }
    }
    pub fn feed(&mut self, chunk: &[u8], cfg: &Settings, out: &mut Vec<f32>) {
        for &b in chunk {
            self.carry[self.filled] = b;
            self.filled += 1;
            if self.filled < 4 {
                continue;
            }
            self.filled = 0;
            let word = u32::from_le_bytes(self.carry);
            let seq = ((word >> 18) & 63) as u8;
            if let Some(last) = self.last {
                let delta = seq.wrapping_sub(last) & 63;
                if delta == 0 {
                    self.duplicates += 1;
                    continue;
                }
                if delta > 1 {
                    self.gaps += u64::from(delta - 1);
                    out.resize(out.len() + usize::from(delta - 1), f32::NAN);
                    self.prev_range = None;
                    self.fast = None;
                    self.slow = None;
                    self.settle = 0;
                }
            }
            self.last = Some(seq);
            let range = (((word >> 14) & 7) as usize).min(5);
            let adc = ((word & 0x3fff) * 4) as f64;
            let mut x = (adc - self.cal.offset[range]) * self.cal.mult / self.cal.r[range]
                * 1e6
                * cfg.gains[range];
            if cfg.filter {
                // Smooth only during the first samples after a range switch.
                self.fast = Some(self.fast.map_or(x, |v| v + 0.18 * (x - v)));
                self.slow = Some(self.slow.map_or(x, |v| v + 0.06 * (x - v)));
                if self.prev_range.is_some_and(|r| r != range) {
                    self.settle = 3;
                }
                if self.settle > 0 {
                    x = if range == 5 {
                        self.slow.unwrap()
                    } else {
                        self.fast.unwrap()
                    };
                    self.settle -= 1;
                }
                self.prev_range = Some(range);
            }
            if cfg.clip_negative {
                x = x.max(0.);
            }
            let v = x as f32;
            out.push(if v.is_finite() { v } else { f32::NAN });
        }
    }
}

pub struct Mean {
    per: u32,
    n: u32,
    sum: f64,
    sum_uw: f64,
    last_mv: u32,
    mixed: bool,
}
impl Mean {
    pub fn new(rate: u32) -> Self {
        Self {
            per: NATIVE / rate,
            n: 0,
            sum: 0.,
            sum_uw: 0.,
            last_mv: 0,
            mixed: false,
        }
    }
    pub fn push(&mut self, ua: f32, mv: u32, out: &mut Samples) {
        if self.per == 1 {
            out.push(ua, mv, None);
            return;
        }
        self.mixed |= self.n != 0 && self.last_mv != mv;
        self.last_mv = mv;
        self.n += 1;
        self.sum += f64::from(ua);
        self.sum_uw += f64::from(ua) * f64::from(mv) / 1000.;
        if self.n == self.per {
            let mean = (self.sum / f64::from(self.per)) as f32;
            let power = (self.mixed && mean.is_finite()).then(|| self.sum_uw / f64::from(self.per));
            out.push(mean, mv, power);
            self.sum = 0.;
            self.sum_uw = 0.;
            self.n = 0;
            self.mixed = false;
        }
    }
}

pub struct Scope {
    prev: f32,
    buf: VecDeque<(f32, u32)>,
    pending: Samples,
    pre: usize,
    total: usize,
}
impl Scope {
    pub fn new(cfg: &Settings) -> Self {
        let pre = cfg.pre_samples();
        Self {
            prev: f32::NAN,
            buf: VecDeque::with_capacity(pre + 1),
            pending: Samples::default(),
            pre,
            total: cfg.length_ms as usize * 100,
        }
    }
    pub fn push(&mut self, v: f32, mv: u32, cfg: &Settings) -> Option<Samples> {
        let edge = if cfg.falling {
            self.prev > cfg.level_ua && v <= cfg.level_ua
        } else {
            self.prev < cfg.level_ua && v >= cfg.level_ua
        };
        self.prev = v;
        if self.pending.values.is_empty() {
            if self.buf.len() == self.pre && edge {
                self.pending.values.reserve(self.total);
                for (ua, voltage) in self.buf.drain(..) {
                    self.pending.push(ua, voltage, None);
                }
            } else {
                if self.pre > 0 {
                    if self.buf.len() == self.pre {
                        self.buf.pop_front();
                    }
                    self.buf.push_back((v, mv));
                }
                return None;
            }
        }
        self.pending.push(v, mv, None);
        if self.pending.values.len() == self.total {
            self.prev = f32::NAN;
            Some(std::mem::take(&mut self.pending))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_has_a_fixed_range_independent_of_calculation_voltage() {
        let mut cfg = Settings::default();
        assert_eq!(cfg.output_mv, 3300);
        for (input, expected) in [
            (0, 500),
            (500, 500),
            (3301, 3301),
            (5100, 5100),
            (5101, 5100),
            (5500, 5100),
        ] {
            cfg.output_mv = input;
            cfg.validate();
            assert_eq!(cfg.output_mv, expected);
            assert_eq!(cfg.volts, 3.3);
        }
    }

    #[test]
    fn old_voltage_caps_are_ignored_and_omitted_when_saving() {
        let mut old: Settings =
            serde_json::from_str(r#"{"cap_mv":1800,"output_mv":1800}"#).unwrap();
        old.validate();
        assert_eq!(old.output_mv, 1800);
        old.output_mv = 5100;
        old.validate();
        assert_eq!(old.output_mv, 5100);
        let json = serde_json::to_string(&old).unwrap();
        assert!(!json.contains("cap_mv"));
        let mut high: Settings =
            serde_json::from_str(r#"{"cap_mv":5500,"output_mv":5500}"#).unwrap();
        high.validate();
        assert_eq!(high.output_mv, 5100);
    }

    #[test]
    fn vdd_reports_accept_the_software_limit() {
        assert_eq!(Calibration::parse("VDD: 5100").vdd, Some(5100));
        assert_eq!(Calibration::parse("VDD: 5101").vdd, None);
        assert_eq!(Calibration::parse("VDD: 0").vdd, Some(0));
    }

    #[test]
    fn split_words_calibration_gaps_and_rollover() {
        let cfg = Settings::default();
        let c = Calibration::parse("R1: 8\r\nO1: 4\nADC_MULT: 0.000001\nVDD: 1800\nr8:0\nEND");
        assert_eq!(c.vdd, Some(1800));
        assert_eq!(c.provided, 3);
        let mut d = Decoder::new(c);
        let mut out = vec![];
        let bytes: Vec<u8> = [62u32, 63, 0, 0, 2]
            .iter()
            .flat_map(|n| ((n << 18) | (1u32 << 14) | 21).to_le_bytes())
            .collect();
        for chunk in bytes.chunks(3) {
            d.feed(chunk, &cfg, &mut out)
        }
        assert_eq!((out.len(), d.gaps, d.duplicates), (5, 1, 1));
        assert_eq!(out[0], 10.);
        assert!(out[3].is_nan());
        assert_eq!(out[4], 10.);
    }
    #[test]
    fn downsampling_retains_unknown_samples() {
        let mut m = Mean::new(10_000);
        let mut out = Samples::default();
        for i in 0..20 {
            m.push(if i == 15 { f32::NAN } else { i as f32 }, 3300, &mut out);
        }
        assert_eq!(out.values[0], 4.5);
        assert!(out.values[1].is_nan());
    }
    #[test]
    fn both_trigger_edges_include_pretrigger() {
        for falling in [false, true] {
            let c = Settings {
                falling,
                length_ms: 1,
                level_ua: 5.,
                pre_percent: 20,
                ..Default::default()
            };
            let mut s = Scope::new(&c);
            let r = (0..160)
                .find_map(|i| {
                    s.push(
                        if (i < 60) ^ falling { 0. } else { 9. },
                        if i < 60 { 1800 } else { 3300 },
                        &c,
                    )
                })
                .unwrap();
            assert_eq!(r.values.len(), 100);
            assert!(r.values[19] != r.values[20]);
            assert_eq!(r.levels.len(), 2);
            assert_eq!((r.levels[0].sample, r.levels[0].mv), (0, 1800));
            assert_eq!((r.levels[1].sample, r.levels[1].mv), (20, 3300));
        }
    }
}
