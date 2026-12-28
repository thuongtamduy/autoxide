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
    // `(a OR id IN (khoá))` AND thêm vào điều kiện, giữ riêng để `Find::page` chạy hai nhánh, mỗi nhánh đi theo
    // index của nó (`Cond::either`). Mọi chỗ khác dựng `(a OR id IN (khoá))` như thường (`render`).
    split: Option<Box<Split<R>>>,
    // Điều kiện này đã kéo theo "dòng nằm trong các `rowid` này của bảng `R`" (dòng khớp chỉ mục "chứa" trên SQLite,
    // `TextSearch::matches`): `Find::filter` đi từ đó thay vì quét. Chỉ là gợi ý — bỏ đi thì kết quả y nguyên — nên chỉ
    // đi theo trong nhóm AND, mọi chỗ khác (`any`, `!`, câu con, UPDATE / DELETE) lặng lẽ bỏ.
    pub(crate) matching_rows: Option<Box<sea_query::SelectStatement>>,
    // Cột chắc chắn không `NULL` ở mọi dòng khớp (`is_not_null`, `>`, `<`…): sắp theo chúng không cần `NULLS …`
    // (`super::super::order`). Như `matching_rows`, chỉ là gợi ý và chỉ đi theo trong nhóm AND.
    pub(crate) present: Vec<&'static str>,
    // Nhóm AND chưa phủ định (`Cond::all()`): thêm một điều kiện vào nhóm là AND, nên gợi ý tách đi theo được.
    conjunction: bool,
    _marker: PhantomData<fn() -> R>,
}

/// The two halves of [`Cond::either`].
pub(crate) struct Split<R> {
    pub(crate) a: Cond<R>,
    pub(crate) keys: Keys,
}

impl<R> Clone for Split<R> {
    fn clone(&self) -> Self {
        Split { a: self.a.clone(), keys: self.keys.clone() }
    }
}

// `"<bảng>"."<id>" IN (<keys>)`: nhánh "theo danh sách khoá" của `Cond::either`. `statement` chọn đúng một cột tên
// `key` và đã lọc theo khách của handle.
#[derive(Clone)]
pub(crate) struct Keys {
    pub(crate) table: &'static str,
    pub(crate) id: &'static str,
    pub(crate) statement: sea_query::SelectStatement,
    pub(crate) key: &'static str,
}

impl Keys {
    // `"<bảng>"."<id>" IN (<keys>)`.
    pub(crate) fn condition(&self) -> sea_query::Condition {
        let id = sea_query::Expr::col((
            sea_query::Alias::new(self.table),
            sea_query::Alias::new(self.id),
        ));
        id.in_subquery(self.statement.clone()).into_condition()
    }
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
            split: self.split.clone(),
            matching_rows: self.matching_rows.clone(),
            present: self.present.clone(),
            conjunction: self.conjunction,
            _marker: PhantomData,
        }
    }
}

impl<R> Cond<R> {
    pub(crate) fn wrap(expr: sea_query::Expr) -> Self {
        Cond::from_condition(expr.into_condition())
    }

    pub(crate) fn from_condition(base: sea_query::Condition) -> Self {
        Cond {
            base,
            later: Vec::new(),
            subs: Vec::new(),
            split: None,
            matching_rows: None,
            present: Vec::new(),
            conjunction: false,
            _marker: PhantomData,
        }
    }

    // Điều kiện này không khớp dòng nào có `column` là `NULL`.
    pub(super) fn without_null(mut self, column: &'static str) -> Self {
        self.present.push(column);
        self
    }

    /// Every condition added must hold; with none added, every row matches.
    pub fn all() -> Self {
        Cond { conjunction: true, ..Cond::from_condition(sea_query::Condition::all()) }
    }

    // Gắn gợi ý `matching_rows` vào một nhóm AND (`Cond::all()`) mà điều kiện đã kéo theo nó.
    pub(crate) fn starting_from(
        mut self,
        matches: Option<Box<sea_query::SelectStatement>>,
    ) -> Self {
        debug_assert!(self.conjunction, "gợi ý chỉ có nghĩa trong nhóm AND");
        self.matching_rows = matches;
        self
    }

