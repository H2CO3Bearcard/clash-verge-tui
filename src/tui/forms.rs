//! 各个表单的内容，以及提交时的校验。
//!
//! 字段、默认值和校验规则与 clash-verge-rev 设置页的对应弹窗相同：
//! `clash-port-viewer`、`controller-viewer`、`dns-viewer`、`tunnels-viewer`。
//! 局域网连接的表单上游没有，字段取自 mihomo 的通用配置，见 `config::lan`。

use super::{
    actions::Action,
    app::Ctx,
    modal::{Form, FormKind},
};
use crate::{
    config::{
        PrfItem,
        lan::{Account, LanSettings, Listen},
    },
    constants::files::DNS_CONFIG,
    feat::{
        ports::{ProxyPortSettings, ToggleableProxyPort},
        profile::ProfileEdit,
    },
    utils::{
        dirs,
        init::default_dns_config,
        netif::{self, Interface, Prefix},
    },
};
use serde_yaml_ng::{Mapping, Value};
use std::net::{IpAddr, SocketAddr, TcpListener, UdpSocket};

const INVALID_PORT: &str = "请输入 1 至 65535 之间的端口号";
const TUNNEL_NETWORKS: [&str; 3] = ["tcp+udp", "tcp", "udp"];
const ENHANCED_MODES: [&str; 2] = ["fake-ip", "redir-host"];
const FAKE_IP_FILTER_MODES: [&str; 2] = ["blacklist", "whitelist"];

fn options(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

pub(crate) fn import() -> Form {
    Form::new("导入订阅", FormKind::Import)
        .note("粘贴订阅链接，或填写本机上配置文件的路径。")
        .text(
            "source",
            "订阅来源",
            "",
            "http:// 或 https:// 开头的链接，或 YAML 文件路径",
        )
}

pub(crate) fn edit_profile(item: &PrfItem) -> Option<Form> {
    let uid = item.uid.as_ref()?.to_string();
    let remote = item.itype.as_deref() == Some("remote");
    let interval = item
        .option
        .as_ref()
        .and_then(|option| option.update_interval)
        .unwrap_or(0);
    let mut form = Form::new("编辑订阅", FormKind::EditProfile { uid, remote }).text(
        "name",
        "名称",
        item.name.as_deref().unwrap_or_default(),
        "",
    );
    if remote {
        form = form
            .text("url", "订阅链接", item.url.as_deref().unwrap_or_default(), "")
            .text(
                "interval",
                "更新间隔",
                &interval.to_string(),
                "自动更新的间隔，单位分钟；0 表示不自动更新",
            );
    }
    Some(form)
}

fn current_ports(ctx: &Ctx) -> ProxyPortSettings {
    ProxyPortSettings::from_config(&ctx.clash.get_client_info(), &ctx.verge)
}

pub(crate) fn ports(ctx: &Ctx) -> Form {
    let current = current_ports(ctx);
    let listener = |form: Form, ids: (&'static str, &'static str), label: &str, value: ToggleableProxyPort| {
        form.toggle(ids.0, &format!("启用 {label}"), value.enabled, "")
            .text(ids.1, label, &value.port.to_string(), "")
    };
    let form = Form::new("端口设置", FormKind::Ports)
        .note("保存后内核会重启。未启用的端口不会监听。")
        .text(
            "mixed",
            "混合代理端口",
            &current.mixed_port.to_string(),
            "HTTP 和 SOCKS 共用的端口",
        );
    let form = listener(form, ("socks_on", "socks"), "SOCKS 代理端口", current.socks);
    let form = listener(form, ("http_on", "http"), "HTTP(S) 代理端口", current.http);
    let form = listener(form, ("redir_on", "redir"), "Redir 透明代理端口", current.redir);
    listener(form, ("tproxy_on", "tproxy"), "Tproxy 透明代理端口", current.tproxy)
}

/// `config.yaml` 里保存的控制器地址。客户端信息里的地址把 0.0.0.0 换成了 127.0.0.1，不能拿来回填。
fn controller_address(ctx: &Ctx) -> String {
    ctx.clash_config()
        .get("external-controller")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|address| !address.is_empty())
        .map_or_else(|| ctx.clash.get_client_info().server.to_string(), str::to_owned)
}

pub(crate) fn controller(ctx: &Ctx) -> Form {
    let enabled = ctx.verge.enable_external_controller.unwrap_or(false);
    let secret = ctx.clash.get_client_info().secret.map(|secret| secret.to_string());
    Form::new("外部控制", FormKind::Controller { was_enabled: enabled })
        .note("供其他面板通过 HTTP 连接内核。本程序自己走 Unix 套接字，不依赖它。保存后内核会重启。")
        .toggle("enabled", "启用外部控制器", enabled, "")
        .text(
            "address",
            "外部控制器监听地址",
            &controller_address(ctx),
            "必填，例如 127.0.0.1:9097",
        )
        .text("secret", "API 访问密钥", &secret.unwrap_or_default(), "必填")
}

