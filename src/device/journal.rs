//! Bounded, in-memory diagnostics for the current process. No sample data or serial numbers.
use std::{collections::VecDeque, sync::Mutex};

static ENTRIES: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

pub fn note(port: &str, detail: impl std::fmt::Display) {
    let line = format!(
        "{}   {port}   {detail}",
        chrono::Local::now().format("%H:%M:%S%.3f")
    );
    if let Ok(mut log) = ENTRIES.lock() {
        if log.len() == 120 {
            log.pop_front();
        }
        log.push_back(line);
    }
}

pub fn text() -> String {
    let mut s = format!("BLU Scope  v{}    串口诊断\n", env!("CARGO_PKG_VERSION"));
    if let Ok(log) = ENTRIES.lock() {
        for line in log.iter() {
            s.push_str(line);
            s.push('\n');
        }
    }
    s
}
