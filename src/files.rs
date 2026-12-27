use crate::trace::{Trace, VoltageStep};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Write},
    ops::Range,
    path::Path,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

// Optional BLU Scope extension. Leave the six-byte current samples untouched.
const VOLTAGE_FILE: &str = "rustScope/voltage.json";
const MAX_VOLTAGE_BYTES: u64 = 64 * 1024 * 1024;

// A write only replaces its destination after the encoder has finished successfully.
pub fn atomic(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    write(tmp.as_file_mut())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}
pub fn save(trace: &Trace, path: &Path, r: Range<usize>, volts: f64, csv: bool) -> Result<()> {
    ensure!(
        !r.is_empty() && r.end <= trace.len(),
        "请先选择有效的数据范围"
    );
    atomic(path, |file| {
        if csv {
            let mut w = csv::WriterBuilder::new().from_writer(file);
            w.write_record(["Timestamp(ms)", "Current(uA)"])?;
            let mut i = r.start;
            trace.visit(r, |b| {
                for rec in b.chunks_exact(6) {
                    let val = f32::from_le_bytes(rec[..4].try_into().unwrap());
                    w.serialize((trace.origin_ms + (i as f64 * 1000.) / trace.hz as f64, val))?;
                    i += 1;
                }
                Ok(())
            })?;
            w.flush()?;
        } else {
            let mut w = ZipWriter::new(BufWriter::new(file));
            let opt = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            w.start_file("metadata.json", opt)?;
            let t0 = 1000. * r.start as f64 / trace.hz as f64;
            let volts = trace
                .voltage_at(r.end - 1)
                .map(VoltageStep::volts)
                .unwrap_or(volts);
            serde_json::to_writer(
                &mut w,
                &json!({
                    "formatVersion":2,
                    "metadata":{"samplesPerSecond":trace.hz,"startSystemTime":trace.start_ms+t0},
                    "rustScope":{"referenceV":volts,"originMs":trace.origin_ms+t0,"simulated":trace.legacy_example,
                        "trigger":trace.trigger.filter(|i|r.contains(i)).map(|i|i-r.start)}
                }),
            )?;
            if !trace.levels.is_empty() {
                let levels = trace.voltage_range(r.clone());
                VoltageStep::validate(&levels, r.len())?;
                let data = serde_json::to_vec(&levels)?;
                ensure!(data.len() as u64 <= MAX_VOLTAGE_BYTES, "分段电压记录过大");
                w.start_file(VOLTAGE_FILE, opt)?;
                w.write_all(&data)?;
            }
            // minimap.raw is an optional derived cache. Rebuild from the samples on open.
            w.start_file(
                "session.raw",
                opt.large_file(r.len() as u64 * 6 >= 0xffff0000),
            )?;
            trace.visit(r, |b| {
                w.write_all(b)?;
                Ok(())
            })?;
            w.finish()?.flush()?;
        }
        Ok(())
    })
}

