//! 弹窗：确认框、选择列表、表单、信息展示、长文本、二维码。

use super::{actions::Action, input::TextInput, pages::ProfileMenu, qr::Qr, scroll::Scroll, text, theme, widgets};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use std::net::IpAddr;

pub(crate) enum Modal {
    Confirm(Confirm),
    Select(Select),
    Form(Form),
    Info(Info),
    Text(TextView),
    Qr(Qr),
}

pub(crate) struct Confirm {
    pub title: String,
    pub body: Vec<String>,
    pub yes: String,
    pub no: String,
    pub focus_yes: bool,
    pub action: Action,
}

impl Confirm {
    pub(crate) fn new(title: &str, body: &str, action: Action) -> Self {
        Self {
            title: title.to_owned(),
            body: body.lines().map(str::to_owned).collect(),
            yes: "确认".to_owned(),
            no: "取消".to_owned(),
            focus_yes: false,
            action,
        }
    }

    pub(crate) fn buttons(mut self, yes: &str, no: &str) -> Self {
        self.yes = yes.to_owned();
        self.no = no.to_owned();
        self
    }

    /// 默认把焦点放在“确认”上。只用于不会丢数据的操作。
    pub(crate) fn default_yes(mut self) -> Self {
        self.focus_yes = true;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SelectKind {
    Mode,
    AppLogLevel,
    ClashLogLevel,
    Core,
    Quit,
    HomeGroup,
    HomeNode,
    /// 订阅的操作菜单，带着打开菜单时选中的订阅和各选项对应的操作
    Profile(ProfileMenu),
}

pub(crate) struct Select {
    pub title: String,
    pub options: Vec<String>,
    pub scroll: Scroll,
    pub kind: SelectKind,
}

impl Select {
    pub(crate) fn new(title: &str, options: Vec<String>, current: usize, kind: SelectKind) -> Self {
        Self {
            title: title.to_owned(),
            options,
            scroll: Scroll::at(current),
            kind,
        }
    }
}

pub(crate) struct Info {
    pub title: String,
    pub lines: Vec<String>,
    pub offset: usize,
}

impl Info {
    pub(crate) fn new(title: &str, lines: Vec<String>) -> Self {
        Self {
            title: title.to_owned(),
            lines,
            offset: 0,
        }
    }
}

/// 只读的长文本，不折行，可以上下左右滚动。用来看配置文件这类按行组织的内容。
pub(crate) struct TextView {
    pub title: String,
    lines: Vec<String>,
    top: usize,
    left: usize,
    /// 上一次绘制时可见的行数，翻页用
    page: usize,
}

impl TextView {
    const SIDE_STEP: usize = 8;

    pub(crate) fn new(title: &str, content: &str) -> Self {
        Self {
            title: title.to_owned(),
            lines: content.lines().map(|line| line.replace('\t', "    ")).collect(),
            top: 0,
            left: 0,
            page: 1,
        }
    }

    /// 处理一次按键。返回 true 表示关闭弹窗。
    pub(crate) fn key(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => return true,
            KeyCode::Up | KeyCode::Char('k') => self.top = self.top.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.top += 1,
            KeyCode::PageUp => self.top = self.top.saturating_sub(self.page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.top += self.page,
            KeyCode::Home | KeyCode::Char('g') => self.top = 0,
            KeyCode::End | KeyCode::Char('G') => self.top = self.lines.len(),
            KeyCode::Left | KeyCode::Char('h') => self.left = self.left.saturating_sub(Self::SIDE_STEP),
            KeyCode::Right | KeyCode::Char('l') => self.left += Self::SIDE_STEP,
            KeyCode::Char('0') => self.left = 0,
            _ => {}
        }
        false
    }
}

pub(crate) enum FieldValue {
    Text(TextInput),
    Toggle(bool),
    /// 多选里的一项。`id` 相同的各项是一组；`catch_all` 那一项表示“全部”，
    /// 组里别的项都没选中时它才选中。
    Check {
        on: bool,
        text: String,
        catch_all: bool,
    },
    Choice {
        options: Vec<String>,
        index: usize,
    },
    /// 分组标题，不能获得焦点
    Section,
}

pub(crate) struct Field {
    pub id: &'static str,
    pub label: String,
    pub value: FieldValue,
    pub hint: &'static str,
}

#[derive(Clone, Debug)]
pub(crate) enum FormKind {
    Import,
    EditProfile {
        uid: String,
        remote: bool,
    },
    Ports,
    Controller {
        was_enabled: bool,
    },
    Dns,
    Tunnel,
    /// 局域网连接。`addresses` 与“监听地址”里除“全部地址”外的各项一一对应。
    Lan {
        addresses: Vec<IpAddr>,
    },
}

pub(crate) struct Form {
    pub title: String,
    pub fields: Vec<Field>,
    pub focus: usize,
    offset: usize,
    pub kind: FormKind,
    pub note: Option<String>,
    pub error: Option<String>,
}

impl Form {
    pub(crate) fn new(title: &str, kind: FormKind) -> Self {
        Self {
            title: title.to_owned(),
            fields: Vec::new(),
            focus: 0,
            offset: 0,
            kind,
            note: None,
            error: None,
        }
    }

    pub(crate) fn note(mut self, note: &str) -> Self {
        self.note = Some(note.to_owned());
        self
    }

    fn push(mut self, id: &'static str, label: &str, value: FieldValue, hint: &'static str) -> Self {
        self.fields.push(Field {
            id,
            label: label.to_owned(),
            value,
            hint,
        });
        self.focus = self
            .fields
            .iter()
            .position(|field| !matches!(field.value, FieldValue::Section))
            .unwrap_or(0);
        self
    }

    pub(crate) fn text(self, id: &'static str, label: &str, value: &str, hint: &'static str) -> Self {
        self.push(id, label, FieldValue::Text(TextInput::new(value)), hint)
    }

    pub(crate) fn toggle(self, id: &'static str, label: &str, value: bool, hint: &'static str) -> Self {
        self.push(id, label, FieldValue::Toggle(value), hint)
    }

    pub(crate) fn check(
        self,
        id: &'static str,
        label: &str,
        text: &str,
        on: bool,
        catch_all: bool,
        hint: &'static str,
    ) -> Self {
        let value = FieldValue::Check {
            on,
            text: text.to_owned(),
            catch_all,
        };
        self.push(id, label, value, hint)
    }

    pub(crate) fn choice(
        self,
        id: &'static str,
        label: &str,
        options: Vec<String>,
        index: usize,
        hint: &'static str,
    ) -> Self {
        let index = index.min(options.len().saturating_sub(1));
        self.push(id, label, FieldValue::Choice { options, index }, hint)
    }

    pub(crate) fn section(self, label: &str) -> Self {
        self.push("", label, FieldValue::Section, "")
    }

    fn field(&self, id: &str) -> Option<&FieldValue> {
        self.fields
            .iter()
            .find(|field| field.id == id)
            .map(|field| &field.value)
    }

    pub(crate) fn text_value(&self, id: &str) -> String {
        match self.field(id) {
            Some(FieldValue::Text(input)) => input.value().trim().to_owned(),
            _ => String::new(),
        }
    }

    pub(crate) fn toggle_value(&self, id: &str) -> bool {
        matches!(self.field(id), Some(FieldValue::Toggle(true)))
    }

    /// 一组多选里各项是否选中，不含“全部”那一项，顺序与添加时相同。
    pub(crate) fn check_values(&self, id: &str) -> Vec<bool> {
        self.fields
            .iter()
            .filter(|field| field.id == id)
            .filter_map(|field| match &field.value {
                FieldValue::Check {
                    on, catch_all: false, ..
                } => Some(*on),
                _ => None,
            })
            .collect()
    }

    /// 翻转一项多选，并让同组的“全部”与其他项保持互斥。
    fn flip_check(&mut self, index: usize) {
        let Some(Field {
            id,
            value: FieldValue::Check { on, catch_all, .. },
            ..
        }) = self.fields.get_mut(index)
        else {
            return;
        };
        let group = *id;
        let flipped_catch_all = *catch_all;
        if flipped_catch_all && *on {
            // “全部”只能靠选中别的项来取消。
            return;
        }
        *on = !*on;
        let any_specific = self.check_values(group).contains(&true);
        for field in self.fields.iter_mut().filter(|field| field.id == group) {
            if let FieldValue::Check { on, catch_all, .. } = &mut field.value {
                if *catch_all {
                    *on = flipped_catch_all || !any_specific;
                } else if flipped_catch_all {
                    *on = false;
                }
            }
        }
    }

    pub(crate) fn choice_value(&self, id: &str) -> usize {
        match self.field(id) {
            Some(FieldValue::Choice { index, .. }) => *index,
            _ => 0,
        }
    }

    fn step_focus(&mut self, forward: bool) {
        let len = self.fields.len();
        if len == 0 {
            return;
        }
        let mut index = self.focus;
        for _ in 0..len {
            index = if forward {
                (index + 1) % len
            } else {
                (index + len - 1) % len
            };
            if !matches!(self.fields[index].value, FieldValue::Section) {
                self.focus = index;
                return;
            }
        }
    }

    pub(crate) fn paste(&mut self, pasted: &str) {
        if let Some(Field {
            value: FieldValue::Text(input),
            ..
        }) = self.fields.get_mut(self.focus)
        {
            input.insert_str(pasted);
        }
    }

    pub(crate) fn key(&mut self, key: KeyEvent) -> FormKey {
        self.error = None;
        match key.code {
            KeyCode::Esc => return FormKey::Cancel,
            KeyCode::Enter => return FormKey::Submit,
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => return FormKey::Submit,
            KeyCode::Tab | KeyCode::Down => self.step_focus(true),
            KeyCode::BackTab | KeyCode::Up => self.step_focus(false),
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right
                if matches!(
                    self.fields.get(self.focus).map(|field| &field.value),
                    Some(FieldValue::Check { .. })
                ) =>
            {
                self.flip_check(self.focus);
            }
            _ => {
                if let Some(field) = self.fields.get_mut(self.focus) {
                    match &mut field.value {
                        FieldValue::Text(input) => {
                            input.handle_key(key);
                        }
                        FieldValue::Toggle(value) => {
                            if matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right) {
                                *value = !*value;
                            }
                        }
                        FieldValue::Choice { options, index } => {
                            let len = options.len().max(1);
                            match key.code {
                                KeyCode::Right | KeyCode::Char(' ') => *index = (*index + 1) % len,
                                KeyCode::Left => *index = (*index + len - 1) % len,
                                _ => {}
                            }
                        }
                        FieldValue::Check { .. } | FieldValue::Section => {}
                    }
                }
            }
        }
        FormKey::Handled
    }
}

pub(crate) enum FormKey {
    Handled,
    Submit,
    Cancel,
}

fn frame_block(frame: &mut Frame<'_>, rect: Rect, title: &str) -> Rect {
    let inner = widgets::card(frame, rect, title, true);
    // 左右各留一格，文字不贴边框。
    Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height)
}

