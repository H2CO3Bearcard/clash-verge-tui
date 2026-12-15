//! 应用状态：当前页面、弹窗、通知，以及各页面共用的数据。

use super::{
    actions::{self, Action, AppEvent, Sender},
    data::{Proxies, RulesData},
    delay::Delay,
    external::{EditRequest, Edited},
    forms,
    modal::{self, Confirm, FormKey, Info, Modal, Select, SelectKind, TextView},
    notice::{self, Level},
    pages::Pages,
    streams::{Live, LogFilter},
    text, theme, widgets,
};
use crate::{
    config::{Config, IClashTemp, IProfiles, IVerge, PrfItem},
    core::{
        CoreManager,
        notify::{BackendEvent, NoticeStatus, Refresh},
    },
    utils::format,
};
use clash_verge_draft::SharedDraft;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};
use serde_yaml_ng::Mapping;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

const SIDEBAR_WIDTH: u16 = 16;
/// 窄于这个宽度时，侧栏换成顶部的一行页签。
const SIDEBAR_MIN_TERMINAL_WIDTH: u16 = 76;
const NOTICE_HISTORY: usize = 100;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// 每隔多少个 tick 重新读取一次代理列表（一个 tick 是 250ms）。
const PROXIES_REFRESH_TICKS: u64 = 8;
/// 出口 IP 每 5 分钟自动刷新一次，与上游首页相同。
const IP_REFRESH_TICKS: u64 = 1200;
/// 每分钟检查一次内核日志文件的大小。
const CORE_LOG_TRIM_TICKS: u64 = 240;

pub(crate) const MODES: [(&str, &str); 3] = [("rule", "规则"), ("global", "全局"), ("direct", "直连")];
pub(crate) const CLASH_LOG_LEVELS: [&str; 5] = ["debug", "info", "warning", "error", "silent"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Home,
    Proxies,
    Profiles,
    Connections,
    Rules,
    Logs,
    Settings,
}

impl Page {
    pub(crate) const ALL: [Self; 7] = [
        Self::Home,
        Self::Proxies,
        Self::Profiles,
        Self::Connections,
        Self::Rules,
        Self::Logs,
        Self::Settings,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Home => "首页",
            Self::Proxies => "代理",
            Self::Profiles => "订阅",
            Self::Connections => "连接",
            Self::Rules => "规则",
            Self::Logs => "日志",
            Self::Settings => "设置",
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|page| *page == self).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quit {
    KeepCore,
    StopCore,
}

/// 各页面共用的只读数据。每次绘制前刷新。
pub(crate) struct Ctx {
    pub clash: SharedDraft<IClashTemp>,
    pub verge: SharedDraft<IVerge>,
    pub profiles: SharedDraft<IProfiles>,
    pub running: bool,
    pub uptime: Option<Duration>,
    /// 内核没在运行时，上一次启动失败或意外退出的原因
    pub core_failure: Option<String>,
    pub proxies: Option<Proxies>,
    pub rules: Option<RulesData>,
    pub version: Option<String>,
    /// 已安装的内核版本：正式版、预览版
    pub core_versions: [Option<String>; 2],
    /// 本次运行里测出的延迟，按（代理组，节点）记
    pub delays: HashMap<(String, String), Delay>,
    pub live: Arc<Live>,
}

impl Ctx {
    /// 当前的代理模式：rule、global 或 direct。
    pub(crate) fn mode(&self) -> String {
        self.clash
            .get_mode()
            .map(|mode| mode.to_lowercase())
            .filter(|mode| MODES.iter().any(|(name, _)| name == mode))
            .unwrap_or_else(|| "rule".to_owned())
    }

    pub(crate) fn mode_label(&self) -> &'static str {
        let mode = self.mode();
        MODES
            .iter()
            .find(|(name, _)| *name == mode)
            .map_or("规则", |(_, label)| label)
    }

