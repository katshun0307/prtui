use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

use chrono::{DateTime, Utc};
use ratatui::widgets::{ListState, TableState};

use crate::domain::claude::{
    ClaudeSession, Linked, Links, LiveSession, PrRef, attach_choices, sessions_for,
};
use crate::domain::conversation::{Conversation, ReviewAction};
use crate::domain::copy::CopyItem;
use crate::domain::devin::{DevinMessage, DevinSession, session_for};
use crate::domain::diff::Diff;
use crate::domain::issue::Issue;
use crate::domain::label::{Label, label_choices};
use crate::domain::local::LocalState;
use crate::domain::merge::MergeSettings;
use crate::domain::op::PrOp;
use crate::domain::pr::Pr;
use crate::domain::review::{ReviewerChoice, reviewer_choices};

pub struct Message {
    pub text: String,
    pub is_error: bool,
}

/// Devin session との会話ビュー. session 本体は `AppState::devin_sessions` から引く
#[derive(Debug, Default)]
pub struct ChatView {
    pub session_id: String,
    /// 開いたときの PR 番号. 一覧の選択は PR が消えるとずれるので持っておく
    pub number: u64,
    pub messages: Vec<DevinMessage>,
    /// 1 度でもメッセージを取得できた
    pub loaded: bool,
    /// メッセージを取得中. ポーリングを 1 本に絞る
    pub fetching: bool,
    /// 最後にメッセージの取得を出した時刻. None なら次の tick で取る
    pub last_poll: Option<Instant>,
    /// 先頭からの表示位置. None なら末尾に追従する
    pub scroll: Option<usize>,
    /// 描画が書く. 末尾を表示するときの scroll
    pub max_scroll: usize,
    /// 描画が書く. メッセージ欄の高さ
    pub viewport_height: u16,
    /// 1 行入力中
    pub typing: bool,
    /// 書きかけのメッセージ. 送信が成功するまで消さない. 書き換えるときは `set_draft` で cursor も合わせる
    pub draft: String,
    /// draft の中の入力位置. 先頭からの文字数 (byte ではない)
    pub cursor: usize,
    pub sending: bool,
    /// 会話ビューのフッターに出すエラー
    pub error: Option<String>,
}

impl ChatView {
    pub fn new(session_id: String, number: u64) -> Self {
        Self {
            session_id,
            number,
            ..Default::default()
        }
    }

    /// draft を差し替え, 入力位置を末尾に置く
    pub fn set_draft(&mut self, draft: String) {
        self.cursor = draft.chars().count();
        self.draft = draft;
    }
}

/// PR ビューでエディタに書かせているもの
#[derive(Debug, Clone, PartialEq)]
pub enum Composing {
    Review(ReviewAction),
    /// 説明の書き換え. original はエディタを開いたときの説明で, 変更と GitHub 側の更新の判定に使う
    Body {
        original: String,
    },
}

/// PR ビューのページ. `d` で切り替える
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PrPage {
    #[default]
    Conversation,
    Diff,
}

/// PR ビューの diff のページ. 初めて開いたときに取る
#[derive(Debug, Default)]
pub struct DiffPage {
    /// 取り直している間も前の内容を出す
    pub diff: Option<Diff>,
    pub fetching: bool,
    /// 先頭からの表示位置
    pub scroll: usize,
    /// 描画が書く. 末尾を表示するときの scroll
    pub max_scroll: usize,
    /// 行頭からの表示位置. 長い行は折り返さず横に送って読む
    pub x: usize,
    /// 描画が書く. 表示中の行の右端を出すときの x
    pub max_x: usize,
}

