//! 设置页：Clash 设置、内核管理和“当前配置”。对应 clash-verge-rev 设置页的“Clash 设置”一栏，
//! 以及“Verge 高级设置”里的“当前配置”。

use super::{Hints, padded, position, split_bottom, table};
use crate::config::{
    IVerge,
    lan::{LanSettings, Listen},
};
use crate::tui::{
    actions::{Action, core_label},
    app::{CLASH_LOG_LEVELS, Ctx, Out},
    forms,
    modal::{Confirm, Modal, Select, SelectKind},
    notice::Level,
    scroll::Scroll,
    text, theme,
    widgets::{self, Column, fixed, flex},
};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};
use serde_yaml_ng::{Mapping, Value};

const TUNNEL_COLUMNS: [Column; 4] = [
    fixed("协议", 8),
    flex("本地监听", 2, 16),
    flex("目标", 2, 16),
    flex("代理", 1, 10),
];
const LABEL_WIDTH: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    AllowLan,
    DnsOverride,
    DnsSettings,
    Ipv6,
    UnifiedDelay,
    LogLevel,
    Ports,
    Controller,
    Tunnels,
    Core,
    RestartCore,
    UpgradeCore,
    ToggleCore,
    UpdateGeo,
    RuntimeConfig,
    UpgradeApp,
}

enum Entry {
    Section(&'static str),
    Row(Row),
}

const ENTRIES: [Entry; 19] = [
    Entry::Section("Clash 设置"),
    Entry::Row(Row::AllowLan),
    Entry::Row(Row::DnsOverride),
    Entry::Row(Row::DnsSettings),
    Entry::Row(Row::Ipv6),
    Entry::Row(Row::UnifiedDelay),
    Entry::Row(Row::LogLevel),
    Entry::Row(Row::Ports),
    Entry::Row(Row::Controller),
    Entry::Row(Row::Tunnels),
    Entry::Section("Clash 内核"),
    Entry::Row(Row::Core),
    Entry::Row(Row::RestartCore),
    Entry::Row(Row::UpgradeCore),
    Entry::Row(Row::ToggleCore),
    Entry::Row(Row::UpdateGeo),
    Entry::Section("Verge 高级设置"),
    Entry::Row(Row::RuntimeConfig),
    Entry::Row(Row::UpgradeApp),
];

fn rows() -> impl Iterator<Item = Row> {
    ENTRIES.iter().filter_map(|entry| match entry {
        Entry::Row(row) => Some(*row),
        Entry::Section(_) => None,
    })
}

fn flag(ctx: &Ctx, key: &str, default: bool) -> bool {
    ctx.clash_config().get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn log_level(ctx: &Ctx) -> String {
    ctx.clash_config()
        .get("log-level")
        .and_then(Value::as_str)
        .unwrap_or("info")
        .to_owned()
}

fn log_level_label(level: &str) -> &'static str {
    match level {
        "debug" => "Debug",
        "warning" | "warn" => "Warn",
        "error" => "Error",
        "silent" => "Silent",
        _ => "Info",
    }
}

/// 当前订阅的 DNS 覆写是否开启。没有当前订阅时为 `None`。
fn dns_override(ctx: &Ctx) -> Option<bool> {
    let uid = ctx.profiles.current.as_ref()?;
    Some(ctx.verge.dns_settings_for(uid).enabled)
}

/// 局域网连接一行显示的概要，如 `192.168.1.2，限制来源，需验证`。127.0.0.1 始终监听，不列出。
fn lan_summary(settings: &LanSettings) -> String {
    if !settings.allow_lan {
        return "关闭".to_owned();
    }
    let mut parts = vec![match &settings.listen {
        Listen::All => "全部地址".to_owned(),
        Listen::Addresses(addresses) => match addresses.as_slice() {
            [only] => only.to_string(),
            [first, ..] => format!("{first} 等 {} 个地址", addresses.len()),
            [] => "未选地址".to_owned(),
        },
    }];
    if !settings.allowed.is_empty() || !settings.disallowed.is_empty() {
        parts.push("限制来源".to_owned());
    }
    if !settings.accounts.is_empty() {
        parts.push("需验证".to_owned());
    }
    parts.join("，")
}

enum Shown {
    Switch(bool),
    Text(String),
    /// 进入下一层或执行操作
    Go,
}

impl Row {
    fn label(self, ctx: &Ctx) -> &'static str {
        match self {
            Self::AllowLan => "局域网连接",
            Self::DnsOverride => "DNS 覆写",
            Self::DnsSettings => "DNS 设置",
            Self::Ipv6 => "IPv6",
            Self::UnifiedDelay => "统一延迟",
            Self::LogLevel => "日志等级",
            Self::Ports => "端口设置",
            Self::Controller => "外部控制",
            Self::Tunnels => "流量隧道管理",
            Self::Core => "Clash 内核",
            Self::RestartCore => "重启内核",
            Self::UpgradeCore => "升级内核",
            Self::ToggleCore if ctx.running => "停止内核",
            Self::ToggleCore => "启动内核",
            Self::UpdateGeo => "更新 GeoData",
            Self::RuntimeConfig => "当前配置",
            Self::UpgradeApp => "升级程序",
        }
    }

