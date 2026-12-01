//! ローカルの Claude Code の記録を読む. 形式は公開された仕様ではないので, 知らない行と値は無視する.
//! jsonl は大きい (数十 MB のものもある) ので, 変わったファイルだけを読み直す index をキャッシュに持つ

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::claude::{ClaudeSession, Links, LiveSession, encode_project_dir};
use crate::infra::cache;

/// `$CLAUDE_CONFIG_DIR`. 無ければ `~/.claude`
fn config_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude")))
}

/// jsonl 1 つ分の index. mtime と size が同じなら読み直さない.
/// repo の外のセッションや cwd の無い jsonl も None で持ち, 毎回読み直さないようにする
#[derive(Serialize, Deserialize)]
struct Indexed {
    mtime_ns: u128,
    size: u64,
    session: Option<ClaudeSession>,
}

/// repo (メイン checkout が `dir`) のセッション. worktree で始めたセッションも含む.
/// Claude Code を使っていなければ空
pub fn scan(dir: &Path, repo: &str) -> Result<Vec<ClaudeSession>> {
    let Some(projects) = config_dir().map(|d| d.join("projects")) else {
        return Ok(vec![]);
    };
    let entries = match fs::read_dir(&projects) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).with_context(|| projects.display().to_string()),
    };
    let index_path = cache::file(repo, "claude-index.json");
    let mut old: HashMap<String, Indexed> = index_path
        .as_ref()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut index = HashMap::new();
    let prefix = encode_project_dir(dir);
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(&prefix) {
            continue;
        }
        let Ok(files) = fs::read_dir(entry.path()) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().is_none_or(|e| e != "jsonl") {
                continue;
            }
            let Ok(meta) = file.metadata() else {
                continue;
            };
            let mtime = meta.modified().ok();
            let mtime_ns = mtime
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let key = path.display().to_string();
            let entry = match old.remove(&key) {
                Some(i) if i.mtime_ns == mtime_ns && i.size == meta.len() => i,
                _ => Indexed {
                    mtime_ns,
                    size: meta.len(),
                    session: read_session(&path, mtime.map_or_else(Utc::now, DateTime::from))
                        .filter(|s| s.cwd.starts_with(dir)),
                },
            };
            index.insert(key, entry);
        }
    }
    if let Some(p) = &index_path {
        // index は捨てても作り直せるので, 書けなくても一覧は返す
        let _ = write_atomic(p, &serde_json::to_vec(&index)?);
    }
    Ok(index.into_values().filter_map(|i| i.session).collect())
}

/// 新しいセッションの ID. Claude Code の `--session-id` は UUID を求めるので, 乱数で version 4 の UUID を作る
pub fn new_session_id() -> Result<String> {
    let mut b = [0u8; 16];
    std::io::Read::read_exact(&mut File::open("/dev/urandom")?, &mut b)?;
    Ok(format_uuid(b))
}

fn format_uuid(mut b: [u8; 16]) -> String {
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

/// `$XDG_STATE_HOME/prtui/<owner>__<name>.claude.json`. XDG_STATE_HOME が無ければ `~/.local/state`.
/// 手で付けた紐づけは作り直せないので, 読めなければ捨てるキャッシュとは別の場所に置く
fn links_path(repo: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(
        base.join("prtui")
            .join(format!("{}.claude.json", repo.replace('/', "__"))),
    )
}

/// 無ければ空. 壊れていればエラーにし, 呼び出し側が上書きしないようにする
pub fn load_links(repo: &str) -> Result<Links> {
    let p = links_path(repo).context("紐づけの置き場所が決まらない (HOME が未設定)")?;
    match fs::read(&p) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| p.display().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Links::default()),
        Err(e) => Err(e).with_context(|| p.display().to_string()),
    }
}