    // `a OR id IN (keys)`, mà `Find::page` được chạy thành hai câu có LIMIT ghép bằng `UNION ALL` thay vì một câu có
    // OR: một câu theo `a` (đi theo index của nó, như `(owner, id)`), một câu đi từ danh sách khoá (ngắn: bản ghi được
    // chia cho người gọi) rồi tra bảng theo khoá chính. Với OR, database phải đọc và sắp mọi dòng thấy được trước khi
    // lấy trang. Kết quả như `any().with(a).with(id IN (keys))` ở mọi cách đọc. `subs`: nguồn gốc câu con của `keys`.
    pub(crate) fn either(mut a: Cond<R>, keys: Keys, subs: Subs) -> Self {
        let mut all = std::mem::take(&mut a.subs);
        all.extend(subs);
        Cond { subs: all, split: Some(Box::new(Split { a, keys })), ..Cond::all() }
    }

    // Bỏ gợi ý tách: `(a OR id IN (keys))` thành thành viên thường của nhóm.
    fn flatten(mut self) -> Self {
        let Some(split) = self.split.take() else {
            return self;
        };
        let Split { a, keys } = *split;
        let either = Cond::any().with(a).with(Cond::from_condition(keys.condition()));
        let conjunction = self.conjunction;
        // Thêm thẳng (không qua `with`): `either` không còn gợi ý nên không lặp lại đây. Nhóm `self` là AND (gợi ý
        // chỉ được giữ trong nhóm AND, xem `with`).
        let mut flat = self.add(either);
        flat.conjunction = conjunction;
        flat
    }

    // Thêm `other` (không có gợi ý tách) vào nhóm.
    fn add(mut self, other: Cond<R>) -> Self {
        self.subs.extend(other.subs);
        if other.later.is_empty() {
            self.base = self.base.add(other.base);
        } else {
            self.later.push(Later::Nested(other.base, other.later));
        }
        self
    }

    // Tách gợi ý ra: điều kiện còn lại (không có `a OR b`) và hai nhánh. `None` khi không có gợi ý.
    pub(crate) fn take_split(mut self) -> (Self, Option<Split<R>>) {
        let split = self.split.take().map(|split| *split);
        (self, split)
    }

    /// At least one condition added must hold; with none added, no row matches.
    pub fn any() -> Self {
        Cond::from_condition(sea_query::Condition::any())
    }

    /// Adds `other` to the group (as AND under [`all`](Self::all), as OR under [`any`](Self::any)).
    #[must_use]
    pub fn with(mut self, mut other: Cond<R>) -> Self {
        // `x AND y` kéo theo dòng khớp của `x` lẫn của `y`: giữ một; nhóm OR thì không kéo theo gì.
        let matches = other.matching_rows.take();
        if self.conjunction && self.matching_rows.is_none() {
            self.matching_rows = matches;
        }
        // `x OR y` có thể khớp nhờ `y`, dòng mà `x` nói "không NULL" vẫn NULL: chỉ nhóm AND giữ gợi ý.
        let mut present = std::mem::take(&mut other.present);
        if self.conjunction {
            self.present.append(&mut present);
        } else {
            self.present.clear();
        }
        // Gợi ý tách của `other` chỉ đi theo vào nhóm AND chưa có gợi ý: `x AND (a OR b)` vẫn là "x, rồi a hoặc b".
        // Vào nhóm OR, hay khi nhóm đã có một gợi ý, nó thành `(a OR b)` thường.
        if other.split.is_some() && self.conjunction && self.split.is_none() {
            let (other, split) = other.take_split();
            let mut joined = self.add(other);
            joined.split = split.map(Box::new);
            return joined;
        }
        // Gợi ý của chính `self` (chỉ nhóm AND có) giữ nguyên: thêm một điều kiện vào nhóm AND vẫn là AND.
        self.add(other.flatten())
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
        let flat = self.flatten();
        render(flat.base, flat.later, Some(backend))
    }

