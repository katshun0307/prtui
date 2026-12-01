//! `C` で開く Claude Code のセッションの選択画面

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::event::Effect;
use std::path::PathBuf;

use chrono::Utc;

use super::picker::{self, advance};
use crate::app::state::{AppState, ClaudeMenu, ClaudePicker, Screen};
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
    // `x` の確認は次のキーで消す. 2 回目の `x` なら外す
    let confirm = menu.confirm_unlink.take();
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
        KeyCode::Char('a') => {
            if links_writable(state) {
                let picker = ClaudePicker::new(state.claude_menu().expect("開いている"));
                state.push(picker);
            }
        }
        KeyCode::Char('x') => return unlink(state, confirm),
        KeyCode::Char('n') if !ctrl => return prepare(state),
        _ => {}
    }
    vec![]
}

/// 新しいセッションを始める. PR の head をメイン checkout で checkout 中ならメイン checkout で,
/// そうでなければ PR の worktree で始める. 複数の PR のセッションを並べて動かしても作業ツリーを取り合わないため.
/// worktree の用意はスレッドで行い, 結果の `Event::ClaudePrepared` で紐づけてから Claude Code を起動する
fn prepare(state: &mut AppState) -> Vec<Effect> {
    if !links_writable(state) {
        return vec![];
    }
    let current = state.local.current_branch.clone();
    let Some(menu) = state.claude_menu_mut() else {
        return vec![];
    };
    if menu.preparing {
        return vec![];
    }
    menu.preparing = true;
    vec![Effect::PrepareClaude {
        number: menu.number,
        in_main: menu.head == current,
    }]
}

/// 新しいセッションの dir と ID が用意できた. 選択画面を閉じていれば起動しない (他の操作に移ったため)
pub fn prepared(
    state: &mut AppState,
    number: u64,
    res: anyhow::Result<(PathBuf, String)>,
) -> Vec<Effect> {
    let Some(menu) = state.claude_menu_mut().filter(|m| m.number == number) else {
        if let Ok((dir, _)) = res {
            state.info(format!(
                "#{number} のセッションの場所を用意した: {}",
                dir.display()
            ));
        }
        return vec![];
    };
    menu.preparing = false;
    let (dir, id) = match res {
        Ok(v) => v,
        Err(e) => {
            menu.error = Some(format!("{e:#}"));
            return vec![];
        }
    };
    let name = format!("#{number} {}", menu.title).trim_end().to_string();
    let url = menu.url.clone();
    state.claude.links.link(&url, &id, Utc::now());
    vec![
        Effect::SaveClaudeLinks,
        Effect::SuspendIn {
            cmd: vec![
                "claude".into(),
                "--session-id".into(),
                id,
                "-n".into(),
                name,
            ],
            dir,
        },
    ]
}

/// 紐づけのファイルが読めなかったときは, 空で上書きしないよう変更を止めてエラーを出す
fn links_writable(state: &mut AppState) -> bool {
    let Some(e) = state.claude.links_error.clone() else {
        return true;
    };
    if let Some(m) = state.claude_menu_mut() {
        m.error = Some(e);
    }
    false
}

/// 1 回目はカーソルのセッションを覚えて確認を出し, 同じセッションで 2 回目なら外す.
/// 手動の紐づけを消し, 推定 (PR, branch) でも出ないよう除外に入れる
fn unlink(state: &mut AppState, confirm: Option<String>) -> Vec<Effect> {
    let Some(id) = chosen(state).map(|s| s.id.clone()) else {
        return vec![];
    };
    if !links_writable(state) {
        return vec![];
    }
    let Some(menu) = state.claude_menu_mut() else {
        return vec![];
    };
    if confirm.as_deref() != Some(id.as_str()) {
        menu.confirm_unlink = Some(id);
        return vec![];
    }
    let url = menu.url.clone();
    state.claude.links.unlink(&url, &id);
    clamp(state);
    vec![Effect::SaveClaudeLinks]
}

