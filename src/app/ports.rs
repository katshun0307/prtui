//! runtime が外とやりとりする口. 実装は adapters.rs で infra に繋ぎ, テストでは fake に差し替える.
//! スレッドに渡すので `Send + Sync + 'static` にする

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, Utc};

use crate::domain::cache::Cache;
use crate::domain::claude::{ClaudeSession, Links, LiveSession};
use crate::domain::conversation::{Conversation, ReviewAction};
use crate::domain::devin::{DevinConfig, DevinMessage, DevinSession};
use crate::domain::diff::Diff;
use crate::domain::issue::{Issue, LinearConfig};
use crate::domain::label::Label;
use crate::domain::local::LocalState;
use crate::domain::merge::{MergeMethod, MergeOutcome, MergeSettings};
use crate::domain::op::PrOp;
use crate::domain::pr::Pr;

/// GitHub. 対象の repo と gh を実行するディレクトリは実装が持つ.
/// `fetch_*` は gh.rs と同じく並べ終えた一覧を返す (自分タブは `arrange`, レビュータブは
/// `arrange_reviews`, 追加のタブは `arrange_flat`)
pub trait Github: Send + Sync + 'static {
    fn fetch_prs(&self) -> Result<Vec<Pr>>;
    fn fetch_reviews(&self) -> Result<Vec<Pr>>;
    fn fetch_custom(&self, query: &str) -> Result<Vec<Pr>>;
    /// Linear タブの issue に紐づく PR. numbers のうち open のものを番号の昇順で返す
    fn fetch_open_prs(&self, numbers: &[u64]) -> Result<Vec<Pr>>;
    /// open でなくなっていれば None
    fn fetch_pr(&self, number: u64) -> Result<Option<Pr>>;
    /// PR ビューの説明とコメント. open でない PR も取れる
    fn fetch_conversation(&self, number: u64) -> Result<Conversation>;
    /// PR ビューの diff. open でない PR も取れる
    fn fetch_diff(&self, number: u64) -> Result<Diff>;
    /// 行へのスレッドを解決する. resolve が false なら未解決に戻す
    fn resolve_thread(&self, id: &str, resolve: bool) -> Result<()>;
    fn submit_review(&self, number: u64, action: ReviewAction, body: &str) -> Result<String>;
    /// 説明を body に書き換える. GitHub 側の説明が original から変わっていればエラーにして書き換えない
    fn edit_body(&self, number: u64, original: &str, body: &str) -> Result<String>;
    fn update_branch(&self, number: u64, head_oid: &str) -> Result<String>;
    fn checkout(&self, number: u64, force: bool) -> Result<String>;
    fn change_state(&self, number: u64, op: PrOp) -> Result<String>;
    /// repo で許可されたマージ方法
    fn fetch_merge_settings(&self) -> Result<MergeSettings>;
    /// マージを頼み, 終わるまで待つ. head が head_oid から動いていればマージせずにエラーにする
    fn merge(&self, number: u64, method: MergeMethod, head_oid: &str) -> Result<MergeOutcome>;
    fn request_reviews(&self, number: u64, targets: &[String]) -> Result<String>;
    fn view_web(&self, number: u64) -> Result<()>;
    /// repo のラベル全件
    fn fetch_labels(&self) -> Result<Vec<Label>>;
    fn edit_labels(&self, number: u64, add: &[String], remove: &[String]) -> Result<String>;
    /// Linear の bot のコメントに見つからなければ None
    fn linear_review_url(&self, number: u64) -> Result<Option<String>>;
}

/// メイン checkout のブランチと git config
pub trait Git: Send + Sync + 'static {
    fn read_local_state(&self) -> Result<LocalState>;
    /// Claude Code のセッションを動かす PR の worktree. 無ければ作って PR を checkout する.
    /// あって head 以外を checkout していればエラー
    fn pr_worktree(&self, number: u64, head: &str) -> Result<PathBuf>;
    /// メイン checkout 以外の worktree
    fn linked_worktrees(&self) -> Result<Vec<PathBuf>>;
    /// 未コミットの変更か untracked のファイルがあればエラーにして消さない
    fn remove_worktree(&self, path: &Path) -> Result<()>;
}

/// Devin API. session 一覧を絞る repo は実装が持つ
pub trait Devin: Send + Sync + 'static {
    /// repo の session のうち since 以降に更新されたもの
    fn fetch_sessions(&self, cfg: &DevinConfig, since: DateTime<Utc>) -> Result<Vec<DevinSession>>;
    fn fetch_messages(&self, cfg: &DevinConfig, id: &str) -> Result<Vec<DevinMessage>>;
    /// 送信後の session を返す
    fn send_message(&self, cfg: &DevinConfig, id: &str, text: &str) -> Result<DevinSession>;
}

