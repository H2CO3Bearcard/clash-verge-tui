//! 页面用到的数据，以及从内核和网络读取它们的函数。

use crate::{
    config::Config,
    core::{CoreManager, handle::Handle},
    feat::proxy_view::load_proxy_view,
    utils::network::{NetworkManager, ProxyType},
};
use clash_verge_proxy_view::{ProxyGroupView, ProxyMemberRef, ProxyNodeSource, ProxyProviderVehicleType, ProxyViewV1};
use std::collections::{HashMap, HashSet};

/// 可以手动选节点的代理组类型，与上游代理页相同。
const SELECTABLE_GROUP_TYPES: [&str; 3] = ["Selector", "URLTest", "Fallback"];

/// 延迟测试该走哪个接口。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Group,
    Core,
    Provider(String),
    Unresolved,
}

#[derive(Clone, Debug)]
pub(crate) struct Member {
    pub name: String,
    pub kind: String,
    pub target: Target,
    /// 内核记录的最近一次延迟
    pub history: Option<u16>,
}

#[derive(Clone, Debug)]
pub(crate) struct Group {
    pub name: String,
    pub kind: String,
    pub now: String,
    pub fixed: String,
    pub test_url: Option<String>,
    pub hidden: bool,
    pub members: Vec<Member>,
}

