//! 订阅和节点的操作。
//!
//! 节点切换移植自 clash-verge-rev `src-tauri/src/feat/profile.rs`，
//! 订阅的导入、切换、删除、编辑移植自 `src-tauri/src/cmd/profile.rs`，去掉了托盘刷新和 IPC 外壳。

use super::validate::{ValidationNoticeTarget, handle_validation_notice};
use crate::core::notify::{NoticeStatus, Refresh, announce};
use crate::{
    config::{
        Config, IProfiles, PrfItem, PrfOption, build_remote_profile,
        profiles::{
            self, PROFILE_WRITE_LOCK, append_profile, cleanup_profile_files, patch_profile_item,
            save_committed_profiles, save_profiles,
        },
    },
    core::{CoreManager, handle, validate::ValidationOutcome},
    process::AsyncHandler,
};
use anyhow::{Context as _, Result, anyhow, bail};
use clash_verge_draft::Draft;
use clash_verge_logging::{Type, logging};
use mihomo_api::models::{Proxy, ProxyType, Rule};
use std::{
    collections::{HashMap, HashSet},
    mem::DropGuard,
    sync::atomic::{AtomicBool, Ordering},
};
use tristr::alias::String;

static CURRENT_SWITCHING_PROFILE: AtomicBool = AtomicBool::new(false);

/// First `select` group in config order that lists `group_name`.
fn parent_selector<'a>(groups: &'a [serde_yaml_ng::Value], group_name: &str) -> Option<&'a str> {
    let field = |group: &'a serde_yaml_ng::Value, key: &str| group.get(key)?.as_str();
    groups
        .iter()
        .filter(|group| field(group, "type") == Some("select"))
        .filter(|group| {
            group
                .get("proxies")
                .and_then(|members| members.as_sequence())
                .is_some_and(|members| members.iter().any(|member| member.as_str() == Some(group_name)))
        })
        .filter_map(|group| field(group, "name"))
        .find(|name| *name != "GLOBAL")
}

/// Whether rule traffic passes through `group_name`, following each group's current selection.
fn rules_reach(groups: &[Proxy], rules: &[Rule], group_name: &str) -> bool {
    let by_name: HashMap<&str, &Proxy> = groups.iter().map(|group| (group.name.as_str(), group)).collect();
    let mut seen = HashSet::new();
    rules.iter().any(|rule| {
        let mut hop = by_name.get(rule.proxy.as_str()).copied();
        while let Some(group) = hop.filter(|group| seen.insert(group.name.as_str())) {
            if group.name == group_name {
                return true;
            }
            hop = group.now.as_deref().and_then(|now| by_name.get(now).copied());
        }
        false
    })
}

/// A pick in a group no rule reaches only carries traffic once the first `select` group listing that group
/// points at it. Returns that `select` group, whose connections are then stale.
async fn follow_group_selection(group_name: &str) -> Option<std::string::String> {
    if !Config::verge()
        .await
        .data_arc()
        .auto_switch_selector_group
        .unwrap_or(true)
    {
        return None;
    }
    if Config::clash()
        .await
        .data_arc()
        .get_mode()
        .is_some_and(|mode| mode != "rule")
    {
        return None;
    }
    let selector = {
        let runtime = Config::runtime().await.latest_arc();
        let groups = runtime.config.as_ref()?.get("proxy-groups")?.as_sequence()?;
        parent_selector(groups, group_name)?.to_owned()
    };

    let mihomo = handle::Handle::mihomo();
    let groups = mihomo.get_groups().await.ok()?.proxies;
    let current = groups.iter().find(|group| group.name == selector)?;
    // The runtime config can lag the core, which alone knows what this group is now.
    if current.proxy_type != ProxyType::Selector {
        return None;
    }
    if current.now.as_deref() == Some(group_name)
        || rules_reach(&groups, &mihomo.get_rules().await.ok()?.rules, group_name)
    {
        return None;
    }
    if let Err(err) = mihomo.select_node_for_group(&selector, group_name).await {
        logging!(warn, Type::Core, "Failed to point {selector} at {group_name}: {err:#}");
        return None;
    }
    if let Err(error) = profiles::record_selected_node(&selector, group_name).await {
        logging!(
            warn,
            Type::Config,
            "Failed to persist proxy selection for {selector}: {error:#}"
        );
    }
    Some(selector)
}

