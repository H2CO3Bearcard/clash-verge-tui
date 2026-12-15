//! 移植自 clash-verge-rev `src-tauri/src/core/manager/config.rs`，去掉了通过系统服务暂存配置的分支。

use super::{CoreManager, PROFILE_SELECTIONS_PENDING_COMMIT, RunningMode};
use crate::core::notify::NoticeStatus;
use crate::{
    config::{Config, IProfiles, lan, mihomo_yaml, profiles::save_profiles, runtime::IRuntime},
    constants::timing,
    core::{
        handle,
        validate::{CoreConfigValidator, ValidationOutcome, ValidationSkipReason},
    },
    utils::{dirs, help},
};
use anyhow::{Result, anyhow};
use clash_verge_draft::DraftTransaction;
use clash_verge_logging::{Type, logging};
use mihomo_api::Error as MihomoError;
use std::{mem::DropGuard, path::PathBuf, sync::Arc, time::Instant};
use tristr::alias::String;

pub(crate) struct ConfigUpdateGuard<'a>(&'a CoreManager);

impl Drop for ConfigUpdateGuard<'_> {
    fn drop(&mut self) {
        self.0.finish_config_update();
    }
}

impl CoreManager {
    pub(crate) fn claim_config_update(
        &self,
        _config_write: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<ConfigUpdateGuard<'_>> {
        if !self.try_start_config_update() {
            anyhow::bail!("configuration update is already running");
        }
        Ok(ConfigUpdateGuard(self))
    }

    pub(crate) async fn update_config_in_patch(&self, _update: &ConfigUpdateGuard<'_>) -> Result<()> {
        if handle::Handle::global().is_exiting() {
            anyhow::bail!("application is exiting");
        }
        self.set_last_update(Instant::now());
        Config::generate().await?;
        let outcome = self.validate_and_apply_draft().await?;
        if outcome.is_valid() {
            Ok(())
        } else {
            Err(anyhow!("{outcome}"))
        }
    }

    pub async fn use_default_config(&self, status: NoticeStatus, message: &str) -> Result<()> {
        use crate::constants::files::RUNTIME_CONFIG;

        let runtime_path = dirs::app_home_dir()?.join(RUNTIME_CONFIG);
        let mut clash_config = Config::clash().await.latest_arc().0.clone();
        let addresses = lan::selected_addresses(&clash_config, &Config::verge().await.latest_arc());
        lan::apply_listen_addresses(&mut clash_config, &addresses);

        Config::runtime().await.edit_draft(|d| {
            *d = IRuntime {
                config: Some(clash_config.clone()),
                dns_override: None,
            }
        });

        let yaml = mihomo_yaml::serialize(&clash_config)?;
        help::save_yaml_str(&runtime_path, &yaml, Some("# clash-verge-cli Runtime")).await?;
        handle::Handle::notice(status, message);
        Ok(())
    }

    pub async fn update_config_forced(&self) -> Result<ValidationOutcome> {
        self.update_config_with_force(true).await
    }
    pub async fn update_config_with_force(&self, force: bool) -> Result<ValidationOutcome> {
        if handle::Handle::global().is_exiting() {
            return Ok(ValidationOutcome::Skipped {
                reason: ValidationSkipReason::Exiting,
            });
        }

        if !self.try_start_config_update() {
            logging!(debug, Type::Core, "Configuration update is already running");
            return Ok(ValidationOutcome::Busy);
        }
        let _config_update = DropGuard::new((), |()| {
            self.finish_config_update();
        });

        if !force && !self.should_update_config() {
            logging!(debug, Type::Core, "Skipping config update due to debounce");
            return Ok(ValidationOutcome::Skipped {
                reason: ValidationSkipReason::Debounced,
            });
        }

        if force {
            self.set_last_update(Instant::now());
        }

        self.perform_config_update(None).await
    }
    pub(crate) async fn update_config_forced_with_profiles(
        &self,
        candidate: &IProfiles,
        rollback: &IProfiles,
    ) -> Result<std::result::Result<ConfigUpdateGuard<'_>, ValidationOutcome>> {
        if handle::Handle::global().is_exiting() {
            return Ok(Err(ValidationOutcome::Skipped {
                reason: ValidationSkipReason::Exiting,
            }));
        }
        if !self.try_start_config_update() {
            return Ok(Err(ValidationOutcome::Busy));
        }
        let guard = ConfigUpdateGuard(self);
        self.set_last_update(Instant::now());
        crate::config::profiles::supersede_selected_activation();