/// Linear API. issue の attachment を絞る repo は実装が持つ
pub trait Linear: Send + Sync + 'static {
    /// filter (`prtui.linear-tab` の `名前=` の後ろ) に当たる issue. 解釈できなければエラー
    fn fetch_issues(&self, cfg: &LinearConfig, filter: &str) -> Result<Vec<Issue>>;
}

/// ローカルの Claude Code の記録. repo のメイン checkout と repo 名は実装が持つ
pub trait ClaudeLocal: Send + Sync + 'static {
    /// repo のセッション
    fn scan(&self) -> Result<Vec<ClaudeSession>>;
    /// 起動中のセッション. repo の外のものも含む
    fn live(&self) -> Result<Vec<LiveSession>>;
    /// prtui で付けた紐づけ. ファイルが無ければ空, 読めなければエラー
    fn load_links(&self) -> Result<Links>;
    fn save_links(&self, links: &Links) -> Result<()>;
    /// 新しいセッションの ID (UUID)
    fn new_session_id(&self) -> Result<String>;
}

/// PR 一覧のキャッシュ
pub trait CacheStore: Send + Sync + 'static {
    /// 無い, 読めないときは None
    fn load(&self) -> Option<Cache>;
    fn save(&self, cache: &Cache) -> Result<()>;
}

/// ブラウザとクリップボード
pub trait Desktop: Send + Sync + 'static {
    fn open_url(&self, url: &str) -> Result<()>;
    fn copy(&self, text: &str) -> Result<()>;
}

#[derive(Clone)]
pub struct Ports {
    pub gh: Arc<dyn Github>,
    pub git: Arc<dyn Git>,
    pub devin: Arc<dyn Devin>,
    pub linear: Arc<dyn Linear>,
    pub claude: Arc<dyn ClaudeLocal>,
    pub cache: Arc<dyn CacheStore>,
    pub desktop: Arc<dyn Desktop>,
}

/// runtime の待ち時間と期間
#[derive(Clone, Copy)]
pub struct RuntimeConfig {
    /// 操作の反映を待って PR を取り直す間隔と回数. update-branch は GitHub 側で非同期に merge される
    pub watch_interval: Duration,
    pub watch_tries: usize,
    /// Devin session 一覧を取る期間
    pub sessions_since_days: i64,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            watch_interval: Duration::from_secs(2),
            watch_tries: 10,
            sessions_since_days: 30,
        }
    }
}

/// テスト用の手書きの fake. 返す結果は Mutex に入れて差し替え, 呼び出しは記録する.
/// `anyhow::Error` は Clone できないので, 結果は `Result<_, String>` で持つ
#[cfg(test)]
pub(crate) mod fake {
    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use anyhow::{Result, anyhow};
    use chrono::{DateTime, Utc};

    use super::{CacheStore, ClaudeLocal, Desktop, Devin, Git, Github, Linear, Ports};
    use crate::domain::cache::Cache;
    use crate::domain::claude::{ClaudeSession, Links, LiveSession};
    use crate::domain::conversation::{Conversation, ReviewAction};
    use crate::domain::devin::{DevinConfig, DevinMessage, DevinSession};
    use crate::domain::diff::Diff;
    use crate::domain::issue::{Issue, LinearConfig};
    use crate::domain::label::Label;
    use crate::domain::local::LocalState;
    use crate::domain::merge::{MergeMethod, MergeOutcome, MergeSettings};
    use crate::domain::op::PrOp;
    use crate::domain::pr::Pr;

    fn cloned<T: Clone>(r: &Mutex<Result<T, String>>) -> Result<T> {
        r.lock().unwrap().clone().map_err(|e| anyhow!(e))
    }

