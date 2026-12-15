//! 订阅自动更新。
//!
//! 调度规则沿用 clash-verge-rev 的 `SubscriptionSchedule`（`core/timer.rs` 用的同一份）：
//! 设置了更新间隔并允许自动更新的订阅，在“上次更新时间 + 间隔”到期后更新一次。
//! 上游用延时队列逐个排期；这里每分钟检查一次到期的订阅，精度足够，也不需要额外的依赖。

use crate::{config::Config, process::AsyncHandler};
use clash_verge_logging::{Type, logging};
use clash_verge_profile::SubscriptionSchedule;
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::Notify;

const CHECK_INTERVAL: Duration = Duration::from_secs(60);

static WAKE: LazyLock<Arc<Notify>> = LazyLock::new(|| Arc::new(Notify::new()));
static STARTED: OnceLock<()> = OnceLock::new();
/// 每个订阅下一次允许尝试的时间。更新失败时 `updated` 不变，靠它避免每分钟重试。
static NEXT_ATTEMPT: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// 启动后台检查任务。重复调用没有效果。
pub fn start() {
    if STARTED.set(()).is_err() {
        return;
    }
    AsyncHandler::spawn(|| async {
        let mut initializing = true;
        loop {
            run_due_updates(initializing).await;
            initializing = false;
            tokio::select! {
                () = tokio::time::sleep(CHECK_INTERVAL) => {}
                () = WAKE.notified() => {}
            }
        }
    });
}

/// 订阅列表或更新间隔变化后调用，立刻重新检查。
pub fn refresh() {
    NEXT_ATTEMPT.lock().clear();
    WAKE.notify_one();
}

/// 已到更新时间的远程订阅：uid 和更新间隔（分钟）。
pub(crate) async fn due_profiles(initializing: bool) -> Vec<(String, u64)> {
    let profiles = Config::profiles().await.data_arc();
    let now = chrono::Local::now().timestamp();
    let attempts = NEXT_ATTEMPT.lock();
    profiles
        .items
        .iter()
        .flatten()
        .filter(|item| item.itype.as_deref() == Some("remote"))
        .filter_map(|item| {
            let uid = item.uid.as_ref()?.to_string();
            let schedule = SubscriptionSchedule::for_profile(item, initializing, now)?;
            let allowed = attempts.get(&uid).is_none_or(|next| Instant::now() >= *next);
            (schedule.first_delay.is_zero() && allowed).then_some((uid, schedule.interval_minutes))
        })
        .collect()
}

async fn run_due_updates(initializing: bool) {
    if crate::core::handle::Handle::global().is_exiting() {
        return;
    }
    for (uid, interval_minutes) in due_profiles(initializing).await {
        NEXT_ATTEMPT.lock().insert(
            uid.clone(),
            Instant::now() + SubscriptionSchedule::interval_duration(interval_minutes),
        );
        logging!(info, Type::Timer, "Running timer task for profile: {uid}");
        match super::subscription::update_profile(&uid, None, false).await {
            Ok(()) => logging!(debug, Type::Timer, "Timer task completed successfully for uid: {uid}"),
            Err(error) => logging!(error, Type::Timer, "Failed to update profile uid {uid}: {error}"),
        }
        crate::core::notify::announce(crate::core::notify::Refresh::Profiles);
    }
}

/// 界面上显示的下次更新时间（Unix 秒）。
pub fn next_update_time(item: &crate::config::PrfItem) -> Option<i64> {
    let option = item.option.as_ref()?;
    let interval = option.update_interval.filter(|interval| *interval > 0)?;
    if !option.allow_auto_update.unwrap_or(true) {
        return None;
    }
    SubscriptionSchedule::reported_deadline(interval, item.updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{PrfItem, PrfOption};

    #[test]
    fn next_update_is_reported_only_for_scheduled_profiles() {
        let scheduled = PrfItem {
            updated: Some(1_700_000_000),
            option: Some(PrfOption {
                update_interval: Some(60),
                ..PrfOption::default()
            }),
            ..PrfItem::default()
        };
        assert_eq!(next_update_time(&scheduled), Some(1_700_003_600));

        let disabled = PrfItem {
            option: Some(PrfOption {
                update_interval: Some(60),
                allow_auto_update: Some(false),
                ..PrfOption::default()
            }),
            ..scheduled.clone()
        };
        assert_eq!(next_update_time(&disabled), None);
        assert_eq!(next_update_time(&PrfItem::default()), None);
    }
}