/// 在代理组里选中一个节点；`unfix` 为真时取消固定，让自动选择的代理组恢复自动。
pub async fn switch_proxy_node(group_name: &str, proxy_name: &str, unfix: bool) -> Result<()> {
    let mihomo = handle::Handle::mihomo();
    let auto_close = Config::verge().await.data_arc().auto_close_connection.unwrap_or(false);
    let previous_proxy = if auto_close {
        match mihomo.get_proxy_by_name(group_name).await {
            Ok(group) => group.now.filter(|name| !name.is_empty()),
            Err(err) => {
                logging!(
                    warn,
                    Type::Core,
                    "Failed to read previous proxy selection for {group_name}: {err}"
                );
                None
            }
        }
    } else {
        None
    };
    if unfix {
        mihomo.unfixed_proxy(group_name).await?;
    } else {
        mihomo.select_node_for_group(group_name, proxy_name).await?;
    }

    let save_result = if unfix {
        profiles::forget_selected_node(group_name).await
    } else {
        profiles::record_selected_node(group_name, proxy_name).await
    };
    // The core selection is already applied; persistence failure must not report it as failed.
    if let Err(error) = save_result {
        logging!(
            warn,
            Type::Config,
            "Failed to persist proxy selection for {group_name}: {error:#}"
        );
    }
    let mut stale_proxies: Vec<_> = previous_proxy
        .into_iter()
        .filter(|previous| unfix || previous != proxy_name)
        .collect();
    if !unfix
        && let Some(followed) = follow_group_selection(group_name).await
        && auto_close
    {
        stale_proxies.push(followed);
    }
    finish_proxy_switch(stale_proxies);
    Ok(())
}

fn finish_proxy_switch(stale_proxies: Vec<std::string::String>) {
    let mihomo = handle::Handle::mihomo();
    announce(Refresh::Proxies);

    if !stale_proxies.is_empty() {
        AsyncHandler::spawn(move || async move {
            let connections = match mihomo.get_connections().await {
                Ok(connections) => connections,
                Err(err) => {
                    logging!(
                        warn,
                        Type::Core,
                        "Failed to read connections after switching proxy: {err}"
                    );
                    return;
                }
            };
            futures::future::join_all(
                connections
                    .connections
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|connection| stale_proxies.iter().any(|proxy| connection.chains.contains(proxy)))
                    .map(|connection| async move {
                        if let Err(err) = mihomo.close_connection(&connection.id).await {
                            logging!(
                                warn,
                                Type::Core,
                                "Failed to close connection {} after switching proxy: {err}",
                                connection.id
                            );
                        }
                    }),
            )
            .await;
        });
    }
}

fn profile_import_error(err: &anyhow::Error) -> anyhow::Error {
    if let Some(cause) = err.chain().find(|cause| cause.to_string().contains("TLS 1.0/1.1")) {
        return anyhow!("{cause}");
    }
    anyhow!("{}", crate::utils::help::mask_err(&format!("{err:#}")))
}

/// 重新生成运行时配置并让内核加载，对应上游的 `enhance_profiles`。
pub async fn enhance_profiles() -> Result<ValidationOutcome> {
    let outcome = CoreManager::global().update_config_forced().await?;
    if outcome.is_valid() {
        handle::Handle::refresh_clash();
    } else {
        logging!(warn, Type::Cmd, "Reactivate profiles failed validation: {}", outcome);
        handle_validation_notice(&outcome, ValidationNoticeTarget::Runtime, "运行时配置");
    }
    Ok(outcome)
}

