use crate::domain::issue::Issue;
use crate::domain::linear::{issue_url, linear_issue_key};
use crate::domain::pr::Pr;

/// `c` のコピー選択画面の 1 行. 値が作れない項目は理由を持って灰色で出す
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyItem {
    pub key: char,
    pub label: &'static str,
    /// コピーする文字列. 作れなければ Err に理由を入れる
    pub value: Result<String, String>,
}

/// PR からコピーできる値を選択キーの順に並べる. Linear issue の URL は workspace が
/// 未設定なら作れないので項目ごと出さない
pub fn copy_items(pr: &Pr, linear_workspace: Option<&str>) -> Vec<CopyItem> {
    let key = linear_issue_key(&pr.head_ref_name, &pr.title);
    let no_key = || "issue キーが無い".to_string();
    let item = |key, label, value| CopyItem { key, label, value };
    let mut items = vec![
        item('b', "ブランチ名", Ok(pr.head_ref_name.clone())),
        item('n', "PR 番号", Ok(format!("#{}", pr.number))),
        item('t', "タイトル", Ok(pr.title.clone())),
        item('u', "PR の URL", Ok(pr.url.clone())),
        item(
            'm',
            "Markdown リンク",
            Ok(format!("[#{} {}]({})", pr.number, pr.title, pr.url)),
        ),
        item('i', "Linear issue キー", key.clone().ok_or_else(no_key)),
    ];
    if let Some(ws) = linear_workspace {
        items.push(item(
            'l',
            "Linear issue の URL",
            key.map(|k| issue_url(ws, &k)).ok_or_else(no_key),
        ));
    }
    items
}

/// Linear タブの issue の行からコピーできる値. キーは PR の項目と同じ意味のものに揃える
pub fn issue_copy_items(issue: &Issue) -> Vec<CopyItem> {
    let item = |key, label, value: String| CopyItem {
        key,
        label,
        value: Ok(value),
    };
    vec![
        item('i', "issue キー", issue.identifier.clone()),
        item('t', "タイトル", issue.title.clone()),
        item('u', "issue の URL", issue.url.clone()),
        item('b', "ブランチ名", issue.branch_name.clone()),
        item(
            'm',
            "Markdown リンク",
            format!("[{} {}]({})", issue.identifier, issue.title, issue.url),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::{copy_items, issue_copy_items};
    use crate::domain::issue::Issue;
    use crate::domain::pr::Pr;

    fn value(items: &[super::CopyItem], key: char) -> Result<&str, &str> {
        let item = items.iter().find(|i| i.key == key).unwrap();
        item.value.as_deref().map_err(String::as_str)
    }

    #[test]
    fn values_from_pr() {
        let mut pr = Pr::fixture(12, "abc-7-fix", "main");
        pr.title = "直す".into();
        pr.url = "https://github.com/o/r/pull/12".into();
        let items = copy_items(&pr, Some("ws"));
        assert_eq!(value(&items, 'b'), Ok("abc-7-fix"));
        assert_eq!(value(&items, 'n'), Ok("#12"));
        assert_eq!(
            value(&items, 'm'),
            Ok("[#12 直す](https://github.com/o/r/pull/12)")
        );
        assert_eq!(value(&items, 'i'), Ok("ABC-7"));
        assert_eq!(value(&items, 'l'), Ok("https://linear.app/ws/issue/ABC-7"));
    }

    #[test]
    fn linear_needs_key_and_workspace() {
        let mut pr = Pr::fixture(1, "feature/foo", "main");
        pr.title = "キー無し".into();
        let items = copy_items(&pr, None);
        assert!(value(&items, 'i').is_err());
        assert!(items.iter().all(|i| i.key != 'l'));
        let items = copy_items(&pr, Some("ws"));
        assert_eq!(value(&items, 'l'), Err("issue キーが無い"));
    }

    #[test]
    fn values_from_issue() {
        let issue = Issue {
            branch_name: "eng-1-fix".into(),
            ..Issue::fixture("ENG-1", &[])
        };
        let items = issue_copy_items(&issue);
        assert_eq!(value(&items, 'i'), Ok("ENG-1"));
        assert_eq!(value(&items, 'b'), Ok("eng-1-fix"));
        assert_eq!(
            value(&items, 'm'),
            Ok("[ENG-1 ENG-1 のタイトル](https://linear.app/ws/issue/ENG-1)")
        );
    }

    #[test]
    fn keys_are_unique() {
        let items = copy_items(&Pr::fixture(1, "b", "main"), Some("ws"));
        let mut keys: Vec<char> = items.iter().map(|i| i.key).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), items.len());
    }
}
