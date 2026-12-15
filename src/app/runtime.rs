//! update が返した Effect を実行する. スレッドの起動と外部の呼び出し (`Ports` 越し) はここに閉じる.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Instant;

use anyhow::{Result, anyhow};
use chrono::Utc;
use ratatui::crossterm::event::KeyEvent;

use super::adapters::real_ports;
use super::event::{Action, Effect, Event, WatchUntil};
use super::ports::{Ports, RuntimeConfig};
use super::state::AppState;
use super::update;
use crate::domain::cache::{Cache, CustomCache, LinearCache};
use crate::domain::claude::{LinkOp, use_main_checkout};
use crate::domain::devin::DevinConfig;
use crate::domain::issue::{Issue, LinearConfig, link_prs, pr_numbers};
use crate::domain::local::{blocking_worktree, worktree_in_use};
use crate::domain::pr::Pr;

pub struct App {
    pub state: AppState,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    ports: Ports,
    cfg: RuntimeConfig,
    /// `Effect::Compose` でエディタに渡した一時ファイル. 戻ったら読んで消す
    pending_compose: Option<PathBuf>,
}

impl App {
    /// 実際の gh, git, Devin API, キャッシュファイルに繋いで, 全件の取得を始める
    pub fn new(dir: PathBuf, repo: String) -> Self {
        let ports = real_ports(dir.clone(), repo.clone());
        let mut app = Self::with_ports(dir, repo, ports, RuntimeConfig::default());
        app.refresh();
        app
    }

    /// キャッシュと LocalState を ports から読んで状態を作る. 取得はまだ始めない
    pub fn with_ports(dir: PathBuf, repo: String, ports: Ports, cfg: RuntimeConfig) -> Self {
        let (tx, rx) = channel();
        let cached = ports.cache.load();
        let local = ports.git.read_local_state().unwrap_or_default();
        let mut state = AppState::new(dir, repo, local);
        if let Some(c) = cached {
            apply_cache(&mut state, c);
        }
        match ports.claude.load_links() {
            Ok(links) => state.claude.links = links,
            Err(e) => {
                let e = format!("Claude Code の紐づけを読めない: {e:#}");
                state.error(e.clone());
                state.claude.links_error = Some(e);
            }
        }
        Self {
            state,
            tx,
            rx,
            ports,
            cfg,
            pending_compose: None,
        }
    }

