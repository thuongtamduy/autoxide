//! Migration of P-4 (2026-11 security review): several tenants may wait on the same
//! domain. The unique index on `domain` becomes two: one row per tenant and domain, and at most one
//! `verified` row per domain (a partial unique index, `WHERE status = 'verified'`, on both SQLite and
//! PostgreSQL).

use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{DataStep, Index, Migration, Plan};

const TABLE: &str = "kernel_tenant_domains";
const OLD_UNIQUE: &str = "kernel_tenant_domains_domain_unique";
const PER_TENANT: &str = "kernel_tenant_domains_domain_tenant_unique";
const VERIFIED: &str = "kernel_tenant_domains_verified_unique";

pub(crate) struct ShareClaims;

impl Migration for ShareClaims {
    fn name(&self) -> &'static str {
        "m0040_domain_shared_claims"
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_index(OLD_UNIQUE, TABLE);
        plan.create_index(Index::unique(PER_TENANT).on(TABLE, ["domain", "tenant_id"]));
        // Chỉ một khách giữ tên miền ở trạng thái `verified`: index một phần (partial index), cú pháp
        // `CREATE UNIQUE INDEX … WHERE status = 'verified'` chạy được trên cả SQLite và Postgres.
        plan.create_index(
            Index::unique(VERIFIED).on(TABLE, ["domain"]).filter("\"status\" = 'verified'"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.data(RefuseSharedDomains);
        plan.drop_index(VERIFIED, TABLE);
        plan.drop_index(PER_TENANT, TABLE);
        plan.create_index(Index::unique(OLD_UNIQUE).on(TABLE, ["domain"]));
    }
}

// Quay lại "một dòng mỗi tên miền" chỉ khi không tên miền nào có nhiều dòng: không xoá lượt chờ của khách.
struct RefuseSharedDomains;

#[async_trait::async_trait]
impl DataStep for RefuseSharedDomains {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let shared = db
            .sql(&format!(
                "SELECT domain FROM {TABLE} GROUP BY domain HAVING COUNT(domain) > 1 LIMIT 1"
            ))
            .all::<(String,)>()
            .await?;
        if !shared.is_empty() {
            return Err(Error::internal(format!(
                "{TABLE}: a domain has rows of several tenants (claims in any status, revoked ones \
                 included); going back allows one row per domain, so delete the extra rows first - this \
                 migration does not delete tenants' claims itself"
            )));
        }
        Ok(())
    }
}
