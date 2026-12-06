//! Cột `uid` (UUIDv7) của `comments_targets`, để liệt kê đích theo trang bằng cursor như mọi danh
//! sách (khoá chính (`target_type`, `target_id`) là hai chuỗi; `fetch_page` cần một UUID duy nhất) —
//! đề bài giao diện B8. Dòng có sẵn được cấp ID ở đây, sinh trong ứng dụng; dòng mới nhận ID
//! khi tạo. Cột để nullable vì SQLite không thêm được cột `NOT NULL` không có mặc định; index duy
//! nhất giữ không trùng.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{Alter, DataStep, Index, Plan, schema};
use autoxide_kernel::unstable::db::SqlQueries as _;

pub(crate) struct Migration;

const TABLE: &str = "comments_targets";
const INDEX: &str = "comments_targets_uid_key";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_target_ids"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("uid")));
        plan.data(FillUids);
        plan.create_index(Index::unique(INDEX).on(TABLE, ["uid"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, TABLE);
        plan.alter_table(Alter::table(TABLE).drop_column("uid"));
    }
}

/// Mỗi đối tượng đã có một UUIDv7 riêng.
struct FillUids;

#[autoxide_kernel::async_trait]
impl DataStep for FillUids {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: migration điền cột mới cho mọi dòng của mọi khách.
        let rows = db
            .sql("SELECT target_type, target_id FROM comments_targets")
            .all::<(String, String)>()
            .await?;
        for (kind, id) in rows {
            db.sql(
                "UPDATE comments_targets SET uid = :uid WHERE target_type = :kind AND target_id = :id",
            )
            .bind("uid", uuid::Uuid::now_v7())
            .bind("kind", kind)
            .bind("id", id)
            .execute()
            .await?;
        }
        Ok(())
    }
}