    pub(crate) fn clash_config(&self) -> &Mapping {
        &self.clash.0
    }

    pub(crate) fn current_profile(&self) -> Option<&PrfItem> {
        let uid = self.profiles.current.as_ref()?;
        self.profiles.get_item(uid).ok()
    }

    /// 界面上列出的订阅：只有远程和本地两种，增强用的脚本和覆写文件不算。
    pub(crate) fn profile_items(&self) -> Vec<&PrfItem> {
        self.profiles
            .items
            .iter()
            .flatten()
            .filter(|item| matches!(item.itype.as_deref(), Some("remote" | "local")))
            .collect()
    }

    pub(crate) fn delay(&self, group: &str, member: &super::data::Member) -> Delay {
        self.delays
            .get(&(group.to_owned(), member.name.clone()))
            .copied()
            .unwrap_or_else(|| Delay::from_history(member.history))
    }

    pub(crate) fn core_name(&self) -> String {
        self.verge.get_valid_clash_core().to_string()
    }
}

pub(crate) enum Cmd {
    Run(Action),
    Open(Modal),
    Notify(Level, String),
}

/// 页面处理按键时想让应用做的事。
#[derive(Default)]
pub(crate) struct Out(Vec<Cmd>);

impl Out {
    pub(crate) fn run(&mut self, action: Action) {
        self.0.push(Cmd::Run(action));
    }

    pub(crate) fn open(&mut self, modal: Modal) {
        self.0.push(Cmd::Open(modal));
    }

    pub(crate) fn notify(&mut self, level: Level, message: &str) {
        self.0.push(Cmd::Notify(level, message.to_owned()));
    }
}

struct Notice {
    level: Level,
    text: String,
    until: Instant,
}

#[derive(Default)]
struct Loading {
    proxies: bool,
    rules: bool,
    version: bool,
}

pub(crate) struct App {
    tx: Sender,
    pub(crate) quit: Option<Quit>,
    ctx: Ctx,
    page: Page,
    pages: Pages,
    modal: Option<Modal>,
    /// 弹窗关闭后再弹出的确认框
    asks: VecDeque<Confirm>,
    /// 表单提交的操作还没有结果
    form_busy: bool,
    /// 等事件循环去打开的外部编辑器
    edit_request: Option<EditRequest>,
    notice: Option<Notice>,
    history: VecDeque<(String, Level, String)>,
    next_id: u64,
    pending: Vec<(u64, &'static str)>,
    startup_id: Option<u64>,
    loading: Loading,
    refresh_wanted: bool,
    full_redraw: bool,
    ticks: u64,
}

impl App {
    pub(crate) async fn new(tx: Sender, live: Arc<Live>) -> Self {
        let manager = CoreManager::global();
        Self {
            tx,
            quit: None,
            ctx: Ctx {
                clash: Config::clash().await.data_arc(),
                verge: Config::verge().await.data_arc(),
                profiles: Config::profiles().await.data_arc(),
                running: manager.is_running(),
                uptime: manager.uptime(),
                core_failure: None,
                proxies: None,
                rules: None,
                version: None,
                core_versions: [None, None],
                delays: HashMap::new(),
                live,
            },
            page: Page::Home,
            pages: Pages::default(),
            modal: None,
            asks: VecDeque::new(),
            form_busy: false,
            edit_request: None,
            notice: None,
            history: VecDeque::new(),
            next_id: 0,
            pending: Vec::new(),
            startup_id: None,
            loading: Loading::default(),
            refresh_wanted: false,
            full_redraw: false,
            ticks: 0,
        }
    }

