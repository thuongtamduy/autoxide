//! Where each token of a statement sits for the runtime tenant guard: query blocks, clauses, filters that stand alone,
//! the table an outer join's `ON` filters, `GROUP BY` items. Split from `guard.rs` by responsibility.

use super::{NOT_ALIAS, Token, alias_at, identifier};

/// Where each token sits: its query block (the statement, or a subquery / CTE body in brackets), whether a
/// `tenant_id = ?` there can filter its block (it stands in that block's `WHERE` / `ON` / `HAVING`, with no `OR`
/// beside it nor `NOT` before any bracket around it up to the block), whether that place is a `HAVING`, and, inside
/// the `ON` of an outer join, the one table that `ON` filters (the joined table of a `LEFT JOIN`, the single table on
/// the left of a `RIGHT JOIN`, none for a `FULL JOIN`).
pub(super) struct Scopes {
    pub(super) block: Vec<usize>,
    pub(super) filters: Vec<bool>,
    pub(super) having: Vec<bool>,
    /// Inside the `ON` of an outer join: the index of the name of the one table that `ON` filters (`None`: no table —
    /// a derived table, `FULL JOIN`, a form the guard cannot read). By position, not by name: SQLite lets two `FROM`
    /// items share a name (`FROM t AS c LEFT JOIN (…) c ON c.tenant_id = ?`), so a name could point at the kept side.
    pub(super) outer_on: Vec<Option<Option<usize>>>,
    /// `(block, name)` for each `GROUP BY <name>.tenant_id` item.
    pub(super) grouped: Vec<(usize, String)>,
    /// The statement has joins the guard cannot read surely: nested without brackets (`a JOIN b JOIN c ON … ON …`),
    /// a `RIGHT JOIN` whose left side is not a single table, `ON conflict(…)` where a join waits for its `ON`, or a
    /// `UNION` / `INTERSECT` / `EXCEPT` inside a bracket that does not open a query block.
    pub(super) right_or_full: bool,
    /// The `AND` at this index belongs to a `BETWEEN` (`x BETWEEN a AND b`): it does not join two conditions.
    between_and: Vec<bool>,
    /// The innermost opening bracket around each token (for a closing bracket: the one around its group).
    pub(super) parent: Vec<Option<usize>>,
    /// The closing bracket of each opening bracket.
    pub(super) close_of: std::collections::BTreeMap<usize, usize>,
}

impl Scopes {
    /// What stands at `before` (the token right before a filter or a bracket around it) starts a condition that stands
    /// alone: `WHERE` / `ON` / `HAVING`, an `AND` that joins two conditions (not the `AND` of a `BETWEEN`), or `(`.
    pub(super) fn starts_filter(&self, tokens: &[Token], before: Option<usize>) -> bool {
        starts_filter(tokens, &self.between_and, before)
    }
}

fn starts_filter(tokens: &[Token], between_and: &[bool], before: Option<usize>) -> bool {
    match before.map(|at| (at, &tokens[at])) {
        Some((_, Token::Open)) => true,
        Some((at, Token::Name(word))) => match word.as_str() {
            "where" | "on" | "having" => true,
            "and" => !between_and[at],
            _ => false,
        },
        _ => false,
    }
}

// Từ khoá mở một mệnh đề mới cùng tầng: ranh giới khi tìm `OR` cạnh một vế lọc, và nơi `ON` của phép nối kết thúc.
const CLAUSE: &[&str] = &[
    "select",
    "from",
    "where",
    "on",
    "having",
    "group",
    "order",
    "limit",
    "returning",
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
    "set",
    "do",
    "values",
];

// Từ đứng trước `JOIN` chỉ kiểu phép nối.
const JOIN_WORDS: &[&str] = &["natural", "inner", "cross", "left", "right", "full", "outer"];

// Từ đứng được ngay sau một vế lọc ngoài các từ mở mệnh đề: `FOR UPDATE`, `OFFSET`, `FETCH`.
const AFTER_FILTER: &[&str] = &["for", "offset", "fetch"];

// Từ mở một khối truy vấn ngay sau ngoặc mở: `(SELECT …`, `AS (DELETE …` của CTE.
const BLOCK: &[&str] = &["select", "insert", "update", "delete", "with", "values", "table"];

