//! Mọi bảng của module `content`. Mọi bảng tên `content_…`; ID là UUIDv7 sinh
//! trong ứng dụng; JSON lưu dạng chữ. Không foreign key, kể cả trong module: service xoá
//! dòng con cùng transaction, nên hai database xử như nhau.
//!
//! "Không có cha" lưu là UUID toàn số 0 trong cột `parent_key`, không `NULL`: unique index
//! coi hai `NULL` là khác nhau (cả SQLite lẫn Postgres), nên hai trang gốc cùng slug sẽ lọt.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

/// Các trường nội dung và SEO, có ở cả bản nháp lẫn bản công khai.
fn content_columns(table: autoxide_kernel::migration::Table) -> autoxide_kernel::migration::Table {
    table
        .column(schema::string_len("title", 300))
        .column(schema::string_len("slug", 100))
        .column(schema::text("excerpt"))
        .column(schema::text("body"))
        .column(schema::integer("body_schema_version"))
        .column(schema::text("plain_text"))
        // `search::fold` của tiêu đề, tóm tắt và văn bản thuần: để tìm không phân biệt dấu.
        .column(schema::text("search_key"))
        .column(schema::integer("word_count"))
        .column(schema::integer("reading_time_minutes"))
        .column(schema::uuid_null("featured_media_id"))
        .column(schema::text("featured_media_alt"))
        .column(schema::string_len("meta_title", 300))
        .column(schema::text("meta_description"))
        .column(schema::uuid_null("og_media_id"))
        .column(schema::text("canonical_url"))
        .column(schema::boolean("noindex"))
}

