//! 按终端显示宽度处理文本。中文占两列，不能按字符数对齐。

use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

pub(crate) fn width(text: &str) -> usize {
    text.width()
}

/// 截到 `max` 列以内，截断时以省略号结尾。
pub(crate) fn truncate(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > max - 1 {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

/// 截断后在右侧补空格到正好 `columns` 列。
pub(crate) fn pad(text: &str, columns: usize) -> String {
    let mut out = truncate(text, columns);
    let used = width(&out);
    out.extend(std::iter::repeat_n(' ', columns.saturating_sub(used)));
    out
}

/// 去掉开头的 `columns` 列。宽字符被切到一半时整个去掉。
pub(crate) fn skip_columns(text: &str, columns: usize) -> &str {
    let mut skipped = 0;
    for (index, ch) in text.char_indices() {
        if skipped >= columns {
            return &text[index..];
        }
        skipped += ch.width().unwrap_or(0);
    }
    ""
}

pub(crate) fn first_line(text: &str) -> &str {
    text.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim()
}

/// 按显示宽度折行，不依赖空格，所以对中文和长链接都适用。
pub(crate) fn wrap(text: &str, columns: usize) -> Vec<String> {
    let columns = columns.max(4);
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut line = String::new();
        let mut used = 0;
        for ch in raw.chars() {
            let w = ch.width().unwrap_or(0);
            if used + w > columns {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(ch);
            used += w;
        }
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub(crate) fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    needle_lower.is_empty() || haystack.to_lowercase().contains(needle_lower)
}

/// `[████░░░░]` 这样的进度条。
pub(crate) fn bar(ratio: f64, columns: usize) -> String {
    let filled = ((ratio.clamp(0.0, 1.0) * columns as f64).round() as usize).min(columns);
    let mut out = String::with_capacity(columns * 3);
    out.extend(std::iter::repeat_n('█', filled));
    out.extend(std::iter::repeat_n('░', columns - filled));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_counts_wide_characters_as_two_columns() {
        assert_eq!(truncate("香港节点", 8), "香港节点");
        assert_eq!(truncate("香港节点", 7), "香港节…");
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abc", 0), "");
    }

    #[test]
    fn padding_fills_to_the_exact_width() {
        assert_eq!(pad("中文", 6), "中文  ");
        assert_eq!(width(&pad("很长的中文名称", 7)), 7);
    }

    #[test]
    fn wrapping_breaks_inside_long_tokens() {
        assert_eq!(wrap("abcdefgh", 4), ["abcd", "efgh"]);
        assert_eq!(wrap("中文测试", 4), ["中文", "测试"]);
        assert_eq!(wrap("a\nb", 10), ["a", "b"]);
    }

    #[test]
    fn bar_is_always_the_requested_width() {
        assert_eq!(bar(0.5, 4), "██░░");
        assert_eq!(bar(2.0, 3), "███");
        assert_eq!(bar(-1.0, 3), "░░░");
    }
}
