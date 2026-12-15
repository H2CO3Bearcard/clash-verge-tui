//! 内核管理器。移植自 clash-verge-rev `src-tauri/src/core/manager`。
//!
//! 上游可以通过系统服务或 sidecar 两种方式运行内核；终端版只保留 sidecar，
//! 以当前用户身份直接启动 mihomo。配置更新、校验和回滚的流程与上游相同。

mod config;
mod lifecycle;
pub use lifecycle::CoreMissing;

use anyhow::Result;
use clash_verge_logging::{LogRing, Type, logging};
use std::{
    fmt,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Instant, SystemTime},
};

use crate::singleton;

pub(crate) static CLASH_LOGGER: LazyLock<Arc<LogRing>> = LazyLock::new(|| Arc::new(LogRing::new()));

tokio::task_local! {
    static PROFILE_SELECTIONS_PENDING_COMMIT: bool;
}

const CORE_READINESS_ACTIVE_BIT: u64 = 1;
const CORE_READINESS_GENERATION_STEP: u64 = 1 << 1;

const fn next_active_core_readiness_state(state: u64) -> u64 {
    (state.wrapping_add(CORE_READINESS_GENERATION_STEP) & !CORE_READINESS_ACTIVE_BIT) | CORE_READINESS_ACTIVE_BIT
}

const fn inactive_core_readiness_state(state: u64) -> u64 {
    state.wrapping_add(CORE_READINESS_GENERATION_STEP) & !CORE_READINESS_ACTIVE_BIT
}

const fn active_core_readiness_generation(state: u64) -> Option<u64> {
    if state & CORE_READINESS_ACTIVE_BIT != 0 {
        Some(state)
    } else {
        None
    }
}

fn claim_core_readiness_generation(state: &AtomicU64, captured_generation: u64) -> bool {
    state
        .compare_exchange(
            captured_generation,
            inactive_core_readiness_state(captured_generation),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunningMode {
    Sidecar,
    NotRunning,
}

impl fmt::Display for RunningMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sidecar => write!(f, "Sidecar"),
            Self::NotRunning => write!(f, "NotRunning"),
        }
    }
}

/// Why the Core is not running, kept until a Core starts again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoreFailure {
    StartFailed(String),
    Exited(String),
}

impl fmt::Display for CoreFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StartFailed(detail) | Self::Exited(detail) => write!(f, "{detail}"),
        }
    }
}

#[derive(Debug)]
pub struct CoreManager {
    running_mode: parking_lot::Mutex<RunningMode>,
    started_at: parking_lot::Mutex<Option<SystemTime>>,
    sidecar: parking_lot::Mutex<lifecycle::SidecarSession>,
    last_update: parking_lot::Mutex<Option<Instant>>,
    config_update_in_progress: AtomicBool,
    core_readiness_state: AtomicU64,
    startup_error: parking_lot::Mutex<Option<CoreFailure>>,
    // 串行化 start/stop/restart。
    // 锁序固定为 config_update_in_progress → lifecycle_lock。
    pub(crate) lifecycle_lock: tokio::sync::Mutex<()>,
}

impl Default for CoreManager {
    fn default() -> Self {
        Self {
            running_mode: parking_lot::Mutex::new(RunningMode::NotRunning),
            started_at: parking_lot::Mutex::new(None),
            sidecar: parking_lot::Mutex::default(),
            last_update: parking_lot::Mutex::new(None),
            config_update_in_progress: AtomicBool::new(false),
            core_readiness_state: AtomicU64::new(0),
            startup_error: parking_lot::Mutex::new(None),
            lifecycle_lock: tokio::sync::Mutex::new(()),
        }
    }
}

impl CoreManager {
    fn new() -> Self {
        Self::default()
    }

    pub fn get_running_mode(&self) -> RunningMode {
        *self.running_mode.lock()
    }

    pub fn is_running(&self) -> bool {
        !matches!(self.get_running_mode(), RunningMode::NotRunning)
    }