    pub struct FakeGh {
        /// 呼ばれた順の `<関数名> <引数>`
        pub calls: Mutex<Vec<String>>,
        pub prs: Mutex<Result<Vec<Pr>, String>>,
        pub reviews: Mutex<Result<Vec<Pr>, String>>,
        pub custom: Mutex<Result<Vec<Pr>, String>>,
        /// `fetch_open_prs` の結果. 頼まれた番号のものだけを返す
        pub open_prs: Mutex<Result<Vec<Pr>, String>>,
        /// `fetch_pr` が順に返す結果. 最後の 1 つは使い切らずに返し続ける. 空なら Ok(None)
        pub pr: Mutex<VecDeque<Result<Option<Pr>, String>>>,
        /// checkout が先に順に返すエラー. 空なら `op` を返す
        pub checkout_errors: Mutex<VecDeque<String>>,
        /// update_branch, checkout, change_state, request_reviews, view_web, edit_labels,
        /// submit_review, edit_body, resolve_thread の結果
        pub op: Mutex<Result<String, String>>,
        pub linear: Mutex<Result<Option<String>, String>>,
        pub labels: Mutex<Result<Vec<Label>, String>>,
        pub conversation: Mutex<Result<Conversation, String>>,
        pub diff: Mutex<Result<Diff, String>>,
        pub merge_settings: Mutex<Result<MergeSettings, String>>,
        pub merge: Mutex<Result<MergeOutcome, String>>,
    }

    impl Default for FakeGh {
        fn default() -> Self {
            Self {
                calls: Mutex::default(),
                prs: Mutex::new(Ok(vec![])),
                reviews: Mutex::new(Ok(vec![])),
                custom: Mutex::new(Ok(vec![])),
                open_prs: Mutex::new(Ok(vec![])),
                pr: Mutex::default(),
                checkout_errors: Mutex::default(),
                op: Mutex::new(Ok(String::new())),
                linear: Mutex::new(Ok(None)),
                labels: Mutex::new(Ok(vec![])),
                conversation: Mutex::new(Err("説明とコメントが未設定".into())),
                diff: Mutex::new(Err("diff が未設定".into())),
                merge_settings: Mutex::new(Ok(MergeSettings::new(
                    MergeMethod::ALL.to_vec(),
                    Some(MergeMethod::Squash),
                ))),
                merge: Mutex::new(Ok(MergeOutcome::Merged)),
            }
        }
    }

    impl FakeGh {
        fn record(&self, call: String) {
            self.calls.lock().unwrap().push(call);
        }

        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Github for FakeGh {
        fn fetch_prs(&self) -> Result<Vec<Pr>> {
            self.record("fetch_prs".into());
            cloned(&self.prs)
        }

        fn fetch_reviews(&self) -> Result<Vec<Pr>> {
            self.record("fetch_reviews".into());
            cloned(&self.reviews)
        }

        fn fetch_custom(&self, query: &str) -> Result<Vec<Pr>> {
            self.record(format!("fetch_custom {query}"));
            cloned(&self.custom)
        }

        fn fetch_open_prs(&self, numbers: &[u64]) -> Result<Vec<Pr>> {
            self.record(format!("fetch_open_prs {numbers:?}"));
            let prs = cloned(&self.open_prs)?;
            Ok(prs
                .into_iter()
                .filter(|p| numbers.contains(&p.number))
                .collect())
        }

        fn fetch_pr(&self, number: u64) -> Result<Option<Pr>> {
            self.record(format!("fetch_pr {number}"));
            let mut q = self.pr.lock().unwrap();
            let res = if q.len() > 1 {
                q.pop_front()
            } else {
                q.front().cloned()
            };
            res.unwrap_or(Ok(None)).map_err(|e| anyhow!(e))
        }

        fn fetch_conversation(&self, number: u64) -> Result<Conversation> {
            self.record(format!("fetch_conversation {number}"));
            cloned(&self.conversation)
        }

        fn fetch_diff(&self, number: u64) -> Result<Diff> {
            self.record(format!("fetch_diff {number}"));
            cloned(&self.diff)
        }

        fn resolve_thread(&self, id: &str, resolve: bool) -> Result<()> {
            self.record(format!("resolve_thread {id} {resolve}"));
            cloned(&self.op).map(drop)
        }

        fn submit_review(&self, number: u64, action: ReviewAction, body: &str) -> Result<String> {
            self.record(format!("submit_review {number} {action:?} {body}"));
            cloned(&self.op)
        }

        fn edit_body(&self, number: u64, original: &str, body: &str) -> Result<String> {
            self.record(format!("edit_body {number} {original:?} {body:?}"));
            cloned(&self.op)
        }

        fn update_branch(&self, number: u64, head_oid: &str) -> Result<String> {
            self.record(format!("update_branch {number} {head_oid}"));
            cloned(&self.op)
        }

        fn checkout(&self, number: u64, force: bool) -> Result<String> {
            self.record(format!("checkout {number} {force}"));
            match self.checkout_errors.lock().unwrap().pop_front() {
                Some(e) => Err(anyhow!(e)),
                None => cloned(&self.op),
            }
        }

        fn change_state(&self, number: u64, op: PrOp) -> Result<String> {
            self.record(format!("change_state {number} {op:?}"));
            cloned(&self.op)
        }

        fn fetch_merge_settings(&self) -> Result<MergeSettings> {
            self.record("fetch_merge_settings".into());
            cloned(&self.merge_settings)
        }

        fn merge(&self, number: u64, method: MergeMethod, head_oid: &str) -> Result<MergeOutcome> {
            self.record(format!("merge {number} {method:?} {head_oid}"));
            cloned(&self.merge)
        }

        fn request_reviews(&self, number: u64, targets: &[String]) -> Result<String> {
            self.record(format!("request_reviews {number} {}", targets.join(",")));
            cloned(&self.op)
        }

        fn view_web(&self, number: u64) -> Result<()> {
            self.record(format!("view_web {number}"));
            cloned(&self.op).map(drop)
        }

        fn linear_review_url(&self, number: u64) -> Result<Option<String>> {
            self.record(format!("linear_review_url {number}"));
            cloned(&self.linear)
        }

        fn fetch_labels(&self) -> Result<Vec<Label>> {
            self.record("fetch_labels".into());
            cloned(&self.labels)
        }

        fn edit_labels(&self, number: u64, add: &[String], remove: &[String]) -> Result<String> {
            self.record(format!(
                "edit_labels {number} +{} -{}",
                add.join(","),
                remove.join(",")
            ));
            cloned(&self.op)
        }
    }

