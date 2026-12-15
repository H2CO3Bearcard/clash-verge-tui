//! 内核进程的启动、停止和重启。
//!
//! 对应 clash-verge-rev `src-tauri/src/core/manager/{lifecycle,state}.rs` 里的 sidecar 部分：
//! 启动参数、就绪探测的次数和间隔、退出等待时间都沿用上游。
//!
//! 与上游不同的一点：终端界面退出后内核可以继续运行，所以内核以独立会话启动，
//! 输出写入日志文件；界面再次启动时按控制套接字路径找到并接管它。

use super::{CLASH_LOGGER, CoreFailure, CoreManager, PROFILE_SELECTIONS_PENDING_COMMIT, RunningMode};
use crate::{
    config::{Config, IVerge},
    core::{
        handle::{Handle, NoticeStatus},
        notify::{Refresh, announce},
    },
    process::AsyncHandler,
    utils::dirs,
};
use anyhow::{Context as _, Result};
use clash_verge_logging::{Type, logging};
use clash_verge_task::retry::{RetryError, RetryPolicy, retry};
use std::{
    mem::DropGuard,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime},
};
use tokio::sync::watch;
use tristr::alias::String as TriString;

const SIDECAR_READINESS_ATTEMPTS: usize = 30;
const SIDECAR_READINESS_INTERVAL: Duration = Duration::from_millis(100);
const SIDECAR_READINESS_PROBE_TIMEOUT: Duration = Duration::from_millis(400);
const SIDECAR_EXIT_TIMEOUT: Duration = Duration::from_secs(5);
const ADOPTED_CORE_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// 内核日志文件超过这个大小就清空，避免长期运行时无限增长。
const CORE_LOG_MAX_BYTES: u64 = 8 * 1024 * 1024;
const CORE_LOG_TAIL_LINES: usize = 12;

/// 内核可执行文件不存在。界面据此提示下载。
#[derive(Debug, thiserror::Error)]
#[error("内核 {core} 尚未安装: {}", path.display())]
pub struct CoreMissing {
    pub core: String,
    pub path: PathBuf,
}

async fn poll_sidecar_readiness<F, Fut>(max_attempts: usize, retry_delay: Duration, mut probe: F) -> Result<()>
where
    F: FnMut() -> Fut + Send,
    Fut: std::future::Future<Output = Result<()>> + Send,
{
    let attempts = NonZeroUsize::new(max_attempts)
        .context("sidecar readiness was configured with no attempts")
        .context("Mihomo API did not become ready")?;
    retry(RetryPolicy::fixed(attempts, retry_delay), |attempt| {
        let future = probe();
        async move {
            future.await.map_err(|error| {
                logging!(
                    debug,
                    Type::Core,
                    "sidecar readiness probe {}/{} failed: {error:#}",
                    attempt + 1,
                    max_attempts
                );
                RetryError::Retry(error)
            })
        }
    })
    .await
    .context("Mihomo API did not become ready")
}

async fn probe_core_api() -> Result<()> {
    tokio::time::timeout(SIDECAR_READINESS_PROBE_TIMEOUT, async {
        Handle::mihomo().get_version().await
    })
    .await
    .context("Mihomo readiness probe timed out")??;
    Ok(())
}

fn should_clear_terminated_sidecar(
    running_mode: RunningMode,
    current_generation: Option<u64>,
    terminated_generation: u64,
) -> bool {
    matches!(running_mode, RunningMode::Sidecar) && current_generation == Some(terminated_generation)
}

#[derive(Debug, Default)]
pub(super) struct SidecarSession {
    process: Option<SidecarProcess>,
    exit: Option<watch::Receiver<bool>>,
}

#[derive(Debug)]
struct SidecarProcess {
    generation: u64,
    pid: u32,
}

enum Adoption {
    Adopted,
    NoCore,
    /// 找到了内核进程，但它的控制接口不应答
    Unresponsive(u32),
}

fn pid_is_alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

