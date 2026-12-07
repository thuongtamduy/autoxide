//! Conditions ([`Cond`]), and how a long `IN` list reaches the database as one parameter.

use std::marker::PhantomData;

use sea_orm::DbBackend;
use sea_orm::sea_query::{self, ExprTrait as _, IntoCondition as _};

use super::Subs;

// Danh sách `IN` dài hơn số này đi thành MỘT tham số (mảng JSON) thay vì một tham số mỗi giá trị. SQLite chặn câu có
// quá 32 766 tham số, Postgres quá 65 535: đóng kỳ sổ cái với 40 000 tài khoản từng hỏng vì một `is_in`. Danh sách
// ngắn giữ `IN (?, ?, …)` như cũ (kế hoạch truy vấn quen thuộc, database ước lượng đúng số dòng).
pub(crate) const LONG_LIST: usize = 1_000;

/// A condition on rows of `R`.
pub struct Cond<R> {
    // Phần điều kiện dựng sẵn, không phụ thuộc database.
    pub(super) base: sea_query::Condition,
    // Phần chỉ dựng được khi biết database (danh sách `IN` dài): thành viên thêm của nhóm `base`, dựng ở `render`.
    // Rỗng ở gần như mọi điều kiện, nên đường thường không cấp phát thêm.
    later: Vec<Later>,
    pub(crate) subs: Subs,
    _marker: PhantomData<fn() -> R>,
}

// Một thành viên của nhóm chờ biết database mới dựng được.
#[derive(Clone)]
enum Later {
    List(LongList),
    // Một điều kiện con có phần chờ (giữ nguyên nhóm và phủ định của nó).
    Nested(sea_query::Condition, Vec<Later>),
}

// `column IN (giá trị…)` với danh sách dài: mọi giá trị cùng một kiểu `kind`, không có NULL.
#[derive(Clone)]
struct LongList {
    column: sea_query::Expr,
    kind: Kind,
    values: Vec<sea_query::Value>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Uuid,
    Integer,
    Text,
}

impl<R> std::fmt::Debug for Cond<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cond").finish_non_exhaustive()
    }
}

impl<R> Clone for Cond<R> {
    fn clone(&self) -> Self {
        Cond {
            base: self.base.clone(),
            later: self.later.clone(),
            subs: self.subs.clone(),
            _marker: PhantomData,
        }
    }
}

impl<R> Cond<R> {
    pub(crate) fn wrap(expr: sea_query::Expr) -> Self {
        Cond::from_condition(expr.into_condition())
    }

    pub(crate) fn from_condition(base: sea_query::Condition) -> Self {
        Cond { base, later: Vec::new(), subs: Vec::new(), _marker: PhantomData }
    }

    /// Every condition added must hold; with none added, every row matches.
    pub fn all() -> Self {
        Cond::from_condition(sea_query::Condition::all())
    }

    /// At least one condition added must hold; with none added, no row matches.
    pub fn any() -> Self {
        Cond::from_condition(sea_query::Condition::any())
    }

    /// Adds `other` to the group (as AND under [`all`](Self::all), as OR under [`any`](Self::any)).
    #[must_use]
    pub fn with(mut self, other: Cond<R>) -> Self {
        self.subs.extend(other.subs);
        if other.later.is_empty() {
            self.base = self.base.add(other.base);
        } else {
            self.later.push(Later::Nested(other.base, other.later));
        }
        self
    }

    // `column IN (values)`. Danh sách dài toàn UUID, số nguyên hay chữ, không NULL: một tham số, dựng ở `render`.
    // Còn lại (ngắn, có NULL, kiểu khác): `IN (?, …)` thường.
    pub(crate) fn is_in(column: sea_query::Expr, values: Vec<sea_query::Value>) -> Self {
        if values.len() > LONG_LIST
            && let Some(kind) = kind_of(&values)
        {
            let mut condition = Cond::all();
            condition.later.push(Later::List(LongList { column, kind, values }));
            return condition;
        }
        Cond::wrap(column.is_in(values))
    }