fn render_confirm(frame: &mut Frame<'_>, area: Rect, confirm: &Confirm) {
    let width = 64.min(area.width.saturating_sub(4)).max(20);
    let body: Vec<String> = confirm
        .body
        .iter()
        .flat_map(|line| text::wrap(line, usize::from(width) - 4))
        .collect();
    let height = (body.len() as u16 + 5).min(area.height);
    let rect = widgets::popup(frame, area, width, height);
    let inner = frame_block(frame, rect, &confirm.title);

    let mut lines: Vec<Line<'static>> = body.into_iter().map(Line::from).collect();
    lines.truncate(usize::from(inner.height.saturating_sub(2)));
    lines.push(Line::default());
    let button = |label: &str, focused: bool| {
        Span::styled(
            format!("  {label}  "),
            if focused { theme::selected() } else { Style::new() },
        )
    };
    lines.push(
        Line::from(vec![
            button(&confirm.yes, confirm.focus_yes),
            Span::raw("   "),
            button(&confirm.no, !confirm.focus_yes),
        ])
        .centered(),
    );
    widgets::lines(frame, inner, lines);
}

fn render_select(frame: &mut Frame<'_>, area: Rect, select: &mut Select) {
    let longest = select
        .options
        .iter()
        .map(|option| text::width(option))
        .max()
        .unwrap_or(0);
    let width = (longest.max(text::width(&select.title)) as u16 + 8)
        .max(28)
        .min(area.width.saturating_sub(4));
    let height = (select.options.len() as u16 + 2)
        .min(area.height.saturating_sub(2))
        .max(3);
    let rect = widgets::popup(frame, area, width, height);
    let inner = frame_block(frame, rect, &select.title);
    select.scroll.clamp(select.options.len(), usize::from(inner.height));
    let lines = select
        .scroll
        .range(select.options.len())
        .map(|index| {
            let selected = index == select.scroll.selected;
            let line = Line::from(format!(
                " {} ",
                text::pad(&select.options[index], usize::from(inner.width).saturating_sub(2))
            ));
            if selected { line.style(theme::selected()) } else { line }
        })
        .collect();
    widgets::lines(frame, inner, lines);
}

