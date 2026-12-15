//! PR ビューの `M` のマージの確認画面. 方法のキー (s / m / r) か, 既定の方法の Enter でマージし,
//! 他のキーで取りやめる. repo で許可された方法は初めて開いたときに取る

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::app::event::Effect;
use crate::app::state::{AppState, MergeMenu};
use crate::domain::merge::{MergeMethod, MergeSettings};

/// PR `n` の確認画面を開く. 自分が author か assignee の PR だけが対象.
/// Draft とコンフリクトしている PR は GitHub がマージしないので開かない
pub(super) fn open_merge(state: &mut AppState, n: u64) -> Vec<Effect> {
    if state.busy.is_some() {
        return vec![];
    }
    let Some(pr) = state.mergeable_pr(n) else {
        state.report(
            n,
            format!("#{n} は自分が author でも assignee でもないのでマージできない"),
            true,
        );
        return vec![];
    };
    if pr.is_draft {
        state.report(
            n,
            format!("#{n} は Draft なのでマージできない. 一覧の O で open にする"),
            true,
        );
        return vec![];
    }
    if pr.is_conflicting() {
        state.report(
            n,
            format!("#{n} はコンフリクトしているのでマージできない"),
            true,
        );
        return vec![];
    }
    let menu = MergeMenu {
        number: n,
        head_oid: pr.head_ref_oid.clone(),
    };
    state.push(menu);
    if state.merge_settings.is_some() || state.merge_settings_loading {
        return vec![];
    }
    state.merge_settings_loading = true;
    vec![Effect::FetchMergeSettings]
}

/// 方法が決まればマージし, 決まらなければ閉じる. 方法の取得中は方法のキーも取りやめになる
pub(super) fn merge_key(state: &mut AppState, key: KeyEvent) -> Vec<Effect> {
    let Some(menu) = state.pop_merge_menu() else {
        return vec![];
    };
    let method = state
        .merge_settings
        .as_ref()
        .and_then(|s| chosen(s, key.code));
    let Some(method) = method else {
        state.report(
            menu.number,
            format!("#{} のマージを取りやめた", menu.number),
            false,
        );
        return vec![];
    };
    state.busy = Some(format!(
        "#{} を {} でマージしている…",
        menu.number,
        method.label()
    ));
    vec![Effect::Merge {
        number: menu.number,
        method,
        head_oid: menu.head_oid,
    }]
}

