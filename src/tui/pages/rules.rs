//! 规则页：当前生效的规则列表。按 `v` 切到规则集合。

use super::{FILTER_HINTS, Hints, padded, position, split_top, table};
use crate::{
    tui::{
        actions::Action,
        app::{Ctx, Out},
        data::RuleRow,
        scroll::Scroll,
        text, theme,
        widgets::{self, Column, Filter, fixed, flex},
    },
    utils::format,
};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};

const COLUMNS: [Column; 4] = [
    fixed("序号", 6),
    fixed("类型", 16),
    flex("内容", 3, 12),
    flex("代理策略", 2, 10),
];
const PROVIDER_COLUMNS: [Column; 6] = [
    flex("规则集合", 3, 12),
    fixed("行为", 10),
    fixed("格式", 8),
    fixed("类型", 8),
    fixed("规则数", 8),
    fixed("更新时间", 10),
];

#[derive(Default)]
pub(crate) struct RulesPage {
    pub filter: Filter,
    scroll: Scroll,
    providers: Scroll,
    show_providers: bool,
}

impl RulesPage {
    /// 过滤后的规则，带着它在完整列表里的序号。
    fn rows<'a>(&self, ctx: &'a Ctx) -> Vec<(usize, &'a RuleRow)> {
        let needle = self.filter.needle();
        ctx.rules
            .iter()
            .flat_map(|rules| rules.rules.iter().enumerate())
            .filter(|(_, rule)| {
                needle.is_empty()
                    || [&rule.kind, &rule.payload, &rule.proxy]
                        .iter()
                        .any(|field| text::contains_ignore_case(field, &needle))
            })
            .collect()
    }

    pub(crate) fn hints(&self) -> Hints {
        if self.filter.editing {
            FILTER_HINTS.to_vec()
        } else if self.show_providers {
            vec![("u", "更新"), ("U", "更新全部"), ("v", "规则")]
        } else {
            vec![("/", "过滤"), ("r", "刷新"), ("v", "规则集合")]
        }
    }

    pub(crate) fn key(&mut self, key: KeyEvent, ctx: &Ctx, out: &mut Out) {
        if self.filter.key(key) {
            self.scroll.reset();
            return;
        }
        let providers = ctx
            .rules
            .as_ref()
            .map(|rules| rules.providers.as_slice())
            .unwrap_or_default();
        match key.code {
            KeyCode::Char('v') => self.show_providers = !self.show_providers,
            KeyCode::Char('r') => out.run(Action::LoadRules),
            KeyCode::Esc if self.show_providers => self.show_providers = false,
            KeyCode::Char('u') if self.show_providers => {
                if let Some(provider) = providers.get(self.providers.selected) {
                    out.run(Action::UpdateRuleProviders(vec![provider.name.clone()]));
                }
            }
            KeyCode::Char('U') if self.show_providers => out.run(Action::UpdateRuleProviders(
                providers.iter().map(|provider| provider.name.clone()).collect(),
            )),
            code if self.show_providers => {
                self.providers.key(code, providers.len());
            }
            KeyCode::Char('/') => self.filter.editing = true,
            KeyCode::Esc => {
                self.filter.input.clear();
                self.scroll.reset();
            }
            code => {
                self.scroll.key(code, self.rows(ctx).len());
            }
        }
    }

    pub(crate) fn render(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx) {
        let Some(rules) = &ctx.rules else {
            let inner = widgets::card(frame, area, "规则", true);
            widgets::empty(
                frame,
                inner,
                if ctx.running {
                    "正在读取规则…"
                } else {
                    "内核未运行"
                },
            );
            return;
        };
        if self.show_providers {
            let providers = &rules.providers;
            let inner = padded(widgets::card_with(
                frame,
                area,
                "规则集合",
                &position(&self.providers, providers.len()),
                true,
            ));
            if providers.is_empty() {
                widgets::empty(frame, inner, "当前订阅没有规则集合");
                return;
            }
            table(
                frame,
                inner,
                &PROVIDER_COLUMNS,
                &mut self.providers,
                providers.len(),
                true,
                |index| {
                    let provider = &providers[index];
                    vec![
                        (provider.name.clone(), Style::new()),
                        (provider.behavior.clone(), theme::dim()),
                        (provider.format.clone(), theme::dim()),
                        (provider.vehicle.clone(), theme::dim()),
                        (provider.count.to_string(), Style::new()),
                        (
                            format::seconds_since(&provider.updated_at)
                                .map_or_else(|| "-".to_owned(), format::elapsed_text),
                            theme::dim(),
                        ),
                    ]
                },
            );
            return;
        }

        let rows = self.rows(ctx);
        let (top, body) = if self.filter.is_active() {
            split_top(area, 1)
        } else {
            (Rect::default(), area)
        };
        if top.height > 0 {
            let summary = format!(" 匹配 {} / {} 条", rows.len(), rules.rules.len());
            let used = text::width(&summary) as u16 + 3;
            frame.render_widget(Paragraph::new(Line::from(Span::styled(summary, theme::dim()))), top);
            if top.width > used {
                self.filter
                    .render(frame, Rect::new(top.x + used, top.y, top.width - used, 1));
            }
        }
        let inner = padded(widgets::card_with(
            frame,
            body,
            "规则",
            &position(&self.scroll, rows.len()),
            true,
        ));
        if rows.is_empty() {
            widgets::empty(
                frame,
                inner,
                if rules.rules.is_empty() {
                    "暂无规则"
                } else {
                    "没有匹配的规则"
                },
            );
            return;
        }
        table(frame, inner, &COLUMNS, &mut self.scroll, rows.len(), true, |index| {
            let (number, rule) = rows[index];
            let payload = if rule.payload.is_empty() {
                "-".to_owned()
            } else if rule.size > 0 {
                // 规则集合类的规则，内核会给出里面的条数。
                format!("{}（{} 条）", rule.payload, rule.size)
            } else {
                rule.payload.clone()
            };
            let proxy_color = match rule.proxy.as_str() {
                "DIRECT" => theme::OK,
                "REJECT" | "REJECT-DROP" => theme::ERR,
                _ => theme::PRIMARY,
            };
            vec![
                ((number + 1).to_string(), theme::dim()),
                (rule.kind.clone(), theme::dim()),
                (payload, Style::new()),
                (rule.proxy.clone(), theme::fg(proxy_color)),
            ]
        });
    }
}