    /// 内核本次运行了多久；未运行时为 `None`。
    pub fn uptime(&self) -> Option<std::time::Duration> {
        self.started_at
            .lock()
            .map(|started| SystemTime::now().duration_since(started).unwrap_or_default())
    }

    pub(crate) fn record_startup_error(&self, failure: CoreFailure) {
        let mut startup_error = self.startup_error.lock();
        if matches!(self.get_running_mode(), RunningMode::NotRunning) {
            *startup_error = Some(failure);
        }
    }

    pub fn get_startup_error(&self) -> Option<CoreFailure> {
        self.startup_error.lock().clone()
    }

    pub fn get_last_update(&self) -> Option<Instant> {
        *self.last_update.lock()
    }

    /// The Core is now running in `mode`.
    pub fn core_started(&self, mode: RunningMode, started_at: SystemTime) {
        let previous = self.get_running_mode();
        if previous != mode {
            logging!(info, Type::Core, "Core running mode changed: {previous} -> {mode}");
        }
        let mut startup_error = self.startup_error.lock();
        *self.running_mode.lock() = mode;
        *self.started_at.lock() = Some(started_at);
        *startup_error = None;
    }

    /// The Core is no longer running, for any reason.
    pub fn core_stopped(&self) {
        let previous = self.get_running_mode();
        if !matches!(previous, RunningMode::NotRunning) {
            logging!(info, Type::Core, "Core running mode changed: {previous} -> NotRunning");
        }
        self.invalidate_core_readiness();
        *self.running_mode.lock() = RunningMode::NotRunning;
        *self.started_at.lock() = None;
    }

    fn mark_core_ready(&self) -> u64 {
        let mut current = self.core_readiness_state.load(Ordering::Acquire);
        loop {
            let next = next_active_core_readiness_state(current);
            match self
                .core_readiness_state
                .compare_exchange(current, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return next,
                Err(changed) => current = changed,
            }
        }
    }

    pub(crate) fn current_core_readiness_generation(&self) -> Option<u64> {
        active_core_readiness_generation(self.core_readiness_state.load(Ordering::Acquire))
    }

    pub(crate) fn invalidate_core_readiness(&self) {
        let _ = self
            .core_readiness_state
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                active_core_readiness_generation(current).map(inactive_core_readiness_state)
            });
    }

    fn invalidate_core_readiness_if(&self, captured_generation: u64) -> bool {
        claim_core_readiness_generation(&self.core_readiness_state, captured_generation)
    }

    pub fn set_last_update(&self, time: Instant) {
        *self.last_update.lock() = Some(time);
    }

    pub(crate) fn try_start_config_update(&self) -> bool {
        !self.config_update_in_progress.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn finish_config_update(&self) {
        self.config_update_in_progress.store(false, Ordering::Release);
        // The caller may still hold the config write lock that synchronization needs.
        crate::config::Config::request_dns_override_sync();
    }

    /// 应用启动时调用：接管已在运行的内核，否则启动一个新的。
    pub async fn init(&self) -> Result<bool> {
        self.start_core().await?;
        Ok(self.is_running())
    }
}

singleton!(CoreManager, CORE_MANAGER);

#[cfg(test)]
mod startup_error_tests {
    use super::{CoreFailure, CoreManager, RunningMode};
    use std::time::SystemTime;

    #[test]
    fn recovery_invalidates_an_unread_startup_error_even_after_a_later_exit() {
        let manager = CoreManager::default();
        manager.record_startup_error(CoreFailure::StartFailed("startup failed".into()));
        manager.core_started(RunningMode::Sidecar, SystemTime::now());
        manager.core_stopped();
        assert_eq!(manager.get_startup_error(), None);
    }

    #[test]
    fn unresolved_startup_error_survives_repeated_reads() {
        let manager = CoreManager::default();
        let failure = CoreFailure::StartFailed("startup failed".into());
        manager.record_startup_error(failure.clone());
        for _ in 0..2 {
            assert_eq!(manager.get_startup_error().as_ref(), Some(&failure));
        }
    }
}
