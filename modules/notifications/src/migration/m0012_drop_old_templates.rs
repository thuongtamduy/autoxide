//! Bỏ câu thay thế cũ của khách (`notifications_templates`, chỉ chỗ điền `{tên}`): mẫu khách tự soạn có bản nháp /
//! xuất bản (`notifications_template_*`) là cách duy nhất đổi nội dung tin. Trước bản 1.0 không giữ đường tương thích.
//!
//! `down` dựng lại bảng đúng hình dạng sau `m0011_template_ids` (cột `id` NOT NULL trên Postgres, nullable trên
//! SQLite như m0011 để lại) để các migration cũ hơn chạy `down` tiếp được; dữ liệu đã xoá thì không quay lại.

use autoxide_kernel::migration::prelude::*;
use sea_orm::DbBackend;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0012_drop_old_templates"
    }
}

const TABLE: &str = "notifications_templates";

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // migration-safety: bước thu hẹp cố ý — câu thay thế cũ đã thay bằng mẫu có nháp / xuất bản, trước 1.0 không
        // giữ tương thích.
        manager.drop_table(Table::drop().table(TABLE).to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // m0011 chỉ đổi cột `id` sang NOT NULL trên Postgres (SQLite không đổi được mà không dựng lại bảng).
        let id = if manager.get_database_backend() == DbBackend::Postgres {
            schema::uuid("id")
        } else {
            schema::uuid_null("id")
        };
        manager
            .create_table(
                Table::create()
                    .table(TABLE)
                    .col(schema::uuid("tenant_id"))
                    .col(schema::string_len("kind", 100))
                    .col(schema::string_len("channel", 16))
                    .col(schema::string_len("locale", 16))
                    .col(schema::string_len("title", 300))
                    .col(schema::text("body"))
                    .col(schema::string_len("short", 500))
                    .col(schema::string_len_null("zns_template_id", 64))
                    .col(schema::uuid_null("updated_by"))
                    .col(schema::timestamp_with_time_zone("updated_at"))
                    .col(id)
                    .primary_key(
                        Index::create().col("tenant_id").col("kind").col("channel").col("locale"),
                    )
                    .to_owned(),
            )
            .await?;
        for (name, columns, unique) in [
            ("notifications_templates_id_key", &["tenant_id", "id"][..], true),
            ("notifications_templates_page", &["tenant_id", "kind", "id"][..], false),
        ] {
            let mut index = Index::create();
            index.name(name).table(Alias::new(TABLE));
            if unique {
                index.unique();
            }
            for column in columns {
                index.col(Alias::new(*column));
            }
            manager.create_index(index.to_owned()).await?;
        }
        Ok(())
    }
}
