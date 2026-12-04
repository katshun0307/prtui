use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::domain::devin::DevinConfig;
use crate::domain::issue::LinearConfig;
use crate::domain::local::{LocalState, parse_reviewer_sets, parse_reviewers, parse_tabs};
use crate::infra::gh;
use crate::infra::process::run;

/// dir が worktree 内であってもメインの checkout のパスを返す.
pub fn main_worktree(dir: &Path) -> Result<PathBuf> {
    let common = run(
        dir,
        "git",
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    match Path::new(&common).parent() {
        Some(p) => Ok(p.to_path_buf()),
        None => bail!("git common dir の親が取れない: {common}"),
    }
}

pub fn read_local_state(dir: &Path) -> Result<LocalState> {
    let current_branch = run(dir, "git", &["branch", "--show-current"])?;
    let status = run(
        dir,
        "git",
        &["status", "--porcelain", "--untracked-files=no"],
    )?;
    let refs = run(
        dir,
        "git",
        &[
            "for-each-ref",
            "--format=%(refname:short) %(objectname)",
            "refs/heads",
        ],
    )?;
    let branches = refs
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(n, o)| (n.to_string(), o.to_string()))
        .collect();
    // 未設定だと git config は非 0 で終わるので, 失敗は None として扱う
    let config = |key: &str| {
        run(dir, "git", &["config", "--get", key])
            .ok()
            .filter(|s| !s.is_empty())
    };
    let linear_workspace = config("prtui.linear-workspace");
    let reviewers = run(dir, "git", &["config", "--get-all", "prtui.reviewers"])
        .map(|s| parse_reviewers(&s))
        .unwrap_or_default();
    let reviewer_sets = run(dir, "git", &["config", "--get-all", "prtui.reviewer-set"])
        .map(|s| parse_reviewer_sets(&s))
        .unwrap_or_default();
    let tabs = run(dir, "git", &["config", "--get-all", "prtui.tab"])
        .map(|s| parse_tabs(&s))
        .unwrap_or_default();
    let linear_tabs = run(dir, "git", &["config", "--get-all", "prtui.linear-tab"])
        .map(|s| parse_tabs(&s))
        .unwrap_or_default();
    Ok(LocalState {
        current_branch,
        dirty: !status.is_empty(),
        branches,
        linear_workspace,
        reviewers,
        reviewer_sets,
        devin: config("prtui.devin-token")
            .zip(config("prtui.devin-org"))
            .map(|(token, org)| DevinConfig { token, org }),
        tabs,
        linear: config("prtui.linear-token").map(|token| LinearConfig { token }),
        linear_tabs,
        approve_body: config("prtui.approve-body"),
        editor: config("prtui.editor"),
    })
}
/// Claude Code のセッションを動かす PR #number の worktree `.claude/worktrees/pr-<n>`.
/// 無ければ HEAD から detach して作り, 中で `gh pr checkout` する. fork の PR と未取得のブランチも gh が取るため.
/// checkout に失敗したら作りかけの worktree を消す.
/// 既にあれば, head のブランチを checkout しているときだけそのまま使う. Claude Code の `-w` が同じ名前で作った
/// worktree や, 前に checkout に失敗して残った worktree で始めないため. 中で動いているセッションがあるかもしれないので,
/// 既にある worktree のブランチは切り替えず, 最新にもしない
pub fn pr_worktree(dir: &Path, number: u64, head: &str) -> Result<PathBuf> {
    let path = worktree_path(dir, number);
    let p = path.display().to_string();
    if path.exists() {
        let branch = run(&path, "git", &["branch", "--show-current"])
            .with_context(|| format!("{p} は git の worktree ではない"))?;
        let branch = branch.trim();
        if branch != head {
            let now = if branch.is_empty() {
                "detached HEAD"
            } else {
                branch
            };
            bail!(
                "{p} は {head} ではなく {now} を checkout している. 不要なら git worktree remove で消す"
            );
        }
        return Ok(path);
    }
    run(dir, "git", &worktree_add_args(&p)).with_context(|| format!("{p} を作れない"))?;
    if let Err(e) = gh::checkout(&path, number, false) {
        let e = e.context(format!("{p} で #{number} をチェックアウトできない"));
        return Err(match run(dir, "git", &worktree_remove_args(&p)) {
            Ok(_) => e,
            Err(r) => e.context(format!("作りかけの {p} も消せなかった: {r}")),
        });
    }
    Ok(path)
}

/// メイン checkout 以外の worktree のパス
pub fn linked_worktrees(dir: &Path) -> Result<Vec<PathBuf>> {
    let out = run(dir, "git", &["worktree", "list", "--porcelain"])?;
    Ok(parse_linked_worktrees(&out))
}

/// `--force` を付けないので, 未コミットの変更か untracked のファイルがある worktree と lock された worktree は消さずにエラーにする
pub fn remove_worktree(dir: &Path, path: &Path) -> Result<()> {
    let p = path.display().to_string();
    run(dir, "git", &["worktree", "remove", &p]).map(drop)
}

/// `git worktree list --porcelain` の出力. 先頭の項目はメイン checkout なので除く
fn parse_linked_worktrees(s: &str) -> Vec<PathBuf> {
    s.lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .skip(1)
        .map(PathBuf::from)
        .collect()
}

fn worktree_path(dir: &Path, number: u64) -> PathBuf {
    dir.join(".claude")
        .join("worktrees")
        .join(format!("pr-{number}"))
}

fn worktree_add_args(path: &str) -> [&str; 4] {
    ["worktree", "add", "--detach", path]
}

fn worktree_remove_args(path: &str) -> [&str; 4] {
    ["worktree", "remove", "--force", path]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_worktrees_skip_main() {
        let out = "worktree /r\nHEAD 5b9c\nbranch refs/heads/main\n\n\
                   worktree /r/.claude/worktrees/pr-1\nHEAD 5b9c\nbranch refs/heads/feat\n\n\
                   worktree /w t\nHEAD 5b9c\ndetached\n";
        assert_eq!(
            parse_linked_worktrees(out),
            vec![
                PathBuf::from("/r/.claude/worktrees/pr-1"),
                PathBuf::from("/w t")
            ]
        );
        assert!(parse_linked_worktrees("worktree /r\nHEAD 5b9c\n").is_empty());
    }

    #[test]
    fn worktree_args() {
        assert_eq!(
            worktree_path(Path::new("/src/r"), 8587),
            PathBuf::from("/src/r/.claude/worktrees/pr-8587")
        );
        assert_eq!(
            worktree_add_args("/w"),
            ["worktree", "add", "--detach", "/w"]
        );
        assert_eq!(
            worktree_remove_args("/w"),
            ["worktree", "remove", "--force", "/w"]
        );
    }
}
