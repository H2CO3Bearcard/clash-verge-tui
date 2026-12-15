//! 后端到界面的通知通道。
//!
//! 对应 clash-verge-rev 的 `core/notify`：上游通过 Tauri 事件把通知和刷新请求发给前端，
//! 这里换成进程内的 channel，由终端界面消费。

use parking_lot::Mutex;
use std::sync::OnceLock;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// 与上游 `NoticeStatus` 一一对应，去掉了服务模式、TUN、系统代理相关的条目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeStatus {
    SetConfigError,
    CoreExited,
    DnsOverrideAutoDisabled,
    EnhanceDiscardedKeys,
    UpdateWithClashProxy,
    UpdateFailedEvenWithClash,
    UpdateFailed,
    ConfigValidateBootError,
    ConfigValidateError,
    ConfigValidateProcessTerminated,
    ConfigValidateScriptError,
    ConfigValidateScriptSyntaxError,
    ConfigValidateScriptMissingMain,
    ConfigValidateFileNotFound,
    ConfigValidateYamlSyntaxError,
    ConfigValidateYamlReadError,
    ConfigValidateYamlMappingError,
    ConfigValidateMergeSyntaxError,
    ConfigValidateMergeMappingError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    Clash,
    Verge,
    Profiles,
    Proxies,
}

#[derive(Debug, Clone)]
pub enum BackendEvent {
    Notice { status: NoticeStatus, message: String },
    Refresh(Refresh),
}

static SENDER: OnceLock<UnboundedSender<BackendEvent>> = OnceLock::new();
static RECEIVER: Mutex<Option<UnboundedReceiver<BackendEvent>>> = Mutex::new(None);

fn sender() -> &'static UnboundedSender<BackendEvent> {
    SENDER.get_or_init(|| {
        let (sender, receiver) = unbounded_channel();
        *RECEIVER.lock() = Some(receiver);
        sender
    })
}

/// 界面启动时取走接收端；只能取一次。
pub fn take_receiver() -> Option<UnboundedReceiver<BackendEvent>> {
    let _ = sender();
    RECEIVER.lock().take()
}

pub fn announce(refresh: Refresh) {
    let _ = sender().send(BackendEvent::Refresh(refresh));
}

pub(crate) fn notice(status: NoticeStatus, message: impl Into<String>) {
    let _ = sender().send(BackendEvent::Notice {
        status,
        message: message.into(),
    });
}
