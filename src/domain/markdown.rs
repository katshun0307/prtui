//! PR ビューの本文の markdown を, 文字を変えずに種類ごとの区間に分ける.
//! 描画はせず元の文字のまま出すので, 折り返しの位置もブラウザで書いたときの行と同じになる.
//! CommonMark を全部は解かず, PR の本文とコメントでよく使う記法だけを行ごとに見る

/// 区間の種類. 色は ui が決める
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Plain,
    /// `#` から行末まで
    Heading,
    /// `>` で始まる行の全体
    Quote,
    /// コードブロックの囲み (` ``` ` / `~~~` と言語名)
    Fence,
    /// コードブロックの中の行
    CodeBlock,
    /// `` `code` ``
    CodeSpan,
    /// `**strong**` / `__strong__`
    Strong,
    /// `*em*` / `_em_`
    Emphasis,
    /// `~~strike~~`
    Strike,
    /// `[text]` / `![alt]`
    LinkText,
    /// リンクの `(url)`
    LinkUrl,
    /// `https://...` と `<https://...>`
    Url,
    /// `-` / `*` / `+` / `1.` / `1)`
    ListMarker,
    /// `[ ]`
    TaskOpen,
    /// `[x]`
    TaskDone,
    /// `---` などの水平線
    Rule,
    /// 表の `|` と区切りの行
    TableSep,
    /// `<details>` などの HTML のタグ
    Html,
    /// `@login` / `@org/team`
    Mention,
}

/// 1 行を区間に分けたもの. 区間の文字をつなげると元の行になる
pub type MarkedLine<'a> = Vec<(Mark, &'a str)>;

/// 本文を行ごとに区間に分ける. コードブロックの中は他の記法として扱わない
pub fn highlight(body: &str) -> Vec<MarkedLine<'_>> {
    let mut fence: Option<(char, usize)> = None;
    body.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if let Some((c, n)) = fence {
                if fence_of(trimmed).is_some_and(|(c2, n2)| c2 == c && n2 >= n)
                    && trimmed.trim_start_matches(c).trim().is_empty()
                {
                    fence = None;
                    return vec![(Mark::Fence, line)];
                }
                return vec![(Mark::CodeBlock, line)];
            }
            if let Some(f) = fence_of(trimmed) {
                fence = Some(f);
                return vec![(Mark::Fence, line)];
            }
            block_line(line)
        })
        .collect()
}

/// ` ``` ` か `~~~` (3 文字以上) で始まれば, その文字と長さ
fn fence_of(trimmed: &str) -> Option<(char, usize)> {
    let c = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = trimmed.len() - trimmed.trim_start_matches(c).len();
    (n >= 3).then_some((c, n))
}

/// コードブロックの外の 1 行. 行頭の記法を見て, 残りを `inline` に渡す
fn block_line(line: &str) -> MarkedLine<'_> {
    let trimmed = line.trim_start();
    let (indent, rest) = line.split_at(line.len() - trimmed.len());
    let mut out = Out::new(line);
    out.push(Mark::Plain, indent);

    if is_heading(rest) {
        out.push(Mark::Heading, rest);
    } else if rest.starts_with('>') {
        out.push(Mark::Quote, rest);
    } else if is_rule(rest) {
        out.push(Mark::Rule, rest);
    } else if rest.starts_with('|') {
        table_row(rest, &mut out);
    } else if let Some(n) = list_marker_len(rest) {
        let (marker, rest) = rest.split_at(n);
        out.push(Mark::ListMarker, marker);
        match task_box(rest) {
            Some((mark, len)) => {
                out.push(mark, &rest[..len]);
                inline(&rest[len..], &mut out);
            }
            None => inline(rest, &mut out),
        }
    } else {
        inline(rest, &mut out);
    }
    out.marks
}

/// `#` が 1〜6 個で, 後が空白か行末
fn is_heading(s: &str) -> bool {
    let n = s.len() - s.trim_start_matches('#').len();
    (1..=6).contains(&n) && s[n..].chars().next().is_none_or(|c| c == ' ')
}

/// 同じ `-` / `*` / `_` が 3 つ以上で, 間に空白だけがある
fn is_rule(s: &str) -> bool {
    let Some(c) = s.chars().next().filter(|c| matches!(c, '-' | '*' | '_')) else {
        return false;
    };
    s.chars().all(|x| x == c || x == ' ') && s.chars().filter(|&x| x == c).count() >= 3
}

