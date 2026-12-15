//! 移植自 clash-verge-rev `src-tauri/src/config/mixed_port.rs`。
//! 去掉了启动时端口被占用的会话级回退，那部分依赖上游的监听探测模块。

use super::Config;

pub struct MixedPort;

impl MixedPort {
    /// Returns the configured port.
    pub async fn desired() -> u16 {
        let selected = Config::verge().await.latest_arc().verge_mixed_port;
        // `get_mixed_port` already falls back to the default when the Merge Config is silent.
        let merged = Config::clash().await.latest_arc().get_mixed_port();
        resolve_desired(selected, merged)
    }
}

const fn resolve_desired(selected: Option<u16>, merged: u16) -> u16 {
    match selected {
        Some(port) => port,
        None => merged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desired_port_uses_selection_then_merge_priority() {
        assert_eq!(resolve_desired(Some(9000), 8080), 9000);
        assert_eq!(resolve_desired(None, 8080), 8080);
    }
}
