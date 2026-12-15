//! 七个页面，以及它们共用的小工具。

mod connections;
mod home;
mod logs;
mod profiles;
mod proxies;
mod rules;
mod settings;

pub(crate) use profiles::ProfileMenu;

use super::{
    actions::Action,
    app::{Ctx, MODES, Out, Page},
    data::{Group, Member, Target},
    modal::{Modal, Select, SelectKind},
    scroll::Scroll,
    theme,
    widgets::{self, Column},
};
use crossterm::event::KeyEvent;
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};

pub(crate) type Hints = Vec<(&'static str, &'static str)>;

#[derive(Default)]
pub(crate) struct Pages {
    pub home: home::Home,
    proxies: proxies::ProxiesPage,
    profiles: profiles::ProfilesPage,
    connections: connections::ConnectionsPage,
    rules: rules::RulesPage,
    logs: logs::LogsPage,
    settings: settings::SettingsPage,
}

impl Pages {
    pub(crate) fn render(&mut self, page: Page, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        match page {
            Page::Home => self.home.render(frame, area, ctx),
            Page::Proxies => self.proxies.render(frame, area, ctx),
            Page::Profiles => self.profiles.render(frame, area, ctx),
            Page::Connections => self.connections.render(frame, area, ctx),
            Page::Rules => self.rules.render(frame, area, ctx),
            Page::Logs => self.logs.render(frame, area, ctx),
            Page::Settings => self.settings.render(frame, area, ctx),
        }
    }

    pub(crate) fn key(&mut self, page: Page, key: KeyEvent, ctx: &Ctx, out: &mut Out) {
        match page {
            Page::Home => self.home.key(key, ctx, out),
            Page::Proxies => self.proxies.key(key, ctx, out),
            Page::Profiles => self.profiles.key(key, ctx, out),
            Page::Connections => self.connections.key(key, ctx, out),
            Page::Rules => self.rules.key(key, ctx, out),
            Page::Logs => self.logs.key(key, ctx, out),
            Page::Settings => self.settings.key(key, ctx, out),
        }
    }

    pub(crate) fn profile_menu_selected(&mut self, menu: &ProfileMenu, index: usize, ctx: &Ctx, out: &mut Out) {
        self.profiles.menu_selected(menu, index, ctx, out);
    }

    pub(crate) fn hints(&self, page: Page, ctx: &Ctx) -> Hints {
        match page {
            Page::Home => self.home.hints(ctx),
            Page::Proxies => self.proxies.hints(),
            Page::Profiles => self.profiles.hints(),
            Page::Connections => self.connections.hints(),
            Page::Rules => self.rules.hints(),
            Page::Logs => self.logs.hints(ctx),
            Page::Settings => self.settings.hints(),
        }
    }

    /// 页面正在接收文字输入，全局快捷键要让路。
    pub(crate) fn capturing(&self, page: Page) -> bool {
        match page {
            Page::Proxies => self.proxies.filter.editing,
            Page::Connections => self.connections.filter.editing,
            Page::Rules => self.rules.filter.editing,
            Page::Logs => self.logs.filter.editing,
            Page::Home | Page::Profiles | Page::Settings => false,
        }
    }

    pub(crate) fn paste(&mut self, page: Page, pasted: &str) {
        let filter = match page {
            Page::Proxies => &mut self.proxies.filter,
            Page::Connections => &mut self.connections.filter,
            Page::Rules => &mut self.rules.filter,
            Page::Logs => &mut self.logs.filter,
            Page::Home | Page::Profiles | Page::Settings => return,
        };
        if filter.editing {
            filter.input.insert_str(pasted);
        }
    }
}

const FILTER_HINTS: [(&str, &str); 2] = [("Enter", "确认"), ("Esc", "清除")];

fn mode_select(ctx: &Ctx) -> Modal {
    let mode = ctx.mode();
    Modal::Select(Select::new(
        "代理模式",
        MODES.iter().map(|(_, label)| (*label).to_owned()).collect(),
        MODES.iter().position(|(name, _)| *name == mode).unwrap_or(0),
        SelectKind::Mode,
    ))
}

/// `规则  全局  直连`，当前模式高亮。
fn mode_spans(ctx: &Ctx) -> Vec<Span<'static>> {
    let mode = ctx.mode();
    MODES
        .iter()
        .map(|(name, label)| {
            Span::styled(
                format!(" {label} "),
                if *name == mode { theme::selected() } else { theme::dim() },
            )
        })
        .collect()
}

/// 测试一个代理组里若干节点的延迟。测试链接优先用代理组自己的。
fn delay_test(ctx: &Ctx, group: &Group, members: &[&Member]) -> Option<Action> {
    let members: Vec<(String, Target)> = members
        .iter()
        .filter(|member| member.target != Target::Unresolved)
        .map(|member| (member.name.clone(), member.target.clone()))
        .collect();
    if members.is_empty() {
        return None;
    }
    Some(Action::TestDelays {
        group: group.name.clone(),
        members,
        url: group.test_url.clone().unwrap_or_else(|| ctx.verge.latency_test_url()),
        timeout: ctx.verge.latency_timeout(),
    })
}

/// 画表头和当前可见的行。`cells` 生成第 index 行的单元格。
fn table(
    frame: &mut Frame<'_>,
    area: Rect,
    columns: &[Column],
    scroll: &mut Scroll,
    len: usize,
    focused: bool,
    mut cells: impl FnMut(usize) -> Vec<(String, Style)>,
) {
    if area.height < 2 || area.width == 0 {
        return;
    }
    let widths = widgets::column_widths(columns, usize::from(area.width));
    let mut lines: Vec<Line<'static>> = vec![widgets::header_row(columns, &widths)];
    scroll.clamp(len, usize::from(area.height) - 1);
    for index in scroll.range(len) {
        let highlight = (index == scroll.selected).then(|| theme::cursor(focused));
        lines.push(widgets::row(cells(index), &widths, highlight));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// 卡片里左右各留一格。
fn padded(area: Rect) -> Rect {
    Rect::new(
        area.x + 1.min(area.width),
        area.y,
        area.width.saturating_sub(2),
        area.height,
    )
}

/// 把区域分成上面 `top` 行和剩下的部分。
fn split_top(area: Rect, top: u16) -> (Rect, Rect) {
    let top = top.min(area.height);
    (
        Rect::new(area.x, area.y, area.width, top),
        Rect::new(area.x, area.y + top, area.width, area.height - top),
    )
}

/// 把区域分成下面 `bottom` 行和剩下的部分。返回（上，下）。
fn split_bottom(area: Rect, bottom: u16) -> (Rect, Rect) {
    let bottom = bottom.min(area.height);
    split_top(area, area.height - bottom)
}

/// 列表在卡片标题里的位置提示，如 `3/120`。
fn position(scroll: &Scroll, len: usize) -> String {
    if len == 0 {
        String::new()
    } else {
        format!("{}/{len}", scroll.selected.min(len - 1) + 1)
    }
}
