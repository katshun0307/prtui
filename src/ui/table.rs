use ratatui::Frame;
use ratatui::layout::Constraint;
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Row, Table};

use super::format::{ago, devin_label};
use super::{DIM, HEADER_FG, SELECTED_BG, devin_style, hex_dot};
use crate::app::{AppState, ListRow, Tab};
use crate::domain::claude::{Activity, activity};
use crate::domain::devin::DevinSession;
use crate::domain::issue::Issue;
use crate::domain::local::LocalState;
use crate::domain::pr::{CheckState, MyReview, Pr, ReviewerState};

pub(super) fn draw_table(f: &mut Frame, state: &mut AppState, area: ratatui::layout::Rect) {
    let columns: Vec<&Column> = match state.tab {
        Tab::Mine => MINE,
        Tab::Review => REVIEW,
        Tab::Custom(_) => CUSTOM,
        Tab::Linear(_) => LINEAR,
    }
    .iter()
    .filter(|c| (c.shown)(state))
    .collect();
    let list_rows = state.list().rows();
    let pr_count = list_rows
        .iter()
        .filter(|r| matches!(r, ListRow::Pr { .. }))
        .count();
    let rows: Vec<Row> = list_rows
        .into_iter()
        .map(|r| match r {
            ListRow::Pr { pr, depth } => Row::new(columns.iter().map(|c| match c.nested {
                Some(nested) => nested(pr, depth),
                None => (c.cell)(state, pr),
            })),
            ListRow::Issue(i) => Row::new(columns.iter().map(|c| (c.issue)(state, i))),
        })
        .collect();
    let title = table_title(state, pr_count);
    let table = Table::new(rows, columns.iter().map(|c| c.width))
        .header(
            Row::new(columns.iter().map(|c| c.header)).style(
                Style::new()
                    .fg(HEADER_FG)
                    .add_modifier(Modifier::UNDERLINED),
            ),
        )
        .block(
            Block::new()
                .borders(Borders::TOP)
                .border_style(Style::new().fg(DIM))
                .title(title),
        )
        .row_highlight_style(Style::new().bg(SELECTED_BG))
        .highlight_symbol(Span::raw("▶ ").cyan().bold());
    f.render_stateful_widget(table, area, &mut state.list_mut().table);
}

/// 一覧の 1 列. 見出しと幅とセルを 1 か所に書き, タブごとの列の表に並べる
struct Column {
    header: &'static str,
    width: Constraint,
    cell: fn(&AppState, &Pr) -> Cell<'static>,
    /// Linear タブの issue の行のセル. PR のタブでは使わない
    issue: fn(&AppState, &Issue) -> Cell<'static>,
    /// Linear タブの PR の行で, issue の下の段 (0 始まり) に応じて cell の代わりに使う. 字下げするタイトルだけが持つ
    nested: Option<fn(&Pr, usize) -> Cell<'static>>,
    /// 列を出すかどうか. 連携の設定が無ければ空になるだけの列を隠すのに使う
    shown: fn(&AppState) -> bool,
}

fn always(_: &AppState) -> bool {
    true
}

fn no_issue_cell(_: &AppState, _: &Issue) -> Cell<'static> {
    Cell::from("")
}

/// 幅が固定の列
const fn col(
    header: &'static str,
    width: u16,
    cell: fn(&AppState, &Pr) -> Cell<'static>,
) -> Column {
    Column {
        header,
        width: Constraint::Length(width),
        cell,
        issue: no_issue_cell,
        nested: None,
        shown: always,
    }
}

