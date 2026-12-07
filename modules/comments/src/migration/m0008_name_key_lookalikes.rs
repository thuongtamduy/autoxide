//! Tính lại `comments_profiles.name_key` theo `text::name_key`: chữ Kirin / Hy Lạp trông như
//! chữ Latin thành chữ Latin, để tên giả chữ Latin không chiếm được tên người khác.
//!
//! Hai hồ sơ có sẵn mà nay ra cùng khoá (hiếm: một người đã giả tên người kia) thì hồ sơ đến sau
//! giữ khoá cũ — migration không đổi tên của ai; lần tới người đó đổi tên thì bị kiểm như mới.

use std::collections::HashSet;

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataStep, Plan};
use autoxide_kernel::unstable::db::SqlQueries as _;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_name_key_lookalikes"
    }

    fn up(&self, plan: &mut Plan) {
        // Dùng chính hàm của module: đổi cách tính khoá về sau thì phải thêm migration tính lại
        // như migration này.
        plan.data(Rewrite(crate::text::name_key));
    }

    fn down(&self, plan: &mut Plan) {
        // Về cách của m0001: `words_key`.
        plan.data(Rewrite(crate::text::words_key));
    }
}

/// Tính lại `name_key` của mọi hồ sơ bằng hàm đã cho.
struct Rewrite(fn(&str) -> String);

#[autoxide_kernel::async_trait]
impl DataStep for Rewrite {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let compute = self.0;
        // Theo thứ tự tạo: hồ sơ đến trước giữ tên khi hai hồ sơ ra cùng khoá.
        // tenant-scope: migration tính lại khoá cho mọi dòng của mọi khách.
        let rows = db
            .sql(
                "SELECT user_id, display_name, name_key FROM comments_profiles \
                 ORDER BY created_at ASC, user_id ASC",
            )
            .all::<(uuid::Uuid, String, String)>()
            .await?;
        let profiles: Vec<(uuid::Uuid, String, String)> =
            rows.into_iter().map(|(user_id, name, key)| (user_id, compute(&name), key)).collect();
        // Một hồ sơ chỉ nhận khoá mới khi khoá đó chưa ai giữ — kể cả khoá hiện tại của mọi hồ sơ
        // khác. Như vậy không `UPDATE` nào chạm index unique (trên Postgres, một lệnh lỗi làm hỏng
        // cả transaction của migration), không cần thứ tự đổi hay khoá tạm.
        let mut taken: HashSet<String> =
            profiles.iter().map(|(_, _, current)| current.clone()).collect();
        for (user_id, wanted, current) in profiles {
            if wanted != current && taken.insert(wanted.clone()) {
                db.sql("UPDATE comments_profiles SET name_key = :key WHERE user_id = :user_id")
                    .bind("key", wanted)
                    .bind("user_id", user_id)
                    .execute()
                    .await?;
            }
        }
        Ok(())
    }
}
