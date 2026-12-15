//! 首次启动时写出默认配置文件。对应 clash-verge-rev `src-tauri/src/utils/init.rs`。

use crate::{
    config::{IClashTemp, IProfiles, IVerge},
    constants,
    utils::{dirs, help},
};
use anyhow::Result;
use clash_verge_logging::{Type, logging};
use serde_yaml_ng::{Mapping, Value};

fn strings(items: &[&str]) -> Value {
    Value::Sequence(items.iter().map(|item| Value::String((*item).into())).collect())
}

/// DNS 覆写的默认内容，与上游 `init_dns_config` 相同。
pub fn default_dns_config() -> Mapping {
    let dns_config = Mapping::from_iter([
        ("enable".into(), Value::Bool(true)),
        ("ipv6".into(), Value::Bool(true)),
        ("listen".into(), Value::String(":53".into())),
        ("enhanced-mode".into(), Value::String("fake-ip".into())),
        ("fake-ip-range".into(), Value::String("198.18.0.1/16".into())),
        ("fake-ip-range6".into(), Value::String("fdfe:dcba:9876::1/64".into())),
        ("fake-ip-filter-mode".into(), Value::String("blacklist".into())),
        ("prefer-h3".into(), Value::Bool(false)),
        ("respect-rules".into(), Value::Bool(false)),
        ("use-hosts".into(), Value::Bool(false)),
        ("use-system-hosts".into(), Value::Bool(false)),
        (
            "fake-ip-filter".into(),
            strings(&[
                "*.lan",
                "*.local",
                "*.arpa",
                "time.*.com",
                "ntp.*.com",
                "+.market.xiaomi.com",
                "localhost.ptlogin2.qq.com",
                "*.msftncsi.com",
                "www.msftconnecttest.com",
            ]),
        ),
        (
            "default-nameserver".into(),
            strings(&["system", "223.6.6.6", "8.8.8.8", "2400:3200::1", "2001:4860:4860::8888"]),
        ),
        (
            "nameserver".into(),
            strings(&[
                "8.8.8.8",
                "https://doh.pub/dns-query",
                "https://dns.alidns.com/dns-query",
            ]),
        ),
        ("fallback".into(), Value::Sequence(vec![])),
        ("nameserver-policy".into(), Value::Mapping(Mapping::new())),
        ("proxy-server-nameserver".into(), Value::Sequence(vec![])),
        ("direct-nameserver".into(), Value::Sequence(vec![])),
        ("direct-nameserver-follow-policy".into(), Value::Bool(false)),
        (
            "fallback-filter".into(),
            Value::Mapping(Mapping::from_iter([
                ("geoip".into(), Value::Bool(true)),
                ("geoip-code".into(), Value::String("CN".into())),
                ("ipcidr".into(), strings(&["240.0.0.0/4", "0.0.0.0/32"])),
                (
                    "domain".into(),
                    strings(&["+.google.com", "+.facebook.com", "+.youtube.com"]),
                ),
            ])),
        ),
    ]);

    Mapping::from_iter([
        ("dns".into(), Value::Mapping(dns_config)),
        ("hosts".into(), Value::Mapping(Mapping::new())),
    ])
}

async fn init_dns_config() -> Result<()> {
    let dns_path = dirs::app_home_dir()?.join(constants::files::DNS_CONFIG);
    if !dns_path.exists() {
        logging!(info, Type::Setup, "Creating default DNS config file");
        help::save_yaml(&dns_path, &default_dns_config(), Some("# clash-verge-cli DNS Config")).await?;
    }
    Ok(())
}

/// 建好目录，并为缺失的配置文件写入模板。已有的文件不会被改动。
pub async fn init_config() -> Result<()> {
    dirs::ensure_directories().await?;

    let clash_path = dirs::clash_path()?;
    if !clash_path.exists() {
        help::save_yaml(&clash_path, &IClashTemp::template().0, Some("# clash-verge-cli")).await?;
    }
    let verge_path = dirs::verge_path()?;
    if !verge_path.exists() {
        help::save_yaml(&verge_path, &IVerge::template(), Some("# clash-verge-cli")).await?;
    }
    let profiles_path = dirs::profiles_path()?;
    if !profiles_path.exists() {
        help::save_yaml(&profiles_path, &IProfiles::default(), Some("# clash-verge-cli")).await?;
    }
    init_dns_config().await
}
