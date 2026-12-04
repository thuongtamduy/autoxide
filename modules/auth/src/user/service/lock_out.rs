//! Khoá hết cửa vào của một tài khoản (báo "không phải tôi", SCIM nhận tài khoản, link đăng nhập nhận tài khoản
//! chưa xác minh).

use super::*;

impl UserService {
    /// Khoá tài khoản `id` trong `transaction` khi chủ của nó báo "không phải tôi" sau một lần
    /// đổi email (`email_report.rs`): kẻ chiếm đã biết mật khẩu (đổi email cần nó) và có thể đã
    /// gắn MFA hay passkey của nó. Bỏ mật khẩu (không đăng nhập bằng mật khẩu được nữa; chủ
    /// tài khoản đặt lại qua mail), thu hồi mọi phiên, refresh token, API key, passkey, mọi
    /// token xác minh email / đặt lại mật khẩu / link đăng nhập / xác nhận lại, liên kết nhà
    /// cung cấp ngoài, và tắt TOTP kèm recovery code.
    pub(crate) async fn lock_out_in(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        self.lock_out_since_in(tenant, transaction, actor, id, None).await
    }

    /// Như [`lock_out_in`](Self::lock_out_in); có `since` thì giữ TOTP đã bật trước `since` (chỉ gỡ TOTP bật, và
    /// recovery code sinh, từ `since` trở đi), và — khi passkey là yếu tố thứ hai duy nhất của role đòi MFA
    /// (`role::passkey_required_on`) — giữ passkey thêm trước `since`. Dùng khi báo "không phải tôi" (`since` = lúc đổi email): gỡ cả TOTP
    /// có trước lần đổi thì người giữ hộp thư CŨ (có thể chính là lý do chủ đổi email) báo, đặt lại mật khẩu qua
    /// mail rồi vào thẳng, không cần mã. TOTP giữ lại chỉ là yếu tố thứ hai: không có mật khẩu, passkey hay phiên
    /// thì không ai vào được bằng nó; nếu nó là của kẻ chiếm, chủ nhờ quản trị viên tắt MFA.
    pub(crate) async fn lock_out_since_in(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        actor: Actor,
        id: Uuid,
        since: Option<Timestamp>,
    ) -> Result<(), Error> {
        transaction
            .update::<UserRow>()
            .set(UserRow::PASSWORD_HASH, None)
            .set(UserRow::UPDATED_AT, now())
            .filter(UserRow::ID.eq(id))
            .exec()
            .await?;
        SessionService::revoke_user(transaction, id).await?;
        SessionService::drop_mfa_challenges(transaction, id).await?;
        crate::passkey::drop_ceremonies_in(transaction, id).await?;
        let outbox = &self.outbox;
        match since {
            Some(since) => {
                // Passkey là yếu tố thứ hai duy nhất của role đòi MFA: giữ passkey có trước `since` như TOTP.
                // Gỡ thì người giữ hộp thư cũ đặt lại mật khẩu rồi vào bằng mật khẩu, role đòi MFA hết chặn.
                if crate::role::passkey_required_on(transaction, id).await? {
                    crate::passkey::remove_added_since_in(
                        transaction,
                        tenant,
                        outbox,
                        actor,
                        id,
                        since,
                    )
                    .await?;
                } else {
                    crate::passkey::remove_all_in(transaction, tenant, outbox, actor, id, false)
                        .await?;
                }
                crate::mfa::remove_added_since_in(transaction, tenant, outbox, actor, id, since)
                    .await?;
            }
            None => {
                crate::passkey::remove_all_in(transaction, tenant, outbox, actor, id, false)
                    .await?;
                crate::mfa::remove_in(transaction, tenant, outbox, actor, id, false).await?;
            }
        }
        crate::api_key::revoke_all_in(transaction, tenant, outbox, actor, id).await?;
        let subject = id.to_string();
        // Link đăng nhập và token xác nhận lại đang chờ cũng là cửa vào của kẻ chiếm (link gửi tới
        // email của nó trước khi bị khoá); liên kết nhà cung cấp ngoài nó đã gắn cũng vậy — gỡ như
        // đặt lại mật khẩu kiểu `Recovery` (rà soát bảo mật 2026-11).
        for purpose in ["email_verification", "password_reset", "login_link", "reauth"] {
            OneTimeTokens::new("auth").revoke(transaction, tenant, purpose, &subject).await?;
        }
        self.forget_identities(transaction, tenant, actor, id).await?;
        revoke_durable_grants_in(transaction, tenant, &self.outbox, actor, id, "locked_out")
            .await?;
        Ok(())
    }
}

/// Khoá dòng `auth_user` của `id` trong `transaction` (`SELECT … FOR UPDATE`; SQLite ghi tuần tự sẵn): việc thêm
/// yếu tố thứ hai và việc gỡ cửa vào của tài khoản (link đăng nhập nhận tài khoản chưa xác minh) xét lần lượt.
pub(crate) async fn lock_row_in(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    transaction.find::<UserRow>().filter(UserRow::ID.eq(id)).for_update().one().await?;
    Ok(())
}
