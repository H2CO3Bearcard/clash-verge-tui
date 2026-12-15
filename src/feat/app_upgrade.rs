//! 程序自身的检查更新与升级，使用 cargo-dist 配套的 `axoupdater` 库。
//!
//! 通过安装脚本安装时，脚本会在 `$XDG_CONFIG_HOME/clash-verge-cli/`（默认
//! `~/.config/clash-verge-cli/`）写出安装凭据，记录版本、安装目录和发行来源。没有凭据的
//! 手动安装（例如解压发布的压缩包）则按当前可执行文件所在目录作为安装位置，直接从 GitHub
//! 检查同一仓库的发行版。
//! 网络请求和下载的安装脚本都遵循 `https_proxy`、`http_proxy` 等环境变量。
//! 检查更新时可以用 `GH_TOKEN` 或 `GITHUB_TOKEN` 认证，避免未认证 API 的限额。

use crate::utils::network;
use anyhow::{Context as _, Result, bail};
use axoupdater::{AxoUpdater, AxoupdateError, ReleaseSource, ReleaseSourceType, Version};
use std::{path::Path, time::Duration};

pub const APP_NAME: &str = "clash-verge-cli";
const REPO_OWNER: &str = "H2CO3Bearcard";
const REPO_NAME: &str = "clash-verge-tui";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const FORBIDDEN_HINT: &str = "GitHub API 返回 403。未认证请求按出口 IP 限制每小时 60 次，经代理时由该出口共用；请更换代理节点、去掉代理直连、等待额度重置，或设置 GH_TOKEN 或 GITHUB_TOKEN 后重试";

#[derive(Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate { current: String },
    Available { current: String, latest: String },
}

