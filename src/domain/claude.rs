//! ローカルの Claude Code のセッションと PR の紐づけ.
//! セッションは Claude Code が `~/.claude/projects/<cwd を符号化した名前>/<id>.jsonl` に書く記録から作る.
//! 起動中かどうかは `~/.claude/sessions/<pid>.json` から作る. どちらも Claude Code の内部形式

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::pr::Pr;

/// 1 つのセッションの jsonl から抜き出した値
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaudeSession {
    pub id: String,
    /// 再開する dir. jsonl が入っている `~/.claude/projects` の下の dir の名前に符号化が一致する cwd.
    /// `pick_resume_dir` で選ぶ
    pub cwd: PathBuf,
    /// `/rename` で付けた名前. 無ければ Claude Code が付けた名前
    pub title: Option<String>,
    pub last_prompt: Option<String>,
    /// セッション中に checkout されていたブランチと, 作った worktree のブランチ
    pub branches: BTreeSet<String>,
    /// `pr-link` 行の PR の URL
    pub pr_urls: BTreeSet<String>,
    /// jsonl の最終更新時刻
    pub updated_at: DateTime<Utc>,
}

impl ClaudeSession {
    #[cfg(test)]
    pub fn fixture(id: &str, minute: u32) -> Self {
        use chrono::TimeZone;
        Self {
            id: id.into(),
            cwd: "/repo".into(),
            title: None,
            last_prompt: None,
            branches: BTreeSet::new(),
            pr_urls: BTreeSet::new(),
            updated_at: Utc.with_ymd_and_hms(2026, 12, 1, 0, minute, 0).unwrap(),
        }
    }

    /// 一覧に出す名前. 名前が無ければ最後の入力, それも無ければ ID の先頭
    pub fn label(&self) -> &str {
        self.title
            .as_deref()
            .or(self.last_prompt.as_deref())
            .unwrap_or_else(|| self.id.get(..8).unwrap_or(&self.id))
    }
}

/// 起動中のセッション
#[derive(Debug, Clone, PartialEq)]
pub struct LiveSession {
    pub pid: u32,
    pub session_id: String,
    pub cwd: PathBuf,
    /// Claude Code が書く値のまま. `busy`, `idle`, `shell` を確認している
    pub status: String,
}

impl LiveSession {
    pub fn is_busy(&self) -> bool {
        self.status == "busy"
    }
}

/// PR とセッションを紐づけた根拠. 強い順
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkSource {
    /// prtui で紐づけた. 除外より強い
    Manual,
    /// Claude Code がセッションに書いた PR の URL
    PrLink,
    /// セッション中に PR の head ブランチを checkout していた
    Branch,
}

impl LinkSource {
    pub fn label(self) -> &'static str {
        match self {
            LinkSource::Manual => "手動",
            LinkSource::PrLink => "PR",
            LinkSource::Branch => "branch",
        }
    }
}

/// prtui が持つ PR とセッションの組. PR は番号ではなく URL で持ち, 別の repo の同じ番号と混ざらないようにする
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub pr: String,
    pub session: String,
    /// 紐づけた時刻. 除外では持たない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<DateTime<Utc>>,
}

/// 手で付けた紐づけと, 手で外した推定の紐づけ. 推定 (PR, branch) の誤りを消せるよう, 外した組を除外として残す
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Links {
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub excluded: Vec<Link>,
}

impl Links {
    fn has(list: &[Link], pr: &str, session: &str) -> bool {
        list.iter().any(|l| l.pr == pr && l.session == session)
    }

    pub fn is_linked(&self, pr: &str, session: &str) -> bool {
        Self::has(&self.links, pr, session)
    }

    pub fn is_excluded(&self, pr: &str, session: &str) -> bool {
        Self::has(&self.excluded, pr, session)
    }

    /// 紐づけて除外を解く. 既に紐づいていれば何もしない
    pub fn link(&mut self, pr: &str, session: &str, at: DateTime<Utc>) {
        self.excluded
            .retain(|l| !(l.pr == pr && l.session == session));
        if !self.is_linked(pr, session) {
            self.links.push(Link {
                pr: pr.into(),
                session: session.into(),
                at: Some(at),
            });
        }
    }

    /// 紐づけを消して除外に入れる. 手動でなく推定で紐づいていたセッションも出さなくなる
    pub fn unlink(&mut self, pr: &str, session: &str) {
        self.links.retain(|l| !(l.pr == pr && l.session == session));
        if !self.is_excluded(pr, session) {
            self.excluded.push(Link {
                pr: pr.into(),
                session: session.into(),
                at: None,
            });
        }
    }

    pub fn apply(&mut self, op: &LinkOp) {
        match op {
            LinkOp::Link { pr, session, at } => self.link(pr, session, *at),
            LinkOp::Unlink { pr, session } => self.unlink(pr, session),
        }
    }
}

