//! 代理端口设置。
//!
//! 简化自 clash-verge-rev `src-tauri/src/feat/listener.rs` 的 `save_proxy_ports`：
//! 候选配置先生成、探测端口占用、交给内核校验，再重启内核；任何一步失败都把草稿和配置文件恢复原样。
//! 上游按网卡地址逐个探测 TCP 和 UDP，这里只用一次 TCP 绑定判断端口是否空闲。

use super::config::rollback_failure;
use crate::{
    config::{
        Config, lan,
        snapshot::{FileSnapshot, capture_config_files, restore_files},
    },
    core::{
        CoreManager,
        notify::{Refresh, announce},
        validate::CoreConfigValidator,
    },
    process::AsyncHandler,
};
use anyhow::{Context as _, Result, bail};
use clash_verge_draft::DraftTransaction;
use clash_verge_logging::{Type, logging};
use serde_yaml_ng::Mapping;
use std::{
    io::ErrorKind,
    mem::DropGuard,
    net::{IpAddr, SocketAddr, TcpListener},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToggleableProxyPort {
    pub enabled: bool,
    pub port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProxyPortSettings {
    pub mixed_port: u16,
    pub socks: ToggleableProxyPort,
    pub http: ToggleableProxyPort,
    pub redir: ToggleableProxyPort,
    pub tproxy: ToggleableProxyPort,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SaveProxyPortsOutcome {
    Saved,
    /// 端口已被其他程序占用，设置没有改动
    Conflict {
        port: u16,
    },
}

const PORT_KEYS: [&str; 5] = ["mixed-port", "socks-port", "port", "redir-port", "tproxy-port"];

impl ProxyPortSettings {
    fn enabled_ports(&self) -> Vec<u16> {
        std::iter::once(self.mixed_port)
            .chain(
                [self.socks, self.http, self.redir, self.tproxy]
                    .into_iter()
                    .filter(|listener| listener.enabled)
                    .map(|listener| listener.port),
            )
            .collect()
    }

    pub fn validate(&self) -> Result<()> {
        if self.mixed_port == 0 {
            bail!("请输入 1 至 65535 之间的端口号");
        }
        if [self.socks, self.http, self.redir, self.tproxy]
            .iter()
            .any(|listener| listener.port == 0)
        {
            bail!("请输入 1 至 65535 之间的端口号");
        }
        let mut ports = self.enabled_ports();
        ports.sort_unstable();
        if ports.windows(2).any(|pair| pair[0] == pair[1]) {
            bail!("已启用的监听端口不能重复");
        }
        Ok(())
    }

    /// 从已经读出的配置里取端口设置。应用配置里没有的项回退到 Clash 配置。
    pub fn from_config(info: &crate::config::ClashInfo, verge: &crate::config::IVerge) -> Self {
        Self {
            mixed_port: verge.verge_mixed_port.unwrap_or(info.mixed_port),
            socks: ToggleableProxyPort {
                enabled: verge.verge_socks_enabled.unwrap_or(false),
                port: verge.verge_socks_port.unwrap_or(info.socks_port),
            },
            http: ToggleableProxyPort {
                enabled: verge.verge_http_enabled.unwrap_or(false),
                port: verge.verge_port.unwrap_or(info.port),
            },
            redir: ToggleableProxyPort {
                enabled: verge.verge_redir_enabled.unwrap_or(false),
                port: verge.verge_redir_port.unwrap_or(info.redir_port),
            },
            tproxy: ToggleableProxyPort {
                enabled: verge.verge_tproxy_enabled.unwrap_or(false),
                port: verge.verge_tproxy_port.unwrap_or(info.tproxy_port),
            },
        }
    }
}

fn listening_ports(config: &Mapping) -> Vec<u16> {
    PORT_KEYS
        .iter()
        .filter_map(|key| config.get(*key)?.as_u64())
        .filter_map(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
        .collect()
}

/// 这个地址上的端口能不能绑定。本机没有这个地址时不算占用，内核会在日志里报告。
fn is_taken(address: IpAddr, port: u16) -> bool {
    match TcpListener::bind(SocketAddr::from((address, port))) {
        Ok(_) => false,
        Err(error) => error.kind() != ErrorKind::AddrNotAvailable,
    }
}

/// 候选配置里第一个被别的程序占用的端口。运行中的内核自己占着的端口不算冲突。
fn first_conflict(current: &Mapping, candidate: &Mapping, core_is_running: bool) -> Option<u16> {
    let held = if core_is_running {
        listening_ports(current)
    } else {
        Vec::new()
    };
    let addresses = lan::listen_addresses(candidate);
    listening_ports(candidate)
        .into_iter()
        .filter(|port| !held.contains(port))
        .find(|port| addresses.iter().any(|address| is_taken(*address, *port)))
}

async fn probe(current: Mapping, candidate: Mapping, core_is_running: bool) -> Result<Option<u16>> {
    AsyncHandler::spawn_blocking(move || first_conflict(&current, &candidate, core_is_running))
        .await
        .context("proxy port probe task failed")
}

async fn stage_proxy_ports(settings: &ProxyPortSettings) {
    Config::clash().await.edit_draft(|draft| {
        draft.0.insert("mixed-port".into(), settings.mixed_port.into());
        draft.0.insert("socks-port".into(), settings.socks.port.into());
        draft.0.insert("port".into(), settings.http.port.into());
        draft.0.insert("redir-port".into(), settings.redir.port.into());
        draft.0.insert("tproxy-port".into(), settings.tproxy.port.into());
    });
    Config::verge().await.edit_draft(|draft| {
        draft.verge_mixed_port = Some(settings.mixed_port);
        draft.verge_socks_port = Some(settings.socks.port);
        draft.verge_socks_enabled = Some(settings.socks.enabled);
        draft.verge_port = Some(settings.http.port);
        draft.verge_http_enabled = Some(settings.http.enabled);
        draft.verge_redir_port = Some(settings.redir.port);
        draft.verge_redir_enabled = Some(settings.redir.enabled);
        draft.verge_tproxy_port = Some(settings.tproxy.port);
        draft.verge_tproxy_enabled = Some(settings.tproxy.enabled);
    });
}

async fn persist_proxy_port_sources() -> Result<()> {
    Config::clash()
        .await
        .latest_arc()
        .save_config()
        .await
        .context("failed to persist Application Merge Configuration")?;
    Config::verge()
        .await
        .latest_arc()
        .save_file()
        .await
        .context("failed to persist selected proxy ports")?;
    Ok(())
}

async fn rollback_proxy_ports(snapshots: &[FileSnapshot], was_running: bool) -> Result<()> {
    Config::clash().await.discard();
    Config::verge().await.discard();
    Config::runtime().await.discard();
    let file_result = restore_files(snapshots).await;
    if file_result.is_err() {
        let _ = Config::generate_file().await;
    }

    let lifecycle_result = if was_running {
        let manager = CoreManager::global();
        if manager.is_running() {
            manager.restart_core_during_config_update().await
        } else {
            manager.start_core_during_config_update().await
        }
    } else {
        Ok(())
    };

    match (file_result, lifecycle_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(file_error), Ok(())) => Err(file_error),
        (Ok(()), Err(lifecycle_error)) => Err(lifecycle_error).context("failed to restore the previous core"),
        (Err(file_error), Err(lifecycle_error)) => Err(lifecycle_error
            .context(format!("failed to restore configuration files: {file_error:#}"))
            .context("failed to restore the previous core")),
    }
}

pub async fn save_proxy_ports(settings: ProxyPortSettings) -> Result<SaveProxyPortsOutcome> {
    settings.validate()?;
    let _config_write = Config::lock_config_write().await;
    let manager = CoreManager::global();
    if !manager.try_start_config_update() {
        bail!("configuration update is already running");
    }
    let _config_update = DropGuard::new((), |()| {
        manager.finish_config_update();
    });

    // Read first because transaction rollback discards all claimed drafts.
    let current = Config::runtime().await.data_arc().config.clone().unwrap_or_default();

    let clash = Config::clash().await;
    let verge = Config::verge().await;
    let runtime = Config::runtime().await;
    // Roll back all three drafts if the candidate is rejected or fails.
    let transaction = DraftTransaction::begin(vec![&clash, &verge, &runtime])?;

    stage_proxy_ports(&settings).await;
    Config::generate()
        .await
        .context("failed to generate candidate proxy port configuration")?;
    let candidate = Config::runtime()
        .await
        .latest_arc()
        .config
        .clone()
        .context("candidate Runtime Configuration is unavailable")?;

    let was_running = manager.is_running();
    if let Some(port) = probe(current.clone(), candidate.clone(), was_running).await? {
        return Ok(SaveProxyPortsOutcome::Conflict { port });
    }

    let yaml = Config::runtime_config_yaml()
        .await
        .context("failed to serialize candidate proxy port configuration")?;
    let validation = CoreConfigValidator::global()
        .validate_config_outcome_with(&yaml)
        .await
        .context("failed to validate candidate proxy port configuration")?;
    if !validation.is_valid() {
        bail!("candidate proxy port configuration is invalid: {validation}");
    }

    let snapshots = capture_config_files().await?;
    // Once files change, failures must restore both files and drafts.
    if let Err(error) = Config::write_runtime_file(&yaml).await {
        transaction.rollback();
        return match restore_files(&snapshots).await {
            Ok(()) => Err(error).context("failed to persist candidate Runtime Configuration"),
            Err(rollback_error) => Err(rollback_failure(error, rollback_error)),
        };
    }

    if was_running && let Err(activation_error) = manager.restart_core_during_config_update().await {
        transaction.rollback();
        if let Err(rollback_error) = rollback_proxy_ports(&snapshots, was_running).await {
            return Err(rollback_failure(activation_error, rollback_error)
                .context("failed to activate the proxy port configuration"));
        }
        if let Some(port) = probe(current, candidate, was_running).await? {
            logging!(
                warn,
                Type::Config,
                "Proxy port became unavailable while Mihomo was restarting: {activation_error:#}"
            );
            return Ok(SaveProxyPortsOutcome::Conflict { port });
        }
        return Err(activation_error).context("failed to activate the proxy port configuration");
    }

    if let Err(persist_error) = persist_proxy_port_sources().await {
        transaction.rollback();
        return match rollback_proxy_ports(&snapshots, was_running).await {
            Ok(()) => Err(persist_error),
            Err(rollback_error) => Err(rollback_failure(persist_error, rollback_error)),
        };
    }

    transaction.commit();
    announce(Refresh::Clash);
    announce(Refresh::Verge);
    logging!(info, Type::Config, "Proxy port configuration applied and persisted");
    Ok(SaveProxyPortsOutcome::Saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> ProxyPortSettings {
        let off = |port| ToggleableProxyPort { enabled: false, port };
        ProxyPortSettings {
            mixed_port: 7897,
            socks: off(7898),
            http: off(7899),
            redir: off(7895),
            tproxy: off(7896),
        }
    }

    #[test]
    fn disabled_listeners_may_share_a_port_with_enabled_ones() {
        let mut candidate = settings();
        candidate.socks.port = 7897;
        assert!(candidate.validate().is_ok());
        candidate.socks.enabled = true;
        assert!(candidate.validate().is_err());
    }

    #[test]
    fn zero_is_not_a_port() {
        let mut candidate = settings();
        candidate.http.port = 0;
        assert!(candidate.validate().is_err());
    }

    #[test]
    fn a_port_held_by_another_program_is_a_conflict_but_the_cores_own_is_not() -> Result<()> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        assert!(!is_taken(IpAddr::from([192, 0, 2, 1]), 1));
        let port = listener.local_addr()?.port();
        let config: Mapping = serde_yaml_ng::from_str(&format!("mixed-port: {port}"))?;

        assert_eq!(first_conflict(&Mapping::new(), &config, false), Some(port));
        assert_eq!(first_conflict(&config, &config, true), None);
        assert_eq!(first_conflict(&config, &config, false), Some(port));
        Ok(())
    }
}
