//! Một ID người dùng còn tài khoản ở đâu không (hợp đồng `autoxide_kernel::unstable::accounts::AccountPresence`), cho module giữ dữ
//! liệu theo ID đó. Dữ liệu và tài khoản có thể ở hai khách: người của khách cha vào khách con bằng uỷ quyền, nhân sự nền tảng vào bằng
//! lần cấp hỗ trợ, nhân sự của khách gốc vào sandbox.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory};
use autoxide_kernel::unstable::accounts::AccountPresence;
use uuid::Uuid;

use crate::cross_tenant::HOME_TENANT;
use crate::delegation::DelegationService;
use crate::support::SupportService;
use crate::user::entity::UserRow;

pub(crate) struct Presence {
    pub tenants: TenantDirectory,
    pub delegations: Arc<DelegationService>,
    pub support: Arc<SupportService>,
}

#[autoxide_kernel::async_trait]
impl AccountPresence for Presence {
    async fn gone(&self, tenant: &TenantContext, user_ids: &[Uuid]) -> Result<Vec<Uuid>, Error> {
        let mut missing = user_ids.to_vec();
        if missing.is_empty() {
            return Ok(missing);
        }
        let read = tenant.db().read_latest();
        let here = read.find::<UserRow>().filter(UserRow::ID.is_in(missing.clone()));
        drop_found(&mut missing, here.select((UserRow::ID,)).all().await?);
        if missing.is_empty() {
            return Ok(missing);
        }
        // Không đoán khách nhà theo cây khách: khách có thể đã gộp hay tách từ lúc dữ liệu được ghi. Mỗi database một lần tra theo khoá
        // chính (`auth_user.id`). Trả lời sai ở đây là xoá dữ liệu của người còn sống: chỉ kết luận khi `finish` nói đã hỏi hết và không
        // khách nào dời giữa chừng.
        let mut homes = self.tenants.tenant_homes(&HOME_TENANT).await?;
        while let Some(place) = homes.next().await? {
            let read = place.all_tenants().read_latest();
            // tenant-scope: tài khoản của người này có thể ở bất kỳ khách nào; chỉ lấy ID.
            let found = read.find::<UserRow>().filter(UserRow::ID.is_in(missing.clone()));
            let found = found.select((UserRow::ID, UserRow::TENANT_ID)).all().await?;
            let tenants = found.iter().map(|(_, tenant)| tenant.as_uuid());
            // Bản sao ở nơi khách đã rời đi không phải tài khoản còn dùng.
            let living = homes.living(&place, tenants).await?;
            let found = found.into_iter().filter(|(_, tenant)| living.contains(&tenant.as_uuid()));
            drop_found(&mut missing, found.map(|(id, _)| (id,)).collect());
            if missing.is_empty() {
                return Ok(missing);
            }
        }
        homes.finish().await?;
        Ok(missing)
    }

    async fn belongs(&self, tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error> {
        if has_account(tenant, user_id).await? {
            return Ok(true);
        }
        // Người vào sandbox có tài khoản ở khách gốc của nó, vốn không phải khách cha.
        let mut homes = self.tenants.tenant_ancestors(tenant.id()).await?;
        homes.extend(tenant.sandbox_of());
        for home in homes {
            let home = match self.tenants.open_other_tenant(home, &HOME_TENANT).await {
                Ok(home) => home,
                // Khách đã bị xoá hẳn: không còn ai ở đó.
                Err(error) if error.code() == "tenant_not_found" => continue,
                Err(error) => return Err(error),
            };
            if has_account(&home, user_id).await?
                && !self
                    .delegations
                    .usable(&home, user_id, Some(tenant.id()), None)
                    .await?
                    .is_empty()
            {
                return Ok(true);
            }
        }
        if !has_account(&self.support.platform_tenant()?, user_id).await? {
            return Ok(false);
        }
        let grants = self.support.live_for(user_id, Some(tenant.id())).await?;
        if grants.is_empty() {
            return Ok(false);
        }
        let policy = self.support.policy(tenant).await?;
        Ok(grants.iter().any(|grant| policy.admits(grant)))
    }
}

fn drop_found(missing: &mut Vec<Uuid>, found: Vec<(Uuid,)>) {
    missing.retain(|id| !found.iter().any(|(found,)| found == id));
}

async fn has_account(tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error> {
    let read = tenant.db().read_latest();
    read.find::<UserRow>().filter(UserRow::ID.eq(user_id)).exists().await
}
