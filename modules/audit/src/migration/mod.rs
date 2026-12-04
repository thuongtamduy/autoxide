//! Migration của module `audit`, theo thứ tự áp dụng. Đã commit thì không sửa —
//! thêm file mới và một dòng vào cuối [`all`].

mod m0001_create_entry;
mod m0002_add_actor_kind;
mod m0003_add_module_index;
mod m0004_add_hash_chain;
mod m0007_actor_kind_index;
mod m0008_keyed_chain;
mod m0011_activity_org;
mod u0001_sign_chain_heads;

use autoxide_kernel::migration::Migration;
use autoxide_kernel::tenancy::migration::TenantTable;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_entry::Migration),
        Box::new(m0002_add_actor_kind::Migration),
        Box::new(m0003_add_module_index::Migration),
        Box::new(m0004_add_hash_chain::Migration),
        // Mỗi khách một chuỗi băm riêng (bước 33): đầu chuỗi khoá theo (khách, tên), số
        // thứ tự duy nhất trong khách; mọi index bắt đầu bằng `tenant_id`.
        autoxide_kernel::tenancy::migration::adopt(
            "m0005_tenancy",
            vec![
                TenantTable::new("audit_entry")
                    .index("audit_entry_actor_idx", ["tenant_id", "actor_user_id", "id"])
                    .index("audit_entry_subject_idx", ["tenant_id", "subject", "id"])
                    .index("audit_entry_action_idx", ["tenant_id", "action", "id"])
                    .index("audit_entry_module_idx", ["tenant_id", "module", "id"])
                    .unique("audit_entry_sequence_idx", ["tenant_id", "sequence"]),
                TenantTable::new("audit_chain").primary_key(["tenant_id", "name"]),
            ],
        ),
        // Danh sách theo khách sắp theo `id` cần index `(tenant_id, id)` (đo ở bước 33 C).
        autoxide_kernel::tenancy::migration::list_index(
            "m0006_tenant_list_index",
            vec!["audit_entry"],
        ),
        // Lọc theo loại bên làm (bước 51 P12).
        Box::new(m0007_actor_kind_index::Migration),
        // Chuỗi băm có khoá `audit-v2` (bước 71 G16).
        Box::new(m0008_keyed_chain::Migration),
        // Job ký checkpoint neo chuỗi ra ngoài (bước 71 G16), theo khách từ đầu.
        autoxide_kernel::job::jobs_migration("m0009_create_jobs", "audit"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0010_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("audit")],
        ),
        autoxide_kernel::telemetry::trace_context_migration(
            "k0001_trace_context",
            "audit",
            &[autoxide_kernel::migration::HelperTable::Jobs],
        ),
        // Nút tổ chức của mỗi dòng: "hoạt động gần đây" lọc theo phạm vi đọc của người gọi.
        Box::new(m0011_activity_org::Migration),
    ]
}

/// Data upgrade của module `audit`.
pub(crate) fn upgrades() -> Vec<Box<dyn autoxide_kernel::migration::DataUpgrade>> {
    vec![Box::new(u0001_sign_chain_heads::SignChainHeads)]
}