    /// 全件を取り直す. 自動更新用
    pub fn refresh(&mut self) {
        let effects = update::refresh(&mut self.state);
        self.perform(effects);
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Action {
        let effects = update::handle_key(&mut self.state, key);
        self.perform(effects)
    }

    /// 時間で起きる遷移を進める. main のループから毎回呼ぶ
    pub fn tick(&mut self) {
        let effects = update::tick(&mut self.state, Instant::now());
        self.perform(effects);
    }

    /// `Action::Suspend` の外部コマンドが終わった後に main が呼ぶ.
    /// エディタから戻ったときは書いた内容を `Event::Composed` にする
    pub fn resumed(&mut self, status: io::Result<ExitStatus>) {
        let Some(path) = self.pending_compose.take() else {
            let effects =
                update::after_suspend(&mut self.state, status.err().map(|e| e.to_string()));
            self.perform(effects);
            return;
        };
        let res = match status {
            Ok(s) if s.success() => fs::read_to_string(&path)
                .map(Some)
                .map_err(|e| anyhow!("{}: {e}", path.display())),
            Ok(_) => Ok(None),
            Err(e) => Err(e.into()),
        };
        let _ = fs::remove_file(&path);
        self.handle_event(Event::Composed(res));
    }

    /// スレッドから届いた結果をすべて反映する. 結果から外部コマンドを始めるときは Suspend を返す
    pub fn pump(&mut self) -> Action {
        let mut action = Action::None;
        while let Ok(ev) = self.rx.try_recv() {
            if let a @ (Action::Suspend { .. } | Action::Quit) = self.handle_event(ev) {
                action = a;
                break;
            }
        }
        action
    }

    fn handle_event(&mut self, ev: Event) -> Action {
        let effects = update::handle_event(&mut self.state, ev);
        self.perform(effects)
    }

    /// Effect を順に実行する. Quit と Suspend は main への Action にする
    fn perform(&mut self, effects: Vec<Effect>) -> Action {
        let mut action = Action::None;
        for effect in effects {
            match effect {
                Effect::Quit => action = Action::Quit,
                // dir が無いと TUI を抜けてから起動に失敗するので, 抜ける前に確かめる.
                // 消した worktree で始めたセッションを再開しようとしたときに起きる
                Effect::Suspend { cmd, dir } if !dir.is_dir() => {
                    let e = format!("{} が無いので {} を起動しない", dir.display(), cmd[0]);
                    let effects = update::after_suspend(&mut self.state, Some(e));
                    self.perform(effects);
                }
                Effect::Suspend { cmd, dir } => action = Action::Suspend { cmd, dir },
                Effect::ScanClaude => self.spawn(|p| Event::ClaudeScanned(p.claude.scan())),
                Effect::FetchClaudeLive => self.spawn(|p| Event::ClaudeLive(p.claude.live())),
                Effect::PrepareClaude(pr) => {
                    let main = self.state.dir.clone();
                    self.spawn(move |p| {
                        let dir = p.git.read_local_state().and_then(|local| {
                            if use_main_checkout(&local.current_branch, &pr) {
                                Ok(main)
                            } else {
                                p.git.pr_worktree(pr.number, &pr.head)
                            }
                        });
                        let res = dir.and_then(|d| Ok((d, p.claude.new_session_id()?)));
                        Event::ClaudePrepared {
                            number: pr.number,
                            res,
                        }
                    });
                }
                Effect::ChangeClaudeLinks(ops) => self.change_links(&ops),
                Effect::Fetch => {
                    self.spawn(|p| Event::Fetched(p.gh.fetch_prs()));
                    self.reload_local();
                }
                Effect::FetchReviews => self.spawn(|p| Event::FetchedReviews(p.gh.fetch_reviews())),
                Effect::FetchCustom(i) => {
                    let query = self.state.custom[i].query.clone();
                    self.spawn(move |p| Event::FetchedCustom(i, p.gh.fetch_custom(&query)))
                }
                Effect::FetchLinear(i) => {
                    let filter = self.state.linear[i].filter.clone();
                    let cfg = self.state.local.linear.clone();
                    let repo = self.state.repo.clone();
                    self.spawn(move |p| {
                        Event::FetchedLinear(i, fetch_linear(p, cfg.as_ref(), &repo, &filter))
                    })
                }
                Effect::ReloadLocal => self.reload_local(),
                Effect::SaveCache => self.save_cache(),
                Effect::Checkout { number, force } => self.checkout(number, force, None),
                Effect::RemoveWorktree {
                    number,
                    force,
                    worktree,
                } => self.checkout(number, force, Some(worktree)),
                Effect::UpdateBranch {
                    number,
                    base,
                    head_oid,
                } => self.spawn(move |p| {
                    let res =
                        p.gh.update_branch(number, &head_oid)
                            .map_err(|e| e.context(format!("{base} の取り込み失敗")));
                    Event::UpdatedBranch(number, res.map(|_| base))
                }),
                Effect::ChangeState { number, op } => self
                    .spawn(move |p| Event::ChangedState(number, op, p.gh.change_state(number, op))),
                Effect::FetchMergeSettings => {
                    self.spawn(|p| Event::FetchedMergeSettings(p.gh.fetch_merge_settings()))
                }
                Effect::Merge {
                    number,
                    method,
                    head_oid,
                } => self.spawn(move |p| Event::Merged {
                    number,
                    method,
                    res: p.gh.merge(number, method, &head_oid),
                }),
                Effect::CheckReviewers {
                    number,
                    targets,
                    approved,
                } => self.spawn(move |p| Event::CheckedReviewers {
                    number,
                    targets,
                    approved,
                    res: Box::new(p.gh.fetch_pr(number)),
                }),
                Effect::RequestReviews {
                    number,
                    targets,
                    skipped,
                } => self.spawn(move |p| {
                    let res = p.gh.request_reviews(number, &targets);
                    Event::RequestedReviews {
                        number,
                        targets,
                        skipped,
                        res,
                    }
                }),
                Effect::LinearReview(n) => {
                    self.spawn(move |p| Event::LinearReview(n, p.gh.linear_review_url(n)))
                }
                Effect::Watch { number, until } => self.watch(number, until),
                Effect::FetchLabels => self.spawn(|p| Event::FetchedLabels(p.gh.fetch_labels())),
                Effect::FetchConversation(n) => {
                    self.spawn(move |p| Event::FetchedConversation(n, p.gh.fetch_conversation(n)))
                }
                Effect::FetchDiff(n) => {
                    self.spawn(move |p| Event::FetchedDiff(n, p.gh.fetch_diff(n)))
                }
                Effect::ResolveThread {
                    number,
                    id,
                    resolve,
                } => self.spawn(move |p| {
                    let res = p.gh.resolve_thread(&id, resolve);
                    Event::ResolvedThread {
                        number,
                        id,
                        resolve,
                        res,
                    }
                }),
                Effect::SubmitReview {
                    number,
                    action,
                    body,
                } => self.spawn(move |p| {
                    let res = p.gh.submit_review(number, action, &body);
                    Event::SubmittedReview {
                        number,
                        action,
                        res,
                    }
                }),
                Effect::EditBody {
                    number,
                    original,
                    body,
                } => self.spawn(move |p| Event::EditedBody {
                    number,
                    res: p.gh.edit_body(number, &original, &body),
                }),
                Effect::EditLabels {
                    number,
                    add,
                    remove,
                } => self.spawn(move |p| {
                    let res = p.gh.edit_labels(number, &add, &remove);
                    Event::EditedLabels {
                        number,
                        add,
                        remove,
                        res,
                    }
                }),
                Effect::OpenUrl(url) => {
                    if let Err(e) = self.ports.desktop.open_url(&url) {
                        self.state.error(e.to_string());
                    }
                }
                Effect::Copy(text) => match self.ports.desktop.copy(&text) {
                    Ok(()) => self.state.info(format!("コピーした: {text}")),
                    Err(e) => self.state.error(format!("コピー失敗: {e}")),
                },
                Effect::ViewWeb(n) => {
                    if let Err(e) = self.ports.gh.view_web(n) {
                        self.state.error(e.to_string());
                    }
                }
                Effect::FetchSessions => {
                    let cfg = self.state.local.devin.clone();
                    let days = self.cfg.sessions_since_days;
                    self.spawn(move |p| {
                        let since = Utc::now() - chrono::Duration::days(days);
                        let res = with_devin(cfg.as_ref(), |c| p.devin.fetch_sessions(c, since));
                        Event::DevinSessions(res)
                    });
                }
                Effect::FetchMessages(id) => {
                    let cfg = self.state.local.devin.clone();
                    self.spawn(move |p| {
                        let res = with_devin(cfg.as_ref(), |c| p.devin.fetch_messages(c, &id));
                        Event::DevinMessages(id, res)
                    });
                }
                Effect::SendMessage { session_id, text } => {
                    let cfg = self.state.local.devin.clone();
                    self.spawn(move |p| {
                        let res = with_devin(cfg.as_ref(), |c| {
                            p.devin.send_message(c, &session_id, &text)
                        });
                        Event::DevinSent(session_id, res)
                    });
                }
                Effect::Compose { draft } => {
                    let path = std::env::temp_dir()
                        .join(format!("prtui-compose-{}.md", std::process::id()));
                    match fs::write(&path, draft) {
                        Ok(()) => {
                            action = Action::Suspend {
                                cmd: editor_command(
                                    self.state.local.editor.as_deref(),
                                    &path.display().to_string(),
                                ),
                                dir: self.state.dir.clone(),
                            };
                            self.pending_compose = Some(path);
                        }
                        Err(e) => {
                            self.handle_event(Event::Composed(Err(anyhow!(
                                "{}: {e}",
                                path.display()
                            ))));
                        }
                    }
                }
            }
        }
        action
    }

    /// `f` をスレッドで実行し, 結果を rx に送る
    fn spawn(&self, f: impl FnOnce(&Ports) -> Event + Send + 'static) {
        let (tx, ports) = (self.tx.clone(), self.ports.clone());
        thread::spawn(move || {
            let _ = tx.send(f(&ports));
        });
    }

    /// 操作が GitHub に反映されるまで PR を 1 件だけ取り直す. 全件の取得より軽く, 他の行は触らない.
    /// `until` を満たすか取得に失敗した時点で止め, 上限回数に達したらその時点の結果を出す.
    fn watch(&mut self, n: u64, until: WatchUntil) {
        self.state.syncing.insert(n);
        let RuntimeConfig {
            watch_interval,
            watch_tries,
            ..
        } = self.cfg;
        self.spawn(move |p| {
            let mut res = p.gh.fetch_pr(n);
            for _ in 1..watch_tries {
                if res.as_ref().map_or(true, |pr| until.is_done(pr.as_ref())) {
                    break;
                }
                thread::sleep(watch_interval);
                res = p.gh.fetch_pr(n);
            }
            Event::Reloaded(n, Box::new(res))
        });
    }

    /// 紐づけのファイルを読み直して ops を当ててから書き, 手元の紐づけもその結果にする.
    /// 同じ repo の prtui を 2 つ開いていても, もう一方が書いた変更を消さないため.
    /// 読めなければ書かない. 手元には ops を当てたものが残るので, 表示は操作のとおりになる
    fn change_links(&mut self, ops: &[LinkOp]) {
        let res = self.ports.claude.load_links().and_then(|mut links| {
            for op in ops {
                links.apply(op);
            }
            self.ports.claude.save_links(&links)?;
            Ok(links)
        });
        match res {
            Ok(links) => self.state.claude.links = links,
            Err(e) => self
                .state
                .error(format!("Claude Code の紐づけの保存失敗: {e:#}")),
        }
    }

    fn reload_local(&mut self) {
        match self.ports.git.read_local_state() {
            Ok(l) => self.state.local = l,
            Err(e) => self.state.error(e.to_string()),
        }
    }

    fn save_cache(&mut self) {
        if let Err(e) = self.ports.cache.save(&snapshot(&self.state)) {
            self.state.error(format!("キャッシュの保存失敗: {e}"));
        }
    }

    /// 未コミットの変更 (untracked は除く) があれば実行しない. force の reset で消さないため.
    /// remove があれば, その worktree を消してからチェックアウトする
    fn checkout(&mut self, n: u64, force: bool, remove: Option<PathBuf>) {
        self.reload_local();
        if self.state.local.dirty {
            self.state.error(format!(
                "{} に未コミットの変更があるのでチェックアウトしない",
                self.state.dir.display()
            ));
            return;
        }
        let Some(wt) = remove else {
            self.state.busy = Some(format!("#{n} をチェックアウト中…"));
            self.spawn(move |p| checkout_or_blocker(p, n, force));
            return;
        };
        self.state.busy = Some(format!(
            "worktree {} を消して #{n} をチェックアウト中…",
            wt.display()
        ));
        let live = self.state.claude.live_cwds();
        self.spawn(move |p| remove_worktree_and_checkout(p, n, force, wt, &live));
    }

    /// スレッドから Event が n 個届くまで待って反映する. 届かなければ 5 秒で落とす
    #[cfg(test)]
    fn pump_blocking(&mut self, n: usize) {
        for _ in 0..n {
            let ev = self
                .rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("Event が届かない");
            self.handle_event(ev);
        }
    }
}

/// `gh pr checkout` する. PR のブランチを別の worktree が checkout していて失敗したら, その worktree を `blocked_by` で返す.
/// 消すかどうかはユーザーに聞くので, ここでは消さない
fn checkout_or_blocker(p: &Ports, n: u64, force: bool) -> Event {
    let (blocked_by, res) = match p.gh.checkout(n, force) {
        Ok(out) => (None, Ok(out)),
        Err(e) => {
            let linked = p.git.linked_worktrees().unwrap_or_default();
            (
                blocking_worktree(&format!("{e:#}"), &linked).cloned(),
                Err(e),
            )
        }
    };
    Event::CheckedOut {
        number: n,
        force,
        removed: None,
        blocked_by,
        res,
    }
}

/// worktree を消してから `gh pr checkout` する. live (起動中の Claude Code のセッションの cwd) が中にある worktree は消さない.
/// 未コミットの変更か untracked のファイルがある worktree は git が消さないので, そのときは消せなかった理由をエラーにする
fn remove_worktree_and_checkout(
    p: &Ports,
    n: u64,
    force: bool,
    wt: PathBuf,
    live: &[PathBuf],
) -> Event {
    let failed = |e| Event::CheckedOut {
        number: n,
        force,
        removed: None,
        blocked_by: None,
        res: Err(e),
    };
    let w = wt.display();
    if worktree_in_use(&wt, live) {
        return failed(anyhow!(
            "{w} で Claude Code が動いているので worktree を消さない"
        ));
    }
    if let Err(e) = p.git.remove_worktree(&wt) {
        return failed(e.context(format!("worktree {w} を消せない")));
    }
    match checkout_or_blocker(p, n, force) {
        Event::CheckedOut {
            blocked_by, res, ..
        } => Event::CheckedOut {
            number: n,
            force,
            removed: Some(wt),
            blocked_by,
            res,
        },
        ev => ev,
    }
}

/// キャッシュの一覧を状態に戻す. 追加のタブはクエリが今の設定と一致するものだけ戻す
fn apply_cache(state: &mut AppState, c: Cache) {
    state.mine.fetched_at = Some(c.fetched_at);
    state.mine.from_cache = true;
    state.mine.prs = c.prs;
    if let Some((at, prs)) = c.reviews {
        state.review.fetched_at = Some(at);
        state.review.from_cache = true;
        state.review.prs = prs;
    }
    for t in &mut state.custom {
        if let Some(c) = c.custom.iter().find(|c| c.query == t.query) {
            t.list.fetched_at = Some(c.fetched_at);
            t.list.from_cache = true;
            t.list.prs = c.prs.clone();
        }
    }
    for t in &mut state.linear {
        if let Some(c) = c.linear.iter().find(|c| c.filter == t.filter) {
            t.list.fetched_at = Some(c.fetched_at);
            t.list.from_cache = true;
            t.list.issues = Some(c.issues.clone());
            t.list.prs = c.prs.clone();
        }
    }
    state.devin_sessions = c.devin_sessions;
}

/// キャッシュに書く内容. 未取得のレビュータブと追加のタブは書かない
fn snapshot(state: &AppState) -> Cache {
    let (mine, review) = (&state.mine, &state.review);
    Cache {
        fetched_at: mine.fetched_at.unwrap_or_else(Utc::now),
        prs: mine.prs.clone(),
        devin_sessions: state.devin_sessions.clone(),
        reviews: review.fetched_at.map(|at| (at, review.prs.clone())),
        custom: state
            .custom
            .iter()
            .filter_map(|t| {
                Some(CustomCache {
                    query: t.query.clone(),
                    fetched_at: t.list.fetched_at?,
                    prs: t.list.prs.clone(),
                })
            })
            .collect(),
        linear: state
            .linear
            .iter()
            .filter_map(|t| {
                Some(LinearCache {
                    filter: t.filter.clone(),
                    fetched_at: t.list.fetched_at?,
                    issues: t.list.issues.clone().unwrap_or_default(),
                    prs: t.list.prs.clone(),
                })
            })
            .collect(),
    }
}

/// path をエディタで開くコマンド. editor (git config `prtui.editor`) が無ければ
/// `$VISUAL`, `$EDITOR`, vi の順に使う. `code --wait` のように引数を含められるよう, git の
/// `core.editor` と同じく sh に渡す. path は `$1` で渡して sh に解釈させない
fn editor_command(editor: Option<&str>, path: &str) -> Vec<String> {
    let editor = editor.unwrap_or("${VISUAL:-${EDITOR:-vi}}");
    vec![
        "sh".into(),
        "-c".into(),
        format!("{editor} \"$1\""),
        "sh".into(),
        path.into(),
    ]
}

/// Linear タブ 1 つ分. issue を取り, attachment にある repo の PR のうち open のものを取って issue に紐づける
fn fetch_linear(
    p: &Ports,
    cfg: Option<&LinearConfig>,
    repo: &str,
    filter: &str,
) -> Result<(Vec<Issue>, Vec<Pr>)> {
    let cfg = cfg.ok_or_else(|| anyhow!("Linear の API key が未設定"))?;
    let mut issues = p.linear.fetch_issues(cfg, filter)?;
    let numbers = pr_numbers(&issues, repo);
    let prs = if numbers.is_empty() {
        Vec::new()
    } else {
        p.gh.fetch_open_prs(&numbers)
            .map_err(|e| e.context("issue に紐づく PR の取得失敗"))?
    };
    link_prs(&mut issues, &prs, repo);
    Ok((issues, prs))
}

/// Devin の config が無ければ API を呼ばずにエラーにする. 実行中に config を消されたときに備える
fn with_devin<T>(
    cfg: Option<&DevinConfig>,
    f: impl FnOnce(&DevinConfig) -> Result<T>,
) -> Result<T> {
    f(cfg.ok_or_else(|| anyhow!("Devin の設定が無い"))?)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use chrono::{DateTime, Utc};
    use pretty_assertions::assert_eq;

    use super::{App, apply_cache, snapshot};
    use crate::app::event::{Effect, Event, WatchUntil};
    use crate::app::ports::RuntimeConfig;
    use crate::app::ports::fake::Fakes;
    use crate::app::state::AppState;
    use crate::domain::cache::{Cache, CustomCache, LinearCache};
    use crate::domain::claude::LiveSession;
    use crate::domain::issue::{Issue, LinearConfig};
    use crate::domain::label::Label;
    use crate::domain::local::{LocalState, TabQuery};
    use crate::domain::merge::MergeMethod;
    use crate::domain::pr::Pr;

    fn pr(n: u64) -> Pr {
        let mut p = Pr::fixture(n, &format!("b{n}"), "main");
        p.head_ref_oid = format!("oid{n}");
        p
    }

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(secs, 0).unwrap()
    }

