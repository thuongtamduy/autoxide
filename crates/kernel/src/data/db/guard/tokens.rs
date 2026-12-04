//! The SQL reader of the runtime tenant guard: splits a statement into the few tokens the guard needs (names, `.`,
//! `=`, parameters, brackets), skipping strings and comments. Split from `guard.rs` by responsibility.

use sea_orm::DbBackend;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token {
    // Tên (bảng, cột, từ khoá), chữ thường; tên trong ngoặc kép giữ nguyên chữ.
    Name(String),
    Dot,
    Equals,
    // Chỉ số (từ 0) của giá trị được gắn.
    Placeholder(usize),
    Open,
    Close,
    Comma,
    Other,
}

// Tách câu thành token, bỏ chuỗi '…' và comment. `?` là tham số trên SQLite, `$n` trên Postgres (cả hai do
// sea-query / `db.sql` sinh). Không phải bộ phân tích SQL: chỉ đủ để thấy tên bảng và `tenant_id = <tham số>`.
pub(super) fn tokens(sql: &str, backend: DbBackend) -> Vec<Token> {
    let characters: Vec<char> = sql.chars().collect();
    let mut tokens = Vec::new();
    let mut question_marks = 0;
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        let next = characters.get(index + 1).copied();
        match character {
            '\'' => {
                // Chuỗi: `''` bên trong là một dấu nháy.
                index += 1;
                while index < characters.len() {
                    if characters[index] == '\'' {
                        if characters.get(index + 1) == Some(&'\'') {
                            index += 2;
                            continue;
                        }
                        break;
                    }
                    index += 1;
                }
                index += 1;
                tokens.push(Token::Other);
            }
            '-' if next == Some('-') => {
                while index < characters.len() && characters[index] != '\n' {
                    index += 1;
                }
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
                // Chữ thường cả tên trong ngoặc kép: SQLite so tên bảng không phân biệt hoa thường, nên
                // `"KERNEL_T_LINE"` vẫn là bảng `kernel_t_line`.
                tokens.push(Token::Name(name.to_lowercase()));
            }
            ':' if next == Some(':') => {
                // Ép kiểu của Postgres (`$1::uuid`): không đổi giá trị, bỏ cả tên kiểu.
                index += 2;
                while characters.get(index).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
                {
                    index += 1;
                }
            }
            '.' => {
                tokens.push(Token::Dot);
                index += 1;
            }
            '=' => {
                tokens.push(Token::Equals);
                index += 1;
            }
            '?' if backend != DbBackend::Postgres => {
                tokens.push(Token::Placeholder(question_marks));
                question_marks += 1;
                index += 1;
            }
            '$' if backend == DbBackend::Postgres && dollar_tag(&characters, index).is_some() => {
                // Chuỗi dollar-quote của Postgres (`$$…$$`, `$tag$…$tag$`): nội dung là dữ liệu, bỏ cả khối.
                let tag = dollar_tag(&characters, index).unwrap_or_default();
                index += tag.len();
                while index < characters.len() && !characters[index..].starts_with(&tag) {
                    index += 1;
                }
                index += tag.len();
                tokens.push(Token::Other);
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
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut name = String::new();
                while let Some(&c) = characters.get(index) {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        name.push(c.to_ascii_lowercase());
                        index += 1;
                    } else {
                        break;
                    }
                }
                // Chuỗi `E'…'` của Postgres: `\` thoát ký tự kế tiếp (cả `\'`), không phải tên.
                if backend == DbBackend::Postgres
                    && name == "e"
                    && characters.get(index) == Some(&'\'')
                {
                    index += 1;
                    while index < characters.len() {
                        match characters[index] {
                            '\\' => index += 2,
                            '\'' if characters.get(index + 1) == Some(&'\'') => index += 2,
                            '\'' => break,
                            _ => index += 1,
                        }
                    }
                    index += 1;
                    tokens.push(Token::Other);
                    continue;
                }
                tokens.push(Token::Name(name));
            }
            c if c.is_whitespace() => index += 1,
            '(' => {
                tokens.push(Token::Open);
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
            _ => {
                // Số và dấu khác: một token (`<>`, `>=`… không phải `=` đứng riêng, nên `a >= b` không thành lọc).
                let starts_number = character.is_ascii_digit();
                index += 1;
                if starts_number {
                    while characters.get(index).is_some_and(char::is_ascii_alphanumeric) {
                        index += 1;
                    }
                }
                if !matches!(tokens.last(), Some(Token::Other)) || starts_number {
                    tokens.push(Token::Other);
                }
            }
        }
    }
    tokens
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
        if !(c.is_alphabetic() || c == '_' || (!first && c.is_ascii_digit())) {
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