const NUMBER: Column = col("#", 6, |_, p| Cell::from(format!("#{}", p.number)));
const STATE: Column = col("状態", 8, |_, p| state_cell(p));
const CI: Column = col("CI", 7, |_, p| ci_cell(p));
const THREADS: Column = col("未解決", 6, |_, p| threads_cell(p));
const BEHIND: Column = col("main", 5, |_, p| behind_cell(p));
const SIZE: Column = col("差分", 12, |_, p| size_cell(p));
const REVIEWER: Column = col("Reviewer", 16, |_, p| reviewer_cell(p));
const LOCAL: Column = col("Local", 10, |s, p| local_cell(&s.local, p));
/// Devin の設定が無ければ session を取らず常に空なので出さない
const DEVIN: Column = Column {
    shown: |s| s.local.devin.is_some(),
    ..col("Devin", 11, |s, p| Cell::from(devin_span(s.devin_for(p))))
};
/// Claude Code を使っていない repo では常に空なので出さない
const CLAUDE: Column = Column {
    shown: |s| !s.claude.sessions.is_empty(),
    ..col("CC", 4, claude_cell)
};
const UPDATED: Column = col("更新", 4, |_, p| Cell::from(ago(p.updated_at)).fg(DIM));
/// 残りの幅を使う. 自分タブ以外は stack をまとめないので字下げしない
const TITLE: Column = Column {
    header: "タイトル",
    width: Constraint::Fill(1),
    cell: |_, p| Cell::from(p.title.clone()),
    issue: no_issue_cell,
    nested: None,
    shown: always,
};

/// 自分タブ. stack を親の直後に並べるので Stack を出し, タイトルを段に応じて字下げする
const MINE: &[Column] = &[
    NUMBER,
    col("Stack", 5, |_, p| stack_cell(p)),
    STATE,
    CI,
    THREADS,
    BEHIND,
    SIZE,
    REVIEWER,
    LOCAL,
    DEVIN,
    CLAUDE,
    UPDATED,
    Column {
        cell: |_, p| title_cell(p),
        ..TITLE
    },
];

/// レビュータブ. 他人の PR なので main 取り込みの要否と stack は出さず, author と自分の立場を出す
const REVIEW: &[Column] = &[
    NUMBER,
    STATE,
    CI,
    THREADS,
    SIZE,
    col("Author", 14, |_, p| Cell::from(p.author.clone())),
    col("自分", 10, |_, p| my_review_cell(p)),
    col("依頼", 4, |_, p| requested_at_cell(p)),
    REVIEWER,
    LOCAL,
    DEVIN,
    CLAUDE,
    UPDATED,
    TITLE,
];

/// 追加のタブ. 自分と他人の PR が混ざるので Author と Assignee を出す. マージの判断に使うことが多いので
/// main を出す. stack はまとめないので Stack は出さない
const CUSTOM: &[Column] = &[
    NUMBER,
    STATE,
    CI,
    THREADS,
    BEHIND,
    SIZE,
    REVIEWER,
    col("Author", 12, |_, p| Cell::from(p.author.clone())),
    col("Assignee", 12, |_, p| assignee_cell(p)),
    LOCAL,
    DEVIN,
    CLAUDE,
    UPDATED,
    TITLE,
];

/// Linear タブ. issue の行の後にその issue に紐づく open PR を字下げして並べる.
/// 他人の PR が混ざるので Author を出し, issue の行では同じ列に issue の assignee を出す.
/// issue の行の CI から Local までは空にする. どの issue かを先に読めるよう, タイトルを番号の直後に置く
const LINEAR: &[Column] = &[
    Column {
        issue: |_, i| Cell::from(i.identifier.clone()).bold(),
        ..col("#", 9, |_, p| Cell::from(format!("#{}", p.number)))
    },
    Column {
        issue: |_, i| Cell::from(i.title.clone()).bold(),
        nested: Some(nested_title_cell),
        ..TITLE
    },
    Column {
        issue: |_, i| issue_state_cell(i),
        ..col("状態", 13, |_, p| state_cell(p))
    },
    Column {
        issue: |_, i| priority_cell(i),
        ..col("優先度", 6, |_, _| Cell::from(""))
    },
    CI,
    THREADS,
    SIZE,
    REVIEWER,
    Column {
        issue: |_, i| match &i.assignee {
            Some(a) => Cell::from(a.clone()),
            None => Cell::from("-").fg(DIM),
        },
        ..col("担当", 12, |_, p| Cell::from(p.author.clone()))
    },
    LOCAL,
    DEVIN,
    CLAUDE,
    Column {
        issue: |_, i| Cell::from(ago(i.updated_at)).fg(DIM),
        ..UPDATED
    },
];

