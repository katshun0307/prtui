//! Linear タブ (git config `prtui.linear-tab`) の issue と, issue に紐づく PR の並び,
//! 絞り込みの書き方 (`Filter`) の解釈

use std::collections::HashSet;
use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::label::Label;
use crate::domain::pr::Pr;
use crate::domain::stack::arrange;

/// git config `prtui.linear-token`. Linear の personal API key
#[derive(Clone, PartialEq)]
pub struct LinearConfig {
    pub token: String,
}

/// `{:?}` で token が出ないように伏せる
impl fmt::Debug for LinearConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinearConfig")
            .field("token", &"***")
            .finish()
    }
}

/// Linear の issue 1 件
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    /// `ENG-123`
    pub identifier: String,
    pub title: String,
    pub url: String,
    pub state: IssueState,
    /// 0 は優先度なし, 1 が Urgent, 4 が Low
    pub priority: u8,
    /// `Urgent`, `No priority` など. Linear の表記のまま
    pub priority_label: String,
    /// assignee の表示名. 居なければ None
    pub assignee: Option<String>,
    /// 名前と色 (`#rrggbb`)
    pub labels: Vec<Label>,
    pub project: Option<String>,
    /// Linear が作るブランチ名
    pub branch_name: String,
    pub updated_at: DateTime<Utc>,
    /// attachment の URL のうち GitHub の PR のもの. 他の repo の PR も含む
    pub pr_urls: Vec<String>,
    /// この repo の open PR のうち issue に紐づくもの. 描画する順に並べ, stack の段を持つ.
    /// `link_prs` が入れる
    #[serde(default)]
    pub linked: Vec<LinkedPr>,
}

impl Issue {
    /// 一覧の `/` の検索に当たるか. 空白で区切った語のそれぞれが, identifier, タイトル, 状態,
    /// ブランチ名, assignee, ラベル, project のどれかに部分一致すれば当たる. 大文字小文字は無視する.
    /// 空の検索は全件に当たる
    pub fn matches(&self, query: &str) -> bool {
        let fields: Vec<String> = [
            &self.identifier,
            &self.title,
            &self.state.name,
            &self.branch_name,
        ]
        .into_iter()
        .chain(&self.assignee)
        .chain(self.labels.iter().map(|l| &l.name))
        .chain(&self.project)
        .map(|f| f.to_lowercase())
        .collect();
        query
            .to_lowercase()
            .split_whitespace()
            .all(|term| fields.iter().any(|f| f.contains(term)))
    }
}

/// issue の workflow state
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueState {
    pub name: String,
    /// `triage`, `backlog`, `unstarted`, `started`, `completed`, `canceled` のどれか
    pub kind: String,
    pub color: String,
}

/// issue の下に並べる PR. depth は issue の PR の中での stack の段で, 0 が根
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedPr {
    pub number: u64,
    pub depth: usize,
}

/// `https://github.com/<owner>/<name>/pull/<n>` が repo (`owner/name`) の PR なら番号を返す.
/// owner と name は GitHub と同じく大文字小文字を区別しない. 後ろの `/files` や `#...` は無視する
pub fn pr_number(url: &str, repo: &str) -> Option<u64> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))?;
    let mut parts = rest.split('/');
    let (owner, name, pull, n) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let n = n.split(['#', '?']).next()?;
    let same_repo = repo
        .split_once('/')
        .is_some_and(|(o, r)| o.eq_ignore_ascii_case(owner) && r.eq_ignore_ascii_case(name));
    if !same_repo || pull != "pull" {
        return None;
    }
    n.parse().ok()
}

