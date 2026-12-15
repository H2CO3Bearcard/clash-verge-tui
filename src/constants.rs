//! 移植自 clash-verge-rev `src-tauri/src/constants.rs`，只保留 Linux 终端版用到的常量。

use std::time::Duration;

pub mod network {
    pub const DEFAULT_EXTERNAL_CONTROLLER: &str = "127.0.0.1:9097";

    pub mod ports {
        pub const DEFAULT_REDIR: u16 = 7895;
        pub const DEFAULT_TPROXY: u16 = 7896;
        pub const DEFAULT_MIXED: u16 = 7897;
        pub const DEFAULT_SOCKS: u16 = 7898;
        pub const DEFAULT_HTTP: u16 = 7899;
    }
}

pub mod timing {
    use super::Duration;

    pub const CONFIG_UPDATE_DEBOUNCE: Duration = Duration::from_millis(300);
}

pub mod files {
    pub const RUNTIME_CONFIG: &str = "clash-verge.yaml";
    pub const CHECK_CONFIG: &str = "clash-verge-check.yaml";
    pub const DNS_CONFIG: &str = "dns_config.yaml";
}

pub mod tun {
    pub const DEFAULT_STACK: &str = "mips";

    pub const DNS_HIJACK: &[&str] = &["any:53"];
}

pub mod latency {
    pub const DEFAULT_TEST_URL: &str = "http://cp.cloudflare.com/generate_204";
    pub const DEFAULT_TIMEOUT_MS: u32 = 10000;
}
