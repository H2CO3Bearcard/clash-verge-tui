//! 日志页：内核的实时日志。默认跟随最新的一条，向上移动后停在原处。

use super::{FILTER_HINTS, Hints, padded, split_top};
use crate::tui::{
    app::{Ctx, Out},
    modal::{Info, Modal, Select, SelectKind},
    scroll::Scroll,
    streams::{LogEntry, LogFilter},
    text, theme,
    widgets::{self, Filter},
};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};

const LEVEL_WIDTH: usize = 7;

pub(crate) struct LogsPage {
    pub filter: Filter,
    scroll: Scroll,
    /// 光标跟着最新的日志走
    follow: bool,
    /// 不跟随时光标所在日志的序号
    anchor: u64,
}

impl Default for LogsPage {
    fn default() -> Self {
        Self {
            filter: Filter::default(),
            scroll: Scroll::default(),
            follow: true,
            anchor: 0,
        }
    }
}

fn level_style(level: &str) -> Style {
    match level {
        "error" | "fatal" => theme::fg(theme::ERR),
        "warning" | "warn" => theme::fg(theme::WARN),
        "debug" => theme::dim(),
        _ => theme::fg(theme::OK),
    }
}

fn matches(entry: &LogEntry, needle: &str) -> bool {
    needle.is_empty() || text::contains_ignore_case(&entry.payload, needle) || entry.level.contains(needle)
}

impl LogsPage {
    /// 过滤后的日志，带着各自的序号。
    fn rows(&self, ctx: &Ctx) -> Vec<(u64, LogEntry)> {
        let needle = self.filter.needle();
        let level = ctx.live.log_level();
        let data = ctx.live.data.lock();
        let first = data.logs_total - data.logs.len() as u64;
        data.logs
            .iter()
            .enumerate()
            .filter(|(_, entry)| level.admits(&entry.level) && matches(entry, &needle))
            .map(|(index, entry)| (first + index as u64, entry.clone()))
            .collect()
    }

    pub(crate) fn hints(&self, ctx: &Ctx) -> Hints {
        if self.filter.editing {
            return FILTER_HINTS.to_vec();
        }
        vec![
            ("l", "日志等级"),
            ("p", if ctx.live.logs_paused() { "继续" } else { "暂停" }),
            ("c", "清除"),
            ("/", "过滤"),
            ("Enter", "全文"),
            ("G", "最新"),
        ]
    }

    pub(crate) fn key(&mut self, key: KeyEvent, ctx: &Ctx, out: &mut Out) {
        if self.filter.key(key) {
            self.follow = true;
            return;
        }
        match key.code {
            KeyCode::Char('/') => self.filter.editing = true,
            KeyCode::Esc => {
                self.filter.input.clear();
                self.follow = true;
            }
            KeyCode::Char('l') => {
                let current = ctx.live.log_level();
                out.open(Modal::Select(Select::new(
                    "日志等级",
                    LogFilter::ALL.iter().map(|level| level.label().to_owned()).collect(),
                    LogFilter::ALL.iter().position(|level| *level == current).unwrap_or(1),
                    SelectKind::AppLogLevel,
                )));
            }
            KeyCode::Char('p') => ctx.live.set_logs_paused(!ctx.live.logs_paused()),
            KeyCode::Char('c') => {
                ctx.live.clear_logs();
                self.follow = true;
            }
            KeyCode::Enter => {
                let rows = self.rows(ctx);
                if let Some((_, entry)) = rows.get(self.scroll.selected) {
                    out.open(Modal::Info(Info::new(
                        &format!("{} {}", entry.time, entry.level),
                        vec![entry.payload.clone()],
                    )));
                }
            }
            code => {
                let rows = self.rows(ctx);
                if self.scroll.key(code, rows.len()) {
                    self.follow = self.scroll.selected + 1 >= rows.len();
                    if let Some((sequence, _)) = rows.get(self.scroll.selected) {
                        self.anchor = *sequence;
                    }
                }
            }
        }
    }

    pub(crate) fn render(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        let rows = self.rows(ctx);
        let paused = ctx.live.logs_paused();

        let (top, body) = split_top(area, 1);
        let mut spans = vec![Span::styled(
            format!(" 等级: {}   {} 条", ctx.live.log_level().label(), rows.len()),
            theme::dim(),
        )];
        if paused {
            spans.push(Span::styled("   已暂停", theme::fg(theme::WARN)));
        } else if !self.follow {
            spans.push(Span::styled("   已停止跟随，按 G 回到最新", theme::fg(theme::WARN)));
        }
        let used = spans.iter().map(|span| text::width(&span.content)).sum::<usize>() as u16 + 3;
        frame.render_widget(Paragraph::new(Line::from(spans)), top);
        if self.filter.is_active() && top.width > used {
            self.filter
                .render(frame, Rect::new(top.x + used, top.y, top.width - used, 1));
        }

        let inner = padded(widgets::card(frame, body, "日志", true));
        if rows.is_empty() {
            widgets::empty(
                frame,
                inner,
                if !ctx.running {
                    "内核未运行"
                } else if self.filter.is_active() {
                    "没有匹配的日志"
                } else {
                    "暂无日志"
                },
            );
            return;
        }
        self.scroll.selected = if self.follow {
            rows.len() - 1
        } else {
            // 锚定的那条被挤掉后，停在它之后最早的一条上。
            rows.iter()
                .position(|(sequence, _)| *sequence >= self.anchor)
                .unwrap_or(rows.len() - 1)
        };
        self.scroll.clamp(rows.len(), usize::from(inner.height));

        let width = usize::from(inner.width);
        let payload_width = width.saturating_sub(8 + 1 + LEVEL_WIDTH + 1);
        let lines: Vec<Line<'static>> = self
            .scroll
            .range(rows.len())
            .map(|index| {
                let (_, entry) = &rows[index];
                let selected = index == self.scroll.selected;
                let line = Line::from(vec![
                    Span::styled(
                        format!("{} ", entry.time),
                        theme::unless_selected(theme::dim(), selected),
                    ),
                    Span::styled(
                        format!("{} ", text::pad(&entry.level, LEVEL_WIDTH)),
                        theme::unless_selected(level_style(&entry.level), selected),
                    ),
                    Span::raw(text::pad(&entry.payload, payload_width)),
                ]);
                // 跟随时不画光标，画面不会跟着每条新日志闪动。
                if selected && !self.follow {
                    line.style(theme::selected())
                } else {
                    line
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
    }
}
