//! A voltage change applies to samples decoded after a successful output command.
//! Store only transitions. No voltage is inferred from the current measurement.
use super::Trace;
use crate::signal::{MAX_OUTPUT_MV, MIN_OUTPUT_MV};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct VoltageStep {
    pub sample: usize,
    pub mv: u32,
    // A downsampled interval can span several voltages. Only that interval
    // needs the mean of the individual I*V products instead of mean(I)*V.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_uw: Option<f64>,
}

impl VoltageStep {
    pub fn volts(self) -> f64 {
        f64::from(self.mv) / 1000.
    }
    pub fn validate(steps: &[Self], count: usize) -> Result<()> {
        ensure!(
            steps.first().is_some_and(|step| step.sample == 0)
                && steps.windows(2).all(|p| p[0].sample < p[1].sample)
                && steps.iter().all(|s| s.sample < count
                    && (s.mv == 0 || (MIN_OUTPUT_MV..=MAX_OUTPUT_MV).contains(&s.mv))
                    && s.first_uw
                        .is_none_or(|p| p.is_finite() && p.abs() <= f64::from(f32::MAX) * 5.1)),
            "会话中的分段电压记录无效"
        );
        Ok(())
    }
}

#[derive(Default)]
pub struct Samples {
    pub values: Vec<f32>,
    pub levels: Vec<VoltageStep>,
}

impl Samples {
    pub fn push(&mut self, ua: f32, mv: u32, first_uw: Option<f64>) {
        if self.levels.last().is_none_or(|s| s.mv != mv) || first_uw.is_some() {
            self.levels.push(VoltageStep {
                sample: self.values.len(),
                mv,
                first_uw,
            });
        }
        self.values.push(ua);
    }
}

impl Trace {
    pub fn append_samples(&mut self, samples: Samples) -> Result<()> {
        let start = self.len();
        let previous = self.levels.len();
        for mut step in samples.levels {
            if step.first_uw.is_none() && self.levels.last().is_some_and(|last| last.mv == step.mv)
            {
                continue;
            }
            step.sample += start;
            self.levels.push(step);
        }
        if let Err(error) = self.append(&samples.values) {
            self.levels.truncate(previous);
            return Err(error);
        }
        self.volts = self.levels.last().copied().map(VoltageStep::volts);
        Ok(())
    }

    pub fn voltage_at(&self, index: usize) -> Option<VoltageStep> {
        let i = self.levels.partition_point(|s| s.sample <= index);
        i.checked_sub(1).map(|k| self.levels[k])
    }

    pub fn voltage_range(&self, range: Range<usize>) -> Vec<VoltageStep> {
        let lo = self
            .levels
            .partition_point(|s| s.sample <= range.start)
            .saturating_sub(1);
        let hi = self.levels.partition_point(|s| s.sample < range.end);
        self.levels[lo..hi]
            .iter()
            .map(|s| VoltageStep {
                sample: s.sample.saturating_sub(range.start),
                mv: s.mv,
                first_uw: if s.sample >= range.start {
                    s.first_uw
                } else {
                    None
                },
            })
            .collect()
    }
}