const MISSING_INTERFACE: &str = "不在本机";

/// “监听地址”里可以选的地址和它们的标签：各网卡上的地址，以及已选中但本机现在没有的地址。
fn listen_options(interfaces: &[Interface], current: &Listen) -> Vec<(IpAddr, String)> {
    let mut options: Vec<(IpAddr, String)> = Vec::new();
    for interface in interfaces {
        if !options.iter().any(|(addr, _)| *addr == interface.addr) {
            options.push((interface.addr, interface.name.clone()));
        }
    }
    if let Listen::Addresses(selected) = current {
        for addr in selected {
            if !options.iter().any(|(known, _)| known == addr) {
                options.push((*addr, MISSING_INTERFACE.to_owned()));
            }
        }
    }
    options
}

fn prefixes_text(prefixes: &[Prefix]) -> String {
    prefixes.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

fn lan_form(current: &LanSettings, interfaces: &[Interface]) -> Form {
    let options = listen_options(interfaces, &current.listen);
    let mut networks: Vec<String> = Vec::new();
    for interface in interfaces {
        let network = interface.network().to_string();
        if !networks.contains(&network) {
            networks.push(network);
        }
    }
    let mut note = "保存后立即生效，不需要重启内核。".to_owned();
    if !networks.is_empty() {
        note.push_str(&format!("本机所在的网段：{}。", networks.join("、")));
    }
    if current.accounts.len() > 1 {
        note.push_str(&format!(
            "配置里另有 {} 个账号，这里只修改第一个。",
            current.accounts.len() - 1
        ));
    }
    let account = current.accounts.first();
    let kind = FormKind::Lan {
        addresses: options.iter().map(|(addr, _)| *addr).collect(),
    };
    let mut form = Form::new("局域网连接", kind)
        .note(&note)
        .toggle(
            "allow_lan",
            "允许局域网连接",
            current.allow_lan,
            "关闭时代理端口只在 127.0.0.1 上监听",
        )
        .section("监听地址（127.0.0.1 始终监听）")
        .check(
            "listen",
            "全部地址",
            "本机的所有地址",
            current.listen == Listen::All,
            true,
            "在本机所有地址上监听，包括以后新增的网卡。选中下面的地址后自动取消",
        );
    for (addr, label) in &options {
        let selected = matches!(&current.listen, Listen::Addresses(selected) if selected.contains(addr));
        form = form.check(
            "listen",
            label,
            &addr.to_string(),
            selected,
            false,
            "选中后只在 127.0.0.1 和选中的地址上监听，可以选多个",
        );
    }
    form.section("来源限制")
        .text(
            "allowed",
            "允许的来源 IP 段",
            &prefixes_text(&current.allowed),
            "如 192.168.1.0/24，多个用逗号分隔；留空表示不限制。127.0.0.1 会自动加入",
        )
        .text(
            "disallowed",
            "禁止的来源 IP 段",
            &prefixes_text(&current.disallowed),
            "多个用逗号分隔；优先于允许的来源",
        )
        .section("代理验证")
        .text(
            "user",
            "用户名",
            account.map_or("", |account| account.user.as_str()),
            "用户名和密码都留空表示不需要验证",
        )
        .text(
            "password",
            "密码",
            account.map_or("", |account| account.password.as_str()),
            "HTTP 和 SOCKS5 代理共用。密码以明文保存在 config.yaml 里",
        )
        .toggle(
            "skip_local",
            "本机免验证",
            current.skip_local_auth,
            "本机上的程序连接代理时不需要用户名和密码",
        )
}

pub(crate) fn lan(ctx: &Ctx) -> Form {
    lan_form(&LanSettings::read(ctx.clash_config(), &ctx.verge), &netif::interfaces())
}

fn parse_prefixes(text: &str) -> Result<Vec<Prefix>, String> {
    text.split(|ch: char| ch == ',' || ch == '，' || ch.is_whitespace())
        .filter(|part| !part.is_empty())
        .map(|part| Prefix::parse(part).ok_or_else(|| format!("无效的 IP 段: {part}，应为 192.168.1.0/24 这样的格式")))
        .collect()
}

/// 表单里填的局域网设置。表单没有涉及的部分沿用 `current`。
fn lan_settings(form: &Form, addresses: &[IpAddr], current: &LanSettings) -> Result<LanSettings, String> {
    let selected: Vec<IpAddr> = addresses
        .iter()
        .zip(form.check_values("listen"))
        .filter(|(_, checked)| *checked)
        .map(|(addr, _)| *addr)
        .collect();
    let user = form.text_value("user");
    let password = form.text_value("password");
    let accounts = if user.is_empty() && password.is_empty() {
        Vec::new()
    } else {
        let mut accounts = current.accounts.clone();
        let account = Account { user, password };
        match accounts.first_mut() {
            Some(first) => *first = account,
            None => accounts.push(account),
        }
        accounts
    };
    Ok(LanSettings {
        allow_lan: form.toggle_value("allow_lan"),
        listen: if selected.is_empty() {
            Listen::All
        } else {
            Listen::Addresses(selected)
        },
        allowed: parse_prefixes(&form.text_value("allowed"))?,
        disallowed: parse_prefixes(&form.text_value("disallowed"))?,
        accounts,
        skip_local_auth: form.toggle_value("skip_local"),
        skip_extra: current.skip_extra.clone(),
    })
}

pub(crate) fn tunnel() -> Form {
    Form::new("添加新隧道", FormKind::Tunnel)
        .note("把本机的一个端口转发到目标地址，流量经内核发出。")
        .choice("network", "协议", options(&TUNNEL_NETWORKS), 0, "")
        .text("local_addr", "本地监听地址", "127.0.0.1", "只能是本机或内网地址")
        .text("local_port", "本地监听端口", "", "")
        .text("target_addr", "目标地址", "", "IP 或域名")
        .text("target_port", "目标端口", "", "")
        .text("proxy", "代理", "", "可选。代理组或节点的名称，留空则跟随当前配置")
}

fn sequence_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::Sequence(items)) => items.iter().map(scalar_text).collect::<Vec<_>>().join(", "),
        Some(other) => scalar_text(other),
        None => String::new(),
    }
}

