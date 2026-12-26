//! Đồng ý do người khác đặt trên tài khoản của chủ thể: module tài khoản gọi vào đây (hợp đồng
//! `autoxide_kernel::unstable::accounts::AccountLockOut`) khi tài khoản bị khoá hết cửa vào vì người lạ có thể đã giữ nó
//! (chủ hộp thư nhận lại tài khoản kẻ khác tự đăng ký bằng email của mình, báo "không phải tôi", SCIM đổi email).
//!
//! Đồng ý chỉ có hiệu lực khi do chủ thể tự nguyện đưa ra, biết rõ nội dung (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15
//! Điều 9 khoản 1, 2): đồng ý ghi trên tài khoản trước lúc khoá có thể là của người đã giữ tài khoản, không phải ý chí
//! của chủ thể. Mọi đồng ý của chính chủ ĐANG CÓ HIỆU LỰC lúc đó bị vô hiệu: sổ đồng ý thêm một dòng rút đồng ý kênh
//! [`VOIDED_CHANNEL`] (người ghi: hệ thống, bằng chứng: lý do khoá), trạng thái hiện tại thành "không đồng ý", event
//! `privacy.consent_recorded` báo module khác — không xoá dòng nào của sổ (bằng chứng, Nghị định 356/2025/NĐ-CP Điều 6).
//! Chủ thể đồng ý lại sau khi nhận tài khoản nếu muốn. Mất phiên hay bị tắt (`sessions_revoked`, `disabled`…) không phải
//! dấu hiệu người lạ: module tài khoản không gọi.
//!
//! Chạy TRONG transaction khoá tài khoản, nên "trước / sau lúc khoá" là thứ tự database commit, không so giờ của hai máy: đồng ý
//! commit trước thì thấy ở đây, đồng ý đang ghi thì chờ (`consent::answer_key`), đồng ý commit sau thì không bị chạm tới.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::accounts::AccountLockOut;
use uuid::Uuid;

use crate::consent::Recorder;
use crate::entity::ConsentState;
use crate::one_side::{Side, Why};
use crate::service::PrivacyService;

/// Kênh của dòng sổ vô hiệu một đồng ý không do chủ thể đưa ra.
pub(crate) const VOIDED_CHANNEL: &str = "voided";

/// Bằng chứng ghi kèm dòng sổ: lý do khoá, như trong event `auth.access_revoked` ghi cùng transaction.
const EVIDENCE: &str = "auth.access_revoked: locked_out";

#[autoxide_kernel::async_trait]
impl AccountLockOut for PrivacyService {
    async fn locked_out(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<(), Error> {
        transaction.lock_key(&crate::consent::answer_key(user_id)).await?;
        let states = transaction
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(user_id))
            .filter(ConsentState::GRANTED.eq(true))
            // Khoá dòng theo cùng thứ tự với `subjects::void_for_representative`.
            .order_asc(ConsentState::ID)
            .all()
            .await?;
        let why = Why { channel: VOIDED_CHANNEL, evidence: EVIDENCE };
        for state in &states {
            self.withdraw_side(transaction, tenant, Recorder::Module, state, Side::Subject, why)
                .await?;
        }
        if !states.is_empty() {
            tracing::warn!(
                user_id = %user_id,
                voided = states.len(),
                "consents recorded before the account was locked out are voided"
            );
        }
        Ok(())
    }
}