/// The bracket at `open` opens a query block: a subquery / CTE body (`(SELECT …`, `AS (DELETE …`), or a bracket that
/// holds a set operation of bracketed blocks (`((SELECT …) UNION ALL (SELECT …))`, nested too).
pub(super) fn opens_block(tokens: &[Token], open: usize) -> bool {
    let name = |at: usize| match tokens.get(at) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    if name(open + 1).is_some_and(|word| BLOCK.contains(&word)) {
        return true;
    }
    // Vế đầu của phép tập hợp trong ngoặc: ngoặc mở khối, ngay sau nó là `UNION` / `INTERSECT` / `EXCEPT`.
    tokens.get(open + 1) == Some(&Token::Open)
        && opens_block(tokens, open + 1)
        && matching_close(tokens, open + 1)
            .is_some_and(|close| matches!(name(close + 1), Some("union" | "intersect" | "except")))
}

pub(super) fn scopes(tokens: &[Token]) -> Scopes {
    let name = |index: usize| match tokens.get(index) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    let block_open = |open: usize| opens_block(tokens, open);
    // Từ của `CLAUSE` thật sự mở mệnh đề: không phải `IS DISTINCT FROM`, hàm `left(…)` / `right(…)`.
    let opens_clause = |index: usize| opens_clause(tokens, index);
    // `WHERE` ngay sau `ON CONFLICT (…)` (trước `DO`) chọn index, không lọc dòng.
    // Đích xung đột có thể có ngoặc lồng (`((id))`, `(lower(title))`): tìm đúng ngoặc mở khớp.
    let conflict_where = |index: usize| {
        name(index) == Some("where")
            && index.checked_sub(1).is_some_and(|close| {
                tokens.get(close) == Some(&Token::Close)
                    && matching_open(tokens, close)
                        .is_some_and(|open| open.checked_sub(1).and_then(name) == Some("conflict"))
            })
    };
    // Ngoặc của một mục trong `FROM` (`FROM (a JOIN b ON …)`, lồng nhau): không phải nhóm biểu thức — `ON` bên trong là
    // mệnh đề của phép nối bên trong.
    // Tính một lượt cho mọi ngoặc (gọi `from_item_paren` cho từng token trong ngoặc quét ngược qua mọi dòng trước của
    // `VALUES (…), (…)`: tốn theo bình phương số dòng). Mỗi tầng ngoặc nhớ từ mở mệnh đề gần nhất.
    let mut from_items = vec![false; tokens.len()];
    let mut last_clause: Vec<Option<&str>> = vec![None];
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Open => {
                let mut at = index;
                while at > 0 && tokens[at - 1] == Token::Open {
                    at -= 1;
                }
                from_items[index] = !block_open(index)
                    && match at.checked_sub(1).map(|before| &tokens[before]) {
                        Some(Token::Name(word)) => matches!(word.as_str(), "from" | "join"),
                        // Tầng của dấu phẩy: ngoài các ngoặc mở liền nhau từ `at` tới đây.
                        Some(Token::Comma) => last_clause
                            .len()
                            .checked_sub(1 + index - at)
                            .and_then(|level| last_clause.get(level))
                            .is_some_and(|word| *word == Some("from")),
                        _ => false,
                    };
                last_clause.push(None);
            }
            Token::Close if last_clause.len() > 1 => {
                last_clause.pop();
            }
            Token::Name(word) if opens_clause(index) => {
                if let Some(last) = last_clause.last_mut() {
                    *last = Some(word.as_str());
                }
            }
            _ => {}
        }
    }
    let from_item = |open: usize| from_items[open];
    let mut depth = Vec::with_capacity(tokens.len());
    let mut parent: Vec<Option<usize>> = Vec::with_capacity(tokens.len());
    let mut block = Vec::with_capacity(tokens.len());
    let mut opens: Vec<usize> = Vec::new();
    let mut close_of = std::collections::BTreeMap::new();
    let mut blocks: Vec<usize> = vec![0];
    // Ngoặc mở của từng khối đang mở (`None`: cả câu lệnh). `UNION` mà ngoặc trong cùng không phải ngoặc mở khối hiện
    // tại (`ON ((SELECT true) UNION SELECT … WHERE …)`) làm lệch số khối: không đọc chắc, từ chối.
    let mut block_opens: Vec<Option<usize>> = vec![None];
    let mut stray_union = false;
    for (index, token) in tokens.iter().enumerate() {
        if *token == Token::Close {
            if let Some(open) = opens.pop() {
                close_of.insert(open, index);
                if block_open(open) {
                    blocks.pop();
                    block_opens.pop();
                }
            }
            // Ngoặc đóng thuộc nhóm của ngoặc mở của nó.
            parent.push(opens.last().copied());
            depth.push(opens.len());
            block.push(blocks.last().copied().unwrap_or(0));
            continue;
        }
        parent.push(opens.last().copied());
        depth.push(opens.len());
        block.push(blocks.last().copied().unwrap_or(0));
        if *token == Token::Open {
            opens.push(index);
            if block_open(index) {
                blocks.push(index + 1);
                block_opens.push(Some(index));
            }
        }
        // Mỗi vế của UNION / INTERSECT / EXCEPT là một khối riêng (số khác mọi số của ngoặc mở).
        if matches!(name(index), Some("union" | "intersect" | "except")) {
            stray_union |= block_opens.last().copied().flatten() != opens.last().copied();
            if let Some(last) = blocks.last_mut() {
                *last = tokens.len() + index + 1;
            }
        }
    }
    // Mệnh đề: dãy token cùng tầng giữa hai từ mở mệnh đề (hay ngoặc), với từ đã mở nó.
    let mut clause_of = vec![0_usize; tokens.len()];
    let mut clause_word: Vec<Option<&str>> = vec![None];
    let mut open_clause: Vec<usize> = vec![0];
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Open => {
                // Ngoặc mở thuộc mệnh đề bên ngoài; phần trong ngoặc là một nhóm mới.
                clause_of[index] = open_clause.last().copied().unwrap_or(0);
                clause_word.push(None);
                open_clause.push(clause_word.len() - 1);
                continue;
            }
            Token::Close => {
                open_clause.pop();
            }
            _ if opens_clause(index) => {
                clause_word.push(if conflict_where(index) {
                    Some("conflict")
                } else {
                    name(index)
                });
                if let Some(last) = open_clause.last_mut() {
                    *last = clause_word.len() - 1;
                }
            }
            _ => {}
        }
        clause_of[index] = open_clause.last().copied().unwrap_or(0);
    }
    // Token nằm trong một `CASE … END` ở chính tầng ngoặc của nó: vế lọc ở đó là một phần của biểu thức `CASE`, không
    // lọc dòng (`WHERE CASE WHEN a AND tenant_id = ? AND b THEN true ELSE true END`). `end` là tên cột (SQLite) đã thành
    // `Token::Quoted` ở `keywords::classify`. `AND` của `BETWEEN`: `AND` đầu tiên sau `BETWEEN` cùng tầng, cùng mệnh đề,
    // cùng mức `CASE`.
    let mut in_case = vec![false; tokens.len()];
    let mut between_and = vec![false; tokens.len()];
    // Ngăn xếp các ngoặc và `CASE` đang mở (`true`: một `CASE`), mỗi mục với số `BETWEEN` chờ `AND` bên trong nó.
    // Token nằm trong `CASE` ở chính tầng ngoặc của nó khi mục trên cùng là một `CASE`.
    let mut frames: Vec<(bool, usize)> = vec![(false, 0)];
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Open => {
                in_case[index] = frames.last().is_some_and(|(case, _)| *case);
                frames.push((false, 0));
                continue;
            }
            Token::Close if frames.len() > 1 => {
                // Bỏ cả `CASE` chưa đóng bên trong ngoặc.
                while let Some((case, _)) = frames.pop()
                    && case
                {}
                if frames.is_empty() {
                    frames.push((false, 0));
                }
            }
            _ => {}
        }
        match name(index) {
            Some("case") => frames.push((true, 0)),
            Some("end") if frames.last().is_some_and(|(case, _)| *case) => {
                in_case[index] = true;
                frames.pop();
                continue;
            }
            Some("between") => {
                if let Some((_, waiting)) = frames.last_mut() {
                    *waiting += 1;
                }
            }
            Some("and") => {
                if let Some((_, waiting)) = frames.last_mut().filter(|(_, waiting)| *waiting > 0) {
                    *waiting -= 1;
                    between_and[index] = true;
                }
            }
            _ if opens_clause(index) => {
                if let Some((_, waiting)) = frames.last_mut() {
                    *waiting = 0;
                }
            }
            _ => {}
        }
        in_case[index] = frames.last().is_some_and(|(case, _)| *case);
    }
    let with_or: std::collections::BTreeSet<usize> = (0..tokens.len())
        .filter(|&index| name(index) == Some("or"))
        .map(|index| clause_of[index])
        .collect();
    // Vế lọc tính được: đi ra từng lớp ngoặc tới đầu khối — không lớp nào có `OR`, không `NOT` trước ngoặc nào; tới
    // tầng của khối thì phải đứng trong `WHERE` / `ON` / `HAVING` (không phải danh sách chọn, ORDER BY…).
    // Từ mở mệnh đề ở tầng của khối mà vế lọc đứng trong, khi vế đứng một mình tới đó; `None` khi không.
    let place = |index: usize| -> Option<&str> {
        let mut at = index;
        loop {
            if with_or.contains(&clause_of[at]) || in_case[at] {
                return None;
            }
            match parent[at] {
                Some(open) if !block_open(open) && !from_item(open) => {
                    // Nhóm ngoặc chứa vế lọc cũng phải đứng một mình (không `NOT (…)`, `(…) IS NOT TRUE`).
                    let before = starts_filter(tokens, &between_and, open.checked_sub(1));
                    let after =
                        close_of.get(&open).is_none_or(|close| ends_filter(tokens, close + 1));
                    if !before || !after {
                        return None;
                    }
                    at = open;
                }
                _ => break,
            }
        }
        clause_word.get(clause_of[at]).copied().flatten()
    };
    let places: Vec<Option<&str>> = (0..tokens.len()).map(place).collect();
    // `HAVING` lọc nhóm, không lọc dòng: chỉ tính khi nhóm theo chính cột đó (`problem` xét `grouped`).
    let filters =
        places.iter().map(|word| matches!(word, Some("where" | "on" | "having"))).collect();
    let having = places.iter().map(|word| *word == Some("having")).collect();
    // `GROUP BY` của mỗi khối: các mục đúng dạng `<tên gắn>.tenant_id` (tách bằng dấu phẩy cùng tầng).
    let mut grouped = Vec::new();
    for index in 0..tokens.len() {
        if !(name(index) == Some("group") && name(index + 1) == Some("by")) {
            continue;
        }
        let mut at = index + 2;
        let mut item: Vec<&Token> = Vec::new();
        loop {
            let ends = at >= tokens.len()
                || depth[at] < depth[index]
                || (depth[at] == depth[index] && (opens_clause(at) || tokens[at] == Token::Comma));
            if ends {
                if let [qualifier, Token::Dot, Token::Name(column)] = item.as_slice()
                    && column == "tenant_id"
                    && let Some(qualifier) = identifier(qualifier)
                {
                    grouped.push((block[index], qualifier.to_owned()));
                }
                item.clear();
                if at >= tokens.len() || tokens[at] != Token::Comma || depth[at] != depth[index] {
                    break;
                }
            } else {
                item.push(&tokens[at]);
            }
            at += 1;
        }
    }
    let mut right_or_full = stray_union;
    // Vế trái của `… RIGHT [OUTER] JOIN` (`right` ở `before`, `JOIN` ở `join`) khi nó là MỘT bảng hay bảng dẫn xuất
    // đứng ngay sau `FROM` cùng tầng: tên gắn của nó (alias, hay tên bảng). `None` khi vế trái là phép nối khác, danh
    // sách bảng, tên có schema… (không đọc chắc được bảng nào bị lọc).
    // Vế trái của RIGHT JOIN: `Some(vị trí tên bảng)` khi là một mục đọc được (`Some(None)`: bảng dẫn xuất, không phải
    // bảng), `None` khi không đọc chắc.
    let left_side = |join: usize, before: usize| -> Option<Option<usize>> {
        // `FROM` thật mở mệnh đề (không phải `IS DISTINCT FROM`).
        let from = (0..before)
            .rev()
            .find(|&at| depth[at] == depth[join] && name(at) == Some("from") && opens_clause(at))?;
        let mut at = from + 1;
        let table = if tokens.get(at) == Some(&Token::Open) {
            at = close_of.get(&at)? + 1;
            None
        } else {
            alias_at(tokens, at)?;
            at += 1;
            Some(at - 1)
        };
        if name(at) == Some("as") {
            at += 1;
        }
        if at < before {
            alias_at(tokens, at)?;
            at += 1;
        }
        (at == before).then_some(table)
    };
    // `ON` ở `on` của một phép nối ngoài: mỗi token tới hết `ON` (mệnh đề kế cùng tầng, đóng ngoặc ra ngoài) chỉ lọc
    // được bảng có tên ở vị trí `joined`.
    let mark_on = |outer_on: &mut Vec<Option<Option<usize>>>, on: usize, joined: Option<usize>| {
        let mut at = on + 1;
        while at < tokens.len()
            && depth[at] >= depth[on]
            && !(depth[at] == depth[on] && opens_clause(at))
        {
            // Subquery trong `ON` là khối riêng: vế lọc của nó lọc bảng của nó.
            if block[at] == block[on] {
                outer_on[at] = Some(joined);
            }
            at += 1;
        }
    };
    // `ON` của LEFT JOIN: tên gắn của bảng ngay sau `JOIN` (hay của bảng dẫn xuất `JOIN (…) x`).
    let mut outer_on = vec![None; tokens.len()];
    let mut pending_join: Option<usize> = None;
    for (index, _) in tokens.iter().enumerate() {
        if name(index) == Some("join") {
            // SQLite nhận tới ba từ nối theo thứ tự bất kỳ, lặp cũng được (`LEFT OUTER OUTER`, `FULL LEFT` là FULL
            // JOIN): chỉ đọc các dạng chuẩn, dạng khác từ chối.
            let mut words: Vec<&str> = Vec::new();
            let mut at = index;
            while let Some(previous) = at.checked_sub(1)
                && let Some(word) = name(previous)
                && JOIN_WORDS.contains(&word)
            {
                words.push(word);
                at = previous;
            }
            words.reverse();
            let kind = words.strip_prefix(&["natural"]).unwrap_or(&words);
            if !matches!(
                kind,
                [] | ["inner" | "cross" | "left" | "right" | "full"]
                    | ["left" | "right" | "full", "outer"]
            ) {
                right_or_full = true;
            }
            let mut before = index.saturating_sub(1);
            if name(before) == Some("outer") {
                before = before.saturating_sub(1);
            }
            // RIGHT JOIN: vế trái phải là một bảng (xét ở `ON` của nó dưới đây).
            if name(before) == Some("right") && left_side(index, before).is_none() {
                right_or_full = true;
            }
            // Phép nối trước (cùng tầng) chưa có `ON` / `USING`: nối lồng không ngoặc, `ON` sau thuộc phép nối nào
            // không đọc chắc được.
            if pending_join.is_some_and(|join| depth[join] == depth[index]) {
                right_or_full = true;
            }
            // `CROSS JOIN` và `NATURAL [LEFT | …] JOIN` không có `ON`: xét mọi từ nối trước `JOIN`, không chỉ từ ngay
            // trước (`NATURAL LEFT JOIN`).
            let mut word = index;
            let mut without_on = false;
            while let Some(at) = word.checked_sub(1)
                && matches!(
                    name(at),
                    Some("cross" | "natural" | "left" | "right" | "full" | "inner" | "outer")
                )
            {
                without_on |= matches!(name(at), Some("cross" | "natural"));
                word = at;
            }
            pending_join = (!without_on).then_some(index);
        }
        if (name(index) == Some("using") || (name(index) == Some("on") && opens_clause(index)))
            && pending_join.is_some_and(|join| depth[join] == depth[index])
        {
            // `ON conflict(…)`: hàm tên `conflict` làm điều kiện nối, hay `ON CONFLICT` của upsert — không đọc chắc.
            if name(index + 1) == Some("conflict") {
                right_or_full = true;
            }
            pending_join = None;
        }
        if name(index) != Some("on") || !opens_clause(index) || name(index + 1) == Some("conflict")
        {
            continue;
        }
        let Some(join) =
            (0..index).rev().find(|&at| depth[at] == depth[index] && name(at) == Some("join"))
        else {
            continue;
        };
        let mut before = join.saturating_sub(1);
        if name(before) == Some("outer") {
            before = before.saturating_sub(1);
        }
        let side = match name(before) {
            // RIGHT JOIN giữ mọi dòng của bảng bên phải: vế lọc trong ON chỉ lọc bảng duy nhất bên trái.
            Some("right") => Some(left_side(join, before).flatten()),
            // FULL JOIN giữ mọi dòng của cả hai bên: vế lọc trong ON không lọc bảng nào (lọc ở WHERE).
            Some("full") => Some(None),
            Some("left") => None,
            _ => continue,
        };
        if let Some(joined) = side {
            mark_on(&mut outer_on, index, joined);
            continue;
        }
        // `LEFT JOIN ONLY x k`, `LEFT JOIN LATERAL (…)`: không đọc chắc tên gắn — ON không lọc bảng nào.
        if name(join + 1).is_some_and(|word| NOT_ALIAS.contains(&word)) {
            mark_on(&mut outer_on, index, None);
            continue;
        }
        // Bảng hay bảng dẫn xuất sau `JOIN`, rồi alias (có thể có `AS`).
        let mut alias = join + 1;
        let table = if tokens.get(alias) == Some(&Token::Open) {
            while alias < index
                && !(tokens.get(alias) == Some(&Token::Close) && depth[alias] == depth[join])
            {
                alias += 1;
            }
            None
        } else {
            name(alias).map(|_| alias)
        };
        alias += 1;
        if name(alias) == Some("as") {
            alias += 1;
        }
        let joined = match (alias_at(tokens, alias), tokens.get(alias)) {
            (Some(_), _) if alias < index => table,
            // Tên gắn không đọc chắc (chuỗi, `*`, danh sách cột…): không bảng nào.
            (_, Some(token)) if alias < index && !matches!(token, Token::Name(_)) => None,
            _ => table,
        };
        // Không xác định được bảng nối: không vế lọc nào trong ON này được tính.
        mark_on(&mut outer_on, index, joined);
    }
    Scopes {
        block,
        filters,
        having,
        outer_on,
        grouped,
        right_or_full,
        between_and,
        parent,
        close_of,
    }
}

