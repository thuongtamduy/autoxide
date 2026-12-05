//! Mã hoá secret ký của endpoint có sẵn (bước 33 B7): bản cũ lưu chữ thường. Chạy
//! ngay sau `m0007_widen_secret` (đã có `tenant_id` — một phần dữ liệu đi kèm khi mã hoá — và cột
//! đủ dài). Chạy lại
//! được: giá trị đã mã hoá thì bỏ qua. `down` đưa về chữ thường để bản cũ đọc được.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataUpgrade, UpgradeContext};
use autoxide_kernel::secret::is_sealed;
use autoxide_kernel::tenancy::TenantId;
use uuid::Uuid;

use crate::entity::EndpointRow;
use crate::service::SECRET_PURPOSE;

/// Dòng endpoint như upgrade này đọc: chỉ các cột có từ `m0007`. Upgrade chạy ngay sau đó, trước các migration thêm
/// cột về sau, nên không đọc cả dòng `EndpointRow` (có cả cột chưa tồn tại lúc này).
type Stored = (Uuid, TenantKey, String);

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
        let rows: Vec<Stored> = transaction
            .find::<EndpointRow>()
            .select((EndpointRow::ID, EndpointRow::TENANT_ID, EndpointRow::SECRET))
            .all()
            .await?;
        for (id, tenant, secret) in rows {
            if is_sealed(&secret) {
                continue;
            }
            let tenant = TenantId::from_uuid(tenant.as_uuid());
            let sealed = sealer.seal(tenant, SECRET_PURPOSE, &id.to_string(), secret.as_bytes())?;
            transaction
                .update::<EndpointRow>()
                .set(EndpointRow::SECRET, sealed)
                .filter(EndpointRow::ID.eq(id))
                .exec()
                .await?;
        }
        transaction.commit().await
    }

    async fn down(&self, context: &UpgradeContext) -> Result<(), Error> {
        let sealer = context.secret().sealer().await?;
        let transaction =
            context.all_tenants("unseal webhook secrets of every tenant").begin_write().await?;
        let rows: Vec<Stored> = transaction
            .find::<EndpointRow>()
            .select((EndpointRow::ID, EndpointRow::TENANT_ID, EndpointRow::SECRET))
            .all()
            .await?;
        for (id, tenant, secret) in rows {
            if !is_sealed(&secret) {
                continue;
            }
            let tenant = TenantId::from_uuid(tenant.as_uuid());
            let plain = sealer.open(tenant, SECRET_PURPOSE, &id.to_string(), &secret)?;
            let plain = String::from_utf8(plain.to_vec())
                .map_err(|_| Error::internal("a stored webhook secret is not text"))?;
            transaction
                .update::<EndpointRow>()
                .set(EndpointRow::SECRET, plain)
                .filter(EndpointRow::ID.eq(id))
                .exec()
                .await?;
        }
        transaction.commit().await
    }
}