    fn cfg(watch_tries: usize) -> RuntimeConfig {
        RuntimeConfig {
            watch_interval: Duration::ZERO,
            watch_tries,
            ..RuntimeConfig::default()
        }
    }

    fn app(f: &Fakes) -> App {
        App::with_ports(PathBuf::from("/tmp"), "o/r".into(), f.ports(), cfg(10))
    }

    fn tabs(queries: &[(&str, &str)]) -> LocalState {
        LocalState {
            tabs: queries
                .iter()
                .map(|(name, query)| TabQuery {
                    name: (*name).into(),
                    query: (*query).into(),
                })
                .collect(),
            ..LocalState::default()
        }
    }

    fn numbers(prs: &[Pr]) -> Vec<u64> {
        prs.iter().map(|p| p.number).collect()
    }

    fn message(s: &AppState) -> (&str, bool) {
        let m = s.message.as_ref().expect("message");
        (&m.text, m.is_error)
    }

    /// `Pr` は PartialEq を持たないので JSON にして比べる
    fn json(c: &Cache) -> serde_json::Value {
        serde_json::to_value(c).unwrap()
    }

    /// `C` から再開したセッションを終えて戻ったら, 記録と起動中のセッションを読み直す
    #[test]
    fn claude_resume_and_rescan() {
        use std::process::ExitStatus;

        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        use crate::app::event::Action;
        use crate::domain::claude::ClaudeSession;

        let tmp = tempfile::tempdir().unwrap();
        let f = Fakes::default();
        let mut a = app(&f);
        let mut p = pr(1);
        p.url = "https://github.com/o/r/pull/1".into();
        a.state.mine.prs = vec![p];
        let mut session = ClaudeSession::fixture("s1", 0);
        session
            .pr_urls
            .insert("https://github.com/o/r/pull/1".into());
        session.cwd = tmp.path().to_path_buf();
        *f.claude.sessions.lock().unwrap() = Ok(vec![session]);

        let shift_c = KeyEvent::new(KeyCode::Char('C'), KeyModifiers::SHIFT);
        assert!(matches!(a.handle_key(shift_c), Action::None));
        a.pump_blocking(2);
        assert_eq!(a.state.claude.sessions.len(), 1);

        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        match a.handle_key(enter) {
            Action::Suspend { cmd, dir } => {
                assert_eq!(cmd, ["claude", "--resume", "s1"]);
                assert_eq!(dir, tmp.path());
            }
            _ => panic!("Suspend にならない"),
        }
        a.resumed(Ok(ExitStatus::default()));
        a.pump_blocking(2);
        let mut calls = f.claude.calls.lock().unwrap().clone();
        calls.sort();
        assert_eq!(calls, ["live", "live", "scan", "scan"]);
    }