    /// 绘制前重新读取配置快照和内核状态。
    pub(crate) async fn sync(&mut self) {
        self.ctx.clash = Config::clash().await.data_arc();
        self.ctx.verge = Config::verge().await.data_arc();
        self.ctx.profiles = Config::profiles().await.data_arc();
        let manager = CoreManager::global();
        self.ctx.uptime = manager.uptime();
        let running = manager.is_running();
        self.ctx.core_failure = if running {
            None
        } else {
            manager
                .get_startup_error()
                .map(|failure| notice::clean_core_error(&failure.to_string()))
        };
        if running == self.ctx.running {
            return;
        }
        self.ctx.running = running;
        self.pages.home.sites_reset();
        if running {
            self.reload_core_data();
            self.fetch_ip();
        } else {
            self.ctx.proxies = None;
            self.ctx.rules = None;
            self.ctx.version = None;
            self.ctx.delays.clear();
            self.ctx.live.core_stopped();
        }
    }

    fn reload_core_data(&mut self) {
        self.dispatch(Action::LoadProxies);
        self.dispatch(Action::LoadRules);
        self.dispatch(Action::LoadVersion);
    }

    fn fetch_ip(&mut self) {
        if !self.pages.home.ip_loading {
            self.pages.home.ip_loading = true;
            self.dispatch(Action::FetchIp);
        }
    }

    pub(crate) fn dispatch(&mut self, action: Action) {
        self.spawn(action, false);
    }

    fn spawn(&mut self, action: Action, form: bool) -> bool {
        let action = match action {
            Action::EditFile(request) => {
                self.edit_request = Some(request);
                return false;
            }
            other => other,
        };
        match action {
            Action::LoadProxies if std::mem::replace(&mut self.loading.proxies, true) => return false,
            Action::LoadRules if std::mem::replace(&mut self.loading.rules, true) => return false,
            Action::LoadVersion if std::mem::replace(&mut self.loading.version, true) => return false,
            Action::TestSites(ref sites) => self.pages.home.sites_testing(sites),
            _ => {}
        }
        let label = action.label();
        if let Some(label) = label
            && self.pending.iter().any(|(_, pending)| *pending == label)
        {
            self.notify(Level::Info, format!("{label}，请稍候"));
            return false;
        }
        self.next_id += 1;
        let id = self.next_id;
        if let Some(label) = label {
            self.pending.push((id, label));
        }
        if matches!(action, Action::Startup) {
            self.startup_id = Some(id);
        }
        actions::spawn(id, action, form, self.tx.clone());
        true
    }

    fn notify(&mut self, level: Level, message: impl Into<String>) {
        let message = message.into();
        let seconds = match level {
            Level::Info | Level::Success => 4,
            Level::Warn => 8,
            Level::Error => 12,
        };
        if self.history.len() >= NOTICE_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back((
            chrono::Local::now().format("%H:%M:%S").to_string(),
            level,
            message.clone(),
        ));
        self.notice = Some(Notice {
            level,
            text: message,
            until: Instant::now() + Duration::from_secs(seconds),
        });
    }

    fn apply(&mut self, out: Out) {
        for cmd in out.0 {
            match cmd {
                Cmd::Run(action) => self.dispatch(action),
                Cmd::Open(modal) => self.open(modal),
                Cmd::Notify(level, message) => self.notify(level, message),
            }
        }
    }

    /// 取走等待打开的编辑请求。编辑器要占用终端，只能由事件循环来运行。
    pub(crate) fn take_edit_request(&mut self) -> Option<EditRequest> {
        self.edit_request.take()
    }

    /// 取走整屏重绘请求。切换页面后由事件循环先清屏再绘制。
    pub(crate) fn take_full_redraw(&mut self) -> bool {
        std::mem::take(&mut self.full_redraw)
    }

    /// 编辑器退出后的处理：内容有变化就去校验和保存。
    pub(crate) fn on_edited(&mut self, edited: Edited) {
        match edited {
            Edited::Changed(request) => self.dispatch(Action::SaveProfileFile(request)),
            Edited::Unchanged(request) if request.draft.is_some() => {
                self.notify(Level::Info, format!("{}没有再改动，这次的修改已放弃", request.title));
            }
            Edited::Unchanged(request) => self.notify(Level::Info, format!("{}没有修改", request.title)),
            Edited::Failed(message) => self.notify(Level::Error, message),
        }
    }

