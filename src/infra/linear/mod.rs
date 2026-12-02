//! Linear の GraphQL API. Linear タブの issue を curl で取る.
//! クエリの本文は `issues.graphql` に置き, Linear の公開 schema (`schema.graphql`. `task schema` で取り直す)
//! に照らした検証はテストで行う

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::domain::issue::{
    CLOSED_KINDS, CycleRef, Filter, Issue, IssueState, LinearConfig, Term, Who, parse_filter,
};
use crate::domain::label::Label;
use crate::infra::process::run_with_stdin;

const ENDPOINT: &str = "https://api.linear.app/graphql";

/// Linear タブの issue. 更新日時の新しい順に 100 件まで.
/// attachment は repo (`owner/name`) の PR の URL だけを取る
pub(crate) const QUERY_ISSUES: &str = include_str!("issues.graphql");

/// filter (`prtui.linear-tab` の `名前=` の後ろ) に当たる issue を取る
pub fn fetch_issues(cfg: &LinearConfig, repo: &str, filter: &str) -> Result<Vec<Issue>> {
    let filter = parse_filter(filter).map_err(|e| anyhow::anyhow!("絞り込みの解釈失敗: {e}"))?;
    let body = json!({
        "query": QUERY_ISSUES,
        "variables": {
            "filter": filter_json(&filter)?,
            "prs": format!("https://github.com/{repo}/pull/"),
        },
    });
    parse_issues(&request(cfg, &body.to_string())?)
}

/// 絞り込みを Linear API の `IssueFilter` にする. 条件は and でつなぎ, 1 つの条件の複数の値は or でつなぐ
pub(crate) fn filter_json(filter: &Filter) -> Result<Value> {
    let terms = match filter {
        Filter::Raw(s) => {
            return serde_json::from_str(s).context("絞り込みの JSON を解釈できない");
        }
        Filter::Terms(t) => t,
    };
    let all: Vec<Value> = terms.iter().map(term_json).collect();
    Ok(match all.len() {
        0 => json!({}),
        1 => all.into_iter().next().expect("1 件ある"),
        _ => json!({ "and": all }),
    })
}

fn term_json(term: &Term) -> Value {
    match term {
        Term::Assignee(w) => any(w.iter().map(|w| json!({ "assignee": who_json(w) }))),
        Term::Creator(w) => any(w.iter().map(|w| json!({ "creator": who_json(w) }))),
        Term::Team(keys) => any(keys
            .iter()
            .map(|k| json!({ "team": { "key": { "eqIgnoreCase": k } } }))),
        // 名前と種類のどちらでも書けるようにする. 種類は小文字だけなので eq で比べる
        Term::State(states) => any(states.iter().map(|s| {
            json!({ "state": { "or": [
                { "name": { "eqIgnoreCase": s } },
                { "type": { "eq": s.to_lowercase() } },
            ] } })
        })),
        Term::Label(names) => any(names
            .iter()
            .map(|n| json!({ "labels": { "some": { "name": { "eqIgnoreCase": n } } } }))),
        Term::Project(names) => any(names.iter().map(|n| match n {
            Some(n) => json!({ "project": { "name": { "eqIgnoreCase": n } } }),
            None => json!({ "project": { "null": true } }),
        })),
        Term::Cycle(cycles) => any(cycles.iter().map(|c| {
            let cond = match c {
                CycleRef::Current => json!({ "isActive": { "eq": true } }),
                CycleRef::Next => json!({ "isNext": { "eq": true } }),
                CycleRef::Previous => json!({ "isPrevious": { "eq": true } }),
                CycleRef::Number(n) => json!({ "number": { "eq": n } }),
            };
            json!({ "cycle": cond })
        })),
        Term::Priority(ps) => any(ps.iter().map(|p| json!({ "priority": { "eq": p } }))),
        Term::Open(true) => json!({ "state": { "type": { "nin": CLOSED_KINDS } } }),
        Term::Open(false) => json!({ "state": { "type": { "in": CLOSED_KINDS } } }),
        Term::Text(t) => json!({ "title": { "containsIgnoreCase": t } }),
    }
}

/// 1 つなら or で包まない
fn any(conds: impl Iterator<Item = Value>) -> Value {
    let mut all: Vec<Value> = conds.collect();
    if all.len() == 1 {
        return all.remove(0);
    }
    json!({ "or": all })
}

fn who_json(w: &Who) -> Value {
    match w {
        Who::Me => json!({ "isMe": { "eq": true } }),
        Who::Nobody => json!({ "null": true }),
        Who::Name(n) => json!({ "or": [
            { "displayName": { "eqIgnoreCase": n } },
            { "name": { "eqIgnoreCase": n } },
            { "email": { "eqIgnoreCase": n } },
        ] }),
    }
}

