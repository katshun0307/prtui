use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

use super::format::ago;
use super::{DIM, devin_style, hex_dot, label_dot};
use crate::app::AppState;
use crate::domain::devin::DevinSession;
use crate::domain::issue::Issue;
use crate::domain::label::Label;
use crate::domain::pr::{CheckState, Pr, ReviewerState};

/// 名前に空白を含むラベルがあるので, ラベルの間は 2 つ空ける
fn label_spans(labels: &[Label]) -> Vec<Span<'static>> {
    labels
        .iter()
        .flat_map(|l| {
            [
                Span::raw(" "),
                label_dot(l),
                Span::raw(format!("{} ", l.name)),
            ]
        })
        .collect()
}

pub(super) fn detail_view(state: &AppState) -> Paragraph<'static> {
    let block = Block::new()
        .borders(Borders::TOP)
        .border_style(Style::new().fg(DIM))
        .title(" 詳細 ");
    if let Some(i) = state.selected_issue() {
        return issue_detail(i).block(block);
    }
    let Some(p) = state.selected() else {
        let empty = if state.list().issues.is_some() {
            "issue がない"
        } else {
            "PR がない"
        };
        return Paragraph::new(Span::raw(empty).fg(DIM)).block(block);
    };
    let mut lines = vec![
        Line::from(vec![
            Span::raw(format!("#{} ", p.number)).bold(),
            Span::raw(p.title.clone()),
        ]),
        Line::from(vec![
            Span::raw("branch: ").fg(DIM),
            Span::raw(p.head_ref_name.clone()).cyan(),
            Span::raw(" ← ").fg(DIM),
            Span::raw(p.base_ref_name.clone()).cyan(),
            Span::raw("  author: ").fg(DIM),
            Span::raw(p.author.clone()),
            Span::raw("  assignees: ").fg(DIM),
            Span::raw(p.assignees.join(", ")),
        ]),
        Line::from(
            vec![
                Span::raw(format!("+{}", p.additions)).green(),
                Span::raw(" "),
                Span::raw(format!("-{}", p.deletions)).red(),
                Span::raw(format!("  {} files", p.changed_files)),
                Span::raw("  threads: ").fg(DIM),
                Span::raw(format!("未解決 {} / {}", p.threads_open, p.threads_total)),
                Span::raw("  labels:").fg(DIM),
            ]
            .into_iter()
            .chain(label_spans(&p.labels))
            .collect::<Vec<_>>(),
        ),
        Line::from(reviewer_spans(p)),
    ];
    if let Some(teams) = p.my_review.as_ref().map(|m| &m.via_teams)
        && !teams.is_empty()
    {
        lines.push(Line::from(vec![
            Span::raw("依頼: ").fg(DIM),
            Span::raw(format!("{} 経由", teams.join(", "))).yellow(),
        ]));
    }
    let failed = check_names(p, CheckState::Failure);
    if !failed.is_empty() {
        lines.push(Line::from(vec![
            Span::raw("失敗: ").red(),
            Span::raw(failed),
        ]));
    }
    let pending = check_names(p, CheckState::Pending);
    if !pending.is_empty() {
        lines.push(Line::from(vec![
            Span::raw("実行中: ").yellow(),
            Span::raw(pending),
        ]));
    }
    if let Some((s, _)) = state.devin_for(p) {
        lines.push(devin_line(s));
    }
    lines.push(Line::from(Span::raw(p.url.clone()).fg(DIM).underlined()));
    Paragraph::new(lines).block(block).wrap(Wrap { trim: true })
}

/// Linear タブの issue の行の詳細. 紐づく PR は一覧で issue の下に並ぶので件数だけ出す
fn issue_detail(i: &Issue) -> Paragraph<'static> {
    let prs = if i.linked.is_empty() {
        Span::raw("open の PR なし").fg(DIM)
    } else {
        Span::raw(
            i.linked
                .iter()
                .map(|l| format!("#{}", l.number))
                .collect::<Vec<_>>()
                .join(" "),
        )
    };
    let lines = vec![
        Line::from(vec![
            Span::raw(format!("{} ", i.identifier)).bold(),
            Span::raw(i.title.clone()),
        ]),
        Line::from(vec![
            Span::raw("state: ").fg(DIM),
            hex_dot(&i.state.color),
            Span::raw(i.state.name.clone()),
            Span::raw("  priority: ").fg(DIM),
            Span::raw(i.priority_label.clone()),
            Span::raw("  assignee: ").fg(DIM),
            Span::raw(i.assignee.clone().unwrap_or_else(|| "-".into())),
            Span::raw("  project: ").fg(DIM),
            Span::raw(i.project.clone().unwrap_or_else(|| "-".into())),
        ]),
        Line::from(
            vec![
                Span::raw("branch: ").fg(DIM),
                Span::raw(i.branch_name.clone()).cyan(),
                Span::raw("  labels:").fg(DIM),
            ]
            .into_iter()
            .chain(label_spans(&i.labels))
            .collect::<Vec<_>>(),
        ),
        Line::from(vec![Span::raw("PR: ").fg(DIM), prs]),
        Line::from(Span::raw(i.url.clone()).fg(DIM).underlined()),
    ];
    Paragraph::new(lines).wrap(Wrap { trim: true })
}

/// `devin: <status> <url>`. status は一覧の Devin 列と同じ色
fn devin_line(s: &DevinSession) -> Line<'static> {
    Line::from(vec![
        Span::raw("devin: ").fg(DIM),
        Span::styled(s.status.label(), devin_style(s)),
        Span::raw(" "),
        Span::raw(s.url.clone()).fg(DIM).underlined(),
    ])
}

fn check_names(p: &Pr, state: CheckState) -> String {
    p.checks
        .iter()
        .filter(|c| c.state == state)
        .map(|c| c.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn reviewer_spans(p: &Pr) -> Vec<Span<'static>> {
    let mut spans = vec![Span::raw("reviewers: ").fg(DIM)];
    if p.reviewers.is_empty() {
        spans.push(Span::raw("未設定").fg(DIM));
        return spans;
    }
    for (i, r) in p.reviewers.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(", "));
        }
        let text = r.name.clone();
        spans.push(match r.state {
            ReviewerState::Requested => match r.requested_at {
                Some(t) => Span::raw(format!("{text} (依頼中 {})", ago(t))).yellow(),
                None => Span::raw(format!("{text} (依頼中)")).yellow(),
            },
            ReviewerState::Approved => Span::raw(format!("{text} ✓")).green(),
            ReviewerState::ChangesRequested => Span::raw(format!("{text} ✗")).red(),
            ReviewerState::Commented => Span::raw(format!("{text} (コメント)")).fg(DIM),
        });
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    #[test]
    fn devin_line_shows_status_and_url() {
        let s = DevinSession::fixture("devin-1", "https://github.com/o/r/pull/1");
        let line = devin_line(&s);
        assert_eq!(
            line.to_string(),
            "devin: running https://app.devin.ai/sessions/devin-1"
        );
        assert_eq!(line.spans[1].style.fg, Some(Color::Yellow));
    }
}