fn scalar_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// `domain=server1;server2, domain2=server` 这样的写法。值是数组时用分号连接。
fn pairs_text(value: Option<&Value>) -> String {
    let Some(Value::Mapping(mapping)) = value else {
        return String::new();
    };
    mapping
        .iter()
        .map(|(key, value)| {
            let value = match value {
                Value::Sequence(items) => items.iter().map(scalar_text).collect::<Vec<_>>().join(";"),
                other => scalar_text(other),
            };
            format!("{}={value}", scalar_text(key))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_list(text: &str) -> Value {
    Value::Sequence(
        text.split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(|item| Value::String(item.to_owned()))
            .collect(),
    )
}

/// 域名服务器策略。键里可以有逗号（如 `geosite:cn,private`），所以先找等号，
/// 等号后面到下一个逗号为止是服务器列表，与上游的正则相同。
fn parse_nameserver_policy(text: &str) -> Mapping {
    let mut policy = Mapping::new();
    let mut rest = text;
    while let Some((domain, after)) = rest.split_once('=') {
        let (servers, remaining) = after.split_once(',').unwrap_or((after, ""));
        rest = remaining;
        let domain = domain.trim();
        let servers: Vec<Value> = servers
            .split(';')
            .map(str::trim)
            .filter(|server| !server.is_empty())
            .map(|server| Value::String(server.to_owned()))
            .collect();
        if !domain.is_empty() && !servers.is_empty() {
            policy.insert(domain.into(), Value::Sequence(servers));
        }
    }
    policy
}

/// `domain=ip` 或 `domain=ip1;ip2`。带分号的值保存为数组。
fn parse_hosts(text: &str) -> Mapping {
    let mut hosts = Mapping::new();
    for item in text.split(',') {
        let Some((domain, value)) = item.trim().split_once('=') else {
            continue;
        };
        let (domain, value) = (domain.trim(), value.trim());
        if domain.is_empty() || value.is_empty() {
            continue;
        }
        let value = if value.contains(';') {
            Value::Sequence(
                value
                    .split(';')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(|part| Value::String(part.to_owned()))
                    .collect(),
            )
        } else {
            Value::String(value.to_owned())
        };
        hosts.insert(domain.into(), value);
    }
    hosts
}

fn saved_dns_config() -> Mapping {
    dirs::app_home_dir()
        .ok()
        .and_then(|home| std::fs::read_to_string(home.join(DNS_CONFIG)).ok())
        .and_then(|content| serde_yaml_ng::from_str::<Mapping>(&content).ok())
        .unwrap_or_else(default_dns_config)
}

fn sub_mapping(mapping: &Mapping, key: &str) -> Mapping {
    match mapping.get(key) {
        Some(Value::Mapping(inner)) => inner.clone(),
        _ => Mapping::new(),
    }
}

pub(crate) fn dns() -> Form {
    dns_form(&saved_dns_config())
}

fn dns_form(saved: &Mapping) -> Form {
    let defaults = sub_mapping(&default_dns_config(), "dns");
    let dns = sub_mapping(saved, "dns");
    let filter = sub_mapping(&dns, "fallback-filter");
    let default_filter = sub_mapping(&defaults, "fallback-filter");

    let value = |key: &str| dns.get(key).or_else(|| defaults.get(key));
    let flag = |key: &str| value(key).and_then(Value::as_bool).unwrap_or(false);
    let string = |key: &str| value(key).map(scalar_text).unwrap_or_default();
    let choice = |key: &str, choices: &[&str]| {
        let current = string(key);
        choices.iter().position(|choice| *choice == current).unwrap_or(0)
    };
    let filter_value = |key: &str| filter.get(key).or_else(|| default_filter.get(key));

    Form::new("DNS 覆写", FormKind::Dns)
        .note("如果你不清楚这里的设置请不要修改，并保持 DNS 覆写关闭。DNS 覆写开关按订阅独立保存，仅对对应订阅生效。")
        .section("DNS 设置")
        .toggle("enable", "启用 DNS", flag("enable"), "")
        .text("listen", "DNS 监听地址", &string("listen"), "")
        .choice(
            "enhanced-mode",
            "增强模式",
            options(&ENHANCED_MODES),
            choice("enhanced-mode", &ENHANCED_MODES),
            "",
        )
        .text("fake-ip-range", "Fake IP 范围", &string("fake-ip-range"), "")
        .text("fake-ip-range6", "Fake IP 范围 (IPv6)", &string("fake-ip-range6"), "")
        .choice(
            "fake-ip-filter-mode",
            "Fake IP 过滤模式",
            options(&FAKE_IP_FILTER_MODES),
            choice("fake-ip-filter-mode", &FAKE_IP_FILTER_MODES),
            "",
        )
        .toggle("ipv6", "IPv6", flag("ipv6"), "启用 IPv6 DNS 解析")
        .toggle(
            "prefer-h3",
            "优先使用 HTTP/3",
            flag("prefer-h3"),
            "DNS DOH 使用 HTTP/3 协议",
        )
        .toggle(
            "respect-rules",
            "遵循路由规则",
            flag("respect-rules"),
            "DNS 连接遵循路由规则",
        )
        .toggle(
            "use-hosts",
            "使用 Hosts",
            flag("use-hosts"),
            "启用通过 hosts 文件解析域名",
        )
        .toggle(
            "use-system-hosts",
            "使用系统 Hosts",
            flag("use-system-hosts"),
            "启用通过系统 hosts 文件解析域名",
        )
        .toggle(
            "direct-nameserver-follow-policy",
            "直连域名服务器遵循策略",
            flag("direct-nameserver-follow-policy"),
            "是否遵循 nameserver-policy 设置",
        )
        .text(
            "default-nameserver",
            "默认域名服务器",
            &sequence_text(value("default-nameserver")),
            "用于解析 DNS 服务器的默认 DNS 服务器，用逗号分隔",
        )
        .text(
            "nameserver",
            "域名服务器",
            &sequence_text(value("nameserver")),
            "DNS 服务器列表，用逗号分隔",
        )
        .text(
            "fallback",
            "回退服务器",
            &sequence_text(value("fallback")),
            "回退 DNS 服务器列表，用逗号分隔",
        )
        .text(
            "proxy-server-nameserver",
            "代理节点 DNS",
            &sequence_text(value("proxy-server-nameserver")),
            "仅用于解析代理节点的域名，用逗号分隔",
        )
        .text(
            "direct-nameserver",
            "直连域名服务器",
            &sequence_text(value("direct-nameserver")),
            "直连出口域名解析服务器，支持 system 关键字，用逗号分隔",
        )
        .text(
            "fake-ip-filter",
            "Fake IP 过滤",
            &sequence_text(value("fake-ip-filter")),
            "跳过 Fake IP 解析的域名，用逗号分隔",
        )
        .text(
            "nameserver-policy",
            "域名服务器策略",
            &pairs_text(value("nameserver-policy")),
            "格式: domain=server1;server2，多条用逗号分隔",
        )
        .section("回退过滤设置")
        .toggle(
            "geoip",
            "GeoIP 过滤",
            filter_value("geoip").and_then(Value::as_bool).unwrap_or(true),
            "启用 GeoIP 回退过滤",
        )
        .text(
            "geoip-code",
            "GeoIP 国家代码",
            &filter_value("geoip-code").map(scalar_text).unwrap_or_default(),
            "",
        )
        .text(
            "ipcidr",
            "回退 IP CIDR",
            &sequence_text(filter_value("ipcidr")),
            "不使用回退服务器的 IP CIDR，用逗号分隔",
        )
        .text(
            "domain",
            "回退域名",
            &sequence_text(filter_value("domain")),
            "使用回退服务器的域名，用逗号分隔",
        )
        .section("Hosts 设置")
        .text(
            "hosts",
            "Hosts",
            &pairs_text(saved.get("hosts")),
            "格式: domain=ip，多个 IP 用分号分隔，多条用逗号分隔",
        )
}

fn dns_action(form: &Form) -> Action {
    let mut dns = Mapping::new();
    for key in [
        "enable",
        "prefer-h3",
        "respect-rules",
        "use-hosts",
        "use-system-hosts",
        "ipv6",
        "direct-nameserver-follow-policy",
    ] {
        dns.insert(key.into(), form.toggle_value(key).into());
    }
    for key in ["listen", "fake-ip-range", "fake-ip-range6"] {
        dns.insert(key.into(), form.text_value(key).into());
    }
    dns.insert(
        "enhanced-mode".into(),
        ENHANCED_MODES[form.choice_value("enhanced-mode").min(ENHANCED_MODES.len() - 1)].into(),
    );
    dns.insert(
        "fake-ip-filter-mode".into(),
        FAKE_IP_FILTER_MODES[form
            .choice_value("fake-ip-filter-mode")
            .min(FAKE_IP_FILTER_MODES.len() - 1)]
        .into(),
    );
    for key in [
        "fake-ip-filter",
        "default-nameserver",
        "nameserver",
        "fallback",
        "proxy-server-nameserver",
        "direct-nameserver",
    ] {
        dns.insert(key.into(), parse_list(&form.text_value(key)));
    }
    dns.insert(
        "nameserver-policy".into(),
        Value::Mapping(parse_nameserver_policy(&form.text_value("nameserver-policy"))),
    );
    dns.insert(
        "fallback-filter".into(),
        Value::Mapping(Mapping::from_iter([
            ("geoip".into(), form.toggle_value("geoip").into()),
            ("geoip-code".into(), form.text_value("geoip-code").into()),
            ("ipcidr".into(), parse_list(&form.text_value("ipcidr"))),
            ("domain".into(), parse_list(&form.text_value("domain"))),
        ])),
    );
    Action::SaveDns {
        dns,
        hosts: parse_hosts(&form.text_value("hosts")),
    }
}

fn parse_port(text: &str) -> Option<u16> {
    text.trim().parse::<u16>().ok().filter(|port| *port != 0)
}

fn strip_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host)
}

fn is_hostname(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
        })
}