fn send_signal(pid: u32, signal: libc::c_int) -> std::io::Result<()> {
    let pid = libc::pid_t::try_from(pid).map_err(|_| std::io::Error::other("pid out of range"))?;
    // SAFETY: `kill` only takes plain integers and has no memory-safety preconditions.
    if unsafe { libc::kill(pid, signal) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// 在 `/proc` 里找到用这个控制套接字启动的内核进程。
///
/// 只认当前用户的进程，并且要求命令行里的 `-ext-ctl-unix` 参数与套接字路径完全一致，
/// 这样不会把别的 mihomo 实例当成自己的。
fn find_core_by_socket(socket: &Path) -> Option<u32> {
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::MetadataExt as _;

    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let socket = socket.as_os_str().as_bytes();
    std::fs::read_dir("/proc")
        .ok()?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            (entry.metadata().ok()?.uid() == uid).then_some((pid, entry.path()))
        })
        .find_map(|(pid, path)| {
            let cmdline = std::fs::read(path.join("cmdline")).ok()?;
            let mut args = cmdline.split(|byte| *byte == 0);
            args.by_ref().find(|arg| *arg == b"-ext-ctl-unix")?;
            (args.next()? == socket).then_some(pid)
        })
}

fn process_start_time(pid: u32) -> SystemTime {
    std::fs::metadata(Path::new("/proc").join(pid.to_string()))
        .and_then(|meta| meta.modified())
        .unwrap_or_else(|_| SystemTime::now())
}

fn core_log_tail(path: &Path) -> String {
    let Ok(content) = std::fs::read(path) else {
        return String::new();
    };
    let content = String::from_utf8_lossy(&content);
    let lines: Vec<&str> = content.lines().filter(|line| !line.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(CORE_LOG_TAIL_LINES)..].join("\n")
}

/// Drops a `cache.db` the current user cannot write before handing the directory to the core.
fn discard_unwritable_core_cache(config_dir: &Path) {
    let cache = config_dir.join("cache.db");
    // Appending neither creates nor truncates, so this only asks whether a write would be allowed.
    match std::fs::OpenOptions::new().append(true).open(&cache) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            // Unlinking is governed by the directory, which the current user owns.
            match std::fs::remove_file(&cache) {
                Ok(()) => logging!(
                    info,
                    Type::Core,
                    "Discarded a core cache the current user cannot write: {}",
                    cache.display()
                ),
                Err(error) => logging!(
                    warn,
                    Type::Core,
                    "Failed to discard the unwritable core cache {}: {error}",
                    cache.display()
                ),
            }
        }
        Err(error) => logging!(
            warn,
            Type::Core,
            "Failed to probe the core cache {}: {error}",
            cache.display()
        ),
    }
}

impl CoreManager {
    /// Restores profile selections once the core is serving.
    /// The bounded first pass continues in the background, and later calls supersede earlier ones.
    async fn restore_selected_nodes(&self) {
        if PROFILE_SELECTIONS_PENDING_COMMIT
            .try_with(|pending| *pending)
            .unwrap_or(false)
        {
            return;
        }
        crate::config::profiles::restore_selected_nodes().await;
    }

    /// 内核最近输出的几行，用来解释启动失败或意外退出。
    pub fn core_log_tail(&self) -> String {
        dirs::core_log_path()
            .map(|path| core_log_tail(&path))
            .unwrap_or_default()
    }

    fn track_sidecar(&self, pid: u32, exit: watch::Receiver<bool>) -> u64 {
        let generation = self.mark_core_ready();
        let mut session = self.sidecar.lock();
        session.process = Some(SidecarProcess { generation, pid });
        session.exit = Some(exit);
        generation
    }

    /// 接管上一次界面留下的内核。
    async fn adopt_running_core(&self, socket: &Path) -> Adoption {
        let Some(pid) = find_core_by_socket(socket) else {
            return Adoption::NoCore;
        };
        if poll_sidecar_readiness(5, SIDECAR_READINESS_INTERVAL, probe_core_api)
            .await
            .is_err()
        {
            return Adoption::Unresponsive(pid);
        }

        let (exited, exit) = watch::channel(false);
        let generation = self.track_sidecar(pid, exit);
        AsyncHandler::spawn(move || async move {
            while pid_is_alive(pid) {
                tokio::time::sleep(ADOPTED_CORE_POLL_INTERVAL).await;
            }
            let _ = exited.send(true);
            Self::global().sidecar_terminated(generation, "内核进程已退出").await;
        });
        self.core_started(RunningMode::Sidecar, process_start_time(pid));
        logging!(info, Type::Core, "adopted running core PID {pid}");
        Adoption::Adopted
    }

