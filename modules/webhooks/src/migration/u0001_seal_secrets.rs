//! Mã hoá secret ký của endpoint có sẵn (bước 33 B7, D-257, D-278): bản cũ lưu chữ thường. Chạy
//! ngay sau `m0007_widen_secret` (đã có `tenant_id` — một phần dữ liệu đi kèm khi mã hoá — và cột
//! đủ dài). Chạy lại
//! được: giá trị đã mã hoá thì bỏ qua. `down` đưa về chữ thường để bản cũ đọc được.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataUpgrade, UpgradeContext};
use autoxide_kernel::secret::is_sealed;
use autoxide_kernel::tenancy::TenantId;

use crate::entity::EndpointRow;
use crate::service::SECRET_PURPOSE;

pub(crate) struct SealSecrets;

#[autoxide_kernel::async_trait]
impl DataUpgrade for SealSecrets {
    fn name(&self) -> &'static str {
        "u0001_seal_secrets"
    }

    fn after(&self) -> &'static str {
        "m0007_widen_secret"
    }

    async fn up(&self, context: &UpgradeContext) -> Result<(), Error> {
        let sealer = context.secret().sealer().await?;
        let transaction =
            context.all_tenants("seal webhook secrets of every tenant").begin_write().await?;
        for row in transaction.find::<EndpointRow>().all().await? {
            if is_sealed(&row.secret) {
                continue;
            }
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            let sealed =
                sealer.seal(tenant, SECRET_PURPOSE, &row.id.to_string(), row.secret.as_bytes())?;
            transaction
                .update::<EndpointRow>()
                .set(EndpointRow::SECRET, sealed)
                .filter(EndpointRow::ID.eq(row.id))
                .exec()
                .await?;
        }
        transaction.commit().await
    }

    async fn down(&self, context: &UpgradeContext) -> Result<(), Error> {
        let sealer = context.secret().sealer().await?;
        let transaction =
            context.all_tenants("unseal webhook secrets of every tenant").begin_write().await?;
        for row in transaction.find::<EndpointRow>().all().await? {
            if !is_sealed(&row.secret) {
                continue;
            }
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            let plain = sealer.open(tenant, SECRET_PURPOSE, &row.id.to_string(), &row.secret)?;
            let plain = String::from_utf8(plain.to_vec())
                .map_err(|_| Error::internal("a stored webhook secret is not text"))?;
            transaction
                .update::<EndpointRow>()
                .set(EndpointRow::SECRET, plain)
                .filter(EndpointRow::ID.eq(row.id))
                .exec()
                .await?;
        }
        transaction.commit().await
    }
}