async fn import_remote(url: &str, option: Option<&PrfOption>) -> Result<()> {
    let item = &mut build_remote_profile(url, None, None, option).await.map_err(|error| {
        logging!(error, Type::Cmd, "[导入订阅] 下载失败: {error:#}");
        profile_import_error(&error)
    })?;
    append_profile(item).await.context("保存订阅失败")?;
    save_committed_profiles().await.context("保存订阅列表失败")?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportOutcome {
    /// 直接下载成功
    Direct,
    /// 直连失败，经 Clash 代理下载成功
    WithClashProxy,
    /// 从本地文件导入
    LocalFile,
}

/// 导入订阅。`source` 可以是订阅链接，也可以是本机上的配置文件路径。
///
/// 链接先直连下载，失败后再经本机的 Clash 代理重试一次，与上游订阅页的行为一致。
pub async fn import_profile(source: &str) -> Result<ImportOutcome> {
    let source = source.trim();
    if source.is_empty() {
        bail!("订阅链接不能为空");
    }
    let previous = Config::profiles().await.data_arc().current.clone();

    let outcome = if let Some(path) = local_profile_path(source) {
        let content = tokio::fs::read_to_string(&path)
            .await
            .with_context(|| format!("无法读取文件 {}", path.display()))?;
        serde_yaml_ng::from_str::<serde_yaml_ng::Mapping>(&content).context("文件不是有效的 YAML 配置")?;
        let name = path
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Local File".to_owned());
        let item = PrfItem {
            itype: Some("local".into()),
            name: Some(name.into()),
            ..PrfItem::default()
        };
        profiles::create_profile(&item, Some(content.into())).await?;
        save_committed_profiles().await?;
        ImportOutcome::LocalFile
    } else {
        match import_remote(source, None).await {
            Ok(()) => ImportOutcome::Direct,
            Err(error) if format!("{error:#}").to_lowercase().contains("legacy tls") => return Err(error),
            Err(error) => {
                logging!(
                    warn,
                    Type::Cmd,
                    "[导入订阅] 首次导入失败，尝试使用 Clash 代理: {error:#}"
                );
                let retry = PrfOption {
                    with_proxy: Some(false),
                    self_proxy: Some(true),
                    ..PrfOption::default()
                };
                import_remote(source, Some(&retry)).await?;
                ImportOutcome::WithClashProxy
            }
        }
    };

    super::timer::refresh();
    announce(Refresh::Profiles);
    // 第一个订阅会自动成为当前订阅，这时要让内核加载它。
    if Config::profiles().await.data_arc().current != previous {
        let outcome = enhance_profiles().await?;
        if outcome.is_valid() {
            profiles::activate_selected_nodes();
        }
    }
    Ok(outcome)
}

fn local_profile_path(source: &str) -> Option<std::path::PathBuf> {
    if source.contains("://") {
        return None;
    }
    let path = match source.strip_prefix("~/") {
        Some(rest) => ::dirs::home_dir()?.join(rest),
        None => std::path::PathBuf::from(source),
    };
    path.is_file().then_some(path)
}

/// 手动更新一个订阅。失败的原因会经通知通道发给界面。
pub async fn update_profile(uid: &str) -> Result<()> {
    update_profile_with(uid, None).await
}

/// 同 [`update_profile`]，`option` 里的字段只在这一次更新里盖过订阅自己的设置。
pub async fn update_profile_with(uid: &str, option: Option<&PrfOption>) -> Result<()> {
    let result = super::subscription::update_profile(uid, option, true).await;
    announce(Refresh::Profiles);
    result.map_err(|error| {
        logging!(error, Type::Cmd, "update profile failed: {error:#}");
        error
    })
}

/// 删除订阅以及它附带的增强文件。删除的是当前订阅时，内核会切到剩下的第一个订阅。
pub async fn delete_profile(uid: &str) -> Result<()> {
    let index: String = uid.into();
    let profile_write_guard = PROFILE_WRITE_LOCK.lock().await;

    let profiles = Config::profiles().await;
    let result = profiles
        .with_data_modify::<_, _, _, anyhow::Error>(|mut candidate| async move {
            let original = candidate.clone();
            let plan = candidate.plan_delete_item(&index)?;
            let should_update = plan.deleting_current;
            let guard = if should_update {
                match CoreManager::global()
                    .update_config_forced_with_profiles(&candidate, &original)
                    .await?
                {
                    Ok(guard) => Some(guard),
                    Err(outcome) => return Ok((original, Err(outcome))),
                }
            } else {
                save_profiles(&candidate).await?;
                None
            };
            cleanup_profile_files(plan.files).await;
            Ok((candidate, Ok((should_update, guard))))
        })
        .await?;
    let (should_update, config_update_guard) = match result {
        Ok(result) => result,
        Err(outcome) => {
            handle_validation_notice(&outcome, ValidationNoticeTarget::Runtime, "运行时配置");
            bail!("{outcome}");
        }
    };
    if should_update {
        profiles::activate_selected_nodes();
    }
    drop(config_update_guard);
    drop(profile_write_guard);

    if should_update {
        handle::Handle::refresh_clash();
    }
    announce(Refresh::Profiles);
    super::timer::refresh();
    Ok(())
}

async fn restore_previous_profile(prev_profile: &String) {
    logging!(info, Type::Cmd, "尝试恢复到之前的配置: {}", prev_profile);
    Config::profiles()
        .await
        .edit_draft(|d| d.patch_current(Some(prev_profile)));
    Config::profiles().await.apply();
    AsyncHandler::spawn(|| async move {
        if let Err(e) = save_committed_profiles().await {
            logging!(warn, Type::Cmd, "异步保存恢复配置文件失败: {e:#}");
        }
    });
}

async fn commit_current_profile(profiles: &Draft<IProfiles>, current: Option<String>) -> Result<()> {
    profiles.discard();
    let Some(current) = current else {
        return Ok(());
    };

    profiles
        .with_data_modify(|mut committed| async move {
            committed.patch_current(Some(&current));
            Ok((committed, ()))
        })
        .await
}

async fn discard_and_restore(current_profile: Option<&String>) {
    Config::profiles().await.discard();
    if let Some(prev_profile) = current_profile {
        restore_previous_profile(prev_profile).await;
    }
}

/// 把 `uid` 设为当前订阅。新配置通过内核校验后才会生效，否则保持原来的订阅。
pub async fn switch_profile(uid: &str) -> Result<ValidationOutcome> {
    if CURRENT_SWITCHING_PROFILE
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        logging!(info, Type::Cmd, "当前正在切换配置，放弃请求");
        return Ok(ValidationOutcome::Busy);
    }
    let _switching_profile = DropGuard::new((), |()| {
        CURRENT_SWITCHING_PROFILE.store(false, Ordering::Release);
    });
    let _profile_write_guard = PROFILE_WRITE_LOCK.lock().await;

    let target: String = uid.into();
    let previous_profile = Config::profiles().await.data_arc().current.clone();

    Config::profiles().await.edit_draft(|d| {
        d.patch_current(Some(&target));
    });

    let outcome = match CoreManager::global().update_config_forced().await {
        Ok(outcome) if outcome.is_valid() => {
            commit_current_profile(&Config::profiles().await, Some(target)).await?;
            // Runtime refresh happens after saved node selections are restored.
            profiles::activate_selected_nodes();
            if let Err(e) = save_committed_profiles().await {
                logging!(warn, Type::Cmd, "保存配置文件失败: {e:#}");
            }
            handle::Handle::refresh_clash();
            ValidationOutcome::Valid
        }
        Ok(outcome) => {
            logging!(warn, Type::Cmd, "配置验证失败: {}", outcome);
            discard_and_restore(previous_profile.as_ref()).await;
            if !matches!(outcome, ValidationOutcome::Busy) {
                handle_validation_notice(&outcome, ValidationNoticeTarget::Runtime, "运行时配置");
            }
            outcome
        }
        Err(error) => {
            logging!(warn, Type::Cmd, "更新过程发生错误: {}", error);
            discard_and_restore(previous_profile.as_ref()).await;
            let message: String = error.to_string().into();
            handle::Handle::notice(NoticeStatus::ConfigValidateBootError, message.as_str());
            ValidationOutcome::invalid_from_message(message)
        }
    };
    announce(Refresh::Profiles);
    Ok(outcome)
}