/// `p` で開く PR ビュー. PR の説明とコメントを全画面に出す. どのタブの PR でも開ける
#[derive(Debug, Default)]
pub struct PrView {
    pub number: u64,
    /// 以下はヘッダに出す, 開いたときの PR の値. 自分タブ以外の PR は `AppState::pr` で引けないので持っておく
    pub title: String,
    pub author: String,
    pub head: String,
    pub base: String,
    pub is_draft: bool,
    /// 取得した説明とコメント. 取り直している間も前の内容を出す
    pub conversation: Option<Conversation>,
    pub fetching: bool,
    /// PR ビューのフッターに出すエラー
    pub error: Option<String>,
    /// PR ビューのフッターに出す操作の結果. 次のキーで消す
    pub notice: Option<String>,
    /// `!` の後, 承認かコメントかのキー待ち
    pub choosing_review: bool,
    /// エディタで書いている. 戻った `Event::Composed` をレビューか説明の更新に使う
    pub composing: Option<Composing>,
    /// レビューを送信中
    pub submitting: bool,
    /// 説明を更新中
    pub saving_body: bool,
    /// `e` で書いた説明. 更新に失敗したら残し, 次の `e` でこれをエディタに渡す
    pub body_draft: Option<String>,
    /// 先頭からの表示位置
    pub scroll: usize,
    /// 描画が書く. 末尾を表示するときの scroll
    pub max_scroll: usize,
    /// 描画が書く. 本文の欄の高さ. 2 つのページで共通
    pub viewport_height: u16,
    /// `]`/`[` で選んだスレッドの ID. `x` で解決する
    pub thread: Option<String>,
    /// 描画が書く. 説明とコメントのページでの各スレッドの見出しの位置 (折り返した後の行).
    /// `Conversation::threads` と同じ順
    pub thread_rows: Vec<usize>,
    /// スレッドを解決中
    pub resolving: bool,
    /// 表示中のページ
    pub page: PrPage,
    pub diff: DiffPage,
}

impl PrView {
    /// レビューの送信, 説明の更新, スレッドの解決の最中. 閉じたり重ねたりしない
    pub fn is_sending(&self) -> bool {
        self.submitting || self.saving_body || self.resolving
    }

    pub fn new(pr: &Pr) -> Self {
        Self {
            number: pr.number,
            title: pr.title.clone(),
            author: pr.author.clone(),
            head: pr.head_ref_name.clone(),
            base: pr.base_ref_name.clone(),
            is_draft: pr.is_draft,
            fetching: true,
            ..Default::default()
        }
    }
}

/// `a` で開くラベルの選択画面. 自分タブの PR だけが対象
#[derive(Debug, Default)]
pub struct LabelMenu {
    pub number: u64,
    /// 開いたときに PR に付いていたラベル. 並びと差分の基準
    pub before: Vec<String>,
    /// 付いた状態にするラベル. Tab で切り替える
    pub chosen: Vec<String>,
    /// 絞り込みの入力
    pub query: String,
    /// 絞り込んだ選択肢の中の位置. スクロール位置は描画が書く
    pub list: ListState,
    /// ラベル一覧の取得失敗
    pub error: Option<String>,
}

impl LabelMenu {
    pub fn new(number: u64, labels: Vec<String>) -> Self {
        Self {
            number,
            chosen: labels.clone(),
            before: labels,
            list: ListState::default().with_selected(Some(0)),
            ..Default::default()
        }
    }
}

/// `R` で開く review 依頼の選択画面. 自分タブの Draft でない PR だけが対象
#[derive(Debug, Default)]
pub struct ReviewerMenu {
    pub number: u64,
    /// 依頼する login. Tab で切り替え, 組を選ぶとメンバーをまとめて足す
    pub chosen: Vec<String>,
    /// 絞り込みの入力
    pub query: String,
    /// 絞り込んだ選択肢の中の位置. スクロール位置は描画が書く
    pub list: ListState,
}

impl ReviewerMenu {
    pub fn new(number: u64) -> Self {
        Self {
            number,
            list: ListState::default().with_selected(Some(0)),
            ..Default::default()
        }
    }
}

/// `M` で開くマージの確認画面. Draft でもコンフリクトしてもいない, 自分タブの PR か
/// レビュータブで自分が assignee の PR が対象
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeMenu {
    pub number: u64,
    /// 開いたときの head. 確認画面で見た後に push された変更をマージしないよう, マージ API の `sha` に渡す
    pub head_oid: String,
}

