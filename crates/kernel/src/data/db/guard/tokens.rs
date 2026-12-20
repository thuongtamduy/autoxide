//! The SQL reader of the runtime tenant guard: splits a statement into the few tokens the guard needs (names, `.`,
//! `=`, parameters, brackets), skipping strings and comments. Split from `guard.rs` by responsibility.

use sea_orm::DbBackend;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token {
    // Tên (bảng, cột, từ khoá), chữ thường; tên trong ngoặc kép giữ nguyên chữ.
    Name(String),
    // Tên chắc chắn không phải từ khoá dù viết trùng một từ khoá chốt chặn đọc: tên trong ngoặc (`"order"`), hay từ khoá
    // không ngoặc mà `keywords::classify` thấy đứng ở chỗ tên (SQLite `AND do OR 1`). Đọc được làm tên gắn / tiền tố cột,
    // không bao giờ khớp từ khoá.
    Quoted(String),
    Dot,
    Equals,
    // Chỉ số (từ 0) của giá trị được gắn.
    Placeholder(usize),
    Open,
    Close,
    Comma,
    // Một chuỗi `'…'`, nội dung chữ thường (SQLite nhận chuỗi ở chỗ tên: `FROM 'bảng'`, `SET 'cột' = …`).
    Text(String),
    // Thứ chốt chặn không đọc chắc được (tham số có tên của SQLite, tên Unicode `U&"…"` của Postgres): câu bị từ chối.
    Unsafe,
    // Từ khoá không ngoặc mà database cũng nhận làm tên, đứng ở chỗ chốt chặn không phân định chắc từ khoá hay tên
    // (Postgres `set` ngoài `UPDATE … SET`): câu chạm bảng khách bị từ chối — trích tên trong ngoặc kép.
    Ambiguous,
    // Một số (`12`, `1.5e3`, `0x1f`): kết thúc một toán hạng.
    Number,
    // Dấu `*` (`SELECT *`, `v.*`, `(v).*`, phép nhân): database bung `*` / `x.*` thành nhiều cột, nên `INSERT … SELECT`
    // hay `VALUES` có nó không đọc được giá trị nào rơi vào cột `tenant_id`.
    Star,
    // Dấu phép toán và thứ khác (`<>`, `+`, ép kiểu `::text`).
    Other,
}

// Từ khoá mà chốt chặn đọc: viết trong ngoặc kép thì là tên, không phải từ khoá.
const QUOTED_NOT_KEYWORD: &[&str] = &[
    "set",
    "where",
    "from",
    "returning",
    "into",
    "values",
    "do",
    "update",
    "select",
    "distinct",
    "as",
    "on",
    "having",
    "group",
    "order",
    "limit",
    "union",
    "intersect",
    "except",
    "window",
    "join",
    "left",
    "right",
    "full",
    "inner",
    "cross",
    "natural",
    "or",
    "not",
    "and",
    "exists",
    "conflict",
    "outer",
    "replace",
    "with",
    "delete",
    "insert",
    "table",
    "using",
    "all",
    "in",
    "is",
    "case",
    "when",
    "then",
    "else",
    "end",
];

// Tên trích dẫn trùng một từ khoá mà chốt chặn đọc (`QUOTED_NOT_KEYWORD`, hay từ không bao giờ là tên gắn
// `NOT_ALIAS`, gồm mọi từ đứng được sau bảng): thành token lạ, không bao giờ khớp từ khoá nào — `"fetch"` là một tên
// gắn thật mà chốt chặn lại tưởng là `FETCH`.
fn quoted_keyword(name: &str) -> bool {
    QUOTED_NOT_KEYWORD.contains(&name) || super::NOT_ALIAS.contains(&name)
}

