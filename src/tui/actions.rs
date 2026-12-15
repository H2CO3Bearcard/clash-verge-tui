//! 界面发起的后台操作。
//!
//! 每个操作在独立的任务里执行，结果经 [`AppEvent`] 发回事件循环，界面不会被网络请求或内核重启卡住。

use super::{
    data::{self, IpInfo, Proxies, RulesData, Target},
    delay::{self, Delay},
    external::EditRequest,
    modal::Confirm,
    notice::{self, Level},
    text,
};
pub(crate) use crate::feat::core_upgrade::core_label;
use crate::{
    config::{Config, IVerge, PrfOption, lan::LanSettings, mihomo_yaml, profiles::save_committed_profiles},
    constants::files::DNS_CONFIG,
    core::{
        CoreManager,
        handle::Handle,
        manager::CoreMissing,
        validate::{CoreConfigValidator, ValidationOutcome},
    },
    feat::{
        self,
        dns::DnsOverrideOutcome,
        ports::{ProxyPortSettings, SaveProxyPortsOutcome},
        profile::{ImportOutcome, ProfileEdit},
    },
    utils::{dirs, help, network},
};
use futures::StreamExt as _;
use serde_yaml_ng::{Mapping, Value};
use tokio::sync::mpsc::UnboundedSender;

/// 同时进行的延迟测试数量，与上游相同。
const DELAY_CONCURRENCY: usize = 10;

/// 核对一个监听地址时等多久。目标是本机地址，正常情况下立即有结果。
const LISTENER_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Debug, Clone)]
pub(crate) enum Action {
    Startup,
    LoadProxies,
    LoadRules,
    LoadVersion,
    LoadCoreVersions,
    FetchIp,
    TestSites(Vec<(usize, String)>),

    ChangeMode(String),
    SelectNode {
        group: String,
        proxy: String,
        unfix: bool,
    },
    TestDelays {
        group: String,
        members: Vec<(String, Target)>,
        url: String,
        timeout: u32,
    },
    UpdateProxyProviders(Vec<String>),
    UpdateRuleProviders(Vec<String>),

    ImportProfile(String),
    SwitchProfile(String),
    UpdateProfiles(Vec<(String, String)>),
    UpdateProfileViaProxy {
        uid: String,
        name: String,
    },
    /// 打开外部编辑器。它要占用终端，所以由事件循环执行，不进后台任务。
    EditFile(EditRequest),
    SaveProfileFile(EditRequest),
    ViewProfileFile {
        uid: String,
        title: String,
    },
    EditProfile {
        uid: String,
        edit: ProfileEdit,
    },
    DeleteProfile(String),
    ReactivateProfiles,

    CloseConnection(String),
    CloseAllConnections,

    PatchClash(Mapping),
    SetAppLogLevel(String),
    DnsOverride {
        uid: String,
        enabled: bool,
        confirmation: Option<String>,
    },
    SaveDns {
        dns: Mapping,
        hosts: Mapping,
    },
    SavePorts(ProxyPortSettings),
    SaveLan(Box<LanSettings>),
    ShowRuntimeConfig,
    SaveController {
        enabled: bool,
        enabled_changed: bool,
        address: String,
        secret: String,
    },
    SaveTunnels(Vec<Value>),

    SwitchCore(String),
    InstallCore {
        core: String,
        /// 装好后切换到这个内核
        switch: bool,
    },
    RestartCore,
    StartCore,
    StopCore,
    UpgradeCore,
    UpdateGeo,
    UpgradeApp,
}