/// `C` で開く Claude Code のセッションの選択画面. どのタブの PR でも開けるので, 紐づけに使う値を写して持つ
#[derive(Debug, Default)]
pub struct ClaudeMenu {
    pub pr: PrRef,
    pub title: String,
    /// 紐づくセッションの中の位置. 並びが変わってもセッションを選んだままにするよう `keep_cursor` で直す
    pub list: ListState,
    /// 選択画面の下に出すエラー
    pub error: Option<String>,
    /// `x` を 1 回押したセッション. もう一度 `x` で外す
    pub confirm_unlink: Option<String>,
}

impl ClaudeMenu {
    pub fn new(pr: &Pr) -> Self {
        Self {
            pr: PrRef::from(pr),
            title: pr.title.clone(),
            list: ListState::default().with_selected(Some(0)),
            error: None,
            confirm_unlink: None,
        }
    }
}

/// `C` の選択画面の `a` で開く, PR に紐づけるセッションの選択画面. 開いた `ClaudeMenu` の上に積む
#[derive(Debug, Default)]
pub struct ClaudePicker {
    pub pr: PrRef,
    /// 紐づけるセッション ID. Tab で切り替える
    pub chosen: Vec<String>,
    /// 絞り込みの入力
    pub query: String,
    pub list: ListState,
}

impl ClaudePicker {
    pub fn new(menu: &ClaudeMenu) -> Self {
        Self {
            pr: menu.pr.clone(),
            list: ListState::default().with_selected(Some(0)),
            ..Default::default()
        }
    }
}

/// ローカルの Claude Code のセッション
#[derive(Debug, Default)]
pub struct ClaudeState {
    /// repo のセッション. 読み直すまでは前の内容を出す
    pub sessions: Vec<ClaudeSession>,
    /// 起動中のセッション
    pub live: Vec<LiveSession>,
    pub scanning: bool,
    /// 読んでいる最中に読み直しを求められた. 終わったらもう一度読む
    pub rescan: bool,
    /// 一覧に無いので読み直しを出した起動中のセッション. jsonl の無いセッションで読み直しを繰り返さないため
    pub scanned_for: HashSet<String>,
    pub live_loading: bool,
    /// 最後に起動中のセッションを読みに出した時刻
    pub last_live: Option<Instant>,
    /// prtui で付けた紐づけと除外. 起動時に読み, 変えるたびにファイルを読み直して差分を当てる
    pub links: Links,
    /// 紐づけのファイルが読めなかった理由. 読めなかったファイルを上書きしないよう, その間は変えない
    pub links_error: Option<String>,
    /// `n` で新しいセッションの場所を用意している PR. 選択画面を開き直しても 2 つ目を出さない
    pub preparing: HashSet<u64>,
}

impl ClaudeState {
    /// 起動中のセッションの cwd
    pub fn live_cwds(&self) -> Vec<PathBuf> {
        self.live.iter().map(|s| s.cwd.clone()).collect()
    }
}

/// 一覧の上に重ねて開く画面. `AppState::screens` に開いた順に積む.
/// `Esc` は一番上を閉じて, その下の画面 (無ければ一覧) に戻る.
/// 開くのは高々数個なので, 大きさの違う variant を Box に入れずに持つ
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Screen {
    /// `p` で開く PR ビュー. 全画面
    PrView(PrView),
    /// `v` で開く Devin session の会話ビュー. 全画面
    Chat(ChatView),
    /// `c` で開くコピー選択画面の項目. 開いたときの PR から作る. ポップアップ
    Copy(Vec<CopyItem>),
    /// `a` で開くラベルの選択画面. ポップアップ
    Labels(LabelMenu),
    /// `R` で開く review 依頼の選択画面. ポップアップ
    Reviewers(ReviewerMenu),
    /// `M` で開くマージの確認画面. ポップアップ
    Merge(MergeMenu),
    /// `C` で開く Claude Code のセッションの選択画面. ポップアップ
    Claude(ClaudeMenu),
    /// `C` の選択画面の `a` で開く, 紐づけるセッションの選択画面. ポップアップ
    ClaudeAttach(ClaudePicker),
}

