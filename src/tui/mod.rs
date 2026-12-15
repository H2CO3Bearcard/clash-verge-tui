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
use ratatui::{
    DefaultTerminal, Terminal,
    backend::{ClearType as BackendClearType, CrosstermBackend},
    buffer::{Buffer, Cell, CellDiffOption},
};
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
    let mut wide = WideCells::default();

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
            if app.take_full_redraw() {
                clear_for_redraw(terminal)?;
                wide.clear();
            }
            terminal.draw(|frame| {
                app.render(frame);
                wide.prepare(frame.buffer_mut());
            })?;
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

/// 清屏并丢弃上一帧，让下一次绘制整屏重画。
///
/// ratatui 默认只输出与上一帧不同的单元格。只做差量刷新时，部分终端会在上一页的
/// 宽字符附近留下残影，所以切换页面后主动清屏，并重置上一帧。
/// 这里不用 `Terminal::clear`，它会查询光标位置，终端不回答时会等到超时。
fn clear_for_redraw<B: ratatui::backend::Backend>(terminal: &mut Terminal<B>) -> Result<(), B::Error> {
    terminal.backend_mut().clear_region(BackendClearType::All)?;
    terminal.swap_buffers();
    Ok(())
}

/// 记住上一帧宽字符的位置，在这一帧变窄或清空时强制重写它占过的尾格。
///
/// ratatui 的差量刷新在宽字符被窄字符替换时通常会跳过尾格，依赖终端自己清理。
/// 终端把旗标这类双码位序列画成两列独立字符时，尾格会残留后半个字符。
#[derive(Default)]
struct WideCells {
    previous: Vec<(u16, u16, u16)>,
}

impl WideCells {
    fn clear(&mut self) {
        self.previous.clear();
    }

    fn prepare(&mut self, buffer: &mut Buffer) {
        for &(x, y, width) in &self.previous {
            let current = buffer.cell((x, y)).map_or(0, symbol_width);
            if current < width {
                for trailing in x + 1..x + width {
                    if let Some(cell) = buffer.cell_mut((trailing, y)) {
                        cell.set_diff_option(CellDiffOption::AlwaysUpdate);
                    }
                }
            }
        }
        self.previous.clear();
        for y in buffer.area.top()..buffer.area.bottom() {
            for x in buffer.area.left()..buffer.area.right() {
                if let Some(cell) = buffer.cell((x, y)) {
                    let width = symbol_width(cell);
                    if width > 1 {
                        self.previous.push((x, y, width));
                    }
                }
            }
        }
    }
}

fn symbol_width(cell: &Cell) -> u16 {
    u16::try_from(text::width(cell.symbol())).unwrap_or(u16::MAX)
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

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, widgets::Paragraph};

    #[test]
    fn clearing_for_redraw_clears_the_screen_and_forces_a_full_redraw() {
        let mut terminal = Terminal::new(TestBackend::new(10, 1)).unwrap_or_else(|never| match never {});
        let render = |terminal: &mut Terminal<TestBackend>| {
            let result = terminal.draw(|frame| frame.render_widget(Paragraph::new("旧页面"), frame.area()));
            if result.is_err() {
                panic!("绘制测试页面失败");
            }
        };

        render(&mut terminal);
        terminal.backend().assert_buffer_lines(["旧页面    "]);

        if let Err(error) = clear_for_redraw(&mut terminal) {
            panic!("清屏失败: {error:?}");
        }
        terminal.backend().assert_buffer_lines(["          "]);

        render(&mut terminal);
        terminal.backend().assert_buffer_lines(["旧页面    "]);
    }

    #[test]
    fn a_disappearing_wide_grapheme_forces_its_trailing_cell_to_refresh() {
        use ratatui::{buffer::Buffer, layout::Rect, style::Style};

        let mut wide = WideCells::default();
        let area = Rect::new(0, 0, 4, 1);

        let mut previous = Buffer::empty(area);
        previous.set_string(0, 0, "🇯🇵", Style::new());
        wide.prepare(&mut previous);

        let mut next = Buffer::empty(area);
        wide.prepare(&mut next);

        let updates = previous.diff(&next);
        assert!(updates.iter().any(|(x, y, _)| *x == 1 && *y == 0));

        let mut flag = Buffer::empty(area);
        flag.set_string(0, 0, "🇯🇵", Style::new());
        wide.prepare(&mut flag);
        let mut current = Buffer::empty(area);
        current.set_string(0, 0, "中文", Style::new());
        wide.prepare(&mut current);
        assert_ne!(
            current.cell((1, 0)).map(|cell| cell.diff_option),
            Some(CellDiffOption::AlwaysUpdate)
        );
    }
}
