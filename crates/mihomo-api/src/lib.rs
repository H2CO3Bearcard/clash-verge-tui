//! mihomo 外部控制 API 客户端。
//!
//! 移植自 <https://github.com/clash-verge-rev/tauri-plugin-mihomo>，
//! 去掉了 Tauri 插件外壳、IPC 命令和 TypeScript 绑定，只保留 HTTP 与 WebSocket 客户端。

use std::time::Duration;

pub use mihomo::{Mihomo, MihomoContext};

mod error;
mod mihomo;
pub mod models;
mod stream;

pub use error::{Error, Result};

use crate::models::Protocol;

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const DOWNLOAD_FILE_TIMEOUT: Duration = Duration::from_secs(90);
// Must outlast mihomo's 20s provider fetch, or its error response is lost to a client timeout.
const PROVIDER_UPDATE_TIMEOUT: Duration = Duration::from_secs(30);

impl Mihomo {
    /// 通过本地 Unix 套接字访问内核，对应上游的 `Protocol::LocalSocket`。
    pub fn local_socket<S: Into<String>>(socket_path: S) -> Result<Self> {
        let socket_path = socket_path.into();
        let protocol = Protocol::LocalSocket;
        let client = MihomoContext::build_client(&protocol, Some(&socket_path))?;
        Ok(Self::new(MihomoContext::new(
            protocol,
            Some(String::from("127.0.0.1")),
            Some(9090),
            None,
            Some(socket_path),
            DEFAULT_REQUEST_TIMEOUT,
            client,
        )))
    }
}