impl Screen {
    /// 下の画面を隠す全画面. ポップアップは下の画面の上に重ねて描く
    pub fn is_full(&self) -> bool {
        matches!(self, Screen::PrView(_) | Screen::Chat(_))
    }
}

/// `Screen` の種類ごとに, 積みの中で一番上にあるものを引く `$get` / `$get_mut` と,
/// 一番上がその種類のときだけ閉じて中身を返す `$pop`, `push` に渡すための `From` を作る
macro_rules! screen_accessors {
    ($($variant:ident: $ty:ty => $get:ident, $get_mut:ident, $pop:ident;)*) => {
        $(
            impl From<$ty> for Screen {
                fn from(v: $ty) -> Self {
                    Screen::$variant(v)
                }
            }
        )*

        impl AppState {
            $(
                #[allow(dead_code)]
                pub fn $get(&self) -> Option<&$ty> {
                    self.screens.iter().rev().find_map(|s| match s {
                        Screen::$variant(v) => Some(v),
                        _ => None,
                    })
                }

                #[allow(dead_code)]
                pub fn $get_mut(&mut self) -> Option<&mut $ty> {
                    self.screens.iter_mut().rev().find_map(|s| match s {
                        Screen::$variant(v) => Some(v),
                        _ => None,
                    })
                }

                /// 一番上が別の画面なら何もしない. 積みの途中を抜くと, その上に開いた画面が浮くため
                #[allow(dead_code)]
                pub fn $pop(&mut self) -> Option<$ty> {
                    match self.screens.pop() {
                        Some(Screen::$variant(v)) => Some(v),
                        other => {
                            self.screens.extend(other);
                            None
                        }
                    }
                }
            )*
        }
    };
}

screen_accessors! {
    PrView: PrView => pr_view, pr_view_mut, pop_pr_view;
    Chat: ChatView => chat, chat_mut, pop_chat;
    Copy: Vec<CopyItem> => copy_menu, copy_menu_mut, pop_copy_menu;
    Labels: LabelMenu => label_menu, label_menu_mut, pop_label_menu;
    Reviewers: ReviewerMenu => reviewer_menu, reviewer_menu_mut, pop_reviewer_menu;
    Merge: MergeMenu => merge_menu, merge_menu_mut, pop_merge_menu;
    Claude: ClaudeMenu => claude_menu, claude_menu_mut, pop_claude_menu;
    ClaudeAttach: ClaudePicker => claude_picker, claude_picker_mut, pop_claude_picker;
}

/// 一覧のタブ
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    /// 自分が author か assignee の PR
    #[default]
    Mine,
    /// 自分にレビューが依頼されているか, 自分がレビューした PR
    Review,
    /// git config `prtui.tab` で足したタブ. `AppState::custom` の位置
    Custom(usize),
    /// git config `prtui.linear-tab` で足した Linear の issue のタブ. `AppState::linear` の位置
    Linear(usize),
}

impl Tab {
    /// 他人の PR が混ざるタブ. PR を変える操作 (u, O, DD, XX, R, a, M) は自分タブでしか使わない.
    /// 例外として, 自分が assignee の PR はレビュータブでも M でマージできる
    pub fn is_readonly(self) -> bool {
        self != Tab::Mine
    }
}

/// git config `prtui.tab` で足したタブ. 設定は起動時に読んだものを使う
pub struct CustomTab {
    pub name: String,
    pub query: String,
    pub list: PrList,
}

/// git config `prtui.linear-tab` で足したタブ. 設定は起動時に読んだものを使う
pub struct LinearTab {
    pub name: String,
    /// Linear の絞り込み. 解釈は取得のときに行い, 失敗は一覧のエラーに出す
    pub filter: String,
    /// `issues` が Some の一覧. `prs` は issue に紐づく open PR
    pub list: PrList,
}

/// 一覧の 1 行. PR のタブは PR だけ, Linear タブは issue の直後にその PR を並べる
#[derive(Debug, Clone, Copy)]
pub enum ListRow<'a> {
    Issue(&'a Issue),
    /// depth は Linear タブで issue の下に字下げする段. PR のタブでは 0
    Pr {
        pr: &'a Pr,
        depth: usize,
    },
}

