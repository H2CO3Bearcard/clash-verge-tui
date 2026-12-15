//! 订阅页：导入、切换、更新、编辑、删除订阅，以及订阅的操作菜单。
//!
//! 菜单项和文案与 clash-verge-rev 订阅卡片的右键菜单相同。上游用内置编辑器和可视化编辑器
//! 修改文件，这里交给外部编辑器；“打开文件”改为在只读弹窗里查看。

use super::{Hints, padded, position, split_bottom, table};
use crate::{
    config::PrfItem,
    feat::timer::next_update_time,
    tui::{
        actions::Action,
        app::{Ctx, Out},
        external::EditRequest,
        forms,
        modal::{Confirm, Modal, Select, SelectKind},
        notice::Level,
        qr::{self, Qr},
        scroll::Scroll,
        text, theme,
        widgets::{self, Column, fixed, flex, kv},
    },
    utils::{format, help},
};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{Frame, layout::Rect, style::Style, text::Line};

const COLUMNS: [Column; 6] = [
    fixed("", 2),
    flex("名称", 2, 10),
    fixed("类型", 4),
    flex("已用 / 总量", 2, 14),
    fixed("到期", 10),
    fixed("更新时间", 10),
];
const DETAIL_HEIGHT: u16 = 7;
const LABEL: usize = 8;

const GLOBAL_MERGE_UID: &str = "Merge";
const GLOBAL_SCRIPT_UID: &str = "Script";

#[derive(Default)]
pub(crate) struct ProfilesPage {
    scroll: Scroll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuEntry {
    Select,
    ShareQrCode,
    EditInfo,
    EditFile,
    EditRules,
    EditProxies,
    EditGroups,
    ExtendConfig,
    ExtendScript,
    OpenFile,
    Update,
    UpdateViaProxy,
    Delete,
    GlobalMerge,
    GlobalScript,
}

impl MenuEntry {
    const REMOTE: [Self; 13] = [
        Self::Select,
        Self::ShareQrCode,
        Self::EditInfo,
        Self::EditFile,
        Self::EditRules,
        Self::EditProxies,
        Self::EditGroups,
        Self::ExtendConfig,
        Self::ExtendScript,
        Self::OpenFile,
        Self::Update,
        Self::UpdateViaProxy,
        Self::Delete,
    ];
    const LOCAL: [Self; 10] = [
        Self::Select,
        Self::EditInfo,
        Self::EditFile,
        Self::EditRules,
        Self::EditProxies,
        Self::EditGroups,
        Self::ExtendConfig,
        Self::ExtendScript,
        Self::OpenFile,
        Self::Delete,
    ];
    const GLOBAL: [Self; 2] = [Self::GlobalMerge, Self::GlobalScript];

    fn label(self) -> &'static str {
        match self {
            Self::Select => "使用",
            Self::ShareQrCode => "分享二维码",
            Self::EditInfo => "编辑信息",
            Self::EditFile => "编辑文件",
            Self::EditRules => "编辑规则",
            Self::EditProxies => "编辑节点",
            Self::EditGroups => "编辑代理组",
            Self::ExtendConfig => "扩展覆写配置",
            Self::ExtendScript => "扩展脚本",
            Self::OpenFile => "打开文件",
            Self::Update => "更新",
            Self::UpdateViaProxy => "更新（代理）",
            Self::Delete => "删除",
            Self::GlobalMerge => "全局扩展覆写配置",
            Self::GlobalScript => "全局扩展脚本",
        }
    }
}

/// 打开着的操作菜单：针对哪个订阅，以及各选项对应的操作。全局扩展的菜单不针对订阅。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProfileMenu {
    uid: Option<String>,
    entries: Vec<MenuEntry>,
}

impl ProfileMenu {
    fn open(self, title: &str, out: &mut Out) {
        let options = self.entries.iter().map(|entry| entry.label().to_owned()).collect();
        out.open(Modal::Select(Select::new(title, options, 0, SelectKind::Profile(self))));
    }
}

