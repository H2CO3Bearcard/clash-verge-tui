//! 列表的选中项和滚动位置。

use crossterm::event::KeyCode;

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Scroll {
    pub(crate) selected: usize,
    pub(crate) offset: usize,
    /// 上一次绘制时可见的行数，翻页用。
    height: usize,
}

impl Scroll {
    /// 初始选中第 `selected` 项。
    pub(crate) fn at(selected: usize) -> Self {
        Self {
            selected,
            ..Self::default()
        }
    }

    /// 绘制前调用：把选中项限制在列表内，并滚动到能看见它的位置。
    pub(crate) fn clamp(&mut self, len: usize, height: usize) {
        self.height = height.max(1);
        if len == 0 {
            self.selected = 0;
            self.offset = 0;
            return;
        }
        self.selected = self.selected.min(len - 1);
        if self.selected < self.offset {
            self.offset = self.selected;
        }
        if self.selected >= self.offset + self.height {
            self.offset = self.selected + 1 - self.height;
        }
        self.offset = self.offset.min(len.saturating_sub(self.height));
    }

    /// 处理移动键。返回 false 表示不是移动键。
    pub(crate) fn key(&mut self, code: KeyCode, len: usize) -> bool {
        let last = len.saturating_sub(1);
        let page = self.height.max(1);
        self.selected = match code {
            KeyCode::Up | KeyCode::Char('k') => self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.selected.saturating_add(1),
            KeyCode::PageUp => self.selected.saturating_sub(page),
            KeyCode::PageDown => self.selected.saturating_add(page),
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => last,
            _ => return false,
        }
        .min(last);
        true
    }

    pub(crate) fn range(&self, len: usize) -> std::ops::Range<usize> {
        let start = self.offset.min(len);
        start..(start + self.height).min(len)
    }

    pub(crate) fn reset(&mut self) {
        self.selected = 0;
        self.offset = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selection_stays_inside_the_window() {
        let mut scroll = Scroll::default();
        scroll.clamp(100, 10);
        for _ in 0..15 {
            scroll.key(KeyCode::Down, 100);
        }
        scroll.clamp(100, 10);
        assert_eq!((scroll.selected, scroll.offset), (15, 6));
        assert_eq!(scroll.range(100), 6..16);

        scroll.key(KeyCode::End, 100);
        scroll.clamp(100, 10);
        assert_eq!((scroll.selected, scroll.offset), (99, 90));

        scroll.key(KeyCode::PageUp, 100);
        scroll.clamp(100, 10);
        assert_eq!(scroll.selected, 89);
    }

    #[test]
    fn a_shrinking_list_pulls_the_selection_back() {
        let mut scroll = Scroll::default();
        scroll.clamp(50, 10);
        scroll.key(KeyCode::End, 50);
        scroll.clamp(3, 10);
        assert_eq!((scroll.selected, scroll.offset), (2, 0));
        scroll.clamp(0, 10);
        assert_eq!(scroll.range(0), 0..0);
    }
}