        let outcome = match PROFILE_SELECTIONS_PENDING_COMMIT
            .scope(true, self.perform_config_update(Some(candidate)))
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                self.restore_profile_config(rollback).await?;
                return Err(error);
            }
        };
        if !outcome.is_valid() {
            crate::config::profiles::restore_selected_nodes().await;
            return Ok(Err(outcome));
        }
        match save_profiles(candidate).await {
            Ok(()) => Ok(Ok(guard)),
            Err(error) => {
                self.restore_profile_config(rollback).await?;
                Err(error)
            }
        }
    }

    async fn restore_profile_config(&self, profiles: &IProfiles) -> Result<()> {
        let outcome = self.perform_config_update(Some(profiles)).await?;
        if outcome.is_valid() {
            crate::config::profiles::restore_selected_nodes().await;
            handle::Handle::refresh_clash();
            Ok(())
        } else {
            Err(anyhow!("failed to restore previous Core configuration: {outcome}"))
        }
    }

    pub async fn update_config_checked(&self) -> Result<()> {
        let outcome = self.update_config_forced().await?;
        if outcome.is_valid() {
            Ok(())
        } else {
            Err(anyhow!("{outcome}"))
        }
    }

    fn should_update_config(&self) -> bool {
        let now = Instant::now();
        let last = self.get_last_update();

        if let Some(last_time) = last
            && now.duration_since(last_time) < timing::CONFIG_UPDATE_DEBOUNCE
        {
            return false;
        }

        self.set_last_update(now);
        true
    }

    async fn perform_config_update(&self, profiles: Option<&IProfiles>) -> Result<ValidationOutcome> {
        let runtime = Config::runtime().await;
        let transaction = DraftTransaction::begin(vec![&runtime])?;

        let generate = match profiles {
            Some(profiles) => Config::generate_with_profiles(profiles).await,
            None => Config::generate().await,
        };
        if let Err(err) = generate {
            let message: String = err.to_string().into();
            return Ok(ValidationOutcome::invalid_from_message(message));
        }

        self.validate_and_apply(transaction).await
    }

    /// Commits the applied runtime even if restoring the system proxy subsequently fails.
    async fn validate_and_apply(&self, transaction: DraftTransaction<'_>) -> Result<ValidationOutcome> {
        let runtime = Config::runtime().await;
        let original_runtime = runtime.data_arc();
        let outcome = match self.validate_and_apply_draft().await {
            Ok(outcome) => outcome,
            Err(error) => {
                transaction.rollback();
                if !Arc::ptr_eq(&original_runtime, &runtime.data_arc()) {
                    handle::Handle::refresh_clash();
                }
                return Err(error);
            }
        };
        if outcome.is_valid() {
            transaction.commit();
        }
        Ok(outcome)
    }

    async fn validate_and_apply_draft(&self) -> Result<ValidationOutcome> {
        // One serialization feeds check and run files; the core never applies unvalidated bytes.
        let yaml = Config::runtime_config_yaml().await?;
        let outcome = CoreConfigValidator::global()
            .validate_config_outcome_with(&yaml)
            .await?;
        if !outcome.is_valid() {
            return Ok(outcome);
        }

        let run_path = Config::write_runtime_file(&yaml).await?;
        let previous = self.current_core_readiness_generation();
        let result = self.apply_config(run_path).await;
        self.retain_applied_runtime(&Config::runtime().await, previous, &result);
        result?;
        Ok(ValidationOutcome::Valid)
    }

    fn retain_applied_runtime(
        &self,
        runtime: &clash_verge_draft::Draft<IRuntime>,
        previous: Option<u64>,
        result: &Result<()>,
    ) {
        if result.is_ok()
            || self
                .current_core_readiness_generation()
                .is_some_and(|current| Some(current) != previous)
        {
            runtime.apply();
        }
    }

    /// Applies a generated configuration through the active core owner.
    async fn apply_config(&self, path: PathBuf) -> Result<()> {
        if matches!(self.get_running_mode(), RunningMode::NotRunning) {
            // 内核没在运行时只落盘，下次启动直接使用这份运行时配置。
            return Ok(());
        }

        let path = dirs::path_to_str(&path)?;
        self.reload_or_restart(path).await
    }

    /// Reload the Core from `path`, and replace the Core if it will not take it.
    async fn reload_or_restart(&self, path: &str) -> Result<()> {
        let Err(err) = self.reload_config(path).await else {
            return Ok(());
        };

        logging!(
            warn,
            Type::Core,
            "Failed to apply configuration by mihomo api, restart core to apply it, error msg: {err}"
        );
        match self.restart_core_during_config_update().await {
            Ok(_) => Ok(()),
            Err(err) => {
                logging!(error, Type::Core, "Failed to restart core: {err:#}");
                Err(err.context("failed to apply the configuration"))
            }
        }
    }

    async fn reload_config(&self, path: &str) -> Result<(), MihomoError> {
        let mihomo = handle::Handle::mihomo();
        let adds_listeners = Config::runtime()
            .await
            .latest_arc()
            .config
            .as_ref()
            .is_some_and(lan::adds_listeners);
        if adds_listeners {
            // The default listeners must be back on loopback before the added inbounds can bind.
            mihomo
                .patch_base_config(&serde_json::json!({ "allow-lan": false }))
                .await?;
        }
        mihomo.reload_config(true, path).await
    }
}