impl Action {
    /// 执行期间显示在状态栏里的说明。后台的数据刷新不显示。
    pub(crate) fn label(&self) -> Option<&'static str> {
        Some(match self {
            Self::LoadProxies
            | Self::LoadRules
            | Self::LoadVersion
            | Self::LoadCoreVersions
            | Self::FetchIp
            | Self::TestSites(_)
            | Self::CloseConnection(_)
            | Self::CloseAllConnections
            | Self::EditFile(_)
            | Self::ViewProfileFile { .. }
            | Self::ShowRuntimeConfig
            | Self::SetAppLogLevel(_) => return None,
            Self::Startup => "正在启动内核",
            Self::ChangeMode(_) => "正在切换代理模式",
            Self::SelectNode { .. } => "正在切换节点",
            Self::TestDelays { .. } => "正在测试延迟",
            Self::UpdateProxyProviders(_) => "正在更新代理集合",
            Self::UpdateRuleProviders(_) => "正在更新规则集合",
            Self::ImportProfile(_) => "正在导入订阅",
            Self::SwitchProfile(_) => "正在切换订阅",
            Self::UpdateProfiles(_) | Self::UpdateProfileViaProxy { .. } => "正在更新订阅",
            Self::SaveProfileFile(_) => "正在校验并保存文件",
            Self::EditProfile { .. } => "正在保存订阅",
            Self::DeleteProfile(_) => "正在删除订阅",
            Self::ReactivateProfiles => "正在重新激活订阅",
            Self::PatchClash(_) | Self::SaveTunnels(_) | Self::DnsOverride { .. } => "正在应用设置",
            Self::SaveDns { .. } => "正在保存 DNS 设置",
            Self::SavePorts(_) => "正在保存端口设置",
            Self::SaveLan(_) => "正在保存局域网设置",
            Self::SaveController { .. } => "正在保存外部控制设置",
            Self::SwitchCore(_) => "正在切换内核",
            Self::InstallCore { .. } => "正在下载内核",
            Self::RestartCore => "重启内核中",
            Self::StartCore => "正在启动内核",
            Self::StopCore => "停止内核中",
            Self::UpgradeCore => "正在检查并升级内核",
            Self::UpdateGeo => "正在更新 GeoData",
            Self::UpgradeApp => "正在检查并升级程序",
        })
    }
}

/// 操作的结果：成功时可以带一句提示，失败时是要显示的错误。
pub(crate) type Outcome = Result<Option<String>, String>;

pub(crate) enum AppEvent {
    Finished {
        id: u64,
        /// 由表单发起的操作：成功后关闭表单，失败时把错误显示在表单里
        form: bool,
        outcome: Outcome,
    },
    Notice(Level, String),
    Proxies(Option<Proxies>),
    Rules(Option<RulesData>),
    Version(Option<String>),
    CoreVersions([Option<String>; 2]),
    IpInfo(Result<IpInfo, String>),
    SiteDelay {
        index: usize,
        delay: Delay,
    },
    NodeDelay {
        group: String,
        name: String,
        delay: Delay,
    },
    /// 需要用户确认才能继续
    Ask(Box<Confirm>),
    /// 要用只读弹窗显示的长文本
    Text {
        title: String,
        content: String,
    },
}

pub(crate) type Sender = UnboundedSender<AppEvent>;

pub(crate) fn spawn(id: u64, action: Action, form: bool, tx: Sender) {
    tokio::spawn(async move {
        let outcome = run(action, &tx).await;
        let _ = tx.send(AppEvent::Finished { id, form, outcome });
    });
}

fn describe(error: &anyhow::Error) -> String {
    help::mask_err(&format!("{error:#}"))
}

fn failed(prefix: &str, error: &anyhow::Error) -> String {
    format!("{prefix}: {}", describe(error))
}

fn done(message: &str) -> Outcome {
    Ok(Some(message.to_owned()))
}

/// 内核文件不存在时问用户要不要下载。
fn ask_install(tx: &Sender, core: &str, switch: bool) {
    let body = format!(
        "还没有安装 {}。\n是否现在从 GitHub（MetaCubeX/mihomo）下载？\n内核会保存到 {}",
        core_label(core),
        dirs::core_bin_dir().map_or_else(|_| "数据目录".to_owned(), |dir| dir.display().to_string())
    );
    let confirm = Confirm::new(
        "下载内核",
        &body,
        Action::InstallCore {
            core: core.to_owned(),
            switch,
        },
    )
    .buttons("下载", "暂不下载")
    .default_yes();
    let _ = tx.send(AppEvent::Ask(Box::new(confirm)));
}

