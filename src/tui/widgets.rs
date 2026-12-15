//! 各页面共用的绘制辅助。

use super::{input::TextInput, text, theme};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Position, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Widget as _},
};

/// 画一个带标题的边框，返回里面可用的区域。
pub(crate) fn card(frame: &mut Frame<'_>, area: Rect, title: &str, focused: bool) -> Rect {
    card_with(frame, area, title, "", focused)
}

/// 同 [`card`]，右上角多一段说明文字。
pub(crate) fn card_with(frame: &mut Frame<'_>, area: Rect, title: &str, right: &str, focused: bool) -> Rect {
    card_in(frame.buffer_mut(), area, title, right, focused)
}

/// 同 [`card_with`]，画到指定的缓冲区里。首页先画到离屏缓冲区再按滚动位置贴到屏幕上。
pub(crate) fn card_in(buf: &mut Buffer, area: Rect, title: &str, right: &str, focused: bool) -> Rect {
    let mut block = Block::bordered()
        .title(Span::styled(format!(" {title} "), theme::title()))
        .border_style(theme::border(focused));
    if !right.is_empty() {
        block = block.title_top(Line::from(Span::styled(format!(" {right} "), theme::dim())).right_aligned());
    }
    let inner = block.inner(area);
    block.render(area, buf);
    inner
}

pub(crate) fn lines(frame: &mut Frame<'_>, area: Rect, lines: Vec<Line<'static>>) {
    frame.render_widget(Paragraph::new(lines), area);
}

pub(crate) fn kv(label: &str, label_width: usize, value: impl Into<String>) -> Line<'static> {
    kv_styled(label, label_width, value, Style::new())
}

pub(crate) fn kv_styled(label: &str, label_width: usize, value: impl Into<String>, style: Style) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{} ", text::pad(label, label_width)), theme::dim()),
        Span::styled(value.into(), style),
    ])
}

/// 居中的一行提示，用于空列表。
pub(crate) fn empty(frame: &mut Frame<'_>, area: Rect, message: &str) {
    if area.height == 0 {
        return;
    }
    let row = Rect::new(area.x, area.y + area.height / 3, area.width, 1);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(message.to_owned(), theme::dim()))).centered(),
        row,
    );
}

/// 在 `area` 中间取一块 `width` × `height` 的区域，并清空它。
pub(crate) fn popup(frame: &mut Frame<'_>, area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, rect);
    // 紧挨着弹窗左边的宽字符占两列，会盖住弹窗的第一列，所以换成空格。
    if rect.x > 0 {
        let buffer = frame.buffer_mut();
        for y in rect.y..rect.bottom() {
            if let Some(cell) = buffer.cell_mut((rect.x - 1, y))
                && text::width(cell.symbol()) > 1
            {
                cell.set_symbol(" ");
            }
        }
    }
    rect
}

/// `Enter 确认  Esc 取消` 这样的按键提示。
pub(crate) fn hints(items: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::with_capacity(items.len() * 2);
    for (key, label) in items {
        spans.push(Span::styled((*key).to_owned(), theme::key()));
        spans.push(Span::raw(format!(" {label}   ")));
    }
    Line::from(spans)
}

pub(crate) enum Width {
    Fixed(usize),
    /// 分掉剩余宽度的权重，以及最小宽度
    Flex(usize, usize),
}

pub(crate) struct Column {
    pub title: &'static str,
    pub width: Width,
}

pub(crate) const fn fixed(title: &'static str, width: usize) -> Column {
    Column {
        title,
        width: Width::Fixed(width),
    }
}

pub(crate) const fn flex(title: &'static str, weight: usize, min: usize) -> Column {
    Column {
        title,
        width: Width::Flex(weight, min),
    }
}