// Tách câu thành token, bỏ chuỗi '…' và comment. `?` là tham số trên SQLite, `$n` trên Postgres (cả hai do
// sea-query / `db.sql` sinh). Không phải bộ phân tích SQL: chỉ đủ để thấy tên bảng và `tenant_id = <tham số>`.
pub(super) fn tokens(sql: &str, backend: DbBackend) -> Vec<Token> {
    let characters: Vec<char> = sql.chars().collect();
    let mut tokens = Vec::new();
    // NUL ở bất kỳ đâu (cả trong comment, chuỗi): SQLite dừng đọc câu ở đó, Postgres báo lỗi giao thức — từ chối.
    if sql.contains('\0') {
        tokens.push(Token::Unsafe);
    }
    let mut question_marks = 0;
    let (mut numbered, mut bare) = (false, false);
    let mut index = 0;
    // Số token lúc gặp `;`: token nào sau đó là một lệnh nữa.
    let mut ended: Option<usize> = None;
    while index < characters.len() {
        let character = characters[index];
        let next = characters.get(index + 1).copied();
        match character {
            '\'' => {
                // Chuỗi: `''` bên trong là một dấu nháy.
                let mut text = String::new();
                index += 1;
                while index < characters.len() {
                    if characters[index] == '\'' {
                        if characters.get(index + 1) == Some(&'\'') {
                            text.push('\'');
                            index += 2;
                            continue;
                        }
                        break;
                    }
                    text.push(characters[index]);
                    index += 1;
                }
                index += 1;
                // Postgres với `standard_conforming_strings = off` (máy chủ / database / role đặt được) đọc `\'` trong
                // chuỗi thường là dấu nháy thoát, nên chuỗi kết thúc chỗ khác với chỗ chốt chặn đọc (`on`): chuỗi có
                // `\` thì từ chối. Bộ dựng câu viết chuỗi có `\` thành `E'…'`, đọc như nhau ở cả hai chế độ.
                if backend == DbBackend::Postgres && text.contains('\\') {
                    tokens.push(Token::Unsafe);
                }
                tokens.push(Token::Text(text.to_lowercase()));
            }
            '-' if next == Some('-') => {
                // Postgres kết thúc comment ở cả `\r`; SQLite chỉ ở `\n`.
                while index < characters.len()
                    && characters[index] != '\n'
                    && !(backend == DbBackend::Postgres && characters[index] == '\r')
                {
                    index += 1;
                }
            }
            ';' => {
                // Nhiều lệnh trong một câu: sqlx đánh số tham số nối tiếp qua các lệnh, database thì không — từ chối.
                // `;` cuối câu thì được (sau đó chỉ còn khoảng trắng, comment: không token nào).
                index += 1;
                ended = Some(tokens.len());
            }
            '/' if next == Some('*') => {
                // Postgres lồng comment (`/* /* */ … */` là một comment); SQLite dừng ở `*/` đầu tiên.
                index += 2;
                let mut depth = 1_usize;
                while index < characters.len() && depth > 0 {
                    let pair = (characters[index], characters.get(index + 1).copied());
                    if pair == ('*', Some('/')) {
                        depth -= 1;
                        index += 2;
                    } else if pair == ('/', Some('*')) && backend == DbBackend::Postgres {
                        depth += 1;
                        index += 2;
                    } else {
                        index += 1;
                    }
                }
            }
            '"' => {
                let mut name = String::new();
                index += 1;
                while index < characters.len() {
                    if characters[index] == '"' {
                        if characters.get(index + 1) == Some(&'"') {
                            name.push('"');
                            index += 2;
                            continue;
                        }
                        break;
                    }
                    name.push(characters[index]);
                    index += 1;
                }
                index += 1;
                // SQLite so tên không phân biệt hoa thường (`"KERNEL_T_LINE"` vẫn là bảng `kernel_t_line`): chữ thường.
                // Postgres phân biệt (`"N"` khác `n`, `"NOTES_NOTE"` không phải bảng `notes_note`): giữ nguyên chữ.
                // SQLite chỉ hạ chữ ASCII (`"É"` khác `é`).
                let name =
                    if backend == DbBackend::Postgres { name } else { name.to_ascii_lowercase() };
                // Tên trong ngoặc kép không bao giờ là từ khoá (`"from"` là một cột, hay một chuỗi khi SQLite bật DQS):
                // không để nó cắt vùng `SET` hay giả làm `INTO` / `DO UPDATE`.
                let name = if backend == DbBackend::Postgres { truncated(name) } else { name };
                if quoted_keyword(&name.to_lowercase()) {
                    tokens.push(Token::Quoted(name));
                } else {
                    tokens.push(Token::Name(name));
                }
            }
            ':' if next == Some(':') => {
                // Ép kiểu của Postgres. `::uuid` không đổi giá trị (tham số / cột đã là uuid): bỏ cả tên kiểu. Kiểu khác
                // đổi giá trị (`::char` cắt uuid còn một ký tự — khớp cả khách khác): thành một token lạ, nên
                // `tenant_id::char = $1::char` không bao giờ được tính là lọc khách.
                index += 2;
                let mut kind = String::new();
                while let Some(&c) =
                    characters.get(index).filter(|c| c.is_ascii_alphanumeric() || **c == '_')
                {
                    kind.push(c.to_ascii_lowercase());
                    index += 1;
                }
                if kind != "uuid" {
                    tokens.push(Token::Other);
                }
            }
            '.' => {
                tokens.push(Token::Dot);
                index += 1;
            }
            '=' => {
                tokens.push(Token::Equals);
                index += 1;
                // SQLite đọc `==` là một phép bằng (Postgres: một toán tử khác, không có sẵn — hai `=` không bao giờ thành
                // vế lọc).
                if backend == DbBackend::Sqlite && characters.get(index) == Some(&'=') {
                    index += 1;
                }
            }
            '?' if backend != DbBackend::Postgres => {
                index += 1;
                if characters.get(index).is_some_and(char::is_ascii_digit) {
                    // `?NNN` của SQLite: tham số số NNN; `?` trần sau đó lấy số lớn nhất đã dùng + 1.
                    let mut number = 0_usize;
                    while let Some(digit) = characters.get(index).and_then(|c| c.to_digit(10)) {
                        number = number.saturating_mul(10).saturating_add(digit as usize);
                        index += 1;
                    }
                    tokens.push(Token::Placeholder(number.saturating_sub(1)));
                    numbered = true;
                } else {
                    tokens.push(Token::Placeholder(question_marks));
                    question_marks += 1;
                    bare = true;
                }
                // `?NNN` trộn với `?` trần: sqlx gắn `?` trần theo bộ đếm riêng, khác SQLite — không đọc chắc được.
                if numbered && bare {
                    tokens.push(Token::Unsafe);
                }
            }
            ':' | '@' | '$' | '#'
                if backend != DbBackend::Postgres
                    && next.is_some_and(|c| {
                        // `$$`, `:$`, `$::x`: SQLite cũng đọc là tên tham số.
                        c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | ':') || !c.is_ascii()
                    }) =>
            {
                // Tham số có tên của SQLite (`:a`, `@a`, `$a`, `#a`): thứ tự gắn không đọc được từ chữ câu.
                index += 1;
                tokens.push(Token::Unsafe);
            }
            '[' | '`' if backend != DbBackend::Postgres => {
                // Tên trong `[…]` hay `` `…` `` (SQLite nhận cả hai): như tên trong ngoặc kép.
                let close = if character == '[' { ']' } else { '`' };
                let mut name = String::new();
                index += 1;
                while let Some(&c) = characters.get(index) {
                    index += 1;
                    // ``` `` ``` trong tên backtick là một dấu backtick (SQLite), không phải hết tên.
                    if c == close && close == '`' && characters.get(index) == Some(&'`') {
                        name.push('`');
                        index += 1;
                        continue;
                    }
                    if c == close {
                        break;
                    }
                    name.push(c);
                }
                let name = name.to_ascii_lowercase();
                if quoted_keyword(&name) {
                    tokens.push(Token::Quoted(name));
                } else {
                    tokens.push(Token::Name(name));
                }
            }
            // Postgres cho `$` trong tên (`x$y$`): chỉ mở dollar-quote khi `$` không đứng ngay sau ký tự của tên.
            '$' if backend == DbBackend::Postgres
                && !index.checked_sub(1).and_then(|before| characters.get(before)).is_some_and(
                    |c| c.is_ascii_alphanumeric() || !c.is_ascii() || *c == '_' || *c == '$',
                )
                && dollar_tag(&characters, index).is_some() =>
            {
                // Chuỗi dollar-quote của Postgres (`$$…$$`, `$tag$…$tag$`): nội dung là dữ liệu, bỏ cả khối.
                let tag = dollar_tag(&characters, index).unwrap_or_default();
                index += tag.len();
                let start = index;
                while index < characters.len() && !characters[index..].starts_with(&tag) {
                    index += 1;
                }
                // Nội dung là một chuỗi (có thể là SQL chạy động: `DO $$ … $$`, `query_to_xml($$…$$)`): như chuỗi `'…'`.
                let text: String = characters[start..index.min(characters.len())].iter().collect();
                index += tag.len();
                tokens.push(Token::Text(text.to_lowercase()));
            }
            '$' if backend == DbBackend::Postgres && next.is_some_and(|c| c.is_ascii_digit()) => {
                index += 1;
                let mut number = 0_usize;
                while let Some(digit) = characters.get(index).and_then(|c| c.to_digit(10)) {
                    number = number.saturating_mul(10).saturating_add(digit as usize);
                    index += 1;
                }
                tokens.push(Token::Placeholder(number.saturating_sub(1)));
            }
            // Tên: như cả hai database, mọi ký tự ngoài ASCII (`xé`, kể cả khoảng trắng không ngắt) là ký tự của tên.
            c if c.is_ascii_alphabetic() || c == '_' || !c.is_ascii() => {
                let mut name = String::new();
                while let Some(&c) = characters.get(index) {
                    // `$` trong tên sau ký tự đầu (`x$y`): cả hai database nhận.
                    if c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii() {
                        name.push(c.to_ascii_lowercase());
                        index += 1;
                    } else {
                        break;
                    }
                }
                // Tên / chuỗi Unicode `U&"…"` / `U&'…'` của Postgres: không đọc lối thoát, từ chối cả câu.
                if name == "u" && characters.get(index) == Some(&'&') {
                    tokens.push(Token::Unsafe);
                    index += 1;
                    continue;
                }
                // Chuỗi `E'…'` của Postgres: `\` thoát ký tự kế tiếp (cả `\'`), không phải tên.
                if backend == DbBackend::Postgres
                    && name == "e"
                    && characters.get(index) == Some(&'\'')
                {
                    index += 1;
                    // Giữ nội dung đã giải lối thoát như Postgres (`\x5f`, `\137`, `\u005f` là `_`): có thể là SQL chạy
                    // động, như chuỗi thường — tên bảng viết bằng lối thoát vẫn phải thấy.
                    let mut text = String::new();
                    while index < characters.len() {
                        match characters[index] {
                            '\\' => match escaped(&characters, index + 1) {
                                Some((c, end)) => {
                                    text.push(c);
                                    index = end;
                                }
                                None => {
                                    tokens.push(Token::Unsafe);
                                    index += 2;
                                }
                            },
                            '\'' if characters.get(index + 1) == Some(&'\'') => {
                                text.push('\'');
                                index += 2;
                            }
                            '\'' => break,
                            c => {
                                text.push(c);
                                index += 1;
                            }
                        }
                    }
                    index += 1;
                    tokens.push(Token::Text(text.to_lowercase()));
                    continue;
                }
                let name = if backend == DbBackend::Postgres { truncated(name) } else { name };
                tokens.push(Token::Name(name));
            }
            // Khoảng trắng của database: chỉ ASCII (`\v` chỉ SQLite); ký tự khác ngoài ASCII là ký tự của tên.
            ' ' | '\t' | '\n' | '\r' | '\x0c' => index += 1,
            '\x0b' if backend == DbBackend::Sqlite => index += 1,
            // SQLite dừng đọc câu ở NUL: phần sau không chạy mà chốt chặn lại đọc thấy — từ chối.
            '\0' => {
                tokens.push(Token::Unsafe);
                index += 1;
            }
            // `[…]` của Postgres (`ARRAY[…]`, chỉ số mảng) gom biểu thức như ngoặc tròn: đọc như ngoặc để `OR` / `IS`
            // ngay ngoài nó chặn vế lọc bên trong (`ARRAY[true AND tenant_id = ?] IS NOT NULL`).
            '(' | '[' => {
                tokens.push(Token::Open);
                index += 1;
            }
            ']' if backend == DbBackend::Postgres => {
                tokens.push(Token::Close);
                index += 1;
            }
            ')' => {
                tokens.push(Token::Close);
                index += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                index += 1;
            }
            c if c.is_ascii_digit() => {
                index = number_end(&characters, index);
                tokens.push(Token::Number);
            }
            '*' => {
                tokens.push(Token::Star);
                index += 1;
            }
            _ => {
                // Dấu khác: một token (`<>`, `>=`… không phải `=` đứng riêng, nên `a >= b` không thành lọc).
                index += 1;
                if !matches!(tokens.last(), Some(Token::Other)) {
                    tokens.push(Token::Other);
                }
            }
        }
    }
    if ended.is_some_and(|at| tokens.len() > at) {
        tokens.push(Token::Unsafe);
    }
    super::keywords::classify(&mut tokens, backend);
    tokens
}

