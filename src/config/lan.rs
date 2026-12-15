//! 局域网连接：监听地址、允许和禁止的来源网段、代理验证。
//!
//! 上游只有 `allow-lan` 一个开关，这里按 mihomo 的通用配置补全：
//! `lan-allowed-ips`、`lan-disallowed-ips`、`authentication`、`skip-auth-prefixes`，以及监听哪些地址。
//!
//! 代理端口始终在 `127.0.0.1` 上监听，开启局域网连接是在这之外增加监听地址：
//!
//! - 全部地址：`allow-lan: true` 加 `bind-address: "*"`，由内核的默认监听覆盖。
//! - 指定地址：mihomo 的 `bind-address` 只能填一个值，填了就不再监听 `127.0.0.1`。
//!   所以选中的地址记在 `verge.yaml` 的 `lan_bind_addresses` 里。生成运行时配置时，
//!   [`apply_listen_addresses`] 把默认监听留在 `127.0.0.1`，再为每个地址追加一组 `listeners` 入站。
//!
//! 本程序自己也要连代理端口（订阅经代理更新、出口 IP 查询、网站测试、内核下载），用的是 `127.0.0.1`。
//! 限制来源或设置密码时要给回环地址留出通路，见 [`LanSettings::clash_patch`] 和 [`local_proxy`]。
//! 保存走 `feat::config::patch_clash_and_verge`。

use super::{Config, IVerge, MixedPort};
use crate::utils::netif::Prefix;
use serde_yaml_ng::{Mapping, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

const BIND_ANY: &str = "*";

/// 本程序追加的入站都以它开头，重新生成配置时据此认回并替换。
const LISTENER_PREFIX: &str = "clash-verge-cli-lan-";

/// 端口配置项和对应的入站类型。
const INBOUNDS: [(&str, &str); 5] = [
    ("mixed-port", "mixed"),
    ("socks-port", "socks"),
    ("port", "http"),
    ("redir-port", "redir"),
    ("tproxy-port", "tproxy"),
];

fn loopback_prefixes() -> [Prefix; 2] {
    [
        Prefix {
            addr: IpAddr::V4(Ipv4Addr::new(127, 0, 0, 0)),
            bits: 8,
        },
        Prefix::host(IpAddr::V6(Ipv6Addr::LOCALHOST)),
    ]
}

/// 开启局域网连接后，除 `127.0.0.1` 之外还监听哪些地址。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listen {
    /// 所有地址，包括以后新增的网卡
    All,
    /// 只加这几个地址
    Addresses(Vec<IpAddr>),
}

/// 可以单独监听的地址。回环地址本来就在监听，未指定地址等于全部地址，这两种都不算。
fn parse_address(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    let bare = text
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(text);
    bare.parse::<IpAddr>()
        .ok()
        .filter(|addr| !addr.is_unspecified() && !addr.is_loopback())
}

/// `bind-address` 里的单个地址。旧版本把监听地址写在这里，扩展覆写配置和扩展脚本也可能写它。
fn single_bind_address(config: &Mapping) -> Option<IpAddr> {
    config
        .get("bind-address")
        .and_then(Value::as_str)
        .and_then(parse_address)
}

/// 用户指定的监听地址。空表示全部地址。
pub fn selected_addresses(config: &Mapping, verge: &IVerge) -> Vec<IpAddr> {
    let mut selected: Vec<IpAddr> = Vec::new();
    match &verge.lan_bind_addresses {
        Some(saved) => {
            for addr in saved.iter().filter_map(|text| parse_address(text.as_str())) {
                if !selected.contains(&addr) {
                    selected.push(addr);
                }
            }
        }
        None => selected.extend(single_bind_address(config)),
    }
    selected
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub user: String,
    pub password: String,
}

impl Account {
    fn parse(record: &str) -> Option<Self> {
        let (user, password) = record.split_once(':')?;
        Some(Self {
            user: user.to_owned(),
            password: password.to_owned(),
        })
    }
}

