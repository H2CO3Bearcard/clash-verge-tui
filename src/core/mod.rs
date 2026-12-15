//! 对应 clash-verge-rev `src-tauri/src/core`，只保留内核管理、配置校验和通知。

pub mod handle;
pub mod manager;
pub mod notify;
pub mod validate;

pub use self::manager::CoreManager;