/// 目标地址：localhost、IP 或域名。IPv6 可以带方括号。
fn normalize_host(value: &str) -> Option<String> {
    let host = value.trim();
    if host.is_empty() {
        return None;
    }
    if host.eq_ignore_ascii_case("localhost") {
        return Some("localhost".to_owned());
    }
    let bare = strip_brackets(host);
    if bare.parse::<IpAddr>().is_ok() {
        return Some(bare.to_owned());
    }
    is_hostname(host).then(|| host.to_owned())
}

/// 本地监听地址只能是本机或内网地址，避免把隧道暴露到公网。
fn normalize_listen_host(value: &str) -> Option<String> {
    let host = normalize_host(value)?;
    if host == "localhost" {
        return Some(host);
    }
    let allowed = match host.parse::<IpAddr>().ok()? {
        IpAddr::V4(address) => address.is_unspecified() || address.is_loopback() || address.is_private(),
        IpAddr::V6(address) => {
            address.is_unspecified()
                || address.is_loopback()
                || address.is_unique_local()
                || address.is_unicast_link_local()
        }
    };
    allowed.then_some(host)
}

fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// 配置里已有的隧道。
pub(crate) fn tunnels(ctx: &Ctx) -> Vec<Value> {
    match ctx.clash_config().get("tunnels") {
        Some(Value::Sequence(tunnels)) => tunnels.clone(),
        _ => Vec::new(),
    }
}

