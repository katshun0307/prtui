//! 一覧の `/` の検索. 入力中の文字は今のタブの検索語に入れ, 一覧をその場で絞り込む.
//! 文字は検索語に使うので, 入力中の移動は ↑↓ か Ctrl-p / Ctrl-n で行う

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::super::event::Effect;
use super::super::state::AppState;

/// 入力を始める. 前の検索語があれば続きから打つ
pub(super) fn start(state: &mut AppState) -> Vec<Effect> {
    state.searching = true;
    vec![]
}

/// 入力中のキー. `Enter` で検索語を残して一覧の操作に戻り, `Esc` で検索語を消して戻る
pub(super) fn search_key(state: &mut AppState, key: KeyEvent) -> Vec<Effect> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let list = state.list_mut();
    match key.code {
        KeyCode::Enter => state.searching = false,
        KeyCode::Esc => {
            list.clear_query();
            state.searching = false;
        }
        KeyCode::Up => list.move_by(-1),
        KeyCode::Down => list.move_by(1),
        KeyCode::Char('p') if ctrl => list.move_by(-1),
        KeyCode::Char('n') if ctrl => list.move_by(1),
        KeyCode::Char('u') if ctrl => list.set_query(String::new()),
        // 空で消すと入力をやめる (vim の `/` と同じ)
        KeyCode::Backspace if list.query.is_empty() => state.searching = false,
        KeyCode::Backspace => {
            let mut q = list.query.clone();
            q.pop();
            list.set_query(q);
        }
        KeyCode::Char(c) if !ctrl => {
            let q = format!("{}{c}", list.query);
            list.set_query(q);
        }
        _ => {}
    }
    vec![]
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::super::handle_key;
    use super::super::test_util::{code, key, review_state, state};
    use crate::app::state::AppState;
    use crate::domain::pr::Pr;

    fn titled(n: u64, title: &str) -> Pr {
        // ブランチ名は検索語に当たらないものにする
        let mut p = Pr::fixture(n, &format!("br-{n}"), "main");
        p.title = title.into();
        p
    }

    fn numbers(s: &AppState) -> Vec<u64> {
        s.list().visible().iter().map(|p| p.number).collect()
    }

    fn typing(s: &mut AppState, text: &str) {
        for c in text.chars() {
            handle_key(s, key(c));
        }
    }

    #[test]
    fn typing_filters_and_enter_keeps_query() {
        let mut s = state(vec![
            titled(1, "fix login"),
            titled(2, "add search"),
            titled(3, "fix search"),
        ]);
        handle_key(&mut s, key('j'));
        handle_key(&mut s, key('/'));
        assert!(s.searching);
        // j や q も検索語の文字になる
        typing(&mut s, "fix");
        assert_eq!(numbers(&s), vec![1, 3]);
        assert_eq!(s.selected().map(|p| p.number), Some(1));
        handle_key(&mut s, code(KeyCode::Down));
        assert_eq!(s.selected().map(|p| p.number), Some(3));
        handle_key(&mut s, code(KeyCode::Enter));
        assert!(!s.searching);
        assert_eq!(s.mine.query, "fix");
        // 確定後は一覧の操作に戻り, 絞り込んだ中を動く
        handle_key(&mut s, key('j'));
        assert_eq!(s.selected().map(|p| p.number), Some(1));
    }

    #[test]
    fn esc_clears_query_and_keeps_selection() {
        let mut s = state(vec![titled(1, "x"), titled(2, "y"), titled(3, "y")]);
        handle_key(&mut s, key('/'));
        typing(&mut s, "y");
        handle_key(&mut s, code(KeyCode::Down));
        handle_key(&mut s, code(KeyCode::Esc));
        assert!(!s.searching);
        assert_eq!(s.mine.query, "");
        assert_eq!(numbers(&s), vec![1, 2, 3]);
        assert_eq!(s.selected().map(|p| p.number), Some(3));
    }

    #[test]
    fn esc_in_list_clears_confirmed_query() {
        let mut s = state(vec![titled(1, "x"), titled(2, "y")]);
        handle_key(&mut s, key('/'));
        typing(&mut s, "y");
        handle_key(&mut s, code(KeyCode::Enter));
        assert_eq!(numbers(&s), vec![2]);
        handle_key(&mut s, code(KeyCode::Esc));
        assert_eq!(numbers(&s), vec![1, 2]);
        assert_eq!(s.selected().map(|p| p.number), Some(2));
    }

    #[test]
    fn backspace_and_ctrl_u() {
        let mut s = state(vec![titled(1, "ab"), titled(2, "ac")]);
        handle_key(&mut s, key('/'));
        typing(&mut s, "ab");
        assert_eq!(numbers(&s), vec![1]);
        handle_key(&mut s, code(KeyCode::Backspace));
        assert_eq!(s.mine.query, "a");
        assert_eq!(numbers(&s), vec![1, 2]);
        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        handle_key(&mut s, ctrl_u);
        assert_eq!(s.mine.query, "");
        assert!(s.searching);
        // 空の検索語で消すと入力をやめる
        handle_key(&mut s, code(KeyCode::Backspace));
        assert!(!s.searching);
    }

    #[test]
    fn slash_resumes_previous_query() {
        let mut s = state(vec![titled(1, "abc"), titled(2, "abd")]);
        handle_key(&mut s, key('/'));
        typing(&mut s, "ab");
        handle_key(&mut s, code(KeyCode::Enter));
        handle_key(&mut s, key('/'));
        typing(&mut s, "d");
        assert_eq!(s.mine.query, "abd");
        assert_eq!(numbers(&s), vec![2]);
    }

    #[test]
    fn query_is_per_tab() {
        let mut s = review_state(vec![titled(1, "x"), titled(2, "y")], vec![titled(10, "x")]);
        handle_key(&mut s, key('/'));
        typing(&mut s, "y");
        handle_key(&mut s, code(KeyCode::Enter));
        handle_key(&mut s, key('2'));
        assert_eq!(numbers(&s), vec![10]);
        handle_key(&mut s, key('1'));
        assert_eq!(numbers(&s), vec![2]);
    }

    #[test]
    fn mutating_key_while_typing_is_text() {
        let mut s = state(vec![titled(1, "Draft")]);
        handle_key(&mut s, key('/'));
        assert!(handle_key(&mut s, key('D')).is_empty());
        assert!(s.confirm_op.is_none());
        assert!(handle_key(&mut s, key('q')).is_empty());
        assert_eq!(s.mine.query, "Dq");
    }
}
