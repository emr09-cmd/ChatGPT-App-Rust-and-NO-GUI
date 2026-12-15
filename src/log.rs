//! Tiny append-only log at `%LOCALAPPDATA%\ChatGPTHotkey\log.txt`, for
//! diagnosing window problems. It is trimmed at startup and never uploaded.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    sync::OnceLock,
    time::Instant,
};

use crate::config;

static START: OnceLock<Instant> = OnceLock::new();

pub fn init() {
    START.get_or_init(Instant::now);
    if let Some(path) = config::local_data_dir().map(|d| d.join("log.txt")) {
        if fs::metadata(&path).is_ok_and(|m| m.len() > 100_000) {
            let _ = fs::remove_file(&path);
        }
        write("---- started ----");
    }
}

pub fn write(message: &str) {
    let Some(dir) = config::local_data_dir() else { return };
    let _ = fs::create_dir_all(&dir);
    let seconds = START.get().map_or(0.0, |s| s.elapsed().as_secs_f32());
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(dir.join("log.txt")) {
        let _ = writeln!(file, "[+{seconds:8.2}s] {message}");
    }
}
