//! 命令行入口：解析参数、拿单实例锁，以及不进界面的 `init`、`update` 和 `upgrade` 子命令。
//!
//! `clash-verge-cli init` 写出默认配置，再从 GitHub 下载内核和 GeoData。
//! 下载遵循 `https_proxy`、`http_proxy` 这些环境变量：设置了就经它下载，没设置就直连。
//! 界面首次启动时也会建好配置并询问是否下载内核，`init` 用在脚本里，或者要先指定代理的时候。
//!
//! 订阅的自动更新由界面进程里的定时任务完成，界面退出后就停了。
//! `clash-verge-cli update` 做同样的事然后退出，交给 systemd 定时器或 cron 周期性地运行。
//! `clash-verge-cli upgrade` 用 `axoupdater` 库检查并更新程序自身，可以用 GitHub 令牌避免 API 限额。

use crate::{
    config::Config,
    core::CoreManager,
    feat::{
        self,
        core_upgrade::{self, InstallPlan, core_label},
        geodata,
    },
    utils::{
        self, dirs, help,
        instance::{self, Acquired, Holder, InstanceLock, Role},
        network::{self, ProxyType},
    },
};
use anyhow::Result;
use std::{
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

/// 界面启动时碰上正在进行的 `update`，最多等这么久。
const UPDATE_WAIT: Duration = Duration::from_secs(120);
const UPDATE_POLL: Duration = Duration::from_millis(200);

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Tui,
    Init { force: bool },
    Update { all: bool },
    Upgrade { check: bool },
    Help,
    Version,
}

impl Command {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut args = args.iter().map(String::as_str);
        let command = match args.next() {
            None => Self::Tui,
            Some("-h" | "--help" | "help") => Self::Help,
            Some("-V" | "--version") => Self::Version,
            Some("init") => {
                let mut force = false;
                for option in args.by_ref() {
                    match option {
                        "--force" | "-f" => force = true,
                        other => return Err(format!("init 不认识的选项: {other}")),
                    }
                }
                Self::Init { force }
            }
            Some("update") => {
                let mut all = false;
                for option in args.by_ref() {
                    match option {
                        "--all" | "-a" => all = true,
                        other => return Err(format!("update 不认识的选项: {other}")),
                    }
                }
                Self::Update { all }
            }
            Some("upgrade") => {
                let mut check = false;
                for option in args.by_ref() {
                    match option {
                        "--check" | "-c" => check = true,
                        other => return Err(format!("upgrade 不认识的选项: {other}")),
                    }
                }
                Self::Upgrade { check }
            }
            Some(other) => return Err(format!("不认识的参数: {other}")),
        };
        match args.next() {
            Some(extra) => Err(format!("多余的参数: {extra}")),
            None => Ok(command),
        }
    }
}

pub fn usage() -> String {
    format!(
        "clash-verge-cli {version}
{description}

用法:
  clash-verge-cli                启动界面
  clash-verge-cli init           初始化：写出默认配置，下载内核和 GeoData，然后退出
  clash-verge-cli init --force   同上，内核和 GeoData 已经存在时也重新下载
  clash-verge-cli update         更新已到更新时间的远程订阅，然后退出
  clash-verge-cli update --all   更新全部远程订阅，然后退出
  clash-verge-cli upgrade        检查并升级 clash-verge-cli 自身，然后退出
  clash-verge-cli upgrade --check 只检查是否有新版本，不安装
  clash-verge-cli --help         显示这段说明
  clash-verge-cli --version      显示版本号

环境变量:
  {home:<22} 数据目录，默认 ~/.local/share/clash-verge-cli
  {log:<22} 应用日志等级: error、warn、info、debug、trace
  {editor:<22} 编辑订阅文件时使用的编辑器
  https_proxy, http_proxy, all_proxy
  {blank:<22} init 和 upgrade 从 GitHub 下载时使用的代理，没有设置就直连
  GH_TOKEN, GITHUB_TOKEN
  {blank:<22} 检查程序更新时使用的 GitHub 令牌，可选，用来提高 API 限额
",
        version = env!("CARGO_PKG_VERSION"),
        description = env!("CARGO_PKG_DESCRIPTION"),
        home = dirs::HOME_ENV,
        log = utils::logger::LEVEL_ENV,
        editor = "VISUAL, EDITOR",
        blank = "",
    )
}

