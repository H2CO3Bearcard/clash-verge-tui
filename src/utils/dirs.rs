//! 应用目录布局。文件名沿用 clash-verge-rev `src-tauri/src/utils/dirs.rs`，
//! 根目录换成独立的 `clash-verge-cli`，不会碰到 Clash Verge 自己的数据。

use anyhow::Result;
use std::path::{Path, PathBuf};

pub static APP_ID: &str = "clash-verge-cli";
/// 覆盖数据目录，便于测试或同机多实例。
pub static HOME_ENV: &str = "CLASH_VERGE_CLI_HOME";

pub static CLASH_CONFIG: &str = "config.yaml";
pub static VERGE_CONFIG: &str = "verge.yaml";
pub static PROFILE_YAML: &str = "profiles.yaml";

pub fn app_home_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(HOME_ENV).filter(|dir| !dir.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    ::dirs::data_dir()
        .map(|root| root.join(APP_ID))
        .ok_or_else(|| anyhow::anyhow!("Failed to get the app home directory"))
}

pub fn app_profiles_dir() -> Result<PathBuf> {
    Ok(app_home_dir()?.join("profiles"))
}

pub fn app_logs_dir() -> Result<PathBuf> {
    Ok(app_home_dir()?.join("logs"))
}

pub fn app_latest_log() -> Result<PathBuf> {
    Ok(app_logs_dir()?.join("latest.log"))
}

/// 内核可执行文件所在目录。上游把内核放在应用可执行文件旁边，这里放进数据目录，升级时不需要 root。
pub fn core_bin_dir() -> Result<PathBuf> {
    Ok(app_home_dir()?.join("bin"))
}

pub fn core_path(core: &str) -> Result<PathBuf> {
    Ok(core_bin_dir()?.join(core))
}

/// 内核标准输出和标准错误的落地文件。
pub fn core_log_path() -> Result<PathBuf> {
    Ok(app_logs_dir()?.join("core.log"))
}

pub fn clash_path() -> Result<PathBuf> {
    Ok(app_home_dir()?.join(CLASH_CONFIG))
}

pub fn verge_path() -> Result<PathBuf> {
    Ok(app_home_dir()?.join(VERGE_CONFIG))
}

pub fn profiles_path() -> Result<PathBuf> {
    Ok(app_home_dir()?.join(PROFILE_YAML))
}

pub fn path_to_str(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| anyhow::anyhow!("failed to get path from {:?}", path))
}

pub fn sidecar_ipc_path() -> Result<PathBuf> {
    Ok(app_home_dir()?.join("verge-mihomo.sock"))
}

/// 单实例锁文件。
pub fn lock_path() -> Result<PathBuf> {
    Ok(app_home_dir()?.join("clash-verge-cli.lock"))
}

/// 编辑订阅文件时放工作副本的目录。
pub fn app_edit_dir() -> Result<PathBuf> {
    Ok(app_home_dir()?.join("edit"))
}

pub async fn remove_if_exists(path: &Path) -> Result<()> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub async fn ensure_directories() -> Result<()> {
    for dir in [app_home_dir()?, app_profiles_dir()?, app_logs_dir()?, core_bin_dir()?] {
        tokio::fs::create_dir_all(&dir).await?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // 订阅链接和控制密钥都在这个目录里。
        let home = app_home_dir()?;
        tokio::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).await?;
    }
    Ok(())
}
