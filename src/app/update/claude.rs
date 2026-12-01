//! `C` で開く Claude Code のセッションの選択画面

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::event::Effect;
use crate::app::state::{AppState, ClaudeMenu, Screen};
use crate::domain::claude::ClaudeSession;

/// 選択中の PR のセッションの選択画面を開く. どのタブでも開ける.
/// 開くたびにセッションを読み直す. 外で始めたセッションも出すため
pub fn open_claude(state: &mut AppState) -> Vec<Effect> {
    let Some(menu) = state.selected().map(ClaudeMenu::new) else {
        return vec![];
    };
    state.push(menu);
    let mut effects = scan(state);
    effects.extend(fetch_live(state, None));
    effects
}

/// 読んでいる最中なら何もしない
pub fn scan(state: &mut AppState) -> Vec<Effect> {
    if state.claude.scanning {
        return vec![];
    }
    state.claude.scanning = true;
    vec![Effect::ScanClaude]
}

/// 起動中のセッションを読み直す. now があれば読みに出した時刻を記録する
pub fn fetch_live(state: &mut AppState, now: Option<std::time::Instant>) -> Vec<Effect> {
    if state.claude.live_loading {
        return vec![];
    }
    state.claude.live_loading = true;
    if now.is_some() {
        state.claude.last_live = now;
    }
    vec![Effect::FetchClaudeLive]
}

/// 外部コマンドから戻った後. 選択画面から再開したセッションの記録と状態が変わっているので読み直す
pub fn resumed(state: &mut AppState) -> Vec<Effect> {
    if !matches!(state.top(), Some(Screen::Claude(_))) {
        return vec![];
    }
    let mut effects = scan(state);
    effects.extend(fetch_live(state, None));
    effects
}

pub fn claude_key(state: &mut AppState, key: KeyEvent) -> Vec<Effect> {
    let len = state.claude_choices().len();
    let Some(menu) = state.claude_menu_mut() else {
        return vec![];
    };
    menu.error = None;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            state.pop_claude_menu();
        }
        KeyCode::Char('j') | KeyCode::Down => move_by(menu, len, 1),
        KeyCode::Char('n') if ctrl => move_by(menu, len, 1),
        KeyCode::Char('k') | KeyCode::Up => move_by(menu, len, -1),
        KeyCode::Char('p') if ctrl => move_by(menu, len, -1),
        KeyCode::Enter => return resume(state),
        KeyCode::Char('y') => {
            if let Some(s) = chosen(state) {
                return vec![Effect::Copy(s.id.clone())];
            }
        }
        _ => {}
    }
    vec![]
}

/// 端を越えたら反対の端に回る
fn move_by(menu: &mut ClaudeMenu, len: usize, delta: isize) {
    if len == 0 {
        return;
    }
    let cur = menu.list.selected().unwrap_or(0) as isize;
    menu.list
        .select(Some((cur + delta).rem_euclid(len as isize) as usize));
}

fn chosen(state: &AppState) -> Option<&ClaudeSession> {
    let i = state.claude_menu()?.list.selected()?;
    state.claude_choices().get(i).map(|l| l.session)
}

/// 選んだセッションを, セッションを始めた dir で再開する. jsonl はその dir に対応する場所にあるため.
/// 起動中のセッションは再開しない. 2 つのプロセスが同じ jsonl に書くのを避けるため
fn resume(state: &mut AppState) -> Vec<Effect> {
    let Some(i) = state.claude_menu().and_then(|m| m.list.selected()) else {
        return vec![];
    };
    let (cmd, dir, running) = {
        let choices = state.claude_choices();
        let Some(l) = choices.get(i) else {
            return vec![];
        };
        (
            vec!["claude".into(), "--resume".into(), l.session.id.clone()],
            l.session.cwd.clone(),
            l.live.map(|l| l.pid),
        )
    };
    if let Some(pid) = running {
        if let Some(m) = state.claude_menu_mut() {
            m.error = Some(format!("pid {pid} で起動中なので再開しない"));
        }
        return vec![];
    }
    vec![Effect::SuspendIn { cmd, dir }]
}