    #[derive(Default)]
    pub struct FakeGit {
        pub local: Mutex<LocalState>,
        /// 呼ばれた `pr_worktree <n> <head>`
        pub worktrees: Mutex<Vec<String>>,
        /// Some なら pr_worktree はこの dir を返す
        pub worktree_dir: Mutex<Option<std::path::PathBuf>>,
        /// linked_worktrees が返す worktree. remove_worktree で消える
        pub linked: Mutex<Vec<std::path::PathBuf>>,
        /// Some なら remove_worktree はこのエラーを返して消さない
        pub remove_error: Mutex<Option<String>>,
        /// 呼ばれた `remove_worktree <path>`
        pub removed: Mutex<Vec<String>>,
    }

    impl Git for FakeGit {
        fn read_local_state(&self) -> Result<LocalState> {
            Ok(self.local.lock().unwrap().clone())
        }

        /// `worktree_dir` か `/tmp/.claude/worktrees/pr-<n>` を返す
        fn pr_worktree(&self, number: u64, head: &str) -> Result<std::path::PathBuf> {
            self.worktrees
                .lock()
                .unwrap()
                .push(format!("pr_worktree {number} {head}"));
            Ok(self
                .worktree_dir
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| format!("/tmp/.claude/worktrees/pr-{number}").into()))
        }

        fn linked_worktrees(&self) -> Result<Vec<std::path::PathBuf>> {
            Ok(self.linked.lock().unwrap().clone())
        }

        fn remove_worktree(&self, path: &Path) -> Result<()> {
            self.removed
                .lock()
                .unwrap()
                .push(format!("remove_worktree {}", path.display()));
            if let Some(e) = self.remove_error.lock().unwrap().clone() {
                return Err(anyhow!(e));
            }
            self.linked.lock().unwrap().retain(|w| w != path);
            Ok(())
        }
    }

    pub struct FakeDevin {
        pub calls: Mutex<Vec<String>>,
        pub sessions: Mutex<Result<Vec<DevinSession>, String>>,
        pub messages: Mutex<Result<Vec<DevinMessage>, String>>,
        pub sent: Mutex<Result<DevinSession, String>>,
    }

    impl Default for FakeDevin {
        fn default() -> Self {
            Self {
                calls: Mutex::default(),
                sessions: Mutex::new(Ok(vec![])),
                messages: Mutex::new(Ok(vec![])),
                sent: Mutex::new(Err("送信結果が未設定".into())),
            }
        }
    }

    impl FakeDevin {
        fn record(&self, call: String) {
            self.calls.lock().unwrap().push(call);
        }
    }

    impl Devin for FakeDevin {
        fn fetch_sessions(
            &self,
            _: &DevinConfig,
            since: DateTime<Utc>,
        ) -> Result<Vec<DevinSession>> {
            self.record(format!("fetch_sessions {}", since.timestamp()));
            cloned(&self.sessions)
        }

