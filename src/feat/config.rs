//! 修改 Clash 配置和应用配置。
//!
//! 对应 clash-verge-rev `src-tauri/src/feat/{config,effects,executor}.rs`：
//! 改动先写进草稿，按需要重载或重启内核，成功后才落盘；失败时草稿和配置文件一起回滚。
//! 上游的托盘、热键、系统代理、自启动等副作用在终端版不存在，这里只剩“重载配置”和“重启内核”两种。

use crate::{
    config::{
        Config, IVerge,
        snapshot::{capture_config_files, restore_files},
    },
    constants::files::RUNTIME_CONFIG,
    core::{
        CoreManager,
        notify::{Refresh, announce},
    },
    utils::dirs,
};
use anyhow::Result;
use clash_verge_draft::DraftTransaction;
use serde_yaml_ng::Mapping;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    /// 只保存，不影响内核
    Nothing,
    /// 重新生成运行时配置并让内核重载
    ClashConfig,
    /// 监听地址这类设置，内核只在启动时读取
    RestartCore,
}

enum Patch<'a> {
    Verge(&'a IVerge),
    Clash(&'a Mapping),
    /// 一项设置同时落在两个文件里，要么都保存，要么都不保存
    Both(&'a Mapping, &'a IVerge),
}

impl Effect {
    fn stronger(self, other: Self) -> Self {
        match (self, other) {
            (Self::RestartCore, _) | (_, Self::RestartCore) => Self::RestartCore,
            (Self::ClashConfig, _) | (_, Self::ClashConfig) => Self::ClashConfig,
            _ => Self::Nothing,
        }
    }
}

fn clash_effect(patch: &Mapping) -> Effect {
    let needs_restart = patch
        .keys()
        .any(|key| matches!(key.as_str(), Some("secret" | "external-controller")));
    if needs_restart {
        Effect::RestartCore
    } else {
        Effect::ClashConfig
    }
}

fn verge_effect(patch: &IVerge) -> Effect {
    // 不用 `..`：新增字段时必须在这里决定它的副作用。
    let IVerge {
        app_log_level: _,
        enable_tun_mode,
        enable_dns_settings: _,
        profile_dns_settings: _,
        clash_core: _,
        auto_close_connection: _,
        auto_switch_selector_group: _,
        default_latency_test: _,
        default_latency_timeout: _,
        enable_builtin_enhanced,
        test_list: _,
        verge_redir_port,
        verge_redir_enabled,
        verge_tproxy_port,
        verge_tproxy_enabled,
        verge_mixed_port,
        verge_socks_port,
        verge_socks_enabled,
        verge_port,
        verge_http_enabled,
        enable_external_controller,
        lan_bind_addresses,
    } = patch;

    let restart = verge_redir_port.is_some()
        || verge_redir_enabled.is_some()
        || verge_tproxy_port.is_some()
        || verge_tproxy_enabled.is_some()
        || verge_mixed_port.is_some()
        || verge_socks_port.is_some()
        || verge_socks_enabled.is_some()
        || verge_port.is_some()
        || verge_http_enabled.is_some()
        || enable_external_controller.is_some();
    if restart {
        Effect::RestartCore
    } else if enable_tun_mode.is_some() || enable_builtin_enhanced.is_some() || lan_bind_addresses.is_some() {
        Effect::ClashConfig
    } else {
        Effect::Nothing
    }
}

async fn ensure_restart(manager: &CoreManager) -> Result<()> {
    Config::generate().await?;
    if !manager.is_running() {
        // 内核没在运行：只把新的运行时配置写好，留给下次启动。
        Config::generate_file().await?;
        return Ok(());
    }
    let previous = manager.current_core_readiness_generation();
    let result = manager.restart_core_during_config_update().await;
    if result.is_ok()
        || manager
            .current_core_readiness_generation()
            .is_some_and(|current| Some(current) != previous)
    {
        Config::runtime().await.apply();
    }
    result?;
    Ok(())
}

pub(crate) fn rollback_failure(caused_by: anyhow::Error, rollback: anyhow::Error) -> anyhow::Error {
    caused_by.context(format!("the rollback that followed also failed: {rollback:#}"))
}

async fn apply(patch: Patch<'_>, effect: Effect) -> Result<()> {
    let config_write = Config::lock_config_write().await;
    let manager = CoreManager::global();
    let update = manager.claim_config_update(&config_write)?;
    let clash = Config::clash().await;
    let verge = Config::verge().await;
    let runtime = Config::runtime().await;
    let transaction = match patch {
        Patch::Verge(_) => DraftTransaction::begin(vec![&verge, &runtime])?,
        Patch::Clash(_) => DraftTransaction::begin(vec![&clash, &runtime])?,
        Patch::Both(..) => DraftTransaction::begin(vec![&clash, &verge, &runtime])?,
    };
    let original_runtime = runtime.data_arc();
    let mut snapshots = capture_config_files().await?;
    match &patch {
        Patch::Verge(patch) => verge.edit_draft(|draft| draft.patch_config(patch)),
        Patch::Clash(patch) => clash.edit_draft(|draft| draft.patch_config(patch)),
        Patch::Both(clash_patch, verge_patch) => {
            clash.edit_draft(|draft| draft.patch_config(clash_patch));
            verge.edit_draft(|draft| draft.patch_config(verge_patch));
        }
    }
    let result: Result<()> = async {
        match effect {
            Effect::Nothing => {}
            Effect::ClashConfig => manager.update_config_in_patch(&update).await?,
            Effect::RestartCore => ensure_restart(manager).await?,
        }
        match patch {
            Patch::Verge(_) => verge.latest_arc().save_file().await?,
            Patch::Clash(_) => clash.latest_arc().save_config().await?,
            Patch::Both(..) => {
                clash.latest_arc().save_config().await?;
                verge.latest_arc().save_file().await?;
            }
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        transaction.rollback();
        if !Arc::ptr_eq(&original_runtime, &runtime.data_arc()) {
            announce(Refresh::Clash);
            // The Core already loaded this runtime; restoring its file would only hide that state.
            let runtime_path = dirs::app_home_dir()?.join(RUNTIME_CONFIG);
            snapshots.retain(|snapshot| snapshot.path != runtime_path);
        }
        return match restore_files(&snapshots).await {
            Ok(()) => Err(error),
            Err(rollback_error) => Err(rollback_failure(error, rollback_error)),
        };
    }
    transaction.commit();
    match patch {
        Patch::Verge(_) => {
            if effect != Effect::Nothing {
                announce(Refresh::Clash);
            }
            announce(Refresh::Verge);
        }
        Patch::Clash(_) => announce(Refresh::Clash),
        Patch::Both(..) => {
            announce(Refresh::Clash);
            announce(Refresh::Verge);
        }
    }
    Ok(())
}

/// 修改 Clash 配置（`config.yaml`）里的若干键。
pub async fn patch_clash(patch: &Mapping) -> Result<()> {
    apply(Patch::Clash(patch), clash_effect(patch)).await
}

/// 修改应用配置（`verge.yaml`）。只有 `Some` 的字段会被写入。
pub async fn patch_verge(patch: &IVerge) -> Result<()> {
    apply(Patch::Verge(patch), verge_effect(patch)).await
}

/// 在一次事务里同时修改 Clash 配置和应用配置。局域网设置用它：来源限制和验证在前者，监听地址在后者。
pub async fn patch_clash_and_verge(clash: &Mapping, verge: &IVerge) -> Result<()> {
    let effect = clash_effect(clash).stronger(verge_effect(verge));
    apply(Patch::Both(clash, verge), effect).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clash_mapping(pairs: &[(&str, &str)]) -> Mapping {
        let mut mapping = Mapping::new();
        for (key, value) in pairs {
            mapping.insert((*key).into(), (*value).into());
        }
        mapping
    }

    #[test]
    fn only_controller_settings_restart_the_core() {
        assert_eq!(clash_effect(&clash_mapping(&[("secret", "s")])), Effect::RestartCore);
        assert_eq!(
            clash_effect(&clash_mapping(&[("external-controller", "127.0.0.1:9090")])),
            Effect::RestartCore
        );
        assert_eq!(
            clash_effect(&clash_mapping(&[("allow-lan", "true")])),
            Effect::ClashConfig
        );
        assert_eq!(
            clash_effect(&clash_mapping(&[("secret", "s"), ("ipv6", "true")])),
            Effect::RestartCore
        );
    }

    #[test]
    fn verge_patches_map_to_their_effects() {
        assert_eq!(verge_effect(&IVerge::default()), Effect::Nothing);
        let listener = IVerge {
            verge_mixed_port: Some(27899),
            ..IVerge::default()
        };
        assert_eq!(verge_effect(&listener), Effect::RestartCore);
        let controller = IVerge {
            enable_external_controller: Some(true),
            ..IVerge::default()
        };
        assert_eq!(verge_effect(&controller), Effect::RestartCore);
        let preference = IVerge {
            auto_close_connection: Some(false),
            ..IVerge::default()
        };
        assert_eq!(verge_effect(&preference), Effect::Nothing);
        let lan = IVerge {
            lan_bind_addresses: Some(Vec::new()),
            ..IVerge::default()
        };
        assert_eq!(verge_effect(&lan), Effect::ClashConfig);
        assert_eq!(Effect::Nothing.stronger(verge_effect(&lan)), Effect::ClashConfig);
        assert_eq!(verge_effect(&lan).stronger(Effect::RestartCore), Effect::RestartCore);
        assert_eq!(Effect::Nothing.stronger(Effect::Nothing), Effect::Nothing);
    }

    #[tokio::test]
    async fn config_claim_is_exclusive_and_released_on_drop() -> Result<()> {
        let write_lock = tokio::sync::Mutex::new(());
        let write = write_lock.lock().await;
        let manager = CoreManager::default();
        let first = manager.claim_config_update(&write)?;
        assert!(manager.claim_config_update(&write).is_err());
        drop(first);
        assert!(manager.claim_config_update(&write).is_ok());
        drop(write);
        Ok(())
    }
}
