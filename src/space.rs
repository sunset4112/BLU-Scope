use anyhow::{Result, ensure};
use std::path::Path;
#[cfg(windows)]
fn available(dir: &Path) -> Result<u64> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            path: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let name: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut bytes = 0u64;
    // SAFETY: name is a live zero-terminated UTF-16 buffer. Win32 makes no
    // retained references, and the optional result arguments can be null.
    let ok =
        unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut bytes, ptr::null_mut(), ptr::null_mut()) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(bytes)
}
#[cfg(unix)]
fn available(dir: &Path) -> Result<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(dir.as_os_str().as_bytes())?;
    let mut info = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the NUL-terminated path and writable structure live through the call.
    if unsafe { libc::statvfs(path.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: a successful statvfs initialized the result structure.
    let info = unsafe { info.assume_init() };
    Ok((info.f_bavail as u64).saturating_mul(info.f_frsize as u64))
}
pub fn reserve(dir: &Path, bytes: u64, margin_mib: u64) -> Result<()> {
    let size = available(dir)?;
    ensure!(
        size.saturating_sub(margin_mib * 1_048_576) > bytes,
        "{} 可用空间不足，需要额外预留 {} MiB",
        dir.display(),
        margin_mib
    );
    Ok(())
}
