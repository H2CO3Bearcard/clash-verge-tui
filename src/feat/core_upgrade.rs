//! 内核的安装与升级。移植自 clash-verge-rev `src-tauri/src/feat/core_upgrade.rs`。
//!
//! mihomo 自带的升级会原地覆盖正在运行的可执行文件，中途被打断就会留下 0 字节的内核
//! (clash-verge-rev#6834)。这里沿用上游的做法：自己下载发行包，在内核旁边解压并验证，
//! 再用 `rename` 换上去。`rename` 不会动正在运行的那个 inode。
//!
//! 与上游的差别：内核放在数据目录而不是随应用分发，所以同一套流程也负责首次安装；
//! 没有系统服务，去掉了把内核交给服务的步骤。下载途径和装完后是否启动内核由 [`InstallPlan`] 决定，
//! 这样不进界面的 `init` 子命令也能用它。

use crate::{
    config::{Config, IVerge},
    core::{
        CoreManager,
        notify::{Refresh, announce},
    },
    utils::{
        dirs,
        network::{NetworkManager, ProxyType},
    },
};
use anyhow::{Context as _, Result, anyhow, bail};
use clash_verge_logging::{Type, logging};
use std::{
    ffi::OsStr,
    fs::File,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

const RELEASE_VERSION_URL: &str = "https://github.com/MetaCubeX/mihomo/releases/latest/download/version.txt";
const ALPHA_BASE_URL: &str = "https://github.com/MetaCubeX/mihomo/releases/download/Prerelease-Alpha";
const RELEASE_DOWNLOAD_URL: &str = "https://github.com/MetaCubeX/mihomo/releases/download";
const VERSION_TIMEOUT_SECS: u64 = 20;
const PACKAGE_TIMEOUT_SECS: u64 = 300;
/// Well above any real core package, low enough that a wrong response cannot exhaust memory.
const MAX_PACKAGE_BYTES: usize = 64 * 1024 * 1024;

/// 界面里安装或升级时依次尝试的下载途径：内核的代理端口、环境变量里的代理、直连。
const DEFAULT_ROUTES: [ProxyType; 3] = [ProxyType::Localhost, ProxyType::System, ProxyType::None];

static STAGING_GENERATION: AtomicU64 = AtomicU64::new(0);
/// `.rollback` is a fixed path, so two upgrades must not overlap.
static UPGRADE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug)]
pub struct CoreUpgradeReport {
    /// False when the managed core was already at the latest version.
    pub upgraded: bool,
    /// 之前没有可用的内核，这次是首次安装。
    pub installed: bool,
    pub version: std::string::String,
}

pub struct InstallPlan<'a> {
    /// 已经是最新版本时也重新下载
    pub force: bool,
    /// 依次尝试的下载途径，第一个能读到版本号的用来下载发行包
    pub routes: &'a [ProxyType],
    /// 换上新内核后让它运行起来：正在运行的重启，首次安装的启动。
    /// 一次性的命令只换文件，内核的启停留给界面
    pub activate: bool,
}

/// 内核的显示名称。
pub fn core_label(core: &str) -> &'static str {
    if core.ends_with("-alpha") {
        "Mihomo Alpha（预览版）"
    } else {
        "Mihomo（正式版）"
    }
}

/// 升级当前使用的内核；内核还没安装时就是安装。
pub async fn upgrade_core(force: bool) -> Result<CoreUpgradeReport> {
    let core = Config::verge().await.latest_arc().get_valid_clash_core();
    install_or_upgrade(core.as_str(), force).await
}

/// 安装或升级指定的内核：`verge-mihomo`（正式版）或 `verge-mihomo-alpha`（预览版）。
pub async fn install_or_upgrade(core: &str, force: bool) -> Result<CoreUpgradeReport> {
    let plan = InstallPlan {
        force,
        routes: &DEFAULT_ROUTES,
        activate: true,
    };
    install_with(core, &plan).await
}