/// issue の state. 前の ● は Linear で設定した state の色
fn issue_state_cell(i: &Issue) -> Cell<'static> {
    Cell::from(Line::from(vec![
        hex_dot(&i.state.color),
        Span::raw(i.state.name.clone()),
    ]))
}

/// Urgent は red, High は yellow, Low は DIM. 優先度なしは DIM の `-`
fn priority_cell(i: &Issue) -> Cell<'static> {
    let label = Cell::from(i.priority_label.clone());
    match i.priority {
        1 => label.red().bold(),
        2 => label.yellow(),
        3 => label,
        4 => label.fg(DIM),
        _ => Cell::from("-").fg(DIM),
    }
}

/// issue の下の PR. 自分タブの stack と同じく `└` で字下げし, issue の中の stack はさらに 1 段ずつ下げる
fn nested_title_cell(p: &Pr, depth: usize) -> Cell<'static> {
    Cell::from(Line::from(vec![
        Span::raw(format!("{}└ ", "  ".repeat(depth))).fg(DIM),
        Span::raw(p.title.clone()),
    ]))
}

/// 先頭の assignee と残りの人数 `alice +1`. 全員は詳細欄に出す. 居なければ DIM の `-`
fn assignee_cell(p: &Pr) -> Cell<'static> {
    match p.assignees.as_slice() {
        [] => Cell::from("-").fg(DIM),
        [one] => Cell::from(one.clone()),
        [first, rest @ ..] => Cell::from(Line::from(vec![
            Span::raw(first.clone()),
            Span::raw(format!(" +{}", rest.len())).fg(DIM),
        ])),
    }
}

/// ` PR n 件 (更新中…) `. Linear タブは ` issue n 件 PR m 件 `. 取得に失敗していれば赤でエラーを足す
fn table_title(state: &AppState, count: usize) -> Line<'static> {
    let list = state.list();
    let mut syncing: Vec<_> = state.syncing.iter().map(|n| format!("#{n}")).collect();
    syncing.sort();
    let counts = match &list.issues {
        Some(issues) => format!("issue {} 件 PR {count} 件", issues.len()),
        None => format!("PR {count} 件"),
    };
    let text = if list.loading {
        format!(" {counts} (更新中…) ")
    } else if state.tab == Tab::Mine && !syncing.is_empty() {
        format!(" {counts} ({} を同期中…) ", syncing.join(" "))
    } else {
        format!(" {counts} ")
    };
    let mut spans = vec![Span::raw(text)];
    // ヘッダは repo のパスが長いと切れるので, 件数の隣に出す
    if !list.query.is_empty() {
        spans.push(Span::raw(format!("[検索: {}] ", list.query)).magenta());
    }
    if let Some(e) = &list.error {
        spans.push(Span::raw(format!("{e} ")).red());
    }
    Line::from(spans)
}

fn my_review_cell(p: &Pr) -> Cell<'static> {
    match &p.my_review {
        Some(m) => Cell::from(m.label()).fg(my_review_color(m)),
        None => Cell::from(""),
    }
}

/// 依頼を受けてからの経過時間. 対応待ちなので yellow. レビュー済みと時刻が分からないものは空
fn requested_at_cell(p: &Pr) -> Cell<'static> {
    match p.my_review.as_ref().and_then(|m| m.requested_at) {
        Some(t) => Cell::from(ago(t)).yellow(),
        None => Cell::from(""),
    }
}

/// 依頼中と再依頼は自分の対応が要るので yellow. レビュー済みは最新のレビューの色
fn my_review_color(m: &MyReview) -> Color {
    if m.requested {
        return Color::Yellow;
    }
    match m.last {
        Some(ReviewerState::Approved) => Color::Green,
        Some(ReviewerState::ChangesRequested) => Color::Red,
        _ => DIM,
    }
}

/// stack 内の位置 `段/段数`. main に近い側が 1. stack に入っていなければ空
fn stack_cell(p: &Pr) -> Cell<'static> {
    match p.stack {
        Some(s) => Cell::from(format!("{}/{}", s.pos, s.len)).cyan(),
        None => Cell::from(""),
    }
}