// Lối thoát sau `\` của chuỗi `E'…'` (Postgres) bắt đầu ở `at`: ký tự nó viết và chỗ kết thúc. `\xHH` (1–2 số hex),
// `\ooo` (1–3 số bát phân), `\uXXXX`, `\UXXXXXXXX`, `\b \f \n \r \t`, còn lại là chính ký tự sau `\`. `None`: lối
// thoát không ra một ký tự (mã sai, NUL) — chốt chặn không đọc chắc.
fn escaped(characters: &[char], at: usize) -> Option<(char, usize)> {
    let first = *characters.get(at)?;
    let digits = |start: usize, radix: u32, most: usize| {
        let mut value = 0_u32;
        let mut end = start;
        while end < start + most
            && let Some(digit) = characters.get(end).and_then(|c| c.to_digit(radix))
        {
            value = value * radix + digit;
            end += 1;
        }
        (value, end)
    };
    let (code, end) = match first {
        'x' => {
            let (value, end) = digits(at + 1, 16, 2);
            if end == at + 1 {
                return Some(('x', at + 1));
            }
            (value, end)
        }
        'u' | 'U' => {
            let count = if first == 'u' { 4 } else { 8 };
            let (value, end) = digits(at + 1, 16, count);
            if end != at + 1 + count {
                return None;
            }
            (value, end)
        }
        '0'..='7' => digits(at, 8, 3),
        'b' => (0x08, at + 1),
        'f' => (0x0c, at + 1),
        'n' => (u32::from('\n'), at + 1),
        'r' => (u32::from('\r'), at + 1),
        't' => (u32::from('\t'), at + 1),
        other => (u32::from(other), at + 1),
    };
    char::from_u32(code).filter(|c| *c != '\0').map(|c| (c, end))
}

