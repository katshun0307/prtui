use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, Paragraph};

use super::format::ago;
use super::{DIM, SELECTED_BG, popup_area};
use crate::app::AppState;
use crate::domain::claude::{Linked, place};

/// 一覧の上に出す Claude Code のセッションの選択画面. 1 行に状態, 更新, 根拠, 名前, 再開する場所を並べ,
/// 下にカーソルのセッションの最後の入力とブランチを出す
pub(super) fn draw_claude_menu(f: &mut Frame, state: &mut AppState, area: Rect) {
    let choices = state.claude_choices();
    let items: Vec<ListItem> = choices.iter().map(|l| item(l, state)).collect();
    let mut detail = vec![Line::from(
        Span::raw("─".repeat(area.width as usize)).fg(DIM),
    )];
    let Some(menu) = state.claude_menu() else {
        return;
    };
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
    let title = format!(" Claude #{} {} ", menu.number, menu.title);
    let header = Line::from(Span::raw("  状態  更新 根拠    名前").fg(DIM));
    let popup = popup_area(area, (1 + items.len() + detail.len()) as u16);
    let block = Block::bordered().title(title);
    let inner = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    let [head_area, list_area, detail_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(detail.len() as u16),
    ])
    .areas(inner);
    f.render_widget(header, head_area);
    f.render_widget(Paragraph::new(detail), detail_area);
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
        Span::raw(format!("{:<7} ", l.source.label())).fg(DIM),
        Span::raw(l.session.label().to_string()),
        Span::raw(format!("  {}", place(&l.session.cwd, &state.dir))).fg(DIM),
    ]))
}
