use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};

use crate::app::{AppState, Screen};
use crate::domain::devin::{DevinSession, DevinStatus};
use crate::domain::label::Label;

mod chat;
mod claude;
mod copy;
mod detail;
pub mod format;
mod label;
mod merge;
mod pr_view;
mod reviewer;
mod table;

use chat::draw_chat;
use claude::{draw_claude_menu, draw_claude_picker};
use copy::draw_copy_menu;
use detail::detail_view;
use format::ago;
use label::draw_label_menu;
use merge::{MERGE_HINT, draw_merge_menu};
use pr_view::draw_pr_view;
use reviewer::draw_reviewer_menu;
use table::draw_table;

/// 配色の意味
/// - green: 問題なし (Ready, CI 成功, 承認した reviewer)
/// - red: 壊れている (Conflict, CI 失敗, 変更要求した reviewer)
/// - yellow: 自分の対応が要る (未解決スレッド, reviewer 未設定, 確認プロンプト)
///   依頼中の reviewer も yellow にする. 返事待ちで, 催促するかを自分が判断するため
///   レビュータブの「自分」列も同じ意味で, 依頼中と再依頼は yellow, 承認済は green, 変更要求は red,
///   コメント済とレビュー済は DIM
/// - cyan: ブランチ名, ローカルが最新, stack 内の位置
/// - magenta: ローカルとリモートに差分, 絞り込み中
/// - DIM: 補助情報, 0 件, Draft
///
/// Devin 列と会話ビュー
/// - status: 動いている (new / claimed / running / resuming) は yellow, 返事待ちの suspended は cyan,
///   error は red, 終わった exit と unknown は DIM. archived の session は status によらず DIM
/// - CC 列と Claude Code のセッションの選択画面も Devin に合わせ, busy は yellow, 他の起動中 (idle など) は cyan,
///   停止は DIM
/// - 発言者: Devin は magenta bold, 自分側 (user) は cyan bold. 時刻は DIM
///
/// PR ビューの本文の markdown (文字は変えずに記法ごとに色を付ける)
/// - cyan: 見出し (bold), 箇条書きの印, リンクの文字と URL (下線). 本文の構造と飛び先
/// - magenta: インラインコードとコードブロックの中
/// - yellow / green: 未完了 `[ ]` / 完了 `[x]` のタスク. 上の「対応が要る」「問題なし」と同じ意味
/// - bold: 強調と `@mention`. italic: 斜体. 取り消し線は DIM に線を引く
/// - DIM: 引用, コードブロックの囲み, リンクの `(url)`, 水平線, 表の `|`, HTML のタグ
///
/// ラベル (詳細欄と選択画面) の名前の前の ● は GitHub で設定したラベルの色をそのまま 24bit 色で出す.
/// 上の配色の意味とは別で, GitHub の画面と見比べるためのもの
///
/// `Color::DarkGray` は端末テーマによって背景色と同化するので使わない.
/// 256 色の固定値を使い, 選択行の背景とも区別が付くようにする.
pub(super) const DIM: Color = Color::Indexed(245);
pub(super) const SELECTED_BG: Color = Color::Indexed(237);
pub(super) const HEADER_FG: Color = Color::Indexed(250);

/// Devin session の status の色. 一覧, 詳細欄, 会話ビューのヘッダで共通
pub(super) fn devin_style(s: &DevinSession) -> Style {
    if s.is_archived {
        return Style::new().fg(DIM);
    }
    let fg = match s.status {
        DevinStatus::New | DevinStatus::Claimed | DevinStatus::Running | DevinStatus::Resuming => {
            Color::Yellow
        }
        DevinStatus::Suspended => Color::Cyan,
        DevinStatus::Error => Color::Red,
        DevinStatus::Exit | DevinStatus::Unknown => DIM,
    };
    Style::new().fg(fg)
}

/// ラベルの色の ●. 色が分からなければ DIM の ○
pub(super) fn label_dot(l: &Label) -> Span<'static> {
    hex_dot(&l.color)
}

/// `#rrggbb` か `rrggbb` の色の ●. Linear の issue の state にも使う. 読めなければ DIM の ○
pub(super) fn hex_dot(color: &str) -> Span<'static> {
    let l = Label {
        color: color.to_string(),
        ..Default::default()
    };
    match l.rgb() {
        Some((r, g, b)) => Span::raw("● ").fg(Color::Rgb(r, g, b)),
        None => Span::raw("○ ").fg(DIM),
    }
}

/// 一覧の上に出すポップアップの領域. 幅は最大 80 桁, 高さは枠 2 行と rows 行で画面に収める
pub(super) fn popup_area(area: Rect, rows: u16) -> Rect {
    let width = area.width.saturating_sub(4).min(80);
    let height = (rows + 2).min(area.height.saturating_sub(2)).max(5);
    let [popup] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(area);
    let [popup] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(popup);
    popup
}

/// 一番上の全画面の画面 (無ければ一覧) を描き, その上に開いたポップアップを開いた順に重ねる
pub fn draw(f: &mut Frame, state: &mut AppState) {
    let base = state.screens.iter().rposition(Screen::is_full);
    match base.map(|i| &state.screens[i]) {
        Some(Screen::Chat(_)) => draw_chat(f, state),
        Some(Screen::PrView(_)) => draw_pr_view(f, state),
        _ => draw_list(f, state),
    }
    let popups = base.map_or(0, |i| i + 1)..state.screens.len();
    for i in popups {
        match &state.screens[i] {
            Screen::Copy(items) => draw_copy_menu(f, items, f.area()),
            Screen::Labels(_) => draw_label_menu(f, state, f.area()),
            Screen::Reviewers(_) => draw_reviewer_menu(f, state, f.area()),
            Screen::Merge(_) => draw_merge_menu(f, state, f.area()),
            Screen::Claude(_) => draw_claude_menu(f, state, f.area()),
            Screen::ClaudeAttach(_) => draw_claude_picker(f, state, f.area()),
            Screen::Chat(_) | Screen::PrView(_) => {}
        }
    }
}

