//! 连接页：实时的连接列表，可以过滤、排序、关闭。

use super::{FILTER_HINTS, Hints, padded, position, split_top, table};
use crate::{
    tui::{
        actions::Action,
        app::{Ctx, Out},
        modal::{Confirm, Info, Modal},
        scroll::Scroll,
        streams::ConnRow,
        text, theme,
        widgets::{self, Column, Filter, fixed, flex},
    },
    utils::format,
};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};

const COLUMNS: [Column; 9] = [
    flex("主机", 4, 16),
    fixed("下载速度", 10),
    fixed("上传速度", 10),
    flex("链路", 3, 10),
    flex("规则", 2, 8),
    fixed("进程", 10),
    fixed("连接时间", 8),
    fixed("源地址", 21),
    fixed("类型", 12),
];
/// 窄窗口里只留前几列。
const NARROW_COLUMNS: usize = 5;
const NARROW_WIDTH: u16 = 110;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Sort {
    #[default]
    Default,
    Upload,
    Download,
}

impl Sort {
    fn label(self) -> &'static str {
        match self {
            Self::Default => "默认",
            Self::Upload => "上传速度",
            Self::Download => "下载速度",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Default => Self::Upload,
            Self::Upload => Self::Download,
            Self::Download => Self::Default,
        }
    }
}

#[derive(Default)]
pub(crate) struct ConnectionsPage {
    pub filter: Filter,
    sort: Sort,
    scroll: Scroll,
    /// 光标所在的连接。列表每秒都在变，光标跟着连接走而不是停在行号上。
    selected_id: Option<String>,
}

impl ConnectionsPage {
    fn rows(&self, ctx: &Ctx) -> Vec<ConnRow> {
        let needle = self.filter.needle();
        let data = ctx.live.data.lock();
        let mut rows: Vec<ConnRow> = data
            .connections
            .iter()
            .filter(|row| {
                needle.is_empty()
                    || [&row.host, &row.chains, &row.rule, &row.process, &row.source, &row.kind]
                        .iter()
                        .any(|field| text::contains_ignore_case(field, &needle))
            })
            .cloned()
            .collect();
        drop(data);
        match self.sort {
            // 新建立的连接排在前面，与上游相同。
            Sort::Default => rows.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| a.id.cmp(&b.id))),
            Sort::Upload => rows.sort_by(|a, b| b.upload_speed.cmp(&a.upload_speed).then_with(|| a.id.cmp(&b.id))),
            Sort::Download => {
                rows.sort_by(|a, b| b.download_speed.cmp(&a.download_speed).then_with(|| a.id.cmp(&b.id)));
            }
        }
        rows
    }

    pub(crate) fn hints(&self) -> Hints {
        if self.filter.editing {
            return FILTER_HINTS.to_vec();
        }
        vec![
            ("Enter", "详情"),
            ("x", "关闭连接"),
            ("X", "关闭全部"),
            ("s", "排序"),
            ("/", "过滤"),
        ]
    }

    pub(crate) fn key(&mut self, key: KeyEvent, ctx: &Ctx, out: &mut Out) {
        if self.filter.key(key) {
            self.selected_id = None;
            self.scroll.reset();
            return;
        }
        let rows = self.rows(ctx);
        let selected = rows.get(self.scroll.selected);
        match key.code {
            KeyCode::Char('/') => self.filter.editing = true,
            KeyCode::Esc => {
                self.filter.input.clear();
                self.selected_id = None;
            }
            KeyCode::Char('s') => {
                self.sort = self.sort.next();
                self.selected_id = None;
                self.scroll.reset();
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                if let Some(row) = selected {
                    out.run(Action::CloseConnection(row.id.clone()));
                }
            }
            KeyCode::Char('X') => {
                if !rows.is_empty() {
                    out.open(Modal::Confirm(Confirm::new(
                        "关闭全部连接",
                        &format!("确认关闭全部 {} 个连接？", ctx.live.data.lock().connections.len()),
                        Action::CloseAllConnections,
                    )));
                }
            }
            KeyCode::Enter => {
                if let Some(row) = selected {
                    out.open(Modal::Info(Info::new("连接详情", detail(row))));
                }
            }
            code => {
                if self.scroll.key(code, rows.len()) {
                    self.selected_id = rows.get(self.scroll.selected).map(|row| row.id.clone());
                }
            }
        }
    }

    pub(crate) fn render(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        let rows = self.rows(ctx);
        let (upload_total, download_total, all) = {
            let data = ctx.live.data.lock();
            (data.upload_total, data.download_total, data.connections.len())
        };
        let (top, body) = split_top(area, 1);
        let summary = format!(
            " 上传总量 {}   下载总量 {}   活跃 {}   排序: {}",
            format::traffic(upload_total),
            format::traffic(download_total),
            all,
            self.sort.label()
        );
        let used = text::width(&summary) as u16 + 3;
        frame.render_widget(Paragraph::new(Line::from(Span::styled(summary, theme::dim()))), top);
        if self.filter.is_active() && top.width > used {
            self.filter
                .render(frame, Rect::new(top.x + used, top.y, top.width - used, 1));
        }

        if let Some(id) = &self.selected_id {
            match rows.iter().position(|row| &row.id == id) {
                Some(index) => self.scroll.selected = index,
                // 选中的连接已经关闭，光标留在原来的行号上。
                None => self.selected_id = None,
            }
        }
        let inner = padded(widgets::card_with(
            frame,
            body,
            "连接",
            &position(&self.scroll, rows.len()),
            true,
        ));
        if rows.is_empty() {
            widgets::empty(
                frame,
                inner,
                if !ctx.running {
                    "内核未运行"
                } else if all == 0 {
                    "暂无连接"
                } else {
                    "没有匹配的连接"
                },
            );
            return;
        }
        let columns = if area.width < NARROW_WIDTH {
            &COLUMNS[..NARROW_COLUMNS]
        } else {
            &COLUMNS[..]
        };
        table(frame, inner, columns, &mut self.scroll, rows.len(), true, |index| {
            let row = &rows[index];
            let speed = |value: u64, color| {
                if value == 0 {
                    ("-".to_owned(), theme::dim())
                } else {
                    (format::speed(value), theme::fg(color))
                }
            };
            vec![
                (row.host.clone(), Style::new()),
                speed(row.download_speed, theme::DOWNLOAD),
                speed(row.upload_speed, theme::UPLOAD),
                (row.chains.clone(), Style::new()),
                (row.rule.clone(), theme::dim()),
                (row.process.clone(), Style::new()),
                (row.age(), theme::dim()),
                (row.source.clone(), theme::dim()),
                (row.kind.clone(), theme::dim()),
            ]
        });
    }
}

fn detail(row: &ConnRow) -> Vec<String> {
    let or_dash = |value: &str| {
        if value.is_empty() {
            "-".to_owned()
        } else {
            value.to_owned()
        }
    };
    vec![
        format!("主机      {}", row.host),
        format!("目标地址  {}", or_dash(&row.destination)),
        format!("源地址    {}", row.source),
        format!("类型      {}", row.kind),
        format!("链路      {}", or_dash(&row.chains)),
        format!("规则      {}", or_dash(&row.rule)),
        format!("进程      {}", or_dash(&row.process)),
        format!("连接时间  {}", or_dash(&row.age())),
        format!(
            "下载      {}（{}）",
            format::traffic(row.download),
            format::speed(row.download_speed)
        ),
        format!(
            "上传      {}（{}）",
            format::traffic(row.upload),
            format::speed(row.upload_speed)
        ),
        format!("ID        {}", row.id),
    ]
}