fn read_frames(mut src: impl Read, t: &mut Trace, bytes: u64) -> Result<()> {
    ensure!(
        bytes >= 6 && bytes.is_multiple_of(6),
        "session.raw 长度应为 6 的正整数倍"
    );
    if bytes > 24_000_000 {
        crate::space::reserve(&std::env::temp_dir(), bytes, 256)?;
    }
    let mut buf = vec![0u8; 6 * 65536];
    let mut remain = bytes;
    while remain > 0 {
        let n = remain.min(buf.len() as u64) as usize;
        src.read_exact(&mut buf[..n]).context("原始记录提前结束")?;
        t.append_bytes(&buf[..n])?;
        remain -= n as u64;
    }
    // This extra read also lets zip verify the entry's CRC at EOF.
    ensure!(src.read(&mut buf[..1])? == 0, "原始记录长度与目录不符");
    Ok(())
}
fn load_zip(file: File, name: String) -> Result<Trace> {
    let mut z = ZipArchive::new(BufReader::new(file)).context("无法读取 BLU2 容器")?;
    let mut meta = String::new();
    z.by_name("metadata.json")
        .context("会话缺少 metadata.json")?
        .take(1_048_577)
        .read_to_string(&mut meta)?;
    ensure!(meta.len() <= 1_048_576, "会话元数据过大");
    let val: serde_json::Value = serde_json::from_str(meta.trim_start_matches('\u{feff}'))?;
    if let Some(version) = val["formatVersion"].as_u64() {
        ensure!(version == 2, "暂不支持 BLU2 格式版本 {version}");
    }
    let m = &val["metadata"];
    let hz = m["samplesPerSecond"].as_f64().context("缺少采样率")?;
    ensure!(
        (1.0..=10_000_000.).contains(&hz) && hz.fract() == 0.,
        "不支持的采样率"
    );
    let mut t = Trace::new(name, hz as u32, m["startSystemTime"].as_f64().unwrap_or(0.));
    let ext = &val["rustScope"];
    t.volts = ext["referenceV"]
        .as_f64()
        .filter(|v| (0.001..=1000.).contains(v));
    t.origin_ms = ext["originMs"].as_f64().unwrap_or(0.);
    t.legacy_example = ext["simulated"].as_bool().unwrap_or(false);
    match z.by_name(VOLTAGE_FILE) {
        Err(zip::result::ZipError::FileNotFound) => {}
        Err(error) => return Err(error.into()),
        Ok(levels) => {
            ensure!(levels.size() <= MAX_VOLTAGE_BYTES, "分段电压记录过大");
            t.levels = serde_json::from_reader(BufReader::new(levels.take(MAX_VOLTAGE_BYTES + 1)))?;
            ensure!(!t.levels.is_empty(), "缺少分段电压记录");
        }
    }
    let raw = z.by_name("session.raw").context("会话缺少 session.raw")?;
    let bytes = raw.size();
    if !t.levels.is_empty() {
        VoltageStep::validate(&t.levels, usize::try_from(bytes / 6)?)?;
        t.volts = t.levels.last().copied().map(VoltageStep::volts);
    }
    read_frames(raw, &mut t, bytes)?;
    t.trigger = ext["trigger"]
        .as_u64()
        .map(|k| k as usize)
        .filter(|&i| i < t.len());
    if t.volts.is_none() {
        t.note = "原记录未提供电压，请核对功率计算电压".into()
    }
    Ok(t)
}
fn load_csv(file: File, name: String, fallback: u32) -> Result<Trace> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(file);
    let hdr: Vec<_> = reader
        .headers()?
        .iter()
        .map(|h| {
            h.trim_start_matches('\u{feff}')
                .to_ascii_lowercase()
                .replace(['µ', 'μ'], "u")
                .replace(' ', "")
        })
        .collect();
    let yi = hdr
        .iter()
        .position(|s| {
            matches!(
                s.as_str(),
                "current(ua)"
                    | "current(μa)"
                    | "current(ma)"
                    | "current(a)"
                    | "电流(ua)"
                    | "ua"
                    | "current_ua"
            )
        })
        .context("找不到 Current(uA)、Current(mA) 或 Current(A) 列")?;
    let coeff = match hdr[yi].as_str() {
        "current(ma)" => 1000.,
        "current(a)" => 1_000_000.,
        _ => 1.,
    };
    let xi = hdr.iter().position(|s| {
        matches!(
            s.as_str(),
            "timestamp(ms)" | "time(ms)" | "timestamp_ms" | "时间戳(ms)" | "time(s)"
        )
    });
    ensure!(
        xi.is_some() || hdr.len() == 1,
        "无法识别时间列，请使用 Timestamp(ms)"
    );
    let mut trace = Trace::new(name, fallback, 0.);
    let mut batch = Vec::with_capacity(65536);
    let mut last = 0.;
    let mut max_dev = 0.0f64;
    for (i, row) in reader.records().enumerate() {
        let row = row?;
        if let Some(x) = xi {
            let ts = row[x]
                .parse::<f64>()
                .with_context(|| format!("第 {} 行时间错误", i + 2))?
                * if hdr[x] == "time(s)" { 1000. } else { 1. };
            ensure!(
                ts.is_finite() && (i == 0 || ts > last),
                "第 {} 行时间未递增",
                i + 2
            );
            if i == 0 {
                trace.origin_ms = ts;
            }
            if i == 1 {
                let hz = (1000. / (ts - last)).round();
                ensure!((1.0..=10_000_000.).contains(&hz), "CSV 时间间隔不受支持");
                trace.hz = hz as u32;
            }
            if i > 0 {
                max_dev =
                    max_dev.max((ts - trace.origin_ms - i as f64 * 1000. / trace.hz as f64).abs());
            }
            last = ts;
        }
        let value = if row[yi].is_empty() {
            f32::NAN
        } else {
            row[yi]
                .parse::<f32>()
                .with_context(|| format!("第 {} 行电流错误", i + 2))?
                * coeff
        };
        ensure!(!value.is_infinite(), "第 {} 行电流数值过大", i + 2);
        batch.push(value);
        if batch.len() == 65536 {
            trace.append(&batch)?;
            batch.clear();
        }
    }
    trace.append(&batch)?;
    ensure!(trace.len() > 0, "没有 CSV 样本");
    ensure!(
        max_dev <= 0.0011 + 1e-5 * 1000. / trace.hz as f64,
        "CSV 时间间隔不均匀，无法按固定采样率还原"
    );
    trace.note = if xi.is_none() || trace.len() == 1 {
        format!("时间信息不足，按 {fallback} Sa/s 导入")
    } else {
        "已从时间列推算采样率，请核对功率计算电压".into()
    };
    Ok(trace)
}
pub fn open(path: &Path, hz: u32) -> Result<Trace> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let file = File::open(path)?;
    match path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
        .as_str()
    {
        "blu2" => load_zip(file, name),
        "csv" => load_csv(file, name, hz),
        "raw" => {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let found = stem
                .rsplit('-')
                .next()
                .and_then(|v| v.strip_suffix("Hz"))
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|v| *v > 0 && *v <= 10_000_000);
            let stamp = stem
                .strip_prefix("BLU-demo-")
                .or_else(|| stem.strip_prefix("BLU-"))
                .and_then(|s| s.split('-').next())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let mut t = Trace::new(name, found.unwrap_or(hz), stamp as f64);
            t.legacy_example = stem.starts_with("BLU-demo-");
            let size = file.metadata()?.len();
            let usable = size - size % 6;
            read_frames(file.take(usable), &mut t, usable)?;
            t.note = format!(
                "按 {} Sa/s 读取原始记录，忽略末尾 {} 字节",
                t.hz,
                size - usable
            );
            Ok(t)
        }
        _ => bail!("请选择 .blu2、.csv 或 .raw 文件"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_both_formats() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut s = Trace::new("test", 100_000, 2500.);
        s.append(&[4.5, -1., f32::NAN, 1.25, 0.])?;
        for csv in [false, true] {
            let p = dir.path().join(if csv { "x.csv" } else { "x.blu2" });
            save(&s, &p, 1..4, 3.3, csv)?;
            let b = open(&p, 10)?;
            assert_eq!(b.hz, 100000);
            assert_eq!(b.len(), 3);
            assert!(b.at(1)?.is_nan());
            assert_eq!(b.at(0)?, -1.);
            assert_eq!(b.at(2)?, 1.25);
            assert_eq!(b.origin_ms, 0.01);
            if !csv {
                assert_eq!(b.volts, Some(3.3));
                assert_eq!(b.start_ms, 2500.01);
            }
        }
        Ok(())
    }
    #[test]
    fn reader_preserves_aux_bytes_and_accepts_utf8_bom() -> Result<()> {
        let d = tempfile::tempdir()?;
        let p = d.path().join("session.blu2");
        let mut z = ZipWriter::new(File::create(&p)?);
        let opt = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        z.start_file("metadata.json", opt)?;
        z.write_all(b"\xef\xbb\xbf{\"formatVersion\":2,\"metadata\":{\"samplesPerSecond\":1000,\"startSystemTime\":123}}")?;
        let raw = [0_u8, 0, 128, 63, 0x12, 0x34, 0, 0, 0, 64, 0xdc, 0x45];
        z.start_file("session.raw", opt)?;
        z.write_all(&raw)?;
        z.start_file("minimap.raw", opt)?;
        z.write_all(b"{}")?;
        drop(z.finish()?);
        let s = open(&p, 1)?;
        assert_eq!((s.hz, s.start_ms, s.all.mean()), (1000, 123., 1.5));
        let out = d.path().join("saved.blu2");
        save(&s, &out, s.full(), 1.8, false)?;
        let mut buf = vec![];
        ZipArchive::new(File::open(out)?)?
            .by_name("session.raw")?
            .read_to_end(&mut buf)?;
        assert_eq!(buf, raw);
        Ok(())
    }
    #[test]
    fn rejects_irregular_csv_and_preserves_existing_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let p = dir.path().join("x.csv");
        let txt = "Timestamp(ms),Current(uA)\n0,1\n1,3\n3,4";
        std::fs::write(&p, txt)?;
        assert!(open(&p, 1000).is_err());
        assert!(
            atomic(&p, |f| {
                f.write_all(b"bad")?;
                bail!("abort")
            })
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(p)?, txt);
        Ok(())
    }
}