fn render_info(frame: &mut Frame<'_>, area: Rect, info: &mut Info) {
    let width = 84.min(area.width.saturating_sub(4)).max(20);
    let wrapped: Vec<String> = info
        .lines
        .iter()
        .flat_map(|line| text::wrap(line, usize::from(width) - 4))
        .collect();
    let height = (wrapped.len() as u16 + 3).min(area.height.saturating_sub(2)).max(4);
    let rect = widgets::popup(frame, area, width, height);
    let inner = frame_block(frame, rect, &info.title);
    let body_height = usize::from(inner.height.saturating_sub(1));
    info.offset = info.offset.min(wrapped.len().saturating_sub(body_height));
    let mut lines: Vec<Line<'static>> = wrapped
        .into_iter()
        .skip(info.offset)
        .take(body_height)
        .map(Line::from)
        .collect();
    lines.resize(body_height, Line::default());
    lines.push(widgets::hints(&[("Esc", "关闭"), ("↑↓", "滚动")]));
    widgets::lines(frame, inner, lines);
}

fn render_text(frame: &mut Frame<'_>, area: Rect, view: &mut TextView) {
    let rect = widgets::popup(frame, area, area.width, area.height);
    let total = view.lines.len();
    let body_height = usize::from(rect.height.saturating_sub(3));
    view.page = body_height.max(1);
    view.top = view.top.min(total.saturating_sub(body_height));
    let position = if total == 0 {
        String::new()
    } else {
        format!("{}-{} / {total} 行", view.top + 1, (view.top + body_height).min(total))
    };
    let inner = widgets::card_with(frame, rect, &view.title, &position, true);
    let inner = Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height);
    let width = usize::from(inner.width);
    let longest = view
        .lines
        .iter()
        .skip(view.top)
        .take(body_height)
        .map(|line| text::width(line))
        .max()
        .unwrap_or(0);
    view.left = view.left.min(longest.saturating_sub(width));

    let mut lines: Vec<Line<'static>> = view
        .lines
        .iter()
        .skip(view.top)
        .take(body_height)
        .map(|line| Line::from(text::truncate(text::skip_columns(line, view.left), width)))
        .collect();
    lines.resize(body_height, Line::default());
    lines.push(widgets::hints(&[
        ("Esc", "关闭"),
        ("↑↓ PgUp PgDn", "滚动"),
        ("←→", "左右移动"),
        ("g G", "开头和末尾"),
    ]));
    widgets::lines(frame, inner, lines);
}