/// stack の 2 段目以降は段に応じて字下げし, 親の下に積んであることが分かるようにする
fn title_cell(p: &Pr) -> Cell<'static> {
    match p.stack {
        Some(s) if s.pos > 1 => Cell::from(Line::from(vec![
            Span::raw(format!("{}└ ", "  ".repeat(s.pos - 2))).fg(DIM),
            Span::raw(p.title.clone()),
        ])),
        _ => Cell::from(p.title.clone()),
    }
}

fn state_cell(p: &Pr) -> Cell<'static> {
    if p.is_conflicting() {
        Cell::from("Conflict").red().bold()
    } else if p.is_draft {
        Cell::from("Draft").fg(DIM)
    } else {
        Cell::from("Ready").green()
    }
}

fn ci_cell(p: &Pr) -> Cell<'static> {
    let total = p.effective_checks();
    let failed = p.count_checks(CheckState::Failure);
    let pending = p.count_checks(CheckState::Pending);
    if total == 0 {
        Cell::from("-").fg(DIM)
    } else if failed > 0 {
        Cell::from(format!("✗ {failed}/{total}")).red()
    } else if pending > 0 {
        Cell::from(format!("● {pending}/{total}")).yellow()
    } else {
        Cell::from(format!("✓ {total}")).green()
    }
}

fn threads_cell(p: &Pr) -> Cell<'static> {
    if p.threads_open > 0 {
        Cell::from(p.threads_open.to_string()).yellow().bold()
    } else {
        Cell::from("0").fg(DIM)
    }
}

fn behind_cell(p: &Pr) -> Cell<'static> {
    match p.behind_main {
        None => Cell::from("-").fg(DIM),
        Some(0) => Cell::from("0").fg(DIM),
        Some(n) => Cell::from(format!("↓{n}")),
    }
}

/// 追加行 +x (green) と削除行 -y (red). 詳細欄の表示と同じ色にそろえる
fn size_cell(p: &Pr) -> Cell<'static> {
    Cell::from(Line::from(vec![
        Span::raw(format!("+{}", p.additions)).green(),
        Span::raw(" "),
        Span::raw(format!("-{}", p.deletions)).red(),
    ]))
}

/// 承認 ✓n, 変更要求 ✗n, 依頼中 ●n, コメントのみ ✎n を数で出す. Bot は reviewers に入らないので数えない.
/// 依頼中の後ろには, 依頼中のうち最も古い依頼からの経過時間を出す. 最も長く待たせている依頼を見るため.
/// 承認, 変更要求, 依頼中が居なければ「未設定」を前に出す (コメントのみでは reviewer を設定したことにならない).
/// Draft なら設定前で当然なので DIM, それ以外は対応が要るので yellow
fn reviewer_cell(p: &Pr) -> Cell<'static> {
    Cell::from(Line::from(reviewer_counts(p)))
}

fn reviewer_counts(p: &Pr) -> Vec<Span<'static>> {
    let approved = p.count_reviewers(ReviewerState::Approved);
    let changes = p.count_reviewers(ReviewerState::ChangesRequested);
    let requested = p.count_reviewers(ReviewerState::Requested);
    let commented = p.count_reviewers(ReviewerState::Commented);
    let mut spans = Vec::new();
    if approved + changes + requested == 0 {
        let span = Span::raw("未設定 ");
        spans.push(if p.is_draft {
            span.fg(DIM)
        } else {
            span.yellow()
        });
    }
    if approved > 0 {
        spans.push(Span::raw(format!("✓{approved} ")).green());
    }
    if changes > 0 {
        spans.push(Span::raw(format!("✗{changes} ")).red());
    }
    if requested > 0 {
        let wait = p
            .oldest_request()
            .map_or(String::new(), |t| format!(" {}", ago(t)));
        spans.push(Span::raw(format!("●{requested}{wait} ")).yellow());
    }
    if commented > 0 {
        spans.push(Span::raw(format!("✎{commented}")).fg(DIM));
    }
    spans
}

