//! Six-byte session records. Keep short traces in memory, promote long traces
//! to a scratch file, and keep two levels of min/max/sum indexes in RAM.
mod voltage;
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::Mutex,
};
use voltage::power_reader;
pub use voltage::{Samples, VoltageStep};

pub const RATES: [u32; 6] = [1, 10, 100, 1_000, 10_000, 100_000];
pub const NATIVE: u32 = 100_000;
const BLOCK: usize = 512;
const SUPER: usize = BLOCK * 256;
const SPILL: usize = 4_000_000;

#[derive(Debug, Clone, Copy)]
pub struct Stats {
    pub count: usize,
    pub valid: usize,
    pub sum: f64,
    pub sum_uw: f64,
    pub lo: f32,
    pub hi: f32,
}
impl Default for Stats {
    fn default() -> Self {
        Self {
            count: 0,
            valid: 0,
            sum: 0.,
            sum_uw: 0.,
            lo: f32::INFINITY,
            hi: f32::NEG_INFINITY,
        }
    }
}
impl Stats {
    pub fn add(&mut self, v: f32) {
        self.count += 1;
        if v.is_finite() {
            self.valid += 1;
            self.sum += v as f64;
            self.lo = self.lo.min(v);
            self.hi = self.hi.max(v);
        }
    }
    fn merge(&mut self, s: Self) {
        self.count += s.count;
        self.valid += s.valid;
        self.sum += s.sum;
        self.sum_uw += s.sum_uw;
        self.hi = self.hi.max(s.hi);
        self.lo = self.lo.min(s.lo);
    }
    pub fn mean(&self) -> f64 {
        self.sum / self.valid as f64
    }
    pub fn mean_uw(&self) -> f64 {
        self.sum_uw / self.valid as f64
    }
    pub fn mwh(&self, hz: u32) -> f64 {
        self.sum_uw / 3_600_000. / f64::from(hz)
    }
    pub fn mah(&self, hz: u32) -> f64 {
        if self.valid == 0 {
            f64::NAN
        } else {
            self.sum / 3_600_000. / hz as f64
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Bin {
    pub from: usize,
    pub s: Stats,
}

pub struct Trace {
    pub label: String,
    pub hz: u32,
    pub start_ms: f64,
    pub volts: Option<f64>,
    pub levels: Vec<VoltageStep>,
    pub recording: Option<PathBuf>,
    pub note: String,
    pub origin_ms: f64,
    pub trigger: Option<usize>,
    /// Provenance of imported legacy sessions only.
    pub legacy_example: bool,
    pub all: Stats,
    // Records remain byte-identical across load/save even if auxiliary flags are unknown.
    bytes: Vec<u8>,
    file: Option<Mutex<File>>,
    pages: Vec<Stats>,
    groups: Vec<Stats>,
    partial: Stats,
    group: Stats,
}
fn current(bytes: &[u8]) -> f32 {
    f32::from_le_bytes(bytes[..4].try_into().unwrap())
}
impl Trace {
    pub fn new(label: impl Into<String>, hz: u32, start_ms: f64) -> Self {
        Self {
            label: label.into(),
            hz,
            start_ms,
            volts: None,
            levels: Vec::new(),
            recording: None,
            note: String::new(),
            origin_ms: 0.,
            trigger: None,
            legacy_example: false,
            all: Stats::default(),
            bytes: vec![],
            file: None,
            pages: vec![],
            groups: vec![],
            partial: Stats::default(),
            group: Stats::default(),
        }
    }
    pub fn len(&self) -> usize {
        self.all.count
    }
    pub fn full(&self) -> Range<usize> {
        0..self.len()
    }
    pub fn record_to(&mut self, dir: &Path) -> Result<()> {
        ensure!(self.len() == 0, "请在开始记录前设置目录");
        let path = dir.join(format!("BLU-{}-{}Hz.raw", self.start_ms as i64, self.hz));
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .with_context(|| format!("不能创建 {}", path.display()))?;
        self.file = Some(Mutex::new(file));
        self.recording = Some(path);
        Ok(())
    }
    pub fn append(&mut self, values: &[f32]) -> Result<()> {
        let mut block = Vec::with_capacity(6 * values.len());
        for v in values {
            block.extend_from_slice(&v.to_le_bytes());
            block.extend([0x55, 0x55]);
        }
        self.append_bytes(&block)
    }
    pub fn append_bytes(&mut self, b: &[u8]) -> Result<()> {
        ensure!(b.len().is_multiple_of(6), "样本记录不完整");
        if self.file.is_none() && self.len() + b.len() / 6 > SPILL {
            let mut f = tempfile::tempfile().context("临时文件创建失败")?;
            f.write_all(&self.bytes)?;
            self.file = Some(Mutex::new(f));
            self.bytes = Vec::new();
        }
        if let Some(lock) = &mut self.file {
            let f = lock.get_mut().unwrap();
            f.seek(SeekFrom::Start((self.all.count * 6) as u64))?;
            f.write_all(b).context("记录写入失败，请检查磁盘空间")?;
        } else {
            self.bytes.extend_from_slice(b);
        }
        let mut power = power_reader(&self.levels, self.len());
        for frame in b.chunks_exact(6) {
            let v = current(frame);
            self.all.add(v);
            self.partial.add(v);
            let uw = power(v);
            self.all.sum_uw += uw;
            self.partial.sum_uw += uw;
            if self.partial.count == BLOCK {
                self.group.merge(self.partial);
                self.pages.push(std::mem::take(&mut self.partial));
                if self.group.count == SUPER {
                    self.groups.push(std::mem::take(&mut self.group));
                }
            }
        }
        Ok(())
    }
    pub fn sync(&self) -> Result<()> {
        if let Some(f) = &self.file {
            f.lock().unwrap().sync_data()?;
        }
        Ok(())
    }
    pub fn visit(&self, range: Range<usize>, mut f: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        ensure!(
            range.start <= range.end && range.end <= self.len(),
            "样本范围越界"
        );
        if range.is_empty() {
            return Ok(());
        }
        if let Some(file) = &self.file {
            let mut pos = range.start;
            let mut buf = vec![0_u8; 6 * range.len().min(65536)];
            while pos < range.end {
                let n = buf.len().min((range.end - pos) * 6);
                {
                    let mut file = file.lock().unwrap();
                    file.seek(SeekFrom::Start((pos * 6) as u64))?;
                    file.read_exact(&mut buf[..n])?;
                }
                f(&buf[..n])?;
                pos += n / 6;
            }
        } else {
            for b in self.bytes[6 * range.start..6 * range.end].chunks(6 * 65536) {
                f(b)?;
            }
        }
        Ok(())
    }
    pub fn at(&self, i: usize) -> Result<f32> {
        let mut v = f32::NAN;
        self.visit(i..i + 1, |b| {
            v = current(b);
            Ok(())
        })?;
        Ok(v)
    }
    pub fn measurements(&self, r: Range<usize>, manual_volts: f64) -> Result<Stats> {
        let mut stats = self.stats(r)?;
        if self.levels.is_empty() {
            stats.sum_uw = stats.sum * manual_volts;
        }
        Ok(stats)
    }
    pub fn stats(&self, r: Range<usize>) -> Result<Stats> {
        if r == self.full() {
            return Ok(self.all);
        }
        ensure!(r.start <= r.end && r.end <= self.len(), "统计范围越界");
        let mut s = Stats::default();
        let mut i = r.start;
        while i < r.end {
            let left = r.end - i;
            if i.is_multiple_of(SUPER) && left >= SUPER {
                s.merge(self.groups[i / SUPER]);
                i += SUPER;
            } else if i.is_multiple_of(BLOCK) && left >= BLOCK {
                s.merge(self.pages[i / BLOCK]);
                i += BLOCK;
            } else {
                let end = (i + BLOCK - i % BLOCK).min(r.end);
                let mut power = power_reader(&self.levels, i);
                self.visit(i..end, |b| {
                    for rec in b.chunks_exact(6) {
                        let ua = current(rec);
                        s.add(ua);
                        s.sum_uw += power(ua);
                    }
                    Ok(())
                })?;
                i = end;
            }
        }
        Ok(s)
    }
    pub fn bins(&self, r: Range<usize>, pixels: usize) -> Result<Vec<Bin>> {
        if r.is_empty() {
            return Ok(vec![]);
        }
        let step = r.len().div_ceil(pixels.max(1));
        let mut result = Vec::with_capacity(r.len().div_ceil(step) + 1);
        if step < BLOCK {
            let mut i = r.start;
            let mut s = Stats::default();
            let mut power = power_reader(&self.levels, r.start);
            self.visit(r.clone(), |b| {
                for rec in b.chunks_exact(6) {
                    let ua = current(rec);
                    s.add(ua);
                    s.sum_uw += power(ua);
                    if s.count == step {
                        result.push(Bin { from: i, s });
                        i += step;
                        s = Stats::default();
                    }
                }
                Ok(())
            })?;
            if s.count > 0 {
                result.push(Bin { from: i, s })
            }
        } else {
            let stride = step.div_ceil(BLOCK) * BLOCK;
            let mut i = r.start;
            while i < r.end {
                let end = (i + stride - i % BLOCK).min(r.end);
                result.push(Bin {
                    from: i,
                    s: self.stats(i..end)?,
                });
                i = end;
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_multilevel_ranges_and_spikes() -> Result<()> {
        let mut s = Trace::new("large", 1000, 0.);
        let mut vs = vec![4.0; SUPER * 3 + 13];
        vs[SUPER + 7] = 12345.0;
        vs[28] = f32::NAN;
        s.append(&vs[..321])?;
        s.append(&vs[321..])?;
        assert_eq!(s.all.valid, vs.len() - 1);
        for r in [
            25..549,
            11..SUPER * 3 + 8,
            BLOCK..SUPER + 50,
            0..SUPER * 2,
            28..29,
        ] {
            let stats = s.stats(r.clone())?;
            let sum: f64 = vs[r.clone()]
                .iter()
                .filter(|x| x.is_finite())
                .map(|&x| x as f64)
                .sum();
            assert_eq!(stats.sum, sum);
            let bins = s.bins(r.clone(), 31)?;
            assert_eq!(bins.iter().map(|b| b.s.count).sum::<usize>(), r.len());
            assert_eq!(bins.iter().map(|b| b.s.sum).sum::<f64>(), sum);
        }
        assert!(s.bins(s.full(), 9)?.iter().any(|b| b.s.hi == 12345.));
        Ok(())
    }
    #[test]
    fn disk_read_while_recording() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut s = Trace::new("disk", 1000, 0.);
        s.record_to(d.path())?;
        s.append(&[1000., f32::NAN, 1000.])?;
        assert_eq!(s.at(0)?, 1000.);
        s.append(&[3000.])?;
        s.sync()?;
        assert_eq!(s.at(3)?, 3000.);
        assert_eq!(s.all.mean(), 5000. / 3.);
        assert!((s.all.mah(1000) - 5000. / 3.6e9).abs() < 1e-14);
        assert_eq!(std::fs::metadata(s.recording.unwrap())?.len(), 24);
        Ok(())
    }
}