fn render_qr(frame: &mut Frame<'_>, area: Rect, qr: &Qr) {
    // 边框 2 行，说明和按键提示各 1 行；左右各有边框和 1 格留白。
    let columns = usize::from(area.width.saturating_sub(4));
    let rows = usize::from(area.height.saturating_sub(4));
    let Some(code) = qr.fit(columns, rows) else {
        let (columns, rows) = qr.smallest();
        let message = format!(
            "窗口太小，放不下二维码。请把终端放大到至少 {} 列 × {} 行。",
            columns + 4,
            // 弹窗下面还有状态栏和按键提示两行。
            rows + 6
        );
        let width = 44.min(area.width.saturating_sub(2)).max(20);
        let body = text::wrap(&message, usize::from(width) - 4);
        let rect = widgets::popup(frame, area, width, body.len() as u16 + 3);
        let inner = frame_block(frame, rect, &qr.title);
        let mut lines: Vec<Line<'static>> = body.into_iter().map(Line::from).collect();
        lines.push(widgets::hints(&[("Esc", "关闭")]));
        widgets::lines(frame, inner, lines);
        return;
    };
    let side = code.first().map_or(0, |row| text::width(row)) as u16;
    let rect = widgets::popup(frame, area, side + 4, code.len() as u16 + 4);
    let inner = frame_block(frame, rect, &qr.title);
    // 扫码要求深色的点画在浅色的底上，所以不跟随终端主题。
    let style = Style::new().fg(Color::Black).bg(Color::White);
    let mut lines: Vec<Line<'static>> = code
        .into_iter()
        .map(|row| Line::from(Span::styled(row, style)))
        .collect();
    lines.push(Line::from(Span::styled(
        text::truncate("二维码里是完整的订阅链接", usize::from(inner.width)),
        theme::dim(),
    )));
    lines.push(widgets::hints(&[("Esc", "关闭")]));
    widgets::lines(frame, inner, lines);
}