    fn shown(self, ctx: &Ctx) -> Shown {
        match self {
            Self::AllowLan => Shown::Text(lan_summary(&LanSettings::read(ctx.clash_config(), &ctx.verge))),
            Self::DnsOverride => match dns_override(ctx) {
                Some(enabled) => Shown::Switch(enabled),
                None => Shown::Text("需要先激活订阅".to_owned()),
            },
            Self::Ipv6 => Shown::Switch(flag(ctx, "ipv6", false)),
            Self::UnifiedDelay => Shown::Switch(flag(ctx, "unified-delay", false)),
            Self::LogLevel => Shown::Text(log_level_label(&log_level(ctx)).to_owned()),
            Self::Ports => Shown::Text(format!(
                "混合 {}",
                ctx.verge.verge_mixed_port.unwrap_or_else(|| ctx.clash.get_mixed_port())
            )),
            Self::Controller => Shown::Text(if ctx.verge.enable_external_controller.unwrap_or(false) {
                ctx.clash.get_client_info().server.to_string()
            } else {
                "未启用".to_owned()
            }),
            Self::Tunnels => Shown::Text(match forms::tunnels(ctx).len() {
                0 => "未配置".to_owned(),
                count => format!("{count} 条"),
            }),
            Self::Core => {
                let core = ctx.core_name();
                let index = IVerge::VALID_CLASH_CORES
                    .iter()
                    .position(|name| *name == core)
                    .unwrap_or(0);
                let version = ctx
                    .version
                    .clone()
                    .or_else(|| ctx.core_versions[index].clone())
                    .unwrap_or_else(|| "未安装".to_owned());
                Shown::Text(format!("{} {version}", core_label(&core)))
            }
            Self::ToggleCore => Shown::Text(if ctx.running { "运行中" } else { "未运行" }.to_owned()),
            Self::DnsSettings | Self::RestartCore | Self::UpgradeCore | Self::UpdateGeo | Self::RuntimeConfig => {
                Shown::Go
            }
            Self::UpgradeApp => Shown::Text(format!("v{}", env!("CARGO_PKG_VERSION"))),
        }
    }

