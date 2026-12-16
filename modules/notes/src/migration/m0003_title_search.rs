//! `title_folded`: the title passed through `search::fold` (lowercase, no diacritics), written with every title, so
//! the list search `q` gives the same result on SQLite and Postgres (the database's `LOWER` folds only ASCII on
//! SQLite and follows the locale on Postgres). A data step fills it for the notes already stored, trash included.
//! No index: a "contains" search reads the rows the scope and sort index already chose.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::unstable::search::fold;
use uuid::Uuid;

/// Dòng đọc mỗi lượt khi điền `title_folded` cho ghi chú đã có.
const BATCH: i64 = 500;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_title_search"
    }

    // Giá trị mặc định chỉ để thêm được cột NOT NULL vào bảng đã có dòng; bước dữ liệu ghi giá trị thật ngay sau đó, và
    // ghi chú mới luôn ghi cột này.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("notes_note").add_column(schema::string("title_folded").default("")),
        );
        plan.data(FillTitleFolded);
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("notes_note").drop_column("title_folded"));
    }
}

/// Điền `title_folded` (từ `title`) cho mọi ghi chú có sẵn của mọi khách (cột tính trong Rust nên không viết được bằng một câu
/// `UPDATE`), đọc từng lô theo `id` để không nạp cả bảng vào bộ nhớ. Cả migration chạy trong một transaction: bảng
/// bị khoá ghi tới khi xong, mỗi dòng một câu `UPDATE` — chấp nhận ở 0.x (bảng ghi chú nhỏ so với bảng nghiệp vụ).
struct FillTitleFolded;

#[autoxide_kernel::async_trait]
impl DataStep for FillTitleFolded {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let mut after = Uuid::nil();
        loop {
            let rows = db
                .sql("SELECT id, title FROM notes_note WHERE id > :after ORDER BY id LIMIT :batch")
                .bind("after", after)
                .bind("batch", BATCH)
                .all::<(Uuid, String)>()
                .await?;
            let Some((last, _)) = rows.last() else { return Ok(()) };
            after = *last;
            for (id, title) in &rows {
                db.sql("UPDATE notes_note SET title_folded = :folded WHERE id = :id")
                    .bind("folded", fold(title))
                    .bind("id", *id)
                    .execute()
                    .await?;
            }
        }
    }
}