/// 内核缺失时改为询问下载，其他错误原样返回。
fn or_ask_install(tx: &Sender, error: anyhow::Error, switch: bool) -> Result<(), anyhow::Error> {
    match error.downcast_ref::<CoreMissing>() {
        Some(missing) => {
            ask_install(tx, &missing.core, switch);
            Ok(())
        }
        None => Err(error),
    }
}

async fn run(action: Action, tx: &Sender) -> Outcome {
    match action {
        Action::Startup => startup(tx).await,
        Action::LoadProxies => {
            let _ = tx.send(AppEvent::Proxies(data::load_proxies().await));
            Ok(None)
        }
        Action::LoadRules => {
            let _ = tx.send(AppEvent::Rules(data::load_rules().await));
            Ok(None)
        }
        Action::LoadVersion => {
            let _ = tx.send(AppEvent::Version(data::load_version().await));
            Ok(None)
        }
        Action::LoadCoreVersions => {
            let _ = tx.send(AppEvent::CoreVersions(data::load_core_versions().await));
            Ok(None)
        }
        Action::FetchIp => {
            let _ = tx.send(AppEvent::IpInfo(data::fetch_ip_info().await));
            Ok(None)
        }
        Action::TestSites(sites) => {
            futures::stream::iter(sites)
                .for_each_concurrent(None, |(index, url)| async move {
                    let delay = match feat::clash::test_delay(&url).await {
                        Ok(delay) => Delay::Measured(delay),
                        Err(error) => {
                            log::debug!(target: "app", "site test {url} failed: {error:#}");
                            Delay::Measured(delay::ERROR)
                        }
                    };
                    let _ = tx.send(AppEvent::SiteDelay { index, delay });
                })
                .await;
            Ok(None)
        }

        Action::ChangeMode(mode) => feat::clash::change_clash_mode(&mode)
            .await
            .map(|()| None)
            .map_err(|error| failed("切换代理模式失败", &error)),
        Action::SelectNode { group, proxy, unfix } => {
            let result = feat::profile::switch_proxy_node(&group, &proxy, unfix).await;
            let _ = tx.send(AppEvent::Proxies(data::load_proxies().await));
            result.map(|()| None).map_err(|error| failed("切换节点失败", &error))
        }
        Action::TestDelays {
            group,
            members,
            url,
            timeout,
        } => {
            test_delays(tx, &group, members, &url, timeout).await;
            let _ = tx.send(AppEvent::Proxies(data::load_proxies().await));
            Ok(None)
        }
        Action::UpdateProxyProviders(names) => {
            let outcome = update_providers(&names, "代理集合", |name| async move {
                Handle::mihomo().update_proxy_provider(&name).await
            })
            .await;
            let _ = tx.send(AppEvent::Proxies(data::load_proxies().await));
            outcome
        }
        Action::UpdateRuleProviders(names) => {
            let outcome = update_providers(&names, "规则集合", |name| async move {
                Handle::mihomo().update_rule_provider(&name).await
            })
            .await;
            let _ = tx.send(AppEvent::Rules(data::load_rules().await));
            outcome
        }

        Action::ImportProfile(source) => match feat::profile::import_profile(&source).await {
            Ok(ImportOutcome::Direct | ImportOutcome::LocalFile) => done("导入订阅成功"),
            Ok(ImportOutcome::WithClashProxy) => done("使用 Clash 代理导入订阅成功"),
            Err(error) => Err(failed("导入订阅失败", &error)),
        },
        Action::SwitchProfile(uid) => match feat::profile::switch_profile(&uid).await {
            Ok(ValidationOutcome::Valid) => done("订阅已切换"),
            Ok(ValidationOutcome::Busy) => Err("正在切换订阅，请稍后重试".to_owned()),
            // 校验没通过的原因已经由后端发了通知。
            Ok(_) => Ok(None),
            Err(error) => Err(failed("切换订阅失败", &error)),
        },
        Action::UpdateProfiles(profiles) => update_profiles(profiles).await,
        Action::UpdateProfileViaProxy { uid, name } => update_profile_via_proxy(&uid, &name).await,
        // 事件循环在派发时就把它截走了，不会走到这里。
        Action::EditFile(_) => Ok(None),
        Action::SaveProfileFile(request) => save_profile_file(tx, request).await,
        Action::ViewProfileFile { uid, title } => {
            let content = async {
                let file = feat::profile_file::locate(&uid).await?;
                let content = feat::profile_file::read(&file).await?;
                anyhow::Ok((file.path, content))
            }
            .await;
            let (path, content) = content.map_err(|error| failed("无法打开文件", &error))?;
            let _ = tx.send(AppEvent::Text {
                title: format!("{title} · {}", path.display()),
                content,
            });
            Ok(None)
        }
        Action::EditProfile { uid, edit } => feat::profile::edit_profile(&uid, edit)
            .await
            .map(|()| Some("保存成功".to_owned()))
            .map_err(|error| failed("保存订阅失败", &error)),
        Action::DeleteProfile(uid) => feat::profile::delete_profile(&uid)
            .await
            .map(|()| Some("订阅已删除".to_owned()))
            .map_err(|error| failed("删除订阅失败", &error)),
        Action::ReactivateProfiles => match feat::profile::enhance_profiles().await {
            Ok(outcome) if outcome.is_valid() => done("订阅已激活"),
            Ok(_) => Ok(None),
            Err(error) => Err(failed("重新激活订阅失败", &error)),
        },

        Action::CloseConnection(id) => Handle::mihomo()
            .close_connection(&id)
            .await
            .map(|()| None)
            .map_err(|error| format!("关闭连接失败: {error}")),
        Action::CloseAllConnections => Handle::mihomo()
            .close_all_connections()
            .await
            .map(|()| None)
            .map_err(|error| format!("关闭连接失败: {error}")),

        Action::PatchClash(patch) => feat::config::patch_clash(&patch)
            .await
            .map(|()| None)
            .map_err(|error| failed("更新内核配置失败", &error)),
        Action::SetAppLogLevel(level) => feat::config::patch_verge(&IVerge {
            app_log_level: Some(level.into()),
            ..IVerge::default()
        })
        .await
        .map(|()| None)
        .map_err(|error| failed("配置保存失败", &error)),
        Action::DnsOverride {
            uid,
            enabled,
            confirmation,
        } => dns_override(tx, uid, enabled, confirmation).await,
        Action::SaveDns { dns, hosts } => save_dns(dns, hosts).await,
        Action::SavePorts(settings) => match feat::ports::save_proxy_ports(settings).await {
            Ok(SaveProxyPortsOutcome::Saved) => done("端口设置已保存"),
            Ok(SaveProxyPortsOutcome::Conflict { port }) => Err(format!("端口 {port} 已被占用")),
            Err(error) => Err(failed("端口设置保存失败", &error)),
        },
        Action::SaveLan(settings) => save_lan(&settings).await,
        Action::ShowRuntimeConfig => {
            let yaml = Config::runtime_config_yaml()
                .await
                .map_err(|_| "还没有运行时配置。内核安装并启动后才会生成。".to_owned())?;
            let _ = tx.send(AppEvent::Text {
                title: "当前配置（只读）".to_owned(),
                content: yaml.as_str().to_owned(),
            });
            Ok(None)
        }
        Action::SaveController {
            enabled,
            enabled_changed,
            address,
            secret,
        } => save_controller(enabled, enabled_changed, address, secret)
            .await
            .map(|()| Some("配置保存成功".to_owned()))
            .map_err(|error| failed("配置保存失败", &error)),
        Action::SaveTunnels(tunnels) => {
            let patch = Mapping::from_iter([("tunnels".into(), Value::Sequence(tunnels))]);
            feat::config::patch_clash(&patch)
                .await
                .map(|()| Some("配置保存成功".to_owned()))
                .map_err(|error| failed("配置保存失败", &error))
        }

        Action::SwitchCore(core) => switch_core(tx, &core).await,
        Action::InstallCore { core, switch } => {
            let report = feat::core_upgrade::install_or_upgrade(&core, false)
                .await
                .map_err(|error| failed("下载内核失败", &error))?;
            let _ = tx.send(AppEvent::CoreVersions(data::load_core_versions().await));
            if switch {
                return switch_core(tx, &core).await;
            }
            Ok(Some(format!("{} {} 安装完成", core_label(&core), report.version)))
        }
        Action::RestartCore => {
            if let Err(error) = save_committed_profiles().await {
                log::warn!(target: "app", "failed to save profiles before restarting the core: {error:#}");
            }
            let result = async {
                ensure_runtime_config().await?;
                feat::clash::restart_clash_core().await
            }
            .await;
            match result.or_else(|error| or_ask_install(tx, error, false)) {
                Ok(()) if CoreManager::global().is_running() => done("已重启 Clash 内核"),
                Ok(()) => Ok(None),
                Err(error) => Err(failed("重启内核失败", &error)),
            }
        }
        Action::StartCore => {
            let result = async {
                ensure_runtime_config().await?;
                feat::clash::start_clash_core().await
            }
            .await;
            match result.or_else(|error| or_ask_install(tx, error, false)) {
                Ok(()) if CoreManager::global().is_running() => done("内核已启动"),
                Ok(()) => Ok(None),
                Err(error) => Err(failed("启动内核失败", &error)),
            }
        }
        Action::StopCore => feat::clash::stop_clash_core()
            .await
            .map(|()| Some("内核已停止".to_owned()))
            .map_err(|error| failed("停止内核失败", &error)),
        Action::UpgradeCore => {
            let report = feat::core_upgrade::upgrade_core(false)
                .await
                .map_err(|error| failed("升级内核失败", &error))?;
            let _ = tx.send(AppEvent::CoreVersions(data::load_core_versions().await));
            Ok(Some(if !report.upgraded {
                format!("已经是最新内核版本（{}）", report.version)
            } else if report.installed {
                format!("内核 {} 安装完成", report.version)
            } else {
                format!("内核版本已更新（{}）", report.version)
            }))
        }
        Action::UpdateGeo => {
            if !CoreManager::global().is_running() {
                return Err("内核未运行，无法更新 GeoData".to_owned());
            }
            Handle::mihomo()
                .update_geo()
                .await
                .map(|()| Some("已更新 GeoData".to_owned()))
                .map_err(|error| format!("更新 GeoData 失败: {error}"))
        }
        Action::UpgradeApp => {
            let outcome = feat::app_upgrade::upgrade(true)
                .await
                .map_err(|error| failed("升级程序失败", &error))?;
            Ok(Some(if outcome.updated {
                format!("程序已升级到 {}，重新启动 clash-verge-cli 后生效", outcome.version)
            } else {
                format!("当前已是最新版本（{}）", outcome.version)
            }))
        }
    }
}

