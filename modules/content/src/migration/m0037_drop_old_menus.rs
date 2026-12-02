//! Bỏ menu cũ của `content` (bước 17): menu của website là việc của module `menus`. Trước bản 1.0 không giữ đường
//! tương thích, nên bảng `content_menus` và `content_menu_items` bị xoá cùng endpoint của chúng.
//!
//! `down` dựng lại hai bảng đúng hình dạng sau `m0035_list_indexes` (cột `tenant_id`, index theo khách) để các
//! migration cũ hơn chạy `down` tiếp được; dữ liệu đã xoá thì không quay lại.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0037_drop_old_menus"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // migration-safety: bước thu hẹp cố ý — menu cũ đã thay bằng module `menus`, trước 1.0 không giữ tương thích.
        manager.drop_table(Table::drop().table("content_menu_items").to_owned()).await?;
        // migration-safety: như trên.
        manager.drop_table(Table::drop().table("content_menus").to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("content_menus")
                    .col(schema::uuid("tenant_id"))
                    .col(schema::pk_uuid("id"))
                    .col(schema::string_len("key", 64))
                    .col(schema::string_len("locale", 35))
                    .col(schema::timestamp_with_time_zone("created_at"))
                    .col(schema::timestamp_with_time_zone("updated_at"))
                    .to_owned(),
            )
            .await?;
        index(
            manager,
            "content_menus",
            "content_menus_unique",
            &["tenant_id", "key", "locale"],
            true,
        )
        .await?;
        index(
            manager,
            "content_menus",
            "content_menus_page_idx",
            &["tenant_id", "key", "id"],
            false,
        )
        .await?;
        manager
            .create_table(
                Table::create()
                    .table("content_menu_items")
                    .col(schema::uuid("tenant_id"))
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("menu_id"))
                    .col(schema::uuid_null("parent_id"))
                    .col(schema::integer("sort_order"))
                    .col(schema::string_len("label", 200))
                    .col(schema::uuid_null("target_entry_id"))
                    .col(schema::uuid_null("target_term_id"))
                    .col(schema::text_null("target_url"))
                    .to_owned(),
            )
            .await?;
        index(
            manager,
            "content_menu_items",
            "content_menu_items_menu_idx",
            &["tenant_id", "menu_id", "sort_order"],
            false,
        )
        .await
    }
}

async fn index(
    manager: &SchemaManager<'_>,
    table: &str,
    name: &str,
    columns: &[&str],
    unique: bool,
) -> Result<(), DbErr> {
    let mut index = Index::create();
    index.name(name).table(Alias::new(table));
    for column in columns {
        index.col(Alias::new(*column));
    }
    if unique {
        index.unique();
    }
    manager.create_index(index.to_owned()).await
}
