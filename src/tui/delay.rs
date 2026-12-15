//! 延迟的分级和显示。规则与 clash-verge-rev `src/utils/delay.ts`、`services/delay.ts` 相同。

use super::theme;
use ratatui::style::Style;

/// 超过这个值的不是真实延迟，而是“测试出错”的标记。
const IMPLAUSIBLE: u32 = 100_000;
/// 测试出错时记下的值。
pub(crate) const ERROR: u32 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delay {
    Untested,
    Testing,
    /// 毫秒；0 表示超时
    Measured(u32),
}

impl Delay {
    /// 内核历史记录里的 0 表示上一次测试失败。
    pub(crate) fn from_history(history: Option<u16>) -> Self {
        match history {
            None => Self::Untested,
            Some(0) => Self::Measured(ERROR),
            Some(delay) => Self::Measured(u32::from(delay)),
        }
    }

    /// 排序用：测出延迟的在前，按延迟升序；超时、出错、未测试依次排在后面。
    pub(crate) fn rank(self, timeout: u32) -> (u8, u32) {
        match self {
            Self::Measured(delay) if delay > IMPLAUSIBLE => (2, 0),
            Self::Measured(delay) if delay == 0 || delay >= timeout => (1, 0),
            Self::Measured(delay) => (0, delay),
            Self::Testing => (3, 0),
            Self::Untested => (4, 0),
        }
    }

    pub(crate) fn cell(self, timeout: u32) -> (String, Style) {
        match self {
            Self::Untested => ("-".to_owned(), theme::dim()),
            Self::Testing => ("测试中".to_owned(), theme::dim()),
            Self::Measured(delay) if delay > IMPLAUSIBLE => ("错误".to_owned(), theme::fg(theme::ERR)),
            Self::Measured(delay) if delay == 0 || delay >= timeout => ("超时".to_owned(), theme::fg(theme::ERR)),
            Self::Measured(delay) => {
                let color = if delay >= 400 {
                    theme::WARN
                } else if delay >= 250 {
                    theme::PRIMARY
                } else {
                    theme::OK
                };
                (format!("{delay} ms"), theme::fg(color))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentinels_are_not_shown_as_latency() {
        assert_eq!(Delay::Measured(0).cell(5000).0, "超时");
        assert_eq!(Delay::Measured(5000).cell(5000).0, "超时");
        assert_eq!(Delay::Measured(ERROR).cell(5000).0, "错误");
        assert_eq!(Delay::Measured(120).cell(5000).0, "120 ms");
        assert_eq!(Delay::from_history(Some(0)).cell(5000).0, "错误");
        assert_eq!(Delay::from_history(None).cell(5000).0, "-");
    }

    #[test]
    fn measured_nodes_sort_before_failed_ones() {
        let mut delays = [
            Delay::Untested,
            Delay::Measured(ERROR),
            Delay::Measured(300),
            Delay::Measured(0),
            Delay::Measured(80),
        ];
        delays.sort_by_key(|delay| delay.rank(5000));
        assert_eq!(
            delays,
            [
                Delay::Measured(80),
                Delay::Measured(300),
                Delay::Measured(0),
                Delay::Measured(ERROR),
                Delay::Untested
            ]
        );
    }
}