struct Tunnel {
    networks: Vec<&'static str>,
    address: String,
    target: String,
    proxy: Option<String>,
}

impl Tunnel {
    fn into_value(self) -> Value {
        let mut entry = Mapping::from_iter([
            (
                "network".into(),
                Value::Sequence(self.networks.into_iter().map(Value::from).collect()),
            ),
            ("address".into(), self.address.into()),
            ("target".into(), self.target.into()),
        ]);
        if let Some(proxy) = self.proxy {
            entry.insert("proxy".into(), proxy.into());
        }
        Value::Mapping(entry)
    }
}

fn parse_tunnel(form: &Form) -> Result<Tunnel, String> {
    let local_addr = form.text_value("local_addr");
    let local_port = form.text_value("local_port");
    let target_addr = form.text_value("target_addr");
    let target_port = form.text_value("target_port");
    if [&local_addr, &local_port, &target_addr, &target_port]
        .iter()
        .any(|value| value.is_empty())
    {
        return Err("请完整填写隧道信息".to_owned());
    }
    let local_host = normalize_listen_host(&local_addr).ok_or("无效的本地监听地址")?;
    let local_port = parse_port(&local_port).ok_or("无效的本地监听端口")?;
    let target_host = normalize_host(&target_addr).ok_or("无效的目标地址")?;
    let target_port = parse_port(&target_port).ok_or("无效的目标端口")?;
    let networks = match TUNNEL_NETWORKS[form.choice_value("network").min(TUNNEL_NETWORKS.len() - 1)] {
        "tcp" => vec!["tcp"],
        "udp" => vec!["udp"],
        _ => vec!["tcp", "udp"],
    };
    let proxy = form.text_value("proxy");
    Ok(Tunnel {
        networks,
        address: host_port(&local_host, local_port),
        target: host_port(&target_host, target_port),
        proxy: (!proxy.is_empty()).then_some(proxy),
    })
}

