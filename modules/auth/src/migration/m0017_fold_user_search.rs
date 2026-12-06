//! Tính lại `auth_user.search_text` dạng bỏ dấu (`search::fold`), để "dat" tìm ra "Đạt"
//! như nhau trên SQLite và Postgres.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataStep, Plan};
use autoxide_kernel::unstable::db::SqlQueries as _;
use uuid::Uuid;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0017_fold_user_search"
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(Rewrite(folded));
    }

    fn down(&self, plan: &mut Plan) {
        // Về cách của m0016: chỉ viết thường.
        plan.data(Rewrite(super::m0016_add_user_search::search_text));
    }
}

/// Dùng chính hàm của kernel: đổi cách bỏ dấu về sau thì phải thêm migration tính
/// lại như migration này (xem `autoxide_kernel::unstable::search`).
fn folded(email: &str, name: &str) -> String {
    autoxide_kernel::unstable::search::fold(&format!("{email} {name}"))
}

/// Tính lại `auth_user.search_text` của mọi dòng bằng hàm cho trước, từng dòng.
pub(super) struct Rewrite(pub(super) fn(&str, &str) -> String);

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for Rewrite {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: migration tính lại cột suy ra cho mọi dòng, chưa có `tenant_id` ở thời migration này.
        let rows =
            db.sql("SELECT id, email, name FROM auth_user").all::<(Uuid, String, String)>().await?;
        for (id, email, name) in rows {
            db.sql("UPDATE auth_user SET search_text = :search_text WHERE id = :id")
                .bind("search_text", (self.0)(&email, &name))
                .bind("id", id)
                .execute()
                .await?;
        }
        Ok(())
    }
}