fn home_label() -> String {
    dirs::app_home_dir().map_or_else(|_| "数据目录".to_owned(), |home| home.display().to_string())
}

fn pid_label(holder: Holder) -> String {
    holder.pid.map_or_else(String::new, |pid| format!("（进程号 {pid}）"))
}

/// 界面用的锁。数据目录被另一个界面占用时返回要显示的说明。
pub fn lock_for_tui() -> Result<InstanceLock> {
    let started = Instant::now();
    let mut announced = false;
    loop {
        let holder = match instance::acquire(Role::Tui)? {
            Acquired::Locked(lock) => return Ok(lock),
            Acquired::HeldBy(holder) => holder,
        };
        match holder.role {
            Some(Role::Update) => {}
            Some(Role::Init) => anyhow::bail!(
                "初始化{}正在进行，可能还在下载内核。请等它结束后再启动界面。",
                pid_label(holder)
            ),
            _ => anyhow::bail!(
                "数据目录 {} 正被另一个 clash-verge-cli 使用{}。\n同一个数据目录只能运行一个实例；要同时运行多个，请用 {} 指定不同的数据目录。",
                home_label(),
                pid_label(holder),
                dirs::HOME_ENV
            ),
        }
        if started.elapsed() >= UPDATE_WAIT {
            anyhow::bail!("后台的订阅更新{}一直没有结束，请稍后再试。", pid_label(holder));
        }
        if !std::mem::replace(&mut announced, true) {
            eprintln!("后台的订阅更新{}正在进行，等它结束…", pid_label(holder));
        }
        std::thread::sleep(UPDATE_POLL);
    }
}

/// `init` 要检查的配置文件。
fn config_files() -> Result<Vec<PathBuf>> {
    Ok(vec![
        dirs::clash_path()?,
        dirs::verge_path()?,
        dirs::profiles_path()?,
        dirs::app_home_dir()?.join(crate::constants::files::DNS_CONFIG),
    ])
}

fn megabytes(bytes: usize) -> String {
    format!("{:.1} MB", bytes as f64 / 1024.0 / 1024.0)
}

/// `init` 下载时走哪条路：环境变量里有代理就只用它，没有就直连。
fn init_routes(has_environment_proxy: bool) -> [ProxyType; 1] {
    if has_environment_proxy {
        [ProxyType::System]
    } else {
        [ProxyType::None]
    }
}

fn report_download_failure(what: &str, error: &anyhow::Error) {
    eprintln!("{what} 下载失败: {}", help::mask_err(&format!("{error:#}")));
}

