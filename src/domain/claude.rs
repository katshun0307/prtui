//! ローカルの Claude Code のセッションと PR の紐づけ.
//! セッションは Claude Code が `~/.claude/projects/<cwd を符号化した名前>/<id>.jsonl` に書く記録から作る.
//! 起動中かどうかは `~/.claude/sessions/<pid>.json` から作る. どちらも Claude Code の内部形式

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// 1 つのセッションの jsonl から抜き出した値
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaudeSession {
    pub id: String,
    /// 最初の `cwd`. jsonl はこの dir を符号化した dir に入るので, 再開はこの dir で行う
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
    /// Claude Code がセッションに書いた PR の URL
    PrLink,
    /// セッション中に PR の head ブランチを checkout していた
    Branch,
}

impl LinkSource {
    pub fn label(self) -> &'static str {
        match self {
            LinkSource::PrLink => "PR",
            LinkSource::Branch => "branch",
        }
    }
}

/// PR に紐づいたセッション
#[derive(Debug, Clone, PartialEq)]
pub struct Linked<'a> {
    pub session: &'a ClaudeSession,
    pub source: LinkSource,
    pub live: Option<&'a LiveSession>,
}

/// PR (URL と head ブランチ) に紐づくセッション. 起動中で busy, 起動中, 停止の順に,
/// その中は更新の新しい順に並べる
pub fn sessions_for<'a>(
    url: &str,
    head: &str,
    all: &'a [ClaudeSession],
    live: &'a [LiveSession],
) -> Vec<Linked<'a>> {
    let mut linked: Vec<Linked> = all
        .iter()
        .filter_map(|s| {
            let source = if s.pr_urls.contains(url) {
                LinkSource::PrLink
            } else if s.branches.contains(head) {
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

        let got: Vec<(&str, LinkSource)> = sessions_for(URL, "feat", &all, &[])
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
        let linked = sessions_for(URL, "feat", &all, &lives);
        let ids: Vec<&str> = linked.iter().map(|l| l.session.id.as_str()).collect();
        assert_eq!(ids, ["busy", "idle", "new", "old"]);
        assert_eq!(activity(&linked), Some((Activity::Busy, 4)));
        assert_eq!(activity(&linked[1..]), Some((Activity::Live, 3)));
        assert_eq!(activity(&linked[2..]), Some((Activity::Stopped, 2)));
        assert_eq!(activity(&[]), None);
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
