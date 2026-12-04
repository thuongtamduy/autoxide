// Chốt phụ của `db.sql`: từ chối câu đổi trạng thái PHIÊN của kết nối (về pool rồi người khác dùng lại) hay tự điều
// khiển transaction, và văn bản có hơn một câu.
//
// Đây KHÔNG phải ranh giới bảo mật: văn bản SQL chỉ do code của module viết, không bao giờ lấy từ người gọi API. Chốt
// chỉ bắt sớm lỗi của người viết module (một `SET` quên mất, khoá cấp phiên thay cho `lock_key`), nên đọc văn bản
// theo cú pháp vừa đủ: bỏ chú thích, chuỗi trong nháy; giữ tên trong nháy (`"set_config"(…)` vẫn gọi được hàm).

use sea_orm::DbBackend;

use crate::error::Error;

// Câu mở đầu bằng các từ này đổi trạng thái phiên hay tự điều khiển transaction: `SET default_transaction_read_only
// = off` gỡ lớp chỉ đọc của Postgres, `BEGIN` / `COMMIT` phá transaction của handle, `DO` / `CALL` chạy được cả hai
// bên trong, `DECLARE … WITH HOLD` giữ con trỏ trên kết nối; SQLite: `PRAGMA foreign_keys = OFF` đổi luật của kết
// nối, `ATTACH` gắn thêm file vào kết nối, `VACUUM INTO` chép cả file (mọi khách) ra chỗ khác. SQL viết tay chỉ để
// đọc / ghi dữ liệu nên không cần chúng.
const SESSION_KEYWORDS: [&str; 23] = [
    "set",
    "reset",
    "begin",
    "start",
    "commit",
    "end",
    "rollback",
    "abort",
    "savepoint",
    "release",
    "discard",
    "listen",
    "unlisten",
    "prepare",
    "deallocate",
    "load",
    "do",
    "call",
    "declare",
    "pragma",
    "attach",
    "detach",
    "vacuum",
];

// Hàm đổi phiên ở bất kỳ đâu trong câu (so cả tên, không so một phần tên): `set_config(…, false)` như `SET`;
// advisory lock cấp phiên giữ khoá trên kết nối sau khi câu xong, `pg_advisory_unlock*` nhả khoá cấp phiên của người
// khác (bản cấp transaction `pg_advisory_xact_lock` vẫn dùng được); các hàm chạy SQL nằm trong chuỗi
// (`query_to_xml('SELECT pg_advisory_lock(1)', …)`) đi vòng được mọi kiểm văn bản; `setseed` đổi hạt giống ngẫu nhiên
// của phiên; `UPDATE pg_settings …` như `SET`. Thêm mọi tên bắt đầu `dblink`. Danh sách là ví dụ, không đủ: hàm của
// extension hay của chính module (PL/pgSQL `EXECUTE`) thì đọc văn bản không bắt được.
const SESSION_FUNCTIONS: [&str; 17] = [
    "set_config",
    "pg_advisory_lock",
    "pg_advisory_lock_shared",
    "pg_try_advisory_lock",
    "pg_try_advisory_lock_shared",
    "pg_advisory_unlock",
    "pg_advisory_unlock_shared",
    "pg_advisory_unlock_all",
    "query_to_xml",
    "query_to_xmlschema",
    "query_to_xml_and_xmlschema",
    "cursor_to_xml",
    "cursor_to_xmlschema",
    "ts_stat",
    "ts_rewrite",
    "setseed",
    "pg_settings",
];

// Từ đứng trước `temp` / `temporary` khi câu tạo bảng tạm (`CREATE [OR REPLACE] [LOCAL|GLOBAL] TEMP …`,
// `SELECT … INTO TEMP t`): bảng tạm sống tới hết phiên, trên kết nối của pool.
const BEFORE_TEMP: [&str; 5] = ["create", "replace", "local", "global", "into"];