/// 订阅信息里可以在界面上修改的部分。
#[derive(Debug, Clone, Default)]
pub struct ProfileEdit {
    pub name: std::string::String,
    /// 只有远程订阅有链接
    pub url: Option<std::string::String>,
    /// 自动更新间隔，分钟；0 表示不自动更新
    pub update_interval: u64,
}

pub async fn edit_profile(uid: &str, edit: ProfileEdit) -> Result<()> {
    let name = edit.name.trim();
    if name.is_empty() {
        bail!("名称不能为空");
    }
    let profiles = Config::profiles().await;
    let existing = profiles.latest_arc().get_item(uid)?.clone();
    let is_remote = existing.itype.as_deref() == Some("remote");

    let mut option = existing.option.clone().unwrap_or_default();
    option.update_interval = Some(edit.update_interval);
    let mut patch = PrfItem {
        name: Some(name.into()),
        option: Some(option),
        ..PrfItem::default()
    };
    if is_remote {
        let url = edit.url.as_deref().map(str::trim).unwrap_or_default();
        if url.is_empty() {
            bail!("订阅链接不能为空");
        }
        url::Url::parse(url).context("订阅链接无效")?;
        patch.url = Some(url.into());
    }

    patch_profile_item(uid, &patch).await?;
    super::timer::refresh();
    announce(Refresh::Profiles);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_select_group_follows_a_group() -> Result<()> {
        let groups: Vec<serde_yaml_ng::Value> = serde_yaml_ng::from_str(
            "
- { name: GLOBAL, type: select, proxies: [Auto, Proxy, Direct] }
- { name: Auto, type: url-test, proxies: [Node] }
- { name: Proxy, type: select, proxies: [Auto, Node] }
- { name: Direct, type: select, proxies: [DIRECT, Auto] }
",
        )?;

        assert_eq!(parent_selector(&groups, "Auto"), Some("Proxy"));
        assert_eq!(parent_selector(&groups, "Proxy"), None);
        Ok(())
    }

    #[test]
    fn rules_reach_the_groups_on_their_current_path() -> Result<()> {
        let groups: Vec<Proxy> = serde_yaml_ng::from_str(
            "
- { name: Proxy, type: Selector, now: Auto }
- { name: Auto, type: URLTest, now: Node }
- { name: Spare, type: Selector, now: Node }
",
        )?;
        let rules: Vec<Rule> = serde_yaml_ng::from_str("[{ proxy: DIRECT }, { proxy: Proxy }]")?;

        assert!(rules_reach(&groups, &rules, "Auto"));
        assert!(!rules_reach(&groups, &rules, "Spare"));
        Ok(())
    }

    #[test]
    fn links_are_never_treated_as_local_files() {
        assert_eq!(local_profile_path("https://example.com/sub"), None);
        assert_eq!(local_profile_path("/nonexistent/clash-verge-cli/profile.yaml"), None);
    }

    #[tokio::test]
    async fn committing_profile_switch_preserves_profiles_added_after_draft_creation() -> Result<()> {
        fn profile(uid: &str) -> PrfItem {
            PrfItem {
                uid: Some(uid.into()),
                ..PrfItem::default()
            }
        }
        let profiles = Draft::new(IProfiles {
            current: Some("a".into()),
            items: Some(vec![profile("a"), profile("b")]),
        });
        profiles.edit_draft(|draft| draft.patch_current(Some(&"b".into())));
        profiles
            .with_data_modify(|mut committed| async move {
                committed.items.get_or_insert_with(Vec::new).push(profile("new"));
                Ok::<_, clash_verge_draft::DraftConflict>((committed, ()))
            })
            .await?;

        commit_current_profile(&profiles, Some("b".into())).await?;

        let committed = profiles.data_arc();
        assert_eq!(committed.current.as_deref(), Some("b"));
        assert!(committed.get_item("new").is_ok());
        Ok(())
    }
}
