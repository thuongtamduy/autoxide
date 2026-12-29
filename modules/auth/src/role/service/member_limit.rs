//! Hạn mức số nhân sự của khách quanh mỗi lần đổi role của một người.

use super::*;

impl RoleService {
    /// Bọc một lần đổi role của `user_id` bằng hạn mức số nhân sự: người chưa giữ role nào mà có thể
    /// sắp có (`will_hold`) → giữ chỗ TRƯỚC (ngoài transaction của module). `change` trả kết quả kèm
    /// "có đổi gì không". Có đổi: đối chiếu với trạng thái THẬT sau khi đổi (người đó còn giữ role
    /// nào không, đọc qua kết nối ghi — xem `has_membership`), không với ý định: lần đồng bộ SCIM chỉ
    /// áp phần mình được phép, nên "muốn giữ" và "đang giữ" có thể khác
    /// — giữ role thì xác nhận chỗ, không giữ thì trả chỗ ([`settle_member`](Self::settle_member)). Không đổi gì: không đụng tới chỗ — mã giữ
    /// chỗ (`auth.member:<id>`) dùng chung cho mọi lần đổi role của người đó, một lần chạy đồng thời
    /// khác có thể đang dựa vào nó; chỗ giữ mà không ai xác nhận tự hết hạn.
    pub(super) async fn with_member_limit<T, F>(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        will_hold: bool,
        change: F,
    ) -> Result<T, Error>
    where
        F: std::future::Future<Output = Result<(T, bool), Error>>,
    {
        // Tài khoản dịch vụ không chiếm chỗ nhân sự (trần riêng: `service_account::MAX_PER_TENANT`). Loại tài khoản không
        // bao giờ đổi; đọc bản vừa commit để tài khoản vừa tạo không bị coi là người thật.
        let service = tenant
            .db()
            .read_latest()
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .filter(UserRow::KIND.eq(crate::user::entity::SERVICE.to_owned()))
            .exists()
            .await?;
        if service {
            return change.await.map(|(value, _)| value);
        }
        self.with_person_limit(tenant, user_id, will_hold, |_| change).await
    }

    /// Như [`with_member_limit`](Self::with_member_limit) khi bên gọi đã biết `user_id` không phải tài khoản dịch vụ
    /// (đồng bộ SCIM đọc loại tài khoản theo lô). `change` nhận "lượt này đã giữ chỗ chưa": chưa giữ mà lúc ghi mới thấy
    /// người đó không còn role nào thì `change` phải từ chối thay vì ghi vượt hạn mức.
    pub(super) async fn with_person_limit<T, C, F>(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        will_hold: bool,
        change: C,
    ) -> Result<T, Error>
    where
        C: FnOnce(bool) -> F,
        F: std::future::Future<Output = Result<(T, bool), Error>>,
    {
        let held = has_membership(tenant, user_id).await?;
        let reference = member_reference(user_id);
        let joining = !held && will_hold;
        if joining {
            self.entitlements.reserve(tenant.id(), &MEMBERS_LIMIT, 1, &reference).await?;
        }
        let (value, changed) = match change(joining).await {
            Ok(done) => done,
            Err(error) => {
                // Mã giữ chỗ dùng chung cho mọi lượt đổi của người này: lượt đồng thời có thể vừa cấp role và xác nhận
                // đúng chỗ đó. Đối chiếu trạng thái thật (không giữ role thì trả chỗ), không trả mù. Lỗi gốc mới là thứ bên
                // gọi cần; đối chiếu hỏng thì ghi log, job đối soát sửa.
                if joining && let Err(settle) = self.settle_member(tenant, user_id).await {
                    tracing::warn!(%user_id, error = %settle, "could not settle the member slot after a failed role change");
                }
                return Err(error);
            }
        };
        if !changed {
            return Ok(value);
        }
        self.settle_member(tenant, user_id).await?;
        Ok(value)
    }

    /// Đưa chỗ của `user_id` trong hạn mức về đúng trạng thái THẬT sau một lần đổi: giữ role thì có chỗ đã xác
    /// nhận, không giữ thì trả chỗ; rồi đọc lại — trạng thái đổi giữa chừng (lần đổi role đồng thời khác của cùng
    /// người đã commit) thì làm lại theo trạng thái mới. Hành động cuối cùng của mọi lượt luôn đi sau mọi commit và
    /// được một lần đọc sau nó xác nhận, nên hai lần đổi đồng thời (một gỡ hết, một gán) không còn để chỗ lệch với
    /// role thật. Còn lệch sau [`SETTLE_ROUNDS`] lượt (đổi liên tục) thì job
    /// đối soát hạn mức (`MemberCounter`) sửa số đếm.
    pub(crate) async fn settle_member(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<(), Error> {
        let reference = member_reference(user_id);
        let mut holds = has_membership(tenant, user_id).await?;
        for _ in 0..SETTLE_ROUNDS {
            let acted = if holds {
                self.keep_member_slot(tenant, user_id, &reference).await?
            } else {
                self.entitlements.release(tenant.id(), &MEMBERS_LIMIT, &reference).await?;
                true
            };
            let now = has_membership(tenant, user_id).await?;
            // Xác nhận hụt (chỗ bị lượt đồng thời trả giữa lúc giữ và lúc xác nhận): làm lại theo trạng thái mới đọc,
            // kể cả khi trạng thái không đổi.
            if acted && now == holds {
                return Ok(());
            }
            holds = now;
        }
        tracing::warn!(%user_id, tenant_id = %tenant.id(), "member slot kept changing; reconciliation settles it");
        Ok(())
    }

    /// Chỗ của người đang giữ role: giữ (không giữ thêm nếu đã có — cùng mã) rồi xác nhận. Trả `false` khi xác nhận
    /// hụt: một lượt đồng thời đã trả chỗ giữa lúc giữ và lúc xác nhận (`confirm` báo "không có chỗ giữ") — role đã
    /// ghi rồi, nên không làm hỏng lệnh mà để [`settle_member`](Self::settle_member) đọc lại và làm lượt kế. Hết chỗ ở
    /// bước giữ (người giữ role từ trước khi khách có hạn mức chưa có dòng trong sổ, hay chỗ vừa bị lượt kia trả, rồi người
    /// khác lấy mất): ghi `warn`; job đối soát đếm theo role thật.
    pub(super) async fn keep_member_slot(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        reference: &str,
    ) -> Result<bool, Error> {
        match self.entitlements.reserve(tenant.id(), &MEMBERS_LIMIT, 1, reference).await {
            Ok(()) => {}
            Err(error) if error.code() == "limit_exceeded" => {
                tracing::warn!(%user_id, tenant_id = %tenant.id(), "member holds a role beyond the members limit");
                return Ok(true);
            }
            Err(error) => return Err(error),
        }
        match self.entitlements.confirm(tenant.id(), &MEMBERS_LIMIT, reference).await {
            Ok(()) => Ok(true),
            // Chỉ đúng mã "không có chỗ giữ"; lỗi khác (database…) không bị nuốt.
            Err(error) if error.code() == "limit_hold_missing" => {
                tracing::warn!(%user_id, tenant_id = %tenant.id(), %error, "member slot released before confirm; settling again");
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Dịch mô tả permission bằng `translations`.
    pub(crate) fn with_translations(
        mut self,
        translations: autoxide_kernel::i18n::Translations,
    ) -> Self {
        self.translations = translations;
        self
    }

    /// Mô tả permission `english` bằng `language`.
    pub(crate) fn describe(
        &self,
        english: &str,
        language: autoxide_kernel::i18n::Language,
    ) -> String {
        self.translations.describe(english, language)
    }
}