    fn description(self, ctx: &Ctx) -> String {
        if matches!(self, Self::ToggleCore | Self::RestartCore)
            && let Some(failure) = &ctx.core_failure
        {
            return format!("内核没有运行：{}", text::first_line(failure));
        }
        match self {
            Self::AllowLan => {
                "允许局域网里的其他设备通过本机的代理端口上网。可以选择在哪些网卡地址上监听、限制来源 IP 段，并设置用户名和密码。127.0.0.1 始终监听。"
            }
            Self::DnsOverride => "用“DNS 设置”里的内容覆盖订阅自带的 DNS 配置。开关按订阅独立保存，仅对当前订阅生效。",
            Self::DnsSettings => "DNS 覆写使用的内容。如果你不清楚这里的设置请不要修改，并保持 DNS 覆写关闭。",
            Self::Ipv6 => "允许内核处理 IPv6 流量。",
            Self::UnifiedDelay => "开启统一延迟时，会进行两次延迟测试，以消除连接握手等带来的不同类型节点的延迟差异。",
            Self::LogLevel => {
                "内核输出日志的等级，对内核日志文件（logs/core.log）生效。日志页的等级在日志页里另外设置。"
            }
            Self::Ports => "混合、SOCKS、HTTP(S)、Redir、Tproxy 各端口的开关和端口号。保存后内核会重启。",
            Self::Controller => "外部控制器的监听地址和访问密钥，供其他面板连接内核。",
            Self::Tunnels => "把本机端口转发到指定目标，流量经内核发出。",
            Self::Core => "在 Mihomo 正式版和预览版之间切换。没有安装的内核会先询问是否下载。",
            Self::RestartCore => "停止并重新启动内核。",
            Self::UpgradeCore => "从 GitHub 下载当前内核的最新版本并替换，然后重启内核。",
            Self::ToggleCore => "停止内核后代理不可用。退出本程序时也可以选择是否停止内核。",
            Self::UpdateGeo => "让内核重新下载 GeoIP 和 GeoSite 数据库。",
            Self::RuntimeConfig => {
                "查看内核正在使用的完整配置，即订阅经过应用设置、扩展覆写配置和扩展脚本处理后的结果。只读。内容里有节点密码和访问密钥。"
            }
            Self::UpgradeApp => {
                "从 GitHub 检查 clash-verge-cli 的新版本并在原位置替换当前程序，不需要额外的更新器。当前程序所在目录需要可写，升级后重新启动程序生效。可用 GH_TOKEN 或 GITHUB_TOKEN 提高 GitHub API 限额。"
            }
        }
        .to_owned()
    }
}

#[derive(Default)]
pub(crate) struct SettingsPage {
    scroll: Scroll,
    tunnels: Scroll,
    show_tunnels: bool,
}

fn toggle_clash(out: &mut Out, key: &str, value: bool) {
    out.run(Action::PatchClash(Mapping::from_iter([(key.into(), value.into())])));
}

fn tunnel_text(tunnel: &Value, key: &str) -> String {
    match tunnel.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Sequence(items)) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("+"),
        _ => String::new(),
    }
}

impl SettingsPage {
    pub(crate) fn hints(&self) -> Hints {
        if self.show_tunnels {
            vec![("a", "添加"), ("x", "删除"), ("Esc", "返回")]
        } else {
            vec![("Enter", "修改或执行"), ("Space", "切换开关")]
        }
    }