/// 箇条書きの印と後ろの空白 1 つの長さ. `- ` / `* ` / `+ ` / `12. ` / `12) `
fn list_marker_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let n = if matches!(b.first(), Some(b'-' | b'*' | b'+')) {
        1
    } else {
        let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
        if !(1..=9).contains(&digits) || !matches!(b.get(digits), Some(b'.' | b')')) {
            return None;
        }
        digits + 1
    };
    match b.get(n) {
        Some(b' ') => Some(n + 1),
        None => Some(n),
        _ => None,
    }
}

/// 箇条書きの印の後の `[ ]` / `[x]`. 種類と, 後ろの空白までの長さ
fn task_box(s: &str) -> Option<(Mark, usize)> {
    let mark = match s.get(..3)? {
        "[ ]" => Mark::TaskOpen,
        "[x]" | "[X]" => Mark::TaskDone,
        _ => return None,
    };
    match s.as_bytes().get(3) {
        Some(b' ') | None => Some((mark, 3)),
        _ => None,
    }
}

/// 表の行. `|` を TableSep にし, セルを `inline` に渡す. 区切りの行 (`|---|:-:|`) は全体を TableSep にする
fn table_row<'a>(s: &'a str, out: &mut Out<'a>) {
    if s.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) {
        out.push(Mark::TableSep, s);
        return;
    }
    let mut rest = s;
    while let Some(i) = find_unescaped(rest, '|') {
        inline(&rest[..i], out);
        out.push(Mark::TableSep, &rest[i..i + 1]);
        rest = &rest[i + 1..];
    }
    inline(rest, out);
}

/// `\` で打ち消されていない c の位置. コードの中の `|` は見分けない
fn find_unescaped(s: &str, c: char) -> Option<usize> {
    let mut escaped = false;
    for (i, x) in s.char_indices() {
        if escaped {
            escaped = false;
        } else if x == '\\' {
            escaped = true;
        } else if x == c {
            return Some(i);
        }
    }
    None
}

/// 行の中の記法. 左から見て, 先に始まった記法を取る. 入れ子は見ない (`**[a](b)**` は全体を Strong にする)
fn inline<'a>(s: &'a str, out: &mut Out<'a>) {
    let mut plain = 0;
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        let prev = s[..i].chars().next_back();
        let found = match rest.as_bytes()[0] {
            b'\\' => {
                // 次の 1 文字は記法にしない
                i += 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                continue;
            }
            b'`' => code_span(rest).map(|n| vec![(Mark::CodeSpan, n)]),
            b'*' | b'_' | b'~' => emphasis(rest, prev).map(|(m, n)| vec![(m, n)]),
            b'!' if rest[1..].starts_with('[') => {
                link(&rest[1..]).map(|(t, u)| vec![(Mark::LinkText, 1 + t), (Mark::LinkUrl, u)])
            }
            b'[' => link(rest).map(|(t, u)| vec![(Mark::LinkText, t), (Mark::LinkUrl, u)]),
            b'<' => angle(rest).map(|(m, n)| vec![(m, n)]),
            b'h' if is_boundary(prev) => url_len(rest).map(|n| vec![(Mark::Url, n)]),
            b'@' if is_boundary(prev) => mention_len(rest).map(|n| vec![(Mark::Mention, n)]),
            _ => None,
        };
        match found {
            Some(parts) => {
                out.push(Mark::Plain, &s[plain..i]);
                for (mark, n) in parts {
                    out.push(mark, &s[i..i + n]);
                    i += n;
                }
                plain = i;
            }
            None => i += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    out.push(Mark::Plain, &s[plain..]);
}

/// 英数字の直後でない. URL と mention を単語の途中から始めないため
fn is_boundary(prev: Option<char>) -> bool {
    prev.is_none_or(|c| !c.is_alphanumeric())
}

/// 同じ数の `` ` `` で閉じるまでの長さ. 閉じなければ None
fn code_span(s: &str) -> Option<usize> {
    let n = s.len() - s.trim_start_matches('`').len();
    let mut from = n;
    while let Some(j) = s[from..].find('`') {
        let start = from + j;
        let run = s[start..].len() - s[start..].trim_start_matches('`').len();
        if run == n {
            return Some(start + n);
        }
        from = start + run;
    }
    None
}