/// 没有内核时启动流程跳过了运行时配置的生成，启动内核前要补上。
async fn ensure_runtime_config() -> anyhow::Result<()> {
    if Config::runtime().await.latest_arc().config.is_none() {
        Config::init_runtime_config().await?;
    }
    Ok(())
}

async fn startup(tx: &Sender) -> Outcome {
    let core = Config::verge().await.latest_arc().get_valid_clash_core();
    let installed = dirs::core_path(core.as_str()).is_ok_and(|path| path.exists());
    // 配置校验要运行内核，内核还没装时跳过，装好后再做。
    if installed && let Err(error) = Config::init_runtime_config().await {
        log::error!(target: "app", "failed to initialize the runtime config: {error:#}");
        let _ = tx.send(AppEvent::Notice(Level::Error, failed("生成运行时配置失败", &error)));
    }
    let result = CoreManager::global().init().await.map(|_| ());
    feat::timer::start();
    result
        .or_else(|error| or_ask_install(tx, error, false))
        .map(|()| None)
        .map_err(|error| failed("启动内核失败", &error))
}

async fn test_delays(tx: &Sender, group: &str, members: Vec<(String, Target)>, url: &str, timeout: u32) {
    for (name, _) in &members {
        let _ = tx.send(AppEvent::NodeDelay {
            group: group.to_owned(),
            name: name.clone(),
            delay: Delay::Testing,
        });
    }
    futures::stream::iter(members)
        .for_each_concurrent(DELAY_CONCURRENCY, |(name, target)| async move {
            let mihomo = Handle::mihomo();
            let result = match &target {
                Target::Provider(provider) => mihomo.healthcheck_node_in_provider(provider, &name, url, timeout).await,
                Target::Group | Target::Core => mihomo.delay_proxy_by_name(&name, url, timeout).await,
                Target::Unresolved => return,
            };
            let delay = match result {
                Ok(result) => Delay::Measured(result.delay),
                Err(error) => {
                    log::debug!(target: "app", "delay test for {name} failed: {error}");
                    Delay::Measured(delay::ERROR)
                }
            };
            let _ = tx.send(AppEvent::NodeDelay {
                group: group.to_owned(),
                name,
                delay,
            });
        })
        .await;
}

