//! 首页：订阅、当前节点、代理模式、流量、网站测试、IP、内核和系统信息。
//!
//! 卡片先画到离屏缓冲区，再按滚动位置贴到屏幕上，窗口不够高时可以上下滚动。

use super::{Hints, delay_test, mode_select, mode_spans, padded};
use crate::{
    tui::{
        actions::Action,
        app::{Ctx, Out},
        data::{Group, IpInfo},
        delay::Delay,
        modal::{Modal, Select, SelectKind},
        notice::Level,
        streams::HISTORY_POINTS,
        text, theme,
        widgets::{self, kv, kv_styled},
    },
    utils::{dirs, format},
};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Paragraph, Sparkline, Widget as _},
};
use std::sync::LazyLock;

const SITES: [(&str, &str); 4] = [
    ("Apple", "https://www.apple.com"),
    ("GitHub", "https://www.github.com"),
    ("Google", "https://www.google.com"),
    ("YouTube", "https://www.youtube.com"),
];
/// 宽度不小于这个值时卡片排成两列。
const TWO_COLUMN_WIDTH: u16 = 84;
const LABEL: usize = 8;

static OS_INFO: LazyLock<String> = LazyLock::new(crate::tui::data::os_info);

#[derive(Clone, Copy)]
enum Card {
    Profile,
    Node,
    Mode,
    Sites,
    Traffic,
    Ip,
    Clash,
    System,
}

impl Card {
    /// 两列时每一行并排的两张卡片。单列时按同样的顺序从上到下排。
    const ROWS: [(Self, Self); 4] = [
        (Self::Profile, Self::Node),
        (Self::Mode, Self::Sites),
        (Self::Traffic, Self::Ip),
        (Self::Clash, Self::System),
    ];

    fn height(self) -> u16 {
        match self {
            Self::Traffic | Self::Ip => 8,
            _ => 6,
        }
    }
}

pub(crate) struct Home {
    /// 规则模式下用户在首页选的代理组
    pub picked_group: Option<String>,
    pub ip: Option<Result<IpInfo, String>>,
    pub ip_loading: bool,
    sites: [Delay; SITES.len()],
    offset: u16,
    /// 上一次绘制时内容超出窗口的行数
    overflow: u16,
    page: u16,
}

impl Default for Home {
    fn default() -> Self {
        Self {
            picked_group: None,
            ip: None,
            ip_loading: false,
            sites: [Delay::Untested; SITES.len()],
            offset: 0,
            overflow: 0,
            page: 1,
        }
    }
}

/// 规则模式下首页可以切换的代理组：被规则引用的可选代理组。
/// 规则没加载出来，或者没有引用任何可选代理组时，退回到全部可选代理组。
/// 返回（代理组，默认项的名称）。默认项是 `Match` 规则指向的组，否则是规则最多的组。
fn rule_entries(ctx: &Ctx) -> (Vec<&Group>, Option<String>) {
    let Some(proxies) = &ctx.proxies else {
        return (Vec::new(), None);
    };
    let usable = |group: &&Group| !group.hidden && group.selectable();
    let rules = ctx
        .rules
        .as_ref()
        .map(|rules| rules.rules.as_slice())
        .unwrap_or_default();
    let count = |name: &str| rules.iter().filter(|rule| rule.proxy == name).count();

    let referenced: Vec<&Group> = proxies
        .groups
        .iter()
        .chain(proxies.global.as_ref())
        .filter(usable)
        .filter(|group| count(&group.name) > 0)
        .collect();
    if referenced.is_empty() {
        return (proxies.groups.iter().filter(usable).collect(), None);
    }
    let match_target = rules
        .iter()
        .find(|rule| rule.kind == "Match")
        .map(|rule| rule.proxy.as_str());
    let default = referenced
        .iter()
        .find(|group| Some(group.name.as_str()) == match_target)
        .or_else(|| {
            // 规则数相同的取靠前的那个。
            referenced.iter().rev().max_by_key(|group| count(&group.name))
        })
        .map(|group| group.name.clone());
    (referenced, default)
}