#[derive(Debug, PartialEq, Eq)]
pub struct UpgradeOutcome {
    pub updated: bool,
    pub previous: String,
    pub version: String,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// 只检查有没有新版本，不下载、不修改任何文件。
pub async fn check() -> Result<CheckOutcome> {
    let mut updater = prepare(true)?;
    let current = current_version().to_owned();
    let latest = updater
        .query_new_version()
        .await
        .map_err(|error| failure(error, "查询最新版本失败"))?
        .cloned()
        .context("没有找到可用的发行版本")?;
    let needed = updater
        .is_update_needed()
        .await
        .map_err(|error| failure(error, "比较版本失败"))?;
    if needed {
        Ok(CheckOutcome::Available {
            current,
            latest: latest.to_string(),
        })
    } else {
        Ok(CheckOutcome::UpToDate { current })
    }
}

/// 检查并安装最新版本。已经有最新版本时不修改文件。
pub async fn upgrade(quiet_installer: bool) -> Result<UpgradeOutcome> {
    let mut updater = prepare(quiet_installer)?;
    let current = current_version().to_owned();
    let result = updater.run().await.map_err(|error| failure(error, "执行升级失败"))?;
    match result {
        Some(result) => Ok(UpgradeOutcome {
            updated: true,
            previous: result
                .old_version
                .map_or_else(|| current, |version| version.to_string()),
            version: result.new_version.to_string(),
        }),
        None => Ok(UpgradeOutcome {
            updated: false,
            previous: current.clone(),
            version: current,
        }),
    }
}

fn prepare(quiet_installer: bool) -> Result<AxoUpdater> {
    let mut updater = AxoUpdater::new_for(APP_NAME);
    let missing_receipt = match updater.load_receipt() {
        Ok(_) => false,
        Err(AxoupdateError::NoReceipt { .. }) => true,
        Err(error) => return Err(anyhow::Error::new(error).context("读取安装信息失败")),
    };
    if missing_receipt {
        let executable = std::env::current_exe().context("找不到当前程序的路径")?;
        let install_dir = executable.parent().context("找不到当前程序所在的目录")?;
        configure_without_receipt(&mut updater, install_dir)?;
    }
    let version = Version::parse(current_version()).context("解析当前程序版本失败")?;
    updater.set_current_version(version)?;
    updater.set_client(build_client(network::environment_proxy())?);
    if let Some(token) = github_token() {
        updater.set_github_token(&token);
    }
    if quiet_installer {
        updater.disable_installer_output();
    }
    if !updater
        .check_receipt_is_for_this_executable()
        .context("检查程序安装位置失败")?
    {
        bail!("当前程序不在安装凭据记录的目录里，无法自动升级。请重新运行安装脚本，或使用安装脚本安装的版本。");
    }
    Ok(updater)
}

fn failure(error: AxoupdateError, context: &'static str) -> anyhow::Error {
    let forbidden = matches!(
        &error,
        AxoupdateError::Reqwest(source) if source.status().is_some_and(|status| status.as_u16() == 403)
    );
    let error = anyhow::Error::new(error).context(context);
    if forbidden {
        error.context(FORBIDDEN_HINT)
    } else {
        error
    }
}

fn github_token() -> Option<String> {
    pick_token(std::env::var("GH_TOKEN").ok(), std::env::var("GITHUB_TOKEN").ok())
}

fn pick_token(gh_token: Option<String>, github_token: Option<String>) -> Option<String> {
    [gh_token, github_token]
        .into_iter()
        .flatten()
        .map(|value| value.trim().to_owned())
        .find(|value| !value.is_empty())
}

fn configure_without_receipt(updater: &mut AxoUpdater, install_dir: &Path) -> Result<()> {
    let install_dir = install_dir
        .to_str()
        .context("程序所在目录不是有效的 UTF-8 路径")?
        .to_owned();
    updater.set_release_source(ReleaseSource {
        release_type: ReleaseSourceType::GitHub,
        owner: REPO_OWNER.to_owned(),
        name: REPO_NAME.to_owned(),
        app_name: APP_NAME.to_owned(),
    });
    updater.set_install_dir(install_dir);
    Ok(())
}

fn build_client(proxy: Option<String>) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .tls_backend_rustls()
        .redirect(reqwest::redirect::Policy::limited(10))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT);
    if let Some(proxy) = proxy {
        builder = builder.proxy(reqwest::Proxy::all(&proxy).context("代理地址无法解析")?);
    } else {
        builder = builder.no_proxy();
    }
    builder.build().context("创建 HTTP 客户端失败")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_receipt_the_current_directory_and_github_repo_are_used() {
        let mut updater = AxoUpdater::new_for(APP_NAME);
        if let Err(error) = configure_without_receipt(&mut updater, Path::new("/opt/clash-verge-cli/bin")) {
            panic!("配置失败: {error:?}");
        }
        let Some(source) = updater.source.as_ref() else {
            panic!("没有设置发行来源");
        };
        assert_eq!(source.owner, REPO_OWNER);
        assert_eq!(source.name, REPO_NAME);
        assert_eq!(source.app_name, APP_NAME);
        assert_eq!(source.release_type, ReleaseSourceType::GitHub);
        assert_eq!(
            updater
                .install_prefix_root()
                .map(|path| path.into_string())
                .unwrap_or_default(),
            "/opt/clash-verge-cli/bin"
        );
    }

    #[test]
    fn a_client_can_be_built_with_and_without_a_proxy() {
        assert!(build_client(None).is_ok());
        assert!(build_client(Some("http://127.0.0.1:7890".to_owned())).is_ok());
        assert!(build_client(Some("not a proxy".to_owned())).is_err());
    }

    #[test]
    fn gh_token_wins_and_blank_tokens_are_ignored() {
        assert_eq!(
            pick_token(Some(" primary ".to_owned()), Some("fallback".to_owned())).as_deref(),
            Some("primary")
        );
        assert_eq!(
            pick_token(Some("   ".to_owned()), Some(" fallback ".to_owned())).as_deref(),
            Some("fallback")
        );
        assert_eq!(pick_token(None, None), None);
    }
}