impl Group {
    pub(crate) fn selectable(&self) -> bool {
        SELECTABLE_GROUP_TYPES.contains(&self.kind.as_str())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ProxyProvider {
    pub name: String,
    pub vehicle: &'static str,
    pub updated_at: Option<String>,
    pub used: u64,
    pub total: u64,
    pub expire: i64,
    pub count: usize,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Proxies {
    pub groups: Vec<Group>,
    pub global: Option<Group>,
    pub providers: Vec<ProxyProvider>,
    /// 所有代理组和节点的名称，流量隧道用它检查填写的代理是否存在
    pub names: HashSet<String>,
}

impl Proxies {
    fn from_view(view: &ProxyViewV1) -> Self {
        let group_info: HashMap<&str, (&str, Option<u16>)> = view
            .groups
            .iter()
            .chain(view.global.as_ref())
            .map(|group| {
                (
                    group.name.as_str(),
                    (group.proxy_type.as_str(), group.history.last().map(|entry| entry.delay)),
                )
            })
            .collect();
        let convert = |group: &ProxyGroupView| Group {
            name: group.name.to_string(),
            kind: group.proxy_type.to_string(),
            now: group.now.as_ref().map(ToString::to_string).unwrap_or_default(),
            fixed: group.fixed.as_ref().map(ToString::to_string).unwrap_or_default(),
            test_url: group
                .test_url
                .as_ref()
                .map(ToString::to_string)
                .filter(|url| !url.is_empty()),
            hidden: group.hidden.unwrap_or(false),
            members: group
                .members
                .iter()
                .map(|member| match member {
                    ProxyMemberRef::Group { name } => {
                        let (kind, history) = group_info.get(name.as_str()).copied().unwrap_or(("", None));
                        Member {
                            name: name.to_string(),
                            kind: kind.to_owned(),
                            target: Target::Group,
                            history,
                        }
                    }
                    ProxyMemberRef::Node { name, record_id } => match view.records.get(record_id) {
                        Some(record) => Member {
                            name: name.to_string(),
                            kind: record.proxy_type.to_string(),
                            target: match &record.source {
                                ProxyNodeSource::Core { .. } => Target::Core,
                                ProxyNodeSource::Provider { provider_name, .. } => {
                                    Target::Provider(provider_name.to_string())
                                }
                            },
                            history: record.history.last().map(|entry| entry.delay),
                        },
                        None => Member {
                            name: name.to_string(),
                            kind: String::new(),
                            target: Target::Unresolved,
                            history: None,
                        },
                    },
                    ProxyMemberRef::Unresolved { name, .. } => Member {
                        name: name.to_string(),
                        kind: String::new(),
                        target: Target::Unresolved,
                        history: None,
                    },
                })
                .collect(),
        };

        let groups: Vec<Group> = view.groups.iter().map(convert).collect();
        let global = view.global.as_ref().map(convert);
        let providers = view
            .providers
            .iter()
            .map(|provider| {
                let info = provider.subscription_info.as_ref();
                let amount = |value: i64| u64::try_from(value).unwrap_or(0);
                ProxyProvider {
                    name: provider.name.to_string(),
                    vehicle: match provider.vehicle_type {
                        ProxyProviderVehicleType::Http => "HTTP",
                        ProxyProviderVehicleType::File => "File",
                        ProxyProviderVehicleType::Inline => "Inline",
                    },
                    updated_at: provider.updated_at.as_ref().map(ToString::to_string),
                    used: info.map_or(0, |info| amount(info.upload) + amount(info.download)),
                    total: info.map_or(0, |info| amount(info.total)),
                    expire: info.map_or(0, |info| info.expire),
                    count: provider.proxy_record_ids.len(),
                }
            })
            .collect();
        let names = groups
            .iter()
            .chain(global.as_ref())
            .map(|group| group.name.clone())
            .chain(view.records.values().map(|record| record.name.to_string()))
            .collect();
        Self {
            groups,
            global,
            providers,
            names,
        }
    }
}

pub(crate) async fn load_proxies() -> Option<Proxies> {
    if !CoreManager::global().is_running() {
        return None;
    }
    let runtime = Config::runtime().await.data_arc();
    let mihomo = Handle::mihomo();
    match load_proxy_view(
        runtime.config.as_ref(),
        mihomo.get_proxies(),
        mihomo.get_proxy_providers(),
    )
    .await
    {
        Ok(view) => Some(Proxies::from_view(&view)),
        Err(error) => {
            log::debug!(target: "app", "failed to load proxies: {error}");
            None
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RuleRow {
    pub kind: String,
    pub payload: String,
    pub proxy: String,
    pub size: i32,
}

#[derive(Clone, Debug)]
pub(crate) struct RuleProviderRow {
    pub name: String,
    pub behavior: String,
    pub format: String,
    pub count: u32,
    pub updated_at: String,
    pub vehicle: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RulesData {
    pub rules: Vec<RuleRow>,
    pub providers: Vec<RuleProviderRow>,
}

pub(crate) async fn load_rules() -> Option<RulesData> {
    if !CoreManager::global().is_running() {
        return None;
    }
    let mihomo = Handle::mihomo();
    let (rules, providers) = tokio::join!(mihomo.get_rules(), mihomo.get_rule_providers());
    let rules = match rules {
        Ok(rules) => rules,
        Err(error) => {
            log::debug!(target: "app", "failed to load rules: {error}");
            return None;
        }
    };
    let mut providers: Vec<RuleProviderRow> = providers
        .map(|providers| {
            providers
                .providers
                .into_iter()
                .map(|(name, provider)| RuleProviderRow {
                    name,
                    behavior: provider.behavior.as_str().to_owned(),
                    format: provider.format.as_str().to_owned(),
                    count: provider.rule_count,
                    updated_at: provider.updated_at,
                    vehicle: provider.vehicle_type.as_str().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    providers.sort_by(|a, b| a.name.cmp(&b.name));
    Some(RulesData {
        rules: rules
            .rules
            .into_iter()
            .map(|rule| RuleRow {
                kind: rule.rule_type.as_str().to_owned(),
                payload: rule.payload,
                proxy: rule.proxy,
                size: rule.size,
            })
            .collect(),
        providers,
    })
}

pub(crate) async fn load_version() -> Option<String> {
    if !CoreManager::global().is_running() {
        return None;
    }
    Handle::mihomo().get_version().await.ok().map(|version| version.version)
}

/// 正式版和预览版内核各自已安装的版本。
pub(crate) async fn load_core_versions() -> [Option<String>; 2] {
    let [release, alpha] = crate::config::IVerge::VALID_CLASH_CORES else {
        return [None, None];
    };
    let (release, alpha) = tokio::join!(
        crate::feat::core_upgrade::installed_core_version(release),
        crate::feat::core_upgrade::installed_core_version(alpha)
    );
    [release, alpha]
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct IpInfo {
    pub ip: String,
    pub country_code: String,
    pub country: String,
    pub region: String,
    pub city: String,
    pub organization: String,
    pub asn: u64,
    pub asn_organization: String,
    pub timezone: String,
}

type Paths = &'static [&'static [&'static str]];

/// 一个 IP 检测服务，以及它的返回值里各字段的位置。
/// 列表和字段映射与 clash-verge-rev `src/services/api.ts` 的 `IP_CHECK_SERVICES` 相同。
struct IpService {
    url: &'static str,
    country_code: Paths,
    country: Paths,
    region: Paths,
    city: Paths,
    organization: Paths,
    asn: Paths,
    asn_organization: Paths,
    timezone: Paths,
}

const IP_SERVICES: [IpService; 6] = [
    IpService {
        url: "https://api.ip.sb/geoip",
        country_code: &[&["country_code"]],
        country: &[&["country"]],
        region: &[&["region"]],
        city: &[&["city"]],
        organization: &[&["organization"], &["isp"]],
        asn: &[&["asn"]],
        asn_organization: &[&["asn_organization"]],
        timezone: &[&["timezone"]],
    },
    IpService {
        url: "https://ipapi.co/json",
        country_code: &[&["country_code"]],
        country: &[&["country_name"]],
        region: &[&["region"]],
        city: &[&["city"]],
        organization: &[&["org"]],
        asn: &[&["asn"]],
        asn_organization: &[&["org"]],
        timezone: &[&["timezone"]],
    },
    IpService {
        url: "https://api.ipapi.is/",
        country_code: &[&["location", "country_code"]],
        country: &[&["location", "country"]],
        region: &[&["location", "state"]],
        city: &[&["location", "city"]],
        organization: &[&["asn", "org"], &["company", "name"]],
        asn: &[&["asn", "asn"]],
        asn_organization: &[&["asn", "org"]],
        timezone: &[&["location", "timezone"]],
    },
    IpService {
        url: "https://ipwho.is/",
        country_code: &[&["country_code"]],
        country: &[&["country"]],
        region: &[&["region"]],
        city: &[&["city"]],
        organization: &[&["connection", "org"], &["connection", "isp"]],
        asn: &[&["connection", "asn"]],
        asn_organization: &[&["connection", "isp"]],
        timezone: &[&["timezone", "id"]],
    },
    IpService {
        url: "https://ip.api.skk.moe/cf-geoip",
        country_code: &[&["country"]],
        country: &[&["country"]],
        region: &[&["region"]],
        city: &[&["city"]],
        organization: &[&["asOrg"]],
        asn: &[&["asn"]],
        asn_organization: &[&["asOrg"]],
        timezone: &[&["timezone"]],
    },
    IpService {
        url: "https://get.geojs.io/v1/ip/geo.json",
        country_code: &[&["country_code"]],
        country: &[&["country"]],
        region: &[&["region"]],
        city: &[&["city"]],
        organization: &[&["organization_name"]],
        asn: &[&["asn"]],
        asn_organization: &[&["organization_name"]],
        timezone: &[&["timezone"]],
    },
];

fn field(value: &serde_json::Value, paths: Paths) -> String {
    paths
        .iter()
        .filter_map(|path| {
            let found = path.iter().try_fold(value, |current, key| current.get(key))?;
            match found {
                serde_json::Value::String(text) => Some(text.trim().to_owned()),
                serde_json::Value::Number(number) => Some(number.to_string()),
                _ => None,
            }
        })
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

impl IpService {
    fn parse(&self, body: &str) -> Option<IpInfo> {
        let value: serde_json::Value = serde_json::from_str(body).ok()?;
        let ip = field(&value, &[&["ip"]]);
        if ip.is_empty() {
            return None;
        }
        Some(IpInfo {
            ip,
            country_code: field(&value, self.country_code),
            country: field(&value, self.country),
            region: field(&value, self.region),
            city: field(&value, self.city),
            organization: field(&value, self.organization),
            asn: field(&value, self.asn).trim_start_matches("AS").parse().unwrap_or(0),
            asn_organization: field(&value, self.asn_organization),
            timezone: field(&value, self.timezone),
        })
    }
}

/// 查询出口 IP。内核运行时经混合端口请求，查到的是代理出口；否则直连。
/// 从随机的一个服务开始依次尝试，每个服务最多等 5 秒。
pub(crate) async fn fetch_ip_info() -> Result<IpInfo, String> {
    let proxy = if CoreManager::global().is_running() {
        ProxyType::Localhost
    } else {
        ProxyType::None
    };
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos() as usize);
    let mut last_error = "暂无可用的 IP 检测服务".to_owned();
    for offset in 0..IP_SERVICES.len() {
        let service = &IP_SERVICES[(start + offset) % IP_SERVICES.len()];
        match NetworkManager::new()
            .get(service.url, proxy, Some(5), None, false)
            .await
        {
            Ok(response) if response.status().is_success() => match service.parse(response.text()) {
                Some(info) => return Ok(info),
                None => last_error = format!("{} 返回的数据无效", service.url),
            },
            Ok(response) => last_error = format!("{} 返回 {}", service.url, response.status()),
            Err(error) => {
                log::debug!(target: "app", "IP service {} failed: {error:#}", service.url);
                last_error = format!("{error}");
            }
        }
    }
    Err(last_error)
}

/// 发行版名称、内核版本和架构，如 `Ubuntu 24.04 LTS · Linux 6.8.0 · aarch64`。
pub(crate) fn os_info() -> String {
    let distribution = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|content| {
            content.lines().find_map(|line| {
                line.strip_prefix("PRETTY_NAME=")
                    .map(|name| name.trim().trim_matches('"').to_owned())
            })
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Linux".to_owned());
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|release| format!(" · Linux {}", release.trim()))
        .unwrap_or_default();
    format!("{distribution}{kernel} · {}", std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_service_maps_its_own_field_names() {
        let sb = r#"{"ip":"1.1.1.1","country_code":"AU","country":"Australia","isp":"Cloudflare","asn":13335,
                     "asn_organization":"Cloudflare, Inc.","timezone":"Australia/Sydney"}"#;
        let info = IP_SERVICES[0].parse(sb).unwrap_or_default();
        assert_eq!((info.ip.as_str(), info.asn), ("1.1.1.1", 13335));
        assert_eq!(info.organization, "Cloudflare");

        let ipapi = r#"{"ip":"8.8.8.8","country_name":"United States","org":"GOOGLE","asn":"AS15169"}"#;
        let info = IP_SERVICES[1].parse(ipapi).unwrap_or_default();
        assert_eq!((info.country.as_str(), info.asn), ("United States", 15169));

        let nested = r#"{"ip":"9.9.9.9","location":{"country_code":"CH","city":"Zurich","timezone":"Europe/Zurich"},
                         "asn":{"asn":19281,"org":"Quad9"}}"#;
        let info = IP_SERVICES[2].parse(nested).unwrap_or_default();
        assert_eq!(
            (info.city.as_str(), info.asn_organization.as_str()),
            ("Zurich", "Quad9")
        );
        assert_eq!(info.timezone, "Europe/Zurich");

        assert_eq!(IP_SERVICES[3].parse(r#"{"success":false}"#), None);
        assert_eq!(IP_SERVICES[3].parse("not json"), None);
    }
}
