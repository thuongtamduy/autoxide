//! Một ID người dùng còn tài khoản ở đâu không (hợp đồng `autoxide_kernel::unstable::accounts::AccountPresence`), cho module giữ dữ
//! liệu theo ID đó. Dữ liệu và tài khoản có thể ở hai khách: người của khách cha vào khách con bằng uỷ quyền, nhân sự nền tảng vào bằng
//! lần cấp hỗ trợ, nhân sự của khách gốc vào sandbox. Người không còn ở đâu: báo cho mọi module của khách giữ dữ liệu, bằng đúng event của
//! lần xoá tài khoản.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory};
use autoxide_kernel::unstable::accounts::AccountPresence;
use uuid::Uuid;

use crate::api_key::entity::KeyRow;
use crate::cross_tenant::HOME_TENANT;
use crate::delegation::DelegationService;
use crate::events;
use crate::oauth::entity::GrantRow;
use crate::support::SupportService;
use crate::user::entity::UserRow;

pub(crate) struct Presence {
    pub tenants: TenantDirectory,
    pub delegations: Arc<DelegationService>,
    pub support: Arc<SupportService>,
    pub outbox: Outbox,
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

    async fn forget_gone(
        &self,
        tenant: &TenantContext,
        user_ids: &[Uuid],
    ) -> Result<Vec<Uuid>, Error> {
        let gone = self.gone(tenant, user_ids).await?;
        if gone.is_empty() {
            return Ok(gone);
        }
        let transaction = tenant.db().begin_write().await?;
        for id in &gone {
            let event = events::UserDeleted { before: events::DeletedUser { id: *id } };
            let subject = events::user_subject(*id);
            self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
        }
        transaction.commit().await?;
        tracing::info!(
            people = gone.len(),
            "people without an account any more: every module of the tenant deletes their data"
        );
        Ok(gone)
    }

    async fn still_signed_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<(), Error> {
        // Người vào từ khách khác: phiên và key của họ ở database khác, không đọc được trong transaction này.
        if principal.operator_from().is_some() || principal.tenant_id() != tenant.id() {
            return Ok(());
        }
        let user_id = principal.user_id();
        let open = if let Some(session) = principal.session_id() {
            crate::session::session_not_ended_in(transaction, user_id, session).await?
        } else if let Some(credential) = principal.credential_id() {
            // Thu hồi API key là xoá dòng; grant OAuth thì ghi `revoked_at`.
            let key = transaction.find::<KeyRow>().filter(KeyRow::ID.eq(credential));
            let grant = transaction
                .find::<GrantRow>()
                .filter(GrantRow::ID.eq(credential))
                .filter(GrantRow::REVOKED_AT.is_null());
            key.exists().await? || grant.exists().await?
        } else {
            // Quyền dựng trong tiến trình (job, luật tự động): không mang cửa vào nào để kiểm.
            true
        };
        if open { Ok(()) } else { Err(crate::token::session_ended()) }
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