/// 一覧を差し替えた後も同じ行を選んだままにするための行の識別
#[derive(Debug, Clone, PartialEq, Eq)]
enum RowKey {
    Issue(String),
    Pr(u64),
}

impl ListRow<'_> {
    fn key(&self) -> RowKey {
        match self {
            ListRow::Issue(i) => RowKey::Issue(i.identifier.clone()),
            ListRow::Pr { pr, .. } => RowKey::Pr(pr.number),
        }
    }
}

/// タブ 1 つ分の一覧. 取得, 選択位置, 絞り込みはタブごとに持つ
#[derive(Default)]
pub struct PrList {
    pub prs: Vec<Pr>,
    /// Linear タブだけ Some. 行は issue と, その `linked` の順の PR になる
    pub issues: Option<Vec<Issue>>,
    pub table: TableState,
    pub draft_only: bool,
    /// `/` の検索語. 空なら絞り込まない. 当たり方は `Pr::matches`
    pub query: String,
    pub loading: bool,
    /// `prs` の全件を取得した時刻. キャッシュから読んだときはキャッシュを書いた時刻
    pub fetched_at: Option<DateTime<Utc>>,
    /// `prs` がキャッシュのままで, 起動後の取得がまだ終わっていない
    pub from_cache: bool,
    /// 直近の取得の失敗. このタブの一覧の上に出す
    pub error: Option<String>,
}

impl PrList {
    fn new() -> Self {
        Self {
            table: TableState::default().with_selected(0),
            ..Default::default()
        }
    }

    fn for_issues() -> Self {
        Self {
            issues: Some(Vec::new()),
            ..Self::new()
        }
    }

    pub fn visible(&self) -> Vec<&Pr> {
        self.prs
            .iter()
            .filter(|p| !self.draft_only || p.is_draft)
            .filter(|p| p.matches(&self.query))
            .collect()
    }

    /// 検索語を差し替え, 先頭の行を選ぶ
    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.table.select(Some(0));
    }

    /// 描画する行. Draft の絞り込みは PR の行にだけ効き, issue の行は残す.
    /// 検索語があるときは, issue か, その下に出す PR のどれかが当たる issue だけを残す
    pub fn rows(&self) -> Vec<ListRow<'_>> {
        let Some(issues) = &self.issues else {
            return self
                .visible()
                .into_iter()
                .map(|pr| ListRow::Pr { pr, depth: 0 })
                .collect();
        };
        let mut rows = Vec::new();
        for issue in issues {
            let prs: Vec<ListRow<'_>> = issue
                .linked
                .iter()
                .filter_map(|l| {
                    self.prs
                        .iter()
                        .find(|p| p.number == l.number && (!self.draft_only || p.is_draft))
                        .map(|pr| ListRow::Pr { pr, depth: l.depth })
                })
                .collect();
            let hit = issue.matches(&self.query)
                || prs
                    .iter()
                    .any(|r| matches!(r, ListRow::Pr { pr, .. } if pr.matches(&self.query)));
            if hit {
                rows.push(ListRow::Issue(issue));
                rows.extend(prs);
            }
        }
        rows
    }

    /// タブ欄に出す件数. Linear タブは issue の件数
    pub fn count(&self) -> usize {
        self.issues.as_ref().map_or(self.prs.len(), Vec::len)
    }

    pub fn selected_row(&self) -> Option<ListRow<'_>> {
        let i = self.table.selected()?;
        self.rows().get(i).copied()
    }

    /// 選択中の行の PR. issue の行なら None
    pub fn selected(&self) -> Option<&Pr> {
        match self.selected_row()? {
            ListRow::Pr { pr, .. } => Some(pr),
            ListRow::Issue(_) => None,
        }
    }

    /// 選択中の行の issue. PR の行なら None
    pub fn selected_issue(&self) -> Option<&Issue> {
        match self.selected_row()? {
            ListRow::Issue(i) => Some(i),
            ListRow::Pr { .. } => None,
        }
    }

    /// 一覧を差し替える. 並びが変わっても同じ PR を選んだままにする
    pub fn replace(&mut self, prs: Vec<Pr>) {
        let sel = self.selected_row().map(|r| r.key());
        self.prs = prs;
        self.reselect(sel);
    }

    /// 検索語を消す. 選んでいた行を選んだままにする
    pub fn clear_query(&mut self) {
        let sel = self.selected_row().map(|r| r.key());
        self.query.clear();
        self.reselect(sel);
    }

    /// Linear タブの一覧を差し替える. 並びが変わっても同じ行を選んだままにする
    pub fn replace_issues(&mut self, issues: Vec<Issue>, prs: Vec<Pr>) {
        let sel = self.selected_row().map(|r| r.key());
        self.issues = Some(issues);
        self.prs = prs;
        self.reselect(sel);
    }

    /// 絞り込みや並びが変わった後に, 選んでいた行がまだ見えていればそれを選ぶ
    fn reselect(&mut self, sel: Option<RowKey>) {
        if let Some(i) = sel.and_then(|k| self.rows().iter().position(|r| r.key() == k)) {
            self.table.select(Some(i));
        }
        self.clamp_selection();
    }

    /// 端を越えたら反対の端に回る
    pub fn move_by(&mut self, delta: isize) {
        let len = self.rows().len();
        if len == 0 {
            return;
        }
        let cur = self.table.selected().unwrap_or(0) as isize;
        self.table
            .select(Some((cur + delta).rem_euclid(len as isize) as usize));
    }

    pub fn clamp_selection(&mut self) {
        let len = self.rows().len();
        let cur = self.table.selected().unwrap_or(0);
        self.table.select(Some(cur.min(len.saturating_sub(1))));
    }
}