/// Refuses `text` when it holds more than one statement, changes the session or controls the transaction.
pub(super) fn refuse_session_changes(text: &str, backend: DbBackend) -> Result<(), Error> {
    let code = scan(text, backend)?.to_lowercase();
    let mut statements = code.split(';');
    let first = statements.next().unwrap_or_default();
    let words: Vec<&str> = first.split(|c: char| !word_char(c)).filter(|w| !w.is_empty()).collect();
    if let Some(keyword) = words.first().filter(|word| SESSION_KEYWORDS.contains(word)) {
        return Err(refused(keyword));
    }
    if statements.any(|rest| !rest.trim().is_empty()) {
        return Err(Error::internal(
            "hand-written SQL runs one statement per call; split the text at `;`",
        ));
    }
    // Tách theo khoảng trắng (không theo dấu câu): `CREATE TEMP` bị chặn, cột `(global, temp)` thì không.
    let tokens: Vec<&str> = first.split_whitespace().collect();
    for pair in tokens.windows(2) {
        if BEFORE_TEMP.contains(&pair[0]) && matches!(pair[1], "temp" | "temporary") {
            return Err(refused(pair[1]));
        }
    }
    // Bảng tạm gọi qua tên schema: `CREATE TABLE temp.t` (SQLite, ghi được cả trên kết nối chỉ đọc),
    // `pg_temp.t` (Postgres).
    if let Some(schema) = temp_schema(first) {
        return Err(refused(schema));
    }
    match words.iter().find(|word| SESSION_FUNCTIONS.contains(word) || word.starts_with("dblink")) {
        Some(function) => Err(refused(function)),
        None => Ok(()),
    }
}

// Tên `temp` / `pg_temp…` (có thể trong nháy) đứng ngay trước `.`.
fn temp_schema(code: &str) -> Option<&'static str> {
    let characters: Vec<char> = code.chars().collect();
    let mut index = 0;
    while index < characters.len() {
        if !word_char(characters[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < characters.len() && word_char(characters[index]) {
            index += 1;
        }
        let word: String = characters[start..index].iter().collect();
        let mut after = index;
        while characters
            .get(after)
            .is_some_and(|c| c.is_whitespace() || matches!(c, '"' | '`' | ']'))
        {
            after += 1;
        }
        if characters.get(after) == Some(&'.') {
            if word == "temp" {
                return Some("temp");
            }
            if word.starts_with("pg_temp") {
                return Some("pg_temp");
            }
        }
    }
    None
}

fn refused(what: &str) -> Error {
    Error::internal(format!(
        "hand-written SQL may not change the session or control the transaction (`{what}`); use the handle's own \
         transaction, and `lock_key` to lock by name"
    ))
}

// Ký tự của một tên (cả `$` của Postgres, chữ ngoài ASCII).
fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()
}