    fn open(&mut self, modal: Modal) {
        self.form_busy = false;
        self.modal = Some(modal);
    }

    fn close_modal(&mut self) {
        self.form_busy = false;
        self.modal = self.asks.pop_front().map(Modal::Confirm);
    }

    fn set_page(&mut self, page: Page) {
        if self.page != page {
            self.full_redraw = true;
        }
        self.page = page;
        if !self.ctx.running {
            return;
        }
        match page {
            Page::Home | Page::Proxies => self.dispatch(Action::LoadProxies),
            Page::Rules => self.dispatch(Action::LoadRules),
            Page::Settings => self.dispatch(Action::LoadCoreVersions),
            _ => {}
        }
    }

    /// 返回是否需要重绘。
    pub(crate) fn on_tick(&mut self) -> bool {
        self.ticks += 1;
        let mut redraw = self.ctx.live.take_dirty() || !self.pending.is_empty() || self.ticks.is_multiple_of(4);
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.until <= Instant::now())
        {
            self.notice = None;
            redraw = true;
        }
        if std::mem::take(&mut self.refresh_wanted) {
            if self.ctx.running {
                self.reload_core_data();
            }
            redraw = true;
        }
        if self.ctx.running
            && matches!(self.page, Page::Home | Page::Proxies)
            && self.ticks.is_multiple_of(PROXIES_REFRESH_TICKS)
        {
            self.dispatch(Action::LoadProxies);
        }
        if self.ticks.is_multiple_of(IP_REFRESH_TICKS) {
            self.fetch_ip();
        }
        if self.ticks.is_multiple_of(CORE_LOG_TRIM_TICKS) {
            CoreManager::global().trim_core_log();
        }
        redraw
    }