fn render_form(frame: &mut Frame<'_>, area: Rect, form: &mut Form) {
    let width = 78.min(area.width.saturating_sub(4)).max(30);
    let note_lines: Vec<String> = form
        .note
        .as_deref()
        .map(|note| text::wrap(note, usize::from(width) - 4))
        .unwrap_or_default();
    // 边框 2 行，提示、错误、按键说明各 1 行。
    let chrome = 5 + note_lines.len() as u16;
    let height = (form.fields.len() as u16 + chrome)
        .min(area.height.saturating_sub(2))
        .max(chrome + 1);
    let rect = widgets::popup(frame, area, width, height);
    let inner = frame_block(frame, rect, &form.title);

    let rows = usize::from(inner.height.saturating_sub(3 + note_lines.len() as u16)).max(1);
    if form.focus < form.offset {
        form.offset = form.focus;
    }
    if form.focus >= form.offset + rows {
        form.offset = form.focus + 1 - rows;
    }
    // 焦点在分组里第一项时，把分组标题也露出来。
    if form.offset > 0 && form.offset == form.focus && matches!(form.fields[form.focus - 1].value, FieldValue::Section)
    {
        form.offset -= 1;
    }
    form.offset = form.offset.min(form.fields.len().saturating_sub(rows));

    let label_width = form
        .fields
        .iter()
        .filter(|field| !matches!(field.value, FieldValue::Section))
        .map(|field| text::width(&field.label))
        .max()
        .unwrap_or(0)
        .min(usize::from(inner.width) / 2);

    let mut y = inner.y;
    for note in note_lines {
        frame.render_widget(
            Paragraph::new(Span::styled(note, theme::dim())),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }
    for (index, field) in form.fields.iter().enumerate().skip(form.offset).take(rows) {
        let focused = index == form.focus;
        let row = Rect::new(inner.x, y, inner.width, 1);
        y += 1;
        if matches!(field.value, FieldValue::Section) {
            frame.render_widget(
                Paragraph::new(Span::styled(format!("─ {} ", field.label), theme::header())),
                row,
            );
            continue;
        }
        let marker = if focused { "▸ " } else { "  " };
        let label = format!("{marker}{} ", text::pad(&field.label, label_width));
        let label_columns = text::width(&label) as u16;
        frame.render_widget(
            Paragraph::new(Span::styled(
                label,
                if focused { theme::accent() } else { Style::new() },
            )),
            row,
        );
        if row.width <= label_columns {
            continue;
        }
        let value_area = Rect::new(row.x + label_columns, row.y, row.width - label_columns, 1);
        match &field.value {
            FieldValue::Text(input) => widgets::input(frame, value_area, input, focused),
            FieldValue::Toggle(value) => {
                let (label, style) = if *value {
                    ("● 开启", Style::new().fg(theme::OK))
                } else {
                    ("○ 关闭", theme::dim())
                };
                frame.render_widget(Paragraph::new(Span::styled(label, style)), value_area);
            }
            FieldValue::Check { on, text, .. } => {
                let (mark, style) = if *on {
                    ("●", Style::new().fg(theme::OK))
                } else {
                    ("○", theme::dim())
                };
                frame.render_widget(
                    Paragraph::new(Span::styled(format!("{mark} {text}"), style)),
                    value_area,
                );
            }
            FieldValue::Choice { options, index } => {
                let value = options.get(*index).map(String::as_str).unwrap_or_default();
                frame.render_widget(Paragraph::new(format!("‹ {value} ›")), value_area);
            }
            FieldValue::Section => {}
        }
    }

    let bottom = inner.y + inner.height;
    let hint = form.fields.get(form.focus).map(|field| field.hint).unwrap_or_default();
    let (message, style) = match &form.error {
        Some(error) => (error.clone(), Style::new().fg(theme::ERR)),
        None => (hint.to_owned(), theme::dim()),
    };
    if inner.height >= 2 {
        frame.render_widget(
            Paragraph::new(Span::styled(text::truncate(&message, usize::from(inner.width)), style)),
            Rect::new(inner.x, bottom - 2, inner.width, 1),
        );
        frame.render_widget(
            Paragraph::new(widgets::hints(&[
                ("Enter", "保存"),
                ("Esc", "取消"),
                ("↑↓", "切换"),
                ("Space/←→", "开关或选项"),
            ])),
            Rect::new(inner.x, bottom - 1, inner.width, 1),
        );
    }
}

pub(crate) fn render(frame: &mut Frame<'_>, area: Rect, modal: &mut Modal) {
    match modal {
        Modal::Confirm(confirm) => render_confirm(frame, area, confirm),
        Modal::Select(select) => render_select(frame, area, select),
        Modal::Form(form) => render_form(frame, area, form),
        Modal::Info(info) => render_info(frame, area, info),
        Modal::Text(view) => render_text(frame, area, view),
        Modal::Qr(qr) => render_qr(frame, area, qr),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(form: &mut Form, code: KeyCode) -> FormKey {
        form.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn focus_skips_section_headers() {
        let mut form = Form::new("t", FormKind::Ports)
            .section("一")
            .text("a", "A", "1", "")
            .section("二")
            .toggle("b", "B", false, "");
        assert_eq!(form.focus, 1);
        press(&mut form, KeyCode::Down);
        assert_eq!(form.focus, 3);
        press(&mut form, KeyCode::Down);
        assert_eq!(form.focus, 1);
        press(&mut form, KeyCode::Up);
        assert_eq!(form.focus, 3);
    }

    #[test]
    fn values_are_read_back_by_id() {
        let mut form = Form::new("t", FormKind::Ports)
            .text("port", "端口", " 7897 ", "")
            .toggle("on", "启用", false, "")
            .choice("net", "协议", vec!["tcp".into(), "udp".into()], 0, "");
        press(&mut form, KeyCode::Char('0'));
        assert_eq!(form.text_value("port"), "7897 0");
        press(&mut form, KeyCode::Down);
        press(&mut form, KeyCode::Char(' '));
        assert!(form.toggle_value("on"));
        press(&mut form, KeyCode::Down);
        press(&mut form, KeyCode::Left);
        assert_eq!(form.choice_value("net"), 1);
        assert!(matches!(press(&mut form, KeyCode::Enter), FormKey::Submit));
        assert!(matches!(press(&mut form, KeyCode::Esc), FormKey::Cancel));
    }

    #[test]
    fn the_catch_all_check_is_on_exactly_when_nothing_else_is() {
        let all_is_on = |form: &Form| matches!(form.fields[0].value, FieldValue::Check { on: true, .. });
        let mut form = Form::new("t", FormKind::Ports)
            .check("pick", "全部", "", true, true, "")
            .check("pick", "一", "a", false, false, "")
            .check("pick", "二", "b", false, false, "")
            .toggle("other", "别的", false, "");

        // “全部”不能直接取消。
        press(&mut form, KeyCode::Char(' '));
        assert!(all_is_on(&form));
        assert_eq!(form.check_values("pick"), [false, false]);

        press(&mut form, KeyCode::Down);
        press(&mut form, KeyCode::Char(' '));
        press(&mut form, KeyCode::Down);
        press(&mut form, KeyCode::Right);
        assert!(!all_is_on(&form));
        assert_eq!(form.check_values("pick"), [true, true]);

        // 取消最后一项时回到“全部”。
        press(&mut form, KeyCode::Left);
        assert!(!all_is_on(&form));
        press(&mut form, KeyCode::Up);
        press(&mut form, KeyCode::Char(' '));
        assert!(all_is_on(&form));
        assert_eq!(form.check_values("pick"), [false, false]);

        // 选中“全部”时清掉其他项。
        press(&mut form, KeyCode::Char(' '));
        assert_eq!(form.check_values("pick"), [true, false]);
        press(&mut form, KeyCode::Up);
        press(&mut form, KeyCode::Char(' '));
        assert!(all_is_on(&form));
        assert_eq!(form.check_values("pick"), [false, false]);
        assert!(!form.toggle_value("other"));
    }
}
