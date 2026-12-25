//! Read-only validation of a BLU2 package. No device I/O here.
use anyhow::{Result, ensure};
use std::{fs::File, io::Read, path::Path};

fn check(header: &[u8; 512], len: u64, crc: u32) -> Result<String> {
    let u16at = |i: usize| u16::from_le_bytes(header[i..i + 2].try_into().unwrap());
    let u32at = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
    ensure!(
        &header[..4] == b"BLUF" && u16at(4) == 1 && u16at(6) == 512,
        "无法识别 BLUF 包头"
    );
    ensure!(
        crc32fast::hash(&header[..508]) == u32at(508),
        "固件包头 CRC32 不匹配"
    );
    ensure!(
        u32at(8) == 1 && u32at(20) == 0x08010000,
        "设备或加载地址不匹配"
    );
    ensure!(matches!(header[60], 1 | 2), "不支持的固件包类型");
    ensure!(
        len > 0 && len == u32at(92) as u64 && u32at(24) == u32at(92),
        "固件长度不匹配"
    );
    ensure!(crc == u32at(96), "固件数据 CRC32 不匹配");
    Ok(format!(
        "BLU2   ·   版本 0x{:08X}   ·   {} 字节   ·   CRC32 通过",
        u32at(12),
        len
    ))
}
pub fn inspect(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut header = [0; 512];
    f.read_exact(&mut header)?;
    let mut hasher = crc32fast::Hasher::new();
    let mut buf = [0; 32768];
    let mut bytes = 0;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        bytes += n as u64;
    }
    check(&header, bytes, hasher.finalize())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corrupt_files_rejected() {
        assert!(check(&[0; 512], 10, 2).is_err());
        let mut data = [0; 512];
        data[..4].copy_from_slice(b"BLUF");
        assert!(check(&data, 10, 2).is_err());
    }
}
