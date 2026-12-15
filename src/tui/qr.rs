//! 订阅二维码：把分享链接编码成二维码，用半块字符画在终端里。
//!
//! 内容与 clash-verge-rev 的 `qr-viewer` 相同：订阅链接加上 `name` 参数，容错等级 M。

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use qrcode::{Color, EcLevel, QrCode};

/// 与 JavaScript 的 `encodeURIComponent` 保留的字符相同。
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// 四周留白的格数。标准要求 4 格，窗口放不下时退到 2 格，多数扫码程序仍能识别。
const QUIET_ZONES: [usize; 2] = [4, 2];

/// 分享用的链接：订阅链接加上订阅名称。
pub(crate) fn share_link(url: &str, name: &str) -> String {
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}name={}", utf8_percent_encode(name, COMPONENT))
}

struct Matrix {
    size: usize,
    dark: Vec<bool>,
}

impl Matrix {
    fn encode(content: &str, level: EcLevel) -> Option<Self> {
        let code = QrCode::with_error_correction_level(content, level).ok()?;
        Some(Self {
            size: code.width(),
            dark: code
                .into_colors()
                .into_iter()
                .map(|color| color == Color::Dark)
                .collect(),
        })
    }

    /// 坐标从留白的左上角算起。留白和点阵之外都是浅色。
    fn is_dark(&self, column: usize, row: usize, quiet: usize) -> bool {
        let (Some(column), Some(row)) = (column.checked_sub(quiet), row.checked_sub(quiet)) else {
            return false;
        };
        column < self.size && row < self.size && self.dark[row * self.size + column]
    }

    fn side(&self, quiet: usize) -> usize {
        self.size + quiet * 2
    }

    /// 一个字符格画上下两个点，这样点在终端里接近正方形。
    fn rows(&self, quiet: usize) -> Vec<String> {
        let side = self.side(quiet);
        (0..side)
            .step_by(2)
            .map(|row| {
                (0..side)
                    .map(
                        |column| match (self.is_dark(column, row, quiet), self.is_dark(column, row + 1, quiet)) {
                            (true, true) => '█',
                            (true, false) => '▀',
                            (false, true) => '▄',
                            (false, false) => ' ',
                        },
                    )
                    .collect()
            })
            .collect()
    }
}

pub(crate) struct Qr {
    pub title: String,
    /// 同一段内容按容错等级从高到低编码的结果。等级低的点阵更小。
    matrices: Vec<Matrix>,
}

impl Qr {
    /// 内容太长、编码不了时返回 `None`。
    pub(crate) fn new(title: &str, content: &str) -> Option<Self> {
        let matrices: Vec<Matrix> = [EcLevel::M, EcLevel::L]
            .into_iter()
            .filter_map(|level| Matrix::encode(content, level))
            .collect();
        (!matrices.is_empty()).then(|| Self {
            title: title.to_owned(),
            matrices,
        })
    }

    fn layouts(&self) -> impl Iterator<Item = (&Matrix, usize)> {
        QUIET_ZONES
            .into_iter()
            .flat_map(|quiet| self.matrices.iter().map(move |matrix| (matrix, quiet)))
    }

    /// 能放进 `columns` 列、`rows` 行的画法。先保住留白，再保住容错等级。
    pub(crate) fn fit(&self, columns: usize, rows: usize) -> Option<Vec<String>> {
        self.layouts()
            .find(|(matrix, quiet)| {
                let side = matrix.side(*quiet);
                side <= columns && side.div_ceil(2) <= rows
            })
            .map(|(matrix, quiet)| matrix.rows(quiet))
    }

    /// 最紧凑的画法需要的列数和行数。
    pub(crate) fn smallest(&self) -> (usize, usize) {
        let side = self
            .layouts()
            .map(|(matrix, quiet)| matrix.side(quiet))
            .min()
            .unwrap_or(0);
        (side, side.div_ceil(2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "https://example.com/api/v1/client/subscribe?token=0123456789abcdef0123456789abcdef";

    #[test]
    fn the_share_link_carries_the_profile_name() {
        assert_eq!(
            share_link("https://example.com/sub", "我的 订阅(1)"),
            "https://example.com/sub?name=%E6%88%91%E7%9A%84%20%E8%AE%A2%E9%98%85(1)"
        );
        assert_eq!(
            share_link("https://example.com/sub?token=abc", "a&b"),
            "https://example.com/sub?token=abc&name=a%26b"
        );
    }

    /// 把画出来的半块字符还原成灰度图，交给解码器识别。
    fn decode(rows: &[String]) -> Option<String> {
        let cells: Vec<Vec<char>> = rows.iter().map(|row| row.chars().collect()).collect();
        let side = cells.first()?.len();
        let scale = 4;
        let mut image = rqrr::PreparedImage::prepare_from_greyscale(side * scale, cells.len() * 2 * scale, |x, y| {
            let (column, row) = (x / scale, y / scale);
            let dark = match cells[row / 2][column] {
                '█' => true,
                '▀' => row % 2 == 0,
                '▄' => row % 2 == 1,
                _ => false,
            };
            if dark { 0 } else { 255 }
        });
        let grids = image.detect_grids();
        let (_, content) = grids.first()?.decode().ok()?;
        Some(content)
    }

    #[test]
    fn every_layout_decodes_back_to_the_link() {
        let content = share_link(LINK, "测试订阅");
        let Some(qr) = Qr::new("t", &content) else {
            panic!("the link should be encodable");
        };
        assert_eq!(qr.layouts().count(), 4);
        for (matrix, quiet) in qr.layouts() {
            let rows = matrix.rows(quiet);
            let side = matrix.side(quiet);
            assert_eq!(rows.len(), side.div_ceil(2));
            assert!(rows.iter().all(|row| row.chars().count() == side));
            // 留白里不能有深色的点。
            assert!(rows[..quiet / 2].iter().all(|row| row.trim().is_empty()));
            assert!(rows.iter().all(|row| row.starts_with(&" ".repeat(quiet))));
            assert_eq!(decode(&rows).as_deref(), Some(content.as_str()), "quiet zone {quiet}");
        }
    }

    #[test]
    fn a_small_window_gets_the_most_compact_layout_or_nothing() {
        let Some(qr) = Qr::new("t", &share_link(LINK, "测试订阅")) else {
            panic!("the link should be encodable");
        };
        let roomy = qr.fit(200, 100).map(|rows| rows.len());
        let (columns, rows) = qr.smallest();
        let tight = qr.fit(columns, rows).map(|rows| rows.len());
        assert_eq!(tight, Some(rows));
        assert!(roomy >= tight);
        assert_eq!(qr.fit(columns - 1, rows).map(|rows| rows.len()), None);
        assert!(Qr::new("t", &"x".repeat(8000)).is_none());
    }
}
