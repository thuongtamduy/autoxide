//! What the runtime tenant guard checks on writes: assignments in `SET`, the `tenant_id` an `INSERT` writes (`VALUES`,
//! `INSERT … SELECT`), upserts. Split from `guard.rs` by responsibility.

use super::operands::Operands;
use super::{Reference, Token, identifier};

// Với mỗi token: có phải dấu `=` của một phép gán trong `SET` (cùng độ sâu ngoặc với `SET`, tới WHERE / FROM /
// RETURNING / hết câu hay đóng ngoặc ra ngoài) không. Subquery trong `SET` sâu hơn nên lọc trong nó vẫn được tính.
pub(super) fn assignments(tokens: &[Token]) -> Vec<bool> {
    let mut marks = vec![false; tokens.len()];
    let mut depth = 0_usize;
    let mut set_at: Option<usize> = None;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Open => depth += 1,
            Token::Close => {
                if set_at == Some(depth) {
                    set_at = None;
                }
                depth = depth.saturating_sub(1);
            }
            Token::Name(name) if name == "set" => set_at = Some(depth),
            // `IS DISTINCT FROM` là phép so sánh trong giá trị, không kết thúc vùng `SET`.
            Token::Name(name)
                if set_at == Some(depth)
                    && ["where", "from", "returning"].contains(&name.as_str())
                    && !(name == "from"
                        && matches!(index.checked_sub(1).and_then(|i| tokens.get(i)), Some(Token::Name(d)) if d == "distinct")) =>
            {
                set_at = None;
            }
            Token::Equals if set_at == Some(depth) => marks[index] = true,
            _ => {}
        }
    }
    marks
}

// `INSERT INTO t (…, tenant_id, …)` với tên bảng ở `table_at`: vị trí của cột `tenant_id` trong danh sách cột, và
// chỉ số token ngay sau danh sách. `None` khi không có danh sách cột hay không có cột `tenant_id`.
fn insert_column(tokens: &[Token], table_at: usize) -> Option<(usize, usize)> {
    let mut index = table_at + 1;
    // `INSERT INTO t AS n (…)` của Postgres.
    if matches!(tokens.get(index), Some(Token::Name(name)) if name == "as") {
        index += 2;
    }
    if tokens.get(index) != Some(&Token::Open) {
        return None;
    }
    let mut column = None;
    let mut position = 0;
    index += 1;
    loop {
        match tokens.get(index)? {
            Token::Close => break,
            Token::Comma => position += 1,
            // `tenant_id` ghi hai lần: SQLite ghi giá trị đầu, Postgres báo lỗi — không đọc chắc, từ chối.
            Token::Name(name) if name == "tenant_id" => {
                if column.is_some() {
                    return None;
                }
                column = Some(position);
            }
            _ => {}
        }
        index += 1;
    }
    Some((column?, index + 1))
}

