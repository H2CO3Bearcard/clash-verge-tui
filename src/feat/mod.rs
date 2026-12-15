//! 界面调用的后端操作。对应 clash-verge-rev `src-tauri/src/feat` 和 `src-tauri/src/cmd`。

pub mod app_upgrade;
pub mod clash;
pub mod config;
pub mod core_upgrade;
pub mod dns;
pub mod geodata;
pub mod ports;
pub mod profile;
pub mod profile_file;
pub(crate) mod proxy_view;
pub mod subscription;
pub mod timer;
pub mod validate;