    /// 再開する dir が無ければ TUI を抜けずに選択画面にエラーを出す
    #[test]
    fn claude_resume_refused_when_dir_is_gone() {
        use crate::app::event::Action;
        use crate::app::state::ClaudeMenu;
        let f = Fakes::default();
        let mut a = app(&f);
        a.state.push(ClaudeMenu::new(&pr(1)));
        let action = a.perform(vec![Effect::Suspend {
            cmd: vec!["claude".into()],
            dir: "/no/such/dir".into(),
        }]);
        assert!(matches!(action, Action::None));
        assert_eq!(
            a.state.claude_menu().unwrap().error.as_deref(),
            Some("/no/such/dir が無いので claude を起動しない")
        );
    }

    fn pr_ref(head: &str, base: &str) -> crate::domain::claude::PrRef {
        crate::domain::claude::PrRef {
            number: 1,
            url: "https://github.com/o/r/pull/1".into(),
            head: head.into(),
            base: base.into(),
        }
    }

    /// `n` で用意した worktree と ID で, スレッドの結果から Claude Code を起動する.
    /// pump は Suspend で止まり, 残りの Event は次の pump に回す
    #[test]
    fn claude_new_session_suspends_from_pump() {
        use crate::app::event::Action;
        use crate::app::state::ClaudeMenu;
        let tmp = tempfile::tempdir().unwrap();
        let f = Fakes::default();
        *f.git.worktree_dir.lock().unwrap() = Some(tmp.path().to_path_buf());
        let mut a = app(&f);
        let mut p = pr(1);
        p.title = "直す".into();
        p.url = "https://github.com/o/r/pull/1".into();
        a.state.push(ClaudeMenu::new(&p));
        a.perform(vec![Effect::PrepareClaude(pr_ref("b1", "main"))]);
        let ev =
            a.rx.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        a.tx.send(ev).unwrap();
        a.tx.send(Event::ClaudeLive(Ok(vec![]))).unwrap();
        a.state.claude.live_loading = true;
        match a.pump() {
            Action::Suspend { cmd, dir } => {
                assert_eq!(cmd, ["claude", "--session-id", "new-id", "-n", "#1 直す"]);
                assert_eq!(dir, tmp.path());
            }
            _ => panic!("Suspend にならない"),
        }
        assert!(a.state.claude.live_loading, "残りの Event はまだ反映しない");
        assert!(matches!(a.pump(), Action::None));
        assert!(!a.state.claude.live_loading);
        assert_eq!(*f.git.worktrees.lock().unwrap(), ["pr_worktree 1 b1"]);
        assert!(
            f.claude
                .links
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .is_linked("https://github.com/o/r/pull/1", "new-id")
        );
    }