// Postgres cắt tên dài hơn 63 byte (NAMEDATALEN - 1) còn 63 byte, không cắt giữa một ký tự: `notes_note…` dài hơn mà
// 63 byte đầu là tên bảng khách thì chính là bảng đó.
fn truncated(mut name: String) -> String {
    const LIMIT: usize = 63;
    if name.len() > LIMIT {
        let mut end = LIMIT;
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        name.truncate(end);
    }
    name
}

// Hết một số bắt đầu ở `start` như database đọc: `0x…` (cả hai), Postgres 16 thêm `0o…` / `0b…`; chữ số (có `_` ngăn
// cách), phần thập phân, số mũ `e[+-]…`. Chữ dính sau số (`0or`) không thuộc số: Postgres ≤ 14 đọc `0 or`, Postgres 15+
// và SQLite báo lỗi — tách ra để `or` vẫn được thấy.
fn number_end(characters: &[char], start: usize) -> usize {
    let at = |index: usize| characters.get(index).copied();
    let digits = |mut index: usize, radix: u32| {
        while at(index).is_some_and(|c| c.is_digit(radix) || c == '_') {
            index += 1;
        }
        index
    };
    if at(start) == Some('0') {
        let radix = match at(start + 1) {
            Some('x' | 'X') => Some(16),
            Some('o' | 'O') => Some(8),
            Some('b' | 'B') => Some(2),
            _ => None,
        };
        if let Some(radix) = radix
            && at(start + 2).is_some_and(|c| c.is_digit(radix))
        {
            return digits(start + 2, radix);
        }
    }
    let mut index = digits(start, 10);
    if at(index) == Some('.') && at(index + 1) != Some('.') {
        index = digits(index + 1, 10);
    }
    if matches!(at(index), Some('e' | 'E')) {
        let sign = usize::from(matches!(at(index + 1), Some('+' | '-')));
        if at(index + 1 + sign).is_some_and(|c| c.is_ascii_digit()) {
            index = digits(index + 1 + sign, 10);
        }
    }
    index
}