/// `**` `__` `~~` `*` `_` で始まり, 同じ印で閉じるまでの種類と長さ.
/// 印の直後と閉じる印の直前が空白なら記法にしない (`a * b * c` を斜体にしないため).
/// `_` は単語の途中では記法にしない (`snake_case` を斜体にしないため)
fn emphasis(s: &str, prev: Option<char>) -> Option<(Mark, usize)> {
    let (delim, mark) = if s.starts_with("**") {
        ("**", Mark::Strong)
    } else if s.starts_with("__") {
        ("__", Mark::Strong)
    } else if s.starts_with("~~") {
        ("~~", Mark::Strike)
    } else if s.starts_with('*') {
        ("*", Mark::Emphasis)
    } else if s.starts_with('_') {
        ("_", Mark::Emphasis)
    } else {
        return None;
    };
    let underscore = delim.starts_with('_');
    if underscore && !is_boundary(prev) {
        return None;
    }
    let body = &s[delim.len()..];
    if body.starts_with([' ', '\t']) || body.is_empty() {
        return None;
    }
    let mut from = 0;
    while let Some(j) = body[from..].find(delim) {
        let end = from + j;
        let after = body[end + delim.len()..].chars().next();
        from = end + delim.len();
        let space_before = end == 0 || body[..end].ends_with([' ', '\t']);
        // `**` の途中の `*` で閉じない
        let in_double = delim.len() == 1 && after.is_some_and(|c| delim.starts_with(c));
        let in_word = underscore && after.is_some_and(char::is_alphanumeric);
        if !(space_before || in_double || in_word) {
            return Some((mark, delim.len() + end + delim.len()));
        }
    }
    None
}

/// `[text](url)` の `[text]` と `(url)` の長さ. `]` の直後に `(` が無ければ None
fn link(s: &str) -> Option<(usize, usize)> {
    let close = find_unescaped(s, ']')?;
    let rest = &s[close + 1..];
    if !rest.starts_with('(') {
        return None;
    }
    let end = rest.find(')')?;
    Some((close + 1, end + 1))
}

/// `<` で始まる HTML のタグか `<https://...>`
fn angle(s: &str) -> Option<(Mark, usize)> {
    let end = s.find('>')? + 1;
    let inner = &s[1..end - 1];
    if url_len(inner) == Some(inner.len()) {
        return Some((Mark::Url, end));
    }
    let name = inner.strip_prefix('/').unwrap_or(inner);
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        .then_some((Mark::Html, end))
}

/// `http://` / `https://` から空白までの長さ. 末尾の句読点と閉じ括弧は含めない
fn url_len(s: &str) -> Option<usize> {
    if !(s.starts_with("https://") || s.starts_with("http://")) {
        return None;
    }
    let end = s
        .find(|c: char| c.is_whitespace() || c == '<')
        .unwrap_or(s.len());
    let url = s[..end].trim_end_matches(['.', ',', ':', ';', ')', '!', '?', '"', '\'']);
    Some(url.len())
}

/// `@login` / `@org/team` の長さ. login は英数字と `-`
fn mention_len(s: &str) -> Option<usize> {
    let word = |t: &str| {
        t.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(t.len())
    };
    let n = word(&s[1..]);
    if n == 0 {
        return None;
    }
    let mut len = 1 + n;
    if let Some(team) = s[len..].strip_prefix('/') {
        let m = word(team);
        if m > 0 {
            len += 1 + m;
        }
    }
    Some(len)
}

/// 区間を足す. 空の区間は捨て, 種類が前と同じならつなげる
struct Out<'a> {
    /// 区間はすべてこの行の部分文字列
    line: &'a str,
    marks: MarkedLine<'a>,
}

impl<'a> Out<'a> {
    fn new(line: &'a str) -> Self {
        Out {
            line,
            marks: vec![],
        }
    }

    fn push(&mut self, mark: Mark, text: &'a str) {
        if text.is_empty() {
            return;
        }
        if let Some((m, prev)) = self.marks.last_mut()
            && *m == mark
        {
            // 隣り合う区間なので, 行の上の位置で前の区間の先頭から text の末尾までを取る
            let base = self.line.as_ptr() as usize;
            let start = prev.as_ptr() as usize - base;
            let end = text.as_ptr() as usize - base + text.len();
            *prev = &self.line[start..end];
            return;
        }
        self.marks.push((mark, text));
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::Mark::*;
    use super::*;

    fn one(line: &str) -> MarkedLine<'_> {
        highlight(line).remove(0)
    }

    #[test]
    fn keeps_text() {
        let body =
            "# 見出し\n- [x] **太字** と `code` と [リンク](https://a.b)\n| a | b |\n|---|---|\n";
        for (line, marked) in body.lines().zip(highlight(body)) {
            let joined: String = marked.iter().map(|(_, t)| *t).collect();
            assert_eq!(joined, line);
        }
    }