fn accounts(config: &Mapping) -> Vec<Account> {
    match config.get("authentication") {
        Some(Value::Sequence(records)) => records
            .iter()
            .filter_map(Value::as_str)
            .filter_map(Account::parse)
            .collect(),
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanSettings {
    pub allow_lan: bool,
    pub listen: Listen,
    /// 允许连接的来源网段。空表示不限制。不含自动加入的回环网段。
    pub allowed: Vec<Prefix>,
    pub disallowed: Vec<Prefix>,
    /// 代理验证的账号。空表示不需要验证。
    pub accounts: Vec<Account>,
    /// 本机发起的连接不需要验证
    pub skip_local_auth: bool,
    /// 配置里手写的其他免验证网段，原样保留
    pub skip_extra: Vec<Prefix>,
}

fn prefixes(value: Option<&Value>) -> Vec<Prefix> {
    match value {
        Some(Value::Sequence(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .filter_map(Prefix::parse)
            .collect(),
        _ => Vec::new(),
    }
}

fn prefix_values(items: impl IntoIterator<Item = Prefix>) -> Value {
    let mut unique: Vec<Prefix> = Vec::new();
    for prefix in items {
        let prefix = prefix.network();
        if !unique.contains(&prefix) {
            unique.push(prefix);
        }
    }
    Value::Sequence(
        unique
            .into_iter()
            .map(|prefix| Value::String(prefix.to_string()))
            .collect(),
    )
}

fn is_loopback_only(prefix: &Prefix) -> bool {
    loopback_prefixes()
        .iter()
        .any(|loopback| loopback.contains(prefix.addr) && prefix.bits >= loopback.bits)
}

impl LanSettings {
    /// 从 `config.yaml` 和应用配置里读出设置。没写的键显示为默认值。
    pub fn read(config: &Mapping, verge: &IVerge) -> Self {
        let selected = selected_addresses(config, verge);
        // 旧版本会把单个监听地址自动加进允许来源和免验证网段，读回时不当作用户填的。
        let legacy = match verge.lan_bind_addresses {
            Some(_) => None,
            None => single_bind_address(config).map(Prefix::host),
        };
        let is_local = |prefix: &Prefix| is_loopback_only(prefix) || legacy == Some(*prefix);

        let allowed = prefixes(config.get("lan-allowed-ips"));
        let unrestricted = allowed.is_empty() || allowed.iter().any(Prefix::is_any);
        let skip = prefixes(config.get("skip-auth-prefixes"));
        let accounts = accounts(config);
        Self {
            allow_lan: config.get("allow-lan").and_then(Value::as_bool).unwrap_or(false),
            listen: if selected.is_empty() {
                Listen::All
            } else {
                Listen::Addresses(selected)
            },
            allowed: if unrestricted {
                Vec::new()
            } else {
                allowed.into_iter().filter(|prefix| !is_local(prefix)).collect()
            },
            disallowed: prefixes(config.get("lan-disallowed-ips")),
            // 没设过验证时默认放行本机，这样以后加上密码也不会把自己挡在外面。
            skip_local_auth: accounts.is_empty()
                || skip.iter().any(|prefix| prefix.contains(Ipv4Addr::LOCALHOST.into())),
            skip_extra: skip.into_iter().filter(|prefix| !is_local(prefix)).collect(),
            accounts,
        }
    }

    /// 提交前的检查。返回给用户看的错误。
    pub fn validate(&self) -> Result<(), String> {
        if matches!(&self.listen, Listen::Addresses(addresses) if addresses.is_empty()) {
            return Err("监听范围选了“指定地址”，请至少选中一个地址".to_owned());
        }
        for account in &self.accounts {
            if account.user.is_empty() || account.password.is_empty() {
                return Err("用户名和密码要同时填写".to_owned());
            }
            if account.user.contains(':') {
                return Err("用户名里不能有冒号".to_owned());
            }
        }
        let host = IpAddr::V4(Ipv4Addr::LOCALHOST);
        if let Some(prefix) = self.disallowed.iter().find(|prefix| prefix.contains(host)) {
            return Err(format!(
                "禁止的来源 {prefix} 包含本机地址 {host}，本程序自己会连不上代理端口"
            ));
        }
        Ok(())
    }

    /// 要写进 `config.yaml` 的键。
    ///
    /// `patch_config` 只会插入键，所以清空的设置写成 mihomo 的默认值。
    /// 限制了来源时回环网段自动加入，否则本程序自己的请求也会被拒绝。
    pub fn clash_patch(&self) -> Mapping {
        let local = loopback_prefixes();
        let allowed = if self.allowed.is_empty() {
            vec![
                Prefix {
                    addr: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                    bits: 0,
                },
                Prefix {
                    addr: IpAddr::V6(Ipv6Addr::UNSPECIFIED),
                    bits: 0,
                },
            ]
        } else {
            self.allowed.iter().copied().chain(local).collect()
        };
        let skip: Vec<Prefix> = if self.skip_local_auth {
            local.into_iter().chain(self.skip_extra.iter().copied()).collect()
        } else {
            self.skip_extra.clone()
        };
        let authentication: Vec<Value> = self
            .accounts
            .iter()
            .map(|account| Value::String(format!("{}:{}", account.user, account.password)))
            .collect();
        Mapping::from_iter([
            ("allow-lan".into(), self.allow_lan.into()),
            ("bind-address".into(), BIND_ANY.into()),
            ("lan-allowed-ips".into(), prefix_values(allowed)),
            (
                "lan-disallowed-ips".into(),
                prefix_values(self.disallowed.iter().copied()),
            ),
            ("authentication".into(), Value::Sequence(authentication)),
            ("skip-auth-prefixes".into(), prefix_values(skip)),
        ])
    }

    /// 要写进 `verge.yaml` 的字段。全部地址写成空列表，这样会覆盖掉之前选过的地址。
    pub fn verge_patch(&self) -> IVerge {
        let addresses = match &self.listen {
            Listen::All => Vec::new(),
            Listen::Addresses(addresses) => addresses.iter().map(|addr| addr.to_string().into()).collect(),
        };
        IVerge {
            lan_bind_addresses: Some(addresses),
            ..IVerge::default()
        }
    }
}

fn is_own_listener(listener: &Value) -> bool {
    listener
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| name.starts_with(LISTENER_PREFIX))
}

fn own_listeners(config: &Mapping, addresses: &[IpAddr]) -> Vec<Value> {
    let mut listeners = Vec::new();
    for addr in addresses {
        for (key, kind) in INBOUNDS {
            let Some(port) = config.get(key).and_then(Value::as_u64).filter(|port| *port != 0) else {
                continue;
            };
            listeners.push(Value::Mapping(Mapping::from_iter([
                ("name".into(), format!("{LISTENER_PREFIX}{kind}-{addr}").into()),
                ("type".into(), kind.into()),
                ("port".into(), port.into()),
                ("listen".into(), addr.to_string().into()),
            ])));
        }
    }
    listeners
}

/// 把“指定地址”落实到一份运行时配置上。
///
/// 开了局域网连接又指定了地址时，把 `allow-lan` 关掉，让内核的默认监听留在 `127.0.0.1`，
/// 再为每个地址上每个已启用的端口追加一个同端口的入站。订阅自己的 `listeners` 原样保留。
/// 额外入站与默认监听共用来源限制和代理验证。
pub fn apply_listen_addresses(config: &mut Mapping, addresses: &[IpAddr]) {
    let allow_lan = config.get("allow-lan").and_then(Value::as_bool).unwrap_or(false);
    let expose = allow_lan && !addresses.is_empty();
    let own = if expose {
        own_listeners(config, addresses)
    } else {
        Vec::new()
    };
    if let Some(Value::Sequence(listeners)) = config.get_mut("listeners") {
        listeners.retain(|listener| !is_own_listener(listener));
        listeners.extend(own);
    } else if !own.is_empty() {
        config.insert("listeners".into(), Value::Sequence(own));
    }
    if expose {
        config.insert("allow-lan".into(), false.into());
    }
}

/// 内核按这份运行时配置会把代理端口绑定在哪些地址上。
pub fn listen_addresses(config: &Mapping) -> Vec<IpAddr> {
    let allow_lan = config.get("allow-lan").and_then(Value::as_bool).unwrap_or(false);
    if allow_lan {
        return vec![single_bind_address(config).unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))];
    }
    let mut addresses = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    if let Some(Value::Sequence(listeners)) = config.get("listeners") {
        for listener in listeners.iter().filter(|listener| is_own_listener(listener)) {
            let addr = listener.get("listen").and_then(Value::as_str).and_then(parse_address);
            if let Some(addr) = addr
                && !addresses.contains(&addr)
            {
                addresses.push(addr);
            }
        }
    }
    addresses
}

/// 本程序追加的混合端口入站应该监听的地址。保存后用它核对内核是否真的监听上了。
pub fn added_mixed_listeners(config: &Mapping) -> Vec<SocketAddr> {
    let Some(port) = config
        .get("mixed-port")
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
    else {
        return Vec::new();
    };
    listen_addresses(config)
        .into_iter()
        .filter(|addr| !addr.is_loopback() && !addr.is_unspecified())
        .map(|addr| SocketAddr::new(addr, port))
        .collect()
}

/// 这份运行时配置是否带有本程序追加的入站。
///
/// 内核重载时先建 `listeners` 里的入站，再重建默认监听。默认监听如果还占着非回环地址，
/// 追加的入站会绑定失败，而重载仍然返回成功。所以重载这样的配置之前，
/// 要先让内核把默认监听收回 `127.0.0.1`，见 `CoreManager::reload_config`。
pub fn adds_listeners(config: &Mapping) -> bool {
    matches!(
        config.get("listeners"),
        Some(Value::Sequence(listeners)) if listeners.iter().any(is_own_listener)
    )
}

/// 本程序连接自己的代理端口时用的地址和账号。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalProxy {
    pub addr: SocketAddr,
    pub account: Option<Account>,
}

