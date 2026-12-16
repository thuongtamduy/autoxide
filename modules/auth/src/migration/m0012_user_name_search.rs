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

/// Điền `name_folded` (từ `name`) cho mọi người dùng có sẵn của mọi khách (cột tính trong Rust nên không viết được bằng một câu
/// `UPDATE`), đọc từng lô theo `id` để không nạp cả bảng vào bộ nhớ. Cả migration chạy trong một transaction: bảng
/// bị khoá ghi tới khi xong, mỗi dòng một câu `UPDATE` — chấp nhận ở 0.x (bảng người dùng nhỏ so với bảng nghiệp vụ).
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
            for (id, name) in &rows {
                db.sql("UPDATE auth_user SET name_folded = :folded WHERE id = :id")
                    .bind("folded", fold(name))
                    .bind("id", *id)
                    .execute()
                    .await?;
            }
        }
    }
}
