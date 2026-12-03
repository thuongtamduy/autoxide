//! Hộp thư có lý do nhận và trạng thái xong / lưu (bước 52 mục 4). Bộ lọc đã lưu dùng saved view của kernel.
//!
//! - `notifications_messages.reason`, `notifications_inbox.reason`: lý do nhận (`api::Reason`). Dòng có sẵn được
//!   điền theo nhóm của loại tin: `security` → `security`, `marketing` → `subscribed`, còn lại `activity`.
//! - `notifications_inbox.done` / `done_at` / `saved`: trạng thái của người nhận. Index (`tenant_id`, `user_id`,
//!   `done`, `id`) và (`tenant_id`, `user_id`, `saved`, `id`) khớp đúng bộ lọc + thứ tự của danh sách; index
//!   (`done_at`) cho job dọn tin xong quét cả database (`…_sweep_idx`).
//!
//! Chỉ thêm cột (có mặc định) và index: bản đang chạy không đọc cột mới nên không bị phá.

use autoxide_kernel::migration::prelude::sea_orm::{ConnectionTrait, Statement};
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0013_inbox_states"
    }
}

const INBOX: &str = "notifications_inbox";
const MESSAGES: &str = "notifications_messages";

/// `(bảng, tên index, cột)` thêm vào bảng có sẵn.
const INDEXES: [(&str, &str, &[&str]); 3] = [
    (INBOX, "notifications_inbox_done_page_idx", &["tenant_id", "user_id", "done", "id"]),
    (INBOX, "notifications_inbox_saved_page_idx", &["tenant_id", "user_id", "saved", "id"]),
    (INBOX, "notifications_inbox_done_sweep_idx", &["done_at"]),
];

async fn execute(manager: &SchemaManager<'_>, sql: &str) -> Result<(), DbErr> {
    let connection = manager.get_connection();
    let backend = connection.get_database_backend();
    connection.execute_raw(Statement::from_string(backend, sql.to_owned())).await?;
    Ok(())
}

async fn add(
    manager: &SchemaManager<'_>,
    table: &str,
    column: schema::Column,
) -> Result<(), DbErr> {
    // SQLite chỉ thêm được một cột mỗi câu `ALTER TABLE`.
    manager.alter_table(Table::alter().table(Alias::new(table)).add_column(column).to_owned()).await
}

async fn index(
    manager: &SchemaManager<'_>,
    table: &str,
    name: &str,
    columns: &[&str],
) -> Result<(), DbErr> {
    let mut index = Index::create();
    index.name(name).table(Alias::new(table));
    for column in columns {
        index.col(Alias::new(*column));
    }
    manager.create_index(index.to_owned()).await
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in [MESSAGES, INBOX] {
            add(manager, table, schema::string_len("reason", 32).default("activity").to_owned())
                .await?;
            // Câu UPDATE thường, chạy như nhau trên SQLite và Postgres.
            execute(
                manager,
                &format!(
                    "UPDATE {table} SET reason = CASE category WHEN 'security' THEN 'security' \
                     WHEN 'marketing' THEN 'subscribed' ELSE 'activity' END"
                ),
            )
            .await?;
        }
        add(manager, INBOX, schema::boolean("done").default(false).to_owned()).await?;
        add(manager, INBOX, schema::timestamp_with_time_zone_null("done_at").to_owned()).await?;
        add(manager, INBOX, schema::boolean("saved").default(false).to_owned()).await?;
        for (table, name, columns) in INDEXES {
            index(manager, table, name, columns).await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // SQLite không bỏ được cột còn nằm trong index: bỏ index trước.
        for (table, name, _) in INDEXES {
            manager
                .drop_index(Index::drop().name(name).table(Alias::new(table)).to_owned())
                .await?;
        }
        for (table, column) in [
            (INBOX, "saved"),
            (INBOX, "done_at"),
            (INBOX, "done"),
            (INBOX, "reason"),
            (MESSAGES, "reason"),
        ] {
            manager
                .alter_table(Table::alter().table(Alias::new(table)).drop_column(column).to_owned())
                .await?;
        }
        Ok(())
    }
}
