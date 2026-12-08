//! Callback của nhà cung cấp định danh: kiểm chữ ký, đối chiếu với lượt của chính khách nhận, lưu nguyên văn, xếp
//! job; rồi job hỏi lại nhà cung cấp và áp kết quả. Tách khỏi `kyc.rs` theo trách nhiệm (giới hạn độ dài file).

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::identity::verification_disabled;
use uuid::Uuid;

use super::{Attempt, Callback, ProcessCallback};
use crate::service::{ComplianceService, now};

/// `compliance.kyc_callback_unknown` (404): callback có chữ ký đúng nhưng mã lượt không thuộc lượt xác thực nào
/// khách này đã mở với nhà cung cấp đó.
pub(crate) fn kyc_callback_unknown() -> Error {
    Error::not_found(
        "compliance.kyc_callback_unknown",
        "The callback names no identity verification attempt this tenant started with this provider.",
    )
}

impl ComplianceService {
    /// Nhận callback của nhà cung cấp: kiểm chữ ký, đối chiếu mã lượt với lượt của CHÍNH khách nhận, lưu nguyên văn,
    /// xếp job xử lý.
    ///
    /// Chữ ký chỉ chứng minh nhà cung cấp gửi, không nói gửi cho khách nào (nhiều nhà cung cấp chỉ ký thân), nên
    /// mã lượt không thuộc một lượt khách này đã mở với nhà cung cấp này thì từ chối: không lưu, không xếp job.
    /// Callback tới trước khi mã lượt kịp lưu (ngay sau `start`) cũng bị từ chối; nhà cung cấp gửi lại sau.
    pub(crate) async fn receive_callback(
        &self,
        tenant: &TenantContext,
        provider: &str,
        headers: &autoxide_kernel::http::Headers,
        body: &[u8],
    ) -> Result<(), Error> {
        let verifier = self.verifier.clone().ok_or_else(verification_disabled)?;
        if verifier.provider() != provider {
            return Err(verification_disabled());
        }
        let outcome = verifier.verify_signed_callback(tenant.id(), headers, body).await?;
        let transaction = tenant.db().begin_write().await?;
        // Đọc trong transaction ghi (không qua bản sao đọc có thể trễ): quyết định này dẫn tới một lần ghi.
        let known = transaction
            .find::<Attempt>()
            .filter(Attempt::PROVIDER.eq(provider.to_owned()))
            .filter(Attempt::PROVIDER_REFERENCE.eq(outcome.provider_reference.clone()))
            .exists()
            .await?;
        if !known {
            return Err(kyc_callback_unknown());
        }
        let id = Uuid::now_v7();
        transaction
            .insert(Callback {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                provider: provider.to_owned(),
                provider_reference: outcome.provider_reference.clone(),
                body: String::from_utf8_lossy(body).into_owned(),
                received_at: now(),
                processed_at: None,
            })
            .exec()
            .await?;
        self.jobs
            .enqueue(
                &transaction,
                tenant,
                &ProcessCallback { callback_id: id },
                EnqueueOptions::default(),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Hỏi nhà cung cấp kết quả của lượt `reference` rồi áp vào hồ sơ — đường duy nhất để một kết quả vào hồ sơ, dùng
    /// cho cả job xử lý callback và job hỏi lại lượt `pending` (`kyc/reconcile.rs`). Gọi lại vô hại.
    ///
    /// Kiểm lại trước khi hỏi nhà cung cấp (phòng thủ thêm, ngoài bước kiểm lúc nhận): chỉ hỏi kết quả của lượt khách
    /// này đã mở, và chỉ áp kết quả nhà cung cấp trả về cho đúng mã đã hỏi. Lượt không còn (hay chưa lưu) thì thôi.
    pub(crate) async fn refresh_attempt(
        &self,
        tenant: &TenantContext,
        provider: &str,
        reference: &str,
    ) -> Result<(), Error> {
        let known = tenant
            .db()
            .read_latest()
            .find::<Attempt>()
            .filter(Attempt::PROVIDER.eq(provider.to_owned()))
            .filter(Attempt::PROVIDER_REFERENCE.eq(reference.to_owned()))
            .exists()
            .await?;
        if !known {
            return Ok(());
        }
        let verifier = self.verifier.clone().ok_or_else(verification_disabled)?;
        let outcome = verifier.fetch(tenant.id(), reference).await?;
        if outcome.provider_reference != reference {
            return Err(Error::internal(
                "the identity provider answered with the outcome of another attempt",
            ));
        }
        self.apply_outcome(tenant, provider, outcome).await
    }

    /// Xử lý callback đã lưu (job): hỏi lại nhà cung cấp kết quả của lượt rồi áp vào hồ sơ.
    pub(crate) async fn process_callback(
        &self,
        tenant: &TenantContext,
        callback_id: Uuid,
    ) -> Result<(), Error> {
        let db = tenant.db();
        // Đọc trên kết nối ghi như trước (một transaction ghi ngắn): thấy ngay callback vừa lưu.
        let transaction = db.begin_write().await?;
        let found =
            transaction.find::<Callback>().filter(Callback::ID.eq(callback_id)).one().await?;
        transaction.commit().await?;
        let Some(callback) = found else {
            return Ok(());
        };
        if callback.processed_at.is_some() {
            return Ok(());
        }
        self.refresh_attempt(tenant, &callback.provider, &callback.provider_reference).await?;
        let transaction = db.begin_write().await?;
        transaction
            .update::<Callback>()
            .set(Callback::PROCESSED_AT, Some(now()))
            .filter(Callback::ID.eq(callback_id))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(())
    }
}