impl Home {
    /// 内核启停后出口变了，之前测得的结果不再适用。
    pub(crate) fn sites_reset(&mut self) {
        self.sites = [Delay::Untested; SITES.len()];
    }

    pub(crate) fn sites_testing(&mut self, sites: &[(usize, String)]) {
        for (index, _) in sites {
            if let Some(site) = self.sites.get_mut(*index) {
                *site = Delay::Testing;
            }
        }
    }

    pub(crate) fn site_tested(&mut self, index: usize, delay: Delay) {
        if let Some(site) = self.sites.get_mut(index) {
            *site = delay;
        }
    }

    /// 当前节点卡显示的代理组。直连模式下没有。
    pub(crate) fn current_group<'a>(&self, ctx: &'a Ctx) -> Option<&'a Group> {
        let proxies = ctx.proxies.as_ref()?;
        match ctx.mode().as_str() {
            "direct" => None,
            "global" => proxies.global.as_ref(),
            _ => {
                let (entries, default) = rule_entries(ctx);
                let picked = self.picked_group.as_deref();
                entries
                    .iter()
                    .find(|group| Some(group.name.as_str()) == picked)
                    .or_else(|| entries.iter().find(|group| Some(&group.name) == default.as_ref()))
                    .or(entries.first())
                    .copied()
            }
        }
    }

    pub(crate) fn hints(&self, ctx: &Ctx) -> Hints {
        let mut hints = vec![("m", "模式")];
        if ctx.running {
            hints.extend([("Enter", "选节点"), ("p", "代理组"), ("d", "测延迟"), ("t", "网站测试")]);
        }
        hints.extend([("i", "刷新 IP"), ("u", "更新订阅")]);
        hints
    }

    pub(crate) fn key(&mut self, key: KeyEvent, ctx: &Ctx, out: &mut Out) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.offset = self.offset.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.offset = self.offset.saturating_add(1),
            KeyCode::PageUp => self.offset = self.offset.saturating_sub(self.page),
            KeyCode::PageDown => self.offset = self.offset.saturating_add(self.page),
            KeyCode::Home | KeyCode::Char('g') => self.offset = 0,
            KeyCode::End | KeyCode::Char('G') => self.offset = u16::MAX,
            KeyCode::Char('m') => out.open(mode_select(ctx)),
            KeyCode::Char('i') => {
                if self.ip_loading {
                    out.notify(Level::Info, "正在获取 IP 信息");
                } else {
                    self.ip_loading = true;
                    out.run(Action::FetchIp);
                }
            }
            KeyCode::Char('u') => match ctx.current_profile() {
                Some(item) if item.itype.as_deref() == Some("remote") => {
                    if let Some(uid) = &item.uid {
                        out.run(Action::UpdateProfiles(vec![(
                            uid.to_string(),
                            item.name.as_deref().unwrap_or("订阅").to_owned(),
                        )]));
                    }
                }
                Some(_) => out.notify(Level::Info, "当前订阅是本地文件，不需要更新"),
                None => out.notify(Level::Info, "尚未导入订阅"),
            },
            _ if !ctx.running => {
                if matches!(key.code, KeyCode::Enter | KeyCode::Char('p' | 'd' | 't')) {
                    out.notify(Level::Warn, "内核未运行");
                }
            }
            KeyCode::Char('t') => {
                if self.sites.contains(&Delay::Testing) {
                    return;
                }
                out.run(Action::TestSites(
                    SITES
                        .iter()
                        .enumerate()
                        .map(|(index, (_, url))| (index, (*url).to_owned()))
                        .collect(),
                ));
            }
            KeyCode::Char('p') => {
                if ctx.mode() != "rule" {
                    out.notify(Level::Info, "只有规则模式下可以切换代理组");
                    return;
                }
                let (entries, _) = rule_entries(ctx);
                if entries.is_empty() {
                    out.notify(Level::Info, "暂无可用代理组");
                    return;
                }
                let current = self.current_group(ctx).map(|group| group.name.as_str());
                out.open(Modal::Select(Select::new(
                    "代理组",
                    entries.iter().map(|group| group.name.clone()).collect(),
                    entries
                        .iter()
                        .position(|group| Some(group.name.as_str()) == current)
                        .unwrap_or(0),
                    SelectKind::HomeGroup,
                )));
            }
            KeyCode::Enter => {
                let Some(group) = self.current_group(ctx) else {
                    let message = if ctx.mode() == "direct" {
                        "直连模式下没有可选的节点"
                    } else {
                        "暂无可用代理组"
                    };
                    out.notify(Level::Info, message);
                    return;
                };
                if !group.selectable() {
                    out.notify(Level::Info, "这个代理组不能手动选择节点");
                    return;
                }
                out.open(Modal::Select(Select::new(
                    &format!("{} 的节点", group.name),
                    group.members.iter().map(|member| member.name.clone()).collect(),
                    group
                        .members
                        .iter()
                        .position(|member| member.name == group.now)
                        .unwrap_or(0),
                    SelectKind::HomeNode,
                )));
            }
            KeyCode::Char('d') => {
                let Some(group) = self.current_group(ctx) else {
                    return;
                };
                let members: Vec<_> = group.members.iter().collect();
                if let Some(action) = delay_test(ctx, group, &members) {
                    out.run(action);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn render(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        if area.width < 20 || area.height == 0 {
            return;
        }
        // 排版：两列时每行两张卡片，行高取两者中较高的。
        let mut placed: Vec<(Card, Rect)> = Vec::new();
        let mut y = 0;
        if area.width >= TWO_COLUMN_WIDTH {
            let left = area.width / 2;
            for (first, second) in Card::ROWS {
                let height = first.height().max(second.height());
                placed.push((first, Rect::new(0, y, left, height)));
                placed.push((second, Rect::new(left, y, area.width - left, height)));
                y += height;
            }
        } else {
            for (first, second) in Card::ROWS {
                for card in [first, second] {
                    placed.push((card, Rect::new(0, y, area.width, card.height())));
                    y += card.height();
                }
            }
        }
        let total = y;
        self.overflow = total.saturating_sub(area.height);
        self.offset = self.offset.min(self.overflow);
        self.page = area.height.saturating_sub(2).max(1);

        let mut buf = Buffer::empty(Rect::new(0, 0, area.width, total));
        for (card, rect) in placed {
            self.render_card(card, &mut buf, rect, ctx);
        }

        let screen = frame.buffer_mut();
        for row in 0..area.height.min(total - self.offset) {
            for column in 0..area.width {
                if let Some(cell) = buf.cell(Position::new(column, row + self.offset))
                    && let Some(target) = screen.cell_mut(Position::new(area.x + column, area.y + row))
                {
                    *target = cell.clone();
                }
            }
        }
        if self.overflow > 0 {
            let mark = if self.offset == 0 {
                " ↓ 还有内容 "
            } else if self.offset == self.overflow {
                " ↑ 还有内容 "
            } else {
                " ↑↓ 还有内容 "
            };
            let width = text::width(mark) as u16;
            if area.width > width + 2 {
                frame.render_widget(
                    Paragraph::new(Span::styled(mark, theme::dim())),
                    Rect::new(area.x + area.width - width - 2, area.y + area.height - 1, width, 1),
                );
            }
        }
    }

    fn render_card(&self, card: Card, buf: &mut Buffer, rect: Rect, ctx: &Ctx) {
        match card {
            Card::Profile => profile_card(buf, rect, ctx),
            Card::Node => self.node_card(buf, rect, ctx),
            Card::Mode => mode_card(buf, rect, ctx),
            Card::Sites => self.sites_card(buf, rect, ctx),
            Card::Traffic => traffic_card(buf, rect, ctx),
            Card::Ip => self.ip_card(buf, rect),
            Card::Clash => clash_card(buf, rect, ctx),
            Card::System => system_card(buf, rect, ctx),
        }
    }

    fn node_card(&self, buf: &mut Buffer, rect: Rect, ctx: &Ctx) {
        let mode = ctx.mode();
        let right = match mode.as_str() {
            "global" => "全局模式",
            "direct" => "直连模式",
            _ => "",
        };
        let inner = padded(widgets::card_in(buf, rect, "当前节点", right, false));
        let lines = if mode == "direct" {
            vec![
                kv("节点", LABEL, "DIRECT"),
                Line::from(Span::styled("直连模式下所有流量不经过代理节点", theme::dim())),
            ]
        } else if !ctx.running {
            vec![Line::from(Span::styled("内核未运行", theme::dim()))]
        } else if let Some(group) = self.current_group(ctx) {
            let member = group.members.iter().find(|member| member.name == group.now);
            let (delay, delay_style) = member.map_or_else(
                || ("-".to_owned(), theme::dim()),
                |member| ctx.delay(&group.name, member).cell(ctx.verge.latency_timeout()),
            );
            let node = if group.now.is_empty() {
                "暂无激活的代理节点".to_owned()
            } else if !group.fixed.is_empty() && group.fixed == group.now {
                format!("{}（已固定）", group.now)
            } else {
                group.now.clone()
            };
            vec![
                kv("代理组", LABEL, format!("{}（{}）", group.name, group.kind)),
                kv_styled("节点", LABEL, node, theme::bold()),
                kv(
                    "类型",
                    LABEL,
                    member.map(|member| member.kind.clone()).unwrap_or_default(),
                ),
                kv_styled("延迟", LABEL, delay, delay_style),
            ]
        } else if ctx.proxies.is_none() {
            vec![Line::from(Span::styled("正在读取代理信息…", theme::dim()))]
        } else {
            vec![Line::from(Span::styled("暂无可用代理组", theme::dim()))]
        };
        Paragraph::new(lines).render(inner, buf);
    }

    fn sites_card(&self, buf: &mut Buffer, rect: Rect, ctx: &Ctx) {
        let inner = padded(widgets::card_in(
            buf,
            rect,
            "网站测试",
            if ctx.running { "经代理" } else { "直连" },
            false,
        ));
        let lines: Vec<Line<'static>> = SITES
            .iter()
            .zip(self.sites)
            .map(|((name, _), delay)| {
                let (cell, style) = delay.cell(10_000);
                kv_styled(name, LABEL, cell, style)
            })
            .collect();
        Paragraph::new(lines).render(inner, buf);
    }

    fn ip_card(&self, buf: &mut Buffer, rect: Rect) {
        let right = match &self.ip {
            Some(Ok(info)) if !info.country.is_empty() => info.country.clone(),
            Some(Ok(info)) => info.country_code.clone(),
            _ => String::new(),
        };
        let inner = padded(widgets::card_in(buf, rect, "IP 信息", &right, false));
        let unknown = |value: &str| {
            if value.is_empty() {
                "未知".to_owned()
            } else {
                value.to_owned()
            }
        };
        let lines = match &self.ip {
            Some(Ok(info)) => {
                let location = [info.city.as_str(), info.region.as_str()]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                vec![
                    kv_styled("IP", LABEL, info.ip.clone(), theme::bold()),
                    kv(
                        "自治域",
                        LABEL,
                        if info.asn == 0 {
                            "未知".to_owned()
                        } else {
                            format!("AS{}", info.asn)
                        },
                    ),
                    kv("服务商", LABEL, unknown(&info.organization)),
                    kv("组织", LABEL, unknown(&info.asn_organization)),
                    kv("位置", LABEL, unknown(&location)),
                    kv("时区", LABEL, unknown(&info.timezone)),
                ]
            }
            Some(Err(error)) if !self.ip_loading => {
                text::wrap(&format!("获取 IP 信息失败：{error}"), usize::from(inner.width))
                    .into_iter()
                    .map(|line| Line::from(Span::styled(line, theme::fg(theme::ERR))))
                    .collect()
            }
            _ => vec![Line::from(Span::styled("正在获取 IP 信息…", theme::dim()))],
        };
        Paragraph::new(lines).render(inner, buf);
    }
}

fn profile_card(buf: &mut Buffer, rect: Rect, ctx: &Ctx) {
    let item = ctx.current_profile();
    let right = match item.and_then(|item| item.itype.as_deref()) {
        Some("remote") => "远程",
        Some("local") => "本地",
        _ => "",
    };
    let inner = padded(widgets::card_in(buf, rect, "订阅", right, false));
    let Some(item) = item else {
        Paragraph::new(vec![
            Line::from(Span::styled("尚未导入订阅", theme::dim())),
            Line::from(Span::styled("按 3 进入订阅页，再按 i 导入", theme::dim())),
        ])
        .render(inner, buf);
        return;
    };
    let mut lines = vec![kv_styled(
        "名称",
        LABEL,
        item.name.as_deref().unwrap_or("未命名").to_owned(),
        theme::bold(),
    )];
    let extra = item.extra.as_ref();
    match extra.filter(|extra| extra.total > 0) {
        Some(extra) => {
            let used = extra.upload.saturating_add(extra.download);
            let ratio = used as f64 / extra.total as f64;
            let amount = format!(" {} / {}", format::traffic(used), format::traffic(extra.total));
            let bar_width = usize::from(inner.width)
                .saturating_sub(LABEL + 1 + text::width(&amount))
                .clamp(4, 24);
            let color = if ratio >= 0.9 {
                theme::ERR
            } else if ratio >= 0.7 {
                theme::WARN
            } else {
                theme::OK
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{} ", text::pad("已用流量", LABEL)), theme::dim()),
                Span::styled(text::bar(ratio, bar_width), theme::fg(color)),
                Span::raw(amount),
            ]));
        }
        None => lines.push(kv("已用流量", LABEL, "-")),
    }
    let expire = extra
        .and_then(|extra| i64::try_from(extra.expire).ok())
        .and_then(format::date)
        .unwrap_or_else(|| "-".to_owned());
    lines.push(kv("到期时间", LABEL, expire));
    let updated = item
        .updated
        .and_then(|updated| i64::try_from(updated).ok())
        .and_then(format::from_now)
        .unwrap_or_else(|| "-".to_owned());
    lines.push(kv("更新时间", LABEL, updated));
    Paragraph::new(lines).render(inner, buf);
}