    /// The condition as SQL for `backend`. Every query that takes a condition calls this once, when its handle
    /// (hence its database) is known.
    pub(crate) fn render(self, backend: DbBackend) -> sea_query::Condition {
        render(self.base, self.later, Some(backend))
    }

    // Như `render` khi không biết database (điều kiện nằm trong một biểu thức, `Expr::case_when`): danh sách dài
    // thành `IN (?, …)` thường — đúng nghĩa, nhưng lại chịu trần số tham số.
    pub(crate) fn render_any_backend(self) -> sea_query::Condition {
        render(self.base, self.later, None)
    }
}

fn render(
    mut base: sea_query::Condition,
    later: Vec<Later>,
    backend: Option<DbBackend>,
) -> sea_query::Condition {
    for item in later {
        base = match item {
            Later::List(list) => base.add(list.render(backend)),
            Later::Nested(inner, more) => base.add(render(inner, more, backend)),
        };
    }
    base
}

/// `!condition`: the negation.
impl<R> std::ops::Not for Cond<R> {
    type Output = Cond<R>;
    fn not(self) -> Self {
        if self.later.is_empty() {
            return Cond { base: self.base.not(), ..self };
        }
        // Phủ định cả nhóm, kể cả phần chờ: một nhóm rỗng bị phủ định, thành viên duy nhất là nhóm cũ.
        Cond {
            base: sea_query::Condition::all().not(),
            later: vec![Later::Nested(self.base, self.later)],
            subs: self.subs,
            _marker: PhantomData,
        }
    }
}

// Kiểu chung của mọi giá trị khi dùng được đường một tham số; `None` khi có NULL hay kiểu khác.
fn kind_of(values: &[sea_query::Value]) -> Option<Kind> {
    use sea_query::Value as V;
    let kind = |value: &V| match value {
        V::Uuid(Some(_)) => Some(Kind::Uuid),
        V::BigInt(Some(_)) | V::Int(Some(_)) | V::SmallInt(Some(_)) => Some(Kind::Integer),
        V::String(Some(_)) => Some(Kind::Text),
        _ => None,
    };
    let first = kind(values.first()?)?;
    values.iter().all(|value| kind(value) == Some(first)).then_some(first)
}

impl LongList {
    fn render(self, backend: Option<DbBackend>) -> sea_query::Condition {
        let element = match (backend, self.kind) {
            (Some(DbBackend::Sqlite), Kind::Uuid) => "unhex(value)",
            (Some(DbBackend::Sqlite), Kind::Integer | Kind::Text) => "value",
            (Some(DbBackend::Postgres), Kind::Uuid) => "CAST(value AS uuid)",
            (Some(DbBackend::Postgres), Kind::Integer) => "CAST(value AS bigint)",
            (Some(DbBackend::Postgres), Kind::Text) => "value",
            _ => return self.column.is_in(self.values).into_condition(),
        };
        let postgres = backend == Some(DbBackend::Postgres);
        let array = json_array(&self.values, postgres);
        // `json_each` (SQLite) / `json_array_elements_text` (Postgres) bung mảng thành các dòng; mỗi phần tử ép về
        // đúng dạng cột lưu (UUID: BLOB 16 byte trên SQLite, `uuid` trên Postgres).
        // Chỗ giữ chỗ của sea_query theo database: `$n` trên Postgres, `?` (theo thứ tự) trên SQLite.
        let sql = if postgres {
            format!("$1 IN (SELECT {element} FROM json_array_elements_text(CAST($2 AS json)))")
        } else {
            format!("? IN (SELECT {element} FROM json_each(?))")
        };
        sea_query::Expr::cust_with_exprs(sql, [self.column, sea_query::Expr::val(array)])
            .into_condition()
    }
}

