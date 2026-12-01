//! `C` で開く Claude Code のセッションの選択画面と, その上で `a` で開く紐づけるセッションの選択画面

use std::path::PathBuf;
use std::time::Instant;

use chrono::Utc;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::picker::{self, advance, move_cursor};
use crate::app::event::Effect;
use crate::app::state::{AppState, ClaudeMenu, ClaudePicker, Screen};
use crate::domain::claude::{ClaudeSession, LinkOp};

/// 選択中の PR のセッションの選択画面を開く. どのタブでも開ける.
/// 開くたびにセッションを読み直す. 外で始めたセッションも出すため
pub fn open_claude(state: &mut AppState) -> Vec<Effect> {
    let Some(menu) = state.selected().map(ClaudeMenu::new) else {
        return vec![];
    };
    state.push(menu);
    let mut effects = scan(state);
    effects.extend(fetch_live(state));
    effects
}

/// 読んでいる最中なら, 終わってからもう一度読む. 途中で jsonl が変わっているかもしれないため
pub fn scan(state: &mut AppState) -> Vec<Effect> {
    if state.claude.scanning {
        state.claude.rescan = true;
        return vec![];
    }
    state.claude.scanning = true;
    vec![Effect::ScanClaude]
}

/// 起動中のセッションを読み直す. 読んでいる最中なら何もしない
pub fn fetch_live(state: &mut AppState) -> Vec<Effect> {
    if state.claude.live_loading {
        return vec![];
    }
    state.claude.live_loading = true;
    vec![Effect::FetchClaudeLive]
}

/// `CLAUDE_POLL` ごとに起動中のセッションを読み直す
pub fn poll_live(state: &mut AppState, now: Instant) -> Vec<Effect> {
    let effects = fetch_live(state);
    if !effects.is_empty() {
        state.claude.last_live = Some(now);
    }
    effects
}

/// 外部コマンドから戻った後か, 外部コマンドを始められなかったとき. error は始められなかった理由か,
/// 終了状態を取れなかった理由. 選択画面から始めていれば, 選択画面にエラーを出し,
/// セッションの記録と状態が変わっているので読み直す. そうでなければフッターにエラーを出す
pub fn after_suspend(state: &mut AppState, error: Option<String>) -> Vec<Effect> {
    let Some(Screen::Claude(menu)) = state.screens.last_mut() else {
        if let Some(e) = error {
            state.error(e);
        }
        return vec![];
    };
    menu.error = error;
    let mut effects = scan(state);
    effects.extend(fetch_live(state));
    effects
}

pub fn claude_key(state: &mut AppState, key: KeyEvent) -> Vec<Effect> {
    let len = state.claude_choices().len();
    let preparing = state.claude.preparing.clone();
    let Some(menu) = state.claude_menu_mut() else {
        return vec![];
    };
    // `x` の確認は次のキーで消す. 2 回目の `x` なら外す
    let confirm = menu.confirm_unlink.take();
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if let KeyCode::Esc | KeyCode::Char('q') = key.code {
        state.pop_claude_menu();
        return vec![];
    }
    // 場所の用意が終わると Claude Code を起動するので, その間は他の操作を受けない
    if preparing.contains(&menu.pr.number) {
        return vec![];
    }
    menu.error = None;
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => move_cursor(&mut menu.list, len, 1),
        KeyCode::Char('n') if ctrl => move_cursor(&mut menu.list, len, 1),
        KeyCode::Char('k') | KeyCode::Up => move_cursor(&mut menu.list, len, -1),
        KeyCode::Char('p') if ctrl => move_cursor(&mut menu.list, len, -1),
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
        KeyCode::Char('n') => return prepare(state),
        _ => {}
    }
    vec![]
}