fn index(
    plan: &mut Plan,
    table: &'static str,
    name: &'static str,
    columns: &[&'static str],
    unique: bool,
) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_content"
    }

    fn up(&self, plan: &mut Plan) {
        // Bản nháp làm việc: luôn có, một dòng mỗi mục (mỗi bản dịch là một mục).
        let mut entries = autoxide_kernel::migration::Table::new("content_entries")
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("kind", 8))
            .column(schema::string_len("locale", 35))
            .column(schema::uuid("translation_group_id"))
            .column(schema::uuid_null("parent_id"))
            .column(schema::uuid("parent_key"))
            .column(schema::string_len("status", 16))
            .column(schema::boolean("has_unpublished_changes"));
        entries = content_columns(entries);
        entries = entries
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            // Lúc tạo revision gần nhất: sửa cách đó quá 10 phút thì tự lưu một revision.
            .column(schema::timestamp_with_time_zone("revised_at"));
        plan.create_table(entries);
        index(
            plan,
            "content_entries",
            "content_entries_translation_unique",
            &["translation_group_id", "locale"],
            true,
        );
        index(
            plan,
            "content_entries",
            "content_entries_slug_unique",
            &["locale", "kind", "parent_key", "slug"],
            true,
        );
        index(
            plan,
            "content_entries",
            "content_entries_list_idx",
            &["kind", "locale", "id"],
            false,
        );
        index(plan, "content_entries", "content_entries_parent_idx", &["parent_key", "id"], false);
        index(plan, "content_entries", "content_entries_status_idx", &["status", "id"], false);
        index(plan, "content_entries", "content_entries_updated_idx", &["updated_at", "id"], false);
        index(plan, "content_entries", "content_entries_created_by_idx", &["created_by"], false);
        // Bản công khai: chỉ có khi mục đang công khai.
        let mut published = autoxide_kernel::migration::Table::new("content_published")
            .column(schema::uuid("entry_id").primary_key())
            .column(schema::string_len("kind", 8))
            .column(schema::string_len("locale", 35))
            .column(schema::uuid("translation_group_id"))
            .column(schema::uuid_null("parent_id"))
            .column(schema::uuid("revision_id"))
            .column(schema::text("path"));
        published = content_columns(published);
        published = published
            .column(schema::timestamp_with_time_zone("published_at"))
            .column(schema::timestamp_with_time_zone("first_published_at"))
            .column(schema::timestamp_with_time_zone("content_modified_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(published);
        index(
            plan,
            "content_published",
            "content_published_path_unique",
            &["locale", "path"],
            true,
        );
        index(
            plan,
            "content_published",
            "content_published_list_idx",
            &["locale", "kind", "published_at", "entry_id"],
            false,
        );
        index(
            plan,
            "content_published",
            "content_published_modified_idx",
            &["content_modified_at", "entry_id"],
            false,
        );
        index(
            plan,
            "content_published",
            "content_published_group_idx",
            &["translation_group_id"],
            false,
        );
        index(plan, "content_published", "content_published_parent_idx", &["parent_id"], false);
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_revisions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("entry_id"))
                .column(schema::text("snapshot"))
                .column(schema::string_len("reason", 16))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "content_revisions",
            "content_revisions_entry_idx",
            &["entry_id", "created_at", "id"],
            false,
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_schedules")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("entry_id"))
                .column(schema::string_len("action", 16))
                .column(schema::uuid_null("revision_id"))
                .column(schema::timestamp_with_time_zone("run_at"))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("error_code", 64))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "content_schedules", "content_schedules_due_idx", &["status", "run_at"], false);
        index(
            plan,
            "content_schedules",
            "content_schedules_entry_idx",
            &["entry_id", "status"],
            false,
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_redirects")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("locale", 35))
                .column(schema::text("from_path"))
                .column(schema::uuid_null("to_entry_id"))
                .column(schema::text_null("to_url"))
                .column(schema::integer("status_code"))
                .column(schema::string_len("source", 16))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "content_redirects",
            "content_redirects_path_unique",
            &["locale", "from_path"],
            true,
        );
        index(plan, "content_redirects", "content_redirects_target_idx", &["to_entry_id"], false);
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_tree_locks")
                .column(schema::string_len("locale", 35).primary_key())
                .column(schema::big_integer("version")),
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_terms")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("taxonomy", 16))
                .column(schema::uuid_null("parent_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_term_translations")
                .column(schema::uuid("term_id"))
                .column(schema::string_len("locale", 35))
                .column(schema::string_len("taxonomy", 16))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("slug", 100))
                .column(schema::text("description"))
                .column(schema::string_len("meta_title", 300))
                .column(schema::text("meta_description"))
                .primary_key(["term_id", "locale"]),
        );
        index(
            plan,
            "content_term_translations",
            "content_term_slug_unique",
            &["taxonomy", "locale", "slug"],
            true,
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_entry_terms")
                .column(schema::uuid("entry_id"))
                .column(schema::uuid("term_id"))
                .column(schema::integer("sort_order"))
                .primary_key(["entry_id", "term_id"]),
        );
        index(
            plan,
            "content_entry_terms",
            "content_entry_terms_term_idx",
            &["term_id", "entry_id"],
            false,
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_authors")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid_null("user_id"))
                .column(schema::string_len("display_name", 200))
                .column(schema::string_len("slug", 100))
                .column(schema::text("bio"))
                .column(schema::uuid_null("avatar_media_id"))
                .column(schema::text("website_url"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "content_authors", "content_authors_slug_unique", &["slug"], true);
        index(plan, "content_authors", "content_authors_user_idx", &["user_id"], false);
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_entry_authors")
                .column(schema::uuid("entry_id"))
                .column(schema::uuid("author_id"))
                .column(schema::integer("sort_order"))
                .primary_key(["entry_id", "author_id"]),
        );
        index(
            plan,
            "content_entry_authors",
            "content_entry_authors_author_idx",
            &["author_id", "entry_id"],
            false,
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_menus")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("key", 64))
                .column(schema::string_len("locale", 35))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "content_menus", "content_menus_unique", &["key", "locale"], true);
        plan.create_table(
            autoxide_kernel::migration::Table::new("content_menu_items")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("menu_id"))
                .column(schema::uuid_null("parent_id"))
                .column(schema::integer("sort_order"))
                .column(schema::string_len("label", 200))
                .column(schema::uuid_null("target_entry_id"))
                .column(schema::uuid_null("target_term_id"))
                .column(schema::text_null("target_url")),
        );
        index(
            plan,
            "content_menu_items",
            "content_menu_items_menu_idx",
            &["menu_id", "sort_order"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "content_menu_items",
            "content_menus",
            "content_entry_authors",
            "content_authors",
            "content_entry_terms",
            "content_term_translations",
            "content_terms",
            "content_tree_locks",
            "content_redirects",
            "content_schedules",
            "content_revisions",
            "content_published",
            "content_entries",
        ] {
            plan.drop_table(table);
        }
    }
}