/// The bracket at `open` holds an item of a `FROM` list: it follows `FROM` / `JOIN` (directly, or through other such
/// brackets) and does not open a subquery.
pub(super) fn from_item_paren(tokens: &[Token], open: usize) -> bool {
    if opens_block(tokens, open) {
        return false;
    }
    let mut at = open;
    while at > 0 && tokens[at - 1] == Token::Open {
        at -= 1;
    }
    match at.checked_sub(1).map(|before| (before, &tokens[before])) {
        Some((_, Token::Name(word))) => matches!(word.as_str(), "from" | "join"),
        // `FROM a, (b JOIN c ON …)`: dấu phẩy của danh sách `FROM` — mệnh đề cùng tầng gần nhất về trước là `FROM`.
        Some((comma, Token::Comma)) => {
            let mut depth = 0_usize;
            for back in (0..comma).rev() {
                match &tokens[back] {
                    Token::Close => depth += 1,
                    Token::Open if depth == 0 => return false,
                    Token::Open => depth -= 1,
                    Token::Name(word) if depth == 0 && opens_clause(tokens, back) => {
                        return word == "from";
                    }
                    _ => {}
                }
            }
            false
        }
        _ => false,
    }
}

/// The word at `index` opens a clause of `CLAUSE` (not `IS DISTINCT FROM`, not the functions `left(…)` / `right(…)`,
/// not the `ON (…)` of Postgres `DISTINCT ON`, which picks rows and filters nothing).
pub(super) fn opens_clause(tokens: &[Token], index: usize) -> bool {
    let name = |at: usize| match tokens.get(at) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    let Some(word) = name(index) else { return false };
    let before = index.checked_sub(1).and_then(name);
    // Từ khoá làm tên (`AS where`, `x.where`): không mở mệnh đề.
    let named = index
        .checked_sub(1)
        .is_some_and(|at| tokens.get(at) == Some(&Token::Dot) || name(at) == Some("as"));
    !named
        && CLAUSE.contains(&word)
        && !(matches!(word, "from" | "on") && before == Some("distinct"))
        // `WITHIN GROUP (ORDER BY …)` của hàm gộp có thứ tự: không phải `GROUP BY`.
        && !(word == "group"
            && before == Some("within")
            && tokens.get(index + 1) == Some(&Token::Open))
        && !(matches!(word, "left" | "right") && tokens.get(index + 1) == Some(&Token::Open))
}