fn mode_card(buf: &mut Buffer, rect: Rect, ctx: &Ctx) {
    let inner = padded(widgets::card_in(buf, rect, "代理模式", "", false));
    let description = match ctx.mode().as_str() {
        "global" => "所有流量均通过代理服务器",
        "direct" => "所有流量不经过代理节点，但仍经过内核转发",
        _ => "基于预设规则判断流量走向",
    };
    let mut lines = vec![Line::from(mode_spans(ctx)), Line::default()];
    lines.extend(
        text::wrap(description, usize::from(inner.width))
            .into_iter()
            .map(|line| Line::from(Span::styled(line, theme::dim()))),
    );
    Paragraph::new(lines).render(inner, buf);
}

/// 最近的 `width` 个点，不足时在左边补 0，让最新的数据贴着右边。
fn recent(history: &std::collections::VecDeque<u64>, width: usize) -> Vec<u64> {
    let width = width.min(HISTORY_POINTS);
    let points = history.len().min(width);
    std::iter::repeat_n(0, width - points)
        .chain(history.iter().skip(history.len() - points).copied())
        .collect()
}

fn sparkline(buf: &mut Buffer, area: Rect, history: &std::collections::VecDeque<u64>, color: Color) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let data = recent(history, usize::from(area.width));
    // 没有流量时保持空白，不让几个字节的抖动占满整个高度。
    let max = data.iter().copied().max().unwrap_or(0).max(1024);
    Sparkline::default()
        .data(data)
        .max(max)
        .style(Style::new().fg(color))
        .render(area, buf);
}

