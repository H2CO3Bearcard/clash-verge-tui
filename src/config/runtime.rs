//! 移植自 clash-verge-rev `src-tauri/src/config/runtime.rs`。

use serde_yaml_ng::Mapping;

#[derive(Default, Clone)]
pub struct IRuntime {
    pub config: Option<Mapping>,
    pub(crate) dns_override: Option<super::dns::DnsOverrideState>,
}
