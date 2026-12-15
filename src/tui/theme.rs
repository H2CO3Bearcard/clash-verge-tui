//! 配色。只用终端自带的 16 色，跟随用户的终端主题。

use ratatui::style::{Color, Modifier, Style};

pub(crate) const ACCENT: Color = Color::Cyan;
pub(crate) const OK: Color = Color::Green;
pub(crate) const WARN: Color = Color::Yellow;
pub(crate) const ERR: Color = Color::Red;
pub(crate) const PRIMARY: Color = Color::Blue;
pub(crate) const DIM: Color = Color::DarkGray;
pub(crate) const UPLOAD: Color = Color::Magenta;
pub(crate) const DOWNLOAD: Color = Color::Cyan;

pub(crate) fn dim() -> Style {
    Style::new().fg(DIM)
}

pub(crate) fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

pub(crate) fn accent() -> Style {
    Style::new().fg(ACCENT)
}

pub(crate) fn title() -> Style {
    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
}

pub(crate) fn header() -> Style {
    Style::new().fg(DIM).add_modifier(Modifier::BOLD)
}

/// 选中行：整行反色。单元格自己的颜色在选中时要去掉，否则对比度不够。
pub(crate) fn selected() -> Style {
    Style::new().fg(Color::Black).bg(ACCENT)
}

/// 列表的光标。所在面板没有焦点时用灰底，提示按键不会作用在这一行上。
pub(crate) fn cursor(focused: bool) -> Style {
    if focused {
        selected()
    } else {
        Style::new().fg(Color::White).bg(DIM)
    }
}

pub(crate) fn fg(color: Color) -> Style {
    Style::new().fg(color)
}

/// 选中行里不再单独着色。
pub(crate) fn unless_selected(style: Style, selected: bool) -> Style {
    if selected { Style::new() } else { style }
}

pub(crate) fn border(focused: bool) -> Style {
    if focused { accent() } else { dim() }
}

pub(crate) fn key() -> Style {
    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
}