/// 按 `plan` 安装或升级指定的内核。
pub async fn install_with(core: &str, plan: &InstallPlan<'_>) -> Result<CoreUpgradeReport> {
    if !IVerge::VALID_CLASH_CORES.contains(&core) {
        bail!("invalid clash core: {core}");
    }
    let _serialized = UPGRADE_LOCK.lock().await;
    let alpha = core.ends_with("-alpha");
    let target = dirs::core_path(core)?;
    if let Some(directory) = target.parent() {
        std::fs::create_dir_all(directory)?;
    }

    // A missing or broken core cannot report a version; installing is the repair.
    let installed = if target.exists() {
        read_core_version(&target).unwrap_or_else(|error| {
            logging!(warn, Type::Core, "core upgrade: unreadable installed core: {error:#}");
            std::string::String::new()
        })
    } else {
        std::string::String::new()
    };

    let (proxy, latest) = resolve_latest_version(alpha, plan.routes).await?;
    logging!(
        info,
        Type::Core,
        "core upgrade: {core} {installed:?} -> {latest:?}, resolved via {proxy:?}"
    );

    if !plan.force && installed == latest {
        return Ok(CoreUpgradeReport {
            upgraded: false,
            installed: false,
            version: latest,
        });
    }

    let package = download_package(proxy, alpha, &latest).await?;
    let staged = {
        let target = target.clone();
        let latest = latest.clone();
        tokio::task::spawn_blocking(move || stage_core(&target, &package, &latest))
            .await
            .context("core staging task failed")??
    };

    // A hard link keeps the previous core reachable without touching the inode the running
    // core executes from, so publishing below stays one atomic rename.
    let rollback = target.with_file_name(format!(".{core}.rollback"));
    let _ = std::fs::remove_file(&rollback);
    // Nothing to roll back to when the core we are replacing could not report a version.
    let restorable = !installed.is_empty() && std::fs::hard_link(&target, &rollback).is_ok();

    let manager = CoreManager::global();
    // 只有正在使用的那个内核需要重启；另一个通道的内核换文件就够了。
    let in_use = Config::verge().await.latest_arc().get_valid_clash_core().as_str() == core;
    let was_running = manager.is_running();

    let first_install = installed.is_empty();
    let mut result = staged.publish(&target);
    if result.is_ok() && in_use && plan.activate {
        if was_running {
            result = manager
                .restart_core()
                .await
                .context("core replaced but failed to restart");
        } else if first_install {
            // 没有内核时启动流程跳过了配置校验，这里补上再启动。用户主动停掉的内核升级后保持停止。
            result = async {
                Config::init_runtime_config().await?;
                manager.start_core().await
            }
            .await
            .context("core installed but failed to start");
        }
    }

    if let Err(error) = result {
        // Put the previous core back when its file is gone or its process is down. A failure
        // after the new core started must keep the new file instead.
        let core_is_down = in_use && was_running && !manager.is_running();
        if restorable && (core_is_down || !target.exists()) && std::fs::rename(&rollback, &target).is_ok() {
            logging!(warn, Type::Core, "core upgrade: rolled back to {installed:?}");
            if core_is_down {
                let _ = manager.restart_core().await;
            }
        }
        // Renaming one hard link over the other succeeds without consuming the name.
        let _ = std::fs::remove_file(&rollback);
        announce(Refresh::Clash);
        return Err(error);
    }
    let _ = std::fs::remove_file(&rollback);
    announce(Refresh::Clash);

    Ok(CoreUpgradeReport {
        upgraded: true,
        installed: first_install,
        version: latest,
    })
}

/// 已安装内核的版本；没安装或无法运行时返回 `None`。
pub async fn installed_core_version(core: &str) -> Option<std::string::String> {
    let path = dirs::core_path(core).ok()?;
    if !path.exists() {
        return None;
    }
    tokio::task::spawn_blocking(move || read_core_version(&path).ok())
        .await
        .ok()
        .flatten()
}