/// 選択画面のカーソルを, 読み直して減ったセッションの数に合わせる
pub fn clamp(state: &mut AppState) {
    let len = state.claude_choices().len();
    if let Some(m) = state.claude_menu_mut() {
        let cur = m.list.selected().unwrap_or(0);
        m.list.select(Some(cur.min(len.saturating_sub(1))));
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use pretty_assertions::assert_eq;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::super::test_util::{key, pr, state};
    use super::*;
    use crate::app::event::Event;
    use crate::app::update::{handle_event, handle_key};
    use crate::domain::claude::LiveSession;

    fn session(id: &str, minute: u32, branch: &str, cwd: &str) -> ClaudeSession {
        let mut s = ClaudeSession::fixture(id, minute);
        s.branches.insert(branch.into());
        s.cwd = cwd.into();
        s
    }

    fn opened() -> AppState {
        let mut s = state(vec![pr(1)]);
        s.claude.sessions = vec![
            session("old", 1, "b1", "/tmp"),
            session("new", 2, "b1", "/tmp/.claude/worktrees/pr-1"),
            session("other", 3, "b2", "/tmp"),
        ];
        assert_eq!(
            handle_key(
                &mut s,
                KeyEvent::new(KeyCode::Char('C'), KeyModifiers::SHIFT)
            ),
            vec![Effect::ScanClaude, Effect::FetchClaudeLive]
        );
        s
    }

    #[test]
    fn open_scans_and_lists_linked_sessions() {
        let s = opened();
        assert!(s.claude.scanning && s.claude.live_loading);
        let ids: Vec<&str> = s
            .claude_choices()
            .iter()
            .map(|l| l.session.id.as_str())
            .collect();
        assert_eq!(ids, ["new", "old"]);
    }

    #[test]
    fn enter_resumes_in_session_cwd() {
        let mut s = opened();
        assert_eq!(
            handle_key(&mut s, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            vec![Effect::SuspendIn {
                cmd: vec!["claude".into(), "--resume".into(), "new".into()],
                dir: PathBuf::from("/tmp/.claude/worktrees/pr-1"),
            }]
        );
        // 戻ったら読み直す. 前の読み込みが終わっていれば出す
        let sessions = s.claude.sessions.clone();
        handle_event(&mut s, Event::ClaudeScanned(Ok(sessions)));
        handle_event(&mut s, Event::ClaudeLive(Ok(vec![])));
        assert_eq!(
            resumed(&mut s),
            vec![Effect::ScanClaude, Effect::FetchClaudeLive]
        );
    }

    #[test]
    fn running_session_is_not_resumed() {
        let mut s = opened();
        handle_event(
            &mut s,
            Event::ClaudeLive(Ok(vec![LiveSession {
                pid: 42,
                session_id: "old".into(),
                cwd: "/tmp".into(),
                status: "idle".into(),
            }])),
        );
        // 起動中が先に並ぶ
        assert_eq!(s.claude_choices()[0].session.id, "old");
        assert!(handle_key(&mut s, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)).is_empty());
        assert_eq!(
            s.claude_menu().unwrap().error.as_deref(),
            Some("pid 42 で起動中なので再開しない")
        );
    }

    #[test]
    fn move_copy_and_close() {
        let mut s = opened();
        handle_key(&mut s, key('j'));
        assert_eq!(
            handle_key(&mut s, key('y')),
            vec![Effect::Copy("old".into())]
        );
        handle_key(&mut s, key('j'));
        assert_eq!(s.claude_menu().unwrap().list.selected(), Some(0));
        handle_key(&mut s, key('q'));
        assert!(s.claude_menu().is_none());
        assert!(resumed(&mut s).is_empty());
    }

    #[test]
    fn scanned_shrinks_cursor() {
        let mut s = opened();
        handle_key(&mut s, key('j'));
        handle_event(
            &mut s,
            Event::ClaudeScanned(Ok(vec![session("new", 2, "b1", "/tmp")])),
        );
        assert!(!s.claude.scanning);
        assert_eq!(s.claude_menu().unwrap().list.selected(), Some(0));
    }

    /// 一覧に無い起動中のセッションが repo にあれば読み直す. repo の外は見ない
    #[test]
    fn unknown_live_session_triggers_scan() {
        let mut s = opened();
        let sessions = s.claude.sessions.clone();
        handle_event(&mut s, Event::ClaudeScanned(Ok(sessions)));
        let live = |id: &str, cwd: &str| LiveSession {
            pid: 1,
            session_id: id.into(),
            cwd: cwd.into(),
            status: "busy".into(),
        };
        assert!(
            handle_event(&mut s, Event::ClaudeLive(Ok(vec![live("x", "/elsewhere")]))).is_empty()
        );
        assert_eq!(
            handle_event(&mut s, Event::ClaudeLive(Ok(vec![live("x", "/tmp/sub")]))),
            vec![Effect::ScanClaude]
        );
    }
}