fn chosen(settings: &MergeSettings, code: KeyCode) -> Option<MergeMethod> {
    match code {
        KeyCode::Enter => settings.default,
        KeyCode::Char(c) => settings.by_key(c),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use ratatui::crossterm::event::KeyCode;

    use super::super::test_util::{code, custom_state, key, message, pr, review_state, state};
    use crate::app::event::{Effect, Event, WatchUntil};
    use crate::app::state::AppState;
    use crate::app::state::MergeMenu;
    use crate::app::update::{handle_event, handle_key};
    use crate::domain::merge::{MergeMethod, MergeOutcome, MergeSettings};
    use crate::domain::pr::{MyReview, Pr};

    fn settings() -> MergeSettings {
        MergeSettings::new(
            vec![MergeMethod::Squash, MergeMethod::Merge],
            Some(MergeMethod::Merge),
        )
    }

    /// 選択中の PR の PR ビューを開いていなければ開き, `M` を押す
    fn press_merge(s: &mut AppState) -> Vec<Effect> {
        if s.pr_view().is_none() {
            handle_key(s, key('p'));
        }
        handle_key(s, key('M'))
    }

    /// マージは PR ビューでだけ受け, 一覧の M は案内を出すだけ
    #[test]
    fn list_does_not_merge() {
        let mut s = state(vec![pr(1)]);
        assert!(handle_key(&mut s, key('M')).is_empty());
        assert!(s.merge_menu().is_none());
        assert_eq!(message(&s), ("M は PR ビュー (p) で使う", true));
    }

    #[test]
    fn open_fetches_settings_once() {
        let mut s = state(vec![pr(1)]);
        assert_eq!(press_merge(&mut s), vec![Effect::FetchMergeSettings]);
        assert_eq!(
            s.merge_menu(),
            Some(&MergeMenu {
                number: 1,
                head_oid: "oid1".into()
            })
        );
        assert!(s.merge_settings_loading);
        handle_event(&mut s, Event::FetchedMergeSettings(Ok(settings())));
        assert!(!s.merge_settings_loading);
        assert_eq!(s.merge_settings, Some(settings()));

        // 2 回目は取り直さない
        handle_key(&mut s, code(KeyCode::Esc));
        assert!(press_merge(&mut s).is_empty());
        assert!(s.merge_menu().is_some());
    }

    #[test]
    fn method_key_merges_with_head() {
        let mut s = state(vec![pr(1)]);
        s.merge_settings = Some(settings());
        assert!(press_merge(&mut s).is_empty());
        assert_eq!(
            handle_key(&mut s, key('s')),
            vec![Effect::Merge {
                number: 1,
                method: MergeMethod::Squash,
                head_oid: "oid1".into(),
            }]
        );
        assert!(s.merge_menu().is_none());
        assert_eq!(s.busy.as_deref(), Some("#1 を squash でマージしている…"));
    }

    #[test]
    fn enter_uses_default() {
        let mut s = state(vec![pr(1)]);
        s.merge_settings = Some(settings());
        press_merge(&mut s);
        assert_eq!(
            handle_key(&mut s, code(KeyCode::Enter)),
            vec![Effect::Merge {
                number: 1,
                method: MergeMethod::Merge,
                head_oid: "oid1".into(),
            }]
        );
    }

    #[test]
    fn other_keys_cancel() {
        // 許可されていない方法, 既定が無いときの Enter, 取得中の方法のキーはどれも取りやめ
        let no_default = MergeSettings::new(vec![MergeMethod::Squash], None);
        for (settings, k) in [
            (Some(settings()), key('r')),
            (Some(settings()), key('j')),
            (Some(settings()), code(KeyCode::Esc)),
            (Some(no_default), code(KeyCode::Enter)),
            (None, key('s')),
        ] {
            let mut s = state(vec![pr(1)]);
            s.merge_settings = settings;
            s.merge_settings_loading = s.merge_settings.is_none();
            press_merge(&mut s);
            assert!(handle_key(&mut s, k).is_empty(), "{k:?}");
            assert!(s.merge_menu().is_none());
            assert!(s.busy.is_none());
            assert_eq!(message(&s), ("#1 のマージを取りやめた", false));
        }
    }

    #[test]
    fn draft_and_conflict_do_not_open() {
        let mut d = pr(1);
        d.is_draft = true;
        let mut c = pr(2);
        c.mergeable = "CONFLICTING".into();
        let mut s = state(vec![d, c]);
        assert!(press_merge(&mut s).is_empty());
        let text = "#1 は Draft なのでマージできない. 一覧の O で open にする";
        assert_eq!(message(&s), (text, true));
        // 一覧のフッターは PR ビューに隠れるので, PR ビューにも出す
        assert_eq!(s.pr_view().and_then(|v| v.error.as_deref()), Some(text));
        handle_key(&mut s, code(KeyCode::Esc));
        handle_key(&mut s, key('j'));
        assert!(press_merge(&mut s).is_empty());
        assert_eq!(
            message(&s),
            ("#2 はコンフリクトしているのでマージできない", true)
        );
        assert!(s.merge_menu().is_none());
    }

    fn assigned(n: u64, assigned: bool) -> Pr {
        let mut p = pr(n);
        p.my_review = Some(MyReview {
            requested: true,
            last: None,
            via_teams: vec![],
            requested_at: None,
            assigned,
        });
        p
    }

    /// レビュータブでは自分が assignee の PR だけマージできる. 自分タブに無くても確認画面に出す
    #[test]
    fn review_tab_merges_only_assigned() {
        let mut s = review_state(vec![], vec![assigned(10, true), assigned(11, false)]);
        s.merge_settings = Some(settings());
        handle_key(&mut s, key('2'));
        assert!(press_merge(&mut s).is_empty());
        assert_eq!(s.merge_pr().map(|p| p.number), Some(10));
        assert_eq!(
            handle_key(&mut s, key('s')),
            vec![Effect::Merge {
                number: 10,
                method: MergeMethod::Squash,
                head_oid: "oid10".into(),
            }]
        );

        s.busy = None;
        handle_key(&mut s, code(KeyCode::Esc));
        handle_key(&mut s, key('j'));
        assert!(press_merge(&mut s).is_empty());
        assert!(s.merge_menu().is_none());
        assert_eq!(
            message(&s),
            (
                "#11 は自分が author でも assignee でもないのでマージできない",
                true
            )
        );
    }

    /// どのタブから PR ビューを開いても, 自分が author か assignee の PR (自分タブにある PR) ならマージできる
    #[test]
    fn custom_tab_merges_own_pr() {
        let mut s = custom_state(vec![pr(1)], vec![pr(1), pr(20)]);
        s.merge_settings = Some(settings());
        handle_key(&mut s, key('3'));
        assert!(press_merge(&mut s).is_empty());
        assert_eq!(s.merge_pr().map(|p| p.number), Some(1));
        handle_key(&mut s, code(KeyCode::Esc));
        assert_eq!(
            s.pr_view().and_then(|v| v.notice.as_deref()),
            Some("#1 のマージを取りやめた")
        );

        handle_key(&mut s, code(KeyCode::Esc));
        handle_key(&mut s, key('j'));
        assert!(press_merge(&mut s).is_empty());
        assert!(s.merge_menu().is_none());
    }

    /// レビュータブにある PR をマージしたら, 1 件の取り直しが反映されないレビュータブも取り直す
    #[test]
    fn merged_from_review_tab_refetches_reviews() {
        let mut s = review_state(vec![], vec![assigned(10, true)]);
        assert_eq!(
            handle_event(
                &mut s,
                Event::Merged {
                    number: 10,
                    method: MergeMethod::Squash,
                    res: Ok(MergeOutcome::Merged),
                }
            ),
            vec![
                Effect::Watch {
                    number: 10,
                    until: WatchUntil::Gone,
                },
                Effect::Fetch,
                Effect::FetchReviews,
            ]
        );
        assert!(s.review.loading);
    }

    #[test]
    fn settings_error_closes_menu() {
        let mut s = state(vec![pr(1)]);
        press_merge(&mut s);
        handle_event(
            &mut s,
            Event::FetchedMergeSettings(Err(anyhow::anyhow!("HTTP 502"))),
        );
        assert!(s.merge_menu().is_none() && s.merge_settings.is_none());
        assert!(!s.merge_settings_loading);
        assert_eq!(message(&s), ("マージ方法の取得失敗: HTTP 502", true));
        // 次に開いたら取り直す
        assert_eq!(press_merge(&mut s), vec![Effect::FetchMergeSettings]);
    }

    #[test]
    fn merged_watches_until_gone_and_refetches() {
        let mut s = state(vec![pr(1)]);
        s.busy = Some("…".into());
        assert_eq!(
            handle_event(
                &mut s,
                Event::Merged {
                    number: 1,
                    method: MergeMethod::Squash,
                    res: Ok(MergeOutcome::Merged),
                }
            ),
            vec![
                Effect::Watch {
                    number: 1,
                    until: WatchUntil::Gone,
                },
                Effect::Fetch
            ]
        );
        assert!(s.busy.is_none() && s.mine.loading);
        assert_eq!(message(&s), ("#1 を squash でマージした", false));

        assert_eq!(
            handle_event(
                &mut s,
                Event::Merged {
                    number: 1,
                    method: MergeMethod::Squash,
                    res: Ok(MergeOutcome::Enqueued),
                }
            ),
            vec![Effect::Watch {
                number: 1,
                until: WatchUntil::Immediately,
            }]
        );
        assert_eq!(message(&s), ("#1 を merge queue に入れた", false));

        assert_eq!(
            handle_event(
                &mut s,
                Event::Merged {
                    number: 1,
                    method: MergeMethod::Squash,
                    res: Err(anyhow::anyhow!("head branch was modified")),
                }
            ),
            vec![Effect::Watch {
                number: 1,
                until: WatchUntil::Immediately,
            }]
        );
        assert_eq!(
            message(&s),
            ("#1 のマージ失敗: head branch was modified", true)
        );
    }
}