// Seek once per contiguous block, then advance over changes in sample order.
pub(super) fn power_reader(steps: &[VoltageStep], start: usize) -> impl FnMut(f32) -> f64 + '_ {
    let mut i = steps.partition_point(|s| s.sample <= start);
    let mut sample = start;
    move |ua| {
        let index = sample;
        sample += 1;
        if i < steps.len() && steps[i].sample == index {
            i += 1;
        }
        if i == 0 || !ua.is_finite() {
            return 0.;
        }
        let step = steps[i - 1];
        if step.sample == index
            && let Some(uw) = step.first_uw
        {
            return uw;
        }
        f64::from(ua) * step.volts()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{files, signal::Mean};

    #[test]
    fn power_and_energy_use_the_voltage_at_each_sample_and_skip_gaps() -> Result<()> {
        let mut t = Trace::new("voltage", 1, 0.);
        let mut b = Samples::default();
        for (ua, mv) in [
            (1000., 3300),
            (2000., 1800),
            (f32::NAN, 1800),
            (900., 0),
            (500., 5100),
        ] {
            b.push(ua, mv, None);
        }
        t.append_samples(b)?;
        assert_eq!(t.levels.len(), 4);
        let s = t.measurements(t.full(), 9.)?;
        assert_eq!(s.valid, 4);
        assert_eq!(s.mean_uw(), (3300. + 3600. + 2550.) / 4.);
        assert!((s.mwh(t.hz) - 9450. / 3_600_000.).abs() < 1e-14);
        assert_eq!(t.measurements(1..4, 9.)?.mean_uw(), 1800.);
        assert_eq!(t.measurements(3..4, 9.)?.mean_uw(), 0.);
        assert_eq!(t.measurements(0..1, 9.)?.mean_uw(), 3300.);
        Ok(())
    }

    #[test]
    fn averaging_across_voltage_changes_survives_a_blu2_round_trip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("mixed.blu2");
        let mut mean = Mean::new(10_000);
        let mut out = Samples::default();
        // First point contains 5*1 mA at 1 V, then 5*3 mA at 3 V.
        for _ in 0..5 {
            mean.push(1000., 1000, &mut out);
        }
        assert!(out.values.is_empty());
        for _ in 0..15 {
            mean.push(3000., 3000, &mut out);
        }
        for _ in 0..10 {
            mean.push(1000., 0, &mut out);
        }
        assert_eq!(out.values, [2000., 3000., 1000.]);
        let mut t = Trace::new("mixed", 10_000, 0.);
        t.append_samples(out)?;
        assert_eq!(t.stats(0..1)?.mean_uw(), 5000.);
        assert_eq!(t.stats(1..2)?.mean_uw(), 9000.);
        for r in [0..3, 1..3, 0..1, 2..3] {
            files::save(&t, &path, r.clone(), 12., false)?;
            let loaded = files::open(&path, 1)?;
            assert_eq!(loaded.levels, t.voltage_range(r.clone()));
            assert_eq!(
                loaded.stats(loaded.full())?.sum_uw,
                t.stats(r.clone())?.sum_uw
            );
            assert_eq!(
                loaded.volts,
                t.voltage_at(r.end - 1).map(VoltageStep::volts)
            );
        }
        Ok(())
    }

    #[test]
    fn voltage_steps_survive_block_indexes_and_disk_reads() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut t = Trace::new("long", 100_000, 0.);
        t.record_to(dir.path())?;
        for (len, mv) in [(700, 1000), (130_000, 1000), (3000, 3300), (900, 0)] {
            let mut b = Samples::default();
            for _ in 0..len {
                b.push(1000., mv, None);
            }
            t.append_samples(b)?;
        }
        assert_eq!(t.levels.len(), 3);
        for r in [
            0..t.len(),
            0..131_072,
            310..134_123,
            130_698..130_702,
            133_700..134_600,
        ] {
            let expected = r
                .clone()
                .map(|i| match i {
                    0..130_700 => 1000.,
                    130_700..133_700 => 3300.,
                    _ => 0.,
                })
                .sum::<f64>();
            assert_eq!(t.stats(r.clone())?.sum_uw, expected);
            assert_eq!(
                t.bins(r, 700)?.iter().map(|b| b.s.sum_uw).sum::<f64>(),
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn invalid_or_reordered_voltage_steps_are_rejected() {
        let ok = VoltageStep {
            sample: 0,
            mv: 3300,
            first_uw: None,
        };
        assert!(VoltageStep::validate(&[ok], 2).is_ok());
        for bad in [
            VoltageStep { sample: 2, ..ok },
            VoltageStep { mv: 5101, ..ok },
            VoltageStep { mv: 1, ..ok },
            VoltageStep {
                first_uw: Some(f64::NAN),
                ..ok
            },
        ] {
            assert!(VoltageStep::validate(&[bad], 2).is_err());
        }
        assert!(VoltageStep::validate(&[ok, ok], 2).is_err());
        assert!(VoltageStep::validate(&[ok, VoltageStep { sample: 2, ..ok }], 2).is_err());
    }
}