pub fn save_links(repo: &str, links: &Links) -> Result<()> {
    let p = links_path(repo).context("紐づけの置き場所が決まらない (HOME が未設定)")?;
    write_atomic(&p, &serde_json::to_vec_pretty(links)?)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn read_session(path: &Path, updated_at: DateTime<Utc>) -> Option<ClaudeSession> {
    let id = path.file_stem()?.to_string_lossy().into_owned();
    let lines = BufReader::new(File::open(path).ok()?)
        .lines()
        .map_while(Result::ok);
    parse_session(id, lines, updated_at)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    pr_url: Option<String>,
    custom_title: Option<String>,
    ai_title: Option<String>,
    last_prompt: Option<String>,
    worktree_session: Option<WorktreeSession>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeSession {
    worktree_branch: Option<String>,
}

/// jsonl の行から 1 つのセッションを作る. cwd が 1 つも無ければ (会話の無い jsonl) None.
/// 行の多くは大きな会話の行なので, 小さなメタデータの行だけを serde で読み,
/// 会話の行からは `cwd` と `gitBranch` の値だけを文字列として切り出す
pub fn parse_session(
    id: String,
    lines: impl IntoIterator<Item = impl AsRef<str>>,
    updated_at: DateTime<Utc>,
) -> Option<ClaudeSession> {
    let mut cwd = None;
    let mut custom_title = None;
    let mut ai_title = None;
    let mut last_prompt = None;
    let mut branches = BTreeSet::new();
    let mut pr_urls = BTreeSet::new();
    for line in lines {
        let line = line.as_ref();
        // メタデータの行は `type` から始まる
        let is_meta = [
            "pr-link",
            "custom-title",
            "ai-title",
            "last-prompt",
            "worktree-state",
        ]
        .iter()
        .any(|t| {
            line.strip_prefix("{\"type\":\"")
                .and_then(|r| r.strip_prefix(t))
                .is_some_and(|r| r.starts_with('"'))
        });
        if is_meta {
            let Ok(m) = serde_json::from_str::<Meta>(line) else {
                continue;
            };
            pr_urls.extend(m.pr_url);
            custom_title = m.custom_title.or(custom_title);
            ai_title = m.ai_title.or(ai_title);
            last_prompt = m.last_prompt.or(last_prompt);
            branches.extend(m.worktree_session.and_then(|w| w.worktree_branch));
            continue;
        }
        if cwd.is_none() {
            cwd = field_str(line, "cwd");
        }
        if let Some(b) = field_str(line, "gitBranch")
            && b != "HEAD"
            && !b.is_empty()
        {
            branches.insert(b);
        }
    }
    Some(ClaudeSession {
        id,
        cwd: PathBuf::from(cwd?),
        title: custom_title.or(ai_title),
        last_prompt,
        branches,
        pr_urls,
        updated_at,
    })
}

/// JSON の行から `"key":"…"` の値を取り出す. 文字列の中の `"` は `\"` になるので,
/// エスケープされていない `"key":"` は JSON のキーとしてだけ現れる
fn field_str(line: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let start = line.find(&pat)? + pat.len();
    let rest = &line[start..];
    let mut escaped = false;
    for (i, c) in rest.char_indices() {
        match c {
            '\\' if !escaped => escaped = true,
            '"' if !escaped => {
                let raw = &rest[..i];
                return if raw.contains('\\') {
                    serde_json::from_str(&format!("\"{raw}\"")).ok()
                } else {
                    Some(raw.to_string())
                };
            }
            _ => escaped = false,
        }
    }
    None
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLive {
    pid: u32,
    session_id: String,
    cwd: PathBuf,
    status: Option<String>,
    /// プロセスの開始時刻 (UTC, `ps -o lstart` の形). pid の使い回しを見分ける
    proc_start: Option<String>,
}

/// 起動中のセッション. Claude Code が異常終了すると `sessions/<pid>.json` が残るので,
/// pid が生きていて開始時刻も一致するものだけを返す
pub fn live() -> Result<Vec<LiveSession>> {
    let Some(dir) = config_dir().map(|d| d.join("sessions")) else {
        return Ok(vec![]);
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return Ok(vec![]);
    };
    let raws: Vec<RawLive> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
        .collect();
    if raws.is_empty() {
        return Ok(vec![]);
    }
    let pids: Vec<String> = raws.iter().map(|r| r.pid.to_string()).collect();
    // 生きているプロセスが 1 つも無いと ps は 1 で終わるので, 終了状態は見ない
    let out = Command::new("ps")
        .env("TZ", "UTC")
        .args(["-o", "pid=,lstart=", "-p", &pids.join(",")])
        .output()
        .context("ps の実行失敗")?;
    let started = parse_ps(&String::from_utf8_lossy(&out.stdout));
    Ok(raws
        .into_iter()
        .filter(|r| match (started.get(&r.pid), &r.proc_start) {
            (Some(s), Some(p)) => same_time(s, p),
            (Some(_), None) => true,
            (None, _) => false,
        })
        .map(|r| LiveSession {
            pid: r.pid,
            session_id: r.session_id,
            cwd: r.cwd,
            status: r.status.unwrap_or_default(),
        })
        .collect())
}

/// `ps -o pid=,lstart=` の出力を pid → 開始時刻にする
fn parse_ps(out: &str) -> HashMap<u32, String> {
    out.lines()
        .filter_map(|l| {
            let (pid, start) = l.trim().split_once(char::is_whitespace)?;
            Some((pid.parse().ok()?, start.trim().to_string()))
        })
        .collect()
}

/// 空白の数の違い (`Dec  1` と `Dec 1`) を無視して比べる
fn same_time(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use pretty_assertions::assert_eq;

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap()
    }

    #[test]
    fn parses_meta_and_conversation_lines() {
        let lines = [
            r#"{"type":"mode","mode":"normal","sessionId":"s"}"#,
            r#"{"parentUuid":null,"message":{"content":"見て \"gitBranch\":\"fake\" \"cwd\":\"/fake\""},"type":"user","cwd":"/repo","gitBranch":"feat-a","sessionId":"s"}"#,
            r#"{"type":"assistant","cwd":"/repo/.claude/worktrees/x","gitBranch":"HEAD","sessionId":"s"}"#,
            r#"{"type":"user","cwd":"/repo","gitBranch":"feat-b","sessionId":"s"}"#,
            r#"{"type":"ai-title","aiTitle":"自動の名前","sessionId":"s"}"#,
            r#"{"type":"pr-link","sessionId":"s","prNumber":7,"prUrl":"https://github.com/o/r/pull/7","prRepository":"o/r"}"#,
            r#"{"type":"last-prompt","lastPrompt":"古い入力","sessionId":"s"}"#,
            r#"{"type":"last-prompt","lastPrompt":"新しい入力","sessionId":"s"}"#,
            r#"{"type":"worktree-state","worktreeSession":{"worktreePath":"/repo/.claude/worktrees/x","worktreeBranch":"worktree-x"},"sessionId":"s"}"#,
            r#"{"type":"worktree-state","worktreeSession":null,"sessionId":"s"}"#,
            "壊れた行",
        ];
        let s = parse_session("s".into(), lines, at()).unwrap();
        assert_eq!(s.cwd, PathBuf::from("/repo"));
        assert_eq!(s.title.as_deref(), Some("自動の名前"));
        assert_eq!(s.last_prompt.as_deref(), Some("新しい入力"));
        assert_eq!(
            s.branches.iter().map(String::as_str).collect::<Vec<_>>(),
            ["feat-a", "feat-b", "worktree-x"]
        );
        assert_eq!(
            s.pr_urls.iter().map(String::as_str).collect::<Vec<_>>(),
            ["https://github.com/o/r/pull/7"]
        );
        assert_eq!(s.updated_at, at());
    }

    #[test]
    fn custom_title_wins_over_ai_title() {
        let lines = [
            r#"{"type":"user","cwd":"/repo","sessionId":"s"}"#,
            r#"{"type":"custom-title","customTitle":"手で付けた名前","sessionId":"s"}"#,
            r#"{"type":"ai-title","aiTitle":"後から付いた名前","sessionId":"s"}"#,
        ];
        let s = parse_session("s".into(), lines, at()).unwrap();
        assert_eq!(s.title.as_deref(), Some("手で付けた名前"));
    }

    #[test]
    fn no_cwd_is_none() {
        let lines = [r#"{"type":"ai-title","aiTitle":"x","sessionId":"s"}"#];
        assert_eq!(parse_session("s".into(), lines, at()), None);
    }

    #[test]
    fn field_str_unescapes() {
        assert_eq!(
            field_str(r#"{"cwd":"/a/\"b\"","x":1}"#, "cwd").as_deref(),
            Some("/a/\"b\"")
        );
        assert_eq!(field_str(r#"{"cwd":"/a"}"#, "gitBranch"), None);
        assert_eq!(field_str(r#"{"cwd":"/a"#, "cwd"), None);
    }

    #[test]
    fn uuid_v4_format() {
        assert_eq!(
            format_uuid([0xff; 16]),
            "ffffffff-ffff-4fff-bfff-ffffffffffff"
        );
        assert_eq!(format_uuid([0; 16]), "00000000-0000-4000-8000-000000000000");
        let id = new_session_id().unwrap();
        assert_eq!(id.len(), 36);
        assert_ne!(id, new_session_id().unwrap());
    }

    #[test]
    fn ps_output_and_time() {
        let started =
            parse_ps("50301 Mon Nov 30 08:52:48 2026\n  72510 Tue Dec  1 11:06:51 2026\n");
        assert_eq!(started.len(), 2);
        assert!(same_time(&started[&72510], "Tue Dec 1 11:06:51 2026"));
        assert!(!same_time(&started[&50301], "Mon Nov 30 08:52:49 2026"));
    }
}