/// 紐づけの変更 1 つ. 保存の直前にファイルを読み直してから当てる. 同じ repo の prtui を 2 つ開いていても,
/// もう一方が書いた変更を消さないため
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkOp {
    Link {
        pr: String,
        session: String,
        at: DateTime<Utc>,
    },
    Unlink {
        pr: String,
        session: String,
    },
}

/// セッションを紐づける相手の PR. どのタブの PR でも開けるよう, 必要な値だけを写して持つ
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrRef {
    pub number: u64,
    pub url: String,
    pub head: String,
    pub base: String,
}

impl From<&Pr> for PrRef {
    fn from(p: &Pr) -> Self {
        Self {
            number: p.number,
            url: p.url.clone(),
            head: p.head_ref_name.clone(),
            base: p.base_ref_name.clone(),
        }
    }
}

impl PrRef {
    /// head と base が同じ名前の PR (fork の `main` から本体の `main` へ, など) は,
    /// ブランチ名ではメイン checkout の作業と区別できない
    pub fn head_is_distinct(&self) -> bool {
        self.head != self.base
    }
}

/// 新しいセッションをメイン checkout で始めるか. PR の head をメイン checkout で checkout しているときだけ.
/// head と base が同じ名前の PR では, checkout しているのが PR のブランチとは限らないので使わない
pub fn use_main_checkout(current_branch: &str, pr: &PrRef) -> bool {
    pr.head_is_distinct() && current_branch == pr.head
}

/// PR に紐づいたセッション
#[derive(Debug, Clone, PartialEq)]
pub struct Linked<'a> {
    pub session: &'a ClaudeSession,
    pub source: LinkSource,
    pub live: Option<&'a LiveSession>,
}

/// PR に紐づくセッション. 手動の紐づけは除外より強く, 推定の紐づけは除外で消える.
/// ブランチ名での推定は head と base が違う PR だけで行う.
/// 起動中で busy, 起動中, 停止の順に, その中は更新の新しい順に並べる
pub fn sessions_for<'a>(
    pr: &PrRef,
    all: &'a [ClaudeSession],
    live: &'a [LiveSession],
    links: &Links,
) -> Vec<Linked<'a>> {
    let url = pr.url.as_str();
    let mut linked: Vec<Linked> = all
        .iter()
        .filter_map(|s| {
            let source = if links.is_linked(url, &s.id) {
                LinkSource::Manual
            } else if links.is_excluded(url, &s.id) {
                return None;
            } else if s.pr_urls.contains(url) {
                LinkSource::PrLink
            } else if pr.head_is_distinct() && s.branches.contains(&pr.head) {
                LinkSource::Branch
            } else {
                return None;
            };
            let live = live.iter().find(|l| l.session_id == s.id);
            Some(Linked {
                session: s,
                source,
                live,
            })
        })
        .collect();
    let rank = |l: &Linked| match l.live {
        Some(l) if l.is_busy() => 0,
        Some(_) => 1,
        None => 2,
    };
    linked.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then(b.session.updated_at.cmp(&a.session.updated_at))
    });
    linked
}

/// `a` で紐づけられるセッション. PR に紐づいていないもののうち, 名前, 最後の入力, ブランチ, ID に
/// query を含むもの (大文字小文字を無視) を更新の新しい順に並べる
pub fn attach_choices<'a>(
    linked: &[Linked],
    all: &'a [ClaudeSession],
    query: &str,
) -> Vec<&'a ClaudeSession> {
    let q = query.to_lowercase();
    let hit = |s: &ClaudeSession| {
        q.is_empty()
            || s.id.to_lowercase().contains(&q)
            || [&s.title, &s.last_prompt]
                .into_iter()
                .flatten()
                .chain(&s.branches)
                .any(|t| t.to_lowercase().contains(&q))
    };
    let mut choices: Vec<&ClaudeSession> = all
        .iter()
        .filter(|s| !linked.iter().any(|l| l.session.id == s.id))
        .filter(|s| hit(s))
        .collect();
    choices.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    choices
}

/// 一覧の列に出す, 紐づくセッションの件数と一番動いている状態
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Busy,
    Live,
    Stopped,
}

pub fn activity(linked: &[Linked]) -> Option<(Activity, usize)> {
    if linked.is_empty() {
        return None;
    }
    let a = if linked.iter().any(|l| l.live.is_some_and(|l| l.is_busy())) {
        Activity::Busy
    } else if linked.iter().any(|l| l.live.is_some()) {
        Activity::Live
    } else {
        Activity::Stopped
    };
    Some((a, linked.len()))
}

