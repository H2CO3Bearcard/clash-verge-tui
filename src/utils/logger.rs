//! 应用日志。终端被界面占用，所以日志只写文件 `logs/latest.log`，绝不写标准输出。

use crate::utils::dirs;
use anyhow::Result;
use log::{Level, LevelFilter, Log, Metadata, Record};
use parking_lot::Mutex;
use std::{fs::File, io::Write as _};

/// 日志等级，可取 error、warn、info、debug、trace，默认 info。
pub static LEVEL_ENV: &str = "CLASH_VERGE_CLI_LOG";
/// 启动时日志文件超过这个大小就从头写。
const MAX_BYTES: u64 = 4 * 1024 * 1024;

struct FileLogger {
    file: Mutex<File>,
    level: LevelFilter,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        // 依赖库的调试输出量很大，只有本应用的日志跟随设定的等级。
        if metadata.target() == "app" || metadata.target().starts_with("clash_verge_cli") {
            metadata.level() <= self.level
        } else {
            metadata.level() <= Level::Warn
        }
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let _ = writeln!(self.file.lock(), "{time} {:<5} {}", record.level(), record.args());
    }

    fn flush(&self) {
        let _ = self.file.lock().flush();
    }
}

pub fn init() -> Result<()> {
    let path = dirs::app_latest_log()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let oversized = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_BYTES);
    let file = File::options()
        .create(true)
        .append(!oversized)
        .write(true)
        .truncate(oversized)
        .open(&path)?;
    let level = std::env::var(LEVEL_ENV)
        .ok()
        .and_then(|level| level.parse().ok())
        .unwrap_or(LevelFilter::Info);
    log::set_boxed_logger(Box::new(FileLogger {
        file: Mutex::new(file),
        level,
    }))?;
    log::set_max_level(level.max(LevelFilter::Warn));
    Ok(())
}
