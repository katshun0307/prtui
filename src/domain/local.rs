use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::domain::devin::DevinConfig;
use crate::domain::issue::LinearConfig;
use crate::domain::pr::Pr;

#[derive(Debug, Default, Clone)]
pub struct LocalState {
    pub current_branch: String,
    pub dirty: bool,
    /// branch 名 → ローカルの HEAD oid
    pub branches: HashMap<String, String>,
    /// git config `prtui.linear-workspace` の値. 未設定なら None
    pub linear_workspace: Option<String>,
    /// git config `prtui.reviewers` の値. `R` の選択画面に個人として並べる login.
    /// カンマか空白で区切って並べるか, `--add` で 1 人ずつ足す
    pub reviewers: Vec<String>,
    /// git config `prtui.reviewer-set` の値. `R` の選択画面にまとめて選べる組として並べる
    pub reviewer_sets: Vec<ReviewerSet>,
    /// git config `prtui.devin-token` と `prtui.devin-org`. どちらかが未設定なら None
    pub devin: Option<DevinConfig>,
    /// git config `prtui.tab` の値. 自分タブとレビュータブの後ろに足すタブ
    pub tabs: Vec<TabQuery>,
    /// git config `prtui.linear-token`. Linear タブの issue を取る API key. 未設定なら None
    pub linear: Option<LinearConfig>,
    /// git config `prtui.linear-tab` の値. 追加のタブの後ろに足す Linear の issue のタブ.
    /// `query` は Linear の絞り込み (`domain::issue::parse_filter` で解釈する)
    pub linear_tabs: Vec<TabQuery>,
    /// git config `prtui.approve-body` の値. PR ビューで承認するときのエディタの初期値 (`LGTM 👍` など)
    pub approve_body: Option<String>,
    /// git config `prtui.editor` の値. Devin への送信 (`e`) と PR ビューのレビューで本文を書くエディタ.
    /// 未設定なら `$VISUAL`, `$EDITOR`, vi の順に使う
    pub editor: Option<String>,
}

/// 追加のタブ 1 つ分. git config `prtui.tab` に `名前=検索クエリ` で書く
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabQuery {
    pub name: String,
    /// GitHub の検索クエリ. 取得時に `repo:<owner/name> is:pr is:open` を前に付ける
    pub query: String,
}

/// 名前つきの reviewer の組. git config `prtui.reviewer-set` に `名前=login,login` で書く
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewerSet {
    pub name: String,
    pub members: Vec<String>,
}

/// `gh pr checkout` の失敗が, ローカルの同名ブランチが PR と分岐していて fast-forward できないためか.
/// このとき gh はブランチの切り替えまでは済ませている
pub fn is_diverged(err: &str) -> bool {
    err.contains("Diverging branches") || err.contains("Not possible to fast-forward")
}

/// `gh pr checkout` の失敗が, ブランチを別の worktree が checkout しているためなら, その worktree を返す.
/// linked はメイン checkout 以外の worktree. git はブランチを使っている worktree のパスを `'<path>'` で囲んでエラーに出す
/// (`git checkout` の `is already used by worktree at`, fork の PR の `git fetch` の `refusing to fetch into branch`).
/// 文言は git の版と言語で変わるので, パスで判定する
pub fn blocking_worktree<'a>(err: &str, linked: &'a [PathBuf]) -> Option<&'a PathBuf> {
    linked
        .iter()
        .find(|w| err.contains(&format!("'{}'", w.display())))
}

/// 起動中の Claude Code のセッションの cwd のうち, worktree の中にあるものがあるか.
/// 消すと動いているセッションの dir が無くなる
pub fn worktree_in_use(worktree: &Path, cwds: &[PathBuf]) -> bool {
    cwds.iter().any(|c| c.starts_with(worktree))
}

impl LocalState {
    pub fn is_current(&self, pr: &Pr) -> bool {
        self.current_branch == pr.head_ref_name
    }

    /// PR の head とローカルブランチの関係. ローカルにブランチが無ければ None.
    pub fn sync_label(&self, pr: &Pr) -> Option<&'static str> {
        let oid = self.branches.get(&pr.head_ref_name)?;
        Some(if *oid == pr.head_ref_oid {
            "最新"
        } else {
            "差分あり"
        })
    }
}

/// `git config --get-all prtui.reviewers` の出力を login の並びにする. 重複は先に出た方を残す
pub(crate) fn parse_reviewers(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in s.split(|c: char| c == ',' || c.is_whitespace()) {
        if !name.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(name)) {
            out.push(name.to_string());
        }
    }
    out
}