/// issue に紐づく repo の PR 番号. 重複を除いて昇順に並べる
pub fn pr_numbers(issues: &[Issue], repo: &str) -> Vec<u64> {
    let mut out: Vec<u64> = issues
        .iter()
        .flat_map(|i| i.pr_urls.iter().filter_map(|u| pr_number(u, repo)))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// 各 issue の `linked` に, prs (repo の open PR) のうちその issue に紐づくものを入れる.
/// issue の PR の中で自分タブと同じく更新日時の降順に並べ, stack を親の直後にまとめる
pub fn link_prs(issues: &mut [Issue], prs: &[Pr], repo: &str) {
    for issue in issues {
        let numbers: HashSet<u64> = issue
            .pr_urls
            .iter()
            .filter_map(|u| pr_number(u, repo))
            .collect();
        let mine: Vec<Pr> = prs
            .iter()
            .filter(|p| numbers.contains(&p.number))
            .cloned()
            .collect();
        issue.linked = arrange(mine)
            .into_iter()
            .map(|p| LinkedPr {
                number: p.number,
                depth: p.stack.map_or(0, |s| s.pos - 1),
            })
            .collect();
    }
}

/// Linear タブの絞り込み. git config `prtui.linear-tab` の `名前=` の後ろに書く
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filter {
    /// `{` で始まる値. Linear API の `IssueFilter` の JSON をそのまま渡す
    Raw(String),
    /// 空白で区切った条件. すべてを満たす issue に絞る
    Terms(Vec<Term>),
}

/// 絞り込みの条件 1 つ. 値をカンマで並べたものはどれか 1 つに当たればよい
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Assignee(Vec<Who>),
    Creator(Vec<Who>),
    /// チームのキー (`ENG`)
    Team(Vec<String>),
    /// state の名前 (`In Review`) か種類 (`started`)
    State(Vec<String>),
    Label(Vec<String>),
    /// None はプロジェクトに入っていない issue
    Project(Vec<Option<String>>),
    Cycle(Vec<CycleRef>),
    Priority(Vec<u8>),
    /// `is:open` は完了と中止以外, `is:closed` は完了か中止
    Open(bool),
    /// `key:` の無い語. タイトルの部分一致
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Who {
    Me,
    /// 割り当てられていない
    Nobody,
    /// 表示名, 名前, メールアドレスのどれか
    Name(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleRef {
    Current,
    Next,
    Previous,
    Number(u32),
}

/// 終わった issue の state の種類. `is:open` / `is:closed` の境目
pub const CLOSED_KINDS: [&str; 2] = ["completed", "canceled"];

/// 絞り込みの書き方を解釈する. `{` で始まれば JSON とみなして中身は見ない.
/// それ以外は空白で区切った `key:value` (値はカンマで複数, 空白を含む値は `"` で囲む) と,
/// `key:` の無い語 (タイトルの部分一致) の並び
pub fn parse_filter(s: &str) -> Result<Filter, String> {
    let s = s.trim();
    if s.starts_with('{') {
        return Ok(Filter::Raw(s.to_string()));
    }
    split_unquoted(s, char::is_whitespace)
        .into_iter()
        .filter(|t| !t.is_empty())
        .map(|t| parse_term(&t))
        .collect::<Result<_, _>>()
        .map(Filter::Terms)
}

fn parse_term(token: &str) -> Result<Term, String> {
    let Some((key, value)) = split_key(token) else {
        return Ok(Term::Text(unquote(token)));
    };
    let values: Vec<String> = split_unquoted(value, |c| c == ',')
        .iter()
        .map(|v| unquote(v))
        .collect();
    if values.iter().any(String::is_empty) {
        return Err(format!("{key}: の値が空"));
    }
    let lower = |v: &String| v.to_lowercase();
    Ok(match key.to_lowercase().as_str() {
        "assignee" => Term::Assignee(values.iter().map(|v| who(v)).collect()),
        "creator" => Term::Creator(values.iter().map(|v| who(v)).collect()),
        "team" => Term::Team(values),
        "state" | "status" => Term::State(values),
        "label" => Term::Label(values),
        "project" => Term::Project(
            values
                .into_iter()
                .map(|v| (!v.eq_ignore_ascii_case("none")).then_some(v))
                .collect(),
        ),
        "cycle" => Term::Cycle(values.iter().map(|v| cycle(v)).collect::<Result<_, _>>()?),
        "priority" => Term::Priority(
            values
                .iter()
                .map(|v| priority(v))
                .collect::<Result<_, _>>()?,
        ),
        "is" => match values.iter().map(lower).collect::<Vec<_>>().as_slice() {
            [v] if v == "open" => Term::Open(true),
            [v] if v == "closed" => Term::Open(false),
            _ => return Err(format!("is:{value} は使えない. is:open か is:closed")),
        },
        _ => {
            return Err(format!(
                "{key}: は使えない. assignee, creator, team, state, label, project, cycle, priority, is のどれか"
            ));
        }
    })
}

fn who(v: &str) -> Who {
    match v.to_lowercase().as_str() {
        "me" => Who::Me,
        "none" => Who::Nobody,
        _ => Who::Name(v.to_string()),
    }
}

fn cycle(v: &str) -> Result<CycleRef, String> {
    match v.to_lowercase().as_str() {
        "current" => Ok(CycleRef::Current),
        "next" => Ok(CycleRef::Next),
        "previous" => Ok(CycleRef::Previous),
        n => n
            .parse()
            .map(CycleRef::Number)
            .map_err(|_| format!("cycle:{v} は使えない. current, next, previous か cycle の番号")),
    }
}

fn priority(v: &str) -> Result<u8, String> {
    match v.to_lowercase().as_str() {
        "none" | "0" => Ok(0),
        "urgent" | "1" => Ok(1),
        "high" | "2" => Ok(2),
        "medium" | "3" => Ok(3),
        "low" | "4" => Ok(4),
        _ => Err(format!(
            "priority:{v} は使えない. urgent, high, medium, low, none か 0〜4"
        )),
    }
}

/// `"` の外にある最初の `:` で分ける. `:` が無いか, 先頭が `"` (引用した語) なら None
fn split_key(token: &str) -> Option<(&str, &str)> {
    if token.starts_with('"') {
        return None;
    }
    let i = token.find([':', '"'])?;
    (token.as_bytes()[i] == b':').then(|| (&token[..i], &token[i + 1..]))
}

/// `"` の外にある区切り文字で分ける. 引用符は残す
fn split_unquoted(s: &str, is_sep: impl Fn(char) -> bool) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    for c in s.chars() {
        if c == '"' {
            quoted = !quoted;
        }
        if !quoted && is_sep(c) {
            out.push(String::new());
        } else {
            out.last_mut().expect("空にしない").push(c);
        }
    }
    out
}

fn unquote(s: &str) -> String {
    s.replace('"', "")
}

#[cfg(test)]
impl Issue {
    pub(crate) fn fixture(identifier: &str, pr_urls: &[&str]) -> Issue {
        Issue {
            identifier: identifier.into(),
            title: format!("{identifier} のタイトル"),
            url: format!("https://linear.app/ws/issue/{identifier}"),
            state: IssueState {
                name: "In Progress".into(),
                kind: "started".into(),
                color: "#f2c94c".into(),
            },
            pr_urls: pr_urls.iter().map(|u| u.to_string()).collect(),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn pr_number_only_for_the_repo() {
        let n = |u| pr_number(u, "Owner/Repo");
        assert_eq!(n("https://github.com/owner/repo/pull/12"), Some(12));
        assert_eq!(n("https://github.com/owner/repo/pull/12/files"), Some(12));
        assert_eq!(
            n("https://github.com/owner/repo/pull/12#issuecomment-1"),
            Some(12)
        );
        assert_eq!(n("https://github.com/owner/other/pull/12"), None);
        assert_eq!(n("https://github.com/owner/repo/issues/12"), None);
        assert_eq!(n("https://github.com/owner/repo/pull/x"), None);
        assert_eq!(n("https://linear.app/ws/issue/ENG-1"), None);
    }

    #[test]
    fn numbers_are_deduplicated_and_sorted() {
        let issues = vec![
            Issue::fixture(
                "A-1",
                &[
                    "https://github.com/o/r/pull/3",
                    "https://github.com/o/x/pull/9",
                ],
            ),
            Issue::fixture(
                "A-2",
                &[
                    "https://github.com/o/r/pull/1",
                    "https://github.com/o/r/pull/3",
                ],
            ),
        ];
        assert_eq!(pr_numbers(&issues, "o/r"), vec![1, 3]);
    }

    #[test]
    fn linked_prs_are_open_ones_with_stack_depth() {
        use chrono::TimeZone;
        let at = |n: u64, head: &str, base: &str, day: u32| {
            let mut p = Pr::fixture(n, head, base);
            p.updated_at = Utc.with_ymd_and_hms(2026, 1, day, 0, 0, 0).unwrap();
            p
        };
        // 1 ← 2 の stack と単独の 5. 4 は merge 済みで prs に無い
        let prs = vec![
            at(1, "a", "main", 1),
            at(2, "b", "a", 3),
            at(5, "e", "main", 2),
        ];
        let url = |n| format!("https://github.com/o/r/pull/{n}");
        let mut issues = vec![
            Issue {
                pr_urls: [1, 2, 4, 5].map(url).to_vec(),
                ..Issue::fixture("A-1", &[])
            },
            Issue::fixture("A-2", &[]),
        ];
        link_prs(&mut issues, &prs, "o/r");
        let linked = |i: &Issue| -> Vec<(u64, usize)> {
            i.linked.iter().map(|l| (l.number, l.depth)).collect()
        };
        assert_eq!(linked(&issues[0]), vec![(1, 0), (2, 1), (5, 0)]);
        assert!(issues[1].linked.is_empty());
    }

    #[test]
    fn filter_terms() {
        assert_eq!(
            parse_filter(
                r#"assignee:me,none state:started,"In Review" label:bug project:"Q4 Launch",none is:open"#
            ),
            Ok(Filter::Terms(vec![
                Term::Assignee(vec![Who::Me, Who::Nobody]),
                Term::State(vec!["started".into(), "In Review".into()]),
                Term::Label(vec!["bug".into()]),
                Term::Project(vec![Some("Q4 Launch".into()), None]),
                Term::Open(true),
            ]))
        );
        assert_eq!(
            parse_filter(
                r#"  Team:ENG creator:alice@example.com cycle:current,12 priority:high,1 "login page" crash "#
            ),
            Ok(Filter::Terms(vec![
                Term::Team(vec!["ENG".into()]),
                Term::Creator(vec![Who::Name("alice@example.com".into())]),
                Term::Cycle(vec![CycleRef::Current, CycleRef::Number(12)]),
                Term::Priority(vec![2, 1]),
                Term::Text("login page".into()),
                Term::Text("crash".into()),
            ]))
        );
        assert_eq!(parse_filter(""), Ok(Filter::Terms(vec![])));
    }

    #[test]
    fn filter_raw_json_is_kept() {
        let json = r#"{"assignee":{"isMe":{"eq":true}}}"#;
        assert_eq!(
            parse_filter(&format!(" {json} ")),
            Ok(Filter::Raw(json.into()))
        );
    }

    #[test]
    fn filter_errors() {
        let err = |s| parse_filter(s).unwrap_err();
        assert!(err("foo:bar").starts_with("foo: は使えない"));
        assert_eq!(err("label:"), "label: の値が空");
        assert_eq!(err("label:a,,b"), "label: の値が空");
        assert!(err("priority:big").starts_with("priority:big は使えない"));
        assert!(err("cycle:last").starts_with("cycle:last は使えない"));
        assert!(err("is:draft").starts_with("is:draft は使えない"));
    }

    #[test]
    fn matches_each_term_in_any_field() {
        let mut i = Issue::fixture("ENG-12", &[]);
        i.title = "Fix Login".into();
        i.assignee = Some("Alice".into());
        assert!(i.matches(""));
        assert!(i.matches("eng-12"));
        assert!(i.matches("login alice"));
        assert!(i.matches("progress"));
        assert!(!i.matches("login bob"));
    }

    #[test]
    fn config_debug_hides_token() {
        let cfg = LinearConfig {
            token: "lin_api_secret".into(),
        };
        assert!(!format!("{cfg:?}").contains("secret"));
    }
}