/// Claude Code が cwd から作る `~/.claude/projects` の下の dir 名. 英数字以外を `-` にする.
/// worktree の dir は repo の dir の名前を前に含むので, 前方一致で repo のセッションを探せる
pub fn encode_project_dir(dir: &Path) -> String {
    dir.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// 再開する dir. jsonl の入っている dir の名前 (`project`) に符号化が一致する cwd を選ぶ.
/// セッションの途中で worktree に入ったり出たりすると, 最初の cwd と jsonl の場所が一致しないため.
/// cwd に無ければメイン checkout を試し, それも違えば最初の cwd
pub fn pick_resume_dir(cwds: &[PathBuf], project: &str, main: &Path) -> Option<PathBuf> {
    cwds.iter()
        .map(PathBuf::as_path)
        .chain([main])
        .find(|c| encode_project_dir(c) == project)
        .or(cwds.first().map(PathBuf::as_path))
        .map(Path::to_path_buf)
}

/// 再開する dir を repo の dir からの相対で出す. repo の dir そのものなら `main`
pub fn place(cwd: &Path, repo_dir: &Path) -> String {
    match cwd.strip_prefix(repo_dir) {
        Ok(rel) if rel.as_os_str().is_empty() => "main".into(),
        Ok(rel) => rel.display().to_string(),
        Err(_) => cwd.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, minute: u32) -> ClaudeSession {
        ClaudeSession::fixture(id, minute)
    }

    fn live(id: &str, status: &str) -> LiveSession {
        LiveSession {
            pid: 1,
            session_id: id.into(),
            cwd: "/repo".into(),
            status: status.into(),
        }
    }

    const URL: &str = "https://github.com/o/r/pull/7";

    fn feat() -> PrRef {
        PrRef {
            number: 7,
            url: URL.into(),
            head: "feat".into(),
            base: "main".into(),
        }
    }

    #[test]
    fn links_by_pr_url_then_branch() {
        let mut by_url = session("a", 1);
        by_url.pr_urls.insert(URL.into());
        // URL と branch の両方に当たれば強い方の根拠にする
        by_url.branches.insert("feat".into());
        let mut by_branch = session("b", 2);
        by_branch.branches.insert("feat".into());
        let mut other_repo = session("c", 3);
        other_repo
            .pr_urls
            .insert("https://github.com/o/other/pull/7".into());
        let all = [by_url, by_branch, other_repo];

        let got: Vec<(&str, LinkSource)> = sessions_for(&feat(), &all, &[], &Links::default())
            .iter()
            .map(|l| (l.session.id.as_str(), l.source))
            .collect();
        assert_eq!(got, [("b", LinkSource::Branch), ("a", LinkSource::PrLink)]);
    }

    #[test]
    fn busy_first_then_live_then_newest() {
        let all: Vec<ClaudeSession> = [("old", 1), ("idle", 2), ("busy", 3), ("new", 4)]
            .map(|(id, m)| {
                let mut s = session(id, m);
                s.branches.insert("feat".into());
                s
            })
            .to_vec();
        let lives = [live("idle", "idle"), live("busy", "busy")];
        let linked = sessions_for(&feat(), &all, &lives, &Links::default());
        let ids: Vec<&str> = linked.iter().map(|l| l.session.id.as_str()).collect();
        assert_eq!(ids, ["busy", "idle", "new", "old"]);
        assert_eq!(activity(&linked), Some((Activity::Busy, 4)));
        assert_eq!(activity(&linked[1..]), Some((Activity::Live, 3)));
        assert_eq!(activity(&linked[2..]), Some((Activity::Stopped, 2)));
        assert_eq!(activity(&[]), None);
    }

    /// 手動は除外より強く, 推定は除外で消える. 別の repo の同じ番号の PR の紐づけは当たらない
    #[test]
    fn manual_links_and_exclusions() {
        let mut by_branch = session("branch", 1);
        by_branch.branches.insert("feat".into());
        let unrelated = session("manual", 2);
        let other_repo = session("other", 3);
        let all = [by_branch, unrelated, other_repo];
        let at = Utc::now();
        let mut links = Links::default();
        links.link(URL, "manual", at);
        links.link("https://github.com/o/other/pull/7", "other", at);
        let ids = |links: &Links| -> Vec<(String, LinkSource)> {
            sessions_for(&feat(), &all, &[], links)
                .iter()
                .map(|l| (l.session.id.clone(), l.source))
                .collect()
        };
        assert_eq!(
            ids(&links),
            [
                ("manual".to_string(), LinkSource::Manual),
                ("branch".to_string(), LinkSource::Branch)
            ]
        );

        links.unlink(URL, "branch");
        links.unlink(URL, "manual");
        assert!(ids(&links).is_empty());
        assert_eq!(links.excluded.len(), 2);
        // 2 回外しても除外は 1 つ
        links.unlink(URL, "manual");
        assert_eq!(links.excluded.len(), 2);

        // 紐づけ直すと除外が解ける
        links.link(URL, "branch", at);
        links.link(URL, "branch", at);
        assert_eq!(ids(&links), [("branch".to_string(), LinkSource::Manual)]);
        assert_eq!(links.excluded.len(), 1);
        assert_eq!(links.links.len(), 2);
    }

    #[test]
    fn attach_choices_filter_and_order() {
        let mut linked_one = session("linked", 5);
        linked_one.pr_urls.insert(URL.into());
        let mut old = session("old", 1);
        old.title = Some("CI を直す".into());
        let mut new = session("new", 2);
        new.branches.insert("feat-ci".into());
        let all = [linked_one, old, new];
        let linked = sessions_for(&feat(), &all, &[], &Links::default());
        let ids = |q: &str| -> Vec<String> {
            attach_choices(&linked, &all, q)
                .iter()
                .map(|s| s.id.clone())
                .collect()
        };
        assert_eq!(ids(""), ["new", "old"]);
        assert_eq!(ids("ci"), ["new", "old"]);
        assert_eq!(ids("直す"), ["old"]);
        assert_eq!(ids("OLD"), ["old"]);
        assert!(ids("zzz").is_empty());
    }

    /// 紐づけのファイルの形
    #[test]
    fn links_json() {
        let mut links = Links::default();
        let at = chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 1, 0, 0, 0).unwrap();
        links.link(URL, "s1", at);
        links.unlink(URL, "s2");
        assert_eq!(
            serde_json::to_string(&links).unwrap(),
            r#"{"links":[{"pr":"https://github.com/o/r/pull/7","session":"s1","at":"2026-12-01T00:00:00Z"}],"excluded":[{"pr":"https://github.com/o/r/pull/7","session":"s2"}]}"#
        );
        assert_eq!(
            serde_json::from_str::<Links>("{}").unwrap(),
            Links::default()
        );
    }

    /// head と base が同じ名前の PR はブランチ名で紐づけず, メイン checkout でも始めない
    #[test]
    fn same_head_and_base_is_not_branch_linked() {
        let mut on_main = session("main", 1);
        on_main.branches.insert("main".into());
        let fork = PrRef {
            head: "main".into(),
            ..feat()
        };
        assert!(sessions_for(&fork, &[on_main], &[], &Links::default()).is_empty());
        assert!(!use_main_checkout("main", &fork));
        assert!(use_main_checkout("feat", &feat()));
        assert!(!use_main_checkout("other", &feat()));
    }

    #[test]
    fn resume_dir_matches_project_dir() {
        let main = Path::new("/r");
        let wt = PathBuf::from("/r/.claude/worktrees/x");
        // main で始めて worktree に入ったセッションの jsonl が worktree 側にある
        assert_eq!(
            pick_resume_dir(&["/r".into(), wt.clone()], "-r--claude-worktrees-x", main),
            Some(wt.clone())
        );
        // worktree の cwd しか無いが jsonl はメイン側にある
        assert_eq!(
            pick_resume_dir(std::slice::from_ref(&wt), "-r", main),
            Some(PathBuf::from("/r"))
        );
        // どれも一致しなければ最初の cwd
        assert_eq!(
            pick_resume_dir(std::slice::from_ref(&wt), "-elsewhere", main),
            Some(wt)
        );
        assert_eq!(pick_resume_dir(&[], "-elsewhere", main), None);
    }

    #[test]
    fn link_ops_apply() {
        let mut links = Links::default();
        let at = Utc::now();
        links.apply(&LinkOp::Link {
            pr: URL.into(),
            session: "s".into(),
            at,
        });
        assert!(links.is_linked(URL, "s"));
        links.apply(&LinkOp::Unlink {
            pr: URL.into(),
            session: "s".into(),
        });
        assert!(!links.is_linked(URL, "s") && links.is_excluded(URL, "s"));
    }

    #[test]
    fn encode_and_place() {
        assert_eq!(
            encode_project_dir(Path::new("/Users/me/github.com/o/r/.claude/worktrees/x_y")),
            "-Users-me-github-com-o-r--claude-worktrees-x-y"
        );
        let repo = Path::new("/r");
        assert_eq!(place(Path::new("/r"), repo), "main");
        assert_eq!(
            place(Path::new("/r/.claude/worktrees/pr-7"), repo),
            ".claude/worktrees/pr-7"
        );
        assert_eq!(place(Path::new("/elsewhere"), repo), "/elsewhere");
    }

    #[test]
    fn label_falls_back() {
        let mut s = session("0123456789", 0);
        assert_eq!(s.label(), "01234567");
        s.last_prompt = Some("直して".into());
        assert_eq!(s.label(), "直して");
        s.title = Some("CI".into());
        assert_eq!(s.label(), "CI");
    }
}
