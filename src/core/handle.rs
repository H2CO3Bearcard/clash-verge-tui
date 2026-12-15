//! 对应 clash-verge-rev 的 `core/handle.rs`。
//!
//! 上游的 `Handle` 包着 Tauri 的 `AppHandle`；这里只保留后端逻辑真正用到的三样：
//! mihomo API 客户端、通知出口和退出标记。

pub use super::notify::NoticeStatus;
use super::notify::{self, Refresh};
use crate::utils::dirs;
use mihomo_api::Mihomo;
use std::sync::{
    LazyLock,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub struct Handle {
    is_exiting: AtomicBool,
}

static HANDLE: Handle = Handle {
    is_exiting: AtomicBool::new(false),
};

#[allow(clippy::expect_used, reason = "the client cannot be built without a socket path")]
static MIHOMO: LazyLock<Mihomo> = LazyLock::new(|| {
    let socket = dirs::sidecar_ipc_path()
        .ok()
        .and_then(|path| path.to_str().map(str::to_owned))
        .unwrap_or_else(|| String::from("verge-mihomo.sock"));
    Mihomo::local_socket(socket).expect("failed to build the mihomo client")
});

impl Handle {
    pub fn global() -> &'static Self {
        &HANDLE
    }

    pub fn mihomo() -> &'static Mihomo {
        &MIHOMO
    }

    pub fn notice(status: NoticeStatus, message: impl Into<String>) {
        notify::notice(status, message);
    }

    pub fn refresh_clash() {
        notify::announce(Refresh::Clash);
    }

    pub fn refresh_verge() {
        notify::announce(Refresh::Verge);
    }

    pub fn is_exiting(&self) -> bool {
        self.is_exiting.load(Ordering::Acquire)
    }

    pub fn set_is_exiting(&self) {
        self.is_exiting.store(true, Ordering::Release);
    }
}