    pub(crate) fn key(&mut self, key: KeyEvent, ctx: &Ctx, out: &mut Out) {
        if self.show_tunnels {
            return self.tunnels_key(key, ctx, out);
        }
        match key.code {
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(row) = rows().nth(self.scroll.selected) {
                    self.activate(row, ctx, out);
                }
            }
            code => {
                self.scroll.key(code, rows().count());
            }
        }
    }

    fn activate(&mut self, row: Row, ctx: &Ctx, out: &mut Out) {
        match row {
            Row::AllowLan => out.open(Modal::Form(forms::lan(ctx))),
            Row::Ipv6 => toggle_clash(out, "ipv6", !flag(ctx, "ipv6", false)),
            Row::UnifiedDelay => toggle_clash(out, "unified-delay", !flag(ctx, "unified-delay", false)),
            Row::DnsOverride => match (ctx.profiles.current.as_ref(), dns_override(ctx)) {
                (Some(uid), Some(enabled)) => out.run(Action::DnsOverride {
                    uid: uid.to_string(),
                    enabled: !enabled,
                    confirmation: None,
                }),
                _ => out.notify(Level::Info, "DNS 覆写按订阅保存，请先导入并激活一个订阅"),
            },
            Row::DnsSettings => out.open(Modal::Form(forms::dns())),
            Row::LogLevel => {
                let current = log_level(ctx);
                out.open(Modal::Select(Select::new(
                    "日志等级",
                    CLASH_LOG_LEVELS
                        .iter()
                        .map(|level| log_level_label(level).to_owned())
                        .collect(),
                    CLASH_LOG_LEVELS.iter().position(|level| *level == current).unwrap_or(1),
                    SelectKind::ClashLogLevel,
                )));
            }
            Row::Ports => out.open(Modal::Form(forms::ports(ctx))),
            Row::Controller => out.open(Modal::Form(forms::controller(ctx))),
            Row::Tunnels => {
                self.show_tunnels = true;
                self.tunnels.reset();
            }
            Row::Core => {
                let core = ctx.core_name();
                let options = IVerge::VALID_CLASH_CORES
                    .iter()
                    .zip(&ctx.core_versions)
                    .map(|(name, version)| format!("{}  {}", core_label(name), version.as_deref().unwrap_or("未安装")))
                    .collect();
                out.open(Modal::Select(Select::new(
                    "Clash 内核",
                    options,
                    IVerge::VALID_CLASH_CORES
                        .iter()
                        .position(|name| *name == core)
                        .unwrap_or(0),
                    SelectKind::Core,
                )));
            }
            Row::RestartCore => out.run(Action::RestartCore),
            Row::UpgradeCore => out.open(Modal::Confirm(
                Confirm::new(
                    "升级内核",
                    &format!(
                        "从 GitHub（MetaCubeX/mihomo）检查并下载 {} 的最新版本。\n有新版本时会替换内核文件并重启内核。",
                        core_label(&ctx.core_name())
                    ),
                    Action::UpgradeCore,
                )
                .buttons("升级", "取消")
                .default_yes(),
            )),
            Row::ToggleCore if ctx.running => out.open(Modal::Confirm(
                Confirm::new("停止内核", "停止内核后代理不可用，已有的连接会断开。", Action::StopCore)
                    .buttons("停止", "取消"),
            )),
            Row::ToggleCore => out.run(Action::StartCore),
            Row::UpdateGeo => out.run(Action::UpdateGeo),
            Row::RuntimeConfig => out.run(Action::ShowRuntimeConfig),
            Row::UpgradeApp => out.open(Modal::Confirm(
                Confirm::new(
                    "升级程序",
                    &format!(
                        "当前版本 {}。\n从 GitHub 检查最新版本，有新版本时下载并替换当前程序。\n设置了 https_proxy 等代理环境变量时经代理访问；可用 GH_TOKEN 或 GITHUB_TOKEN 提高 GitHub API 限额。\n升级完成后需要重新启动 clash-verge-cli 才能生效。",
                        env!("CARGO_PKG_VERSION")
                    ),
                    Action::UpgradeApp,
                )
                .buttons("升级", "取消")
                .default_yes(),
            )),
        }
    }

    fn tunnels_key(&mut self, key: KeyEvent, ctx: &Ctx, out: &mut Out) {
        let tunnels = forms::tunnels(ctx);
        match key.code {
            KeyCode::Esc | KeyCode::Left | KeyCode::Char('h') => self.show_tunnels = false,
            KeyCode::Char('a' | 'i') => out.open(Modal::Form(forms::tunnel())),
            KeyCode::Char('x') | KeyCode::Delete => {
                let index = self.tunnels.selected;
                let Some(tunnel) = tunnels.get(index) else {
                    return;
                };
                let body = format!(
                    "确认删除隧道 {} → {}？",
                    tunnel_text(tunnel, "address"),
                    tunnel_text(tunnel, "target")
                );
                let mut remaining = tunnels.clone();
                remaining.remove(index);
                out.open(Modal::Confirm(
                    Confirm::new("删除隧道", &body, Action::SaveTunnels(remaining)).buttons("删除", "取消"),
                ));
            }
            code => {
                self.tunnels.key(code, tunnels.len());
            }
        }
    }

    pub(crate) fn render(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        if self.show_tunnels {
            return self.render_tunnels(frame, area, ctx);
        }
        let inner = padded(widgets::card(frame, area, "设置", true));
        let (list, description) = split_bottom(inner, 3);

        let count = rows().count();
        self.scroll.selected = self.scroll.selected.min(count - 1);
        // 光标是按可选的行数的，显示时要把分组标题也算进去。
        let mut row_index = 0;
        let mut selected_line = 0;
        let mut lines: Vec<Line<'static>> = Vec::new();
        let value_width = usize::from(list.width).saturating_sub(LABEL_WIDTH + 4);
        for entry in &ENTRIES {
            match entry {
                Entry::Section(title) => {
                    if !lines.is_empty() {
                        lines.push(Line::default());
                    }
                    lines.push(Line::from(Span::styled((*title).to_owned(), theme::title())));
                }
                Entry::Row(row) => {
                    let selected = row_index == self.scroll.selected;
                    if selected {
                        selected_line = lines.len();
                    }
                    row_index += 1;
                    let (value, style) = match row.shown(ctx) {
                        Shown::Switch(true) => ("● 开启".to_owned(), theme::fg(theme::OK)),
                        Shown::Switch(false) => ("○ 关闭".to_owned(), theme::dim()),
                        Shown::Text(value) => (value, Style::new()),
                        Shown::Go => ("›".to_owned(), theme::dim()),
                    };
                    let line = Line::from(vec![
                        Span::raw(format!("  {}  ", text::pad(row.label(ctx), LABEL_WIDTH))),
                        Span::styled(text::pad(&value, value_width), theme::unless_selected(style, selected)),
                    ]);
                    lines.push(if selected { line.style(theme::selected()) } else { line });
                }
            }
        }
        // 窗口不够高时滚动，保证光标所在的行可见。
        let height = usize::from(list.height);
        let offset = if lines.len() <= height {
            0
        } else {
            (selected_line + 2).saturating_sub(height).min(lines.len() - height)
        };
        frame.render_widget(
            Paragraph::new(lines.into_iter().skip(offset).take(height).collect::<Vec<_>>()),
            list,
        );

        if let Some(row) = rows().nth(self.scroll.selected)
            && description.height >= 2
        {
            let text_area = Rect::new(
                description.x,
                description.y + 1,
                description.width,
                description.height - 1,
            );
            let lines: Vec<Line<'static>> = text::wrap(&row.description(ctx), usize::from(text_area.width))
                .into_iter()
                .take(usize::from(text_area.height))
                .map(|line| Line::from(Span::styled(line, theme::dim())))
                .collect();
            frame.render_widget(Paragraph::new(lines), text_area);
        }
    }

    fn render_tunnels(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        let tunnels = forms::tunnels(ctx);
        let inner = padded(widgets::card_with(
            frame,
            area,
            "设置 › 流量隧道管理",
            &position(&self.tunnels, tunnels.len()),
            true,
        ));
        if tunnels.is_empty() {
            widgets::empty(frame, inner, "还没有配置隧道。按 a 添加新隧道。");
            return;
        }
        table(
            frame,
            inner,
            &TUNNEL_COLUMNS,
            &mut self.tunnels,
            tunnels.len(),
            true,
            |index| {
                let tunnel = &tunnels[index];
                let proxy = tunnel_text(tunnel, "proxy");
                vec![
                    (tunnel_text(tunnel, "network"), theme::dim()),
                    (tunnel_text(tunnel, "address"), Style::new()),
                    (tunnel_text(tunnel, "target"), Style::new()),
                    if proxy.is_empty() {
                        ("跟随当前配置".to_owned(), theme::dim())
                    } else {
                        (proxy, Style::new())
                    },
                ]
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary_with(yaml: &str, addresses: &[&str]) -> String {
        let verge = IVerge {
            lan_bind_addresses: Some(addresses.iter().map(|addr| (*addr).into()).collect()),
            ..IVerge::default()
        };
        lan_summary(&LanSettings::read(
            &serde_yaml_ng::from_str::<Mapping>(yaml).unwrap_or_default(),
            &verge,
        ))
    }

    fn summary(yaml: &str) -> String {
        summary_with(yaml, &[])
    }

    #[test]
    fn the_lan_row_summarises_what_is_exposed() {
        assert_eq!(summary("{}"), "关闭");
        assert_eq!(summary_with("{allow-lan: false}", &["10.0.0.2"]), "关闭");
        assert_eq!(summary("{allow-lan: true}"), "全部地址");
        assert_eq!(
            summary_with(
                "{allow-lan: true, lan-allowed-ips: [10.0.0.0/24], authentication: ['a:b']}",
                &["10.0.0.2"]
            ),
            "10.0.0.2，限制来源，需验证"
        );
        assert_eq!(
            summary_with("{allow-lan: true}", &["10.0.0.2", "192.168.1.5", "fd00::1"]),
            "10.0.0.2 等 3 个地址"
        );
    }
}