async fn update_providers<F, Fut>(names: &[String], kind: &str, update: F) -> Outcome
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = mihomo_api::Result<()>>,
{
    if !CoreManager::global().is_running() {
        return Err("内核未运行".to_owned());
    }
    if names.is_empty() {
        return Err(format!("没有可更新的{kind}"));
    }
    let mut failures = Vec::new();
    for name in names {
        if let Err(error) = update(name.clone()).await {
            failures.push(format!("{name} 更新失败: {error}"));
        }
    }
    match (failures.is_empty(), names) {
        (true, [name]) => Ok(Some(format!("{name} 更新成功"))),
        (true, _) => Ok(Some(format!("所有{kind}均已更新"))),
        (false, _) => Err(failures.join("；")),
    }
}

async fn update_profiles(profiles: Vec<(String, String)>) -> Outcome {
    if profiles.is_empty() {
        return Err("没有可更新的远程订阅".to_owned());
    }
    let total = profiles.len();
    let mut failures = Vec::new();
    for (uid, name) in &profiles {
        if let Err(error) = feat::profile::update_profile(uid).await {
            failures.push(format!("{name} 更新失败: {}", describe(&error)));
        }
    }
    match (failures.is_empty(), profiles.as_slice()) {
        (true, [(_, name)]) => Ok(Some(format!("{name} 更新成功"))),
        (true, _) => Ok(Some(format!("{total} 个订阅均已更新"))),
        (false, _) => Err(failures.join("；")),
    }
}