// `INSERT INTO t (…, tenant_id, …) SELECT …`: phần chọn ở vị trí cột `tenant_id` phải là tham số của khách, hay
// `x.tenant_id` với `x` là tên gắn của một bảng khách ở `FROM` / `JOIN` của chính vế SELECT đó (cùng tầng ngoặc; mỗi
// lần dùng bảng đó đã phải lọc theo khách, xét riêng). Dạng khác (cột không ghi bảng, biểu thức, bảng không phải của
// khách, `UNION` / `INTERSECT` / `EXCEPT` thêm vế, `INSERT` không có danh sách cột): từ chối.
pub(super) fn insert_select_fits(
    tokens: &[Token],
    table_at: usize,
    references: &[Reference],
    is_tenant: impl Fn(usize) -> bool,
) -> bool {
    let word = |index: usize, words: &[&str]| matches!(tokens.get(index), Some(Token::Name(name)) if words.contains(&name.as_str()));
    let Some((column, mut start)) = insert_column(tokens, table_at) else { return false };
    // `INSERT INTO t (…) WITH c AS (…), … SELECT …`: bỏ qua các CTE (thân CTE là khối riêng, xét riêng); phần SELECT
    // sau đó xét như không có CTE.
    if word(start, &["with"]) {
        start += 1;
        if word(start, &["recursive"]) {
            start += 1;
        }
        loop {
            // Tên CTE, danh sách cột tuỳ chọn, `AS [NOT] [MATERIALIZED] (…)`.
            if !matches!(tokens.get(start), Some(Token::Name(_) | Token::Quoted(_))) {
                return false;
            }
            start += 1;
            if tokens.get(start) == Some(&Token::Open) {
                let Some(close) = super::close_of(tokens, start) else { return false };
                start = close + 1;
            }
            if !word(start, &["as"]) {
                return false;
            }
            start += 1;
            if word(start, &["not"]) {
                start += 1;
            }
            if word(start, &["materialized"]) {
                start += 1;
            }
            if tokens.get(start) != Some(&Token::Open) {
                return false;
            }
            let Some(close) = super::close_of(tokens, start) else { return false };
            start = close + 1;
            if tokens.get(start) != Some(&Token::Comma) {
                break;
            }
            start += 1;
        }
    }
    if !word(start, &["select"]) {
        return false;
    }
    // Độ sâu ngoặc tương đối của mỗi token từ `select`; hết vế khi đóng ngoặc ra ngoài.
    let mut depth = 0_isize;
    let mut level = Vec::new();
    for token in &tokens[start..] {
        if *token == Token::Close {
            depth -= 1;
        }
        level.push(depth);
        if *token == Token::Open {
            depth += 1;
        }
    }
    let at = |index: usize| level.get(index - start).copied().unwrap_or(-1);
    let end = (start..tokens.len()).find(|&index| at(index) < 0).unwrap_or(tokens.len());
    if (start..end).any(|index| at(index) == 0 && word(index, &["union", "intersect", "except"])) {
        return false;
    }
    let mut index = start + 1;
    if word(index, &["all"]) {
        index += 1;
    } else if word(index, &["distinct"]) {
        index += 1;
        // `DISTINCT ON (…)` của Postgres.
        if word(index, &["on"]) && tokens.get(index + 1) == Some(&Token::Open) {
            index += 2;
            while index < end && at(index) > 0 {
                index += 1;
            }
            index += 1;
        }
    }
    // Phần chọn ở vị trí `column` (tách bằng dấu phẩy cùng tầng), tới `FROM` / `WHERE` / hết vế.
    let (mut position, mut part) = (0_usize, Vec::<&Token>::new());
    let mut from = None;
    while index < end {
        let token = &tokens[index];
        if at(index) == 0 {
            // `*`, `v.*`: bung thành nhiều cột, vị trí của `tenant_id` lệch — không đọc chắc.
            if *token == Token::Star {
                return false;
            }
            if word(index, &["from", "where", "group", "order", "limit", "on", "returning"]) {
                from = word(index, &["from"]).then_some(index);
                break;
            }
            if *token == Token::Comma {
                position += 1;
                index += 1;
                continue;
            }
        }
        if position == column {
            part.push(token);
        }
        index += 1;
    }
    // Bảng khách ở `FROM` / `JOIN` của vế này: cùng tầng, sau `FROM`, trước `WHERE` / hết vế.
    let read_here = |binding: &str| {
        let Some(from) = from else { return false };
        let stop = (from..end)
            .find(|&index| {
                at(index) == 0 && word(index, &["where", "group", "order", "limit", "returning"])
            })
            .unwrap_or(end);
        references.iter().any(|reference| {
            !reference.into
                && reference.at > from
                && reference.at < stop
                && at(reference.at) == 0
                && reference.binding == binding
        })
    };
    // Tên gắn `AS x` của phần chọn không đổi giá trị (không nhận tên gắn thiếu `AS`: Postgres `$1 isnull` là phép toán).
    let part = match part.as_slice() {
        [operand @ .., Token::Name(as_word), alias]
            if as_word == "as" && identifier(alias).is_some() =>
        {
            operand
        }
        operand => operand,
    };
    match part {
        [Token::Placeholder(value)] => is_tenant(*value),
        [qualifier, Token::Dot, Token::Name(name)] => {
            name == "tenant_id" && identifier(qualifier).is_some_and(read_here)
        }
        _ => false,
    }
}

// Câu có `SET` (UPDATE, `DO UPDATE`): không vế `tenant_id = X` nào được đặt `tenant_id` khác khách của handle. Mọi vế
// `tenant_id = X` phải có X là tham số gắn khách (phép gán thì X đứng một mình), hay `excluded.tenant_id` trong `DO
// UPDATE` của một upsert duy nhất mà phần INSERT ghi đúng khách; gán theo bộ (`SET (…, tenant_id) = …`) bị từ chối.
// Xét cả vế không phải phép gán: nếu việc tách vùng `SET` sai, một phép gán bị coi là lọc vẫn không lọt.
pub(super) fn set_problem<F: Fn(usize) -> bool>(
    tokens: &[Token],
    references: &[Reference],
    assignments: &[bool],
    operands: &Operands<'_, F>,
    single_upsert: bool,
) -> Option<String> {
    let name_at = |index: usize| match tokens.get(index) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    let sets =
        tokens.iter().filter(|token| matches!(token, Token::Name(name) if name == "set")).count();
    if sets == 0 {
        return None;
    }
    let first = || references.first().map_or_else(|| "tenant_id".to_owned(), |r| r.table.clone());
    let column_at = |index: usize| name_at(index) == Some("tenant_id");
    let do_update_at = tokens.windows(2).position(
        |pair| matches!(pair, [Token::Name(a), Token::Name(b)] if a == "do" && b == "update"),
    );
    let ends = |at: usize| match tokens.get(at) {
        None | Some(Token::Comma | Token::Close) => true,
        Some(Token::Name(name)) => ["where", "from", "returning"].contains(&name.as_str()),
        _ => false,
    };
    for (index, token) in tokens.iter().enumerate() {
        // Gán theo bộ: `(…, tenant_id, …) = …`.
        if *token == Token::Close && tokens.get(index + 1) == Some(&Token::Equals) {
            let mut depth = 0_usize;
            for back in (0..=index).rev() {
                match &tokens[back] {
                    Token::Close => depth += 1,
                    Token::Open => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                    Token::Name(name) if name == "tenant_id" => return Some(first()),
                    _ => {}
                }
            }
        }
        if *token != Token::Equals || index == 0 || !column_at(index - 1) {
            continue;
        }
        // Phép gán chỉ nhận đúng một tham số của khách; vế lọc nhận mọi cách viết giá trị khách (`($1)`…).
        let own_tenant = operands
            .tenant_value_from(index + 1)
            .is_some_and(|end| !assignments[index] || (end == index + 1 && ends(index + 2)));
        // Vế lọc (không phải phép gán) so cột với cột: `tenant_id = g.tenant_id` không ghi gì.
        let column_pair = !assignments[index]
            && matches!(tokens.get(index + 1), Some(Token::Name(_)))
            && tokens.get(index + 2) == Some(&Token::Dot)
            && column_at(index + 3);
        if column_pair {
            continue;
        }
        let excluded = single_upsert
            && do_update_at.is_some_and(|at| at < index)
            && assignments[index]
            && name_at(index + 1) == Some("excluded")
            && tokens.get(index + 2) == Some(&Token::Dot)
            && column_at(index + 3)
            && ends(index + 4);
        if !own_tenant && !excluded {
            return Some(first());
        }
    }
    None
}