    /// 只接管已在运行的内核，不启动新的，也不替换没有响应的内核。
    /// 一次性的命令用它：命令结束后内核的去留不该由它决定。
    pub async fn attach_running_core(&self) -> Result<bool> {
        let _life = self.lifecycle_lock.lock().await;
        if self.is_running() {
            return Ok(true);
        }
        let socket = dirs::sidecar_ipc_path()?;
        match self.adopt_running_core(&socket).await {
            Adoption::Adopted => Ok(true),
            Adoption::NoCore => Ok(false),
            Adoption::Unresponsive(pid) => {
                anyhow::bail!("内核进程 {pid} 在运行，但控制接口没有响应")
            }
        }
    }

    pub(super) async fn start_core_by_sidecar(&self) -> Result<()> {
        self.wait_for_sidecar_exit().await?;
        self.core_stopped();

        let sidecar_ipc = dirs::sidecar_ipc_path()?;
        match self.adopt_running_core(&sidecar_ipc).await {
            Adoption::Adopted => return Ok(()),
            Adoption::NoCore => {}
            Adoption::Unresponsive(pid) => {
                logging!(
                    warn,
                    Type::Core,
                    "found core PID {pid} on the control socket but its API does not answer; replacing it"
                );
                terminate_pid(pid).await;
            }
        }

        let clash_core = Config::verge().await.latest_arc().get_valid_clash_core();
        let core_path = dirs::core_path(clash_core.as_str())?;
        if !core_path.exists() {
            return Err(CoreMissing {
                core: clash_core.as_str().to_owned(),
                path: core_path,
            }
            .into());
        }

        let config_file = Config::generate_file().await?;
        let config_dir = dirs::app_home_dir()?;
        discard_unwritable_core_cache(&config_dir);

        let log_path = dirs::core_log_path()?;
        if let Some(parent) = log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Truncated on every start and opened for appending, so a later trim by the app is safe.
        std::fs::File::create(&log_path)
            .with_context(|| format!("failed to create the core log {}", log_path.display()))?;
        let log = std::fs::OpenOptions::new().append(true).open(&log_path)?;

        let mut command = tokio::process::Command::new(&core_path);
        command
            .args([
                "-d",
                dirs::path_to_str(&config_dir)?,
                "-f",
                dirs::path_to_str(&config_file)?,
                "-ext-ctl-unix",
                dirs::path_to_str(&sidecar_ipc)?,
            ])
            .current_dir(&config_dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        // SAFETY: the closure runs between fork and exec and only calls async-signal-safe functions.
        unsafe {
            command.pre_exec(|| {
                // 上游同样以 0o077 启动内核，避免控制套接字和缓存被其他用户读取。
                libc::umask(0o077);
                // 独立会话：终端关闭时的 SIGHUP 不会带走内核。
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|error| {
            anyhow::anyhow!(
                "failed to start sidecar core {clash_core:?} with config {} and data directory {}: {error:#}",
                config_file.display(),
                config_dir.display()
            )
        })?;
        let pid = child.id().context("the sidecar core exited before reporting its PID")?;

        let (exited, exit) = watch::channel(false);
        let generation = self.track_sidecar(pid, exit);
        AsyncHandler::spawn(move || async move {
            let message = match child.wait().await {
                Ok(status) => match status.code() {
                    Some(code) => format!("Process terminated with code: {code}"),
                    None => format!("Process terminated: {status}"),
                },
                Err(error) => format!("failed to wait for the core: {error}"),
            };
            CLASH_LOGGER.append_log(message.clone());
            let _ = exited.send(true);
            Self::global().sidecar_terminated(generation, &message).await;
        });

        let readiness =
            poll_sidecar_readiness(SIDECAR_READINESS_ATTEMPTS, SIDECAR_READINESS_INTERVAL, probe_core_api).await;
        if let Err(readiness_error) = readiness {
            // Taking the process first keeps the exit monitor from reporting this as a crash.
            let _ = self.sidecar.lock().process.take();
            self.core_stopped();
            terminate_pid(pid).await;
            let tail = core_log_tail(&log_path);
            return Err(if tail.is_empty() {
                readiness_error
            } else {
                readiness_error.context(tail)
            });
        }

        self.core_started(RunningMode::Sidecar, SystemTime::now());
        self.restore_selected_nodes().await;

        Ok(())
    }

    /// 监视任务发现内核进程退出后调用。主动停止的内核已经从会话里取走，这里什么都不做。
    async fn sidecar_terminated(&self, terminated_generation: u64, message: &str) {
        let _ = self.invalidate_core_readiness_if(terminated_generation);
        let _life = self.lifecycle_lock.lock().await;
        {
            let mut session = self.sidecar.lock();
            let current = session.process.as_ref().map(|process| process.generation);
            if !should_clear_terminated_sidecar(self.get_running_mode(), current, terminated_generation) {
                return;
            }
            session.process.take();
            session.exit.take();
        }
        self.core_stopped();
        let tail = self.core_log_tail();
        let detail = if tail.is_empty() {
            message.to_owned()
        } else {
            format!("{message}\n{tail}")
        };
        logging!(warn, Type::Core, "core exited unexpectedly: {message}");
        self.record_startup_error(CoreFailure::Exited(detail.clone()));
        Handle::notice(NoticeStatus::CoreExited, detail);
        announce(Refresh::Clash);
    }

    pub(super) async fn stop_core_by_sidecar(&self) -> Result<()> {
        let process = self.sidecar.lock().process.take();
        if let Some(process) = process
            && let Err(error) = send_signal(process.pid, libc::SIGTERM)
            && error.raw_os_error() != Some(libc::ESRCH)
        {
            logging!(
                warn,
                Type::Core,
                "failed to terminate sidecar PID {}: {error:#}",
                process.pid
            );
        }
        let result = match self.wait_for_sidecar_exit().await {
            Ok(()) => Ok(()),
            Err(error) => {
                // mihomo normally exits on SIGTERM; a core that ignores it is killed outright.
                let pid = dirs::sidecar_ipc_path()
                    .ok()
                    .and_then(|socket| find_core_by_socket(&socket));
                if let Some(pid) = pid {
                    let _ = send_signal(pid, libc::SIGKILL);
                }
                self.wait_for_sidecar_exit().await.map_err(|_| error)
            }
        };
        self.core_stopped();
        result
    }

    async fn wait_for_sidecar_exit(&self) -> Result<()> {
        // The lifecycle lock serializes callers. Keep a receipt in the session across timeouts.
        let exit = self.sidecar.lock().exit.clone();
        if let Some(mut exit) = exit {
            tokio::time::timeout(SIDECAR_EXIT_TIMEOUT, exit.wait_for(|exited| *exited))
                .await
                .context("Sidecar has not exited; core handoff is blocked")?
                .map_err(|_| anyhow::anyhow!("Sidecar exit monitoring failed"))?;
            self.sidecar.lock().exit.take();
        }
        Ok(())
    }

    pub async fn start_core(&self) -> Result<()> {
        if !self.try_start_config_update() {
            anyhow::bail!("configuration update is already running");
        }
        let _config_update = DropGuard::new((), |()| {
            self.finish_config_update();
        });
        self.start_core_during_config_update().await
    }

    pub(crate) async fn start_core_during_config_update(&self) -> Result<()> {
        let _life = self.lifecycle_lock.lock().await;
        self.start_core_inner().await?;
        if !self.is_running() || self.current_core_readiness_generation().is_none() {
            anyhow::bail!("core did not become ready after start");
        }
        Ok(())
    }

    async fn start_core_inner(&self) -> Result<()> {
        if Handle::global().is_exiting() {
            return Ok(());
        }

        if self.is_running() {
            logging!(
                debug,
                Type::Core,
                "start_core called while a core is running; treated as no-op"
            );
            return Ok(());
        }

        let result = self.start_core_by_sidecar().await;
        // A failed start must not leave a locally reported running mode.
        if let Err(error) = &result {
            self.core_stopped();
            if error.downcast_ref::<CoreMissing>().is_none() {
                self.record_startup_error(CoreFailure::StartFailed(format!("{error:#}")));
            }
        }
        result
    }

    pub async fn stop_core(&self) -> Result<()> {
        let _life = self.lifecycle_lock.lock().await;
        self.stop_core_inner().await
    }

    async fn stop_core_inner(&self) -> Result<()> {
        CLASH_LOGGER.clear_logs();
        match self.get_running_mode() {
            RunningMode::Sidecar => self.stop_core_by_sidecar().await,
            RunningMode::NotRunning => Ok(()),
        }
    }

    pub async fn restart_core(&self) -> Result<()> {
        if !self.try_start_config_update() {
            anyhow::bail!("configuration update is already running");
        }
        let _config_update = DropGuard::new((), |()| {
            self.finish_config_update();
        });
        self.restart_core_during_config_update().await
    }

    pub(crate) async fn restart_core_during_config_update(&self) -> Result<()> {
        let _life = self.lifecycle_lock.lock().await;
        self.stop_core_inner().await?;
        self.start_core_inner().await?;
        if !self.is_running() || self.current_core_readiness_generation().is_none() {
            anyhow::bail!("core did not become ready after restart");
        }
        Ok(())
    }

    pub async fn change_core(&self, clash_core: &TriString) -> Result<()> {
        if !IVerge::VALID_CLASH_CORES.contains(&clash_core.as_str()) {
            anyhow::bail!("invalid clash core: {clash_core}");
        }
        let core_path = dirs::core_path(clash_core.as_str())?;
        if !core_path.exists() {
            return Err(CoreMissing {
                core: clash_core.as_str().to_owned(),
                path: core_path,
            }
            .into());
        }

        Config::verge().await.edit_draft(|d| {
            d.clash_core = Some(clash_core.to_owned());
        });
        Config::verge().await.apply();

        let verge_data = Config::verge().await.latest_arc();
        verge_data.save_file().await?;
        self.update_config_checked().await
    }

    /// 内核日志文件过大时清空。内核以追加方式写入，清空后继续从文件开头写。
    pub fn trim_core_log(&self) {
        let Ok(path) = dirs::core_log_path() else {
            return;
        };
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > CORE_LOG_MAX_BYTES)
            && let Ok(file) = std::fs::OpenOptions::new().write(true).open(&path)
        {
            let _ = file.set_len(0);
        }
    }
}

async fn terminate_pid(pid: u32) {
    let _ = send_signal(pid, libc::SIGTERM);
    for signal in [libc::SIGKILL, libc::SIGKILL] {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while pid_is_alive(pid) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if !pid_is_alive(pid) {
            return;
        }
        let _ = send_signal(pid, signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_sidecar_generation_is_cleared() {
        assert!(should_clear_terminated_sidecar(RunningMode::Sidecar, Some(3), 3));
        assert!(!should_clear_terminated_sidecar(RunningMode::Sidecar, Some(5), 3));
        assert!(!should_clear_terminated_sidecar(RunningMode::Sidecar, None, 3));
        assert!(!should_clear_terminated_sidecar(RunningMode::NotRunning, Some(3), 3));
    }

    #[test]
    fn a_core_is_only_matched_by_its_exact_control_socket() {
        // This test process was not started with `-ext-ctl-unix`, so nothing may match.
        assert_eq!(
            find_core_by_socket(Path::new("/nonexistent/clash-verge-cli-test.sock")),
            None
        );
    }

    #[test]
    fn the_log_tail_keeps_only_the_last_lines() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("clash-verge-cli-log-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("core.log");
        let lines: Vec<String> = (0..40).map(|index| format!("line {index}")).collect();
        std::fs::write(&path, lines.join("\n\n"))?;
        let tail = core_log_tail(&path);
        assert_eq!(tail.lines().count(), CORE_LOG_TAIL_LINES);
        assert!(tail.ends_with("line 39"));
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