/// What stands at `index` ends a filter that stands alone: the end of the statement, a closing bracket, `AND`, a
/// clause that really opens there ([`opens_clause`]), or `FOR` / `OFFSET` / `FETCH`.
pub(super) fn ends_filter(tokens: &[Token], index: usize) -> bool {
    match tokens.get(index) {
        None | Some(Token::Close) => true,
        Some(Token::Name(word)) => {
            word == "and" || opens_clause(tokens, index) || AFTER_FILTER.contains(&word.as_str())
        }
        _ => false,
    }
}

/// The opening bracket that matches the closing bracket at `close`.
fn matching_open(tokens: &[Token], close: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for at in (0..=close).rev() {
        match tokens[at] {
            Token::Close => depth += 1,
            Token::Open => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

/// The tables a filter at `place` can see when it stands in the `ON` of a join (or in the brackets of a `FROM` item):
/// only tables used strictly between the returned bounds. `None`: the filter stands in `WHERE` / `HAVING`, where every
/// table of its block is visible.
///
/// The databases resolve a name in `ON` against the two sides of that join only (Postgres: a comma binds looser than
/// `JOIN`, so `FROM x, n JOIN p ON …` does not see `x`; a name not found there is taken from an outer query), and names
/// inside a `FROM` item in brackets only against what that bracket holds. The guard reads the narrower of the two
/// databases: from the start of the `FROM` item (`FROM`, a comma, an opening bracket) up to the `ON`.
pub(super) fn on_reach(tokens: &[Token], place: usize) -> Option<(Option<usize>, usize)> {
    // Tìm `ON` chứa vế lọc: lùi qua ngoặc nhóm biểu thức; ra khỏi ngoặc khối là hết (vế ở `WHERE` / `HAVING` của khối
    // trong); ra khỏi ngoặc mục `FROM` mà chưa gặp `ON`: chỉ thấy bảng trong ngoặc đó.
    let mut depth = 0_usize;
    let mut at = place;
    let on = loop {
        at = at.checked_sub(1)?;
        match &tokens[at] {
            Token::Close => depth += 1,
            Token::Open if depth > 0 => depth -= 1,
            Token::Open => {
                if opens_block(tokens, at) {
                    return None;
                }
                if from_item_paren(tokens, at) {
                    let close = matching_close(tokens, at)?;
                    return Some((Some(at), close));
                }
            }
            Token::Name(word) if depth == 0 && opens_clause(tokens, at) => {
                if word == "on" {
                    break at;
                }
                return None;
            }
            _ => {}
        }
    };
    // Đầu mục `FROM` của phép nối: lùi qua các phép nối trước (`JOIN`, `ON` của chúng) tới `FROM`, dấu phẩy, ngoặc mở,
    // hay mệnh đề khác cùng tầng.
    let mut depth = 0_usize;
    let mut at = on;
    let start = loop {
        let Some(previous) = at.checked_sub(1) else { break None };
        at = previous;
        match &tokens[at] {
            Token::Close => depth += 1,
            Token::Open if depth > 0 => depth -= 1,
            Token::Open | Token::Comma if depth == 0 => break Some(at),
            Token::Name(word)
                if depth == 0
                    && opens_clause(tokens, at)
                    && !matches!(word.as_str(), "on" | "join")
                    && !JOIN_WORDS.contains(&word.as_str()) =>
            {
                break Some(at);
            }
            _ => {}
        }
    };
    Some((start, on))
}

/// The closing bracket that matches the opening bracket at `open`.
fn matching_close(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (at, token) in tokens.iter().enumerate().skip(open) {
        match token {
            Token::Open => depth += 1,
            Token::Close => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}