pub struct AppState {
    pub dir: PathBuf,
    pub repo: String,
    pub tab: Tab,
    /// 自分タブ. 操作 (u, O, DD, XX, R, a, M) と 1 件の取り直しはこちらだけが対象
    pub mine: PrList,
    pub review: PrList,
    /// 追加のタブ. 自分タブとレビュータブの後ろに並べる
    pub custom: Vec<CustomTab>,
    /// Linear のタブ. 追加のタブの後ろに並べる
    pub linear: Vec<LinearTab>,
    pub local: LocalState,
    pub message: Option<Message>,
    pub busy: Option<String>,
    /// base 取り込みの確認待ちの PR 番号と base ブランチ名
    pub confirm_update: Option<(u64, String)>,
    /// ローカルブランチが PR と分岐してチェックアウトできなかった PR 番号とブランチ名.
    /// y で PR の最新に reset する
    pub confirm_force_checkout: Option<(u64, String)>,
    /// PR のブランチを別の worktree が checkout していてチェックアウトできなかった PR 番号, `--force` を付けたか,
    /// その worktree. y で worktree を消してチェックアウトし直す
    pub confirm_remove_worktree: Option<(u64, bool, PathBuf)>,
    /// 2 回目のキー入力待ちの状態変更 (draft, close)
    pub confirm_op: Option<(u64, PrOp)>,
    /// `/` の検索語を入力中. 文字は今のタブの `PrList::query` に入れる
    pub searching: bool,
    /// 一覧の上に開いた画面. 後ろほど上. 空なら一覧を出す.
    /// 種類ごとの `pr_view()` や `label_menu()` は一番上にあるものを引く
    pub screens: Vec<Screen>,
    /// repo のラベル. 選択画面を開くたびに取り直す
    pub repo_labels: Vec<Label>,
    pub labels_loading: bool,
    /// repo で許可されたマージ方法. 確認画面を初めて開いたときに取り, 以後は取り直さない
    pub merge_settings: Option<MergeSettings>,
    pub merge_settings_loading: bool,
    pub last_fetch: Option<Instant>,
    /// 操作の反映を待って取り直している PR 番号
    pub syncing: HashSet<u64>,
    /// repo の Devin session. Devin を設定していなければ空
    pub devin_sessions: Vec<DevinSession>,
    /// Devin session 一覧を取得中. PR の取得 (`loading`) とは独立
    pub sessions_loading: bool,
    pub claude: ClaudeState,
}

