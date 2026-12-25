//! Add icon and version information to the Windows GNU build when MinGW is present.
//! No external image assets or runtime resource files are needed.
use std::{env, fs, path::PathBuf, process::Command};

fn icon() -> Vec<u8> {
    const W: u32 = 64;
    let mut out = vec![0, 0, 1, 0, 1, 0, 64, 64, 0, 0, 1, 0, 32, 0];
    for n in [
        40 + W * W * 4 + W * W / 8,
        22,
        40,
        W,
        W * 2,
        0x00200001,
        0,
        W * W * 4,
        0,
        0,
        0,
        0,
    ] {
        out.extend(n.to_le_bytes());
    }
    let points = [
        (0.12, 0.57),
        (0.31, 0.57),
        (0.42, 0.25),
        (0.56, 0.76),
        (0.68, 0.42),
        (0.76, 0.57),
        (0.89, 0.57),
    ];
    for y in (0..W).rev() {
        for x in 0..W {
            let (u, v) = (x as f32 / 63., y as f32 / 63.);
            let d = |x: f32| ((x - 0.5).abs() - 0.31).max(0.);
            let inside = d(u).hypot(d(v)) <= 0.19;
            let on = points.windows(2).any(|p| {
                let (a, b) = p[0];
                let (dx, dy) = (p[1].0 - a, p[1].1 - b);
                let t = (((u - a) * dx + (v - b) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
                (u - a - t * dx).hypot(v - b - t * dy) < 0.032
            });
            out.extend(if !inside {
                [0; 4]
            } else if on {
                [255; 4]
            } else {
                [212, 91, 32, 255]
            });
        }
    }
    out.resize(out.len() + (W * W / 8) as usize, 0);
    out
}
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("TARGET").unwrap() != "x86_64-pc-windows-gnu" {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("scope.ico"), icon()).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    let numeric = version.replace('.', ",");
    fs::write(
        out.join("desktop.rc"),
        format!(
            r#"
1 ICON "scope.ico"
1 VERSIONINFO
FILEVERSION {numeric},0
PRODUCTVERSION {numeric},0
FILEOS 0x40004
FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904B0"
  BEGIN
   VALUE "ProductName", "BLU Scope\0"
   VALUE "ProductVersion", "{version}\0"
   VALUE "FileVersion", "{version}\0"
   VALUE "FileDescription", "BLU Scope - Current Monitor\0"
   VALUE "OriginalFilename", "BLU-Scope.exe\0"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x409,1200
 END
END
"#
        ),
    )
    .unwrap();
    let success = Command::new("windres")
        .current_dir(&out)
        .args(["-i", "desktop.rc", "-O", "coff", "-o", "desktop.o"])
        .status()
        .is_ok_and(|s| s.success());
    if success {
        println!("cargo:rustc-link-arg={}", out.join("desktop.o").display())
    } else {
        println!("cargo:warning=windres unavailable; building without Explorer icon");
    }
}