/// 打开外部编辑器修改一个文件。`uid` 为空说明这个订阅没有对应的文件。
fn edit_file(out: &mut Out, uid: Option<&str>, title: String) {
    match uid {
        Some(uid) => out.run(Action::EditFile(EditRequest::new(uid, &title))),
        None => out.notify(
            Level::Warn,
            &format!("没有找到{title}对应的文件，更新一次订阅后会重新创建"),
        ),
    }
}

fn name(item: &PrfItem) -> String {
    item.name.as_deref().unwrap_or("未命名").to_owned()
}

fn is_remote(item: &PrfItem) -> bool {
    item.itype.as_deref() == Some("remote")
}

fn timestamp(value: Option<usize>) -> Option<i64> {
    value.and_then(|value| i64::try_from(value).ok())
}

fn usage(item: &PrfItem) -> String {
    match item.extra.as_ref().filter(|extra| extra.total > 0) {
        Some(extra) => format!(
            "{} / {}",
            format::traffic(extra.upload.saturating_add(extra.download)),
            format::traffic(extra.total)
        ),
        None => "-".to_owned(),
    }
}

fn expire(item: &PrfItem) -> String {
    item.extra
        .as_ref()
        .and_then(|extra| i64::try_from(extra.expire).ok())
        .and_then(format::date)
        .unwrap_or_else(|| "-".to_owned())
}

impl ProfilesPage {
    pub(crate) fn hints(&self) -> Hints {
        vec![
            ("i", "导入"),
            ("Enter", "使用"),
            ("m", "菜单"),
            ("o", "全局扩展"),
            ("u", "更新"),
            ("U", "更新全部"),
            ("e", "编辑信息"),
            ("x", "删除"),
            ("r", "重新激活"),
        ]
    }

    pub(crate) fn key(&mut self, key: KeyEvent, ctx: &Ctx, out: &mut Out) {
        let items = ctx.profile_items();
        let selected = items.get(self.scroll.selected).copied();
        match key.code {
            KeyCode::Char('i' | 'a') => out.open(Modal::Form(forms::import())),
            KeyCode::Char('r') => {
                if ctx.profiles.current.is_some() {
                    out.run(Action::ReactivateProfiles);
                } else {
                    out.notify(Level::Info, "尚未激活订阅");
                }
            }
            KeyCode::Char('U') => out.run(Action::UpdateProfiles(
                items
                    .iter()
                    .filter(|item| is_remote(item))
                    .filter_map(|item| Some((item.uid.as_ref()?.to_string(), name(item))))
                    .collect(),
            )),
            KeyCode::Char('o') => ProfileMenu {
                uid: None,
                entries: MenuEntry::GLOBAL.to_vec(),
            }
            .open("全局扩展", out),
            KeyCode::Char('m') => {
                let Some(item) = selected else {
                    return out.notify(Level::Info, "尚未导入订阅");
                };
                let entries = if is_remote(item) {
                    MenuEntry::REMOTE.to_vec()
                } else {
                    MenuEntry::LOCAL.to_vec()
                };
                ProfileMenu {
                    uid: item.uid.as_ref().map(ToString::to_string),
                    entries,
                }
                .open(&name(item), out);
            }
            KeyCode::Enter => self.run_entry(MenuEntry::Select, selected, ctx, out),
            KeyCode::Char('u') => self.run_entry(MenuEntry::Update, selected, ctx, out),
            KeyCode::Char('e') => self.run_entry(MenuEntry::EditInfo, selected, ctx, out),
            KeyCode::Char('x') | KeyCode::Delete => self.run_entry(MenuEntry::Delete, selected, ctx, out),
            code => {
                self.scroll.key(code, items.len());
            }
        }
    }