impl AppState {
    pub fn new(dir: PathBuf, repo: String, local: LocalState) -> Self {
        Self {
            dir,
            repo,
            tab: Tab::Mine,
            mine: PrList::new(),
            review: PrList::new(),
            custom: local
                .tabs
                .iter()
                .map(|t| CustomTab {
                    name: t.name.clone(),
                    query: t.query.clone(),
                    list: PrList::new(),
                })
                .collect(),
            linear: local
                .linear_tabs
                .iter()
                .map(|t| LinearTab {
                    name: t.name.clone(),
                    filter: t.query.clone(),
                    list: PrList::for_issues(),
                })
                .collect(),
            local,
            message: None,
            busy: None,
            confirm_update: None,
            confirm_force_checkout: None,
            confirm_remove_worktree: None,
            confirm_op: None,
            searching: false,
            screens: Vec::new(),
            repo_labels: Vec::new(),
            labels_loading: false,
            merge_settings: None,
            merge_settings_loading: false,
            last_fetch: None,
            syncing: HashSet::new(),
            devin_sessions: Vec::new(),
            sessions_loading: false,
            claude: ClaudeState::default(),
        }
    }

    /// 画面を一番上に開く
    pub fn push(&mut self, screen: impl Into<Screen>) {
        self.screens.push(screen.into());
    }

    /// 一番上の画面を閉じて, その下の画面に戻る
    pub fn pop(&mut self) -> Option<Screen> {
        self.screens.pop()
    }

    /// 一番上の画面. 一覧なら None
    pub fn top(&self) -> Option<&Screen> {
        self.screens.last()
    }

    /// 積みの中の PR #n の PR ビュー. スレッドから届いた結果を, 一番上でなくても, 下に隠れていても反映する
    pub fn pr_view_for(&mut self, n: u64) -> Option<&mut PrView> {
        self.screens.iter_mut().rev().find_map(|s| match s {
            Screen::PrView(v) if v.number == n => Some(v),
            _ => None,
        })
    }

    /// 積みの中の session `id` の会話ビュー. `pr_view_for` と同じく下に隠れていても引く
    pub fn chat_for(&mut self, id: &str) -> Option<&mut ChatView> {
        self.screens.iter_mut().rev().find_map(|s| match s {
            Screen::Chat(c) if c.session_id == id => Some(c),
            _ => None,
        })
    }

    pub fn list(&self) -> &PrList {
        self.list_of(self.tab)
    }

    pub fn list_mut(&mut self) -> &mut PrList {
        match self.tab {
            Tab::Mine => &mut self.mine,
            Tab::Review => &mut self.review,
            Tab::Custom(i) => &mut self.custom[i].list,
            Tab::Linear(i) => &mut self.linear[i].list,
        }
    }

    pub fn list_of(&self, tab: Tab) -> &PrList {
        match tab {
            Tab::Mine => &self.mine,
            Tab::Review => &self.review,
            Tab::Custom(i) => &self.custom[i].list,
            Tab::Linear(i) => &self.linear[i].list,
        }
    }

    /// 並び順のタブ. 自分, レビュー, 追加のタブ, Linear のタブの順
    pub fn tabs(&self) -> Vec<Tab> {
        [Tab::Mine, Tab::Review]
            .into_iter()
            .chain((0..self.custom.len()).map(Tab::Custom))
            .chain((0..self.linear.len()).map(Tab::Linear))
            .collect()
    }

    pub fn tab_label(&self, tab: Tab) -> &str {
        match tab {
            Tab::Mine => "自分",
            Tab::Review => "レビュー",
            Tab::Custom(i) => &self.custom[i].name,
            Tab::Linear(i) => &self.linear[i].name,
        }
    }

    /// 今のタブで選択中の PR. Linear タブで issue の行を選んでいれば None
    pub fn selected(&self) -> Option<&Pr> {
        self.list().selected()
    }

    /// Linear タブで選択中の issue. PR の行を選んでいるか, Linear タブでなければ None
    pub fn selected_issue(&self) -> Option<&Issue> {
        self.list().selected_issue()
    }

