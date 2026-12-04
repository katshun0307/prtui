//! ports の trait を infra の関数に繋ぐ. app から infra を呼ぶのはここだけ

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use chrono::{DateTime, Utc};

use super::ports::{CacheStore, ClaudeLocal, Desktop, Devin, Git, Github, Linear, Ports};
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
use crate::infra::{cache, claude, devin, gh, git, linear, process};

pub struct GhCli {
    pub dir: PathBuf,
    pub repo: String,
}

impl Github for GhCli {
    fn fetch_prs(&self) -> Result<Vec<Pr>> {
        gh::fetch_prs(&self.dir, &self.repo)
    }

    fn fetch_reviews(&self) -> Result<Vec<Pr>> {
        gh::fetch_reviews(&self.dir, &self.repo)
    }

    fn fetch_custom(&self, query: &str) -> Result<Vec<Pr>> {
        gh::fetch_custom(&self.dir, &self.repo, query)
    }

    fn fetch_open_prs(&self, numbers: &[u64]) -> Result<Vec<Pr>> {
        gh::fetch_open_prs(&self.dir, &self.repo, numbers)
    }

    fn fetch_pr(&self, number: u64) -> Result<Option<Pr>> {
        gh::fetch_pr(&self.dir, &self.repo, number)
    }

    fn fetch_conversation(&self, number: u64) -> Result<Conversation> {
        gh::fetch_conversation(&self.dir, &self.repo, number)
    }

    fn fetch_diff(&self, number: u64) -> Result<Diff> {
        gh::fetch_diff(&self.dir, number)
    }

    fn resolve_thread(&self, id: &str, resolve: bool) -> Result<()> {
        gh::resolve_thread(&self.dir, id, resolve)
    }

    fn submit_review(&self, number: u64, action: ReviewAction, body: &str) -> Result<String> {
        gh::submit_review(&self.dir, number, action, body)
    }

    fn edit_body(&self, number: u64, original: &str, body: &str) -> Result<String> {
        gh::edit_body(&self.dir, number, original, body)
    }

    fn update_branch(&self, number: u64, head_oid: &str) -> Result<String> {
        gh::update_branch(&self.dir, &self.repo, number, head_oid)
    }

    fn checkout(&self, number: u64, force: bool) -> Result<String> {
        gh::checkout(&self.dir, number, force)
    }

    fn change_state(&self, number: u64, op: PrOp) -> Result<String> {
        gh::change_state(&self.dir, number, op)
    }

    fn fetch_merge_settings(&self) -> Result<MergeSettings> {
        gh::fetch_merge_settings(&self.dir, &self.repo)
    }

    fn merge(&self, number: u64, method: MergeMethod, head_oid: &str) -> Result<MergeOutcome> {
        gh::merge(&self.dir, &self.repo, number, method, head_oid)
    }

    fn request_reviews(&self, number: u64, targets: &[String]) -> Result<String> {
        gh::request_reviews(&self.dir, number, targets)
    }

    fn view_web(&self, number: u64) -> Result<()> {
        gh::view_web(&self.dir, number).map(drop)
    }

    fn linear_review_url(&self, number: u64) -> Result<Option<String>> {
        gh::linear_review_url(&self.dir, &self.repo, number)
    }

    fn fetch_labels(&self) -> Result<Vec<Label>> {
        gh::fetch_labels(&self.dir, &self.repo)
    }

    fn edit_labels(&self, number: u64, add: &[String], remove: &[String]) -> Result<String> {
        gh::edit_labels(&self.dir, number, add, remove)
    }
}

pub struct GitCli {
    pub dir: PathBuf,
}

impl Git for GitCli {
    fn read_local_state(&self) -> Result<LocalState> {
        git::read_local_state(&self.dir)
    }

    fn pr_worktree(&self, number: u64, head: &str) -> Result<PathBuf> {
        git::pr_worktree(&self.dir, number, head)
    }

    fn linked_worktrees(&self) -> Result<Vec<PathBuf>> {
        git::linked_worktrees(&self.dir)
    }

    fn remove_worktree(&self, path: &Path) -> Result<()> {
        git::remove_worktree(&self.dir, path)
    }
}

pub struct DevinCurl {
    pub repo: String,
}

impl Devin for DevinCurl {
    fn fetch_sessions(&self, cfg: &DevinConfig, since: DateTime<Utc>) -> Result<Vec<DevinSession>> {
        devin::fetch_sessions(cfg, &self.repo, since)
    }

    fn fetch_messages(&self, cfg: &DevinConfig, id: &str) -> Result<Vec<DevinMessage>> {
        devin::fetch_messages(cfg, id)
    }

    fn send_message(&self, cfg: &DevinConfig, id: &str, text: &str) -> Result<DevinSession> {
        devin::send_message(cfg, id, text)
    }
}

pub struct LinearCurl {
    pub repo: String,
}

impl Linear for LinearCurl {
    fn fetch_issues(&self, cfg: &LinearConfig, filter: &str) -> Result<Vec<Issue>> {
        linear::fetch_issues(cfg, &self.repo, filter)
    }
}

/// `~/.claude` の下のファイルを読む
pub struct ClaudeFiles {
    pub dir: PathBuf,
    pub repo: String,
}

impl ClaudeLocal for ClaudeFiles {
    fn scan(&self) -> Result<Vec<ClaudeSession>> {
        claude::scan(&self.dir, &self.repo)
    }

    fn live(&self) -> Result<Vec<LiveSession>> {
        claude::live()
    }

    fn load_links(&self) -> Result<Links> {
        claude::load_links(&self.repo)
    }

    fn save_links(&self, links: &Links) -> Result<()> {
        claude::save_links(&self.repo, links)
    }

    fn new_session_id(&self) -> Result<String> {
        claude::new_session_id()
    }
}

pub struct FileCache {
    pub repo: String,
}

impl CacheStore for FileCache {
    fn load(&self) -> Option<Cache> {
        cache::load(&self.repo)
    }

    fn save(&self, c: &Cache) -> Result<()> {
        cache::save(&self.repo, c)
    }
}

/// `open` と `pbcopy` を使う
pub struct MacDesktop {
    pub dir: PathBuf,
}

impl Desktop for MacDesktop {
    fn open_url(&self, url: &str) -> Result<()> {
        process::open_url(&self.dir, url)
    }

    fn copy(&self, text: &str) -> Result<()> {
        process::copy_to_clipboard(&self.dir, text)
    }
}

/// dir (メイン checkout) と repo (`owner/name`) に対して実際のコマンドを叩く ports
pub fn real_ports(dir: PathBuf, repo: String) -> Ports {
    Ports {
        gh: Arc::new(GhCli {
            dir: dir.clone(),
            repo: repo.clone(),
        }),
        git: Arc::new(GitCli { dir: dir.clone() }),
        devin: Arc::new(DevinCurl { repo: repo.clone() }),
        linear: Arc::new(LinearCurl { repo: repo.clone() }),
        claude: Arc::new(ClaudeFiles {
            dir: dir.clone(),
            repo: repo.clone(),
        }),
        cache: Arc::new(FileCache { repo }),
        desktop: Arc::new(MacDesktop { dir }),
    }
}
