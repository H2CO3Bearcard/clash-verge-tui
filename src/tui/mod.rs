//! 终端界面。
//!
//! 一个事件循环合并四路输入：键盘、后端通知、后台操作的结果、定时器。
//! 所有耗时的操作都在独立任务里执行，循环本身只做状态更新和绘制。
//! 唯一的例外是外部编辑器：它要独占终端，循环会挂起界面等它退出。

mod actions;
mod app;
mod data;
mod delay;
mod external;
mod forms;
mod input;
mod modal;
mod notice;
mod pages;
mod qr;
mod scroll;
mod streams;
mod text;
mod theme;
mod widgets;

use self::{
    actions::{Action, AppEvent},
    app::{App, Quit},
    external::{EditRequest, Edited, Session},
    streams::{Live, LogFilter},
};
use crate::{
    config::Config,
    core::{
        CoreManager,
        handle::Handle,
        notify::{self, BackendEvent},
    },
    utils,
};
use anyhow::Context as _;
use crossterm::{
    event::{DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyEventKind},
    execute,
    terminal::{Clear, ClearType, EnterAlternateScreen, enable_raw_mode},
};
use futures::StreamExt as _;
use ratatui::{DefaultTerminal, Terminal, backend::CrosstermBackend};
use std::{sync::Arc, time::Duration};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::mpsc::{UnboundedReceiver, unbounded_channel},
};

const TICK: Duration = Duration::from_millis(250);

pub async fn run() -> anyhow::Result<()> {
    utils::logger::init()?;
    utils::init::init_config().await?;
    Config::init_config_before_window().await?;

    let mut backend = notify::take_receiver().context("后端通知通道已被占用")?;
    let log_level = Config::verge()
        .await
        .latest_arc()
        .app_log_level
        .as_deref()
        .map_or(LogFilter::Info, LogFilter::from_name);
    let live = Live::new(log_level);
    streams::spawn(&live);

    let (tx, mut events) = unbounded_channel();
    let mut app = App::new(tx, Arc::clone(&live)).await;
    app.dispatch(Action::Startup);
    app.dispatch(Action::LoadCoreVersions);

    let mut terminal = ratatui::try_init().context("无法初始化终端")?;
    let _ = execute!(std::io::stdout(), EnableBracketedPaste);
    let result = event_loop(&mut terminal, &mut app, &mut backend, &mut events).await;
    let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();

    Handle::global().set_is_exiting();
    let manager = CoreManager::global();
    if manager.is_running() {
        if app.quit == Some(Quit::StopCore) {
            println!("正在停止内核…");
            match manager.stop_core().await {
                Ok(()) => println!("内核已停止。"),
                Err(error) => eprintln!("停止内核失败: {error:#}"),
            }
        } else {
            println!("内核仍在后台运行，再次运行 clash-verge-cli 可以继续管理。");
        }
    }
    result
}

async fn event_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    backend: &mut UnboundedReceiver<BackendEvent>,
    events: &mut UnboundedReceiver<AppEvent>,
) -> anyhow::Result<()> {
    let mut keys = EventStream::new();
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;

    let mut redraw = true;
    while app.quit.is_none() {
        if let Some(request) = app.take_edit_request() {
            // 读键盘的后台线程要先停掉，否则它会和编辑器抢输入。
            drop(keys);
            let edited = edit_externally(terminal, request).await;
            keys = EventStream::new();
            app.on_edited(edited?);
            redraw = true;
        }
        if redraw {
            app.sync().await;
            terminal.draw(|frame| app.render(frame))?;
        }
        redraw = true;
        tokio::select! {
            event = keys.next() => match event {
                Some(Ok(Event::Key(key))) if key.kind != KeyEventKind::Release => app.on_key(key),
                Some(Ok(Event::Paste(pasted))) => app.on_paste(&pasted),
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error).context("读取终端输入失败"),
                None => return Ok(()),
            },
            Some(event) = backend.recv() => app.on_backend_event(event),
            Some(event) = events.recv() => app.on_app_event(event),
            _ = tick.tick() => redraw = app.on_tick(),
            // 终端被关闭或进程被要求退出时，内核保持运行。
            _ = terminate.recv() => return Ok(()),
            _ = hangup.recv() => return Ok(()),
        }
    }
    Ok(())
}

/// 把终端交给外部编辑器，等它退出后恢复界面。
async fn edit_externally(terminal: &mut DefaultTerminal, request: EditRequest) -> anyhow::Result<Edited> {
    let session = match Session::prepare(request).await {
        Ok(session) => session,
        Err(message) => return Ok(Edited::Failed(message)),
    };
    let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    let ran = session.run().await;
    let edited = session.finish(ran).await;
    resume(terminal).context("编辑器退出后无法恢复终端")?;
    Ok(edited)
}

/// 重新接管终端。
///
/// 不用 `ratatui::try_init`，它会再装一次 panic 钩子。也不用 `Terminal::clear`，
/// 它要向终端查询光标位置，终端不回答时会等到超时。换一个新的 `Terminal`，下一次绘制就是完整的重绘。
fn resume(terminal: &mut DefaultTerminal) -> std::io::Result<()> {
    enable_raw_mode()?;
    execute!(
        std::io::stdout(),
        EnterAlternateScreen,
        Clear(ClearType::All),
        EnableBracketedPaste
    )?;
    *terminal = Terminal::new(CrosstermBackend::new(std::io::stdout()))?;
    Ok(())
}
