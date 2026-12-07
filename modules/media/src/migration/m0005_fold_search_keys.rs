//! Tìm không phân biệt dấu: `media_item.name_key` tính lại bằng `search::fold`; thêm
//! `media_tag.search_key` (nhãn giữ `name_key` chỉ viết thường để chặn trùng — "Anh" và
//! "Ảnh" là hai nhãn khác nhau).

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{Alter, DataStep, Plan, schema};
use autoxide_kernel::unstable::db::SqlQueries as _;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_fold_search_keys"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("media_tag").add_column(schema::text("search_key").default("")),
        );
        // Dùng chính hàm của kernel: đổi cách bỏ dấu về sau thì phải thêm migration tính lại.
        let fold = autoxide_kernel::unstable::search::fold;
        plan.data(Rewrite { table: "media_item", column: "name_key", compute: fold });
        plan.data(Rewrite { table: "media_tag", column: "search_key", compute: fold });
    }

    fn down(&self, plan: &mut Plan) {
        plan.data(Rewrite {
            table: "media_item",
            column: "name_key",
            compute: autoxide_kernel::unstable::search::normalize,
        });
        plan.alter_table(Alter::table("media_tag").drop_column("search_key"));
    }
}

/// Đặt cột `column` của mọi dòng trong `table` thành `compute(name)`.
struct Rewrite {
    table: &'static str,
    column: &'static str,
    compute: fn(&str) -> String,
}

#[autoxide_kernel::async_trait]
impl DataStep for Rewrite {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let Self { table, column, compute } = self;
        // tenant-scope: migration tính lại cột cho mọi dòng của mọi khách.
        let rows =
            db.sql(&format!("SELECT id, name FROM {table}")).all::<(uuid::Uuid, String)>().await?;
        for (id, name) in rows {
            db.sql(&format!("UPDATE {table} SET {column} = :value WHERE id = :id"))
                .bind("value", compute(&name))
                .bind("id", id)
                .execute()
                .await?;
        }
        Ok(())
    }
}