    pub(crate) fn on_backend_event(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::Notice { status, message } => {
                let message = match status {
                    NoticeStatus::EnhanceDiscardedKeys => match crate::enhance::take_discarded_keys_notice() {
                        Some(keys) => keys.to_string(),
                        None => return,
                    },
                    NoticeStatus::DnsOverrideAutoDisabled => {
                        crate::config::dns::take_dns_override_notice();
                        message
                    }
                    _ => message,
                };
                let (level, text) = notice::backend_text(status, &notice::clean_core_error(&message));
                self.notify(level, text);
            }
            // 应用配置的变化不影响内核里的代理和规则，重绘时会读到新的配置。
            BackendEvent::Refresh(Refresh::Verge) => {}
            BackendEvent::Refresh(Refresh::Clash | Refresh::Profiles | Refresh::Proxies) => self.refresh_wanted = true,
        }
    }

    pub(crate) fn on_app_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::Finished { id, form, outcome } => self.on_finished(id, form, outcome),
            AppEvent::Notice(level, message) => self.notify(level, message),
            AppEvent::Proxies(proxies) => {
                self.loading.proxies = false;
                self.ctx.proxies = proxies;
            }
            AppEvent::Rules(rules) => {
                self.loading.rules = false;
                self.ctx.rules = rules;
            }
            AppEvent::Version(version) => {
                self.loading.version = false;
                self.ctx.version = version;
            }
            AppEvent::CoreVersions(versions) => self.ctx.core_versions = versions,
            AppEvent::IpInfo(info) => {
                self.pages.home.ip_loading = false;
                self.pages.home.ip = Some(info);
            }
            AppEvent::SiteDelay { index, delay } => self.pages.home.site_tested(index, delay),
            AppEvent::NodeDelay { group, name, delay } => {
                self.ctx.delays.insert((group, name), delay);
            }
            AppEvent::Ask(confirm) => {
                if self.modal.is_none() {
                    self.modal = Some(Modal::Confirm(*confirm));
                } else {
                    self.asks.push_back(*confirm);
                }
            }
            AppEvent::Text { title, content } => {
                // 等结果的这段时间里用户打开了别的弹窗时，不去打断它。
                if self.modal.is_none() {
                    self.open(Modal::Text(TextView::new(&title, &content)));
                }
            }
        }
    }

    fn on_finished(&mut self, id: u64, form: bool, outcome: actions::Outcome) {
        let labelled = self.pending.iter().any(|(pending, _)| *pending == id);
        self.pending.retain(|(pending, _)| *pending != id);
        if self.startup_id == Some(id) {
            self.startup_id = None;
            self.dispatch(Action::LoadCoreVersions);
            if !self.ctx.running {
                self.fetch_ip();
            }
        }
        if labelled {
            self.refresh_wanted = true;
        }
        let form_open = form && matches!(self.modal, Some(Modal::Form(_)));
        if form {
            self.form_busy = false;
        }
        match outcome {
            Ok(message) => {
                if form_open {
                    self.close_modal();
                }
                if let Some(message) = message {
                    self.notify(Level::Success, message);
                }
            }
            Err(message) => {
                if form_open && let Some(Modal::Form(form)) = &mut self.modal {
                    form.error = Some(text::first_line(&message).to_owned());
                }
                self.notify(Level::Error, message);
            }
        }
    }

    fn ask_quit(&mut self) {
        if !self.ctx.running {
            self.quit = Some(Quit::KeepCore);
            return;
        }
        self.open(Modal::Select(Select::new(
            "退出",
            vec![
                "退出，内核继续在后台运行".to_owned(),
                "退出并停止内核".to_owned(),
                "取消".to_owned(),
            ],
            0,
            SelectKind::Quit,
        )));
    }

    fn show_notices(&mut self) {
        let mut lines: Vec<String> = Vec::new();
        for (time, level, message) in self.history.iter().rev() {
            let tag = match level {
                Level::Info => "信息",
                Level::Success => "成功",
                Level::Warn => "警告",
                Level::Error => "错误",
            };
            lines.push(format!("{time} [{tag}] {message}"));
            lines.push(String::new());
        }
        if lines.is_empty() {
            lines.push("暂无通知".to_owned());
        }
        self.open(Modal::Info(Info::new("通知记录", lines)));
    }

    fn show_help(&mut self) {
        let mut lines = vec![format!("{}页", self.page.title())];
        lines.extend(
            self.pages
                .hints(self.page, &self.ctx)
                .iter()
                .map(|(key, label)| format!("  {}{label}", text::pad(key, 24))),
        );
        lines.push(String::new());
        let common = [
            "通用",
            "  1-7 / Tab / Shift+Tab   切换页面",
            "  ↑↓ / j k                移动光标",
            "  PgUp PgDn / g G         翻页、到开头、到末尾",
            "  ←→ / h l                在左右两栏之间切换",
            "  /                       过滤（Enter 确认，Esc 清除）",
            "  n                       通知记录",
            "  ?                       帮助",
            "  q / Ctrl+C              退出",
            "",
            "弹窗",
            "  Enter 确认，Esc 取消",
            "  表单里 ↑↓ 或 Tab 切换字段，空格或 ←→ 切换开关和选项",
            "",
            "编辑文件",
            "  订阅的文件用外部编辑器修改，按 $VISUAL、$EDITOR、系统默认编辑器的顺序查找",
            "  保存并退出编辑器后先校验，没通过时文件保持原样",
            "",
            "退出时可以选择让内核继续在后台运行，下次启动会自动接管它。",
        ];
        lines.extend(common.iter().map(|line| (*line).to_owned()));
        self.open(Modal::Info(Info::new("帮助", lines)));
    }

    pub(crate) fn on_paste(&mut self, pasted: &str) {
        match &mut self.modal {
            Some(Modal::Form(form)) => form.paste(pasted),
            Some(_) => {}
            None => self.pages.paste(self.page, pasted),
        }
    }

    pub(crate) fn on_key(&mut self, key: KeyEvent) {
        if self.modal.is_some() {
            self.modal_key(key);
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.ask_quit();
            return;
        }
        if !self.pages.capturing(self.page) {
            let count = Page::ALL.len();
            match key.code {
                KeyCode::Char('q') => return self.ask_quit(),
                KeyCode::Char('n') => return self.show_notices(),
                KeyCode::Char('?') => return self.show_help(),
                KeyCode::Char(digit @ '1'..='7') => {
                    return self.set_page(Page::ALL[digit as usize - '1' as usize]);
                }
                KeyCode::Tab => return self.set_page(Page::ALL[(self.page.index() + 1) % count]),
                KeyCode::BackTab => return self.set_page(Page::ALL[(self.page.index() + count - 1) % count]),
                _ => {}
            }
        }
        let mut out = Out::default();
        self.pages.key(self.page, key, &self.ctx, &mut out);
        self.apply(out);
    }

    fn modal_key(&mut self, key: KeyEvent) {
        let Some(modal) = &mut self.modal else {
            return;
        };
        match modal {
            Modal::Confirm(confirm) => match key.code {
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('h' | 'l') => {
                    confirm.focus_yes = !confirm.focus_yes;
                }
                KeyCode::Enter | KeyCode::Char('y') => {
                    let accepted = confirm.focus_yes || key.code == KeyCode::Char('y');
                    let action = confirm.action.clone();
                    self.close_modal();
                    if accepted {
                        self.dispatch(action);
                    }
                }
                KeyCode::Esc | KeyCode::Char('n' | 'q') => self.close_modal(),
                _ => {}
            },
            Modal::Select(select) => match key.code {
                KeyCode::Enter => {
                    let kind = select.kind.clone();
                    let index = select.scroll.selected;
                    let option = select.options.get(index).cloned().unwrap_or_default();
                    self.close_modal();
                    self.on_select(kind, index, option);
                }
                KeyCode::Esc | KeyCode::Char('q') => self.close_modal(),
                code => {
                    select.scroll.key(code, select.options.len());
                }
            },
            Modal::Info(info) => match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => info.offset = info.offset.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => info.offset += 1,
                KeyCode::PageUp => info.offset = info.offset.saturating_sub(10),
                KeyCode::PageDown | KeyCode::Char(' ') => info.offset += 10,
                KeyCode::Home | KeyCode::Char('g') => info.offset = 0,
                KeyCode::End | KeyCode::Char('G') => info.offset = usize::MAX / 2,
                _ => {}
            },
            Modal::Text(view) => {
                if view.key(key.code) {
                    self.close_modal();
                }
            }
            Modal::Qr(_) => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                    self.close_modal();
                }
            }
            Modal::Form(form) => match form.key(key) {
                FormKey::Handled => {}
                FormKey::Cancel => self.close_modal(),
                FormKey::Submit => {
                    if self.form_busy {
                        return;
                    }
                    match forms::submit(form, &self.ctx) {
                        Ok(Some(action)) => self.form_busy = self.spawn(action, true),
                        Ok(None) => self.close_modal(),
                        Err(message) => form.error = Some(message),
                    }
                }
            },
        }
    }

    fn on_select(&mut self, kind: SelectKind, index: usize, option: String) {
        match kind {
            SelectKind::Mode => {
                if let Some((mode, _)) = MODES.get(index)
                    && *mode != self.ctx.mode()
                {
                    self.dispatch(Action::ChangeMode((*mode).to_owned()));
                }
            }
            SelectKind::AppLogLevel => {
                if let Some(level) = LogFilter::ALL.get(index).copied()
                    && level != self.ctx.live.log_level()
                {
                    self.ctx.live.set_log_level(level);
                    self.dispatch(Action::SetAppLogLevel(level.name().to_owned()));
                }
            }
            SelectKind::ClashLogLevel => {
                if let Some(level) = CLASH_LOG_LEVELS.get(index) {
                    self.dispatch(Action::PatchClash(Mapping::from_iter([(
                        "log-level".into(),
                        (*level).into(),
                    )])));
                }
            }
            SelectKind::Core => {
                if let Some(core) = IVerge::VALID_CLASH_CORES.get(index)
                    && *core != self.ctx.core_name()
                {
                    self.dispatch(Action::SwitchCore((*core).to_owned()));
                }
            }
            SelectKind::Quit => match index {
                0 => self.quit = Some(Quit::KeepCore),
                1 => self.quit = Some(Quit::StopCore),
                _ => {}
            },
            SelectKind::HomeGroup => self.pages.home.picked_group = Some(option),
            SelectKind::HomeNode => {
                if let Some(group) = self.pages.home.current_group(&self.ctx)
                    && group.selectable()
                {
                    let action = Action::SelectNode {
                        group: group.name.clone(),
                        unfix: group.fixed == option,
                        proxy: option,
                    };
                    self.dispatch(action);
                }
            }
            SelectKind::Profile(menu) => {
                let mut out = Out::default();
                self.pages.profile_menu_selected(&menu, index, &self.ctx, &mut out);
                self.apply(out);
            }
        }
    }

    pub(crate) fn render(&mut self, frame: &mut Frame<'_>) {
        let area = frame.area();
        if area.height < 8 || area.width < 40 {
            frame.render_widget(Paragraph::new("终端窗口太小"), area);
            return;
        }
        let body_height = area.height - 2;
        let status = Rect::new(area.x, area.y + body_height, area.width, 1);
        let hints = Rect::new(area.x, area.y + body_height + 1, area.width, 1);

        let page_area = if area.width >= SIDEBAR_MIN_TERMINAL_WIDTH {
            self.render_sidebar(frame, Rect::new(area.x, area.y, SIDEBAR_WIDTH, body_height));
            Rect::new(area.x + SIDEBAR_WIDTH, area.y, area.width - SIDEBAR_WIDTH, body_height)
        } else {
            self.render_tabs(frame, Rect::new(area.x, area.y, area.width, 1));
            Rect::new(area.x, area.y + 1, area.width, body_height - 1)
        };
        self.pages.render(self.page, frame, page_area, &self.ctx);
        self.render_status(frame, status);
        self.render_hints(frame, hints);
        if let Some(modal) = &mut self.modal {
            modal::render(frame, Rect::new(area.x, area.y, area.width, body_height), modal);
        }
    }

    fn core_state(&self) -> (String, Style) {
        if self.ctx.running {
            ("● 运行中".to_owned(), theme::fg(theme::OK))
        } else if self.startup_id.is_some() {
            ("○ 启动中".to_owned(), theme::fg(theme::WARN))
        } else {
            ("○ 未运行".to_owned(), theme::fg(theme::ERR))
        }
    }

    fn render_sidebar(&self, frame: &mut Frame<'_>, area: Rect) {
        let inner = widgets::card(frame, area, "mihomo", false);
        let width = usize::from(inner.width);
        let mut lines: Vec<Line<'static>> = Page::ALL
            .iter()
            .enumerate()
            .map(|(index, page)| {
                let label = text::pad(&format!(" {} {}", index + 1, page.title()), width);
                if *page == self.page {
                    Line::from(Span::styled(label, theme::selected()))
                } else {
                    Line::from(label)
                }
            })
            .collect();

        let (up, down) = {
            let data = self.ctx.live.data.lock();
            (data.up, data.down)
        };
        let (state, state_style) = self.core_state();
        let footer = vec![
            Line::from(Span::styled(format!(" {state}"), state_style)),
            Line::from(Span::styled(format!(" {}模式", self.ctx.mode_label()), theme::dim())),
            Line::from(Span::styled(
                format!(" ↑ {}", format::speed(up)),
                theme::fg(theme::UPLOAD),
            )),
            Line::from(Span::styled(
                format!(" ↓ {}", format::speed(down)),
                theme::fg(theme::DOWNLOAD),
            )),
        ];
        let height = usize::from(inner.height);
        if height > lines.len() + footer.len() {
            lines.resize(height - footer.len(), Line::default());
            lines.extend(footer);
        }
        widgets::lines(frame, inner, lines);
    }

    fn render_tabs(&self, frame: &mut Frame<'_>, area: Rect) {
        let mut spans = Vec::new();
        for (index, page) in Page::ALL.iter().enumerate() {
            let label = format!(" {} {} ", index + 1, page.title());
            spans.push(if *page == self.page {
                Span::styled(label, theme::selected())
            } else {
                Span::raw(label)
            });
        }
        let (state, style) = self.core_state();
        spans.push(Span::styled(format!(" {state}"), style));
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn render_status(&self, frame: &mut Frame<'_>, area: Rect) {
        let width = usize::from(area.width).saturating_sub(1);
        let line = if let Some((_, label)) = self.pending.last() {
            let spinner = SPINNER[(self.ticks as usize) % SPINNER.len()];
            let more = if self.pending.len() > 1 {
                format!("（另有 {} 项）", self.pending.len() - 1)
            } else {
                String::new()
            };
            Line::from(Span::styled(
                format!(" {spinner} {label}…{more}"),
                theme::fg(theme::WARN),
            ))
        } else if let Some(notice) = &self.notice {
            let (mark, color) = match notice.level {
                Level::Info => ("ℹ", theme::ACCENT),
                Level::Success => ("✓", theme::OK),
                Level::Warn => ("!", theme::WARN),
                Level::Error => ("✗", theme::ERR),
            };
            let message = text::first_line(&notice.text);
            let full = text::width(&notice.text) + 3;
            let shown = if full > width {
                format!(
                    " {mark} {}  (n 查看全文)",
                    text::truncate(message, width.saturating_sub(16))
                )
            } else {
                format!(" {mark} {message}")
            };
            Line::from(Span::styled(shown, theme::fg(color)))
        } else {
            Line::default()
        };
        frame.render_widget(Paragraph::new(line), area);
    }

    fn render_hints(&self, frame: &mut Frame<'_>, area: Rect) {
        let mut items: Vec<(&str, &str)> = match &self.modal {
            Some(Modal::Confirm(_)) => vec![("←→", "选择"), ("Enter", "确定"), ("Esc", "取消")],
            Some(Modal::Select(_)) => vec![("↑↓", "选择"), ("Enter", "确定"), ("Esc", "取消")],
            Some(Modal::Form(_) | Modal::Info(_) | Modal::Text(_) | Modal::Qr(_)) => Vec::new(),
            None => self.pages.hints(self.page, &self.ctx),
        };
        let mut global: Vec<(&str, &str)> = Vec::new();
        if self.modal.is_none() && !self.pages.capturing(self.page) {
            global.extend([("n", "通知"), ("?", "帮助"), ("q", "退出")]);
        }
        // 放不下时从后往前去掉页面自己的提示，保留“帮助”，完整的按键列表在帮助里。
        let fits = |items: &[(&str, &str)], global: &[(&str, &str)]| {
            let columns: usize = items
                .iter()
                .chain(global)
                .map(|(key, label)| text::width(key) + text::width(label) + 4)
                .sum();
            columns <= usize::from(area.width) + 2
        };
        while !global.is_empty() && !items.is_empty() && !fits(&items, &global) {
            items.pop();
        }
        items.extend(global);
        let mut line = widgets::hints(&items);
        line.spans.insert(0, Span::raw(" "));
        frame.render_widget(Paragraph::new(line), area);
    }
}
