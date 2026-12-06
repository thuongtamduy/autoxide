//! Cột `search_key` của `content_redirects` (đề bài giao diện W-059): `q` của danh sách chuyển
//! hướng tìm trong đường dẫn cũ và địa chỉ đích, bỏ dấu, viết thường — như nhau trên SQLite và
//! Postgres (`autoxide_kernel::unstable::search`). Dòng có sẵn được tính lại ngay trong migration.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{Alter, DataStep, Plan, schema};
use autoxide_kernel::unstable::db::SqlQueries as _;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_redirect_search"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("content_redirects").add_column(schema::text("search_key").default("")),
        );
        plan.data(FillSearchKeys);
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_redirects").drop_column("search_key"));
    }
}

/// Tính `search_key` cho mọi chuyển hướng đã có.
struct FillSearchKeys;

#[autoxide_kernel::async_trait]
impl DataStep for FillSearchKeys {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: migration điền cột mới cho mọi dòng của mọi khách.
        let rows = db
            .sql("SELECT id, from_path, to_url FROM content_redirects")
            .all::<(uuid::Uuid, String, Option<String>)>()
            .await?;
        for (id, from, to) in rows {
            // Cùng hàm với service: đổi cách tính thì thêm migration tính lại.
            let key = crate::publishing::redirects::search_key(&from, to.as_deref());
            db.sql("UPDATE content_redirects SET search_key = :key WHERE id = :id")
                .bind("key", key)
                .bind("id", id)
                .execute()
                .await?;
        }
        Ok(())
    }
}