// Câu là MỘT upsert (`INSERT … ON CONFLICT … DO UPDATE`, một `SET` duy nhất) mà phần INSERT ghi đúng khách ở mọi dòng:
// `excluded.tenant_id` của nó là khách của handle.
pub(super) fn single_upsert(
    tokens: &[Token],
    references: &[Reference],
    insert_fits: &impl Fn(&Reference) -> bool,
) -> bool {
    let sets =
        tokens.iter().filter(|token| matches!(token, Token::Name(name) if name == "set")).count();
    let do_update = tokens
        .windows(2)
        .any(|pair| matches!(pair, [Token::Name(a), Token::Name(b)] if a == "do" && b == "update"));
    // Câu tự đặt tên `excluded` (alias bảng / bảng dẫn xuất / CTE: tên không đứng trước dấu chấm) thì `excluded.…` ở
    // đâu đó có thể là bảng đó, không phải dòng đề nghị chèn: không nhận.
    let renames_excluded = tokens.iter().enumerate().any(|(index, token)| {
        matches!(token, Token::Name(name) if name == "excluded")
            && tokens.get(index + 1) != Some(&Token::Dot)
    });
    let mut inserts = references.iter().filter(|reference| reference.into);
    match (inserts.next(), inserts.next()) {
        (Some(insert), None) => do_update && sets == 1 && !renames_excluded && insert_fits(insert),
        _ => false,
    }
}

// `INSERT INTO t (…, tenant_id, …) VALUES (…), (…)`: chỉ số tham số ở vị trí cột `tenant_id` của từng dòng (`None`
// khi chỗ đó không phải một tham số). `None` cả hàm khi câu không có dạng đó (`INSERT … SELECT`, thiếu danh sách cột).
pub(super) fn insert_tenant_values(
    tokens: &[Token],
    table_at: usize,
) -> Option<Vec<Option<usize>>> {
    let (column, mut index) = insert_column(tokens, table_at)?;
    if !matches!(tokens.get(index), Some(Token::Name(name)) if name == "values") {
        return None;
    }
    index += 1;
    let mut rows = Vec::new();
    while tokens.get(index) == Some(&Token::Open) {
        // Một dòng: các phần tách bằng dấu phẩy ở độ sâu 1.
        let (mut depth, mut position, mut parts) = (1_usize, 0_usize, Vec::<Vec<&Token>>::new());
        parts.push(Vec::new());
        index += 1;
        while depth > 0 {
            let token = tokens.get(index)?;
            match token {
                Token::Open => depth += 1,
                Token::Close => depth -= 1,
                Token::Comma if depth == 1 => {
                    position += 1;
                    parts.push(Vec::new());
                }
                // Postgres `(v).*` trong một dòng: bung thành nhiều cột, vị trí của `tenant_id` lệch.
                Token::Star if depth == 1 => return None,
                _ => {}
            }
            if depth > 0
                && !(depth == 1 && *token == Token::Comma)
                && let Some(part) = parts.get_mut(position)
            {
                part.push(token);
            }
            index += 1;
        }
        rows.push(match parts.get(column).map(Vec::as_slice) {
            Some([Token::Placeholder(value)]) => Some(*value),
            _ => None,
        });
        if tokens.get(index) == Some(&Token::Comma) {
            index += 1;
        }
    }
    // Sau các dòng chỉ được là hết câu, ngoặc đóng của CTE chứa lệnh (`WITH x AS (INSERT … VALUES (…)) …`), `ON
    // CONFLICT …` hay `RETURNING …`: không `UNION` / `SELECT` thêm dòng.
    match tokens.get(index) {
        None | Some(Token::Close) => Some(rows),
        Some(Token::Name(name)) if name == "on" || name == "returning" => Some(rows),
        _ => None,
    }
}
