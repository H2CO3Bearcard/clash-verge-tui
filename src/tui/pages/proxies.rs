//! 代理页：左边是代理组，右边是选中代理组里的节点。按 `v` 切到代理集合。

use super::{FILTER_HINTS, Hints, delay_test, mode_select, mode_spans, padded, position, split_top, table};
use crate::{
    tui::{
        actions::Action,
        app::{Ctx, Out},
        data::{Group, Member},
        notice::Level,
        scroll::Scroll,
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

const GROUP_COLUMNS: [Column; 2] = [flex("代理组", 3, 8), flex("当前节点", 2, 6)];
const NODE_COLUMNS: [Column; 4] = [fixed("", 2), flex("节点", 1, 10), fixed("类型", 12), fixed("延迟", 8)];
const PROVIDER_COLUMNS: [Column; 6] = [
    flex("代理集合", 2, 10),
    fixed("类型", 6),
    fixed("节点数", 6),
    flex("流量", 2, 12),
    fixed("到期", 10),
    fixed("更新时间", 10),
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Pane {
    #[default]
    Groups,
    Nodes,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Sort {
    #[default]
    Default,
    Delay,
    Name,
}

impl Sort {
    fn label(self) -> &'static str {
        match self {
            Self::Default => "默认",
            Self::Delay => "按延迟",
            Self::Name => "按名称",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Default => Self::Delay,
            Self::Delay => Self::Name,
            Self::Name => Self::Default,
        }
    }
}

#[derive(Default)]
pub(crate) struct ProxiesPage {
    pub filter: Filter,
    pane: Pane,
    sort: Sort,
    groups: Scroll,
    nodes: Scroll,
    providers: Scroll,
    show_providers: bool,
    /// 节点列表上一次显示的代理组。换组时把光标放到那个组当前的节点上。
    shown_group: String,
}

/// 当前模式下列出的代理组：规则模式是全部未隐藏的组，全局模式只有 GLOBAL，直连模式没有。
fn listed_groups(ctx: &Ctx) -> Vec<&Group> {
    let Some(proxies) = &ctx.proxies else {
        return Vec::new();
    };
    match ctx.mode().as_str() {
        "direct" => Vec::new(),
        "global" => proxies.global.iter().collect(),
        _ => proxies.groups.iter().filter(|group| !group.hidden).collect(),
    }
}

impl ProxiesPage {
    fn group<'a>(&self, ctx: &'a Ctx) -> Option<&'a Group> {
        let groups = listed_groups(ctx);
        groups
            .get(self.groups.selected.min(groups.len().saturating_sub(1)))
            .copied()
    }

    fn members<'a>(&self, ctx: &Ctx, group: &'a Group) -> Vec<&'a Member> {
        let needle = self.filter.needle();
        let mut members: Vec<&Member> = group
            .members
            .iter()
            .filter(|member| text::contains_ignore_case(&member.name, &needle))
            .collect();
        match self.sort {
            Sort::Default => {}
            Sort::Delay => {
                let timeout = ctx.verge.latency_timeout();
                members.sort_by_key(|member| ctx.delay(&group.name, member).rank(timeout));
            }
            Sort::Name => members.sort_by(|a, b| a.name.cmp(&b.name)),
        }
        members
    }

    pub(crate) fn hints(&self) -> Hints {
        if self.filter.editing {
            return FILTER_HINTS.to_vec();
        }
        if self.show_providers {
            return vec![("u", "更新"), ("U", "更新全部"), ("v", "代理组")];
        }
        let mut hints = match self.pane {
            Pane::Groups => vec![("→", "节点")],
            Pane::Nodes => vec![("Enter", "选择"), ("←", "代理组")],
        };
        hints.extend([
            ("d", "测延迟"),
            ("s", "排序"),
            ("/", "过滤"),
            ("m", "模式"),
            ("v", "代理集合"),
        ]);
        hints
    }

    pub(crate) fn key(&mut self, key: KeyEvent, ctx: &Ctx, out: &mut Out) {
        if self.filter.key(key) {
            self.nodes.reset();
            return;
        }
        match key.code {
            KeyCode::Char('m') => return out.open(mode_select(ctx)),
            KeyCode::Char('v') => {
                self.show_providers = !self.show_providers;
                return;
            }
            _ => {}
        }
        if self.show_providers {
            return self.providers_key(key, ctx, out);
        }
        match key.code {
            KeyCode::Char('/') => {
                self.filter.editing = true;
                self.pane = Pane::Nodes;
            }
            KeyCode::Esc => {
                if self.filter.is_active() {
                    self.filter.input.clear();
                    self.nodes.reset();
                } else {
                    self.pane = Pane::Groups;
                }
            }
            KeyCode::Char('s') => {
                self.sort = self.sort.next();
                self.nodes.reset();
            }
            KeyCode::Left | KeyCode::Char('h') => self.pane = Pane::Groups,
            KeyCode::Right | KeyCode::Char('l') => self.pane = Pane::Nodes,
            KeyCode::Char('d') => {
                let Some(group) = self.group(ctx) else {
                    return;
                };
                let members = self.members(ctx, group);
                match delay_test(ctx, group, &members) {
                    Some(action) => out.run(action),
                    None => out.notify(Level::Info, "没有可测试的节点"),
                }
            }
            KeyCode::Enter => {
                let Some(group) = self.group(ctx) else {
                    return;
                };
                if self.pane == Pane::Groups {
                    self.pane = Pane::Nodes;
                    return;
                }
                let members = self.members(ctx, group);
                let Some(member) = members.get(self.nodes.selected) else {
                    return;
                };
                if !group.selectable() {
                    out.notify(Level::Info, "这个代理组不能手动选择节点");
                    return;
                }
                out.run(Action::SelectNode {
                    group: group.name.clone(),
                    proxy: member.name.clone(),
                    // 再选一次已固定的节点就是取消固定，让自动选择的组恢复自动。
                    unfix: group.fixed == member.name,
                });
            }
            code => match self.pane {
                Pane::Groups => {
                    self.groups.key(code, listed_groups(ctx).len());
                }
                Pane::Nodes => {
                    if let Some(group) = self.group(ctx) {
                        let len = self.members(ctx, group).len();
                        self.nodes.key(code, len);
                    }
                }
            },
        }
    }

    fn providers_key(&mut self, key: KeyEvent, ctx: &Ctx, out: &mut Out) {
        let providers = ctx
            .proxies
            .as_ref()
            .map(|proxies| proxies.providers.as_slice())
            .unwrap_or_default();
        match key.code {
            KeyCode::Esc => self.show_providers = false,
            KeyCode::Char('u') => {
                if let Some(provider) = providers.get(self.providers.selected) {
                    out.run(Action::UpdateProxyProviders(vec![provider.name.clone()]));
                }
            }
            KeyCode::Char('U') => out.run(Action::UpdateProxyProviders(
                providers.iter().map(|provider| provider.name.clone()).collect(),
            )),
            code => {
                self.providers.key(code, providers.len());
            }
        }
    }

    pub(crate) fn render(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        let (top, body) = split_top(area, 1);
        self.render_top(frame, top, ctx);

        if let Some(message) = empty_message(ctx) {
            let inner = widgets::card(frame, body, "代理", false);
            widgets::empty(frame, inner, message);
            return;
        }
        if self.show_providers {
            return self.render_providers(frame, body, ctx);
        }

        let groups = listed_groups(ctx);
        if groups.is_empty() {
            let inner = widgets::card(frame, body, "代理", false);
            widgets::empty(
                frame,
                inner,
                if ctx.mode() == "direct" {
                    "直连模式：所有流量不经过代理节点"
                } else {
                    "暂无可用代理组"
                },
            );
            return;
        }

        let left_width = (body.width * 2 / 5).clamp(24, 44).min(body.width);
        let left = Rect::new(body.x, body.y, left_width, body.height);
        let right = Rect::new(body.x + left_width, body.y, body.width - left_width, body.height);

        let inner = padded(widgets::card_with(
            frame,
            left,
            "代理组",
            &position(&self.groups, groups.len()),
            self.pane == Pane::Groups,
        ));
        table(
            frame,
            inner,
            &GROUP_COLUMNS,
            &mut self.groups,
            groups.len(),
            self.pane == Pane::Groups,
            |index| {
                let group = groups[index];
                vec![(group.name.clone(), Style::new()), (group.now.clone(), theme::dim())]
            },
        );

        let Some(group) = groups.get(self.groups.selected).copied() else {
            return;
        };
        let members = self.members(ctx, group);
        if self.shown_group != group.name {
            self.shown_group.clone_from(&group.name);
            self.nodes = Scroll::at(members.iter().position(|member| member.name == group.now).unwrap_or(0));
        }
        let title = format!("{} · {}", group.name, group.kind);
        let inner = padded(widgets::card_with(
            frame,
            right,
            &title,
            &position(&self.nodes, members.len()),
            self.pane == Pane::Nodes,
        ));
        if members.is_empty() {
            widgets::empty(
                frame,
                inner,
                if group.members.is_empty() {
                    "暂无代理"
                } else {
                    "没有匹配的节点"
                },
            );
            return;
        }
        let timeout = ctx.verge.latency_timeout();
        table(
            frame,
            inner,
            &NODE_COLUMNS,
            &mut self.nodes,
            members.len(),
            self.pane == Pane::Nodes,
            |index| {
                let member = members[index];
                let mark = if !group.fixed.is_empty() && group.fixed == member.name {
                    "◆"
                } else if group.now == member.name {
                    "●"
                } else {
                    ""
                };
                let (delay, delay_style) = ctx.delay(&group.name, member).cell(timeout);
                vec![
                    (mark.to_owned(), theme::fg(theme::OK)),
                    (
                        member.name.clone(),
                        if group.now == member.name {
                            theme::bold()
                        } else {
                            Style::new()
                        },
                    ),
                    (member.kind.clone(), theme::dim()),
                    (delay, delay_style),
                ]
            },
        );
    }

    fn render_top(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        let mut spans = vec![Span::raw(" ")];
        spans.extend(mode_spans(ctx));
        if !self.show_providers {
            spans.push(Span::styled(format!("   排序: {}", self.sort.label()), theme::dim()));
        }
        let used: usize = spans.iter().map(|span| text::width(&span.content)).sum();
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        let used = used as u16 + 3;
        if self.filter.is_active() && !self.show_providers && area.width > used {
            self.filter
                .render(frame, Rect::new(area.x + used, area.y, area.width - used, 1));
        }
    }

    fn render_providers(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        let providers = ctx
            .proxies
            .as_ref()
            .map(|proxies| proxies.providers.as_slice())
            .unwrap_or_default();
        let inner = padded(widgets::card_with(
            frame,
            area,
            "代理集合",
            &position(&self.providers, providers.len()),
            true,
        ));
        if providers.is_empty() {
            widgets::empty(frame, inner, "当前订阅没有代理集合");
            return;
        }
        table(
            frame,
            inner,
            &PROVIDER_COLUMNS,
            &mut self.providers,
            providers.len(),
            true,
            |index| {
                let provider = &providers[index];
                let traffic = if provider.total > 0 {
                    format!(
                        "{} / {}",
                        format::traffic(provider.used),
                        format::traffic(provider.total)
                    )
                } else {
                    "-".to_owned()
                };
                let updated = provider
                    .updated_at
                    .as_deref()
                    .and_then(format::seconds_since)
                    .map_or_else(|| "-".to_owned(), format::elapsed_text);
                vec![
                    (provider.name.clone(), Style::new()),
                    (provider.vehicle.to_owned(), theme::dim()),
                    (provider.count.to_string(), Style::new()),
                    (traffic, Style::new()),
                    (
                        format::date(provider.expire).unwrap_or_else(|| "-".to_owned()),
                        theme::dim(),
                    ),
                    (updated, theme::dim()),
                ]
            },
        );
    }
}

/// 没有代理可显示时的说明。
fn empty_message(ctx: &Ctx) -> Option<&'static str> {
    if ctx.profile_items().is_empty() {
        Some("尚未导入订阅。请先到“订阅”页面导入并启用订阅。")
    } else if ctx.profiles.current.is_none() {
        Some("尚未激活订阅。请到“订阅”页面选择并激活一个订阅。")
    } else if !ctx.running {
        Some("内核暂不可用。请到“设置”页面启动或重启内核。")
    } else if ctx.proxies.is_none() {
        Some("正在读取代理信息…")
    } else {
        None
    }
}