/// 上游菜单里的“更新（代理）”。
///
/// 上游走系统代理。终端版不接管系统代理，所以环境变量里配了代理就用它，
/// 否则经本机内核的代理端口下载。订阅自己设了 `self_proxy` 时也走内核。
async fn update_profile_via_proxy(uid: &str, name: &str) -> Outcome {
    let via_core = {
        let profiles = Config::profiles().await.latest_arc();
        let own = profiles
            .get_item(uid)
            .ok()
            .and_then(|item| item.option.as_ref())
            .and_then(|option| option.self_proxy);
        own == Some(true) || !network::has_environment_proxy()
    };
    let option = PrfOption {
        with_proxy: Some(!via_core),
        self_proxy: Some(via_core),
        ..PrfOption::default()
    };
    let result = feat::profile::update_profile_with(uid, Some(&option)).await;
    match result {
        Ok(()) if via_core => Ok(Some(format!("{name} 更新成功（经内核代理）"))),
        Ok(()) => Ok(Some(format!("{name} 更新成功（经环境变量里的代理）"))),
        Err(error) => Err(format!("{name} 更新失败: {}", describe(&error))),
    }
}

/// 保存编辑器里改过的内容。没通过校验时文件保持原样，并问用户要不要带着改过的内容回到编辑器。
async fn save_profile_file(tx: &Sender, request: EditRequest) -> Outcome {
    let content = request.draft.clone().unwrap_or_default();
    // 校验没通过时后端已经发了带原因的通知，这里不再重复报错。
    let (reason, announced) = match feat::profile_file::save(&request.uid, &content).await {
        Ok(ValidationOutcome::Valid) => return Ok(Some(format!("{}已保存", request.title))),
        Ok(ValidationOutcome::Busy) => ("正在更新配置，请稍后重试".to_owned(), false),
        Ok(outcome) => (notice::clean_core_error(&outcome.to_string()), true),
        Err(error) => (describe(&error), false),
    };
    let body = format!(
        "{}没有通过校验，文件保持原样。\n原因：{}\n\n回到编辑器继续修改？放弃的话这次的修改会丢失。",
        request.title,
        text::truncate(text::first_line(&reason), 160)
    );
    let confirm = Confirm::new("保存失败", &body, Action::EditFile(request))
        .buttons("继续编辑", "放弃修改")
        .default_yes();
    let _ = tx.send(AppEvent::Ask(Box::new(confirm)));
    if announced {
        Ok(None)
    } else {
        Err(format!("保存失败: {reason}"))
    }
}

