//! The one migration of module `auth`: its tables in their current shape and the built-in `admin` role of
//! the default tenant.
mod access;
mod federation;
mod users;

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use uuid::Uuid;

const MODULE: &str = "auth";

/// Helper tables the kernel defines and this module owns.
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_auth"
    }

    fn up(&self, plan: &mut Plan) {
        users::create(plan);
        access::create(plan);
        federation::create(plan);
        helper_tables(plan, MODULE, HELPERS);
        autoxide_kernel::unstable::throttle::create_table(plan, MODULE);
        autoxide_kernel::unstable::tokens::create_table(plan, MODULE);
        autoxide_kernel::unstable::antispam::create_table(plan, MODULE);
        plan.data(SeedAdmin);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::unstable::antispam::drop_table(plan, MODULE);
        autoxide_kernel::unstable::tokens::drop_table(plan, MODULE);
        autoxide_kernel::unstable::throttle::drop_table(plan, MODULE);
        drop_helper_tables(plan, MODULE, HELPERS);
        autoxide_kernel::unstable::search::drop_text_index(plan, "auth_user", "search_text");
        for table in [
            "auth_scim_grants",
            "auth_scim_group_mappings",
            "auth_scim_group_members",
            "auth_scim_groups",
            "auth_scim_users",
            "auth_scim_tokens",
            "auth_oauth_tokens",
            "auth_oauth_grants",
            "auth_oauth_clients",
            "auth_oidc_provider",
            "auth_support_requests",
            "auth_support_policy",
            "auth_support_grant",
            "auth_delegation",
            "auth_tenant_guardrails",
            "auth_api_key_permission",
            "auth_api_key",
            "auth_role_activations",
            "auth_role_activation_rules",
            "auth_user_role",
            "auth_role_permission",
            "auth_role",
            "auth_view_as_sessions",
            "auth_view_as_consents",
            "auth_emergency_accounts",
            "auth_invitation",
            "auth_identity",
            "auth_passkey_ceremony",
            "auth_passkey",
            "auth_recovery_code",
            "auth_totp",
            "auth_mfa_challenge",
            "auth_refresh_token",
            "auth_user",
        ] {
            plan.drop_table(table);
        }
    }
}

/// The built-in role `admin` of the default tenant: every permission, including permissions added later.
struct SeedAdmin;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for SeedAdmin {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let now = Timestamp::now();
        db.sql(
            "INSERT INTO auth_role (tenant_id, id, name, description, all_permissions, created_at, updated_at) \
             VALUES (:tenant_id, :id, :name, :description, :all_permissions, :created_at, :updated_at)",
        )
        .bind("tenant_id", DEFAULT_TENANT.as_uuid())
        .bind("id", Uuid::now_v7())
        .bind("name", "admin".to_owned())
        .bind(
            "description",
            "Every permission, including permissions added later. Built in: cannot be changed or \
             deleted."
                .to_owned(),
        )
        .bind("all_permissions", true)
        .bind("created_at", now)
        .bind("updated_at", now)
        .execute()
        .await?;
        Ok(())
    }
}