/// 列之间留一格空白，弹性列按权重分掉剩余宽度。
pub(crate) fn column_widths(columns: &[Column], total: usize) -> Vec<usize> {
    let gaps = columns.len().saturating_sub(1);
    let fixed: usize = columns
        .iter()
        .map(|column| match column.width {
            Width::Fixed(width) => width,
            Width::Flex(..) => 0,
        })
        .sum();
    let weights: usize = columns
        .iter()
        .map(|column| match column.width {
            Width::Fixed(_) => 0,
            Width::Flex(weight, _) => weight,
        })
        .sum();
    let available = total.saturating_sub(gaps + fixed);
    columns
        .iter()
        .map(|column| match column.width {
            Width::Fixed(width) => width,
            Width::Flex(weight, min) => (available * weight / weights.max(1)).max(min),
        })
        .collect()
}

pub(crate) fn header_row(columns: &[Column], widths: &[usize]) -> Line<'static> {
    let spans = columns
        .iter()
        .zip(widths)
        .map(|(column, width)| Span::styled(format!("{} ", text::pad(column.title, *width)), theme::header()))
        .collect::<Vec<_>>();
    Line::from(spans)
}

/// 表格的一行。`highlight` 是选中行的样式；选中时单元格不再单独着色。
pub(crate) fn row(cells: Vec<(String, Style)>, widths: &[usize], highlight: Option<Style>) -> Line<'static> {
    let selected = highlight.is_some();
    let spans = cells
        .into_iter()
        .zip(widths)
        .map(|((cell, style), width)| {
            Span::styled(
                format!("{} ", text::pad(&cell, *width)),
                theme::unless_selected(style, selected),
            )
        })
        .collect::<Vec<_>>();
    let line = Line::from(spans);
    match highlight {
        Some(style) => line.style(style),
        None => line,
    }
}

/// 画输入框的内容。`focused` 时横向滚动到光标处并放上终端光标，否则从开头显示。
pub(crate) fn input(frame: &mut Frame<'_>, area: Rect, input: &TextInput, focused: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    if !focused {
        let value = text::truncate(&input.value(), usize::from(area.width));
        frame.render_widget(Paragraph::new(value), area);
        return;
    }
    let (value, cursor) = input.view(usize::from(area.width));
    frame.render_widget(Paragraph::new(value), area);
    frame.set_cursor_position(Position::new(area.x + cursor as u16, area.y));
}

/// 页面顶部的过滤框：`过滤: xxx`。
#[derive(Default)]
pub(crate) struct Filter {
    pub input: TextInput,
    pub editing: bool,
}

impl Filter {
    pub(crate) fn needle(&self) -> String {
        self.input.value().trim().to_lowercase()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.editing || !self.input.value().is_empty()
    }

    /// 编辑状态下处理按键。返回 true 表示按键已被消费。
    pub(crate) fn key(&mut self, key: crossterm::event::KeyEvent) -> bool {
        use crossterm::event::KeyCode;
        if !self.editing {
            return false;
        }
        match key.code {
            KeyCode::Enter => self.editing = false,
            KeyCode::Esc => {
                self.input.clear();
                self.editing = false;
            }
            _ => {
                self.input.handle_key(key);
            }
        }
        true
    }

    pub(crate) fn render(&self, frame: &mut Frame<'_>, area: Rect) {
        let label = "过滤: ";
        let label_width = text::width(label) as u16;
        frame.render_widget(
            Paragraph::new(Span::styled(
                label,
                if self.editing { theme::accent() } else { theme::dim() },
            )),
            area,
        );
        if area.width > label_width {
            let field = Rect::new(area.x + label_width, area.y, area.width - label_width, 1);
            input(frame, field, &self.input, self.editing);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flexible_columns_share_what_the_fixed_ones_leave() {
        let columns = [fixed("a", 10), flex("b", 2, 4), flex("c", 1, 4)];
        assert_eq!(column_widths(&columns, 42), [10, 20, 10]);
        // 太窄时弹性列保持最小宽度，多出来的部分由终端裁掉。
        assert_eq!(column_widths(&columns, 12), [10, 4, 4]);
    }
}