fn draw_list(f: &mut Frame, state: &mut AppState) {
    // タブは設定で増えるので, ヘッダとは別の行に並べて切れないようにする
    let [header, tabs, list, detail, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(10),
        Constraint::Length(1),
    ])
    .areas(f.area());

    f.render_widget(header_line(state), header);
    f.render_widget(Line::from(tab_spans(state)), tabs);
    draw_table(f, state, list);
    f.render_widget(detail_view(state), detail);
    f.render_widget(footer_line(state), footer);
}

fn header_line(state: &AppState) -> Line<'static> {
    let mut spans = vec![
        Span::raw(format!(" {} ", state.repo)).bold(),
        Span::raw(format!("{}  ", state.dir.display())).fg(DIM),
        Span::raw(format!("branch: {}  ", state.local.current_branch)).cyan(),
    ];
    let list = state.list();
    if let Some(t) = list.fetched_at {
        let label = if list.from_cache {
            format!("  取得 {} 前 (キャッシュ)", ago(t))
        } else {
            format!("  取得 {} 前", ago(t))
        };
        spans.push(Span::raw(label).fg(DIM));
    }
    if state.local.dirty {
        spans.push(Span::raw("  未コミットの変更あり").yellow());
    }
    if list.draft_only {
        spans.push(Span::raw("  [Draft のみ]").magenta());
    }
    Line::from(spans)
}

/// ` [1 自分 (n)] 2 レビュー (m) 3 <追加のタブ> (k)`. 今のタブは反転して強調し, 他は DIM
fn tab_spans(state: &AppState) -> Vec<Span<'static>> {
    let tabs = state.tabs().into_iter().enumerate().map(|(i, tab)| {
        let text = format!(
            " {} {} ({}) ",
            i + 1,
            state.tab_label(tab),
            state.list_of(tab).count()
        );
        if tab == state.tab {
            Span::raw(text).bold().reversed()
        } else {
            Span::raw(text).fg(DIM)
        }
    });
    std::iter::once(Span::raw(" ")).chain(tabs).collect()
}