        fn fetch_messages(&self, _: &DevinConfig, id: &str) -> Result<Vec<DevinMessage>> {
            self.record(format!("fetch_messages {id}"));
            cloned(&self.messages)
        }

        fn send_message(&self, _: &DevinConfig, id: &str, text: &str) -> Result<DevinSession> {
            self.record(format!("send_message {id} {text}"));
            cloned(&self.sent)
        }
    }

    pub struct FakeLinear {
        pub calls: Mutex<Vec<String>>,
        pub issues: Mutex<Result<Vec<Issue>, String>>,
    }

    impl Default for FakeLinear {
        fn default() -> Self {
            Self {
                calls: Mutex::default(),
                issues: Mutex::new(Ok(vec![])),
            }
        }
    }

    pub struct FakeClaude {
        pub calls: Mutex<Vec<String>>,
        pub sessions: Mutex<Result<Vec<ClaudeSession>, String>>,
        pub live: Mutex<Result<Vec<LiveSession>, String>>,
        pub links: Mutex<Result<Links, String>>,
    }

    impl Default for FakeClaude {
        fn default() -> Self {
            Self {
                calls: Mutex::default(),
                sessions: Mutex::new(Ok(vec![])),
                live: Mutex::new(Ok(vec![])),
                links: Mutex::new(Ok(Links::default())),
            }
        }
    }

    impl Linear for FakeLinear {
        fn fetch_issues(&self, _: &LinearConfig, filter: &str) -> Result<Vec<Issue>> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("fetch_issues {filter}"));
            cloned(&self.issues)
        }
    }

    impl ClaudeLocal for FakeClaude {
        fn scan(&self) -> Result<Vec<ClaudeSession>> {
            self.calls.lock().unwrap().push("scan".into());
            cloned(&self.sessions)
        }

        fn live(&self) -> Result<Vec<LiveSession>> {
            self.calls.lock().unwrap().push("live".into());
            cloned(&self.live)
        }

        fn load_links(&self) -> Result<Links> {
            cloned(&self.links)
        }

        fn save_links(&self, links: &Links) -> Result<()> {
            self.calls.lock().unwrap().push("save_links".into());
            *self.links.lock().unwrap() = Ok(links.clone());
            Ok(())
        }

        fn new_session_id(&self) -> Result<String> {
            Ok("new-id".into())
        }
    }

    /// ファイルの代わりにメモリに持つキャッシュ
    #[derive(Default)]
    pub struct MemCache {
        pub cache: Mutex<Option<Cache>>,
    }

    impl CacheStore for MemCache {
        fn load(&self) -> Option<Cache> {
            self.cache.lock().unwrap().clone()
        }

        fn save(&self, cache: &Cache) -> Result<()> {
            *self.cache.lock().unwrap() = Some(cache.clone());
            Ok(())
        }
    }

    #[derive(Default)]
    pub struct FakeDesktop {
        pub opened: Mutex<Vec<String>>,
        pub copied: Mutex<Vec<String>>,
        /// Some ならこのメッセージで失敗させる
        pub fail: Mutex<Option<String>>,
    }

    impl FakeDesktop {
        fn check(&self) -> Result<()> {
            match self.fail.lock().unwrap().as_ref() {
                Some(e) => Err(anyhow!(e.clone())),
                None => Ok(()),
            }
        }
    }

    impl Desktop for FakeDesktop {
        fn open_url(&self, url: &str) -> Result<()> {
            self.check()?;
            self.opened.lock().unwrap().push(url.into());
            Ok(())
        }

        fn copy(&self, text: &str) -> Result<()> {
            self.check()?;
            self.copied.lock().unwrap().push(text.into());
            Ok(())
        }
    }

    /// fake 一式. `ports` で App に渡し, テストからは各 fake を直接見る
    #[derive(Default)]
    pub struct Fakes {
        pub gh: Arc<FakeGh>,
        pub git: Arc<FakeGit>,
        pub devin: Arc<FakeDevin>,
        pub linear: Arc<FakeLinear>,
        pub claude: Arc<FakeClaude>,
        pub cache: Arc<MemCache>,
        pub desktop: Arc<FakeDesktop>,
    }

    impl Fakes {
        pub fn ports(&self) -> Ports {
            Ports {
                gh: self.gh.clone(),
                git: self.git.clone(),
                devin: self.devin.clone(),
                linear: self.linear.clone(),
                claude: self.claude.clone(),
                cache: self.cache.clone(),
                desktop: self.desktop.clone(),
            }
        }
    }
}