/// Pins the package to the resolved version, so a release moving on mid-upgrade cannot 404.
fn package_url(alpha: bool, version: &str) -> Result<std::string::String> {
    let asset = asset_base_name(alpha)?;
    Ok(if alpha {
        format!("{ALPHA_BASE_URL}/{asset}-{version}.gz")
    } else {
        format!("{RELEASE_DOWNLOAD_URL}/{version}/{asset}-{version}.gz")
    })
}

/// 与上游 `scripts/prebuild.mjs` 里 Linux 的发行包名一致。
fn asset_base_name(_alpha: bool) -> Result<&'static str> {
    let arch = std::env::consts::ARCH;
    Ok(match arch {
        "x86_64" => "mihomo-linux-amd64-v2",
        "x86" => "mihomo-linux-386",
        "aarch64" => "mihomo-linux-arm64",
        "arm" => "mihomo-linux-armv7",
        "riscv64" => "mihomo-linux-riscv64",
        "loongarch64" => "mihomo-linux-loong64",
        _ => return Err(anyhow!("no mihomo release asset for {}-{arch}", std::env::consts::OS)),
    })
}

/// Returns the proxy that reached GitHub so the package download reuses it.
async fn resolve_latest_version(alpha: bool, routes: &[ProxyType]) -> Result<(ProxyType, std::string::String)> {
    let url = if alpha {
        format!("{ALPHA_BASE_URL}/version.txt")
    } else {
        RELEASE_VERSION_URL.to_owned()
    };
    let mut last_error = None;

    for proxy in routes.iter().copied() {
        let attempt = NetworkManager::new()
            .get(&url, proxy, Some(VERSION_TIMEOUT_SECS), None, false)
            .await;

        match attempt {
            Ok(response) if response.status().is_success() => {
                // An error page answered with 200 must not become a version, nor reach the URL.
                let version = response.text().trim().to_owned();
                if !is_usable_version(&version) {
                    logging!(
                        warn,
                        Type::Core,
                        "core upgrade: {url} returned an unusable version: {version:?}"
                    );
                    last_error = Some(anyhow!("{url} returned an unusable version"));
                    continue;
                }
                return Ok((proxy, version));
            }
            Ok(response) => {
                logging!(
                    debug,
                    Type::Core,
                    "core upgrade: version probe via {proxy:?}: status {}",
                    response.status()
                );
                last_error = Some(anyhow!("{url} returned status {}", response.status()));
            }
            Err(error) => {
                logging!(
                    debug,
                    Type::Core,
                    "core upgrade: version probe via {proxy:?} failed: {error:#}"
                );
                last_error = Some(error.context(format!("{proxy:?} could not reach {url}")));
            }
        }
    }

    Err(last_error.unwrap_or_else(|| anyhow!("failed to read the latest core version from {url}")))
}

/// Keeps error pages, and anything that could steer the package URL, out of the version.
fn is_usable_version(version: &str) -> bool {
    version.starts_with(|c: char| c.is_ascii_alphanumeric())
        && version.len() <= 64
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

async fn download_package(proxy: ProxyType, alpha: bool, version: &str) -> Result<Vec<u8>> {
    let url = package_url(alpha, version)?;
    logging!(info, Type::Core, "core upgrade: downloading {url}");

    NetworkManager::new()
        .get_bytes(&url, proxy, Some(PACKAGE_TIMEOUT_SECS), MAX_PACKAGE_BYTES)
        .await
        .with_context(|| format!("failed to download {url}"))
}

/// A staged core that is removed unless publishing renamed it away.
struct StagedCore {
    path: PathBuf,
}

impl Drop for StagedCore {
    fn drop(&mut self) {
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => logging!(
                warn,
                Type::Core,
                "core upgrade: failed to clean {}: {error}",
                self.path.display()
            ),
        }
    }
}

