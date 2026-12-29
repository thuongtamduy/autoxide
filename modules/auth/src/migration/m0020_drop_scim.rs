//! Drops the six tables of SCIM provisioning (`auth_scim_*`) and takes the permissions `auth.scim.read` and
//! `auth.scim.manage` out of roles, API keys and guardrails. Accounts, memberships and roles that SCIM created or gave
//! stay as they are: from now on they are managed like any other. `down` creates the tables again, empty.

use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use uuid::Uuid;

pub(crate) struct Migration;

const TABLES: [&str; 6] = [
    "auth_scim_grants",
    "auth_scim_group_mappings",
    "auth_scim_group_members",
    "auth_scim_groups",
    "auth_scim_users",
    "auth_scim_tokens",
];

/// Permission đã bỏ.
const REMOVED: [&str; 2] = ["auth.scim.read", "auth.scim.manage"];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0020_drop_scim"
    }

    // Tên permission không còn trong danh mục thì không cho quyền gì, nhưng để lại thì sửa role hay rào quyền có nó
    // bị từ chối ("không có permission này") và chỉ người toàn quyền mới trao được role đó. Bỏ tên không cho thêm
    // permission nào: role hay API key hết permission thì không làm được gì, rào rỗng là không cho gì (không phải
    // "không rào"). Người giữ role toàn quyền mà chỉ bị cấm permission của SCIM thì từ đây là người toàn quyền (có đủ
    // mọi permission còn lại), nên trao được role `admin` và tác động được lên admin khác; giữ dòng cấm lại cũng
    // không khác, vì tên lạ bị bỏ qua lúc tính quyền. Ghi chú nâng cấp nêu rõ. Lần cấp cho client OAuth và lần vào hỗ
    // trợ giữ nguyên danh sách: đó là hồ sơ của điều đã được duyệt, và tên lạ ở đó bị bỏ qua lúc dùng.
    fn up(&self, plan: &mut Plan) {
        for name in REMOVED {
            plan.sql(format!("DELETE FROM auth_role_permission WHERE permission = '{name}'"));
            plan.sql(format!("DELETE FROM auth_api_key_permission WHERE permission = '{name}'"));
        }
        plan.data(CleanGuardrails);
        for table in TABLES {
            // migration-safety: bỏ hẳn tính năng, không có dạng mới; ghi chú nâng cấp dặn dừng bản cũ trước.
            plan.drop_table(table);
        }
    }

    // Đủ cột và index như trước khi bỏ (`m0001_create_auth`, `m0013_scim_token_limits`, `m0018_expiry_notices`): bản
    // cũ chạy lại được. Dữ liệu trong bảng và permission đã gỡ khỏi role không trở lại.
    fn down(&self, plan: &mut Plan) {
        tokens(plan);
        users(plan);
        groups(plan);
        grants(plan);
    }
}

/// `auth_tenant_guardrails` theo schema lúc này; chỉ cột bước này cần.
#[derive(Record)]
#[record(table = "auth_tenant_guardrails", scope = tenant)]
struct Guardrail {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    /// Tên permission, cách nhau bằng dấu cách.
    max_permissions: String,
}

/// Bỏ tên permission đã gỡ khỏi các rào. Đọc rào của mọi khách trong một lượt: mỗi khách con chỉ có vài dòng ngắn.
struct CleanGuardrails;

#[autoxide_kernel::async_trait]
impl DataStep for CleanGuardrails {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let changed: Vec<Guardrail> = db
            .find::<Guardrail>()
            .all()
            .await?
            .into_iter()
            .filter_map(|rail| {
                let kept: Vec<&str> = rail
                    .max_permissions
                    .split_whitespace()
                    .filter(|name| !REMOVED.contains(name))
                    .collect();
                (kept.len() != rail.max_permissions.split_whitespace().count())
                    .then(|| kept.join(" "))
                    .map(|max_permissions| Guardrail { max_permissions, ..rail })
            })
            .collect();
        db.update_by_key(changed, [Guardrail::MAX_PERMISSIONS.updated()]).await?;
        Ok(())
    }
}

fn tokens(plan: &mut Plan) {
    plan.create_table(
        Table::new("auth_scim_tokens")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::string_len("name", 100))
            .column(schema::string_len("prefix", 32))
            .column(schema::string_len("token_hash", 64))
            .column(schema::uuid("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("last_used_at"))
            .column(schema::timestamp_with_time_zone_null("expires_at"))
            .column(schema::text_null("allowed_ips"))
            .column(schema::timestamp_with_time_zone_null("expiry_noticed_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_tokens_hash_unique")
            .on("auth_scim_tokens", ["tenant_id", "token_hash"]),
    );
    plan.create_index(
        Index::new("auth_scim_tokens_expiry_sweep_idx").on("auth_scim_tokens", ["expires_at"]),
    );
}

fn users(plan: &mut Plan) {
    plan.create_table(
        Table::new("auth_scim_users")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::string_len("user_name", 255))
            .column(schema::string_len("user_name_key", 255))
            .column(schema::string_len_null("external_id", 255))
            .column(schema::string_len_null("external_key", 255))
            .column(schema::string_len_null("given_name", 200))
            .column(schema::string_len_null("family_name", 200))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::uuid_null("created_by"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_users_external_id_unique")
            .on("auth_scim_users", ["tenant_id", "external_id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_users_user_name_unique")
            .on("auth_scim_users", ["tenant_id", "user_name_key"]),
    );
}

fn groups(plan: &mut Plan) {
    plan.create_table(
        Table::new("auth_scim_groups")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::string_len("display_name", 255))
            .column(schema::string_len("display_name_key", 255))
            .column(schema::string_len_null("external_id", 255))
            .column(schema::string_len_null("external_key", 255))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_groups_external_id_unique")
            .on("auth_scim_groups", ["tenant_id", "external_id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_groups_name_unique")
            .on("auth_scim_groups", ["tenant_id", "display_name_key"]),
    );
    plan.create_table(
        Table::new("auth_scim_group_members")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::uuid("group_id"))
            .column(schema::uuid("user_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::uuid_null("added_by"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_group_members_unique")
            .on("auth_scim_group_members", ["tenant_id", "group_id", "user_id"]),
    );
    plan.create_index(
        Index::new("auth_scim_group_members_user_idx")
            .on("auth_scim_group_members", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("auth_scim_group_mappings")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::uuid("group_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("role_id"))
            .column(schema::uuid("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_group_mappings_unique")
            .on("auth_scim_group_mappings", ["tenant_id", "group_id", "org_id", "role_id"]),
    );
}

fn grants(plan: &mut Plan) {
    plan.create_table(
        Table::new("auth_scim_grants")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::uuid("user_role_id"))
            .column(schema::uuid("user_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("role_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("auth_scim_grants_unique")
            .on("auth_scim_grants", ["tenant_id", "user_id", "org_id", "role_id"]),
    );
}
