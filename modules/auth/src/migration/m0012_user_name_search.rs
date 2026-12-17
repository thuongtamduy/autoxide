//! `auth_user.name_folded`: the name passed through `search::fold` (lowercase, no diacritics), written with every name,
//! so the search by name alone (callers without `auth.read_personal`, who must not search by email) gives the same
//! result on SQLite and Postgres (the database's `LOWER` folds only ASCII on SQLite and follows the locale on
//! Postgres). A data step fills it for the users already stored. No index: a "contains" search reads the rows the other
//! filters left.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::unstable::search::fold;
use uuid::Uuid;

/// Dòng đọc mỗi lượt khi điền `name_folded` cho người dùng đã có.
const BATCH: i64 = 500;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_user_name_search"
    }

    // Giá trị mặc định chỉ để thêm được cột NOT NULL vào bảng đã có dòng; bước dữ liệu ghi giá trị thật ngay sau đó, và
    // mọi chỗ ghi `name` ghi luôn cột này.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_user").add_column(schema::string("name_folded").default("")),
        );
        plan.data(FillNameFolded);
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_user").drop_column("name_folded"));
    }
}

/// Điền `name_folded` (từ `name`) cho mọi người dùng có sẵn của mọi khách (cột tính trong Rust nên không viết được bằng
/// một câu `UPDATE` thuần SQL), đọc từng lô theo `id` để không nạp cả bảng vào bộ nhớ, và ghi MỖI LÔ bằng một câu
/// `UPDATE … SET name_folded = CASE id WHEN … END WHERE id IN (…)` — không một câu mỗi dòng: bảng trăm nghìn người
/// dùng là vài trăm câu thay vì trăm nghìn lượt đi về database. Cú pháp `CASE` / `IN` chuẩn SQL, chạy như nhau trên
/// SQLite và Postgres; 500 dòng là 1500 tham số, dưới trần của cả hai (SQLite 32766, Postgres 65535). Cả migration
/// chạy trong một transaction: bảng bị khoá ghi tới khi xong.
struct FillNameFolded;

#[autoxide_kernel::async_trait]
impl DataStep for FillNameFolded {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let mut after = Uuid::nil();
        loop {
            let rows = db
                .sql("SELECT id, name FROM auth_user WHERE id > :after ORDER BY id LIMIT :batch")
                .bind("after", after)
                .bind("batch", BATCH)
                .all::<(Uuid, String)>()
                .await?;
            let Some((last, _)) = rows.last() else { return Ok(()) };
            after = *last;
            let (sql, binds) = batch_update(&rows);
            let mut update = db.sql(&sql);
            for (name, value) in binds {
                update = match value {
                    Bound::Id(id) => update.bind(&name, id),
                    Bound::Text(text) => update.bind(&name, text),
                };
            }
            update.execute().await?;
        }
    }
}

/// Giá trị gắn vào câu lệnh của một lô.
enum Bound {
    Id(Uuid),
    Text(String),
}

/// Câu `UPDATE` cho một lô `rows` (id, tên) và các tham số của nó (`:i<n>` id, `:f<n>` tên đã fold).
fn batch_update(rows: &[(Uuid, String)]) -> (String, Vec<(String, Bound)>) {
    let mut cases = String::new();
    let mut ids = Vec::with_capacity(rows.len());
    let mut binds = Vec::with_capacity(rows.len() * 2);
    for (index, (id, name)) in rows.iter().enumerate() {
        cases.push_str(&format!(" WHEN :i{index} THEN :f{index}"));
        ids.push(format!(":i{index}"));
        binds.push((format!("i{index}"), Bound::Id(*id)));
        binds.push((format!("f{index}"), Bound::Text(fold(name))));
    }
    let sql = format!(
        "UPDATE auth_user SET name_folded = CASE id{cases} END WHERE id IN ({})",
        ids.join(", ")
    );
    (sql, binds)
}