/// `clash-verge-cli init`。已有的配置文件不会被改动，已有的内核和 GeoData 默认跳过。
pub async fn init(force: bool) -> Result<ExitCode> {
    let _lock = match instance::acquire(Role::Init)? {
        Acquired::Locked(lock) => lock,
        Acquired::HeldBy(holder) => {
            match holder.role {
                Some(Role::Init) => eprintln!("另一个初始化{}正在进行。", pid_label(holder)),
                Some(Role::Update) => eprintln!("后台的订阅更新{}正在进行，请稍后再试。", pid_label(holder)),
                _ => eprintln!(
                    "clash-verge-cli 的界面{}正在运行，配置已经由它建好。内核可以在设置页安装或升级。",
                    pid_label(holder)
                ),
            }
            return Ok(ExitCode::FAILURE);
        }
    };
    utils::logger::init()?;
    println!("数据目录: {}", home_label());

    let files = config_files()?;
    let missing: Vec<&PathBuf> = files.iter().filter(|path| !path.exists()).collect();
    utils::init::init_config().await?;
    Config::init_config_before_window().await?;
    if missing.is_empty() {
        println!("配置文件已经存在，保持不变。");
    } else {
        let names: Vec<String> = missing
            .iter()
            .filter_map(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        println!("已写出默认配置: {}", names.join("、"));
    }

    let proxy = network::environment_proxy_label();
    match &proxy {
        Some(proxy) => println!("下载经环境变量里的代理 {proxy}。"),
        None => println!("没有设置 https_proxy 或 http_proxy，直接连接 GitHub。"),
    }
    let routes = init_routes(proxy.is_some());
    let mut failed = false;

    let core = Config::verge().await.latest_arc().get_valid_clash_core();
    let label = core_label(core.as_str());
    let installed = core_upgrade::installed_core_version(core.as_str()).await;
    match installed {
        Some(version) if !force => println!("{label} 已安装（{version}），跳过。"),
        _ => {
            println!("正在下载 {label}…");
            let plan = InstallPlan {
                force,
                routes: &routes,
                activate: false,
            };
            // 只为了知道内核是否在运行。换文件不影响正在运行的进程。
            let running = CoreManager::global().attach_running_core().await.unwrap_or(false);
            match core_upgrade::install_with(core.as_str(), &plan).await {
                Ok(report) => {
                    println!(
                        "{label} {} 已安装到 {}",
                        report.version,
                        dirs::core_bin_dir()?.display()
                    );
                    if running {
                        println!("内核正在运行，新的内核文件在下次重启内核后生效。");
                    }
                }
                Err(error) => {
                    failed = true;
                    report_download_failure(label, &error);
                }
            }
        }
    }

    for file in &geodata::FILES {
        if !force && geodata::existing(file).is_some() {
            println!("{} 已存在，跳过。", file.name);
            continue;
        }
        println!("正在下载 {}…", file.name);
        match geodata::download(file, &routes).await {
            Ok(bytes) => println!("{} 已下载（{}）", file.name, megabytes(bytes)),
            Err(error) => {
                failed = true;
                report_download_failure(file.name, &error);
            }
        }
    }

    log::logger().flush();
    if failed {
        eprintln!(
            "初始化没有全部完成。{}解决后重新运行 clash-verge-cli init，已完成的部分会跳过。",
            if proxy.is_some() {
                "请检查代理是否可用。"
            } else {
                "连不上 GitHub 时可以设置 https_proxy，例如 https_proxy=http://127.0.0.1:7890。"
            }
        );
        return Ok(ExitCode::FAILURE);
    }
    println!("初始化完成。运行 clash-verge-cli 启动界面。");
    Ok(ExitCode::SUCCESS)
}

/// `clash-verge-cli update`。界面在运行时什么都不做，订阅由界面里的定时任务更新。
pub async fn update(all: bool) -> Result<ExitCode> {
    let _lock = match instance::acquire(Role::Update)? {
        Acquired::Locked(lock) => lock,
        Acquired::HeldBy(holder) => {
            match holder.role {
                Some(Role::Update) => println!("另一个订阅更新{}正在进行，本次跳过。", pid_label(holder)),
                Some(Role::Init) => println!("初始化{}正在进行，本次跳过。", pid_label(holder)),
                _ => println!(
                    "clash-verge-cli 的界面{}正在运行，订阅由它自动更新，本次跳过。",
                    pid_label(holder)
                ),
            }
            return Ok(ExitCode::SUCCESS);
        }
    };
    utils::logger::init()?;
    utils::init::init_config().await?;
    Config::init_config_before_window().await?;

    let targets = update_targets(all).await;
    if targets.is_empty() {
        println!(
            "{}",
            if all {
                "没有远程订阅。"
            } else {
                "没有到更新时间的订阅。"
            }
        );
        return Ok(ExitCode::SUCCESS);
    }

    match CoreManager::global().attach_running_core().await {
        Ok(true) => println!("内核正在运行，当前订阅更新后立即应用。"),
        Ok(false) => println!("内核没有运行，更新只保存到磁盘，下次启动内核时生效。"),
        Err(error) => eprintln!("{error:#}。更新只保存到磁盘。"),
    }

    let mut failed = 0;
    for (uid, name) in &targets {
        // `--all` 等同于在界面里手动更新：关闭了自动更新的订阅也会更新。
        match feat::subscription::update_profile(uid, None, all).await {
            Ok(()) => println!("已更新: {name}"),
            Err(error) => {
                failed += 1;
                eprintln!("更新失败: {name}: {}", help::mask_err(&format!("{error:#}")));
            }
        }
    }
    // 这一步平时由后台任务完成，进程马上要退出，所以在这里等它做完。
    if let Err(error) = Config::sync_dns_override().await {
        log::warn!(target: "app", "failed to sync the DNS override state: {error:#}");
    }
    log::logger().flush();
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// `clash-verge-cli upgrade`。检查并更新程序自身，不需要额外的更新器可执行文件。
pub async fn upgrade(check: bool) -> Result<ExitCode> {
    if check {
        match feat::app_upgrade::check().await {
            Ok(feat::app_upgrade::CheckOutcome::UpToDate { current }) => {
                println!("当前已是最新版本 {current}。");
            }
            Ok(feat::app_upgrade::CheckOutcome::Available { current, latest }) => {
                println!("发现新版本 {latest}（当前 {current}）。运行 clash-verge-cli upgrade 进行更新。");
            }
            Err(error) => {
                eprintln!("检查更新失败: {}", help::mask_err(&format!("{error:#}")));
                return Ok(ExitCode::FAILURE);
            }
        }
        return Ok(ExitCode::SUCCESS);
    }
    match feat::app_upgrade::upgrade(false).await {
        Ok(outcome) if outcome.updated => {
            println!(
                "已升级到 {}（原版本 {}）。重新启动 clash-verge-cli 后生效。",
                outcome.version, outcome.previous
            );
        }
        Ok(outcome) => println!("当前已是最新版本 {}。", outcome.version),
        Err(error) => {
            eprintln!("升级程序失败: {}", help::mask_err(&format!("{error:#}")));
            return Ok(ExitCode::FAILURE);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// 要更新的订阅：uid 和名称。
async fn update_targets(all: bool) -> Vec<(String, String)> {
    let due: Option<Vec<String>> = if all {
        None
    } else {
        Some(
            feat::timer::due_profiles(true)
                .await
                .into_iter()
                .map(|(uid, _)| uid)
                .collect(),
        )
    };
    let profiles = Config::profiles().await.data_arc();
    profiles
        .items
        .iter()
        .flatten()
        .filter(|item| item.itype.as_deref() == Some("remote"))
        .filter_map(|item| {
            let uid = item.uid.as_ref()?.to_string();
            if due.as_ref().is_some_and(|due| !due.contains(&uid)) {
                return None;
            }
            Some((uid, item.name.as_deref().unwrap_or("未命名").to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        Command::parse(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn arguments_select_the_command() {
        assert_eq!(parse(&[]), Ok(Command::Tui));
        assert_eq!(parse(&["init"]), Ok(Command::Init { force: false }));
        assert_eq!(parse(&["init", "--force"]), Ok(Command::Init { force: true }));
        assert!(parse(&["init", "--all"]).is_err());
        assert_eq!(parse(&["update"]), Ok(Command::Update { all: false }));
        assert_eq!(parse(&["update", "--all"]), Ok(Command::Update { all: true }));
        assert_eq!(parse(&["upgrade"]), Ok(Command::Upgrade { check: false }));
        assert_eq!(parse(&["upgrade", "--check"]), Ok(Command::Upgrade { check: true }));
        assert_eq!(parse(&["upgrade", "-c"]), Ok(Command::Upgrade { check: true }));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        assert_eq!(parse(&["-V"]), Ok(Command::Version));
        assert!(parse(&["update", "--force"]).is_err());
        assert!(parse(&["upgrade", "--all"]).is_err());
        assert!(parse(&["start"]).is_err());
        assert!(parse(&["--version", "extra"]).is_err());
    }

    #[test]
    fn init_downloads_through_the_environment_proxy_only_when_one_is_set() {
        assert_eq!(init_routes(true), [ProxyType::System]);
        assert_eq!(init_routes(false), [ProxyType::None]);
        assert_eq!(megabytes(8_518_834), "8.1 MB");
    }
}