    #[test]
    fn blocks() {
        assert_eq!(one("## 概要"), vec![(Heading, "## 概要")]);
        assert_eq!(
            one("#123 は見出しでない"),
            vec![(Plain, "#123 は見出しでない")]
        );
        assert_eq!(one("> 引用 `x`"), vec![(Quote, "> 引用 `x`")]);
        assert_eq!(one("---"), vec![(Rule, "---")]);
        assert_eq!(one("* * *"), vec![(Rule, "* * *")]);
        assert_eq!(
            one("  - 項目"),
            vec![(Plain, "  "), (ListMarker, "- "), (Plain, "項目")]
        );
        assert_eq!(one("12. 項目"), vec![(ListMarker, "12. "), (Plain, "項目")]);
        assert_eq!(
            one("- [ ] まだ"),
            vec![(ListMarker, "- "), (TaskOpen, "[ ]"), (Plain, " まだ")]
        );
        assert_eq!(
            one("- [x] 済み"),
            vec![(ListMarker, "- "), (TaskDone, "[x]"), (Plain, " 済み")]
        );
        assert_eq!(
            one("-1 は箇条書きでない"),
            vec![(Plain, "-1 は箇条書きでない")]
        );
    }

    #[test]
    fn code_block() {
        let body = "```rust\n# 見出しでない\n**x**\n```\n# 見出し";
        assert_eq!(
            highlight(body),
            vec![
                vec![(Fence, "```rust")],
                vec![(CodeBlock, "# 見出しでない")],
                vec![(CodeBlock, "**x**")],
                vec![(Fence, "```")],
                vec![(Heading, "# 見出し")],
            ]
        );
        // 開いたものより短い囲みでは閉じない
        let body = "````\n```\n````";
        assert_eq!(
            highlight(body),
            vec![
                vec![(Fence, "````")],
                vec![(CodeBlock, "```")],
                vec![(Fence, "````")],
            ]
        );
    }

    #[test]
    fn table() {
        assert_eq!(
            one("| `a` | b |"),
            vec![
                (TableSep, "|"),
                (Plain, " "),
                (CodeSpan, "`a`"),
                (Plain, " "),
                (TableSep, "|"),
                (Plain, " b "),
                (TableSep, "|"),
            ]
        );
        assert_eq!(one("|---|:-:|"), vec![(TableSep, "|---|:-:|")]);
    }

    #[test]
    fn inlines() {
        assert_eq!(
            one("a `b` **c** *d* ~~e~~ _f_"),
            vec![
                (Plain, "a "),
                (CodeSpan, "`b`"),
                (Plain, " "),
                (Strong, "**c**"),
                (Plain, " "),
                (Emphasis, "*d*"),
                (Plain, " "),
                (Strike, "~~e~~"),
                (Plain, " "),
                (Emphasis, "_f_"),
            ]
        );
        assert_eq!(one("``a ` b``"), vec![(CodeSpan, "``a ` b``")]);
        // コードの中は他の記法にしない
        assert_eq!(one("`**a**`"), vec![(CodeSpan, "`**a**`")]);
    }

    #[test]
    fn not_emphasis() {
        for s in [
            "snake_case_name",
            "a * b * c",
            "2*3",
            "閉じない **a",
            "\\*a\\*",
            "`閉じない",
        ] {
            assert_eq!(one(s), vec![(Plain, s)], "{s}");
        }
    }

    #[test]
    fn links_and_urls() {
        assert_eq!(
            one("見る [ドキュメント](https://a.b/c) へ"),
            vec![
                (Plain, "見る "),
                (LinkText, "[ドキュメント]"),
                (LinkUrl, "(https://a.b/c)"),
                (Plain, " へ"),
            ]
        );
        assert_eq!(
            one("![img](x.png)"),
            vec![(LinkText, "![img]"), (LinkUrl, "(x.png)")]
        );
        assert_eq!(one("[a] だけ"), vec![(Plain, "[a] だけ")]);
        assert_eq!(
            one("詳細は https://a.b/c. 以上"),
            vec![
                (Plain, "詳細は "),
                (Url, "https://a.b/c"),
                (Plain, ". 以上")
            ]
        );
        assert_eq!(
            one("(https://a.b)"),
            vec![(Plain, "("), (Url, "https://a.b"), (Plain, ")")]
        );
        assert_eq!(one("<https://a.b>"), vec![(Url, "<https://a.b>")]);
    }

    #[test]
    fn html_and_mentions() {
        assert_eq!(
            one("<details><summary>開く</summary>"),
            vec![
                (Html, "<details><summary>"),
                (Plain, "開く"),
                (Html, "</summary>"),
            ]
        );
        assert_eq!(one("a < b > c"), vec![(Plain, "a < b > c")]);
        assert_eq!(
            one("@katshun と @org/team-a へ"),
            vec![
                (Mention, "@katshun"),
                (Plain, " と "),
                (Mention, "@org/team-a"),
                (Plain, " へ"),
            ]
        );
        assert_eq!(one("a@b.c"), vec![(Plain, "a@b.c")]);
    }
}
