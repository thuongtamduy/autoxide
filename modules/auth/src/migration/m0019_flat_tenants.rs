//! Tenants stand side by side: no tenant lends its roles to another (`auth_delegation`) or limits what the roles of
//! another may do (`auth_tenant_guardrails`).
//!
//! Rights a delegation gave are gone with it. A guardrail is the other way round: dropping it silently would widen what
//! the roles of the limited tenant can do, so the upgrade stops until the tenant that set it has removed it.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::unstable::db::SqlQueries as _;
use uuid::Uuid;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0019_flat_tenants"
    }

    fn refuse(&self) -> Option<Box<dyn DataStep>> {
        Some(Box::new(GuardrailsLeft))
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: bản này đòi dừng mọi máy chủ 0.9 trước khi nâng cấp, nên không bản cũ nào còn đọc hai bảng.
        plan.drop_table("auth_delegation");
        // migration-safety: như trên.
        plan.drop_table("auth_tenant_guardrails");
    }

    // Hai bảng trở lại trống: bản 0.9 chạy được, không khách nào có uỷ quyền hay rào.
    fn down(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_tenant_guardrails")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("set_by_tenant_id"))
                .column(schema::text("max_permissions"))
                .column(schema::uuid("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("auth_tenant_guardrails_pair_idx")
                .on("auth_tenant_guardrails", ["tenant_id", "set_by_tenant_id"]),
        );
        plan.create_index(
            Index::new("auth_tenant_guardrails_setter_sweep_idx")
                .on("auth_tenant_guardrails", ["set_by_tenant_id", "id"]),
        );
        plan.create_table(
            Table::new("auth_delegation")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("child_tenant_id"))
                .column(schema::uuid("role_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("reason", 500))
                .column(schema::uuid_null("granted_by"))
                .column(schema::timestamp_with_time_zone_null("expires_at"))
                .column(schema::timestamp_with_time_zone_null("revoked_at"))
                .column(schema::uuid_null("revoked_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("auth_delegation_child_idx")
                .on("auth_delegation", ["tenant_id", "child_tenant_id", "revoked_at"]),
        );
        plan.create_index(
            Index::new("auth_delegation_child_page_idx")
                .on("auth_delegation", ["tenant_id", "child_tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("auth_delegation_role_live_idx")
                .on("auth_delegation", ["tenant_id", "role_id", "id"])
                .filter(r#""revoked_at" IS NULL"#),
        );
    }
}

/// Stops the upgrade while a tenant is limited by another one.
struct GuardrailsLeft;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for GuardrailsLeft {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: kiểm trước khi nâng cấp, trên mọi khách.
        let rows = db
            .sql(
                "SELECT tenant_id, set_by_tenant_id FROM auth_tenant_guardrails \
                 ORDER BY set_by_tenant_id, tenant_id",
            )
            .all::<(Uuid, Uuid)>()
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let left: Vec<String> = rows
            .iter()
            .map(|(limited, setter)| {
                format!(
                    "tenant `{setter}` limits tenant `{limited}` (`DELETE /api/v1/auth/guardrails/{limited}`, called \
                     with an account of tenant `{setter}`; if that tenant is suspended, make it active for this; if it was merged into another \
                     one, delete it for good: `POST /api/v1/kernel/tenants/{setter}/erase`)"
                )
            })
            .collect();
        Err(Error::internal(format!(
            "this version has no guardrails: a tenant no longer limits what the roles of another one may do, so \
             upgrading would widen them. Nothing was changed: go back to version 0.9, narrow the roles of each limited \
             tenant if they must not get more, remove its guardrail there, then upgrade again. {}",
            left.join("; ")
        )))
    }
}