// Mảng JSON của danh sách. UUID ghi 32 chữ hex (SQLite đọc bằng `unhex`, Postgres ép `uuid` nhận dạng này). Chuỗi có
// ký tự NUL bị bỏ trên Postgres: cột chữ của Postgres không chứa được NUL (không dòng nào khớp), và JSON của Postgres
// từ chối `\u0000` khi đổi sang chữ.
fn json_array(values: &[sea_query::Value], postgres: bool) -> String {
    use sea_query::Value as V;
    let items = values.iter().filter_map(|value| match value {
        V::Uuid(Some(uuid)) => Some(serde_json::Value::from(uuid.simple().to_string())),
        V::BigInt(Some(number)) => Some(serde_json::Value::from(*number)),
        V::Int(Some(number)) => Some(serde_json::Value::from(*number)),
        V::SmallInt(Some(number)) => Some(serde_json::Value::from(*number)),
        V::String(Some(text)) if postgres && text.contains('\0') => None,
        V::String(Some(text)) => Some(serde_json::Value::from(text.as_str())),
        _ => None,
    });
    serde_json::Value::Array(items.collect()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sql(cond: Cond<()>, backend: DbBackend) -> (String, usize) {
        let mut select = sea_query::Query::select();
        select
            .from(sea_query::Alias::new("t"))
            .expr(sea_query::Expr::val(1))
            .cond_where(cond.render(backend));
        let (sql, values) = match backend {
            DbBackend::Postgres => select.build(sea_query::PostgresQueryBuilder),
            _ => select.build(sea_query::SqliteQueryBuilder),
        };
        (sql, values.0.len())
    }

    fn column() -> sea_query::Expr {
        sea_query::Expr::col(sea_query::Alias::new("a"))
    }

    #[test]
    fn danh_sach_dai_thanh_mot_tham_so_ngan_giu_nguyen() {
        let long: Vec<sea_query::Value> = (0..1_500_i64).map(Into::into).collect();
        let (text, count) = sql(Cond::is_in(column(), long.clone()), DbBackend::Sqlite);
        assert_eq!(text, r#"SELECT ? FROM "t" WHERE "a" IN (SELECT value FROM json_each(?))"#);
        assert_eq!(count, 2);
        let (text, count) = sql(Cond::is_in(column(), long), DbBackend::Postgres);
        assert_eq!(
            text,
            r#"SELECT $1 FROM "t" WHERE "a" IN (SELECT CAST(value AS bigint) FROM json_array_elements_text(CAST($2 AS json)))"#
        );
        assert_eq!(count, 2);

        let short: Vec<sea_query::Value> = (0..3_i64).map(Into::into).collect();
        let (text, count) = sql(Cond::is_in(column(), short), DbBackend::Sqlite);
        assert_eq!(text, r#"SELECT ? FROM "t" WHERE "a" IN (?, ?, ?)"#);
        assert_eq!(count, 4);
        // Có NULL: giữ `IN (…)` thường (nghĩa của NULL trong `NOT IN` không đổi).
        let mut nulls = vec![sea_query::Value::BigInt(None)];
        nulls.extend((0..1_500_i64).map(Into::into));
        assert_eq!(sql(Cond::is_in(column(), nulls), DbBackend::Sqlite).1, 1_502);
    }

    #[test]
    fn phu_dinh_va_nhom_giu_phan_cho() {
        let long: Vec<sea_query::Value> = (0..1_500_i64).map(Into::into).collect();
        let negated =
            !Cond::any().with(Cond::is_in(column(), long)).with(Cond::wrap(column().eq(5)));
        let (text, count) = sql(negated, DbBackend::Sqlite);
        assert_eq!(
            text,
            r#"SELECT ? FROM "t" WHERE NOT ("a" = ? OR ("a" IN (SELECT value FROM json_each(?))))"#
        );
        assert_eq!(count, 3);
    }

    #[test]
    fn mang_json_cua_uuid_va_chu() {
        let id = uuid::Uuid::from_u128(0xABCD);
        let values = [sea_query::Value::from(id)];
        assert_eq!(json_array(&values, false), r#"["0000000000000000000000000000abcd"]"#);
        let texts = [sea_query::Value::from("a\"b"), sea_query::Value::from("x\0y")];
        assert_eq!(json_array(&texts, false), r#"["a\"b","x\u0000y"]"#);
        assert_eq!(json_array(&texts, true), r#"["a\"b"]"#);
    }
}
