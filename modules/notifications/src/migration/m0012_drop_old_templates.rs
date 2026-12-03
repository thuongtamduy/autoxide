//! Bỏ câu thay thế cũ của khách (`notifications_templates`, chỉ chỗ điền `{tên}`): mẫu khách tự soạn có bản nháp /
//! xuất bản (`notifications_template_*`) là cách duy nhất đổi nội dung tin. Trước bản 1.0 không giữ đường tương thích.
//!
//! `down` dựng lại bảng đúng hình dạng sau `m0011_template_ids` (cột `id` NOT NULL trên Postgres, nullable trên
//! SQLite như m0011 để lại) để các migration cũ hơn chạy `down` tiếp được; dữ liệu đã xoá thì không quay lại.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

const TABLE: &str = "notifications_templates";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_drop_old_templates"
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: bước thu hẹp cố ý — câu thay thế cũ đã thay bằng mẫu có nháp / xuất bản, trước 1.0 không
        // giữ tương thích.
        plan.drop_table(TABLE);
    }

    fn down(&self, plan: &mut Plan) {
        // m0011 chỉ đổi cột `id` sang NOT NULL trên Postgres (SQLite không đổi được mà không dựng lại bảng).
        let id = if plan.backend() == autoxide_kernel::config::DatabaseBackend::Postgres {
            schema::uuid("id")
        } else {
            schema::uuid_null("id")
        };
        plan.create_table(
            Table::new(TABLE)
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 100))
                .column(schema::string_len("channel", 16))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("title", 300))
                .column(schema::text("body"))
                .column(schema::string_len("short", 500))
                .column(schema::string_len_null("zns_template_id", 64))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .column(id)
                .primary_key(["tenant_id", "kind", "channel", "locale"]),
        );
        for (name, columns, unique) in [
            ("notifications_templates_id_key", &["tenant_id", "id"][..], true),
            ("notifications_templates_page", &["tenant_id", "kind", "id"][..], false),
        ] {
            plan.create_index(
                (if unique { Index::unique(name) } else { Index::new(name) }).on(TABLE, columns),
            );
        }
    }
}