fn footer_line(state: &AppState) -> Line<'static> {
    // 入力中の検索語. 打った文字を見せるため, 実行中の表示より先に出す
    if state.searching {
        return Line::from(vec![
            Span::raw(" /").cyan().bold(),
            Span::raw(state.list().query.clone()),
            Span::raw(" ").reversed(),
            Span::raw("  Enter 確定  Esc 解除  ↑↓ 移動  Ctrl-u 全部消す").fg(DIM),
        ]);
    }
    if let Some(busy) = &state.busy {
        return Line::from(Span::raw(format!(" {busy}")).yellow());
    }
    if let Some((n, base)) = &state.confirm_update {
        return Line::from(
            Span::raw(format!(
                " #{n} に {base} を merge commit で取り込んで push する? (y/N)"
            ))
            .yellow()
            .bold(),
        );
    }
    if let Some((n, branch)) = &state.confirm_force_checkout {
        return Line::from(
            Span::raw(format!(
                " #{n}: ローカルの {branch} が PR と分岐している. ローカルだけのコミットを捨てて PR の最新に合わせる? (y/N)"
            ))
            .yellow()
            .bold(),
        );
    }
    if let Some((n, _, worktree)) = &state.confirm_remove_worktree {
        return Line::from(
            Span::raw(format!(
                " #{n}: PR のブランチを worktree {} が checkout している. worktree を消してチェックアウトする? (y/N)",
                worktree.display()
            ))
            .yellow()
            .bold(),
        );
    }
    if let Some((n, op)) = state.confirm_op {
        return Line::from(
            Span::raw(format!(
                " #{n} を {}する? もう一度 {} で実行, 他のキーで取りやめ",
                op.phrase(),
                op.key()
            ))
            .yellow()
            .bold(),
        );
    }
    // 一番上のポップアップの操作の案内
    let hint = match state.top() {
        Some(Screen::Merge(_)) => Some(MERGE_HINT),
        Some(Screen::Copy(_)) => Some(" コピーする項目のキーを押す. 他のキーで閉じる"),
        Some(Screen::Labels(_)) => Some(
            " 文字で絞り込み  ↑↓ 移動  Tab 付け外しを選ぶ  Enter 反映 (選んでいなければカーソルの項目を切り替え)  Esc 閉じる",
        ),
        Some(Screen::Reviewers(_)) => Some(
            " 文字で絞り込み  ↑↓ 移動  Tab 依頼する相手を選ぶ (組はメンバー全員)  Enter 依頼 (選んでいなければカーソルの項目)  Esc 閉じる",
        ),
        Some(Screen::Claude(_)) => Some(
            " Enter 再開  n 新規  a 紐づける  xx 外す  y セッション ID をコピー  j/k 移動  Esc 閉じる",
        ),
        Some(Screen::ClaudeAttach(_)) => Some(
            " 文字で絞り込み  ↑↓ 移動  Tab 紐づけるセッションを選ぶ  Enter 紐づける (選んでいなければカーソルの項目)  Esc 戻る",
        ),
        Some(Screen::PrView(_) | Screen::Chat(_)) | None => None,
    };
    if let Some(hint) = hint {
        return Line::from(Span::raw(hint).yellow().bold());
    }
    if let Some(m) = &state.message {
        let span = Span::raw(format!(" {}", m.text));
        return Line::from(if m.is_error { span.red() } else { span.green() });
    }
    const MINE: &[(&str, &str)] = &[
        ("Enter", "checkout"),
        ("c", "コピー"),
        ("u", "main 取込"),
        ("O", "open"),
        ("DD", "draft"),
        ("XX", "close"),
        ("R", "review 依頼"),
        ("a", "ラベル"),
        ("p", "説明とコメント"),
        ("d", "diff"),
        ("o", "ブラウザ"),
        ("l", "Linear"),
        ("L", "Linear review"),
        ("v", "Devin"),
        ("C", "Claude"),
        ("t", "Draft のみ"),
        ("r", "更新"),
        ("q", "終了"),
    ];
    // 他人の PR を変える操作は出さない. 追加のタブも同じ
    const REVIEW: &[(&str, &str)] = &[
        ("Enter", "checkout"),
        ("c", "コピー"),
        ("p", "説明とコメント"),
        ("d", "diff"),
        ("o", "ブラウザ"),
        ("l", "Linear"),
        ("L", "Linear review"),
        ("v", "Devin"),
        ("V", "Devin Review"),
        ("C", "Claude"),
        ("t", "Draft のみ"),
        ("r", "更新"),
        ("q", "終了"),
    ];
    // Linear タブで PR の行を選んでいないとき (issue の行か, 空の一覧) は PR の操作は使えない
    const ISSUE: &[(&str, &str)] = &[
        ("c", "コピー"),
        ("o", "issue を開く"),
        ("t", "Draft のみ"),
        ("r", "更新"),
        ("q", "終了"),
    ];
    let keys = if state.list().issues.is_some() && state.selected().is_none() {
        ISSUE.to_vec()
    } else if state.tab.is_readonly() {
        REVIEW.to_vec()
    } else {
        MINE.to_vec()
    };
    // 数字キーは 9 までのタブにしか届かない
    let tab_key = format!("Tab/1-{}", state.tabs().len().min(9));
    // 一覧の中を動くキーは, 幅が足りず後ろが切れても見えるよう先頭に置く
    let head = [("j/k", "移動"), (tab_key.as_str(), "タブ"), ("/", "検索")];
    // 設定が無ければエラーになるだけのキーは出さない. `L` と `V` は設定が要らないので残す
    let configured = |key: &str| match key {
        "l" => state.local.linear_workspace.is_some(),
        "v" => state.local.devin.is_some(),
        _ => true,
    };
    let mut spans = vec![Span::raw(" ")];
    for &(key, label) in head.iter().chain(&keys).filter(|(k, _)| configured(k)) {
        spans.push(Span::raw(key.to_string()).cyan());
        spans.push(Span::raw(format!(" {label}  ")).fg(DIM));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::{DateTime, Duration, Utc};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;

    use super::*;
    use crate::app::Tab;
    use crate::app::{
        ClaudeMenu, ClaudePicker, LabelMenu, MergeMenu, PrPage, PrView, ReviewerMenu,
    };
    use crate::domain::claude::{ClaudeSession, LiveSession};
    use crate::domain::conversation::{Comment, Conversation, Entry, Verdict};
    use crate::domain::copy::copy_items;
    use crate::domain::devin::DevinConfig;
    use crate::domain::diff::Diff;
    use crate::domain::issue::{Issue, IssueState, LinearConfig, link_prs};
    use crate::domain::label::Label;
    use crate::domain::local::{LocalState, ReviewerSet, TabQuery};
    use crate::domain::merge::{MergeMethod, MergeSettings};
    use crate::domain::op::PrOp;
    use crate::domain::pr::{Check, CheckState, MyReview, Pr, Reviewer, ReviewerState, Stack};

    fn session(status: DevinStatus, is_archived: bool) -> DevinSession {
        DevinSession {
            status,
            is_archived,
            ..DevinSession::fixture("devin-1", "https://github.com/o/r/pull/1")
        }
    }

    #[test]
    fn devin_style_by_status() {
        let fg = |status| devin_style(&session(status, false)).fg;
        assert_eq!(fg(DevinStatus::New), Some(Color::Yellow));
        assert_eq!(fg(DevinStatus::Claimed), Some(Color::Yellow));
        assert_eq!(fg(DevinStatus::Running), Some(Color::Yellow));
        assert_eq!(fg(DevinStatus::Resuming), Some(Color::Yellow));
        assert_eq!(fg(DevinStatus::Suspended), Some(Color::Cyan));
        assert_eq!(fg(DevinStatus::Error), Some(Color::Red));
        assert_eq!(fg(DevinStatus::Exit), Some(DIM));
        assert_eq!(fg(DevinStatus::Unknown), Some(DIM));
    }

    #[test]
    fn archived_is_dim() {
        let s = session(DevinStatus::Error, true);
        assert_eq!(devin_style(&s).fg, Some(DIM));
    }

    /// `ago` は今の時刻から測るので, 単位の区切りから半端にずらして表示が動かないようにする
    fn days_ago(d: i64) -> DateTime<Utc> {
        Utc::now() - Duration::days(d) - Duration::hours(1)
    }

    fn hours_ago(h: i64) -> DateTime<Utc> {
        Utc::now() - Duration::hours(h) - Duration::minutes(20)
    }

    fn check(name: &str, state: CheckState) -> Check {
        Check {
            name: name.into(),
            state,
        }
    }

    fn reviewer(name: &str, state: ReviewerState) -> Reviewer {
        Reviewer {
            name: name.into(),
            state,
            requested_at: None,
        }
    }

    fn pr(number: u64, head: &str, base: &str, title: &str) -> Pr {
        Pr {
            title: title.into(),
            url: format!("https://github.com/o/r/pull/{number}"),
            author: "katshun".into(),
            head_ref_oid: format!("oid-{number}"),
            updated_at: days_ago(2),
            mergeable: "MERGEABLE".into(),
            additions: 10 * number,
            deletions: number,
            changed_files: 3,
            behind_main: Some(0),
            ..Pr::fixture(number, head, base)
        }
    }

    /// feat-a は PR と同じ oid (最新) で checkout 中, feat-b は違う oid (差分あり)
    fn local() -> LocalState {
        LocalState {
            current_branch: "feat-a".into(),
            dirty: true,
            branches: [
                ("feat-a".to_string(), "oid-1".to_string()),
                ("feat-b".to_string(), "old".to_string()),
            ]
            .into(),
            reviewers: vec!["alice".into(), "bob".into()],
            reviewer_sets: vec![ReviewerSet {
                name: "backend".into(),
                members: vec!["alice".into(), "carol".into(), "erin".into()],
            }],
            tabs: vec![TabQuery {
                name: "マージ予定".into(),
                query: "label:merge".into(),
            }],
            linear_workspace: Some("acme".into()),
            devin: Some(DevinConfig {
                token: "t".into(),
                org: "org-1".into(),
            }),
            linear: None,
            linear_tabs: vec![],
            approve_body: None,
            editor: None,
        }
    }

    /// 自分タブ. stack の 2 段, Draft, Conflict, reviewer 未設定を並べる
    fn mine_prs() -> Vec<Pr> {
        let mut a = pr(1, "feat-a", "main", "ABC-1 土台を足す");
        a.stack = Some(Stack { pos: 1, len: 2 });
        a.checks = vec![
            check("build", CheckState::Success),
            check("lint", CheckState::Success),
            check("deploy", CheckState::Skipped),
        ];
        a.reviewers = vec![
            reviewer("alice", ReviewerState::Approved),
            reviewer("bob", ReviewerState::Commented),
        ];
        a.labels = vec![
            label("feature", "a2eeef", ""),
            label("good first issue", "7057ff", ""),
        ];
        a.updated_at = hours_ago(3);

        let mut b = pr(2, "feat-b", "feat-a", "土台の上に画面を足す");
        b.stack = Some(Stack { pos: 2, len: 2 });
        b.is_draft = true;
        b.checks = vec![
            check("build", CheckState::Success),
            check("test", CheckState::Pending),
        ];
        b.threads_open = 2;
        b.threads_total = 3;
        b.behind_main = None;

        let mut c = pr(3, "fix-c", "main", "壊れたテストを直す");
        c.mergeable = "CONFLICTING".into();
        c.checks = vec![
            check("build", CheckState::Failure),
            check("lint", CheckState::Success),
            check("test", CheckState::Failure),
        ];
        c.reviewers = vec![
            reviewer("carol", ReviewerState::ChangesRequested),
            Reviewer {
                requested_at: Some(days_ago(3)),
                ..reviewer("dave", ReviewerState::Requested)
            },
        ];
        c.behind_main = Some(5);
        c.threads_total = 1;

        let mut d = pr(4, "chore-d", "main", "依存を上げる");
        d.assignees = vec!["katshun".into(), "erin".into()];
        d.updated_at = days_ago(10);
        vec![a, b, c, d]
    }

    fn my_review(requested: bool, last: Option<ReviewerState>) -> Option<MyReview> {
        Some(MyReview {
            requested,
            last,
            via_teams: vec![],
            requested_at: None,
            assigned: false,
        })
    }

    /// レビュータブ. 依頼中, チーム経由の再依頼, レビュー済みの各状態を並べる
    fn review_prs() -> Vec<Pr> {
        let mut a = pr(11, "feat-x", "main", "依頼された PR");
        a.author = "alice".into();
        a.my_review = my_review(true, None);
        a.my_review.as_mut().unwrap().requested_at = Some(days_ago(3));
        a.reviewers = vec![reviewer("katshun", ReviewerState::Requested)];

        let mut b = pr(12, "feat-y", "main", "チーム経由で再依頼された PR");
        b.author = "bob".into();
        b.my_review = my_review(true, Some(ReviewerState::Commented));
        let m = b.my_review.as_mut().unwrap();
        m.requested_at = Some(hours_ago(5));
        m.via_teams = vec!["backend".into()];
        b.reviewers = vec![
            reviewer("backend", ReviewerState::Requested),
            reviewer("katshun", ReviewerState::Commented),
        ];

        let mut c = pr(13, "feat-a", "main", "承認した PR");
        c.author = "carol".into();
        c.my_review = my_review(false, Some(ReviewerState::Approved));
        c.reviewers = vec![reviewer("katshun", ReviewerState::Approved)];

        let mut d = pr(14, "feat-z", "main", "変更を求めた PR");
        d.author = "dave".into();
        d.my_review = my_review(false, Some(ReviewerState::ChangesRequested));

        let mut e = pr(15, "feat-w", "main", "コメントした PR");
        e.author = "erin".into();
        e.my_review = my_review(false, Some(ReviewerState::Commented));

        let mut f = pr(16, "feat-v", "main", "dismiss された PR");
        f.author = "frank".into();
        f.my_review = my_review(false, None);
        vec![a, b, c, d, e, f]
    }

    /// 追加のタブ. assignee が 0 人, 1 人, 3 人の PR を並べる
    fn custom_prs() -> Vec<Pr> {
        let mut a = pr(21, "feat-a", "main", "誰にも割り当てていない PR");
        a.author = "alice".into();
        a.reviewers = vec![reviewer("bob", ReviewerState::Approved)];
        let mut b = pr(22, "feat-q", "main", "1 人に割り当てた PR");
        b.assignees = vec!["bob".into()];
        b.behind_main = Some(12);
        let mut c = pr(23, "feat-r", "main", "3 人に割り当てた PR");
        c.author = "carol".into();
        c.assignees = vec!["carol".into(), "dave".into(), "erin".into()];
        vec![a, b, c]
    }

    /// #1 に running, #2 に exit と suspended の 2 件, #12 に archived の error
    fn sessions() -> Vec<DevinSession> {
        let running = DevinSession::fixture("devin-1", "https://github.com/o/r/pull/1");
        let mut old = DevinSession::fixture("devin-2", "https://github.com/o/r/pull/2");
        old.status = DevinStatus::Exit;
        let mut new = DevinSession::fixture("devin-3", "https://github.com/o/r/pull/2");
        new.status = DevinStatus::Suspended;
        new.updated_at = days_ago(1);
        let mut archived = DevinSession::fixture("devin-4", "https://github.com/o/r/pull/12");
        archived.status = DevinStatus::Error;
        archived.is_archived = true;
        vec![running, old, new, archived]
    }

    /// 全タブを取得済みにした状態. 自分タブはキャッシュから読んだまま
    fn state() -> AppState {
        let fetched_at = Utc::now() - Duration::minutes(5) - Duration::seconds(20);
        let mut s = AppState::new(PathBuf::from("/src/r"), "o/r".into(), local());
        s.mine.replace(mine_prs());
        s.mine.fetched_at = Some(fetched_at);
        s.mine.from_cache = true;
        s.review.replace(review_prs());
        s.review.fetched_at = Some(fetched_at);
        s.custom[0].list.replace(custom_prs());
        s.devin_sessions = sessions();
        s
    }

    /// Linear タブを 1 つ足し, issue 3 件を取得済みにした状態. ENG-1 に自分タブの #1 と, その上に積んだ #2 が紐づく
    fn linear_state() -> AppState {
        let mut local = local();
        local.linear = Some(LinearConfig { token: "t".into() });
        local.linear_tabs = vec![TabQuery {
            name: "自分の issue".into(),
            query: "assignee:me is:open".into(),
        }];
        let mut s = AppState::new(PathBuf::from("/src/r"), "o/r".into(), local);
        s.mine.replace(mine_prs());
        let url = |n| format!("https://github.com/o/r/pull/{n}");
        let mut eng1 = Issue {
            priority: 2,
            priority_label: "High".into(),
            assignee: Some("alice".into()),
            branch_name: "eng-1-土台".into(),
            labels: vec![Label {
                name: "Feature".into(),
                color: "#bb87fc".into(),
                ..Default::default()
            }],
            updated_at: days_ago(0) - Duration::hours(3),
            ..Issue::fixture("ENG-1", &[&url(1), &url(2), &url(99)])
        };
        eng1.title = "土台と画面を作る".into();
        let mut eng2 = Issue {
            priority: 1,
            priority_label: "Urgent".into(),
            project: Some("Q4".into()),
            updated_at: days_ago(1),
            ..Issue::fixture("ENG-12", &[])
        };
        eng2.state = IssueState {
            name: "Todo".into(),
            kind: "unstarted".into(),
            color: "#e2e2e2".into(),
        };
        eng2.title = "まだ PR の無い issue".into();
        let mut issues = vec![eng1, eng2];
        let prs: Vec<Pr> = mine_prs().into_iter().filter(|p| p.number <= 2).collect();
        link_prs(&mut issues, &prs, "o/r");
        s.linear[0].list.replace_issues(issues, prs);
        s.linear[0].list.fetched_at =
            Some(Utc::now() - Duration::minutes(1) - Duration::seconds(20));
        s.tab = Tab::Linear(0);
        s
    }

    fn terminal(state: &mut AppState) -> Terminal<TestBackend> {
        let mut term = Terminal::new(TestBackend::new(160, 30)).unwrap();
        term.draw(|f| draw(f, state)).unwrap();
        term
    }

    /// 1 行のセルを左から (x, セル) で返す. 全角文字が覆う右隣のセルは飛ばす
    fn cells(term: &Terminal<TestBackend>, y: u16) -> Vec<(u16, &Cell)> {
        let buf = term.backend().buffer();
        let mut out = Vec::new();
        let mut skip = 0;
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            if skip == 0 {
                out.push((x, cell));
            }
            skip = std::cmp::max(skip, Span::raw(cell.symbol()).width()).saturating_sub(1);
        }
        out
    }

    /// 画面を行ごとの文字列にする
    fn screen(term: &Terminal<TestBackend>) -> String {
        let mut out = String::new();
        for y in 0..term.backend().buffer().area.height {
            let line: String = cells(term, y).iter().map(|(_, c)| c.symbol()).collect();
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }

    /// 同じ style が続くセルを 1 つにまとめ, 既定でない style の範囲を `y x "文字" style` で並べる
    fn styles(term: &Terminal<TestBackend>) -> String {
        let mut out = String::new();
        for y in 0..term.backend().buffer().area.height {
            let mut runs: Vec<(u16, Style, String)> = Vec::new();
            for (x, c) in cells(term, y) {
                match runs.last_mut() {
                    Some((_, style, text)) if *style == c.style() => text.push_str(c.symbol()),
                    _ => runs.push((x, c.style(), c.symbol().to_string())),
                }
            }
            for (x, style, text) in runs {
                if style.fg == Some(Color::Reset)
                    && style.bg == Some(Color::Reset)
                    && style.add_modifier.is_empty()
                {
                    continue;
                }
                let mut attrs = Vec::new();
                if style.fg != Some(Color::Reset) {
                    attrs.push(format!("fg={:?}", style.fg.unwrap()));
                }
                if style.bg != Some(Color::Reset) {
                    attrs.push(format!("bg={:?}", style.bg.unwrap()));
                }
                if !style.add_modifier.is_empty() {
                    attrs.push(format!("{:?}", style.add_modifier));
                }
                out.push_str(&format!("{y:>2} {x:>3} {text:?} {}\n", attrs.join(" ")));
            }
        }
        out
    }

    fn footer(state: &mut AppState) -> String {
        screen(&terminal(state)).lines().last().unwrap().to_string()
    }

    #[test]
    fn mine_tab() {
        let mut s = state();
        s.syncing.insert(2);
        s.mine.table.select(Some(2));
        let term = terminal(&mut s);
        insta::assert_snapshot!(screen(&term));
        insta::assert_snapshot!("mine_tab_styles", styles(&term));
    }

    #[test]
    fn mine_tab_draft_only() {
        let mut s = state();
        s.mine.draft_only = true;
        s.mine.from_cache = false;
        s.local.dirty = false;
        insta::assert_snapshot!(screen(&terminal(&mut s)));
    }

    /// 検索語は一覧のタイトルに, 入力中はフッターにも出す
    #[test]
    fn mine_tab_search() {
        let mut s = state();
        s.mine.from_cache = false;
        s.local.dirty = false;
        s.mine.set_query("土台".into());
        let mut out = screen(&terminal(&mut s));
        s.searching = true;
        out.push_str("\n--- 入力中\n");
        out.push_str(&screen(&terminal(&mut s)));
        insta::assert_snapshot!(out);
    }

    #[test]
    fn review_tab() {
        let mut s = state();
        s.tab = Tab::Review;
        s.review.table.select(Some(1));
        let term = terminal(&mut s);
        insta::assert_snapshot!(screen(&term));
        insta::assert_snapshot!("review_tab_styles", styles(&term));
    }

    #[test]
    fn custom_tab() {
        let mut s = state();
        s.tab = Tab::Custom(0);
        s.custom[0].list.table.select(Some(2));
        s.custom[0].list.error = Some("取得失敗: HTTP 502".into());
        let term = terminal(&mut s);
        insta::assert_snapshot!(screen(&term));
        insta::assert_snapshot!("custom_tab_styles", styles(&term));
    }

    #[test]
    fn linear_tab() {
        let mut s = linear_state();
        let term = terminal(&mut s);
        insta::assert_snapshot!(screen(&term));
        insta::assert_snapshot!("linear_tab_styles", styles(&term));
    }

    /// PR の行を選ぶと詳細欄とフッターが PR のものになる
    #[test]
    fn linear_tab_pr_row() {
        let mut s = linear_state();
        s.linear[0].list.table.select(Some(2));
        insta::assert_snapshot!(screen(&terminal(&mut s)));
    }

    #[test]
    fn empty_and_loading() {
        let mut s = state();
        s.tab = Tab::Custom(0);
        s.custom[0].list.replace(vec![]);
        s.custom[0].list.loading = true;
        insta::assert_snapshot!(screen(&terminal(&mut s)));
    }

    /// 一覧のフッターには M を出さない. マージは PR ビューでだけ受ける
    #[test]
    fn list_footer_has_no_merge() {
        let mut s = state();
        assert!(!footer(&mut s).contains("M マージ"));
        s.tab = Tab::Review;
        s.review.table.select(Some(0));
        s.review.prs[0].my_review.as_mut().unwrap().assigned = true;
        assert!(!footer(&mut s).contains("M マージ"));
    }

    /// フッターは優先度の低いものから順に足して, 上書きされることも見る
    #[test]
    fn footer_messages() {
        let mut s = state();
        let mut lines = vec![footer(&mut s)];
        s.tab = Tab::Review;
        lines.push(footer(&mut s));
        s.tab = Tab::Mine;
        s.info("#1 をチェックアウトした".into());
        lines.push(footer(&mut s));
        s.error("チェックアウト失敗: 未コミットの変更がある".into());
        lines.push(footer(&mut s));
        s.push(ReviewerMenu::new(1));
        lines.push(footer(&mut s));
        s.push(LabelMenu::new(1, vec![]));
        lines.push(footer(&mut s));
        s.push(vec![]);
        lines.push(footer(&mut s));
        s.push(MergeMenu {
            number: 1,
            head_oid: "oid-1".into(),
        });
        lines.push(footer(&mut s));
        s.confirm_op = Some((3, PrOp::Close));
        lines.push(footer(&mut s));
        s.confirm_remove_worktree = Some((2, false, "/r/.claude/worktrees/pr-2".into()));
        lines.push(footer(&mut s));
        s.confirm_force_checkout = Some((2, "feat-b".into()));
        lines.push(footer(&mut s));
        s.confirm_update = Some((1, "main".into()));
        lines.push(footer(&mut s));
        s.busy = Some("#1 に main を取り込み中…".into());
        lines.push(footer(&mut s));
        insta::assert_snapshot!(lines.join("\n"));
    }

    fn label(name: &str, color: &str, description: &str) -> Label {
        Label {
            name: name.into(),
            color: color.into(),
            description: description.into(),
        }
    }

    /// #1 は feature が付いている. feature を外して docs を足すところ
    #[test]
    fn label_menu() {
        let mut s = state();
        s.repo_labels = vec![
            label("feature", "a2eeef", "新機能"),
            label("bug", "d73a4a", "壊れている"),
            label("docs", "0075ca", ""),
            label("good first issue", "7057ff", "最初の 1 件に"),
        ];
        let mut menu = LabelMenu::new(1, vec!["feature".into()]);
        menu.chosen = vec!["docs".into()];
        menu.list.select(Some(2));
        s.push(menu);
        let term = terminal(&mut s);
        insta::assert_snapshot!(screen(&term));
        let styles = styles(&term);
        // ポップアップは 12 行目から下, 41 桁目から右. 一覧の行の style は他の snapshot で見ている
        let at = |l: &str, r: std::ops::Range<usize>| l[r].trim().parse::<u16>().unwrap_or(0);
        let popup: Vec<&str> = styles
            .lines()
            .filter(|l| at(l, 0..2) >= 12 && at(l, 3..6) >= 41)
            .collect();
        insta::assert_snapshot!("label_menu_styles", popup.join("\n"));
    }

    /// #1 は alice が承認, bob がコメントのみ, dave が依頼中. 組 backend の carol と, bob を選んだところ
    #[test]
    fn reviewer_menu() {
        let mut s = state();
        s.mine.prs[0]
            .reviewers
            .push(reviewer("dave", ReviewerState::Requested));
        let mut menu = ReviewerMenu::new(1);
        menu.chosen = vec!["carol".into(), "bob".into()];
        menu.list.select(Some(2));
        s.push(menu);
        let term = terminal(&mut s);
        insta::assert_snapshot!(screen(&term));
        let styles = styles(&term);
        let at = |l: &str, r: std::ops::Range<usize>| l[r].trim().parse::<u16>().unwrap_or(0);
        let popup: Vec<&str> = styles
            .lines()
            .filter(|l| at(l, 0..2) >= 12 && at(l, 3..6) >= 41)
            .collect();
        insta::assert_snapshot!("reviewer_menu_styles", popup.join("\n"));
    }

    #[test]
    fn reviewer_menu_no_match() {
        let mut s = state();
        let mut menu = ReviewerMenu::new(1);
        menu.query = "zz".into();
        s.push(menu);
        insta::assert_snapshot!(screen(&terminal(&mut s)));
    }

    /// 詳細欄のラベルの前にラベルの色の ● を出す. 色の無いラベルは DIM の ○
    #[test]
    fn detail_label_dots() {
        let mut s = state();
        s.mine.prs[0].labels.push(label("only-on-pr", "", ""));
        let styles = styles(&terminal(&mut s));
        let dots: Vec<&str> = styles
            .lines()
            .filter(|l| l.starts_with("22 ") && (l.contains('●') || l.contains('○')))
            .collect();
        insta::assert_snapshot!(dots.join("\n"), @r#"
        22  48 "● " fg=Rgb(162, 238, 239)
        22  59 "● " fg=Rgb(112, 87, 255)
        22  79 "○ " fg=Indexed(245)
        "#);
    }

    #[test]
    fn label_menu_loading_and_error() {
        let mut s = state();
        s.labels_loading = true;
        let mut menu = LabelMenu::new(1, vec![]);
        menu.query = "zz".into();
        menu.error = Some("ラベル一覧の取得失敗: HTTP 502".into());
        s.push(menu);
        insta::assert_snapshot!(screen(&terminal(&mut s)));
    }

    /// Devin と Linear の設定が無ければ, 空になるだけの Devin 列とエラーになるだけのキーを出さない
    #[test]
    fn without_devin_and_linear() {
        let mut s = state();
        s.local.devin = None;
        s.local.linear_workspace = None;
        let mut out = screen(&terminal(&mut s));
        s.tab = Tab::Review;
        out.push_str(&footer(&mut s));
        insta::assert_snapshot!(out);
    }

    /// #1 には busy のセッション (worktree) と停止中のセッション (pr-link) が, #2 には idle のセッションが紐づく.
    /// 一覧の CC 列と, #1 の選択画面を出す
    fn claude_state() -> AppState {
        let mut s = state();
        let session = |id: &str, at, branch: &str, cwd: &str| {
            let mut c = ClaudeSession::fixture(id, 0);
            c.updated_at = at;
            c.cwd = PathBuf::from(cwd);
            c.branches.insert(branch.into());
            c
        };
        let mut busy = session(
            "busy-1",
            hours_ago(1),
            "feat-a",
            "/src/r/.claude/worktrees/pr-1",
        );
        busy.title = Some("review コメント対応".into());
        busy.last_prompt = Some("指摘を直して push して".into());
        let mut linked = session("link-1", days_ago(3), "other", "/src/r");
        linked
            .pr_urls
            .insert("https://github.com/o/r/pull/1".into());
        linked.last_prompt = Some("PR を作って".into());
        let idle = session("idle-2", hours_ago(2), "feat-b", "/src/r");
        s.claude.sessions = vec![linked, busy, idle];
        let live = |id: &str, status: &str| LiveSession {
            pid: 100,
            session_id: id.into(),
            cwd: PathBuf::from("/src/r"),
            status: status.into(),
        };
        s.claude.live = vec![live("busy-1", "busy"), live("idle-2", "idle")];
        s
    }

    #[test]
    fn claude_menu() {
        let mut s = claude_state();
        let pr1 = s.pr(1).unwrap().clone();
        s.push(ClaudeMenu::new(&pr1));
        let term = terminal(&mut s);
        insta::assert_snapshot!(screen(&term));
    }

    #[test]
    fn claude_column_styles() {
        let mut s = claude_state();
        let term = terminal(&mut s);
        let col: Vec<String> = styles(&term)
            .lines()
            .filter(|l| l.contains('●') || l.contains('◐'))
            .map(String::from)
            .collect();
        insta::assert_snapshot!(col.join("\n"));
    }

    /// #1 の選択画面で手動で紐づけたセッションと `x` の確認を出し, その上に紐づけるセッションの選択画面を開く.
    /// idle-2 を Tab で選んだ状態
    #[test]
    fn claude_picker() {
        let mut s = claude_state();
        s.claude
            .links
            .link("https://github.com/o/r/pull/1", "idle-2", Utc::now());
        let pr1 = s.pr(1).unwrap().clone();
        let mut menu = ClaudeMenu::new(&pr1);
        menu.confirm_unlink = Some("idle-2".into());
        s.push(menu);
        let mut out = screen(&terminal(&mut s));
        s.claude.links = Default::default();
        let mut picker = ClaudePicker::new(s.claude_menu().unwrap());
        picker.chosen = vec!["idle-2".into()];
        s.push(picker);
        out.push_str(&screen(&terminal(&mut s)));
        insta::assert_snapshot!(out);
    }

    /// 紐づくセッションが無い PR では案内を出す
    #[test]
    fn claude_menu_empty() {
        let mut s = claude_state();
        let pr = s.pr(3).unwrap().clone();
        s.push(ClaudeMenu::new(&pr));
        insta::assert_snapshot!(screen(&terminal(&mut s)));
    }

    /// #2 は stack の 2 段目で base が feat-a. 既定の方法は squash
    #[test]
    fn merge_menu() {
        let mut s = state();
        s.merge_settings = Some(MergeSettings::new(
            MergeMethod::ALL.to_vec(),
            Some(MergeMethod::Squash),
        ));
        s.push(MergeMenu {
            number: 2,
            head_oid: "oid-2".into(),
        });
        let term = terminal(&mut s);
        insta::assert_snapshot!(screen(&term));
        let styles = styles(&term);
        let at = |l: &str, r: std::ops::Range<usize>| l[r].trim().parse::<u16>().unwrap_or(0);
        let popup: Vec<&str> = styles
            .lines()
            .filter(|l| (8..22).contains(&at(l, 0..2)) && (40..120).contains(&at(l, 3..6)))
            .collect();
        insta::assert_snapshot!("merge_menu_styles", popup.join("\n"));
    }

    /// PR ビューのフッターの M は自分がマージしてよい PR (自分タブか, レビュータブで assignee) のときだけ出す.
    /// 確認画面を開いたら PR ビューのフッターに操作の案内を出す
    #[test]
    fn pr_view_merge_key() {
        let mut s = state();
        let other = s.review.prs[0].clone();
        s.push(PrView::new(&other));
        assert!(!footer(&mut s).contains("M マージ"));
        s.review.prs[0].my_review.as_mut().unwrap().assigned = true;
        assert!(footer(&mut s).contains("M マージ"));
        s.pop();

        let mine = s.mine.prs[0].clone();
        s.push(PrView::new(&mine));
        assert!(footer(&mut s).contains("M マージ"));
        s.push(MergeMenu {
            number: mine.number,
            head_oid: mine.head_ref_oid.clone(),
        });
        assert_eq!(footer(&mut s).trim_end(), MERGE_HINT);
        s.pop();
        s.busy = Some("#1 を squash でマージしている…".into());
        assert_eq!(footer(&mut s).trim_end(), " #1 を squash でマージしている…");
    }

    /// 承認済みで CI も通っていれば注意点は出さない. 方法は取得中
    #[test]
    fn merge_menu_ready_and_loading() {
        let mut s = state();
        s.push(MergeMenu {
            number: 1,
            head_oid: "oid-1".into(),
        });
        insta::assert_snapshot!(screen(&terminal(&mut s)));
    }

    #[test]
    fn copy_menu() {
        let mut s = state();
        s.push(copy_items(s.selected().unwrap(), Some("acme")));
        insta::assert_snapshot!(screen(&terminal(&mut s)));
    }

    fn comment(author: &str, at: DateTime<Utc>, body: &str) -> Comment {
        Comment {
            author: author.into(),
            created_at: at,
            body: body.into(),
        }
    }

    /// 説明, コメント, 承認, 変更要求, 未解決と outdated で解決済みのスレッドを並べる
    fn conversation() -> Conversation {
        Conversation::new(
            "katshun".into(),
            days_ago(3),
            "<!-- テンプレート -->\n## 概要\n- [x] `Foo` を **足す**\n\n```rust\n# not heading\n```\n> 引用"
                .into(),
            vec![
                Entry::Comment(comment("bob", days_ago(2), "見ます")),
                Entry::Thread {
                    id: "T_a".into(),
                    path: "src/a.rs".into(),
                    line: Some(12),
                    resolved: false,
                    outdated: false,
                    comments: vec![
                        comment("alice", hours_ago(20), "ここは?"),
                        comment("katshun", hours_ago(19), "直す"),
                    ],
                },
                Entry::Review {
                    verdict: Verdict::ChangesRequested,
                    comment: comment("alice", hours_ago(18), "直して"),
                },
                Entry::Thread {
                    id: "T_b".into(),
                    path: "src/b.rs".into(),
                    line: Some(3),
                    resolved: true,
                    outdated: true,
                    comments: vec![comment("carol", hours_ago(10), "古い")],
                },
                Entry::Review {
                    verdict: Verdict::Approved,
                    comment: comment("carol", hours_ago(2), ""),
                },
            ],
            3,
        )
    }

    #[test]
    fn pr_view() {
        let mut s = state();
        let mut p = Pr::fixture(1, "feature/base", "main");
        p.title = "ABC-1 土台を足す".into();
        p.author = "katshun".into();
        let mut view = PrView::new(&p);
        view.conversation = Some(conversation());
        view.fetching = false;
        s.push(view);
        let term = terminal(&mut s);
        insta::assert_snapshot!(screen(&term));
        insta::assert_snapshot!("pr_view_styles", styles(&term));
        let v = s.pr_view().unwrap();
        // 2 行のヘッダの下の 27 行の欄に 28 行なので, 最後の 1 行はスクロールで出す
        assert_eq!((v.viewport_height, v.max_scroll), (27, 1));
        // スレッドの見出しの位置
        assert_eq!(v.thread_rows, vec![14, 23]);
        let rows = screen(&term);
        let rows: Vec<&str> = rows.lines().collect();
        assert!(rows[2 + 14].starts_with("── src/a.rs:12"));
        assert!(rows[2 + 23].starts_with("── src/b.rs:3"));
    }

    #[test]
    fn pr_view_selected_thread() {
        let mut s = state();
        let mut view = PrView::new(&Pr::fixture(1, "feature/base", "main"));
        view.conversation = Some(conversation());
        view.fetching = false;
        view.thread = Some("T_b".into());
        s.push(view);
        let term = terminal(&mut s);
        let row = 2 + s.pr_view().unwrap().thread_rows[1] as u16;
        // 選んだスレッドの見出しだけ背景を付ける
        let bg = |y: u16| term.backend().buffer()[(0, y)].style().bg;
        assert_eq!(bg(row), Some(SELECTED_BG));
        let other = 2 + s.pr_view().unwrap().thread_rows[0] as u16;
        assert_eq!(bg(other), Some(Color::Reset));
    }

    #[test]
    fn pr_view_diff() {
        let mut s = state();
        let mut p = Pr::fixture(1, "feature/base", "main");
        p.title = "ABC-1 土台を足す".into();
        p.author = "katshun".into();
        let mut view = PrView::new(&p);
        view.fetching = false;
        view.page = PrPage::Diff;
        let long = "x".repeat(200);
        view.diff.diff = Some(Diff::parse(&format!(
            "diff --git a/src/a.rs b/src/a.rs\n\
             index 1..2 100644\n\
             --- a/src/a.rs\n\
             +++ b/src/a.rs\n\
             @@ -1,3 +1,3 @@ fn main() {{\n\
             \tlet a = 1;\n\
             -let b = 2;\n\
             +let b = 3; // {long}\n\
             \\ No newline at end of file\n\
             diff --git a/new.txt b/new.txt\n\
             new file mode 100644\n\
             --- /dev/null\n\
             +++ b/new.txt\n\
             @@ -0,0 +1 @@\n\
             +hello\n\
             diff --git a/old.rs b/new.rs\n\
             similarity index 90%\n\
             rename from old.rs\n\
             rename to new.rs\n\
             diff --git a/img.png b/img.png\n\
             Binary files a/img.png and b/img.png differ\n"
        )));
        s.push(view);
        let term = terminal(&mut s);
        insta::assert_snapshot!(screen(&term));
        insta::assert_snapshot!("pr_view_diff_styles", styles(&term));
        let v = &s.pr_view().unwrap().diff;
        assert_eq!(v.max_scroll, 0);
        // 一番長い行 (+let b = 3; // x…) が 215 桁で, 欄の幅が 160
        assert_eq!(v.max_x, 55);

        // 横に送っても見出しは動かない
        s.pr_view_mut().unwrap().diff.x = 10;
        let rows = screen(&terminal(&mut s));
        let rows: Vec<&str> = rows.lines().collect();
        assert!(rows[2].starts_with("── src/a.rs  +1 -1 "));
        assert_eq!(rows[6], "; // ".to_string() + &"x".repeat(155));
    }

    #[test]
    fn pr_view_diff_empty() {
        let mut s = state();
        let mut view = PrView::new(&Pr::fixture(1, "feature/base", "main"));
        view.page = PrPage::Diff;
        view.diff.fetching = true;
        s.push(view);
        assert_eq!(screen(&terminal(&mut s)).lines().nth(2), Some("取得中…"));
        let v = s.pr_view_mut().unwrap();
        v.diff.fetching = false;
        v.diff.diff = Some(Diff::default());
        assert_eq!(screen(&terminal(&mut s)).lines().nth(2), Some("差分なし"));
    }

    #[test]
    fn pr_view_loading_and_error() {
        let mut s = state();
        let mut p = Pr::fixture(1, "feature/base", "main");
        p.title = "ABC-1 土台を足す".into();
        p.author = "katshun".into();
        p.is_draft = true;
        s.push(PrView::new(&p));
        let rows = screen(&terminal(&mut s));
        let rows: Vec<&str> = rows.lines().collect();
        // 件数は取得してから出す
        assert_eq!(rows[0].trim_end(), " #1  ABC-1 土台を足す  Draft");
        assert_eq!(rows[1].trim_end(), " katshun  feature/base → main");
        assert_eq!(rows[2], "取得中…");

        let v = s.pr_view_mut().unwrap();
        v.fetching = false;
        v.error = Some("取得失敗: boom".into());
        assert_eq!(footer(&mut s), " 取得失敗: boom");
    }
}
