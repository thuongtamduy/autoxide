// Bộ đọc văn bản SQL vừa đủ cho `db.sql`: biết đâu là chú thích, chuỗi, tên trong nháy — để thay tham số `:name`
// (`render_text`) và kiểm câu đổi phiên (`session`) chỉ trên phần là code, không trên chữ nằm trong chuỗi
// (`'mailto:info'` không phải tham số `:info`). Một bộ đọc cho cả hai chỗ: hai chỗ đọc lệch nhau thì chỗ này thấy
// tham số mà chỗ kia thấy chuỗi.
//
// Cú pháp theo database: Postgres có `E'…'` (`\` thoát), `$tag$…$tag$`, chú thích lồng nhau; SQLite có tên trong
// `` `…` `` và `[…]`, chú thích không lồng.

use sea_orm::DbBackend;

/// What [`literal`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Literal {
    /// `-- …` or `/* … */`.
    Comment,
    /// A string: `'…'`, `E'…'`, `$tag$…$tag$`.
    Text,
    /// A quoted name: `"…"`, and on SQLite `` `…` `` / `[…]`.
    Name,
}

/// Character of a name (`$` of Postgres and characters outside ASCII included).
pub(super) fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()
}

/// The comment, string or quoted name that starts at `index`, if any: its kind and the index just past its end (the
/// end of the text when it is not closed).
pub(super) fn literal(
    characters: &[char],
    index: usize,
    backend: DbBackend,
) -> Option<(Literal, usize)> {
    let postgres = backend == DbBackend::Postgres;
    let at = |index: usize| characters.get(index).copied();
    let character = at(index)?;
    let previous = index.checked_sub(1).and_then(at);
    let next = at(index + 1);
    if character == '-' && next == Some('-') {
        // Hết dòng: SQLite chỉ `\n`; Postgres cả `\r` (không thì `--x\r, set_config(…)` lọt kiểm câu đổi phiên).
        let ends = |c: char| c == '\n' || (postgres && c == '\r');
        let mut end = index;
        while at(end).is_some_and(|c| !ends(c)) {
            end += 1;
        }
        return Some((Literal::Comment, end));
    }
    if character == '/' && next == Some('*') {
        let mut depth = 0;
        let mut end = index;
        while let Some(c) = at(end) {
            if c == '/' && at(end + 1) == Some('*') && (postgres || depth == 0) {
                depth += 1;
                end += 2;
            } else if c == '*' && at(end + 1) == Some('/') {
                depth -= 1;
                end += 2;
                if depth == 0 {
                    break;
                }
            } else {
                end += 1;
            }
        }
        return Some((Literal::Comment, end));
    }
    if character == '\'' {
        // `E'…'` của Postgres: `\` thoát ký tự sau (`E'\''` là một nháy). `''` thoát nháy ở mọi chuỗi.
        let escapes = postgres
            && matches!(previous, Some('e' | 'E'))
            && !index.checked_sub(2).and_then(at).is_some_and(word_char);
        let mut end = index + 1;
        while let Some(c) = at(end) {
            let doubled = c == '\'' && at(end + 1) == Some('\'');
            if (escapes && c == '\\') || doubled {
                end += 2;
            } else if c == '\'' {
                end += 1;
                break;
            } else {
                end += 1;
            }
        }
        return Some((Literal::Text, end.min(characters.len())));
    }
    if character == '"' || (!postgres && matches!(character, '`' | '[')) {
        let close = if character == '[' { ']' } else { character };
        let mut end = index + 1;
        while let Some(c) = at(end) {
            end += 1;
            if c == close && close != ']' && at(end) == Some(close) {
                // `""` (hay ``` `` ```) trong tên: một nháy, tên chưa hết.
                end += 1;
                continue;
            }
            if c == close {
                break;
            }
        }
        return Some((Literal::Name, end));
    }
    if postgres
        && character == '$'
        && !previous.is_some_and(word_char)
        && let Some(tag) = dollar_tag(&characters[index..])
    {
        let mut end = index + tag.len();
        while end < characters.len() && !characters[end..].starts_with(&tag) {
            end += 1;
        }
        return Some((Literal::Text, (end + tag.len()).min(characters.len())));
    }
    None
}

// `$tag$` (hay `$$`) ở đầu `rest`, nếu có. `$1` (tham số) không phải: thẻ không mở đầu bằng chữ số.
fn dollar_tag(rest: &[char]) -> Option<Vec<char>> {
    let mut tag = vec!['$'];
    for (position, &c) in rest.iter().enumerate().skip(1) {
        tag.push(c);
        if c == '$' {
            return Some(tag);
        }
        let letter = c.is_alphabetic() || c == '_' || !c.is_ascii();
        if !(letter || (position > 1 && c.is_ascii_digit())) {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str, backend: DbBackend) -> Option<(Literal, String)> {
        let characters: Vec<char> = text.chars().collect();
        literal(&characters, 0, backend)
            .map(|(kind, end)| (kind, characters[..end].iter().collect()))
    }

    #[test]
    fn doc_dung_cho_ket_thuc() {
        let both = [DbBackend::Postgres, DbBackend::Sqlite];
        for backend in both {
            assert_eq!(found("'a''b' x", backend), Some((Literal::Text, "'a''b'".into())));
            assert_eq!(found("-- a\nx", backend), Some((Literal::Comment, "-- a".into())));
            assert_eq!(found("\"a\"\"b\" x", backend), Some((Literal::Name, "\"a\"\"b\"".into())));
            assert_eq!(found("'chưa đóng", backend), Some((Literal::Text, "'chưa đóng".into())));
            assert_eq!(found("x", backend), None);
        }
        assert_eq!(
            found("/* a /* b */ c */ x", DbBackend::Postgres),
            Some((Literal::Comment, "/* a /* b */ c */".into()))
        );
        assert_eq!(
            found("/* a /* b */ c */ x", DbBackend::Sqlite),
            Some((Literal::Comment, "/* a /* b */".into()))
        );
        assert_eq!(
            found("$q$ a:b $q$ x", DbBackend::Postgres),
            Some((Literal::Text, "$q$ a:b $q$".into()))
        );
        assert_eq!(found("$1 x", DbBackend::Postgres), None);
        assert_eq!(found("-- a\rx", DbBackend::Postgres), Some((Literal::Comment, "-- a".into())));
        assert_eq!(found("[a:b] x", DbBackend::Sqlite), Some((Literal::Name, "[a:b]".into())));
        assert_eq!(found("[1:2]", DbBackend::Postgres), None);
    }
}