// Văn bản còn lại sau khi thay chú thích bằng dấu cách và mỗi chuỗi bằng ` 0 `; tên trong nháy giữ nguyên (`;` bên
// trong thành dấu cách, để không tách câu). Cú pháp theo database: Postgres có `E'…'` (`\` thoát), `$tag$…$tag$`,
// chú thích lồng nhau; SQLite có tên trong `` `…` `` và `[…]`, chú thích không lồng.
fn scan(text: &str, backend: DbBackend) -> Result<String, Error> {
    let postgres = backend == DbBackend::Postgres;
    let characters: Vec<char> = text.chars().collect();
    let at = |index: usize| characters.get(index).copied();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while let Some(character) = at(index) {
        let previous = index.checked_sub(1).and_then(at);
        let after_word = previous.is_some_and(word_char);
        let next = at(index + 1);
        if character == '-' && next == Some('-') {
            while at(index).is_some_and(|c| c != '\n') {
                index += 1;
            }
            out.push(' ');
        } else if character == '/' && next == Some('*') {
            let mut depth = 0;
            while let Some(c) = at(index) {
                if c == '/' && at(index + 1) == Some('*') && (postgres || depth == 0) {
                    depth += 1;
                    index += 2;
                } else if c == '*' && at(index + 1) == Some('/') {
                    depth -= 1;
                    index += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    index += 1;
                }
            }
            out.push(' ');
        } else if postgres && matches!(character, 'u' | 'U') && next == Some('&') && !after_word {
            // `U&'…'` / `U&"…"`: tên hay chuỗi viết bằng mã Unicode — không đọc được tên thật; không ai cần nó ở đây.
            return Err(Error::internal("hand-written SQL may not use `U&` escapes"));
        } else if !postgres
            && (matches!(character, '$' | '@' | '#')
                || (character == ':' && next.is_some_and(|c| c.is_alphanumeric() || c == '_')))
        {
            // Biến của SQLite (`$a(…)` đọc cả `'` vào tên biến): văn bản đã thay tham số thành `?`, nên không còn biến
            // nào hợp lệ ở đây.
            return Err(Error::internal(
                "hand-written SQL on SQLite may not use `$`, `@`, `#` or `:name` variables; bind values with `:name`",
            ));
        } else if character == '\'' {
            // `E'…'` của Postgres: `\` thoát ký tự sau (`E'\''` là một nháy). `''` thoát nháy ở mọi chuỗi.
            let escapes = postgres
                && matches!(previous, Some('e' | 'E'))
                && !index.checked_sub(2).and_then(at).is_some_and(word_char);
            index += 1;
            while let Some(c) = at(index) {
                let doubled = c == '\'' && at(index + 1) == Some('\'');
                if (escapes && c == '\\') || doubled {
                    index += 2;
                } else if c == '\'' {
                    index += 1;
                    break;
                } else {
                    index += 1;
                }
            }
            out.push_str(" 0 ");
        } else if character == '"' || (!postgres && matches!(character, '`' | '[')) {
            let close = if character == '[' { ']' } else { character };
            out.push(character);
            index += 1;
            while let Some(c) = at(index) {
                index += 1;
                if c == close && close != ']' && at(index) == Some(close) {
                    // `""` (hay ``` `` ```) trong tên: một nháy, tên chưa hết.
                    out.push(c);
                    index += 1;
                    continue;
                }
                out.push(if c == ';' { ' ' } else { c });
                if c == close {
                    break;
                }
            }
        } else if postgres
            && character == '$'
            && !after_word
            && let Some(tag) = dollar_tag(&characters[index..])
        {
            index += tag.len();
            while index < characters.len() && !characters[index..].starts_with(&tag) {
                index += 1;
            }
            index += tag.len();
            out.push_str(" 0 ");
        } else {
            out.push(character);
            index += 1;
        }
    }
    Ok(out)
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

    fn message(text: &str, backend: DbBackend) -> Option<String> {
        refuse_session_changes(text, backend).err().map(|error| error.to_string())
    }

    const BOTH: [DbBackend; 2] = [DbBackend::Postgres, DbBackend::Sqlite];

    #[test]
    fn chan_cau_doi_phien_va_dieu_khien_transaction() {
        let refused = [
            "SET default_transaction_read_only = off",
            "  set local statement_timeout = 0",
            "/* x */ RESET ALL",
            "BEGIN",
            "commit",
            "START TRANSACTION READ WRITE",
            "DO $$ BEGIN PERFORM 1; END $$",
            "CALL p()",
            "DECLARE c CURSOR WITH HOLD FOR SELECT 1",
            "CREATE TEMP TABLE t (a int)",
            "CREATE OR REPLACE TEMPORARY VIEW v AS SELECT 1",
            "SELECT 1 INTO TEMP t",
            "PRAGMA query_only = 0",
            "ATTACH DATABASE 'x.db' AS x",
            "SELECT set_config('default_transaction_read_only', 'off', false)",
            "SELECT pg_advisory_lock(1)",
            "SELECT PG_TRY_ADVISORY_LOCK_SHARED(?)",
            "SELECT pg_catalog.pg_advisory_unlock_all()",
            "SELECT \"pg_advisory_lock\"(1)",
            "SELECT query_to_xml('SELECT pg_advisory_lock(4242)', true, false, '')",
            "SELECT * FROM dblink('dbname=x', 'SET a = 1') AS t(a int)",
            "SELECT ts_stat('SELECT 1')",
            "(SET x = 1)",
            "VACUUM INTO '/tmp/x.db'",
            "SELECT setseed(0.5)",
            "UPDATE pg_settings SET setting = '0' WHERE name = 'statement_timeout'",
            "CREATE TABLE pg_temp.t (a int)",
            "SELECT 1 AS a INTO pg_temp.t",
            "CREATE TABLE temp.t (a)",
            "CREATE VIEW \"temp\" . v AS SELECT 1",
        ];
        for text in refused {
            for backend in BOTH {
                let error = message(text, backend).unwrap_or_default();
                // SQLite chặn `$` trước (biến), cũng là một lời từ chối.
                assert!(
                    error.contains("may not change the session")
                        || error.contains("may not use `$`"),
                    "{text} {backend:?}: {error}"
                );
            }
        }
    }

    #[test]
    fn mot_cau_moi_lan() {
        for text in ["SELECT 1; SET search_path = public", "SELECT 1; SELECT 2", "SELECT 1;'x'"] {
            for backend in BOTH {
                let error = message(text, backend).unwrap_or_default();
                assert!(error.contains("one statement per call"), "{text} {backend:?}: {error}");
            }
        }
        // `;` cuối câu, có chú thích theo sau, hay trong chuỗi / tên: vẫn là một câu.
        for text in [
            "SELECT 1;",
            "SELECT 1; -- xong\n",
            "SELECT 1; /* xong */  ",
            "SELECT 'a;b'",
            "SELECT 1 AS \"a;b\"",
        ] {
            for backend in BOTH {
                assert_eq!(message(text, backend), None, "{text} {backend:?}");
            }
        }
    }

    // Mẫu của kiểm độc lập: văn bản làm bộ đọc lệch (tưởng là chuỗi / chú thích) để giấu câu đổi phiên.
    #[test]
    fn mau_vuot_chot_bi_bat() {
        let postgres = [
            "SELECT E'\\'', set_config('statement_timeout','123',false), 'x'",
            "SELECT e'\\\\\\'', set_config('a','b',false), 'x'",
            "SELECT 1 AS a$x$, set_config('a','b',false) AS b$x$",
            "/* /* */ ' */ SELECT set_config('a','b',false) -- '",
            "SELECT U&'\\0073et_config'",
            "SELECT u&\"d\\0061ta\" FROM t",
            "SELECT $é$ ' $é$, set_config('a','b',false), ' '",
        ];
        for text in postgres {
            assert!(message(text, DbBackend::Postgres).is_some(), "{text}");
        }
        let sqlite = [
            "SELECT 1 AS `'`; PRAGMA foreign_keys = OFF; SELECT 'x'",
            "SELECT 1 AS [']; PRAGMA foreign_keys = OFF; SELECT 'x'",
            "SELECT 1 AS \"'\"; PRAGMA foreign_keys = OFF; SELECT 'x'",
            "SELECT $1(') ; PRAGMA foreign_keys = ON ; SELECT ' '",
            "SELECT @a(') ; BEGIN ; SELECT ' '",
            "SELECT :a(') ; COMMIT ; SELECT ' '",
        ];
        for text in sqlite {
            assert!(message(text, DbBackend::Sqlite).is_some(), "{text}");
        }
    }

    #[test]
    fn khong_chan_nham() {
        let allowed = [
            "SELECT 1 FROM t WHERE tenant_id = ?",
            "UPDATE t SET a = 1 WHERE tenant_id = ?",
            "INSERT INTO t (a) VALUES (1) ON CONFLICT (a) DO UPDATE SET a = excluded.a",
            "SELECT pg_advisory_xact_lock(1)",
            "SELECT pg_try_advisory_xact_lock(1)",
            "SELECT 'SET x = 1; pg_advisory_lock(1)' -- set_config\n",
            "WITH x AS (SELECT 1) SELECT * FROM x",
            "SELECT asset_config, preset_config, reset_config, temp FROM t",
            "SELECT a.temp, b.temporary_note FROM t a JOIN u b ON a.id = b.id",
            "SELECT local, temp FROM t",
            "INSERT INTO t (global, temp) VALUES (1, 2)",
            "SELECT replace(temp, 'a', 'b'), t.temp_note FROM t",
        ];
        for text in allowed {
            for backend in BOTH {
                assert_eq!(message(text, backend), None, "{text} {backend:?}");
            }
        }
        // Cú pháp chỉ của một bên.
        assert_eq!(message("SELECT $q$ set_config $q$", DbBackend::Postgres), None);
        assert_eq!(message("SELECT E'it\\'s; SET'", DbBackend::Postgres), None);
        assert_eq!(message("SELECT 1 AS `a;b`, [c;d] FROM t", DbBackend::Sqlite), None);
        assert_eq!(message("SELECT arr[1] FROM t", DbBackend::Postgres), None);
        assert_eq!(message("SELECT $1::text, \"settings\" FROM t", DbBackend::Postgres), None);
        assert_eq!(
            message(
                "SELECT * FROM t WHERE created_at > :since ORDER BY created_at",
                DbBackend::Postgres
            ),
            None
        );
    }
}