/// 监听地址现在能不能绑定。绑定成功后立刻释放。
fn listener_available(address: &str, networks: &[&str]) -> bool {
    networks.iter().all(|network| match *network {
        "udp" => UdpSocket::bind(address).is_ok(),
        _ => TcpListener::bind(address).is_ok(),
    })
}

fn required_port(form: &Form, id: &str) -> Result<u16, String> {
    parse_port(&form.text_value(id)).ok_or_else(|| INVALID_PORT.to_owned())
}

/// 校验表单并生成要执行的操作。`Ok(None)` 表示没有改动，直接关闭表单。
pub(crate) fn submit(form: &Form, ctx: &Ctx) -> Result<Option<Action>, String> {
    match &form.kind {
        FormKind::Import => {
            let source = form.text_value("source");
            if source.is_empty() {
                return Err("订阅链接不能为空".to_owned());
            }
            Ok(Some(Action::ImportProfile(source)))
        }
        FormKind::EditProfile { uid, remote } => {
            let name = form.text_value("name");
            if name.is_empty() {
                return Err("名称不能为空".to_owned());
            }
            let (url, update_interval) = if *remote {
                let url = form.text_value("url");
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    return Err("无效的订阅链接，请输入以 http:// 或 https:// 开头的地址".to_owned());
                }
                let interval = form
                    .text_value("interval")
                    .parse::<u64>()
                    .map_err(|_| "更新间隔应为不小于 0 的整数（分钟）".to_owned())?;
                (Some(url), interval)
            } else {
                (None, 0)
            };
            Ok(Some(Action::EditProfile {
                uid: uid.clone(),
                edit: ProfileEdit {
                    name,
                    url,
                    update_interval,
                },
            }))
        }
        FormKind::Ports => {
            let listener = |enabled: &str, port: &str| -> Result<ToggleableProxyPort, String> {
                Ok(ToggleableProxyPort {
                    enabled: form.toggle_value(enabled),
                    port: required_port(form, port)?,
                })
            };
            let settings = ProxyPortSettings {
                mixed_port: required_port(form, "mixed")?,
                socks: listener("socks_on", "socks")?,
                http: listener("http_on", "http")?,
                redir: listener("redir_on", "redir")?,
                tproxy: listener("tproxy_on", "tproxy")?,
            };
            settings.validate().map_err(|error| error.to_string())?;
            if settings == current_ports(ctx) {
                return Ok(None);
            }
            Ok(Some(Action::SavePorts(settings)))
        }
        FormKind::Controller { was_enabled } => {
            let enabled = form.toggle_value("enabled");
            let address = form.text_value("address");
            let secret = form.text_value("secret");
            if enabled {
                if address.is_empty() {
                    return Err("控制器地址不能为空".to_owned());
                }
                let full = if address.starts_with(':') {
                    format!("127.0.0.1{address}")
                } else {
                    address.clone()
                };
                if full.parse::<SocketAddr>().is_err() {
                    return Err("控制器地址无效，应为 IP:端口，例如 127.0.0.1:9097".to_owned());
                }
                if secret.is_empty() {
                    return Err("访问密钥不能为空".to_owned());
                }
            }
            let unchanged = enabled == *was_enabled
                && (!enabled
                    || (address == controller_address(ctx)
                        && Some(secret.as_str()) == ctx.clash.get_client_info().secret.as_deref()));
            if unchanged {
                return Ok(None);
            }
            Ok(Some(Action::SaveController {
                enabled,
                enabled_changed: enabled != *was_enabled,
                address,
                secret,
            }))
        }
        FormKind::Lan { addresses } => {
            let current = LanSettings::read(ctx.clash_config(), &ctx.verge);
            let settings = lan_settings(form, addresses, &current)?;
            settings.validate()?;
            if settings == current {
                return Ok(None);
            }
            Ok(Some(Action::SaveLan(Box::new(settings))))
        }
        FormKind::Dns => Ok(Some(dns_action(form))),
        FormKind::Tunnel => {
            let tunnel = parse_tunnel(form)?;
            if let Some(proxy) = &tunnel.proxy
                && let Some(proxies) = &ctx.proxies
                && !proxies.names.contains(proxy)
            {
                return Err(format!("没有名为 {proxy} 的代理组或节点"));
            }
            if !listener_available(&tunnel.address, &tunnel.networks) {
                return Err(format!("本地监听地址 {} 无法使用，端口可能已被占用", tunnel.address));
            }
            let mut tunnels = tunnels(ctx);
            tunnels.push(tunnel.into_value());
            Ok(Some(Action::SaveTunnels(tunnels)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaml(text: &str) -> Value {
        serde_yaml_ng::from_str(text).unwrap_or(Value::Null)
    }

    #[test]
    fn policy_keys_may_contain_commas() {
        let policy = parse_nameserver_policy("geosite:cn,private=223.5.5.5;119.29.29.29, +.google.com = 8.8.8.8");
        assert_eq!(
            Value::Mapping(policy.clone()),
            yaml("{'geosite:cn,private': [223.5.5.5, 119.29.29.29], '+.google.com': [8.8.8.8]}")
        );
        assert_eq!(
            pairs_text(Some(&Value::Mapping(policy))),
            "geosite:cn,private=223.5.5.5;119.29.29.29, +.google.com=8.8.8.8"
        );
        assert!(parse_nameserver_policy("").is_empty());
        assert!(parse_nameserver_policy("no equals sign").is_empty());
    }

    #[test]
    fn hosts_with_several_addresses_become_lists() {
        let hosts = parse_hosts("a.com=1.1.1.1, b.com=1.1.1.1;2.2.2.2, broken, =3.3.3.3");
        assert_eq!(
            Value::Mapping(hosts.clone()),
            yaml("{a.com: 1.1.1.1, b.com: [1.1.1.1, 2.2.2.2]}")
        );
        assert_eq!(
            pairs_text(Some(&Value::Mapping(hosts))),
            "a.com=1.1.1.1, b.com=1.1.1.1;2.2.2.2"
        );
    }

    #[test]
    fn lists_round_trip_through_their_text_form() {
        let list = parse_list(" 8.8.8.8 ,, https://doh.pub/dns-query ");
        assert_eq!(list, yaml("[8.8.8.8, 'https://doh.pub/dns-query']"));
        assert_eq!(sequence_text(Some(&list)), "8.8.8.8, https://doh.pub/dns-query");
        assert_eq!(parse_list("  "), Value::Sequence(Vec::new()));
    }

    #[test]
    fn tunnels_only_listen_on_local_or_private_addresses() {
        for allowed in [
            "localhost",
            "127.0.0.1",
            "0.0.0.0",
            "192.168.1.2",
            "10.0.0.1",
            "::1",
            "[::]",
            "fd00::1",
            "fe80::1",
        ] {
            assert!(normalize_listen_host(allowed).is_some(), "{allowed}");
        }
        for rejected in ["8.8.8.8", "example.com", "2001:4860:4860::8888", "", "bad host"] {
            assert!(normalize_listen_host(rejected).is_none(), "{rejected}");
        }
    }

    #[test]
    fn targets_may_be_addresses_or_host_names() {
        assert_eq!(normalize_host(" Example.com ").as_deref(), Some("Example.com"));
        assert_eq!(normalize_host("[2001:db8::1]").as_deref(), Some("2001:db8::1"));
        assert_eq!(normalize_host("LOCALHOST").as_deref(), Some("localhost"));
        assert_eq!(normalize_host("-bad.com"), None);
        assert_eq!(normalize_host("a..b"), None);
        assert_eq!(host_port("2001:db8::1", 53), "[2001:db8::1]:53");
        assert_eq!(host_port("1.1.1.1", 53), "1.1.1.1:53");
    }

    fn fill(form: &mut Form, id: &str, value: &str) {
        use super::super::{input::TextInput, modal::FieldValue};
        for field in &mut form.fields {
            if field.id == id {
                field.value = FieldValue::Text(TextInput::new(value));
            }
        }
    }

    fn check(form: &mut Form, text: &str) {
        use super::super::modal::FieldValue;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let Some(index) = form
            .fields
            .iter()
            .position(|field| matches!(&field.value, FieldValue::Check { text: shown, .. } if shown == text))
        else {
            panic!("no check named {text}");
        };
        form.focus = index;
        form.key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
    }

    #[test]
    fn the_lan_form_round_trips_and_keeps_what_it_does_not_show() {
        let config: Mapping = serde_yaml_ng::from_str(
            "{allow-lan: true, bind-address: '*', lan-allowed-ips: [192.168.1.0/24, 127.0.0.0/8, '::1/128'], \
             authentication: ['alice:pw:with:colons', 'bob:secret'], skip-auth-prefixes: [127.0.0.0/8, '::1/128', 172.16.0.0/12]}",
        )
        .unwrap_or_default();
        let verge = crate::config::IVerge {
            lan_bind_addresses: Some(vec!["10.9.8.7".into()]),
            ..Default::default()
        };
        let current = LanSettings::read(&config, &verge);
        let interfaces = [
            Interface {
                name: "eth0".to_owned(),
                addr: IpAddr::from([192, 168, 1, 2]),
                bits: 24,
            },
            Interface {
                name: "wlan0".to_owned(),
                addr: IpAddr::from([10, 0, 0, 3]),
                bits: 24,
            },
        ];
        let mut form = lan_form(&current, &interfaces);
        let FormKind::Lan { addresses } = form.kind.clone() else {
            return;
        };
        // 已选中的地址不在任何网卡上时保留为一项，不会被悄悄丢掉。
        assert_eq!(
            addresses,
            [
                IpAddr::from([192, 168, 1, 2]),
                IpAddr::from([10, 0, 0, 3]),
                IpAddr::from([10, 9, 8, 7])
            ]
        );
        assert_eq!(form.check_values("listen"), [false, false, true]);
        assert_eq!(form.text_value("allowed"), "192.168.1.0/24");
        assert_eq!(form.text_value("password"), "pw:with:colons");
        assert_eq!(lan_settings(&form, &addresses, &current).as_ref(), Ok(&current));

        // 可以同时选多个地址；全部取消后回到“全部地址”。
        check(&mut form, "192.168.1.2");
        check(&mut form, "10.0.0.3");
        check(&mut form, "10.9.8.7");
        assert!(lan_settings(&form, &addresses, &current).is_ok_and(|settings| {
            settings.listen == Listen::Addresses(vec![IpAddr::from([192, 168, 1, 2]), IpAddr::from([10, 0, 0, 3])])
        }));
        check(&mut form, "192.168.1.2");
        check(&mut form, "10.0.0.3");
        assert!(lan_settings(&form, &addresses, &current).is_ok_and(|settings| settings.listen == Listen::All));

        fill(&mut form, "allowed", "192.168.1.0/24，10.0.0.5 fd00::/8");
        fill(&mut form, "password", "new");
        let edited = lan_settings(&form, &addresses, &current).unwrap_or_else(|_| current.clone());
        assert_eq!(prefixes_text(&edited.allowed), "192.168.1.0/24, 10.0.0.5/32, fd00::/8");
        assert_eq!(edited.accounts.len(), 2);
        assert_eq!(edited.accounts[0].password, "new");
        assert_eq!(edited.accounts[1].user, "bob");
        assert_eq!(prefixes_text(&edited.skip_extra), "172.16.0.0/12");

        fill(&mut form, "user", "");
        fill(&mut form, "password", "");
        assert!(lan_settings(&form, &addresses, &current).is_ok_and(|settings| settings.accounts.is_empty()));
        fill(&mut form, "disallowed", "192.168.1.300/24");
        assert!(lan_settings(&form, &addresses, &current).is_err());
    }

    #[test]
    fn a_tunnel_form_reports_the_first_problem() {
        let mut form = tunnel();
        assert_eq!(parse_tunnel(&form).err().as_deref(), Some("请完整填写隧道信息"));
        fill(&mut form, "local_port", "6553");
        fill(&mut form, "target_addr", "8.8.8.8");
        fill(&mut form, "target_port", "99999");
        assert_eq!(parse_tunnel(&form).err().as_deref(), Some("无效的目标端口"));
        fill(&mut form, "target_port", "53");
        fill(&mut form, "local_addr", "1.2.3.4");
        assert_eq!(parse_tunnel(&form).err().as_deref(), Some("无效的本地监听地址"));
        fill(&mut form, "local_addr", "::1");
        let tunnel = parse_tunnel(&form).map(Tunnel::into_value).unwrap_or(Value::Null);
        assert_eq!(
            tunnel,
            yaml("{network: [tcp, udp], address: '[::1]:6553', target: '8.8.8.8:53'}")
        );
    }

    #[test]
    fn the_dns_form_saves_back_what_it_was_given() {
        let defaults = default_dns_config();
        let Action::SaveDns { dns, hosts } = dns_action(&dns_form(&defaults)) else {
            return;
        };
        assert_eq!(Some(&Value::Mapping(dns)), defaults.get("dns"));
        assert!(hosts.is_empty());

        // 文件里缺少的键用默认值补上，已有的值保持不变。
        let partial: Mapping = serde_yaml_ng::from_str(
            "{dns: {enhanced-mode: redir-host, nameserver: [1.1.1.1], nameserver-policy: {'+.cn': [223.5.5.5]}}, \
             hosts: {a.com: 1.2.3.4}}",
        )
        .unwrap_or_default();
        let Action::SaveDns { dns, hosts } = dns_action(&dns_form(&partial)) else {
            return;
        };
        assert_eq!(dns.get("enhanced-mode"), Some(&yaml("redir-host")));
        assert_eq!(dns.get("nameserver"), Some(&yaml("[1.1.1.1]")));
        assert_eq!(dns.get("nameserver-policy"), Some(&yaml("{'+.cn': [223.5.5.5]}")));
        assert_eq!(dns.get("listen"), Some(&yaml("':53'")));
        assert_eq!(Value::Mapping(hosts), yaml("{a.com: 1.2.3.4}"));
    }
}