/// `git config --get-all prtui.tab` の出力をタブの並びにする. 1 行が 1 タブで, 最初の `=` で
/// 名前とクエリに分ける. `=` が無い行と, 名前かクエリが空の行は捨てる
pub(crate) fn parse_tabs(s: &str) -> Vec<TabQuery> {
    s.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(name, query)| TabQuery {
            name: name.trim().to_string(),
            query: query.trim().to_string(),
        })
        .filter(|t| !t.name.is_empty() && !t.query.is_empty())
        .collect()
}

/// `git config --get-all prtui.reviewer-set` の出力を組の並びにする. 1 行が 1 組で, 最初の `=` で
/// 名前とメンバーに分け, メンバーは `prtui.reviewers` と同じくカンマか空白で区切る.
/// `=` が無い行と, 名前かメンバーが空の行は捨てる
pub(crate) fn parse_reviewer_sets(s: &str) -> Vec<ReviewerSet> {
    s.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(name, members)| ReviewerSet {
            name: name.trim().to_string(),
            members: parse_reviewers(members),
        })
        .filter(|t| !t.name.is_empty() && !t.members.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{ReviewerSet, TabQuery, parse_reviewer_sets, parse_reviewers, parse_tabs};
    use std::path::{Path, PathBuf};

    #[test]
    fn reviewer_sets_split_at_first_equal() {
        let set = |name: &str, members: &[&str]| ReviewerSet {
            name: name.into(),
            members: members.iter().map(|m| m.to_string()).collect(),
        };
        assert_eq!(
            parse_reviewer_sets(
                "backend=alice, bob\n フロント = carol dave,ALICE \nno-equal\n=x\nempty= , \n"
            ),
            vec![
                set("backend", &["alice", "bob"]),
                set("フロント", &["carol", "dave", "ALICE"]),
            ]
        );
        assert!(parse_reviewer_sets("").is_empty());
    }

    #[test]
    fn reviewers_from_comma_and_multiple_values() {
        assert_eq!(
            parse_reviewers("alice, bobBuilder\nfoo\nALICE"),
            vec!["alice", "bobBuilder", "foo"]
        );
        assert!(parse_reviewers("").is_empty());
    }

    #[test]
    fn reviewers_from_whitespace() {
        assert_eq!(parse_reviewers("  a\tb  c ,, d "), vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn diverged_messages() {
        assert!(super::is_diverged(
            "gh pr: Switched to branch 'b'hint: Diverging branches can't be fast-forwarded"
        ));
        assert!(super::is_diverged(
            "fatal: Not possible to fast-forward, aborting."
        ));
        assert!(!super::is_diverged("gh pr: could not find pull request"));
    }

    #[test]
    fn blocking_worktree_from_path_in_error() {
        let linked = vec![
            PathBuf::from("/r/.claude/worktrees/pr-1"),
            PathBuf::from("/w t"),
        ];
        let used = "gh pr: fatal: 'feat' is already used by worktree at '/w t'";
        assert_eq!(super::blocking_worktree(used, &linked), Some(&linked[1]));
        let fetch = "gh pr: fatal: refusing to fetch into branch 'refs/heads/feat' \
                     checked out at '/r/.claude/worktrees/pr-1'";
        assert_eq!(super::blocking_worktree(fetch, &linked), Some(&linked[0]));
        // 前方一致の別の worktree は当てない
        let other = "fatal: 'feat' is already used by worktree at '/r/.claude/worktrees/pr-12'";
        assert_eq!(super::blocking_worktree(other, &linked), None);
        assert_eq!(super::blocking_worktree("boom", &linked), None);
    }

    #[test]
    fn worktree_in_use_by_cwd_inside() {
        let w = Path::new("/r/.claude/worktrees/pr-1");
        assert!(super::worktree_in_use(
            w,
            &["/r/.claude/worktrees/pr-1/src".into()]
        ));
        assert!(super::worktree_in_use(
            w,
            &["/r/.claude/worktrees/pr-1".into()]
        ));
        assert!(!super::worktree_in_use(
            w,
            &["/r/.claude/worktrees/pr-12".into(), "/r".into()]
        ));
    }

    #[test]
    fn tabs_split_at_first_equal() {
        let tab = |name: &str, query: &str| TabQuery {
            name: name.into(),
            query: query.into(),
        };
        assert_eq!(
            parse_tabs(
                "マージ予定=label:マージ予定\n 承認待ち = review:required a=b \nno-equal\n=q\nname=\n"
            ),
            vec![
                tab("マージ予定", "label:マージ予定"),
                tab("承認待ち", "review:required a=b"),
            ]
        );
        assert!(parse_tabs("").is_empty());
    }
}
