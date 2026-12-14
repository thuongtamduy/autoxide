//! Tách mã Rust thành token, bỏ comment và khoảng trắng — đủ để so hai bản của một file (khung của
//! `stable-signatures`, vùng phụ thuộc feature của `release-clippy`). Không phải bộ tách của rustc: chỉ cần nhận đúng
//! comment, chuỗi, ký tự, định danh và dấu ngoặc.

/// Một token kèm dòng (đánh số từ 1) chứa ký tự đầu và ký tự cuối của nó: chuỗi nhiều dòng trải qua nhiều dòng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub text: String,
    pub first_line: usize,
    pub last_line: usize,
}

/// Tách `source` thành token: bỏ khoảng trắng và comment, giữ chuỗi / ký tự nguyên văn. Ranh giới token không cần
/// đúng như rustc — hai bản được tách cùng một cách. `None`: chuỗi hay comment chưa đóng.
pub fn tokens(source: &str) -> Option<Vec<String>> {
    spanned(source).map(|tokens| tokens.into_iter().map(|token| token.text).collect())
}

/// Như [`tokens`], kèm dòng của mỗi token.
pub fn spanned(source: &str) -> Option<Vec<Token>> {
    lex(source).map(|(tokens, _)| tokens)
}

/// Dòng (đầu, cuối) của một comment khối.
pub type BlockComment = (usize, usize);

/// Như [`spanned`], cộng dòng (đầu, cuối) của mỗi comment khối (`/* … */`, kể cả `/** … */`).
pub fn lex(source: &str) -> Option<(Vec<Token>, Vec<BlockComment>)> {
    let chars: Vec<char> = source.chars().collect();
    // Dòng của từng ký tự: tính một lần, tra theo vị trí.
    let mut line_of = Vec::with_capacity(chars.len() + 1);
    let mut line = 1;
    for &c in &chars {
        line_of.push(line);
        if c == '\n' {
            line += 1;
        }
    }
    line_of.push(line);
    let mut tokens = Vec::new();
    let mut blocks = Vec::new();
    let mut push = |start: usize, end: usize| {
        tokens.push(Token {
            text: chars[start..end].iter().collect(),
            first_line: line_of[start],
            last_line: line_of[end.saturating_sub(1).max(start)],
        });
    };
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let next = chars.get(i + 1).copied();
        if c.is_whitespace() {
            i += 1;
        } else if c == '/' && next == Some('/') {
            while chars.get(i).is_some_and(|&c| c != '\n') {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            let end = block_comment_end(&chars, i)?;
            blocks.push((line_of[i], line_of[end.saturating_sub(1)]));
            i = end;
        } else if c == '"' {
            let end = string_end(&chars, i + 1)?;
            push(i, end);
            i = end;
        } else if c == '\'' {
            let end = quote_end(&chars, i);
            push(i, end);
            i = end;
        } else if c.is_alphanumeric() || c == '_' {
            let start = i;
            while chars.get(i).is_some_and(|&c| c.is_alphanumeric() || c == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            i = literal_after_prefix(&chars, &word, i)?;
            push(start, i);
        } else {
            let pair = next.map(|next| [c, next]);
            if matches!(pair, Some(['-', '>'] | ['=', '>'] | [':', ':'])) {
                push(i, i + 2);
                i += 2;
            } else {
                push(i, i + 1);
                i += 1;
            }
        }
    }
    Some((tokens, blocks))
}

/// Vị trí ngay sau comment khối bắt đầu ở `start` (comment khối của Rust lồng được). `None`: chưa đóng.
fn block_comment_end(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 0;
    let mut i = start;
    loop {
        match (chars.get(i)?, chars.get(i + 1)) {
            ('/', Some('*')) => {
                depth += 1;
                i += 2;
            }
            ('*', Some('/')) => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
}

/// Vị trí ngay sau dấu `"` đóng của chuỗi thường có nội dung bắt đầu ở `start`. `None`: chưa đóng.
fn string_end(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start;
    loop {
        match chars.get(i)? {
            '\\' => i += 2,
            '"' => return Some(i + 1),
            _ => i += 1,
        }
    }
}

/// Ký tự (`'x'`, `'\n'`, `'\u{1F600}'`) hay lifetime / nhãn (`'a`) bắt đầu ở `start`; trả vị trí ngay sau nó.
fn quote_end(chars: &[char], start: usize) -> usize {
    let mut i = start + 1;
    if chars.get(i) == Some(&'\\') {
        // Ký tự thoát: tới dấu `'` đóng.
        i += 2;
        while chars.get(i).is_some_and(|&c| c != '\'') {
            i += 1;
        }
        return (i + 1).min(chars.len());
    }
    if chars.get(i + 1) == Some(&'\'') {
        return i + 2;
    }
    while chars.get(i).is_some_and(|&c| c.is_alphanumeric() || c == '_') {
        i += 1;
    }
    i
}

/// `word` vừa đọc tới `end` có thể là tiền tố của chuỗi / ký tự (`b"…"`, `r#"…"#`, `br"…"`, `c"…"`, `b'x'`) hay định
/// danh thô (`r#type`): trả vị trí ngay sau cả literal; không phải thì trả `end`. `None`: chuỗi chưa đóng.
fn literal_after_prefix(chars: &[char], word: &str, end: usize) -> Option<usize> {
    let next = chars.get(end).copied();
    match (word, next) {
        ("b" | "c", Some('"')) => string_end(chars, end + 1),
        ("b", Some('\'')) => Some(quote_end(chars, end)),
        ("r" | "br" | "cr", Some('"' | '#')) => {
            let mut i = end;
            let mut hashes = 0;
            while chars.get(i) == Some(&'#') {
                hashes += 1;
                i += 1;
            }
            if chars.get(i) != Some(&'"') {
                // `r#type`: định danh thô, phần tên đọc tiếp như định danh.
                while chars.get(i).is_some_and(|&c| c.is_alphanumeric() || c == '_') {
                    i += 1;
                }
                return Some(i);
            }
            i += 1;
            loop {
                if chars.get(i)? == &'"'
                    && (1..=hashes).all(|offset| chars.get(i + offset) == Some(&'#'))
                {
                    return Some(i + 1 + hashes);
                }
                i += 1;
            }
        }
        _ => Some(end),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dong_cua_token_tinh_ca_chuoi_nhieu_dong_bo_comment() {
        let found = spanned("fn f() {\n    // x\n    let s = \"a\nb\"; g()\n}\n").unwrap();
        let texts: Vec<&str> = found.iter().map(|token| token.text.as_str()).collect();
        assert_eq!(
            texts,
            ["fn", "f", "(", ")", "{", "let", "s", "=", "\"a\nb\"", ";", "g", "(", ")", "}"]
        );
        let string = &found[8];
        assert_eq!((string.first_line, string.last_line), (3, 4));
        let call = &found[10];
        assert_eq!((call.first_line, call.last_line), (4, 4));
        assert_eq!(found[13].first_line, 5);
        let (_, blocks) = lex("a\n/** x\n  y */ b\n/* c */\n").unwrap();
        assert_eq!(blocks, [(2, 3), (4, 4)]);
    }
}