/// 紐づけるセッションの選択画面のキー. 文字は絞り込みに使う
pub fn picker_key(state: &mut AppState, key: KeyEvent) -> Vec<Effect> {
    let choices: Vec<String> = state
        .claude_attach_choices()
        .iter()
        .map(|s| s.id.clone())
        .collect();
    let Some(picker) = state.claude_picker_mut() else {
        return vec![];
    };
    match key.code {
        KeyCode::Esc => {
            state.pop_claude_picker();
        }
        KeyCode::Tab => {
            let cur = picker.list.selected().unwrap_or(0);
            if let Some(id) = choices.get(cur) {
                if let Some(i) = picker.chosen.iter().position(|c| c == id) {
                    picker.chosen.remove(i);
                } else {
                    picker.chosen.push(id.clone());
                }
                advance(&mut picker.list, choices.len());
            }
        }
        KeyCode::Enter => return attach(state, &choices),
        _ => {
            picker::picker_key(&mut picker.query, &mut picker.list, choices.len(), key);
        }
    }
    vec![]
}

/// Tab で選んだセッションを紐づける. 何も選んでいなければカーソルのセッション. 閉じて下の選択画面に戻る
fn attach(state: &mut AppState, choices: &[String]) -> Vec<Effect> {
    let Some(picker) = state.pop_claude_picker() else {
        return vec![];
    };
    let ids = if picker.chosen.is_empty() {
        picker
            .list
            .selected()
            .and_then(|i| choices.get(i))
            .cloned()
            .into_iter()
            .collect()
    } else {
        picker.chosen
    };
    if ids.is_empty() {
        return vec![];
    }
    let now = Utc::now();
    for id in &ids {
        state.claude.links.link(&picker.url, id, now);
    }
    clamp(state);
    vec![Effect::SaveClaudeLinks]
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

/// 2 つの選択画面のカーソルを, 読み直しや紐づけの変更で減ったセッションの数に合わせる
pub fn clamp(state: &mut AppState) {
    let len = state.claude_choices().len();
    if let Some(m) = state.claude_menu_mut() {
        picker::clamp(&mut m.list, len);
    }
    let len = state.claude_attach_choices().len();
    if let Some(p) = state.claude_picker_mut() {
        picker::clamp(&mut p.list, len);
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

    fn press(s: &mut AppState, code: KeyCode) -> Vec<Effect> {
        handle_key(s, KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn linked_ids(s: &AppState) -> Vec<(String, &'static str)> {
        s.claude_choices()
            .iter()
            .map(|l| (l.session.id.clone(), l.source.label()))
            .collect()
    }

    /// `x` は 2 回で外す. 推定の紐づけも除外に入れて出さなくなる. 他のキーを挟むと取りやめる
    #[test]
    fn unlink_needs_two_presses() {
        let mut s = opened();
        assert!(handle_key(&mut s, key('x')).is_empty());
        assert_eq!(
            s.claude_menu().unwrap().confirm_unlink.as_deref(),
            Some("new")
        );
        handle_key(&mut s, key('j'));
        assert!(s.claude_menu().unwrap().confirm_unlink.is_none());
        handle_key(&mut s, key('k'));

        handle_key(&mut s, key('x'));
        assert_eq!(handle_key(&mut s, key('x')), vec![Effect::SaveClaudeLinks]);
        assert_eq!(linked_ids(&s), [("old".to_string(), "branch")]);
        assert!(s.claude.links.is_excluded("", "new"));
    }

    /// `a` で紐づいていないセッションを選んで紐づける. 何も選ばなければカーソルの項目
    #[test]
    fn attach_from_picker() {
        let mut s = opened();
        handle_key(&mut s, key('a'));
        assert!(s.claude_picker().is_some());
        let choices = |s: &AppState| -> Vec<String> {
            s.claude_attach_choices()
                .iter()
                .map(|c| c.id.clone())
                .collect()
        };
        assert_eq!(choices(&s), ["other"]);
        // 文字は絞り込みに使う
        handle_key(&mut s, key('z'));
        assert!(choices(&s).is_empty());
        press(&mut s, KeyCode::Backspace);
        assert_eq!(press(&mut s, KeyCode::Enter), vec![Effect::SaveClaudeLinks]);
        assert!(s.claude_picker().is_none());
        assert!(s.claude_menu().is_some());
        assert_eq!(
            linked_ids(&s),
            [
                ("other".to_string(), "手動"),
                ("new".to_string(), "branch"),
                ("old".to_string(), "branch")
            ]
        );
        // 手動の紐づけは x で外せる
        handle_key(&mut s, key('x'));
        handle_key(&mut s, key('x'));
        assert_eq!(linked_ids(&s).len(), 2);
    }

    #[test]
    fn picker_tab_chooses_many_and_esc_returns() {
        let mut s = opened();
        s.claude.sessions.push(session("more", 4, "b3", "/tmp"));
        handle_key(&mut s, key('a'));
        press(&mut s, KeyCode::Tab);
        press(&mut s, KeyCode::Tab);
        assert_eq!(s.claude_picker().unwrap().chosen, ["more", "other"]);
        press(&mut s, KeyCode::Enter);
        assert_eq!(linked_ids(&s).len(), 4);

        handle_key(&mut s, key('a'));
        assert!(s.claude_attach_choices().is_empty());
        assert!(press(&mut s, KeyCode::Enter).is_empty());
        handle_key(&mut s, key('a'));
        press(&mut s, KeyCode::Esc);
        assert!(s.claude_picker().is_none() && s.claude_menu().is_some());
    }

    /// 紐づけのファイルが読めなかったときは, 上書きしないよう a と x を止める
    #[test]
    fn broken_links_file_blocks_changes() {
        let mut s = opened();
        s.claude.links_error = Some("壊れている".into());
        handle_key(&mut s, key('a'));
        assert!(s.claude_picker().is_none());
        assert_eq!(
            s.claude_menu().unwrap().error.as_deref(),
            Some("壊れている")
        );
        handle_key(&mut s, key('x'));
        assert!(handle_key(&mut s, key('x')).is_empty());
        assert_eq!(linked_ids(&s).len(), 2);
    }

    /// `n` は PR の head を checkout 中でなければ worktree を用意し, 用意できたら紐づけてから起動する
    #[test]
    fn new_session_in_worktree() {
        let mut s = opened();
        assert_eq!(
            handle_key(&mut s, key('n')),
            vec![Effect::PrepareClaude {
                number: 1,
                in_main: false
            }]
        );
        // 用意している間は出し直さない
        assert!(handle_key(&mut s, key('n')).is_empty());
        let dir = PathBuf::from("/tmp/.claude/worktrees/pr-1");
        assert_eq!(
            handle_event(
                &mut s,
                Event::ClaudePrepared {
                    number: 1,
                    res: Ok((dir.clone(), "new-id".into())),
                }
            ),
            vec![
                Effect::SaveClaudeLinks,
                Effect::SuspendIn {
                    cmd: vec![
                        "claude".into(),
                        "--session-id".into(),
                        "new-id".into(),
                        "-n".into(),
                        "#1".into()
                    ],
                    dir,
                }
            ]
        );
        assert!(!s.claude_menu().unwrap().preparing);
        assert!(s.claude.links.is_linked("", "new-id"));
    }

    #[test]
    fn new_session_in_main_when_checked_out() {
        let mut s = opened();
        s.local.current_branch = "b1".into();
        assert_eq!(
            handle_key(&mut s, key('n')),
            vec![Effect::PrepareClaude {
                number: 1,
                in_main: true
            }]
        );
    }

    #[test]
    fn new_session_failure_and_closed_menu() {
        let mut s = opened();
        handle_key(&mut s, key('n'));
        let effects = handle_event(
            &mut s,
            Event::ClaudePrepared {
                number: 1,
                res: Err(anyhow::anyhow!("already used by worktree")),
            },
        );
        assert!(effects.is_empty());
        let menu = s.claude_menu().unwrap();
        assert!(!menu.preparing);
        assert_eq!(menu.error.as_deref(), Some("already used by worktree"));

        // 閉じた後に届いたら起動せず, 用意した場所だけ知らせる
        handle_key(&mut s, key('n'));
        handle_key(&mut s, key('q'));
        let effects = handle_event(
            &mut s,
            Event::ClaudePrepared {
                number: 1,
                res: Ok(("/tmp/w".into(), "id".into())),
            },
        );
        assert!(effects.is_empty());
        assert!(!s.claude.links.is_linked("", "id"));
        assert_eq!(
            s.message.as_ref().unwrap().text,
            "#1 のセッションの場所を用意した: /tmp/w"
        );
    }
}
