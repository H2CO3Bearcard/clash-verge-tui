//! clash-verge-cli：Linux 终端下的 mihomo 管理界面。
//!
//! 后端逻辑移植自 clash-verge-rev 的 `src-tauri`，界面用 ratatui 重写。

mod cli;
mod config;
mod constants;
mod core;
mod enhance;
mod feat;
mod process;
mod tui;
mod utils;

use cli::Command;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match Command::parse(&args) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("{message}\n\n{}", cli::usage());
            return ExitCode::from(2);
        }
    };
    let result = match command {
        Command::Help => {
            print!("{}", cli::usage());
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("clash-verge-cli {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Command::Tui => run_tui(),
        Command::Init { force } => runtime().and_then(|runtime| runtime.block_on(cli::init(force))),
        Command::Update { all } => runtime().and_then(|runtime| runtime.block_on(cli::update(all))),
        Command::Upgrade { check } => runtime().and_then(|runtime| runtime.block_on(cli::upgrade(check))),
    };
    result.unwrap_or_else(|error| {
        eprintln!("{error:#}");
        ExitCode::FAILURE
    })
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}

fn run_tui() -> anyhow::Result<ExitCode> {
    // 锁要在动任何文件之前拿到，并一直持有到进程结束。
    let _lock = cli::lock_for_tui()?;
    runtime()?.block_on(tui::run())?;
    Ok(ExitCode::SUCCESS)
}