    /// 自分タブの PR. 操作の対象を番号で引く
    pub fn pr(&self, n: u64) -> Option<&Pr> {
        self.mine.prs.iter().find(|p| p.number == n)
    }

    /// 自分がマージしてよい PR. 自分が author か assignee の PR だけで, 自分タブ (`author:@me` と
    /// `assignee:@me` で取る) か, レビュータブで自分が assignee の PR から引く
    pub fn mergeable_pr(&self, n: u64) -> Option<&Pr> {
        self.pr(n).or_else(|| {
            self.review
                .prs
                .iter()
                .find(|p| p.number == n && p.assigned_to_me())
        })
    }

    /// マージの確認画面の PR
    pub fn merge_pr(&self) -> Option<&Pr> {
        self.mergeable_pr(self.merge_menu()?.number)
    }

    /// PR `n` の操作の結果を出す. PR ビューを開いていればそのフッターにも出す.
    /// 一覧のフッターは PR ビューに隠れて見えないため
    pub fn report(&mut self, n: u64, text: String, is_error: bool) {
        if let Some(view) = self.pr_view_for(n) {
            if is_error {
                view.error = Some(text.clone());
            } else {
                view.notice = Some(text.clone());
            }
        }
        if is_error {
            self.error(text);
        } else {
            self.info(text);
        }
    }

    /// ラベルの選択画面に並べる選択肢. 開いていなければ空
    pub fn label_choices(&self) -> Vec<Label> {
        self.label_menu()
            .map(|m| label_choices(&self.repo_labels, &m.before, &m.query))
            .unwrap_or_default()
    }

    /// review 依頼の選択画面に並べる選択肢. 開いていないか, PR が一覧から消えていれば空
    pub fn reviewer_choices(&self) -> Vec<ReviewerChoice> {
        self.reviewer_menu()
            .map(|m| self.reviewer_choices_for(m))
            .unwrap_or_default()
    }

    /// `menu` に並べる選択肢. 開く前に選択肢があるかを確かめるのにも使う
    pub fn reviewer_choices_for(&self, menu: &ReviewerMenu) -> Vec<ReviewerChoice> {
        self.pr(menu.number)
            .map(|p| {
                reviewer_choices(
                    p,
                    &self.local.reviewers,
                    &self.local.reviewer_sets,
                    &menu.query,
                )
            })
            .unwrap_or_default()
    }

    /// 会話ビューで開いている session
    pub fn chat_session(&self) -> Option<&DevinSession> {
        let id = &self.chat()?.session_id;
        self.devin_sessions.iter().find(|s| &s.id == id)
    }

    /// PR に紐づく最新の Devin session と件数. Devin の設定が無ければ, キャッシュに
    /// session が残っていても None
    pub fn devin_for(&self, pr: &Pr) -> Option<(&DevinSession, usize)> {
        self.local.devin.as_ref()?;
        session_for(&self.devin_sessions, &pr.url)
    }

    /// PR に紐づく Claude Code のセッション
    pub fn claude_for(&self, pr: &Pr) -> Vec<Linked<'_>> {
        self.claude_linked(&PrRef::from(pr))
    }

    /// 選択画面に並べるセッション. 開いていなければ空
    pub fn claude_choices(&self) -> Vec<Linked<'_>> {
        self.claude_menu()
            .map(|m| self.claude_linked(&m.pr))
            .unwrap_or_default()
    }

    fn claude_linked(&self, pr: &PrRef) -> Vec<Linked<'_>> {
        sessions_for(
            pr,
            &self.claude.sessions,
            &self.claude.live,
            &self.claude.links,
        )
    }

    /// 紐づけるセッションの選択画面に並べるセッション. 開いていなければ空
    pub fn claude_attach_choices(&self) -> Vec<&ClaudeSession> {
        self.claude_picker()
            .map(|p| attach_choices(&self.claude_linked(&p.pr), &self.claude.sessions, &p.query))
            .unwrap_or_default()
    }

    pub fn info(&mut self, text: String) {
        self.message = Some(Message {
            text,
            is_error: false,
        });
    }

    pub fn error(&mut self, text: String) {
        self.message = Some(Message {
            text,
            is_error: true,
        });
    }
}