fn traffic_card(buf: &mut Buffer, rect: Rect, ctx: &Ctx) {
    let inner = padded(widgets::card_in(buf, rect, "流量统计", "", false));
    let data = ctx.live.data.lock();
    let half = usize::from(inner.width) / 2;
    let metric = |label: &str, value: String, color: Color| {
        let label = format!("{label} ");
        let used = text::width(&label);
        vec![
            Span::styled(label, theme::dim()),
            Span::styled(text::pad(&value, half.saturating_sub(used)), theme::fg(color)),
        ]
    };
    let mut first = metric("上传速度", format::speed(data.up), theme::UPLOAD);
    first.extend(metric("下载速度", format::speed(data.down), theme::DOWNLOAD));
    let mut second = metric("活跃连接", data.connections.len().to_string(), Color::Reset);
    second.extend(metric(
        "内核占用",
        if data.memory == 0 {
            "-".to_owned()
        } else {
            format::traffic(data.memory)
        },
        Color::Reset,
    ));
    Paragraph::new(vec![Line::from(first), Line::from(second)]).render(inner, buf);

    let chart_height = inner.height.saturating_sub(2);
    let upper = chart_height / 2;
    sparkline(
        buf,
        Rect::new(inner.x, inner.y + 2, inner.width, upper),
        &data.up_history,
        theme::UPLOAD,
    );
    sparkline(
        buf,
        Rect::new(inner.x, inner.y + 2 + upper, inner.width, chart_height - upper),
        &data.down_history,
        theme::DOWNLOAD,
    );
}

