//! Bằng chứng đi kèm sổ đồng ý (tên cha mẹ / người giám hộ đã đồng ý thay, `evidence` nhân sự ghi) sau khi người đó bị xoá.
//!
//! Hai nghĩa vụ gặp nhau: người đó có quyền được xoá (Luật 91/2025/QH15 Điều 4 khoản 1 điểm d, Điều 14 khoản 1), còn bên
//! kiểm soát phải lưu sự đồng ý và chứng minh nó khi có tranh chấp (Nghị định 356/2025/NĐ-CP Điều 6 khoản 2) — quyền của
//! chủ thể không được cản nghĩa vụ đó (Luật Điều 4 khoản 3 điểm b, Điều 14 khoản 2), nhưng chỉ lưu trong thời gian hợp với
//! mục đích (Điều 3 khoản 3). Vì thế:
//!
//! - lần RÚT đồng ý: bỏ ngay phần kèm (không phải bằng chứng đã đồng ý), trừ mã do hệ thống ghi;
//! - lần ĐỒNG Ý: giữ tới `proof_until` (hạn trong `rules/vn.json`, theo thời hiệu khởi kiện), rồi job nhắc hạn bỏ;
//! - dòng sổ (mục đích, phiên bản thông báo, kênh, lúc nào) ở lại dưới ID trần.

use autoxide_kernel::db::{AllTenants, Cond, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::consent::REQUEST_CHANNEL;
use crate::entity::Consent;
use crate::takeover::VOIDED_CHANNEL;

/// Người `user_id` vừa bị xoá: đặt hạn giữ phần kèm của các lần đồng ý, bỏ phần kèm của các lần rút. Gọi lại (event tới
/// lần nữa) không kéo dài hạn.
pub(crate) async fn limit(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction
        .update::<Consent>()
        .set(Consent::GUARDIAN_NAME, None::<String>)
        .set(Consent::EVIDENCE, None::<String>)
        .filter(Consent::USER_ID.eq(user_id))
        .filter(Consent::GRANTED.eq(false))
        // Kênh hệ thống tự ghi: `evidence` là mã yêu cầu / tên event, không nói về ai.
        .filter(Consent::CHANNEL.ne(REQUEST_CHANNEL.to_owned()))
        .filter(Consent::CHANNEL.ne(VOIDED_CHANNEL.to_owned()))
        .exec()
        .await?;
    let keep = Duration::from_days(i64::from(crate::rules::consent_proof_days()));
    transaction
        .update::<Consent>()
        .set(Consent::PROOF_UNTIL, Some(Timestamp::now() + keep))
        .filter(Consent::USER_ID.eq(user_id))
        .filter(Consent::GRANTED.eq(true))
        .filter(Consent::PROOF_UNTIL.is_null())
        .filter(
            Cond::any()
                .with(Consent::GUARDIAN_NAME.is_not_null())
                .with(Consent::EVIDENCE.is_not_null()),
        )
        .exec()
        .await?;
    Ok(())
}

/// Dòng sổ mà [`limit`] còn phải xử lý: có phần kèm chưa có hạn, trừ mã hệ thống ghi ở lần rút. Hai điều kiện đầu trùng điều kiện của index
/// `privacy_consent_open_proof_idx`.
pub(crate) fn open_ended() -> Cond<Consent> {
    Cond::all()
        .with(Consent::PROOF_UNTIL.is_null())
        .with(
            Cond::any()
                .with(Consent::GUARDIAN_NAME.is_not_null())
                .with(Consent::EVIDENCE.is_not_null()),
        )
        .with(
            Cond::any().with(Consent::GRANTED.eq(true)).with(
                Cond::all()
                    .with(Consent::CHANNEL.ne(REQUEST_CHANNEL.to_owned()))
                    .with(Consent::CHANNEL.ne(VOIDED_CHANNEL.to_owned())),
            ),
        )
}

/// Bỏ phần kèm đã quá hạn giữ, ở mọi khách. Trả số dòng.
pub(crate) async fn purge(sweep: &AllTenants<'_>) -> Result<u64, Error> {
    let transaction = sweep.begin_write().await?;
    let cleared = transaction
        .update::<Consent>()
        .set(Consent::GUARDIAN_NAME, None::<String>)
        .set(Consent::EVIDENCE, None::<String>)
        .set(Consent::PROOF_UNTIL, None::<Timestamp>)
        .filter(Consent::PROOF_UNTIL.lte(Some(Timestamp::now())))
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(cleared)
}