/// curl で POST して本文を返す. token は argv に載せず, stdin の設定でだけ渡す
fn request(cfg: &LinearConfig, body: &str) -> Result<String> {
    let args = curl_args(body);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run_with_stdin(&std::env::temp_dir(), "curl", &args, &auth_config(cfg))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if out.status.success() {
        return Ok(stdout.into_owned());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    // 22 は --fail-with-body で HTTP 400 以上を受けたとき. 本文に GraphQL の errors が入る
    if out.status.code() == Some(22)
        && let Some(msg) = graphql_errors(&stdout)
    {
        bail!("{msg} ({})", stderr.trim());
    }
    bail!("curl: {}", stderr.trim())
}

/// token を含まない curl の引数. 認証は `--config -` で stdin から読ませる
fn curl_args(body: &str) -> Vec<String> {
    [
        "-sS",
        "--fail-with-body",
        "--max-time",
        "30",
        "--config",
        "-",
        "-X",
        "POST",
        "-H",
        "Content-Type: application/json",
        "--data-binary",
        body,
        ENDPOINT,
    ]
    .map(String::from)
    .to_vec()
}

/// curl の設定ファイル形式の認証ヘッダ. personal API key は `Bearer` を付けずに渡す.
/// 引用符の中では `\` と `"` をエスケープする
fn auth_config(cfg: &LinearConfig) -> String {
    let token = cfg.token.replace('\\', "\\\\").replace('"', "\\\"");
    format!("header = \"Authorization: {token}\"\n")
}

#[derive(Deserialize)]
struct RawErrors {
    #[serde(default)]
    errors: Vec<RawError>,
}

#[derive(Deserialize)]
struct RawError {
    message: String,
}

/// GraphQL の errors の message をつなぐ. 無ければ None
fn graphql_errors(json: &str) -> Option<String> {
    let e: RawErrors = serde_json::from_str(json).ok()?;
    let msgs: Vec<String> = e.errors.into_iter().map(|e| e.message).collect();
    (!msgs.is_empty()).then(|| msgs.join("; "))
}

#[derive(Deserialize)]
struct RawResponse {
    data: Option<RawData>,
}

#[derive(Deserialize)]
struct RawData {
    issues: RawNodes<RawIssue>,
}

#[derive(Deserialize)]
struct RawNodes<T> {
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawIssue {
    identifier: String,
    title: String,
    url: String,
    #[serde(default)]
    priority: f64,
    #[serde(default)]
    priority_label: String,
    #[serde(default)]
    branch_name: String,
    updated_at: DateTime<Utc>,
    state: RawState,
    assignee: Option<RawUser>,
    labels: RawNodes<RawLabel>,
    project: Option<RawProject>,
    attachments: RawNodes<RawAttachment>,
}

#[derive(Deserialize)]
struct RawState {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    color: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUser {
    display_name: String,
}

#[derive(Deserialize)]
struct RawLabel {
    name: String,
    #[serde(default)]
    color: String,
}

#[derive(Deserialize)]
struct RawProject {
    name: String,
}

#[derive(Deserialize)]
struct RawAttachment {
    url: String,
}

/// 応答の issue を取り出す. 200 でも errors が入っていて data が無ければエラーにする
pub(crate) fn parse_issues(json: &str) -> Result<Vec<Issue>> {
    if let Some(msg) = graphql_errors(json) {
        bail!("{msg}");
    }
    let res: RawResponse =
        serde_json::from_str(json).context("Linear の issue 一覧を解析できない")?;
    let data = res.data.context("Linear の応答に data が無い")?;
    Ok(data.issues.nodes.into_iter().map(convert).collect())
}

fn convert(r: RawIssue) -> Issue {
    Issue {
        identifier: r.identifier,
        title: r.title,
        url: r.url,
        state: IssueState {
            name: r.state.name,
            kind: r.state.kind,
            color: r.state.color,
        },
        priority: r.priority.clamp(0.0, 4.0) as u8,
        priority_label: r.priority_label,
        assignee: r.assignee.map(|u| u.display_name),
        labels: r
            .labels
            .nodes
            .into_iter()
            .map(|l| Label {
                name: l.name,
                color: l.color,
                ..Default::default()
            })
            .collect(),
        project: r.project.map(|p| p.name),
        branch_name: r.branch_name,
        updated_at: r.updated_at,
        pr_urls: r.attachments.nodes.into_iter().map(|a| a.url).collect(),
        linked: vec![],
    }
}

#[cfg(test)]
mod tests {
    use apollo_compiler::{ExecutableDocument, Schema};
    use pretty_assertions::assert_eq;

    use super::*;

    /// `task schema` で取り直した Linear の公開 schema
    const SCHEMA: &str = include_str!("schema.graphql");

    #[test]
    fn query_is_valid_against_schema() {
        let schema = Schema::parse_and_validate(SCHEMA, "schema.graphql").unwrap();
        if let Err(e) = ExecutableDocument::parse_and_validate(&schema, QUERY_ISSUES, "issues") {
            panic!("{}", e.errors);
        }
    }

    /// 組み立てた filter の JSON が schema の `IssueFilter` の入力として正しい
    #[test]
    fn filter_json_is_valid_against_schema() {
        let schema = Schema::parse_and_validate(SCHEMA, "schema.graphql").unwrap();
        let filter = parse_filter(
            r#"assignee:me,none,alice creator:bob team:ENG state:started,"In Review" label:bug project:"Q4",none cycle:current,next,previous,3 priority:urgent,low is:open is:closed crash"#,
        )
        .unwrap();
        let value = filter_json(&filter).unwrap();
        // 変数ではなく値として埋めた文書を検証する. JSON のキーは引用符を外せば GraphQL の入力値になる
        let doc = format!(
            "query {{ issues(filter: {}) {{ nodes {{ id }} }} }}",
            graphql_value(&value)
        );
        if let Err(e) = ExecutableDocument::parse_and_validate(&schema, doc, "filter") {
            panic!("{}", e.errors);
        }
    }

    /// JSON をキーに引用符を付けない GraphQL の入力値の書き方にする
    fn graphql_value(v: &Value) -> String {
        match v {
            Value::Object(m) => format!(
                "{{{}}}",
                m.iter()
                    .map(|(k, v)| format!("{k}: {}", graphql_value(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Array(a) => format!(
                "[{}]",
                a.iter().map(graphql_value).collect::<Vec<_>>().join(", ")
            ),
            other => other.to_string(),
        }
    }

    #[test]
    fn filter_json_shapes() {
        let f = |s: &str| filter_json(&parse_filter(s).unwrap()).unwrap();
        assert_eq!(f(""), json!({}));
        assert_eq!(
            f("assignee:me"),
            json!({ "assignee": { "isMe": { "eq": true } } })
        );
        assert_eq!(
            f("label:a,b is:open"),
            json!({ "and": [
                { "or": [
                    { "labels": { "some": { "name": { "eqIgnoreCase": "a" } } } },
                    { "labels": { "some": { "name": { "eqIgnoreCase": "b" } } } },
                ] },
                { "state": { "type": { "nin": ["completed", "canceled"] } } },
            ] })
        );
        assert_eq!(
            f(r#"{"priority":{"lte":2}}"#),
            json!({ "priority": { "lte": 2 } })
        );
        assert!(filter_json(&Filter::Raw("{".into())).is_err());
    }

    #[test]
    fn parse_issue_fields() {
        let json = r##"{"data":{"issues":{"nodes":[{
            "identifier":"ENG-1","title":"t","url":"https://linear.app/ws/issue/ENG-1",
            "priority":2,"priorityLabel":"High","branchName":"eng-1-t",
            "updatedAt":"2026-11-30T01:02:03.000Z",
            "state":{"name":"In Progress","type":"started","color":"#f2c94c"},
            "assignee":{"displayName":"alice"},
            "labels":{"nodes":[{"name":"bug","color":"#eb5757"}]},
            "project":null,
            "attachments":{"nodes":[{"url":"https://github.com/o/r/pull/3"}]}
        },{
            "identifier":"ENG-2","title":"u","url":"u","priority":0,"priorityLabel":"No priority",
            "branchName":"b","updatedAt":"2026-11-29T00:00:00Z",
            "state":{"name":"Todo","type":"unstarted","color":"#e2e2e2"},
            "assignee":null,"labels":{"nodes":[]},"project":{"name":"Q4"},
            "attachments":{"nodes":[]}
        }]}}}"##;
        let issues = parse_issues(json).unwrap();
        assert_eq!(issues.len(), 2);
        let a = &issues[0];
        assert_eq!(a.identifier, "ENG-1");
        assert_eq!(a.priority, 2);
        assert_eq!(a.priority_label, "High");
        assert_eq!(a.state.kind, "started");
        assert_eq!(a.assignee.as_deref(), Some("alice"));
        assert_eq!(a.labels[0].rgb(), Some((0xeb, 0x57, 0x57)));
        assert_eq!(a.pr_urls, vec!["https://github.com/o/r/pull/3"]);
        assert_eq!(a.updated_at.to_rfc3339(), "2026-11-30T01:02:03+00:00");
        assert_eq!(issues[1].assignee, None);
        assert_eq!(issues[1].project.as_deref(), Some("Q4"));
    }

    #[test]
    fn graphql_errors_become_error() {
        let err = parse_issues(r#"{"errors":[{"message":"Authentication required"}],"data":null}"#)
            .unwrap_err();
        assert_eq!(err.to_string(), "Authentication required");
        assert_eq!(graphql_errors(r#"{"data":{}}"#), None);
        assert_eq!(graphql_errors("<html>"), None);
    }

    #[test]
    fn token_is_not_in_argv() {
        let cfg = LinearConfig {
            token: r#"lin_"x\"#.into(),
        };
        assert!(curl_args("{}").iter().all(|a| !a.contains("lin_")));
        assert_eq!(
            auth_config(&cfg),
            "header = \"Authorization: lin_\\\"x\\\\\"\n"
        );
    }
}