/// 新しいセッションを始める. 場所 (メイン checkout か PR の worktree) の用意はスレッドで行い,
/// 結果の `Event::ClaudePrepared` で紐づけてから Claude Code を起動する
fn prepare(state: &mut AppState) -> Vec<Effect> {
    if !links_writable(state) {
        return vec![];
    }
    let Some(pr) = state.claude_menu().map(|m| m.pr.clone()) else {
        return vec![];
    };
    state.claude.preparing.insert(pr.number);
    vec![Effect::PrepareClaude(pr)]
}

/// 新しいセッションの dir と ID が用意できた. その PR の選択画面が一番上に無ければ起動しない
/// (閉じたか, 他の画面を開いて別の操作に移ったため)
pub fn prepared(
    state: &mut AppState,
    number: u64,
    res: anyhow::Result<(PathBuf, String)>,
) -> Vec<Effect> {
    state.claude.preparing.remove(&number);
    let Some(Screen::Claude(menu)) = state
        .screens
        .last_mut()
        .filter(|s| matches!(s, Screen::Claude(m) if m.pr.number == number))
    else {
        match res {
            Ok((dir, _)) => state.info(format!(
                "#{number} のセッションの場所を用意した: {}",
                dir.display()
            )),
            Err(e) => state.error(format!("#{number} のセッションの場所を用意できない: {e:#}")),
        }
        return vec![];
    };
    let (dir, id) = match res {
        Ok(v) => v,
        Err(e) => {
            menu.error = Some(format!("{e:#}"));
            return vec![];
        }
    };
    let name = format!("#{number} {}", menu.title).trim_end().to_string();
    let op = LinkOp::Link {
        pr: menu.pr.url.clone(),
        session: id.clone(),
        at: Utc::now(),
    };
    state.claude.links.apply(&op);
    vec![
        Effect::ChangeClaudeLinks(vec![op]),
        Effect::Suspend {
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

/// 紐づけのファイルが読めなかったときは, 上書きしないよう変更を止めてエラーを出す
fn links_writable(state: &mut AppState) -> bool {
    let Some(e) = state.claude.links_error.clone() else {
        return true;
    };
    if let Some(m) = state.claude_menu_mut() {
        m.error = Some(e);
    }
    false
}

/// 紐づけを変える. 手元に当ててから, ファイルを読み直して当てる Effect を返す
fn change_links(state: &mut AppState, ops: Vec<LinkOp>) -> Vec<Effect> {
    keep_cursor(state, |s| {
        for op in &ops {
            s.claude.links.apply(op);
        }
    });
    vec![Effect::ChangeClaudeLinks(ops)]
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
    let op = LinkOp::Unlink {
        pr: menu.pr.url.clone(),
        session: id,
    };
    change_links(state, vec![op])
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
    let ids: Vec<String> = if picker.chosen.is_empty() {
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
    let at = Utc::now();
    let ops = ids
        .into_iter()
        .map(|session| LinkOp::Link {
            pr: picker.pr.url.clone(),
            session,
            at,
        })
        .collect();
    change_links(state, ops)
}

fn chosen(state: &AppState) -> Option<&ClaudeSession> {
    let i = state.claude_menu()?.list.selected()?;
    state.claude_choices().get(i).map(|l| l.session)
}

/// 選んだセッションを, jsonl の場所に対応する dir で再開する.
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
    vec![Effect::Suspend { cmd, dir }]
}

/// セッション一覧や紐づけを f で変えても, 2 つの選択画面で同じセッションを選んだままにする.
/// 起動中の状態が変わると並びが変わるので, 位置のままだと別のセッションに `Enter` や `x` が当たるため.
/// 選んでいたセッションが消えたら, 位置を数に収める
pub fn keep_cursor(state: &mut AppState, f: impl FnOnce(&mut AppState)) {
    let menu_id = chosen(state).map(|s| s.id.clone());
    let picker_id = state.claude_picker().and_then(|p| {
        let i = p.list.selected()?;
        state.claude_attach_choices().get(i).map(|s| s.id.clone())
    });
    f(state);
    let ids: Vec<String> = state
        .claude_choices()
        .iter()
        .map(|l| l.session.id.clone())
        .collect();
    if let Some(m) = state.claude_menu_mut() {
        restore(&mut m.list, &ids, menu_id);
    }
    let ids: Vec<String> = state
        .claude_attach_choices()
        .iter()
        .map(|s| s.id.clone())
        .collect();
    if let Some(p) = state.claude_picker_mut() {
        restore(&mut p.list, &ids, picker_id);
    }
}

fn restore(list: &mut ratatui::widgets::ListState, ids: &[String], id: Option<String>) {
    match id.and_then(|id| ids.iter().position(|x| *x == id)) {
        Some(i) => list.select(Some(i)),
        None => picker::clamp(list, ids.len()),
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
    use crate::domain::claude::{LinkSource, LiveSession, PrRef};

    const URL: &str = "https://github.com/o/r/pull/1";

    fn session(id: &str, minute: u32, branch: &str, cwd: &str) -> ClaudeSession {
        let mut s = ClaudeSession::fixture(id, minute);
        s.branches.insert(branch.into());
        s.cwd = cwd.into();
        s
    }

    fn live(id: &str, status: &str, cwd: &str) -> LiveSession {
        LiveSession {
            pid: 42,
            session_id: id.into(),
            cwd: cwd.into(),
            status: status.into(),
        }
    }

    fn press(s: &mut AppState, code: KeyCode) -> Vec<Effect> {
        handle_key(s, KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// PR #1 (head b1) を選んで `C` で選択画面を開いた状態. new と old が b1 で紐づき, other は紐づかない
    fn opened() -> AppState {
        let mut p = pr(1);
        p.url = URL.into();
        p.title = "直す".into();
        let mut s = state(vec![p]);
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
        let sessions = s.claude.sessions.clone();
        handle_event(&mut s, Event::ClaudeScanned(Ok(sessions)));
        handle_event(&mut s, Event::ClaudeLive(Ok(vec![])));
        s
    }

    fn linked_ids(s: &AppState) -> Vec<(String, LinkSource)> {
        s.claude_choices()
            .iter()
            .map(|l| (l.session.id.clone(), l.source))
            .collect()
    }

    fn cursor_id(s: &AppState) -> Option<String> {
        chosen(s).map(|c| c.id.clone())
    }

    #[test]
    fn open_lists_linked_sessions() {
        let s = opened();
        assert_eq!(
            linked_ids(&s),
            [
                ("new".to_string(), LinkSource::Branch),
                ("old".to_string(), LinkSource::Branch)
            ]
        );
    }

    #[test]
    fn enter_resumes_in_session_cwd_and_rescans_after() {
        let mut s = opened();
        assert_eq!(
            press(&mut s, KeyCode::Enter),
            vec![Effect::Suspend {
                cmd: vec!["claude".into(), "--resume".into(), "new".into()],
                dir: PathBuf::from("/tmp/.claude/worktrees/pr-1"),
            }]
        );
        assert_eq!(
            after_suspend(&mut s, None),
            vec![Effect::ScanClaude, Effect::FetchClaudeLive]
        );
        // 起動できなかった理由は選択画面に出す
        let mut s = opened();
        after_suspend(&mut s, Some("/gone が無いので claude を起動しない".into()));
        assert_eq!(
            s.claude_menu().unwrap().error.as_deref(),
            Some("/gone が無いので claude を起動しない")
        );
    }

    /// 選択画面が一番上でなければ, エラーはフッターに出して読み直さない
    #[test]
    fn after_suspend_without_menu() {
        let mut s = state(vec![]);
        assert!(after_suspend(&mut s, Some("gh: not found".into())).is_empty());
        assert_eq!(s.message.as_ref().unwrap().text, "gh: not found");
    }

    #[test]
    fn running_session_is_not_resumed() {
        let mut s = opened();
        handle_event(
            &mut s,
            Event::ClaudeLive(Ok(vec![live("old", "idle", "/tmp")])),
        );
        // 起動中が先に並ぶ. カーソルは選んでいた new のまま
        assert_eq!(s.claude_choices()[0].session.id, "old");
        assert_eq!(cursor_id(&s).as_deref(), Some("new"));
        handle_key(&mut s, key('k'));
        assert!(press(&mut s, KeyCode::Enter).is_empty());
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
        assert_eq!(cursor_id(&s).as_deref(), Some("new"));
        handle_key(&mut s, key('q'));
        assert!(s.claude_menu().is_none());
        assert!(after_suspend(&mut s, None).is_empty());
    }

    /// 起動中の状態が変わって並びが変わっても, 同じセッションを選んだままにする
    #[test]
    fn cursor_follows_session_when_order_changes() {
        let mut s = opened();
        handle_key(&mut s, key('j'));
        assert_eq!(cursor_id(&s).as_deref(), Some("old"));
        handle_event(
            &mut s,
            Event::ClaudeLive(Ok(vec![live("old", "busy", "/tmp")])),
        );
        assert_eq!(s.claude_choices()[0].session.id, "old");
        assert_eq!(cursor_id(&s).as_deref(), Some("old"));
        // 選んでいたセッションが消えたら位置を数に収める
        handle_event(
            &mut s,
            Event::ClaudeScanned(Ok(vec![session("new", 2, "b1", "/tmp")])),
        );
        assert_eq!(cursor_id(&s).as_deref(), Some("new"));
    }

    /// 読んでいる最中に読み直しを求められたら, 終わってからもう一度読む
    #[test]
    fn rescan_after_running_scan() {
        let mut s = opened();
        assert_eq!(scan(&mut s), vec![Effect::ScanClaude]);
        assert!(scan(&mut s).is_empty());
        assert_eq!(
            handle_event(&mut s, Event::ClaudeScanned(Ok(vec![]))),
            vec![Effect::ScanClaude]
        );
        assert!(
            handle_event(&mut s, Event::ClaudeScanned(Err(anyhow::anyhow!("boom")))).is_empty()
        );
        assert_eq!(
            s.message.as_ref().unwrap().text,
            "Claude Code のセッションの読み込み失敗: boom"
        );
        assert!(!s.claude.scanning);
    }

    /// 一覧に無い起動中のセッションが repo にあれば読み直す. 同じセッションでは 1 回だけ. repo の外は見ない
    #[test]
    fn unknown_live_session_triggers_scan_once() {
        let mut s = opened();
        assert!(
            handle_event(
                &mut s,
                Event::ClaudeLive(Ok(vec![live("x", "busy", "/elsewhere")]))
            )
            .is_empty()
        );
        assert_eq!(
            handle_event(
                &mut s,
                Event::ClaudeLive(Ok(vec![live("x", "idle", "/tmp/sub")]))
            ),
            vec![Effect::ScanClaude]
        );
        handle_event(&mut s, Event::ClaudeScanned(Ok(vec![])));
        assert!(
            handle_event(
                &mut s,
                Event::ClaudeLive(Ok(vec![live("x", "idle", "/tmp/sub")]))
            )
            .is_empty()
        );
    }

    fn unlink_op(session: &str) -> Effect {
        Effect::ChangeClaudeLinks(vec![LinkOp::Unlink {
            pr: URL.into(),
            session: session.into(),
        }])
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
        assert_eq!(handle_key(&mut s, key('x')), vec![unlink_op("new")]);
        assert_eq!(linked_ids(&s), [("old".to_string(), LinkSource::Branch)]);
        assert!(s.claude.links.is_excluded(URL, "new"));
    }

    fn attach_choices(s: &AppState) -> Vec<String> {
        s.claude_attach_choices()
            .iter()
            .map(|c| c.id.clone())
            .collect()
    }

    /// `a` で紐づいていないセッションを選んで紐づける. 何も選ばなければカーソルの項目
    #[test]
    fn attach_from_picker() {
        let mut s = opened();
        handle_key(&mut s, key('a'));
        assert_eq!(attach_choices(&s), ["other"]);
        // 文字は絞り込みに使う
        handle_key(&mut s, key('z'));
        assert!(attach_choices(&s).is_empty());
        press(&mut s, KeyCode::Backspace);
        let effects = press(&mut s, KeyCode::Enter);
        let [Effect::ChangeClaudeLinks(ops)] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        assert!(
            matches!(&ops[..], [LinkOp::Link { pr, session, .. }] if pr == URL && session == "other")
        );
        assert!(s.claude_picker().is_none() && s.claude_menu().is_some());
        assert_eq!(
            linked_ids(&s),
            [
                ("other".to_string(), LinkSource::Manual),
                ("new".to_string(), LinkSource::Branch),
                ("old".to_string(), LinkSource::Branch)
            ]
        );
        // 紐づけても選んでいたセッションのまま
        assert_eq!(cursor_id(&s).as_deref(), Some("new"));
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
        assert!(attach_choices(&s).is_empty());
        assert!(press(&mut s, KeyCode::Enter).is_empty());
        handle_key(&mut s, key('a'));
        press(&mut s, KeyCode::Esc);
        assert!(s.claude_picker().is_none() && s.claude_menu().is_some());
    }

    /// 紐づけのファイルが読めなかったときは, 上書きしないよう a, x, n を止める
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
        assert!(handle_key(&mut s, key('n')).is_empty());
        assert_eq!(linked_ids(&s).len(), 2);
    }

    fn pr_ref() -> PrRef {
        PrRef {
            number: 1,
            url: URL.into(),
            head: "b1".into(),
            base: "main".into(),
        }
    }

    /// `n` は場所の用意を頼み, 用意できたら紐づけてから起動する. 用意している間は Esc/q 以外を受けない
    #[test]
    fn new_session() {
        let mut s = opened();
        assert_eq!(
            handle_key(&mut s, key('n')),
            vec![Effect::PrepareClaude(pr_ref())]
        );
        for c in ['n', 'x', 'a', 'y', 'j'] {
            assert!(handle_key(&mut s, key(c)).is_empty(), "{c}");
        }
        assert!(press(&mut s, KeyCode::Enter).is_empty());
        assert!(s.claude_picker().is_none());
        let dir = PathBuf::from("/tmp/.claude/worktrees/pr-1");
        let effects = handle_event(
            &mut s,
            Event::ClaudePrepared {
                number: 1,
                res: Ok((dir.clone(), "new-id".into())),
            },
        );
        let [Effect::ChangeClaudeLinks(ops), suspend] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        assert!(
            matches!(&ops[..], [LinkOp::Link { pr, session, .. }] if pr == URL && session == "new-id")
        );
        assert_eq!(
            suspend,
            &Effect::Suspend {
                cmd: vec![
                    "claude".into(),
                    "--session-id".into(),
                    "new-id".into(),
                    "-n".into(),
                    "#1 直す".into()
                ],
                dir,
            }
        );
        assert!(s.claude.preparing.is_empty());
        assert!(s.claude.links.is_linked(URL, "new-id"));
    }

    /// 閉じて開き直しても, 用意している PR では 2 つ目を出さない
    #[test]
    fn new_session_once_per_pr() {
        let mut s = opened();
        handle_key(&mut s, key('n'));
        handle_key(&mut s, key('q'));
        handle_key(
            &mut s,
            KeyEvent::new(KeyCode::Char('C'), KeyModifiers::SHIFT),
        );
        assert!(handle_key(&mut s, key('n')).is_empty());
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
        assert_eq!(
            s.claude_menu().unwrap().error.as_deref(),
            Some("already used by worktree")
        );
        assert!(s.claude.preparing.is_empty());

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
        assert!(!s.claude.links.is_linked(URL, "id"));
        assert_eq!(
            s.message.as_ref().unwrap().text,
            "#1 のセッションの場所を用意した: /tmp/w"
        );
    }
}