    // Như `render` khi không biết database (điều kiện nằm trong một biểu thức, `Expr::case_when`): danh sách dài
    // thành `IN (?, …)` thường — đúng nghĩa, nhưng lại chịu trần số tham số.
    pub(crate) fn render_any_backend(self) -> sea_query::Condition {
        let flat = self.flatten();
        render(flat.base, flat.later, None)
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
        // Phủ định cả `a OR b` của gợi ý tách; nhóm đã phủ định không còn là nhóm AND (thêm vào là thêm trong NOT).
        let flat = self.flatten();
        if flat.later.is_empty() {
            return Cond {
                base: flat.base.not(),
                matching_rows: None,
                present: Vec::new(),
                conjunction: false,
                ..flat
            };
        }
        // Phủ định cả nhóm, kể cả phần chờ: một nhóm rỗng bị phủ định, thành viên duy nhất là nhóm cũ.
        Cond {
            base: sea_query::Condition::all().not(),
            later: vec![Later::Nested(flat.base, flat.later)],
            subs: flat.subs,
            split: None,
            matching_rows: None,
            present: Vec::new(),
            conjunction: false,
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

/// `column IN (ids)` for `backend`, any number of IDs in one parameter: for statements built below the record layer.
pub(crate) fn uuids_in(
    backend: DbBackend,
    column: &str,
    ids: &[uuid::Uuid],
) -> sea_query::Condition {
    let column = sea_query::Expr::col(sea_query::Alias::new(column));
    let values = ids.iter().map(|id| sea_query::Value::from(*id)).collect();
    LongList { column, kind: Kind::Uuid, values }.render(Some(backend))
}

/// `column IN (values)` for `backend`, any number of texts in one parameter, like [`uuids_in`].
pub(crate) fn texts_in(
    backend: DbBackend,
    column: &str,
    values: impl IntoIterator<Item = String>,
) -> sea_query::Condition {
    let column = sea_query::Expr::col(sea_query::Alias::new(column));
    let values = values.into_iter().map(sea_query::Value::from).collect();
    LongList { column, kind: Kind::Text, values }.render(Some(backend))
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

    fn keys() -> Keys {
        let mut statement = sea_query::Query::select();
        statement.column(sea_query::Alias::new("k")).from(sea_query::Alias::new("s"));
        Keys { table: "t", id: "id", statement, key: "k" }
    }

    fn eq(value: i64) -> Cond<()> {
        Cond::wrap(column().eq(value))
    }

    #[test]
    fn goi_y_tach_dung_ra_dung_dieu_kien_or() {
        let either = || Cond::either(eq(1), keys(), Vec::new());
        let or = r#""a" = ? OR "t"."id" IN (SELECT "k" FROM "s")"#;
        // Một mình, hay trong nhóm AND (gợi ý đi theo): vẫn là `x AND (a OR id IN (…))` khi dựng thường.
        let (text, _) = sql(either(), DbBackend::Sqlite);
        assert!(text.ends_with(or), "{text}");
        let (text, _) = sql(Cond::all().with(eq(2)).with(either()).with(eq(3)), DbBackend::Sqlite);
        assert!(text.contains(&format!("AND ({or})")), "{text}");
        assert_eq!(text.matches(r#""a" = ?"#).count(), 3, "{text}");
        let grouped = Cond::all().with(eq(2)).with(either());
        let (rest, split) = grouped.take_split();
        assert!(split.is_some());
        assert!(!sql(rest, DbBackend::Sqlite).0.contains("IN (SELECT"));
        // Vào nhóm OR, hay bị phủ định: thành `(a OR id IN (…))` thường, không còn gợi ý.
        let any = Cond::any().with(eq(2)).with(either());
        let (text, _) = sql(any.clone(), DbBackend::Sqlite);
        assert!(text.contains(r#""a" = ? OR ("a" = ? OR "t"."id" IN"#), "{text}");
        assert!(any.take_split().1.is_none());
        let negated = !Cond::all().with(either());
        let (text, _) = sql(negated.clone(), DbBackend::Sqlite);
        assert!(text.ends_with(&format!("NOT (TRUE AND ({or}))")), "{text}");
        assert!(negated.take_split().1.is_none());
        // Hai gợi ý trong một nhóm: cái sau thành điều kiện thường.
        let twice = Cond::all().with(either()).with(either());
        let (text, _) = sql(twice.clone(), DbBackend::Sqlite);
        assert_eq!(text.matches("IN (SELECT").count(), 2, "{text}");
        let (rest, split) = twice.take_split();
        assert!(split.is_some());
        assert_eq!(sql(rest, DbBackend::Sqlite).0.matches("IN (SELECT").count(), 1);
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
