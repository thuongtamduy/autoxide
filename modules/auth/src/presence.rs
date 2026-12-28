//! Một ID người dùng đã xoá tài khoản chưa (hợp đồng `autoxide_kernel::unstable::accounts::AccountPresence`), cho module giữ dữ liệu theo ID
//! đó. Dữ liệu và tài khoản có thể ở hai khách: người của khách cha vào khách con bằng uỷ quyền, nhân sự nền tảng vào bằng lần cấp hỗ trợ,
//! nhân sự của khách gốc vào sandbox. Người đã xoá tài khoản và không còn tài khoản nào: báo cho mọi module của khách giữ dữ liệu, bằng đúng
//! event của lần xoá tài khoản. Lần xoá nào tính cho khách nào: `deleted_accounts.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory};
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_kernel::unstable::tenancy::TenantHomes;
use uuid::Uuid;

use crate::api_key::entity::KeyRow;
use crate::cross_tenant::HOME_TENANT;
use crate::delegation::DelegationService;
use crate::deleted_accounts::counting_for;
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
        // Cần bằng chứng đã xoá: không thấy tài khoản có thể chỉ vì khách của nó bị xoá hẳn. Hỏi trước vì rẻ, và hầu như luôn là không ai.
        if user_ids.is_empty() || counting_for(&self.tenants, tenant, user_ids).await?.is_empty() {
            return Ok(Vec::new());
        }
        // Không đoán khách nhà theo cây khách: khách có thể đã gộp hay tách từ lúc dữ liệu được ghi. Mỗi database một lần tra theo khoá
        // chính (`auth_user.id`). Bằng chứng đọc lại sau khi mở: một lượt gộp vừa xong trước đó có thể đã làm nó hết tính.
        let homes = self.tenants.tenant_homes(&HOME_TENANT).await?;
        let missing = counting_for(&self.tenants, tenant, user_ids).await?;
        if missing.is_empty() {
            return Ok(missing);
        }
        without_account(homes, missing).await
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
            "people who deleted their account: every module of the tenant deletes their data"
        );
        Ok(gone)
    }

    async fn forget_on_request(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
    ) -> Result<bool, Error> {
        if self.belongs(tenant, user_id).await? {
            return Ok(false);
        }
        // Dấu để lại thì lượt quét dọn cả thứ ghi muộn. Còn tài khoản ở đâu đó thì không để: mai kia họ trở lại đây làm việc hay mua hàng, rồi
        // xoá tài khoản ở khách kia, dấu cũ sẽ xoá luôn dữ liệu mới. Chưa biết (khách đang dời, một database lỗi) thì coi như còn tài khoản,
        // không bắt người xin xoá phải chờ.
        let nowhere = match self.nowhere(user_id).await {
            Ok(nowhere) => nowhere,
            Err(error) => {
                tracing::warn!(%user_id, code = error.code(), "erasing on request before every tenant could be asked for an account");
                false
            }
        };
        let transaction = tenant.db().begin_write().await?;
        if nowhere {
            crate::deleted_accounts::record(&transaction, tenant, user_id, None).await?;
        }
        let event = events::UserDeleted { before: events::DeletedUser { id: user_id } };
        let subject = events::user_subject(user_id);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(%user_id, "a person without an account here is erased on request");
        Ok(true)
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

impl Presence {
    /// Không khách nào có tài khoản `user_id`.
    async fn nowhere(&self, user_id: Uuid) -> Result<bool, Error> {
        let homes = self.tenants.tenant_homes(&HOME_TENANT).await?;
        Ok(!without_account(homes, vec![user_id]).await?.is_empty())
    }
}

/// Những ai trong `missing` không có tài khoản ở `homes`, mọi nơi có khách. Trả lời sai ở đây là xoá dữ liệu của người còn sống: chỉ kết luận
/// khi `finish` nói đã hỏi hết và không khách nào dời giữa chừng.
async fn without_account(
    mut homes: TenantHomes,
    mut missing: Vec<Uuid>,
) -> Result<Vec<Uuid>, Error> {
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

fn drop_found(missing: &mut Vec<Uuid>, found: Vec<(Uuid,)>) {
    missing.retain(|id| !found.iter().any(|(found,)| found == id));
}

async fn has_account(tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error> {
    let read = tenant.db().read_latest();
    read.find::<UserRow>().filter(UserRow::ID.eq(user_id)).exists().await
}