fn clash_card(buf: &mut Buffer, rect: Rect, ctx: &Ctx) {
    let inner = padded(widgets::card_in(buf, rect, "Clash 信息", "", false));
    let label = 12;
    let lines = vec![
        kv("内核版本", label, ctx.version.clone().unwrap_or_else(|| "-".to_owned())),
        kv(
            "混合代理端口",
            label,
            ctx.verge
                .verge_mixed_port
                .unwrap_or_else(|| ctx.clash.get_mixed_port())
                .to_string(),
        ),
        kv(
            "运行时间",
            label,
            ctx.uptime.map_or_else(|| "-".to_owned(), format::uptime),
        ),
        kv(
            "规则数量",
            label,
            ctx.rules
                .as_ref()
                .map_or_else(|| "-".to_owned(), |rules| rules.rules.len().to_string()),
        ),
    ];
    Paragraph::new(lines).render(inner, buf);
}

fn system_card(buf: &mut Buffer, rect: Rect, ctx: &Ctx) {
    let inner = padded(widgets::card_in(buf, rect, "系统信息", "", false));
    let label = 12;
    let (mode, style) = if ctx.running {
        ("用户模式", theme::fg(theme::OK))
    } else {
        ("内核未运行", theme::fg(theme::ERR))
    };
    let lines = vec![
        kv("操作系统信息", label, OS_INFO.clone()),
        kv_styled("运行模式", label, mode, style),
        kv(
            "应用版本",
            label,
            format!("clash-verge-cli v{}", env!("CARGO_PKG_VERSION")),
        ),
        kv(
            "数据目录",
            label,
            dirs::app_home_dir().map_or_else(|_| "-".to_owned(), |path| path.display().to_string()),
        ),
    ];
    Paragraph::new(lines).render(inner, buf);
}
