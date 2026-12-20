//! The two sides of a tenant filter for the runtime tenant guard: the tenant column (`n.tenant_id`) and the tenant's
//! value (a bound parameter, also written `($1)`, Postgres `CAST($1 AS uuid)`), each optionally with a SQLite `COLLATE`
//! that cannot make two different tenant ids equal. Split from `guard.rs` by responsibility.

use sea_orm::DbBackend;

use super::{Token, identifier};

/// Reads the operands of one statement.
pub(super) struct Operands<'t, F> {
    pub(super) tokens: &'t [Token],
    pub(super) backend: DbBackend,
    /// The parameter at this index is bound to the handle's tenant.
    pub(super) is_tenant: F,
}

impl<F: Fn(usize) -> bool> Operands<'_, F> {
    fn word(&self, index: usize) -> Option<&str> {
        match self.tokens.get(index) {
            Some(Token::Name(name)) => Some(name.as_str()),
            _ => None,
        }
    }

    // Collation không làm hai id khách khác nhau thành bằng nhau — chỉ SQLite, ba collation có sẵn: `BINARY` so byte,
    // `NOCASE` chỉ gộp chữ hoa / thường ASCII (hai uuid khác nhau khác nhau ở chữ số hex dù hoa hay thường), `RTRIM` bỏ
    // khoảng trắng cuối. Collation module tự đăng ký có thể coi mọi chuỗi là bằng nhau: không nhận. Postgres không cho
    // `COLLATE` trên cột `uuid` (báo lỗi), nên không có câu hợp lệ nào cần nhận.
    fn safe_collation(&self, index: usize) -> bool {
        self.backend == DbBackend::Sqlite
            && self
                .tokens
                .get(index)
                .and_then(identifier)
                .is_some_and(|name| matches!(name, "binary" | "nocase" | "rtrim"))
    }

    // Kiểu đích của `CAST(… AS uuid)` (Postgres): đúng `uuid`, không đổi giá trị. SQLite không có: kiểu `uuid` mang
    // affinity NUMERIC, `CAST(? AS uuid)` đổi chuỗi uuid thành số (phần số đứng đầu) — khớp được id của khách khác.
    fn uuid_type(&self, index: usize) -> bool {
        self.backend == DbBackend::Postgres
            && matches!(self.tokens.get(index), Some(Token::Name(name)) if name == "uuid")
    }

    // `COLLATE <an toàn>` lặp lại sau một toán hạng kết thúc ở `end`: vị trí kết thúc mới.
    fn collated(&self, mut end: usize) -> usize {
        while self.word(end + 1) == Some("collate") && self.safe_collation(end + 2) {
            end += 2;
        }
        end
    }

    // Bỏ `COLLATE <an toàn>` ở cuối một toán hạng kết thúc ở `end`.
    fn uncollated(&self, mut end: usize) -> usize {
        while end >= 2 && self.word(end - 1) == Some("collate") && self.safe_collation(end) {
            end -= 2;
        }
        end
    }

    /// The tenant's value starting at `start`: its last index.
    pub(super) fn tenant_value_from(&self, start: usize) -> Option<usize> {
        let end = match self.tokens.get(start)? {
            Token::Placeholder(value) if (self.is_tenant)(*value) => start,
            Token::Open => {
                let inner = self.tenant_value_from(start + 1)?;
                (self.tokens.get(inner + 1) == Some(&Token::Close)).then_some(inner + 1)?
            }
            Token::Name(name)
                if name == "cast" && self.tokens.get(start + 1) == Some(&Token::Open) =>
            {
                let inner = self.tenant_value_from(start + 2)?;
                let closed = self.word(inner + 1) == Some("as")
                    && self.uuid_type(inner + 2)
                    && self.tokens.get(inner + 3) == Some(&Token::Close);
                closed.then_some(inner + 3)?
            }
            _ => return None,
        };
        Some(self.collated(end))
    }

    /// The tenant's value ending at `end`: its first index.
    pub(super) fn tenant_value_to(&self, end: usize) -> Option<usize> {
        let end = self.uncollated(end);
        match self.tokens.get(end)? {
            Token::Placeholder(value) if (self.is_tenant)(*value) => Some(end),
            Token::Close => {
                // `CAST(<giá trị> AS uuid)`.
                if end >= 3 && self.uuid_type(end - 1) && self.word(end - 2) == Some("as") {
                    let inner = self.tenant_value_to(end - 3)?;
                    if inner >= 2
                        && self.tokens.get(inner - 1) == Some(&Token::Open)
                        && self.word(inner - 2) == Some("cast")
                    {
                        return Some(inner - 2);
                    }
                    return None;
                }
                // `)` ở đầu câu: không có gì bên trong (không trừ tràn số).
                let inner = self.tenant_value_to(end.checked_sub(1)?)?;
                (inner >= 1 && self.tokens.get(inner - 1) == Some(&Token::Open))
                    .then_some(inner - 1)
            }
            _ => None,
        }
    }

    /// The tenant column (`tenant_id`, `<name>.tenant_id`) starting at `start`: the index of `tenant_id`, and the
    /// operand's last index.
    pub(super) fn column_from(&self, start: usize) -> Option<(usize, usize)> {
        let column = if self.tokens.get(start + 1) == Some(&Token::Dot) {
            self.tokens.get(start).and_then(identifier)?;
            start + 2
        } else {
            start
        };
        (self.word(column) == Some("tenant_id")).then(|| (column, self.collated(column)))
    }

    /// The tenant column ending at `end`: the index of `tenant_id`, and the operand's first index.
    pub(super) fn column_to(&self, end: usize) -> Option<(usize, usize)> {
        let column = self.uncollated(end);
        if self.word(column) != Some("tenant_id") {
            return None;
        }
        let qualified = column >= 2
            && self.tokens.get(column - 1) == Some(&Token::Dot)
            && self.tokens.get(column - 2).and_then(identifier).is_some();
        Some((column, if qualified { column - 2 } else { column }))
    }
}