    /// 菜单里选中了第 `index` 项。菜单打开期间订阅可能已经被删除或更新，所以按 uid 重新查找。
    pub(crate) fn menu_selected(&mut self, menu: &ProfileMenu, index: usize, ctx: &Ctx, out: &mut Out) {
        let Some(entry) = menu.entries.get(index).copied() else {
            return;
        };
        let item = match &menu.uid {
            Some(uid) => {
                let found = ctx
                    .profile_items()
                    .into_iter()
                    .find(|item| item.uid.as_deref() == Some(uid.as_str()));
                if found.is_none() {
                    return out.notify(Level::Warn, "这个订阅已经不存在");
                }
                found
            }
            None => None,
        };
        self.run_entry(entry, item, ctx, out);
    }

    fn run_entry(&mut self, entry: MenuEntry, item: Option<&PrfItem>, ctx: &Ctx, out: &mut Out) {
        match entry {
            MenuEntry::GlobalMerge => {
                return edit_file(out, Some(GLOBAL_MERGE_UID), entry.label().to_owned());
            }
            MenuEntry::GlobalScript => {
                return edit_file(out, Some(GLOBAL_SCRIPT_UID), entry.label().to_owned());
            }
            _ => {}
        }
        let Some(item) = item else {
            return;
        };
        let Some(uid) = item.uid.as_ref().map(ToString::to_string) else {
            return;
        };
        let name = name(item);
        let titled = |what: &str| format!("{name} 的{what}");
        match entry {
            MenuEntry::Select => {
                if ctx.profiles.current.as_deref() == Some(uid.as_str()) {
                    out.notify(Level::Info, &format!("{name} 已经是当前订阅"));
                } else {
                    out.run(Action::SwitchProfile(uid));
                }
            }
            MenuEntry::ShareQrCode => match item.url.as_deref().filter(|_| is_remote(item)) {
                Some(url) => match Qr::new("订阅二维码", &qr::share_link(url, &name)) {
                    Some(qr) => out.open(Modal::Qr(qr)),
                    None => out.notify(Level::Error, "订阅链接太长，无法生成二维码"),
                },
                None => out.notify(Level::Info, "本地订阅没有可分享的链接"),
            },
            MenuEntry::EditInfo => {
                if let Some(form) = forms::edit_profile(item) {
                    out.open(Modal::Form(form));
                }
            }
            MenuEntry::EditFile => edit_file(out, Some(&uid), format!("{name} 的订阅文件")),
            MenuEntry::EditRules => edit_file(out, item.current_rules().map(|uid| uid.as_str()), titled("规则")),
            MenuEntry::EditProxies => edit_file(out, item.current_proxies().map(|uid| uid.as_str()), titled("节点")),
            MenuEntry::EditGroups => edit_file(out, item.current_groups().map(|uid| uid.as_str()), titled("代理组")),
            MenuEntry::ExtendConfig => edit_file(
                out,
                item.current_merge().map(|uid| uid.as_str()),
                titled("扩展覆写配置"),
            ),
            MenuEntry::ExtendScript => {
                edit_file(out, item.current_script().map(|uid| uid.as_str()), titled("扩展脚本"))
            }
            MenuEntry::OpenFile => out.run(Action::ViewProfileFile { uid, title: name }),
            MenuEntry::Update => {
                if is_remote(item) {
                    out.run(Action::UpdateProfiles(vec![(uid, name)]));
                } else {
                    out.notify(Level::Info, "本地订阅不需要更新");
                }
            }
            MenuEntry::UpdateViaProxy => {
                if is_remote(item) {
                    out.run(Action::UpdateProfileViaProxy { uid, name });
                } else {
                    out.notify(Level::Info, "本地订阅不需要更新");
                }
            }
            MenuEntry::Delete => {
                let current = ctx.profiles.current.as_deref() == Some(uid.as_str());
                let body = format!(
                    "确认删除订阅“{name}”？此操作不可逆。{}",
                    if current {
                        "\n这是当前使用的订阅，删除后会切换到剩下的第一个订阅。"
                    } else {
                        ""
                    }
                );
                out.open(Modal::Confirm(
                    Confirm::new("确认删除", &body, Action::DeleteProfile(uid)).buttons("删除", "取消"),
                ));
            }
            MenuEntry::GlobalMerge | MenuEntry::GlobalScript => {}
        }
    }