    /// PR の head をメイン checkout で checkout 中ならメイン checkout で始め, worktree は作らない.
    /// checkout 中のブランチはその場で読む
    #[test]
    fn claude_new_session_in_main_checkout() {
        let f = Fakes::default();
        let mut a = app(&f);
        f.git.local.lock().unwrap().current_branch = "b1".into();
        a.perform(vec![Effect::PrepareClaude(pr_ref("b1", "main"))]);
        let Event::ClaudePrepared { res, .. } =
            a.rx.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
        else {
            panic!("ClaudePrepared にならない");
        };
        assert_eq!(res.unwrap(), (PathBuf::from("/tmp"), "new-id".into()));
        assert!(f.git.worktrees.lock().unwrap().is_empty());

        // head と base が同じ名前なら checkout 中でも worktree で始める
        f.git.local.lock().unwrap().current_branch = "main".into();
        a.perform(vec![Effect::PrepareClaude(pr_ref("main", "main"))]);
        let _ = a.rx.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(*f.git.worktrees.lock().unwrap(), ["pr_worktree 1 main"]);
    }

    /// 紐づけは起動時に読む. 変えるときはファイルを読み直して差分を当てて書く.
    /// 別の prtui が書いた紐づけを消さない
    #[test]
    fn claude_links_merge_on_change() {
        use crate::domain::claude::{LinkOp, Links};
        const URL: &str = "https://github.com/o/r/pull/1";
        let f = Fakes::default();
        let mut links = Links::default();
        links.link(URL, "s1", Utc::now());
        *f.claude.links.lock().unwrap() = Ok(links.clone());
        let mut a = app(&f);
        assert_eq!(a.state.claude.links, links);

        // 別の prtui が s2 を紐づけた
        f.claude
            .links
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .link(URL, "s2", Utc::now());
        a.perform(vec![Effect::ChangeClaudeLinks(vec![LinkOp::Unlink {
            pr: URL.into(),
            session: "s1".into(),
        }])]);
        let saved = f.claude.links.lock().unwrap().clone().unwrap();
        assert!(saved.is_linked(URL, "s2"));
        assert!(saved.is_excluded(URL, "s1") && !saved.is_linked(URL, "s1"));
        assert_eq!(a.state.claude.links, saved);

        // 読めなければ書かない
        let saves = || {
            f.claude
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| *c == "save_links")
                .count()
        };
        assert_eq!(saves(), 1);
        *f.claude.links.lock().unwrap() = Err("expected value at line 1".into());
        a.perform(vec![Effect::ChangeClaudeLinks(vec![])]);
        assert_eq!(
            message(&a.state),
            (
                "Claude Code の紐づけの保存失敗: expected value at line 1",
                true
            )
        );
        assert_eq!(saves(), 1);
    }

    #[test]
    fn claude_links_unreadable_at_start() {
        let f = Fakes::default();
        *f.claude.links.lock().unwrap() = Err("expected value at line 1".into());
        let a = app(&f);
        assert_eq!(
            message(&a.state),
            (
                "Claude Code の紐づけを読めない: expected value at line 1",
                true
            )
        );
        assert!(a.state.claude.links_error.is_some());
    }

    #[test]
    fn checkout_refused_when_dirty() {
        let f = Fakes::default();
        let mut a = app(&f);
        f.git.local.lock().unwrap().dirty = true;
        a.perform(vec![Effect::Checkout {
            number: 1,
            force: false,
        }]);
        assert!(f.gh.calls().is_empty());
        assert!(a.state.busy.is_none());
        assert_eq!(
            message(&a.state),
            (
                "/tmp に未コミットの変更があるのでチェックアウトしない",
                true
            )
        );
    }

    #[test]
    fn checkout_runs_gh_when_clean() {
        let f = Fakes::default();
        let mut a = app(&f);
        a.perform(vec![Effect::Checkout {
            number: 1,
            force: true,
        }]);
        assert_eq!(a.state.busy.as_deref(), Some("#1 をチェックアウト中…"));
        a.pump_blocking(1);
        assert_eq!(f.gh.calls(), vec!["checkout 1 true"]);
        assert!(a.state.busy.is_none());
        assert_eq!(
            message(&a.state),
            ("#1 を PR の最新に合わせてチェックアウトした", false)
        );
    }

    const USED: &str =
        "gh pr: fatal: 'feat' is already used by worktree at '/tmp/.claude/worktrees/pr-1'";
    const WT: &str = "/tmp/.claude/worktrees/pr-1";

    fn blocked(f: &Fakes) {
        f.gh.checkout_errors.lock().unwrap().push_back(USED.into());
        f.git.linked.lock().unwrap().push(WT.into());
    }

    fn remove_and_checkout(a: &mut App) {
        a.perform(vec![Effect::RemoveWorktree {
            number: 1,
            force: false,
            worktree: WT.into(),
        }]);
        a.pump_blocking(1);
    }

    /// ブランチを checkout している worktree は消さずに, 消すかを聞く
    #[test]
    fn checkout_asks_to_remove_worktree_holding_branch() {
        let f = Fakes::default();
        let mut a = app(&f);
        blocked(&f);
        a.perform(vec![Effect::Checkout {
            number: 1,
            force: false,
        }]);
        a.pump_blocking(1);
        assert_eq!(f.gh.calls(), vec!["checkout 1 false"]);
        assert!(f.git.removed.lock().unwrap().is_empty());
        assert!(a.state.busy.is_none());
        assert_eq!(
            a.state.confirm_remove_worktree,
            Some((1, false, PathBuf::from(WT)))
        );
    }

    /// エラーに出ていない worktree については聞かない
    #[test]
    fn checkout_ignores_worktree_on_other_error() {
        let f = Fakes::default();
        let mut a = app(&f);
        blocked(&f);
        *f.gh.checkout_errors.lock().unwrap() = ["gh pr: boom".to_string()].into();
        a.perform(vec![Effect::Checkout {
            number: 1,
            force: false,
        }]);
        a.pump_blocking(1);
        assert!(a.state.confirm_remove_worktree.is_none());
        assert_eq!(
            message(&a.state),
            ("#1 のチェックアウト失敗: gh pr: boom", true)
        );
    }

    /// 確認の後, worktree を消してからチェックアウトする
    #[test]
    fn remove_worktree_then_checkout() {
        let f = Fakes::default();
        let mut a = app(&f);
        f.git.linked.lock().unwrap().push(WT.into());
        a.perform(vec![Effect::RemoveWorktree {
            number: 1,
            force: false,
            worktree: WT.into(),
        }]);
        assert_eq!(
            a.state.busy.as_deref(),
            Some("worktree /tmp/.claude/worktrees/pr-1 を消して #1 をチェックアウト中…")
        );
        a.pump_blocking(1);
        assert_eq!(
            *f.git.removed.lock().unwrap(),
            vec!["remove_worktree /tmp/.claude/worktrees/pr-1"]
        );
        assert_eq!(f.gh.calls(), vec!["checkout 1 false"]);
        assert!(a.state.busy.is_none());
        assert_eq!(
            message(&a.state),
            (
                "worktree /tmp/.claude/worktrees/pr-1 を消して #1 をチェックアウトした",
                false
            )
        );
    }

    /// 確認の間に Claude Code のセッションが始まっていれば消さない
    #[test]
    fn remove_worktree_refused_with_live_claude() {
        let f = Fakes::default();
        let mut a = app(&f);
        a.state.claude.live = vec![LiveSession {
            pid: 1,
            session_id: "s".into(),
            cwd: PathBuf::from(WT).join("src"),
            status: "idle".into(),
        }];
        remove_and_checkout(&mut a);
        assert!(f.git.removed.lock().unwrap().is_empty());
        assert!(f.gh.calls().is_empty());
        assert_eq!(
            message(&a.state),
            (
                "#1 のチェックアウト失敗: /tmp/.claude/worktrees/pr-1 で Claude Code が動いているので worktree を消さない",
                true
            )
        );
    }

    /// 未コミットの変更などで git が worktree を消さなければ, 理由を出してチェックアウトしない
    #[test]
    fn remove_worktree_failure_is_reported() {
        let f = Fakes::default();
        let mut a = app(&f);
        *f.git.remove_error.lock().unwrap() = Some("contains modified or untracked files".into());
        remove_and_checkout(&mut a);
        assert!(f.gh.calls().is_empty());
        assert_eq!(
            message(&a.state),
            (
                "#1 のチェックアウト失敗: worktree /tmp/.claude/worktrees/pr-1 を消せない: contains modified or untracked files",
                true
            )
        );
    }

    /// メイン checkout に未コミットの変更があれば worktree も消さない
    #[test]
    fn remove_worktree_refused_when_dirty() {
        let f = Fakes::default();
        let mut a = app(&f);
        f.git.local.lock().unwrap().dirty = true;
        a.perform(vec![Effect::RemoveWorktree {
            number: 1,
            force: false,
            worktree: WT.into(),
        }]);
        assert!(f.git.removed.lock().unwrap().is_empty());
        assert!(f.gh.calls().is_empty());
        assert!(message(&a.state).1);
    }

    #[test]
    fn watch_immediately_fetches_once_and_replaces() {
        let f = Fakes::default();
        let mut a = app(&f);
        a.state.mine.prs = vec![pr(1), pr(2)];
        let mut new = pr(1);
        new.title = "new".into();
        f.gh.pr.lock().unwrap().push_back(Ok(Some(new)));
        a.perform(vec![Effect::Watch {
            number: 1,
            until: WatchUntil::Immediately,
        }]);
        assert!(a.state.syncing.contains(&1));
        a.pump_blocking(1);
        assert_eq!(f.gh.calls(), vec!["fetch_pr 1"]);
        assert!(a.state.syncing.is_empty());
        assert_eq!(a.state.pr(1).map(|p| p.title.as_str()), Some("new"));
        assert!(a.state.pr(2).is_some());
        // 差し替えた一覧はキャッシュにも書く
        let saved = f.cache.cache.lock().unwrap().clone().expect("saved");
        assert_eq!(saved.prs.len(), 2);
    }

    /// 依頼の直前に取り直し, 承認済みになっていた bob を外して carol にだけ依頼する
    #[test]
    fn check_reviewers_fetches_then_requests_remaining() {
        use crate::domain::pr::{Reviewer, ReviewerState};
        let f = Fakes::default();
        let mut a = app(&f);
        a.state.mine.prs = vec![pr(1)];
        let mut fresh = pr(1);
        fresh.reviewers = vec![Reviewer {
            name: "bob".into(),
            state: ReviewerState::Approved,
            requested_at: None,
        }];
        f.gh.pr.lock().unwrap().push_back(Ok(Some(fresh)));
        a.perform(vec![Effect::CheckReviewers {
            number: 1,
            targets: vec!["bob".into(), "carol".into()],
            approved: vec![],
        }]);
        a.pump_blocking(1);
        assert_eq!(a.state.pr(1).unwrap().reviewers.len(), 1);
        a.pump_blocking(1);
        assert_eq!(f.gh.calls()[..2], ["fetch_pr 1", "request_reviews 1 carol"]);
        assert_eq!(
            message(&a.state),
            (
                "#1 に carol の review を依頼した. bob は依頼中か承認済みになっていたので外した",
                false
            )
        );
    }

    #[test]
    fn watch_retries_until_done() {
        let f = Fakes::default();
        let mut a = app(&f);
        let mut draft = pr(1);
        draft.is_draft = true;
        a.state.mine.prs = vec![draft.clone()];
        f.gh.pr
            .lock()
            .unwrap()
            .extend([Ok(Some(draft.clone())), Ok(Some(draft)), Ok(Some(pr(1)))]);
        a.perform(vec![Effect::Watch {
            number: 1,
            until: WatchUntil::NotDraft,
        }]);
        a.pump_blocking(1);
        assert_eq!(f.gh.calls(), vec!["fetch_pr 1"; 3]);
        assert_eq!(a.state.pr(1).map(|p| p.is_draft), Some(false));
    }

    /// ラベルを付け外したら, その結果になるまで 1 件を取り直す
    #[test]
    fn edit_labels_then_watch_until_applied() {
        let f = Fakes::default();
        let mut a = app(&f);
        let mut before = pr(1);
        before.labels = vec![Label {
            name: "bug".into(),
            ..Label::default()
        }];
        let mut after = pr(1);
        after.labels = vec![Label {
            name: "docs".into(),
            ..Label::default()
        }];
        a.state.mine.prs = vec![before.clone()];
        f.gh.pr
            .lock()
            .unwrap()
            .extend([Ok(Some(before)), Ok(Some(after))]);
        a.perform(vec![Effect::EditLabels {
            number: 1,
            add: vec!["docs".into()],
            remove: vec!["bug".into()],
        }]);
        // EditedLabels と, それが出した Watch の Reloaded
        a.pump_blocking(2);
        assert_eq!(
            f.gh.calls(),
            ["edit_labels 1 +docs -bug", "fetch_pr 1", "fetch_pr 1"]
        );
        assert_eq!(
            a.state.pr(1).map(|p| p.label_names()),
            Some(vec!["docs".to_string()])
        );
        assert_eq!(
            message(&a.state),
            ("#1 のラベルを変えた: +docs -bug", false)
        );
    }

    #[test]
    fn merge_then_watch_until_gone() {
        let f = Fakes::default();
        let mut a = app(&f);
        a.state.mine.prs = vec![pr(1), pr(2)];
        f.gh.pr.lock().unwrap().extend([Ok(Some(pr(1))), Ok(None)]);
        a.perform(vec![Effect::Merge {
            number: 1,
            method: MergeMethod::Squash,
            head_oid: "oid1".into(),
        }]);
        // Merged と, それが出した Watch の Reloaded と全件取得の Fetched
        *f.gh.prs.lock().unwrap() = Ok(vec![pr(2)]);
        a.pump_blocking(3);
        let mut calls = f.gh.calls();
        // Watch と全件取得は別スレッドなので順番は決まらない
        calls.sort();
        assert_eq!(
            calls,
            [
                "fetch_pr 1",
                "fetch_pr 1",
                "fetch_prs",
                "merge 1 Squash oid1"
            ]
        );
        assert_eq!(numbers(&a.state.mine.prs), [2]);
        assert_eq!(message(&a.state), ("#1 を squash でマージした", false));
    }

    #[test]
    fn fetch_labels_fills_repo_labels() {
        let f = Fakes::default();
        let mut a = app(&f);
        *f.gh.labels.lock().unwrap() = Ok(vec![Label {
            name: "bug".into(),
            ..Label::default()
        }]);
        a.state.labels_loading = true;
        a.perform(vec![Effect::FetchLabels]);
        a.pump_blocking(1);
        assert!(!a.state.labels_loading);
        assert_eq!(a.state.repo_labels.len(), 1);
    }

    #[test]
    fn watch_stops_at_tries() {
        let f = Fakes::default();
        let mut a = App::with_ports(PathBuf::from("/tmp"), "o/r".into(), f.ports(), cfg(3));
        let mut draft = pr(1);
        draft.is_draft = true;
        a.state.mine.prs = vec![draft.clone()];
        f.gh.pr.lock().unwrap().push_back(Ok(Some(draft)));
        a.perform(vec![Effect::Watch {
            number: 1,
            until: WatchUntil::NotDraft,
        }]);
        a.pump_blocking(1);
        assert_eq!(f.gh.calls(), vec!["fetch_pr 1"; 3]);
        // 上限に達したらその時点の結果を出す
        assert_eq!(a.state.pr(1).map(|p| p.is_draft), Some(true));
        assert!(a.state.syncing.is_empty());
    }

    #[test]
    fn watch_stops_on_error() {
        let f = Fakes::default();
        let mut a = app(&f);
        a.state.mine.prs = vec![pr(1)];
        f.gh.pr.lock().unwrap().push_back(Err("boom".into()));
        a.perform(vec![Effect::Watch {
            number: 1,
            until: WatchUntil::Gone,
        }]);
        a.pump_blocking(1);
        assert_eq!(f.gh.calls(), vec!["fetch_pr 1"]);
        assert_eq!(message(&a.state), ("#1 の再取得失敗: boom", true));
        assert!(a.state.pr(1).is_some());
    }

    #[test]
    fn edit_body_then_refetches_conversation() {
        let f = Fakes::default();
        let mut a = app(&f);
        let mut view = crate::app::state::PrView::new(&pr(1));
        view.fetching = false;
        view.saving_body = true;
        a.state.push(view);
        a.perform(vec![Effect::EditBody {
            number: 1,
            original: "old".into(),
            body: "new".into(),
        }]);
        a.pump_blocking(2);
        assert_eq!(
            f.gh.calls(),
            vec![r#"edit_body 1 "old" "new""#, "fetch_conversation 1"]
        );
        let v = a.state.pr_view().unwrap();
        assert!(!v.saving_body);
        assert_eq!(v.notice.as_deref(), Some("#1 の説明を更新した"));
    }

    #[test]
    fn fetch_diff_fills_pr_view() {
        let f = Fakes::default();
        let mut a = app(&f);
        *f.gh.diff.lock().unwrap() = Ok(crate::domain::diff::Diff::parse(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n",
        ));
        let mut view = crate::app::state::PrView::new(&pr(1));
        view.diff.fetching = true;
        a.state.push(view);
        a.perform(vec![Effect::FetchDiff(1)]);
        a.pump_blocking(1);
        assert_eq!(f.gh.calls(), vec!["fetch_diff 1"]);
        let v = a.state.pr_view().unwrap();
        assert!(!v.diff.fetching);
        assert_eq!(v.diff.diff.as_ref().map(|d| d.totals()), Some((1, 1)));
    }

    #[test]
    fn resolve_thread_reports_to_pr_view() {
        let f = Fakes::default();
        let mut a = app(&f);
        let mut view = crate::app::state::PrView::new(&pr(1));
        view.resolving = true;
        a.state.push(view);
        a.perform(vec![Effect::ResolveThread {
            number: 1,
            id: "T1".into(),
            resolve: true,
        }]);
        a.pump_blocking(1);
        assert_eq!(f.gh.calls(), vec!["resolve_thread T1 true"]);
        let v = a.state.pr_view().unwrap();
        assert!(!v.resolving);
        assert_eq!(v.notice.as_deref(), Some("スレッドを解決した"));
    }

    #[test]
    fn copy_success_is_info() {
        let f = Fakes::default();
        let mut a = app(&f);
        a.perform(vec![Effect::Copy("b1".into())]);
        assert_eq!(*f.desktop.copied.lock().unwrap(), vec!["b1"]);
        assert_eq!(message(&a.state), ("コピーした: b1", false));
    }

    #[test]
    fn copy_failure_is_error() {
        let f = Fakes::default();
        let mut a = app(&f);
        *f.desktop.fail.lock().unwrap() = Some("pbcopy: boom".into());
        a.perform(vec![Effect::Copy("b1".into())]);
        assert!(f.desktop.copied.lock().unwrap().is_empty());
        assert_eq!(message(&a.state), ("コピー失敗: pbcopy: boom", true));
    }

    #[test]
    fn open_url_failure_is_error() {
        let f = Fakes::default();
        let mut a = app(&f);
        a.perform(vec![Effect::OpenUrl("https://example.com".into())]);
        assert_eq!(
            *f.desktop.opened.lock().unwrap(),
            vec!["https://example.com"]
        );
        assert!(a.state.message.is_none());
        *f.desktop.fail.lock().unwrap() = Some("open: boom".into());
        a.perform(vec![Effect::OpenUrl("https://example.com".into())]);
        assert_eq!(message(&a.state), ("open: boom", true));
    }

    #[test]
    fn save_cache_writes_snapshot() {
        let f = Fakes::default();
        *f.git.local.lock().unwrap() = tabs(&[("a", "q1"), ("b", "q2")]);
        let mut a = app(&f);
        a.state.mine.prs = vec![pr(1), pr(2)];
        a.state.mine.fetched_at = Some(at(100));
        a.state.custom[0].list.prs = vec![pr(7)];
        a.state.custom[0].list.fetched_at = Some(at(300));
        a.perform(vec![Effect::SaveCache]);
        let saved = f.cache.cache.lock().unwrap().clone().expect("saved");
        assert_eq!(json(&saved), json(&snapshot(&a.state)));
        assert_eq!(numbers(&saved.prs), vec![1, 2]);
        // 未取得のレビュータブと追加のタブは書かない
        assert!(saved.reviews.is_none());
        let queries: Vec<&str> = saved.custom.iter().map(|c| c.query.as_str()).collect();
        assert_eq!(queries, vec!["q1"]);
    }

    #[test]
    fn with_ports_hydrates_from_cache() {
        let f = Fakes::default();
        *f.git.local.lock().unwrap() = tabs(&[("a", "q1"), ("b", "q2")]);
        *f.cache.cache.lock().unwrap() = Some(Cache {
            fetched_at: at(100),
            prs: vec![pr(1)],
            devin_sessions: vec![],
            reviews: Some((at(200), vec![pr(3)])),
            custom: vec![
                CustomCache {
                    query: "q1".into(),
                    fetched_at: at(300),
                    prs: vec![pr(5)],
                },
                // 設定から消えたクエリは戻さない
                CustomCache {
                    query: "old".into(),
                    fetched_at: at(400),
                    prs: vec![pr(6)],
                },
            ],
            linear: vec![],
        });
        let a = app(&f);
        let s = &a.state;
        assert_eq!(numbers(&s.mine.prs), vec![1]);
        assert_eq!(s.mine.fetched_at, Some(at(100)));
        assert!(s.mine.from_cache);
        assert_eq!(numbers(&s.review.prs), vec![3]);
        assert_eq!(s.review.fetched_at, Some(at(200)));
        assert!(s.review.from_cache);
        assert_eq!(numbers(&s.custom[0].list.prs), vec![5]);
        assert_eq!(s.custom[0].list.fetched_at, Some(at(300)));
        assert!(s.custom[0].list.from_cache);
        assert!(s.custom[1].list.prs.is_empty());
        assert!(s.custom[1].list.fetched_at.is_none());
        assert!(!s.custom[1].list.from_cache);
        // with_ports は取得を始めない
        assert!(f.gh.calls().is_empty());
        assert!(!s.mine.loading);
    }

    #[test]
    fn apply_cache_then_snapshot_round_trips() {
        let c = Cache {
            fetched_at: at(100),
            prs: vec![pr(1), pr(2)],
            devin_sessions: vec![],
            reviews: Some((at(200), vec![pr(3)])),
            custom: vec![CustomCache {
                query: "q1".into(),
                fetched_at: at(300),
                prs: vec![pr(5)],
            }],
            linear: vec![LinearCache {
                filter: "assignee:me".into(),
                fetched_at: at(500),
                issues: vec![Issue::fixture("A-1", &["https://github.com/o/r/pull/7"])],
                prs: vec![pr(7)],
            }],
        };
        let mut local = tabs(&[("a", "q1")]);
        local.linear_tabs = vec![TabQuery {
            name: "自分".into(),
            query: "assignee:me".into(),
        }];
        let mut s = AppState::new(PathBuf::from("/tmp"), "o/r".into(), local);
        apply_cache(&mut s, c.clone());
        assert_eq!(json(&snapshot(&s)), json(&c));
    }

    fn linear_app(f: &Fakes, token: bool) -> App {
        let local = LocalState {
            linear: token.then(|| LinearConfig { token: "t".into() }),
            linear_tabs: vec![TabQuery {
                name: "自分".into(),
                query: "assignee:me is:open".into(),
            }],
            ..LocalState::default()
        };
        *f.git.local.lock().unwrap() = local;
        app(f)
    }

    #[test]
    fn fetch_linear_links_open_prs_of_the_repo() {
        let f = Fakes::default();
        *f.linear.issues.lock().unwrap() = Ok(vec![
            Issue::fixture(
                "A-1",
                &[
                    "https://github.com/o/r/pull/2",
                    "https://github.com/o/r/pull/1",
                    "https://github.com/o/other/pull/9",
                ],
            ),
            Issue::fixture("A-2", &[]),
        ]);
        // #2 は merge 済みなので返らない
        *f.gh.open_prs.lock().unwrap() = Ok(vec![pr(1)]);
        let mut a = linear_app(&f, true);
        let effects = crate::app::update::refresh(&mut a.state);
        assert!(effects.contains(&Effect::FetchLinear(0)));
        a.perform(vec![Effect::FetchLinear(0)]);
        a.pump_blocking(1);
        assert_eq!(
            *f.linear.calls.lock().unwrap(),
            vec!["fetch_issues assignee:me is:open"]
        );
        assert!(f.gh.calls().contains(&"fetch_open_prs [1, 2]".to_string()));
        let list = &a.state.linear[0].list;
        assert!(!list.loading && list.error.is_none());
        let issues = list.issues.as_ref().unwrap();
        assert_eq!(
            issues[0]
                .linked
                .iter()
                .map(|l| l.number)
                .collect::<Vec<_>>(),
            vec![1]
        );
        assert_eq!(numbers(&list.prs), vec![1]);
        let saved = f.cache.cache.lock().unwrap().clone().expect("saved");
        assert_eq!(saved.linear[0].filter, "assignee:me is:open");
        assert_eq!(saved.linear[0].issues.len(), 2);
    }

    #[test]
    fn fetch_linear_skips_github_without_prs() {
        let f = Fakes::default();
        *f.linear.issues.lock().unwrap() = Ok(vec![Issue::fixture("A-1", &[])]);
        let mut a = linear_app(&f, true);
        a.perform(vec![Effect::FetchLinear(0)]);
        a.pump_blocking(1);
        assert!(f.gh.calls().is_empty());
        assert_eq!(a.state.linear[0].list.issues.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn linear_errors_go_to_the_tab() {
        let f = Fakes::default();
        *f.linear.issues.lock().unwrap() = Err("絞り込みの解釈失敗: foo: は使えない".into());
        let mut a = linear_app(&f, true);
        a.state.linear[0].list.loading = true;
        a.perform(vec![Effect::FetchLinear(0)]);
        a.pump_blocking(1);
        let list = &a.state.linear[0].list;
        assert!(!list.loading);
        assert_eq!(
            list.error.as_deref(),
            Some("取得失敗: 絞り込みの解釈失敗: foo: は使えない")
        );
        // 自分タブのフッターには出さない
        assert!(a.state.message.is_none());
    }

    #[test]
    fn linear_without_token_does_not_fetch() {
        let f = Fakes::default();
        let mut a = linear_app(&f, false);
        let effects = crate::app::update::refresh(&mut a.state);
        assert!(!effects.contains(&Effect::FetchLinear(0)));
        let list = &a.state.linear[0].list;
        assert!(!list.loading);
        assert!(
            list.error
                .as_deref()
                .unwrap()
                .contains("prtui.linear-token")
        );
    }

    #[test]
    fn fetch_updates_mine() {
        let f = Fakes::default();
        let mut a = app(&f);
        a.state.mine.prs = vec![pr(1)];
        a.state.mine.loading = true;
        *f.gh.prs.lock().unwrap() = Ok(vec![pr(2), pr(3)]);
        f.git.local.lock().unwrap().current_branch = "b2".into();
        a.perform(vec![Effect::Fetch]);
        // LocalState は同期で読み直す
        assert_eq!(a.state.local.current_branch, "b2");
        a.pump_blocking(1);
        assert_eq!(f.gh.calls(), vec!["fetch_prs"]);
        assert!(!a.state.mine.loading);
        assert_eq!(numbers(&a.state.mine.prs), vec![2, 3]);
        let saved = f.cache.cache.lock().unwrap().clone().expect("saved");
        assert_eq!(numbers(&saved.prs), vec![2, 3]);
    }

    #[test]
    fn editor_command_uses_config_or_env() {
        assert_eq!(
            super::editor_command(None, "/tmp/a b.md"),
            [
                "sh",
                "-c",
                "${VISUAL:-${EDITOR:-vi}} \"$1\"",
                "sh",
                "/tmp/a b.md"
            ]
        );
        assert_eq!(
            super::editor_command(Some("code --wait"), "/tmp/a.md"),
            ["sh", "-c", "code --wait \"$1\"", "sh", "/tmp/a.md"]
        );
    }
}