async fn dns_override(tx: &Sender, uid: String, enabled: bool, confirmation: Option<String>) -> Outcome {
    let outcome = feat::dns::set_dns_override(uid.as_str().into(), enabled, confirmation.map(Into::into))
        .await
        .map_err(|error| format!("DNS 配置错误：{}", notice::clean_core_error(&describe(&error))))?;
    if let DnsOverrideOutcome::ConfirmationRequired { source } = outcome {
        let confirm = Confirm::new(
            "是否开启 DNS 覆写？",
            "当前订阅包含自定义 DNS 配置。开启 DNS 覆写可能覆盖这些配置，导致节点无法连接或部分网站无法访问。是否仍要开启？",
            Action::DnsOverride {
                uid,
                enabled: true,
                confirmation: Some(source.to_string()),
            },
        )
        .buttons("仍然开启", "保持关闭");
        let _ = tx.send(AppEvent::Ask(Box::new(confirm)));
    }
    Ok(None)
}

/// 保存 DNS 覆写的内容。表单没有涉及的键保持原样；校验或应用失败时恢复原来的文件。
/// 保存局域网设置。内核对绑定失败的入站只记日志，重载仍然成功，所以保存后逐个地址连一次来核对。
async fn save_lan(settings: &LanSettings) -> Outcome {
    feat::config::patch_clash_and_verge(&settings.clash_patch(), &settings.verge_patch())
        .await
        .map_err(|error| failed("局域网设置保存失败", &error))?;
    if !CoreManager::global().is_running() {
        return done("局域网设置已保存");
    }
    let expected = match Config::runtime().await.latest_arc().config.as_ref() {
        Some(config) => crate::config::lan::added_mixed_listeners(config),
        None => Vec::new(),
    };
    let mut missing = Vec::new();
    for addr in expected {
        let connect = tokio::net::TcpStream::connect(addr);
        if !matches!(tokio::time::timeout(LISTENER_CHECK_TIMEOUT, connect).await, Ok(Ok(_))) {
            missing.push(addr.ip().to_string());
        }
    }
    if missing.is_empty() {
        done("局域网设置已保存")
    } else {
        Err(format!(
            "设置已保存，但内核没能在这些地址上监听：{}。可能是本机没有这个地址，或端口在这个地址上已被占用，详见内核日志",
            missing.join("、")
        ))
    }
}

