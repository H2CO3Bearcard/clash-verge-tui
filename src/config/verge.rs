//! 移植自 clash-verge-rev `src-tauri/src/config/verge.rs`。
//!
//! 上游的 `IVerge` 有一百多个字段，大部分属于窗口、托盘、系统代理、备份。
//! 这里只保留内核管理和各页面用到的字段，字段名和含义不变，`verge.yaml` 保持同一种写法。

use crate::{
    config::patch_opt_field,
    constants::network,
    utils::{dirs, help},
};
use anyhow::Result;
use clash_verge_logging::{Type, logging};
use serde::{Deserialize, Serialize};
use tristr::alias::String;

#[derive(Default, Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct IVerge {
    /// 内核日志页的等级过滤：debug、info、warn、error
    pub app_log_level: Option<String>,

    /// 开启 TUN 模式。终端版暂不提供开关，保留字段以便渲染配置时明确关闭。
    pub enable_tun_mode: Option<bool>,

    /// Initial DNS override preference for profiles without a saved setting.
    pub enable_dns_settings: Option<bool>,

    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub profile_dns_settings: std::collections::BTreeMap<String, super::dns::ProfileDnsSettings>,

    /// 使用的内核：`verge-mihomo` 或 `verge-mihomo-alpha`
    pub clash_core: Option<String>,

    /// 切换代理模式、切换节点后是否关闭已有连接
    pub auto_close_connection: Option<bool>,

    /// 选中不被规则引用的代理组时，是否让上层 select 组指向它
    pub auto_switch_selector_group: Option<bool>,

    /// 延迟测试链接
    pub default_latency_test: Option<String>,

    /// 延迟测试超时，毫秒
    pub default_latency_timeout: Option<i16>,

    /// 是否启用内置增强脚本
    pub enable_builtin_enhanced: Option<bool>,

    /// 首页网站测试列表
    pub test_list: Option<Vec<IVergeTestItem>>,

    pub verge_redir_port: Option<u16>,

    pub verge_redir_enabled: Option<bool>,

    pub verge_tproxy_port: Option<u16>,

    pub verge_tproxy_enabled: Option<bool>,

    pub verge_mixed_port: Option<u16>,

    pub verge_socks_port: Option<u16>,

    pub verge_socks_enabled: Option<bool>,

    pub verge_port: Option<u16>,

    pub verge_http_enabled: Option<bool>,

    pub enable_external_controller: Option<bool>,

    /// 开启局域网连接后，除 127.0.0.1 之外还监听哪些地址。空列表表示全部地址。
    /// 没有这个字段时沿用旧版本写在 `bind-address` 里的单个地址，见 `config::lan`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lan_bind_addresses: Option<Vec<String>>,
}

#[derive(Default, Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct IVergeTestItem {
    pub uid: Option<String>,
    pub name: Option<String>,
    pub icon: Option<String>,
    pub url: Option<String>,
}

impl IVerge {
    pub const VALID_CLASH_CORES: &'static [&'static str] = &["verge-mihomo", "verge-mihomo-alpha"];

    pub fn get_valid_clash_core(&self) -> String {
        self.clash_core
            .as_ref()
            .filter(|core| Self::VALID_CLASH_CORES.contains(&core.as_str()))
            .cloned()
            .unwrap_or_else(|| "verge-mihomo".into())
    }

    pub async fn new() -> Self {
        match dirs::verge_path() {
            Ok(path) if path.exists() => match help::read_yaml::<Self>(&path).await {
                Ok(config) => config,
                Err(err) => {
                    logging!(error, Type::Config, "failed to read verge config: {err:#}");
                    Self::template()
                }
            },
            Ok(_) => Self::template(),
            Err(err) => {
                logging!(error, Type::Config, "failed to get verge config path: {err:#}");
                Self::template()
            }
        }
    }

    pub fn template() -> Self {
        Self {
            clash_core: Some("verge-mihomo".into()),
            enable_tun_mode: Some(false),
            verge_redir_port: Some(network::ports::DEFAULT_REDIR),
            verge_redir_enabled: Some(false),
            verge_tproxy_port: Some(network::ports::DEFAULT_TPROXY),
            verge_tproxy_enabled: Some(false),
            verge_mixed_port: Some(network::ports::DEFAULT_MIXED),
            verge_socks_port: Some(network::ports::DEFAULT_SOCKS),
            verge_socks_enabled: Some(false),
            verge_port: Some(network::ports::DEFAULT_HTTP),
            verge_http_enabled: Some(false),
            auto_close_connection: Some(true),
            auto_switch_selector_group: Some(true),
            enable_builtin_enhanced: Some(true),
            enable_dns_settings: Some(false),
            enable_external_controller: Some(false),
            ..Self::default()
        }
    }

    pub async fn save_file(&self) -> Result<()> {
        help::save_yaml(&dirs::verge_path()?, &self, Some("# clash-verge-cli Config")).await
    }

    pub fn patch_config(&mut self, patch: &Self) {
        patch_opt_field!(self, patch, app_log_level);
        patch_opt_field!(self, patch, enable_tun_mode);
        patch_opt_field!(self, patch, enable_dns_settings);
        patch_opt_field!(self, patch, clash_core);
        patch_opt_field!(self, patch, auto_close_connection);
        patch_opt_field!(self, patch, auto_switch_selector_group);
        patch_opt_field!(self, patch, default_latency_test);
        patch_opt_field!(self, patch, default_latency_timeout);
        patch_opt_field!(self, patch, enable_builtin_enhanced);
        patch_opt_field!(self, patch, test_list);
        patch_opt_field!(self, patch, verge_redir_port);
        patch_opt_field!(self, patch, verge_redir_enabled);
        patch_opt_field!(self, patch, verge_tproxy_port);
        patch_opt_field!(self, patch, verge_tproxy_enabled);
        patch_opt_field!(self, patch, verge_mixed_port);
        patch_opt_field!(self, patch, verge_socks_port);
        patch_opt_field!(self, patch, verge_socks_enabled);
        patch_opt_field!(self, patch, verge_port);
        patch_opt_field!(self, patch, verge_http_enabled);
        patch_opt_field!(self, patch, enable_external_controller);
        patch_opt_field!(self, patch, lan_bind_addresses);
    }

    pub fn latency_test_url(&self) -> std::string::String {
        self.default_latency_test
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .unwrap_or(crate::constants::latency::DEFAULT_TEST_URL)
            .to_owned()
    }

    pub fn latency_timeout(&self) -> u32 {
        self.default_latency_timeout
            .filter(|timeout| *timeout > 0)
            .map_or(crate::constants::latency::DEFAULT_TIMEOUT_MS, |timeout| timeout as u32)
    }
}
