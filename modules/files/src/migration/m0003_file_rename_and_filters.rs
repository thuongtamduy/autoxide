//! Renaming and filtering of the file list: `updated_at` (the version of the file, for `ETag`), `search_text` (search
//! by name) and the indexes of the list filters. Each index is `(tenant, [owner,] filter column, id)`: the filter
//! comes first and `id` (the page order) last, so an exact filter pages by index. A media-type prefix (`image/`) or a
//! date range is a range scan on the filter column, so its pages are not in `id` order inside the index: the database
//! sorts what the range finds. Not measured on a large table.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::unstable::search::{create_text_index, drop_text_index, word_key};
use uuid::Uuid;

/// Dòng đọc mỗi lượt khi tính `search_text` cho file đã có.
const BATCH: i64 = 500;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_file_rename_and_filters"
    }

    // Mỗi cột một câu `ALTER` (SQLite chỉ nhận một thay đổi mỗi câu). Giá trị mặc định chỉ để thêm được cột NOT NULL
    // vào bảng đã có dòng; bước dữ liệu ghi giá trị thật cho mọi dòng ngay sau đó, và file mới luôn ghi cả hai cột.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_file").add_column(
            schema::timestamp_with_time_zone("updated_at").default("1970-01-01T00:00:00+00:00"),
        ));
        plan.alter_table(
            Alter::table("files_file").add_column(schema::string("search_text").default("")),
        );
        plan.data(FillFileVersions);
        // Tìm theo tên: chỉ mục "chứa" của kernel (dòng đã có được đưa vào chỉ mục lúc tạo).
        create_text_index(plan, "files_file", "search_text");
        // Mỗi bộ lọc một chỉ mục có và không có `owner_id` (người thường luôn lọc theo chủ; người quản lý thì không):
        // lọc, rồi `id` (thứ tự trang). `scan_status` toàn khách đã có `files_file_scan_idx`.
        for (name, columns) in INDEXES {
            plan.create_index(Index::new(*name).on("files_file", *columns).live_only());
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (name, _) in INDEXES {
            plan.drop_index(*name, "files_file");
        }
        drop_text_index(plan, "files_file", "search_text");
        plan.alter_table(Alter::table("files_file").drop_column("search_text"));
        plan.alter_table(Alter::table("files_file").drop_column("updated_at"));
    }
}

const INDEXES: &[(&str, &[&str])] = &[
    ("files_file_type_idx", &["tenant_id", "content_type", "id"]),
    ("files_file_owner_type_idx", &["tenant_id", "owner_id", "content_type", "id"]),
    ("files_file_owner_scan_idx", &["tenant_id", "owner_id", "scan_status", "id"]),
    ("files_file_created_idx", &["tenant_id", "created_at", "id"]),
    ("files_file_owner_created_idx", &["tenant_id", "owner_id", "created_at", "id"]),
];

/// Điền `search_text` (từ `name`) và `updated_at` (= `created_at`) cho file có sẵn (kể cả trong thùng rác), từng lô theo
/// `id`: bảng lớn không bị một câu `UPDATE` giữ lâu.
struct FillFileVersions;

#[autoxide_kernel::async_trait]
impl DataStep for FillFileVersions {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let mut after = Uuid::nil();
        loop {
            let rows = db
                .sql("SELECT id, name FROM files_file WHERE id > :after ORDER BY id LIMIT :batch")
                .bind("after", after)
                .bind("batch", BATCH)
                .all::<(Uuid, String)>()
                .await?;
            let Some((last, _)) = rows.last() else { return Ok(()) };
            after = *last;
            for (id, name) in &rows {
                db.sql("UPDATE files_file SET search_text = :text, updated_at = created_at WHERE id = :id")
                    .bind("text", word_key(name))
                    .bind("id", *id)
                    .execute()
                    .await?;
            }
        }
    }
}
