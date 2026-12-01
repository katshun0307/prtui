use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph};

use super::format::ago;
use super::{DIM, SELECTED_BG, popup_area};
use crate::app::AppState;
use crate::domain::claude::{Linked, place};

/// 一覧の上に出す Claude Code のセッションの選択画面. 1 行に状態, 更新, 根拠, 名前, 再開する場所を並べ,
/// 下にカーソルのセッションの最後の入力とブランチを出す
pub(super) fn draw_claude_menu(f: &mut Frame, state: &mut AppState, area: Rect) {
    let Some(menu) = state.claude_menu() else {
        return;
    };
    let choices = state.claude_choices();
    let items: Vec<ListItem> = choices.iter().map(|l| item(l, state)).collect();
    let mut detail = vec![];
    match menu.list.selected().and_then(|i| choices.get(i)) {
        Some(l) => {
            let s = l.session;
            detail.push(Line::from(vec![
                Span::raw(" 最後の入力 ").fg(DIM),
                Span::raw(s.last_prompt.clone().unwrap_or_default()),
            ]));
            let branches: Vec<&str> = s.branches.iter().map(String::as_str).collect();
            detail.push(Line::from(vec![
                Span::raw(" branch ").fg(DIM),
                Span::raw(branches.join(" ")).cyan(),
            ]));
        }
        None => {
            let text = if state.claude.scanning {
                " セッションを読み込み中…"
            } else {
                " 紐づくセッションが無い. PR を作ったか PR のブランチで作業したセッションが出る"
            };
            detail.push(Line::from(Span::raw(text).fg(DIM)));
        }
    }
    if let Some(e) = &menu.error {
        detail.push(Line::from(Span::raw(format!(" {e}")).red()));
    }
    let number = menu.pr.number;
    if state.claude.preparing.contains(&number) {
        detail.push(Line::from(
            Span::raw(format!(" #{number} のセッションの場所を用意中…")).fg(DIM),
        ));
    }
    if menu.confirm_unlink.is_some() {
        detail.push(Line::from(
            Span::raw(format!(" もう一度 x で #{number} から外す"))
                .yellow()
                .bold(),
        ));
    }
    let title = format!(" Claude #{number} {} ", menu.title);
    let header = Line::from(Span::raw("  状態  更新 根拠    名前").fg(DIM));
    // 一覧と詳細の境目は詳細の欄の上の罫線にする
    let popup = popup_area(area, (1 + items.len() + 1 + detail.len()) as u16);
    let block = Block::bordered().title(title);
    let inner = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    let [head_area, list_area, detail_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1 + detail.len() as u16),
    ])
    .areas(inner);
    f.render_widget(header, head_area);
    f.render_widget(
        Paragraph::new(detail).block(
            Block::new()
                .borders(Borders::TOP)
                .border_style(Style::new().fg(DIM)),
        ),
        detail_area,
    );
    let Some(menu) = state.claude_menu_mut() else {
        return;
    };
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(Style::new().bg(SELECTED_BG))
            .highlight_symbol(Span::raw("▶ ").cyan().bold()),
        list_area,
        &mut menu.list,
    );
}

/// `a` で開く, PR に紐づけるセッションの選択画面. 1 行目が絞り込みの入力, その下に紐づいていないセッションを
/// 更新の新しい順に並べる. Tab で選んだセッションは `[+]` (green) にする
pub(super) fn draw_claude_picker(f: &mut Frame, state: &mut AppState, area: Rect) {
    let choices = state.claude_attach_choices();
    let Some(picker) = state.claude_picker() else {
        return;
    };
    let items: Vec<ListItem> = choices
        .iter()
        .map(|s| {
            let mark = if picker.chosen.contains(&s.id) {
                Span::raw("[+] ").green().bold()
            } else {
                Span::raw("[ ] ").fg(DIM)
            };
            ListItem::new(Line::from(vec![
                mark,
                Span::raw(format!("{:>4} ", ago(s.updated_at))).fg(DIM),
                Span::raw(s.label().to_string()),
                Span::raw(format!("  {}", place(&s.cwd, &state.dir))).fg(DIM),
            ]))
        })
        .collect();
    let empty = items.is_empty();
    let popup = popup_area(area, (items.len().max(1) + 1) as u16);
    let block = Block::bordered().title(format!(" #{} に紐づけるセッション ", picker.pr.number));
    let inner = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    let [input, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
    f.render_widget(
        Line::from(vec![
            Span::raw(" > ").cyan().bold(),
            Span::raw(picker.query.clone()),
            Span::raw("▏").cyan(),
        ]),
        input,
    );
    if empty {
        f.render_widget(Span::raw(" 該当するセッションが無い").fg(DIM), list);
        return;
    }
    let Some(picker) = state.claude_picker_mut() else {
        return;
    };
    f.render_stateful_widget(
        List::new(items).highlight_style(Style::new().bg(SELECTED_BG)),
        list,
        &mut picker.list,
    );
}

/// 状態は busy を yellow, 他の起動中を cyan, 停止を DIM の `-` にする. 一覧の CC 列と同じ意味
fn item(l: &Linked, state: &AppState) -> ListItem<'static> {
    let status = match l.live {
        Some(live) if live.is_busy() => Span::raw(format!("{:<6}", live.status)).yellow(),
        Some(live) => Span::raw(format!("{:<6}", live.status)).cyan(),
        None => Span::raw(format!("{:<6}", "-")).fg(DIM),
    };
    ListItem::new(Line::from(vec![
        status,
        Span::raw(format!("{:>4} ", ago(l.session.updated_at))).fg(DIM),
        Span::raw(pad(l.source.label(), 8)).fg(DIM),
        Span::raw(l.session.label().to_string()),
        Span::raw(format!("  {}", place(&l.session.cwd, &state.dir))).fg(DIM),
    ]))
}

/// 全角文字を含む文字列を表示幅で左寄せにする. `format!` の幅は文字数で数えるため
fn pad(s: &str, width: usize) -> String {
    let w = Span::raw(s).width();
    format!("{s}{}", " ".repeat(width.saturating_sub(w)))
}
