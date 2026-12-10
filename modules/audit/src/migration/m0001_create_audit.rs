//! The one migration of module `audit`: its tables in their current shape and the empty head of the default
//! tenant's hash chain.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

const MODULE: &str = "audit";

/// Helper tables the kernel defines and this module owns.
const HELPERS: &[HelperTable] = &[HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_audit"
    }

    fn up(&self, plan: &mut Plan) {
        create_tables(plan);
        helper_tables(plan, MODULE, HELPERS);
        plan.data(SeedHead);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, MODULE, HELPERS);
        for table in ["audit_forgotten", "audit_entry", "audit_chain"] {
            plan.drop_table(table);
        }
    }
}

fn create_tables(plan: &mut Plan) {
    plan.create_table(
        Table::new("audit_chain")
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("name", 32))
            .column(schema::big_integer("sequence"))
            .column(schema::string_len("hash", 64))
            .column(schema::big_integer_null("v2_from"))
            .column(schema::uuid_null("key_id"))
            .column(schema::string_len_null("mac", 64))
            // Mốc neo của đoạn đầu chuỗi đã xoá theo thời hạn lưu: số thứ tự và mã băm của dòng cuối đã xoá (trống: chưa
            // xoá dòng nào). Nằm trong chữ ký đầu chuỗi; kiểm chuỗi bắt đầu từ đây.
            .column(schema::big_integer_null("pruned_to"))
            .column(schema::string_len_null("pruned_hash", 64))
            .primary_key(["tenant_id", "name"]),
    );
    plan.create_table(
        Table::new("audit_entry")
            .column(schema::uuid("tenant_id"))
            // Chính ID của event (UUIDv7, sinh lúc xảy ra): sắp theo ID là sắp
            // theo thời gian, và event giao lại không tạo dòng trùng.
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("module", 64))
            .column(schema::string_len("action", 128))
            .column(schema::uuid_null("actor_user_id"))
            .column(schema::uuid_null("actor_api_key_id"))
            .column(schema::string_len_null("subject", 200))
            // JSON dạng chữ (chạy giống nhau trên hai database).
            .column(schema::text_null("before"))
            .column(schema::text_null("after"))
            .column(schema::text_null("details"))
            .column(schema::timestamp_with_time_zone("occurred_at"))
            .column(schema::timestamp_with_time_zone("recorded_at"))
            .column(schema::string_len_null("actor_kind", 16))
            .column(schema::big_integer_null("sequence"))
            .column(schema::string_len_null("payload_hash", 64))
            .column(schema::string_len_null("chain_hash", 64))
            .column(schema::uuid_null("chain_key_id"))
            // Nút của bản ghi lúc ghi event (không thuộc nút nào: nút gốc của khách) — mọi đường ghi đều có.
            .column(schema::uuid("org_id")),
    );
    plan.create_index(
        Index::new("audit_entry_action_idx").on("audit_entry", ["tenant_id", "action", "id"]),
    );
    plan.create_index(
        Index::new("audit_entry_actor_idx").on("audit_entry", ["tenant_id", "actor_user_id", "id"]),
    );
    plan.create_index(
        Index::new("audit_entry_actor_kind_idx")
            .on("audit_entry", ["tenant_id", "actor_kind", "id"]),
    );
    plan.create_index(
        Index::new("audit_entry_module_idx").on("audit_entry", ["tenant_id", "module", "id"]),
    );
    // Lọc theo khoảng thời gian (`from` / `to`): tìm khoảng bằng index rồi sắp theo id.
    plan.create_index(
        Index::new("audit_entry_occurred_idx")
            .on("audit_entry", ["tenant_id", "occurred_at", "id"]),
    );
    plan.create_index(
        Index::new("audit_entry_org_idx").on("audit_entry", ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::unique("audit_entry_sequence_idx").on("audit_entry", ["tenant_id", "sequence"]),
    );
    plan.create_index(
        Index::new("audit_entry_subject_idx").on("audit_entry", ["tenant_id", "subject", "id"]),
    );
    // Bộ ghi tra "tài khoản này đã bị xoá chưa" (`subject` + `action = auth.user_deleted`) với mỗi event về một tài
    // khoản: index khớp đủ ba cột nên câu tra đọc đúng dòng cần, không đi qua mọi dòng của tài khoản.
    plan.create_index(
        Index::new("audit_entry_subject_action_idx")
            .on("audit_entry", ["tenant_id", "subject", "action"]),
    );
    plan.create_index(
        Index::new("audit_entry_tenant_list_idx").on("audit_entry", ["tenant_id", "id"]),
    );
    // Bằng chứng tài khoản đã bị xoá (`crate::entity::ForgottenSubject`): không bị dọn theo thời hạn lưu.
    plan.create_table(
        Table::new("audit_forgotten")
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("subject", 200))
            .column(schema::uuid("key_id"))
            .column(schema::string_len("mac", 64))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "subject"]),
    );
}

/// The empty head of the hash chain of the default tenant (sequence 0); the data upgrade `u0001_sign_chain_heads`
/// signs it right after. A tenant created later gets its head when it is created (`HeadSeed`).
struct SeedHead;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for SeedHead {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        db.sql(
            "INSERT INTO audit_chain (tenant_id, name, sequence, hash) \
             VALUES (:tenant_id, :name, 0, '')",
        )
        .bind("tenant_id", DEFAULT_TENANT.as_uuid())
        .bind("name", crate::chain::HEAD.to_owned())
        .execute()
        .await?;
        Ok(())
    }
}