impl LocalProxy {
    /// 账号只要配置了就带上。来源被免验证时内核不看它，带着也没有坏处。
    ///
    /// 地址通常是 `127.0.0.1`。只有扩展把 `bind-address` 改成单个地址时，
    /// 内核不再监听回环地址，这时改用那个地址。
    fn resolve(config: &Mapping, port: u16) -> Self {
        let host = listen_addresses(config)
            .into_iter()
            .find(|addr| !addr.is_unspecified())
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        Self {
            addr: SocketAddr::new(host, port),
            account: accounts(config).into_iter().next(),
        }
    }

    /// `http://用户:密码@地址:端口` 形式的代理地址。
    pub fn url(&self) -> String {
        use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
        match &self.account {
            Some(account) => format!(
                "http://{}:{}@{}",
                utf8_percent_encode(&account.user, NON_ALPHANUMERIC),
                utf8_percent_encode(&account.password, NON_ALPHANUMERIC),
                self.addr
            ),
            None => format!("http://{}", self.addr),
        }
    }

    /// 手写 HTTP 请求时要带的 `Proxy-Authorization` 头，含行尾。不需要验证时为空。
    pub fn authorization_header(&self) -> String {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        match &self.account {
            Some(account) => format!(
                "Proxy-Authorization: Basic {}\r\n",
                STANDARD.encode(format!("{}:{}", account.user, account.password))
            ),
            None => String::new(),
        }
    }
}