    pub(crate) fn render(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        let items = ctx.profile_items();
        if items.is_empty() {
            let inner = widgets::card(frame, area, "订阅", true);
            widgets::empty(frame, inner, "尚未导入订阅。按 i 导入订阅链接或本地配置文件。");
            return;
        }
        let (list, detail) = if area.height >= DETAIL_HEIGHT + 6 {
            split_bottom(area, DETAIL_HEIGHT)
        } else {
            (area, Rect::default())
        };
        let inner = padded(widgets::card_with(
            frame,
            list,
            "订阅",
            &position(&self.scroll, items.len()),
            true,
        ));
        let current = ctx.profiles.current.as_deref();
        table(frame, inner, &COLUMNS, &mut self.scroll, items.len(), true, |index| {
            let item = items[index];
            let active = item.uid.as_deref() == current && current.is_some();
            vec![
                (if active { "●" } else { "" }.to_owned(), theme::fg(theme::OK)),
                (name(item), if active { theme::bold() } else { Style::new() }),
                (if is_remote(item) { "远程" } else { "本地" }.to_owned(), theme::dim()),
                (usage(item), Style::new()),
                (expire(item), theme::dim()),
                (
                    timestamp(item.updated)
                        .and_then(format::from_now)
                        .unwrap_or_else(|| "-".to_owned()),
                    theme::dim(),
                ),
            ]
        });

        let Some(item) = items.get(self.scroll.selected) else {
            return;
        };
        if detail.height == 0 {
            return;
        }
        let inner = padded(widgets::card(frame, detail, &name(item), false));
        let width = usize::from(inner.width).saturating_sub(LABEL + 1);
        let mut lines: Vec<Line<'static>> = Vec::new();
        if is_remote(item) {
            // 订阅链接里通常带着令牌，界面上只显示遮掩后的地址。
            let url = item.url.as_deref().map(help::mask_url).unwrap_or_default();
            lines.push(kv("订阅链接", LABEL, text::truncate(&url, width)));
        } else {
            lines.push(kv("来源", LABEL, "本地文件"));
        }
        let extra = item.extra.as_ref().filter(|extra| extra.total > 0);
        lines.push(match extra {
            Some(extra) => {
                let used = extra.upload.saturating_add(extra.download);
                let ratio = used as f64 / extra.total as f64;
                kv(
                    "流量",
                    LABEL,
                    format!(
                        "{} {}（上传 {}，下载 {}）",
                        text::bar(ratio, 16),
                        usage(item),
                        format::traffic(extra.upload),
                        format::traffic(extra.download)
                    ),
                )
            }
            None => kv("流量", LABEL, "-"),
        });
        lines.push(kv("到期时间", LABEL, expire(item)));
        lines.push(kv(
            "更新时间",
            LABEL,
            timestamp(item.updated)
                .and_then(format::datetime)
                .unwrap_or_else(|| "-".to_owned()),
        ));
        if is_remote(item) {
            let interval = item
                .option
                .as_ref()
                .and_then(|option| option.update_interval)
                .unwrap_or(0);
            let next = next_update_time(item).and_then(format::datetime);
            lines.push(kv(
                "自动更新",
                LABEL,
                match (interval, next) {
                    (0, _) => "未开启".to_owned(),
                    (interval, Some(next)) => format!("每 {interval} 分钟，下次 {next}"),
                    (interval, None) => format!("每 {interval} 分钟"),
                },
            ));
        }
        widgets::lines(frame, inner, lines);
    }
}
