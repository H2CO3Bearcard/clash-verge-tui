//! 流量、速度、时间的显示格式。
//!
//! 流量换算沿用 clash-verge-rev `src/utils/parse-traffic.ts`：按 1024 进位，保留三位有效数字。

use chrono::{Local, TimeZone as _};
use std::time::Duration;

const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];

pub fn traffic_parts(bytes: u64) -> (String, &'static str) {
    let mut exponent = 0;
    let mut value = bytes as f64;
    while value >= 1024.0 && exponent < UNITS.len() - 1 {
        value /= 1024.0;
        exponent += 1;
    }
    let text = if value >= 99.95 || exponent == 0 {
        format!("{value:.0}")
    } else if value >= 9.995 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    };
    (text, UNITS[exponent])
}

pub fn traffic(bytes: u64) -> String {
    let (value, unit) = traffic_parts(bytes);
    format!("{value} {unit}")
}

pub fn speed(bytes_per_second: u64) -> String {
    let (value, unit) = traffic_parts(bytes_per_second);
    format!("{value} {unit}/s")
}

pub fn uptime(duration: Duration) -> String {
    let total = duration.as_secs();
    let (days, hours, minutes, seconds) = (total / 86400, total / 3600 % 24, total / 60 % 60, total % 60);
    if days > 0 {
        format!("{days} 天 {hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    }
}

/// Unix 秒时间戳转成本地时间；0 或无法表示的时间返回 `None`。
pub fn datetime(timestamp: i64) -> Option<String> {
    if timestamp <= 0 {
        return None;
    }
    Local
        .timestamp_opt(timestamp, 0)
        .single()
        .map(|time| time.format("%Y-%m-%d %H:%M").to_string())
}

pub fn date(timestamp: i64) -> Option<String> {
    if timestamp <= 0 {
        return None;
    }
    Local
        .timestamp_opt(timestamp, 0)
        .single()
        .map(|time| time.format("%Y-%m-%d").to_string())
}

/// “3 分钟前”这样的相对时间。
pub fn from_now(timestamp: i64) -> Option<String> {
    if timestamp <= 0 {
        return None;
    }
    let elapsed = Local::now().timestamp().saturating_sub(timestamp).max(0);
    Some(elapsed_text(elapsed as u64))
}

pub fn elapsed_text(seconds: u64) -> String {
    match seconds {
        0..60 => "刚刚".to_owned(),
        60..3600 => format!("{} 分钟前", seconds / 60),
        3600..86400 => format!("{} 小时前", seconds / 3600),
        _ => format!("{} 天前", seconds / 86400),
    }
}

/// 解析内核返回的 RFC 3339 时间，得到距今的秒数。
pub fn seconds_since(rfc3339: &str) -> Option<u64> {
    let time = chrono::DateTime::parse_from_rfc3339(rfc3339).ok()?;
    let elapsed = Local::now().timestamp().saturating_sub(time.timestamp());
    Some(u64::try_from(elapsed).unwrap_or(0))
}

/// `45s`、`12m`、`3h`、`2d` 这样的短时长。
pub fn duration_short(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_keeps_three_significant_digits() {
        assert_eq!(traffic(0), "0 B");
        assert_eq!(traffic(1023), "1023 B");
        assert_eq!(traffic(1024), "1.00 KB");
        assert_eq!(traffic(1536), "1.50 KB");
        assert_eq!(traffic(15 * 1024 * 1024), "15.0 MB");
        assert_eq!(traffic(150 * 1024 * 1024), "150 MB");
        assert_eq!(traffic(1023 * 1024 * 1024), "1023 MB");
        assert_eq!(speed(2 * 1024 * 1024 * 1024), "2.00 GB/s");
    }

    #[test]
    fn uptime_shows_days_only_when_needed() {
        assert_eq!(uptime(Duration::from_secs(3661)), "01:01:01");
        assert_eq!(uptime(Duration::from_secs(90061)), "1 天 01:01:01");
    }

    #[test]
    fn elapsed_text_picks_the_largest_unit() {
        assert_eq!(elapsed_text(5), "刚刚");
        assert_eq!(elapsed_text(125), "2 分钟前");
        assert_eq!(elapsed_text(7300), "2 小时前");
        assert_eq!(elapsed_text(200_000), "2 天前");
    }
}