/// PR に紐づく最新の session の status. 2 件以上なら `×n` を付ける. session が無ければ空
fn devin_span(found: Option<(&DevinSession, usize)>) -> Span<'static> {
    match found {
        Some((s, count)) => Span::styled(devin_label(s, count), devin_style(s)),
        None => Span::raw(""),
    }
}

/// 紐づく Claude Code のセッションの件数. busy があれば `●`, 起動中があれば `◐` を前に付ける
fn claude_cell(state: &AppState, p: &Pr) -> Cell<'static> {
    match activity(&state.claude_for(p)) {
        None => Cell::from(""),
        Some((Activity::Busy, n)) => Cell::from(format!("●{n}")).yellow(),
        Some((Activity::Live, n)) => Cell::from(format!("◐{n}")).cyan(),
        Some((Activity::Stopped, n)) => Cell::from(n.to_string()).fg(DIM),
    }
}

fn local_cell(local: &LocalState, p: &Pr) -> Cell<'static> {
    let mark = if local.is_current(p) { "● " } else { "" };
    match local.sync_label(p) {
        None => Cell::from(""),
        Some(label) => {
            let cell = Cell::from(format!("{mark}{label}"));
            if label == "最新" {
                cell.cyan()
            } else {
                cell.magenta()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::devin::DevinStatus;
    use crate::domain::pr::Reviewer;
    use ratatui::style::Color;

    #[test]
    fn devin_span_label_and_color() {
        let s = DevinSession {
            status: DevinStatus::Suspended,
            ..DevinSession::fixture("devin-1", "https://github.com/o/r/pull/1")
        };
        let span = devin_span(Some((&s, 1)));
        assert_eq!(span.content, "suspended");
        assert_eq!(span.style.fg, Some(Color::Cyan));
        let span = devin_span(Some((&s, 3)));
        assert_eq!(span.content, "suspended×3");
    }

    #[test]
    fn reviewer_counts_include_commenters() {
        let reviewer = |name: &str, state| Reviewer {
            name: name.into(),
            state,
            requested_at: None,
        };
        let waiting = |name: &str, hours: i64| Reviewer {
            requested_at: Some(chrono::Utc::now() - chrono::Duration::minutes(hours * 60 + 30)),
            ..reviewer(name, ReviewerState::Requested)
        };
        let text = |p: &Pr| {
            reviewer_counts(p)
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        let mut p = Pr::fixture(1, "a", "main");
        p.reviewers = vec![
            reviewer("alice", ReviewerState::Requested),
            reviewer("bob", ReviewerState::Approved),
            reviewer("carol", ReviewerState::Commented),
            reviewer("dave", ReviewerState::Commented),
        ];
        assert_eq!(text(&p), "✓1 ●1 ✎2");
        // 依頼中が複数なら最も古い依頼からの経過時間を出す. 時刻の分からない依頼は見ない
        p.reviewers.push(waiting("erin", 3));
        p.reviewers.push(waiting("frank", 50));
        assert_eq!(text(&p), "✓1 ●3 2d ✎2");
        p.reviewers.retain(|r| r.name != "frank");
        assert_eq!(text(&p), "✓1 ●2 3h ✎2");
        p.reviewers.retain(|r| r.state == ReviewerState::Commented);
        assert_eq!(text(&p), "未設定 ✎2");
        assert_eq!(reviewer_counts(&p)[0].style.fg, Some(Color::Yellow));
    }

    #[test]
    fn my_review_cell_color() {
        let fg = |requested, last| {
            my_review_color(&MyReview {
                requested,
                last,
                via_teams: vec![],
                requested_at: None,
                assigned: false,
            })
        };
        assert_eq!(fg(true, None), Color::Yellow);
        assert_eq!(fg(true, Some(ReviewerState::Approved)), Color::Yellow);
        assert_eq!(fg(false, Some(ReviewerState::Approved)), Color::Green);
        assert_eq!(fg(false, Some(ReviewerState::ChangesRequested)), Color::Red);
        assert_eq!(fg(false, Some(ReviewerState::Commented)), DIM);
        assert_eq!(fg(false, None), DIM);
    }

    #[test]
    fn devin_span_empty_without_session() {
        assert_eq!(devin_span(None).content, "");
    }
}