// Dấu mở dollar-quote ở `start` (`$$` hay `$tag$`, tag là chữ / số / `_`, không bắt đầu bằng số): các ký tự của
// nó; `None` khi không phải (tham số `$1`, `$` lẻ).
fn dollar_tag(characters: &[char], start: usize) -> Option<Vec<char>> {
    let mut end = start + 1;
    while let Some(&c) = characters.get(end) {
        if c == '$' {
            return Some(characters[start..=end].to_vec());
        }
        let first = end == start + 1;
        // Như Postgres: chữ ASCII, `_`, mọi ký tự ngoài ASCII; chữ số sau ký tự đầu.
        if !(c.is_ascii_alphabetic() || c == '_' || !c.is_ascii() || (!first && c.is_ascii_digit()))
        {
            return None;
        }
        end += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(sql: &str) -> Vec<String> {
        tokens(sql, DbBackend::Postgres)
            .into_iter()
            .filter_map(|token| match token {
                Token::Name(name) => Some(name),
                _ => None,
            })
            .collect()
    }

    // Postgres: chuỗi `E'…'` có `\'`, dollar-quote, comment lồng không giấu được tên bảng sau chúng; nội dung của
    // chúng (dữ liệu, chú thích) không bị đọc như tên.
    #[test]
    fn chuoi_va_comment_rieng_cua_postgres_khong_giau_ten_bang() {
        assert_eq!(names("SELECT E'\\'', a FROM t"), ["select", "a", "from", "t"]);
        assert_eq!(names("SELECT E'x FROM hidden' FROM t"), ["select", "from", "t"]);
        assert_eq!(names("SELECT $$'$$, a FROM t"), ["select", "a", "from", "t"]);
        assert_eq!(names("SELECT $tag$ $$ hidden $$ $tag$ FROM t"), ["select", "from", "t"]);
        assert_eq!(names("/* /* */ hidden */ SELECT a FROM t"), ["select", "a", "from", "t"]);
        assert_eq!(tokens("SELECT $1", DbBackend::Postgres).last(), Some(&Token::Placeholder(0)));
        // SQLite: comment không lồng, `E` chỉ là tên.
        let sqlite: Vec<Token> = tokens("/* /* */ a */ SELECT 1", DbBackend::Sqlite);
        assert_eq!(sqlite.first(), Some(&Token::Name("a".to_owned())));
    }
}
