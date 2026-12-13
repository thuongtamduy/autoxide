//! A keyset page over `a OR id IN (keys)` as two index-driven halves (`Cond::either`, `Find::page_keyed`,
//! `Find::page_by_keyed`).

// Với `… WHERE x AND (a OR id IN (khoá)) ORDER BY id DESC LIMIT n`, database không đi được index theo thứ tự trang
// qua OR: SQLite đọc và sắp MỌI dòng thấy được rồi mới lấy `n` (danh sách ghi chú "của mình hay được chia": 3,4 ms ở
// 20 000 ghi chú, tăng tuyến tính). Ở đây mỗi nhánh là một câu có cùng con trỏ, thứ tự và LIMIT:
//
// - nhánh `a` đi theo index của nó (`(tenant_id, owner_id, id)`) và dừng sau `n` dòng;
// - nhánh khoá đi từ danh sách khoá (`SELECT DISTINCT` — bản ghi được chia cho người gọi, thường ngắn) rồi tra bảng
//   theo khoá chính. `CROSS JOIN` buộc thứ tự đó trên SQLite: không có thống kê (bảng vừa lớn lên, kết nối mở từ
//   trước), SQLite đoán `tenant_id = ?` chỉ ra ~10 dòng và chọn quét cả khách. Postgres tự chọn như thường.
//
// `n` dòng đầu của hợp hai nhánh chắc chắn nằm trong `n` dòng đầu của nhánh này hay nhánh kia (mỗi nhánh không có dòng
// trùng nhờ `DISTINCT`). Hai câu gửi chung một lần (`UNION ALL`), rồi gộp, bỏ dòng khớp cả hai nhánh, cắt lại ở đây.

use sea_orm::sea_query::{
    self, Alias, Asterisk, ExprTrait as _, Query, SelectStatement, UnionType,
};
use uuid::Uuid;

use super::record::{Keys, Record};
use crate::pagination::Order;

// Tên câu con danh sách khoá trong nhánh khoá.
const KEYS: &str = "split_keys";

// `SELECT * FROM (plain AND a …) UNION ALL SELECT * FROM (plain với FROM đi từ khoá …)`; `shape` thêm con trỏ, ORDER
// BY, LIMIT vào mỗi nhánh. Mỗi nhánh bọc trong câu con: SQLite không nhận ORDER BY / LIMIT trên một vế của `UNION`.
// `tenant`: bộ lọc khách của handle (bảng cấp khách trên handle một khách), thêm cả vào câu con của nhánh khoá — chốt
// chặn khách đòi mỗi lần dùng bảng cấp khách mang bộ lọc riêng.
pub(super) fn union<R: Record>(
    plain: &SelectStatement,
    (a, keys): (sea_query::Condition, Keys),
    tenant: Option<sea_query::Expr>,
    shape: &impl Fn(&mut SelectStatement),
) -> SelectStatement {
    let mut first = plain.clone();
    first.cond_where(a);
    let mut second = plain.clone();
    // Câu con mang đúng tên bảng: mọi điều kiện, cột chọn, JOIN của `plain` vẫn trỏ đúng (như đường FTS5 của
    // `search::text_index`). FROM cũ bị thay: một FROM đã thu hẹp bởi chỉ mục chữ chỉ để nhanh, điều kiện "chứa" vẫn
    // nằm trong WHERE.
    second.from_clear().from_subquery(keyed::<R>(keys, tenant), Alias::new(R::TABLE));
    let half = |mut inner: SelectStatement, name: &str| {
        shape(&mut inner);
        let mut outer = Query::select();
        outer.column(Asterisk).from_subquery(inner, Alias::new(name));
        outer
    };
    let mut statement = half(first, "split_a");
    statement.union(UnionType::All, half(second, "split_b"));
    statement
}

// `SELECT "<bảng>".* FROM (SELECT DISTINCT <khoá>) AS split_keys CROSS JOIN "<bảng>" WHERE "<bảng>"."<id>" =
// split_keys.<khoá> [AND <khách>]`.
fn keyed<R: Record>(keys: Keys, tenant: Option<sea_query::Expr>) -> SelectStatement {
    let Keys { table, id, mut statement, key } = keys;
    statement.distinct();
    let mut keyed = Query::select();
    keyed
        .column((Alias::new(table), Asterisk))
        .from_subquery(statement, Alias::new(KEYS))
        .cross_join(Alias::new(table))
        .and_where(
            sea_query::Expr::col((Alias::new(table), Alias::new(id)))
                .equals((Alias::new(KEYS), Alias::new(key))),
        );
    if let Some(tenant) = tenant {
        keyed.and_where(tenant);
    }
    debug_assert_eq!(table, R::TABLE);
    keyed
}

// `SELECT * FROM (<hợp hai nhánh>) AS split ORDER BY <cột…>`: database sắp lại hợp hai nhánh theo đúng collation
// của nó (cột chọn ra mang tên cột của bảng, nên `ORDER BY` gọi tên trần).
pub(super) fn ordered(
    union: SelectStatement,
    columns: &[&'static str],
    direction: sea_query::Order,
) -> SelectStatement {
    let mut outer = Query::select();
    outer.column(Asterisk).from_subquery(union, Alias::new("split"));
    for column in columns {
        outer.order_by(Alias::new(*column), direction.clone());
    }
    outer
}

// Dòng của hai nhánh theo thứ tự trang, mỗi khoá một lần, tối đa `keep` dòng.
pub(super) fn merge<R>(
    mut rows: Vec<R>,
    key_of: &impl Fn(&R) -> Uuid,
    order: Order,
    keep: usize,
) -> Vec<R> {
    rows.sort_by_key(|row| key_of(row));
    if order == Order::Desc {
        rows.reverse();
    }
    rows.dedup_by_key(|row| key_of(row));
    rows.truncate(keep);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gop_hai_nhanh_bo_trung_giu_thu_tu() {
        let ids = |values: &[u128]| values.iter().map(|v| Uuid::from_u128(*v)).collect::<Vec<_>>();
        let rows = ids(&[9, 7, 5, 8, 7, 3]);
        assert_eq!(merge(rows.clone(), &|id| *id, Order::Desc, 4), ids(&[9, 8, 7, 5]));
        assert_eq!(merge(rows, &|id| *id, Order::Asc, 10), ids(&[3, 5, 7, 8, 9]));
    }
}