/// 按内核正在使用的配置给出本机代理地址。订阅、覆写配置和脚本都可能改过账号和 `bind-address`，所以以运行时配置为准。
pub async fn local_proxy() -> LocalProxy {
    let port = MixedPort::desired().await;
    let runtime = Config::runtime().await.latest_arc();
    match runtime.config.as_ref() {
        Some(config) => LocalProxy::resolve(config, port),
        None => LocalProxy::resolve(&Config::clash().await.latest_arc().0, port),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(yaml: &str) -> Mapping {
        serde_yaml_ng::from_str(yaml).unwrap_or_default()
    }

    fn verge(addresses: &[&str]) -> IVerge {
        IVerge {
            lan_bind_addresses: Some(addresses.iter().map(|addr| (*addr).into()).collect()),
            ..IVerge::default()
        }
    }

    fn texts(patch: &Mapping, key: &str) -> Vec<String> {
        match patch.get(key) {
            Some(Value::Sequence(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            _ => Vec::new(),
        }
    }

    fn listener_summaries(config: &Mapping) -> Vec<String> {
        let Some(Value::Sequence(listeners)) = config.get("listeners") else {
            return Vec::new();
        };
        listeners
            .iter()
            .map(|listener| {
                format!(
                    "{} {} {}:{}",
                    listener.get("name").and_then(Value::as_str).unwrap_or_default(),
                    listener.get("type").and_then(Value::as_str).unwrap_or_default(),
                    listener.get("listen").and_then(Value::as_str).unwrap_or_default(),
                    listener.get("port").and_then(Value::as_u64).unwrap_or_default(),
                )
            })
            .collect()
    }

    #[test]
    fn an_untouched_config_reads_as_the_core_defaults() {
        let settings = LanSettings::read(&config("allow-lan: false"), &IVerge::default());
        assert!(!settings.allow_lan);
        assert_eq!(settings.listen, Listen::All);
        assert!(settings.allowed.is_empty() && settings.disallowed.is_empty() && settings.accounts.is_empty());
        assert!(settings.skip_local_auth);

        let patch = settings.clash_patch();
        assert_eq!(patch.get("bind-address"), Some(&Value::from("*")));
        assert_eq!(texts(&patch, "lan-allowed-ips"), ["0.0.0.0/0", "::/0"]);
        assert!(texts(&patch, "lan-disallowed-ips").is_empty());
        assert!(texts(&patch, "authentication").is_empty());
        assert_eq!(texts(&patch, "skip-auth-prefixes"), ["127.0.0.0/8", "::1/128"]);
        assert_eq!(settings.verge_patch().lan_bind_addresses, Some(Vec::new()));
    }

    #[test]
    fn restricting_sources_keeps_this_machine_allowed() {
        let settings = LanSettings {
            allow_lan: true,
            listen: Listen::Addresses(vec![IpAddr::from([192, 168, 1, 5]), IpAddr::from([10, 0, 0, 2])]),
            allowed: prefixes(Some(&Value::Sequence(vec!["192.168.1.0/24".into()]))),
            disallowed: Vec::new(),
            accounts: vec![Account {
                user: "me".to_owned(),
                password: "p:w".to_owned(),
            }],
            skip_local_auth: true,
            skip_extra: Vec::new(),
        };
        assert_eq!(settings.validate(), Ok(()));
        let patch = settings.clash_patch();
        assert_eq!(patch.get("bind-address"), Some(&Value::from("*")));
        assert_eq!(
            texts(&patch, "lan-allowed-ips"),
            ["192.168.1.0/24", "127.0.0.0/8", "::1/128"]
        );
        assert_eq!(texts(&patch, "skip-auth-prefixes"), ["127.0.0.0/8", "::1/128"]);
        assert_eq!(texts(&patch, "authentication"), ["me:p:w"]);

        // 读回来时，自动加入的回环网段不再显示。
        assert_eq!(LanSettings::read(&patch, &settings.verge_patch()), settings);

        let mut runtime = patch.clone();
        apply_listen_addresses(&mut runtime, &selected_addresses(&patch, &settings.verge_patch()));
        let proxy = LocalProxy::resolve(&runtime, 7897);
        assert_eq!(proxy.addr.to_string(), "127.0.0.1:7897");
        assert_eq!(proxy.url(), "http://me:p%3Aw@127.0.0.1:7897");
        assert_eq!(proxy.authorization_header(), "Proxy-Authorization: Basic bWU6cDp3\r\n");
    }

    #[test]
    fn this_program_follows_a_bind_address_written_by_an_extension() {
        let overridden = config("{allow-lan: true, bind-address: 10.0.0.2}");
        assert_eq!(LocalProxy::resolve(&overridden, 7897).addr.to_string(), "10.0.0.2:7897");
        for loopback in ["{allow-lan: false, bind-address: 10.0.0.2}", "{allow-lan: true}", "{}"] {
            let proxy = LocalProxy::resolve(&config(loopback), 7897);
            assert_eq!(proxy.addr.to_string(), "127.0.0.1:7897", "{loopback}");
            assert_eq!(proxy.url(), "http://127.0.0.1:7897");
            assert!(proxy.authorization_header().is_empty());
        }
    }

    #[test]
    fn selected_addresses_skip_what_cannot_be_listened_on_separately() {
        let none = config("{}");
        let saved = verge(&[
            "192.168.1.5",
            " [fd00::1] ",
            "192.168.1.5",
            "127.0.0.1",
            "0.0.0.0",
            "::",
            "eth0",
        ]);
        assert_eq!(
            selected_addresses(&none, &saved),
            [
                IpAddr::from([192, 168, 1, 5]),
                IpAddr::V6("fd00::1".parse().unwrap_or(Ipv6Addr::LOCALHOST))
            ]
        );
        assert!(selected_addresses(&none, &verge(&[])).is_empty());
        assert!(selected_addresses(&none, &IVerge::default()).is_empty());
    }

    #[test]
    fn a_single_bind_address_from_an_older_version_becomes_a_selected_address() {
        let old = config(
            "{allow-lan: true, bind-address: 10.0.0.2, lan-allowed-ips: [10.0.0.0/24, 127.0.0.0/8, '::1/128', 10.0.0.2/32], \
             authentication: ['a:b'], skip-auth-prefixes: [127.0.0.0/8, '::1/128', 10.0.0.2/32]}",
        );
        let settings = LanSettings::read(&old, &IVerge::default());
        assert_eq!(settings.listen, Listen::Addresses(vec![IpAddr::from([10, 0, 0, 2])]));
        assert_eq!(
            texts(&settings.clash_patch(), "lan-allowed-ips")
                .first()
                .map(String::as_str),
            Some("10.0.0.0/24")
        );
        assert_eq!(settings.allowed.len(), 1);
        assert!(settings.skip_extra.is_empty());

        // 保存过一次之后以应用配置为准，`bind-address` 里的旧值不再起作用。
        assert_eq!(LanSettings::read(&old, &verge(&[])).listen, Listen::All);
        for whole in ["*", "0.0.0.0", "[::]", "127.0.0.1", "lan-host"] {
            let config = config(&format!("{{allow-lan: true, bind-address: '{whole}'}}"));
            assert_eq!(
                LanSettings::read(&config, &IVerge::default()).listen,
                Listen::All,
                "{whole}"
            );
        }
    }

    #[test]
    fn selected_addresses_are_added_next_to_the_loopback_listener() {
        let mut runtime = config(
            "{allow-lan: true, bind-address: '*', mixed-port: 7897, socks-port: 7898, redir-port: 0, \
             listeners: [{name: mine, type: socks, port: 1080}, {name: clash-verge-cli-lan-mixed-10.9.9.9, type: mixed, port: 1}]}",
        );
        let addresses = [
            IpAddr::from([192, 168, 1, 5]),
            IpAddr::V6("fd00::1".parse().unwrap_or(Ipv6Addr::LOCALHOST)),
        ];
        apply_listen_addresses(&mut runtime, &addresses);
        assert_eq!(runtime.get("allow-lan"), Some(&Value::from(false)));
        assert_eq!(
            listener_summaries(&runtime),
            [
                "mine socks :1080",
                "clash-verge-cli-lan-mixed-192.168.1.5 mixed 192.168.1.5:7897",
                "clash-verge-cli-lan-socks-192.168.1.5 socks 192.168.1.5:7898",
                "clash-verge-cli-lan-mixed-fd00::1 mixed fd00::1:7897",
                "clash-verge-cli-lan-socks-fd00::1 socks fd00::1:7898",
            ]
        );
        assert_eq!(
            listen_addresses(&runtime),
            [IpAddr::V4(Ipv4Addr::LOCALHOST), addresses[0], addresses[1]]
        );
        assert_eq!(
            added_mixed_listeners(&runtime)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["192.168.1.5:7897", "[fd00::1]:7897"]
        );

        // 再生成一次不会重复追加。
        runtime.insert("allow-lan".into(), true.into());
        apply_listen_addresses(&mut runtime, &addresses[..1]);
        assert_eq!(listener_summaries(&runtime).len(), 3);
    }

    #[test]
    fn nothing_is_added_when_lan_access_is_off_or_covers_every_address() {
        let addresses = [IpAddr::from([192, 168, 1, 5])];
        let mut off = config("{allow-lan: false, mixed-port: 7897}");
        apply_listen_addresses(&mut off, &addresses);
        assert_eq!(off, config("{allow-lan: false, mixed-port: 7897}"));
        assert_eq!(listen_addresses(&off), [IpAddr::V4(Ipv4Addr::LOCALHOST)]);

        let mut all =
            config("{allow-lan: true, mixed-port: 7897, listeners: [{name: clash-verge-cli-lan-mixed-10.9.9.9}]}");
        apply_listen_addresses(&mut all, &[]);
        assert_eq!(all.get("allow-lan"), Some(&Value::from(true)));
        assert!(listener_summaries(&all).is_empty());
        assert_eq!(listen_addresses(&all), [IpAddr::V4(Ipv4Addr::UNSPECIFIED)]);
        assert!(added_mixed_listeners(&all).is_empty() && added_mixed_listeners(&off).is_empty());
    }

    #[test]
    fn only_configs_with_added_listeners_need_the_default_listener_moved_first() {
        let all = config("{allow-lan: true, mixed-port: 7897, listeners: [{name: mine, type: socks, port: 1080}]}");
        let mut some = all.clone();
        apply_listen_addresses(&mut some, &[IpAddr::from([192, 168, 1, 5])]);
        assert!(adds_listeners(&some));
        assert!(!adds_listeners(&all));
        assert!(!adds_listeners(&config("{}")));
    }

    #[test]
    fn settings_that_would_lock_this_program_out_are_refused() {
        let mut settings = LanSettings::read(&config("allow-lan: true"), &IVerge::default());
        settings.disallowed = prefixes(Some(&Value::Sequence(vec!["127.0.0.0/8".into()])));
        assert!(settings.validate().is_err());
        settings.disallowed.clear();
        settings.accounts = vec![Account {
            user: "a:b".to_owned(),
            password: "x".to_owned(),
        }];
        assert!(settings.validate().is_err());
        settings.accounts[0].user = "a".to_owned();
        settings.accounts[0].password.clear();
        assert!(settings.validate().is_err());
        settings.accounts.clear();
        assert_eq!(settings.validate(), Ok(()));
        settings.listen = Listen::Addresses(Vec::new());
        assert!(settings.validate().is_err());
    }

    #[test]
    fn handwritten_skip_prefixes_survive_a_save() {
        let settings = LanSettings::read(
            &config("{allow-lan: true, authentication: ['a:b', 'c:d', broken], skip-auth-prefixes: [10.0.0.0/8]}"),
            &IVerge::default(),
        );
        assert_eq!(settings.accounts.len(), 2);
        assert!(!settings.skip_local_auth);
        assert_eq!(texts(&settings.clash_patch(), "skip-auth-prefixes"), ["10.0.0.0/8"]);
    }
}