async fn save_dns(dns: Mapping, hosts: Mapping) -> Outcome {
    let fail = |detail: String| format!("DNS 配置错误：{}", notice::clean_core_error(&detail));
    let path = dirs::app_home_dir()
        .map_err(|error| fail(describe(&error)))?
        .join(DNS_CONFIG);
    let previous = tokio::fs::read_to_string(&path).await.ok();

    let mut config = previous
        .as_deref()
        .and_then(|content| serde_yaml_ng::from_str::<Mapping>(content).ok())
        .unwrap_or_default();
    let mut merged = match config.remove("dns") {
        Some(Value::Mapping(existing)) => existing,
        _ => Mapping::new(),
    };
    for (key, value) in dns {
        merged.insert(key, value);
    }
    config.insert("dns".into(), Value::Mapping(merged));
    config.insert("hosts".into(), Value::Mapping(hosts));

    let yaml = mihomo_yaml::serialize_for_export(&config).map_err(|error| fail(error.to_string()))?;
    tokio::fs::write(&path, yaml)
        .await
        .map_err(|error| fail(error.to_string()))?;

    let result: Result<(), String> = async {
        let outcome = CoreConfigValidator::validate_config_file_outcome(&path.to_string_lossy(), Some(true))
            .await
            .map_err(|error| describe(&error))?;
        if !outcome.is_valid() {
            return Err(outcome.to_string());
        }
        let enabled = match Config::profiles().await.data_arc().current.as_deref() {
            Some(uid) => Config::verge().await.latest_arc().dns_settings_for(uid).enabled,
            None => false,
        };
        if enabled {
            CoreManager::global()
                .update_config_checked()
                .await
                .map_err(|error| describe(&error))?;
            Handle::refresh_clash();
        }
        Ok(())
    }
    .await;

    match result {
        Ok(()) => done("DNS 设置已保存"),
        Err(detail) => {
            let restored = match &previous {
                Some(content) => tokio::fs::write(&path, content).await,
                None => tokio::fs::remove_file(&path).await,
            };
            if let Err(error) = restored {
                log::warn!(target: "app", "failed to restore the previous DNS config: {error}");
            }
            Err(fail(detail))
        }
    }
}

async fn save_controller(enabled: bool, enabled_changed: bool, address: String, secret: String) -> anyhow::Result<()> {
    // 这两步各自都会重启内核，没有变化的那一步跳过。
    if enabled_changed {
        feat::config::patch_verge(&IVerge {
            enable_external_controller: Some(enabled),
            ..IVerge::default()
        })
        .await?;
    }
    let info = Config::clash().await.latest_arc().get_client_info();
    let patch = if enabled {
        if info.server.as_str() == address && info.secret.as_deref() == Some(secret.as_str()) {
            return Ok(());
        }
        Mapping::from_iter([
            ("external-controller".into(), address.into()),
            ("secret".into(), secret.into()),
        ])
    } else {
        if !enabled_changed {
            return Ok(());
        }
        Mapping::from_iter([("external-controller".into(), "".into())])
    };
    feat::config::patch_clash(&patch).await
}

async fn switch_core(tx: &Sender, core: &str) -> Outcome {
    let manager = CoreManager::global();
    if let Err(error) = manager.change_core(&core.into()).await {
        return match or_ask_install(tx, error, true) {
            Ok(()) => Ok(None),
            Err(error) => Err(failed("无法切换内核", &error)),
        };
    }
    if let Err(error) = save_committed_profiles().await {
        log::warn!(target: "app", "failed to save profiles after changing the core: {error:#}");
    }
    match manager.restart_core().await {
        Ok(()) => {
            Handle::refresh_clash();
            done("内核切换成功")
        }
        Err(error) => {
            Handle::refresh_clash();
            Err(failed("无法切换内核", &error.context("内核已切换，但重启失败")))
        }
    }
}
