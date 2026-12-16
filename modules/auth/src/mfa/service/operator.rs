//! TOTP do người vận hành máy chủ bật thay chủ tài khoản, bằng secret họ trao lại (vd quản trị viên của `autoxide demo`).

use super::*;

/// Secret ngắn nhất người vận hành được đặt: 128 bit (RFC 4226 mục 4: tối thiểu 128, khuyến nghị 160).
const MIN_SECRET_BYTES: usize = 16;

impl MfaService {
    /// Bật TOTP (đã xác nhận) cho người dùng `user_id` bằng `secret` (base32) người vận hành đưa — không qua bước
    /// xác nhận bằng mã vì người vận hành giữ secret và trao cho chủ tài khoản. Không sinh recovery code (chủ tài khoản
    /// sinh sau, `POST /me/mfa/recovery-codes`). Mọi phiên đang mở của người đó kết thúc, như `confirm_totp`. Lỗi:
    /// secret không đọc được hay ngắn hơn 128 bit (`validation_failed` ô `secret`), tài khoản đã bật TOTP
    /// (`auth.mfa_already_enabled`).
    pub(crate) async fn turn_on_with_secret(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        secret: &str,
    ) -> Result<(), Error> {
        let parsed = Secret::try_from_base32(secret.trim().to_uppercase())
            .ok()
            .filter(|parsed| parsed.as_bytes().len() >= MIN_SECRET_BYTES)
            .ok_or_else(|| {
                Error::validation(vec![
                    FieldError::new(
                        "secret",
                        "invalid",
                        "must be base32 and at least {bytes} bytes long",
                    )
                    .with_param("bytes", MIN_SECRET_BYTES),
                ])
            })?;
        let secret = parsed.to_base32();
        // Mã hoá TRƯỚC khi mở transaction ghi (đọc khoá gốc có thể chạm database), như `start_totp`.
        let id = Uuid::now_v7();
        let sealer = self.secrets.sealer().await?;
        let sealed =
            sealer.seal(tenant.id(), SECRET_PURPOSE, &id.to_string(), secret.as_bytes())?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng trước dòng TOTP: cùng thứ tự với `start_totp` / `confirm_totp`.
        crate::user::lock_row_in(&transaction, user_id).await?;
        let existing = totp_of(&transaction, user_id).await?;
        if existing.as_ref().is_some_and(|row| row.confirmed_at.is_some()) {
            transaction.rollback().await?;
            return Err(mfa_already_enabled());
        }
        transaction
            .delete::<TotpRow>()
            .filter(TotpRow::USER_ID.eq(user_id))
            .filter(TotpRow::CONFIRMED_AT.is_null())
            .exec()
            .await?;
        let now = now();
        transaction
            .insert(TotpRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                user_id,
                secret: sealed,
                confirmed_at: Some(now),
                last_used_step: None,
                created_at: now,
                failed_attempts: 0,
                locked_until: None,
            })
            .exec()
            .await?;
        // Như `confirm_totp`: bật lớp thứ hai thì mọi phiên đang mở của người đó kết thúc (phiên mở bằng mật khẩu trước
        // đó — có thể của kẻ đã biết mật khẩu — không làm mới mãi được). Người vận hành không có phiên nào để giữ.
        let revoked = crate::session::SessionService::revoke_sessions_in(
            &transaction,
            tenant,
            &self.outbox,
            actor,
            user_id,
            None,
        )
        .await?;
        let event = events::MfaEnabled { after: events::MfaMethod { method: "totp".to_owned() } };
        let subject = events::user_subject(user_id);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(%user_id, revoked, "two-step sign-in turned on by the server operator");
        Ok(())
    }
}
