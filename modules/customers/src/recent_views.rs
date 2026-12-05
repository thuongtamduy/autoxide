//! Đồng ý riêng cho "vừa xem" (`customers.recently_viewed`): sản phẩm người mua đã xem, gắn hồ sơ khách, là lịch sử
//! hoạt động trực tuyến của một người — dữ liệu cá nhân nhạy cảm (NĐ 356/2025/NĐ-CP Điều 4). Máy chủ chỉ lưu khi người
//! mua đã đồng ý mục đích này ở sổ đồng ý của `compliance` (như `analytics.personal`); không đồng ý thì không trả ra
//! (lượt xem lưu trước khi có luật này nằm tới lúc job dọn xoá), rút đồng ý thì xoá hết.

use autoxide_compliance::api::{ConsentKey, ConsentSubject};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::RECENTLY_VIEWED_PURPOSE;
use crate::entity::{profile, recent_view};
use crate::service::CustomersService;

fn consent() -> ConsentKey {
    ConsentKey::new(RECENTLY_VIEWED_PURPOSE, "", "")
}

impl CustomersService {
    /// Người mua `user` đang đồng ý lưu "vừa xem". Không có sổ đồng ý (`compliance` vắng): không.
    pub(crate) async fn recent_views_allowed(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<bool, Error> {
        match &self.consents {
            Some(consents) => {
                consents.is_granted(tenant.id(), &ConsentSubject::User(user), &consent()).await
            }
            None => Ok(false),
        }
    }

    /// Rút đồng ý `customers.recently_viewed` (event `compliance.consent_withdrawn`): tra người của `consent_id` ở sổ
    /// đồng ý rồi xoá mọi lượt xem của người đó — kể cả khi họ đồng ý lại ngay sau (xoá thừa là hướng an toàn). Sổ
    /// chưa thấy `consent_id` (bản đọc trễ) thì báo lỗi để event được giao lại; chạy lại được.
    pub(crate) async fn forget_withdrawn_views(
        &self,
        tenant: &TenantContext,
        consent_id: Option<Uuid>,
    ) -> Result<(), Error> {
        let (Some(consents), Some(consent_id)) = (&self.consents, consent_id) else {
            return Ok(());
        };
        let Some(consent) = consents.get(tenant.id(), consent_id).await? else {
            return Err(Error::internal(
                "the withdrawn consent is not readable yet; the event will be delivered again",
            ));
        };
        let Some(user) = consent.user_id else { return Ok(()) };
        self.forget_views_of(tenant, user).await
    }

    /// Xoá mọi lượt xem của người mua `user` (nếu có hồ sơ).
    pub(crate) async fn forget_views_of(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        if let Some(row) = transaction
            .find::<profile::Model>()
            .filter(profile::Model::USER_ID.eq(Some(user)))
            .one()
            .await?
        {
            transaction
                .delete::<recent_view::Model>()
                .filter(recent_view::Model::PROFILE_ID.eq(row.id))
                .exec()
                .await?;
        }
        transaction.commit().await
    }
}