/// Unpacks, permits, signs and runs the new core before it is allowed anywhere near the
/// live path, so a bad download can never replace a working core.
fn stage_core(target: &Path, package: &[u8], version: &str) -> Result<StagedCore> {
    let directory = target
        .parent()
        .with_context(|| format!("the managed core has no parent directory: {}", target.display()))?;
    let core_name = target
        .file_name()
        .with_context(|| format!("the managed core has no file name: {}", target.display()))?;

    let (path, mut file) = create_staging_file(directory, core_name)?;
    let staged = StagedCore { path };

    unpack(package, &mut file).with_context(|| format!("failed to unpack the core package for {version}"))?;

    {
        use std::os::unix::fs::PermissionsExt as _;

        let mut permissions = file
            .metadata()
            .with_context(|| format!("failed to inspect {}", staged.path.display()))?
            .permissions();
        permissions.set_mode(0o755);
        file.set_permissions(permissions)
            .with_context(|| format!("failed to make {} executable", staged.path.display()))?;
    }

    file.sync_all()
        .with_context(|| format!("failed to flush {}", staged.path.display()))?;
    drop(file);

    let staged_version = read_core_version(&staged.path).context("the staged core is not runnable")?;
    if staged_version != version {
        bail!("the staged core reports {staged_version}, expected {version}");
    }

    Ok(staged)
}

fn create_staging_file(directory: &Path, core_name: &OsStr) -> Result<(PathBuf, File)> {
    use clash_verge_task::retry::{RetryError, RetryPolicy, retry_sync};
    retry_sync(
        RetryPolicy::fixed(
            std::num::NonZeroUsize::MIN.saturating_add(31),
            std::time::Duration::ZERO,
        ),
        |_| {
            let generation = STAGING_GENERATION.fetch_add(1, Ordering::Relaxed);
            let path = directory.join(format!(
                ".{}.{}.{generation}.tmp",
                core_name.to_string_lossy(),
                std::process::id()
            ));

            match File::options().write(true).create_new(true).open(&path) {
                Ok(file) => Ok((path, file)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(RetryError::Retry(
                    anyhow::anyhow!("failed to create a unique staging file in {}", directory.display()),
                )),
                Err(error) => Err(RetryError::Stop(
                    anyhow::Error::from(error).context(format!("failed to create {}", path.display())),
                )),
            }
        },
    )
}

fn unpack(package: &[u8], out: &mut File) -> Result<()> {
    let mut decoder = flate2::read::GzDecoder::new(package);
    std::io::copy(&mut decoder, out).context("failed to decompress the core")?;
    Ok(())
}

impl StagedCore {
    fn publish(self, target: &Path) -> Result<()> {
        std::fs::rename(&self.path, target)
            .with_context(|| format!("failed to publish the core to {}", target.display()))
    }
}

/// Parses the version out of `Mihomo Meta v1.19.30 darwin arm64 with go1.22.12 ...`.
fn read_core_version(path: &Path) -> Result<std::string::String> {
    let output = Command::new(path)
        .arg("-v")
        .output()
        .with_context(|| format!("failed to run {} -v", path.display()))?;

    if !output.status.success() {
        bail!("{} -v exited with {}", path.display(), output.status);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .split_whitespace()
        .nth(2)
        .map(str::to_owned)
        .with_context(|| format!("unexpected version output from {}: {stdout}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{is_usable_version, package_url};

    #[test]
    fn only_plain_version_tokens_reach_the_package_url() {
        assert!(is_usable_version("v1.19.30"));
        assert!(is_usable_version("alpha-c0e43eb"));
        for rejected in [
            "",
            ".",
            "..",
            "/etc/passwd",
            "v1.19.30 extra",
            "<html>nope</html>",
            &"v".repeat(65),
        ] {
            assert!(!is_usable_version(rejected), "accepted {rejected:?}");
        }
    }

    #[test]
    fn package_urls_pin_the_resolved_version() -> anyhow::Result<()> {
        let release = package_url(false, "v1.19.30")?;
        let alpha = package_url(true, "alpha-c0e43eb")?;
        assert!(release.contains("/releases/download/v1.19.30/"), "{release}");
        assert!(release.ends_with("-v1.19.30.gz"), "{release}");
        assert!(alpha.contains("/Prerelease-Alpha/"), "{alpha}");
        Ok(())
    }
}
