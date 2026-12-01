use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::domain::cache::Cache;

/// `$XDG_CACHE_HOME/prtui/<owner>__<name>.json`. XDG_CACHE_HOME が無ければ `~/.cache`.
fn path(repo: &str) -> Option<PathBuf> {
    file(repo, "json")
}

/// `$XDG_CACHE_HOME/prtui/<owner>__<name>.<ext>`. repo ごとのキャッシュの置き場所
pub fn file(repo: &str, ext: &str) -> Option<PathBuf> {
    repo_file("XDG_CACHE_HOME", ".cache", repo, ext)
}

/// `$<var>/prtui/<owner>__<name>.<ext>`. var が無ければ `~/<home_rel>`
pub fn repo_file(var: &str, home_rel: &str, repo: &str, ext: &str) -> Option<PathBuf> {
    let base = std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(home_rel)))?;
    Some(
        base.join("prtui")
            .join(format!("{}.{ext}", repo.replace('/', "__"))),
    )
}

/// 書きかけのファイルを読まないよう, 一時ファイルに書いてから置き換える
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// 無い, 読めない, `Pr` の形が変わって解析できないときは None. 次の取得で上書きされる.
pub fn load(repo: &str) -> Option<Cache> {
    let s = fs::read_to_string(path(repo)?).ok()?;
    serde_json::from_str(&s).ok()
}

pub fn save(repo: &str, cache: &Cache) -> Result<()> {
    let p = path(repo).context("キャッシュの置き場所が決まらない (HOME が未設定)")?;
    write_atomic(&p, &serde_json::to_vec(cache)?)
}
