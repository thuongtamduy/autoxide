//! Khoá hết cửa vào của một tài khoản (báo "không phải tôi", SCIM nhận tài khoản, link đăng nhập nhận tài khoản
//! chưa xác minh), và thu hồi thứ tài khoản đã dựng để làm thay nó.

use super::*;

impl UserService {
    /// Kết thúc trong `transaction` mọi lần kích hoạt role còn sống của tài khoản `id` và rút chia sẻ người đó làm lúc
    /// giữ quyền tạm (`Shares::withdraw_temporary`): tài khoản bị xoá, tắt, khoá hết cửa vào hay cho nghỉ qua SCIM thì
    /// quyền tạm không sống tiếp tới hạn (bật lại tài khoản không làm nó sống lại). Gọi sau khi khoá dòng người dùng,
    /// trước lệnh nào khác đụng dòng chia sẻ (thứ tự khoá: người dùng → lần kích hoạt → khoá ghi chia sẻ).
    pub(crate) async fn end_temporary_access(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        let shares = self.shares.as_deref();
        crate::role::activation::end_all_of_user(
            transaction,
            tenant,
            &self.outbox,
            shares,
            actor,
            id,
        )
        .await
    }

    /// Như [`end_temporary_access`](Self::end_temporary_access) khi tài khoản `id` vừa mất yếu tố thứ hai cuối cùng
    /// (bên gọi đã khoá dòng người dùng rồi gỡ passkey / TOTP trong `transaction`); còn yếu tố khác thì không làm gì.
    pub(crate) async fn end_temporary_access_if_no_second_factor(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        let shares = self.shares.as_deref();
        crate::role::activation::end_if_second_factor_lost(
            transaction,
            tenant,
            &self.outbox,
            shares,
            actor,
            id,
        )
        .await
    }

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
        self.lock_out_keeping_in(tenant, transaction, actor, id, false).await
    }

    /// Như [`lock_out_in`](Self::lock_out_in); `keep_second_factor` (báo "không phải tôi" sau đổi email) thì KHÔNG
    /// gỡ TOTP, và KHÔNG gỡ passkey khi passkey là yếu tố thứ hai duy nhất của role đòi MFA
    /// (`role::passkey_required_on`) — dù thêm trước hay sau lần đổi. Vì người giữ hộp thư CŨ (có thể chính là lý do
    /// chủ đổi email) cũng báo được: gỡ yếu tố thứ hai thì người đó đặt lại mật khẩu qua mail rồi vào thẳng, không
    /// cần mã. TOTP chỉ là yếu tố thứ hai: không có mật khẩu, passkey hay phiên thì không ai vào được bằng nó; nếu nó
    /// là của kẻ chiếm, chủ nhờ quản trị viên tắt MFA. Passkey giữ lại mà là của kẻ chiếm thì chủ đăng nhập bằng
    /// passkey của mình rồi gỡ nó.
    pub(crate) async fn lock_out_keeping_in(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        actor: Actor,
        id: Uuid,
        keep_second_factor: bool,
    ) -> Result<(), Error> {
        transaction
            .update::<UserRow>()
            .set(UserRow::PASSWORD_HASH, None)
            .set(UserRow::UPDATED_AT, Timestamp::now())
            .filter(UserRow::ID.eq(id))
            .exec()
            .await?;
        SessionService::revoke_user(transaction, id).await?;
        self.end_temporary_access(transaction, tenant, actor, id).await?;
        // Link đăng nhập và token xác nhận lại đang chờ cũng là cửa vào của kẻ chiếm (link gửi tới email của nó trước
        // khi bị khoá).
        revoke_pending_in(transaction, tenant, id).await?;
        let outbox = &self.outbox;
        if !keep_second_factor {
            crate::mfa::remove_in(transaction, tenant, outbox, actor, id, false).await?;
        }
        // TOTP còn (giữ lại) thì nó canh cửa: passkey gỡ như thường.
        let all_staff = self.mfa_policy().all_staff(tenant).await?;
        if !(keep_second_factor
            && crate::role::passkey_required_on(transaction, id, all_staff).await?)
        {
            crate::passkey::remove_all_in(transaction, tenant, outbox, actor, id, false).await?;
        }
        crate::api_key::revoke_all_in(transaction, tenant, outbox, actor, id).await?;
        revoke_durable_grants_in(transaction, tenant, &self.outbox, actor, id, "locked_out")
            .await?;
        // Liên kết nhà cung cấp ngoài kẻ chiếm đã gắn: gỡ như đặt lại mật khẩu kiểu `Recovery`.
        self.forget_identities(transaction, tenant, actor, id).await?;
        // Số điện thoại kẻ chiếm đã gắn (và xác minh bằng máy của nó): không để SMS của tài khoản tiếp tục tới nó.
        crate::phone::remove_in(transaction, tenant, outbox, actor, id, "locked_out").await?;
        // Danh tính kẻ chiếm có thể đã gắn là của nó, không phải của chủ: chủ xác thực lại.
        let reason = crate::identity_verification::LOCKED_OUT;
        crate::identity_verification::remove_in(
            transaction,
            tenant,
            outbox,
            actor,
            id,
            reason,
            |_| true,
        )
        .await?;
        // Sau cùng: bên kia giữ khoá của nó tới lúc commit, nên giữ càng ngắn càng tốt.
        if let Some(lock_out) =
            self.lock_out.as_ref().map(|later| later.get()).transpose()?.flatten()
        {
            lock_out.locked_out(transaction, tenant, id).await?;
        }
        Ok(())
    }
}

/// Thu hồi các uỷ quyền BỀN tài khoản `id` đã tạo — thứ có sức mạnh đo bằng quyền hiện tại (hay
/// sau này) của tài khoản: token SCIM nó tạo, và vai "người cấu hình" của nhà cung cấp đăng nhập ngoài
/// (tự liên kết). Gọi ở mọi đường khoá hết cửa vào (`lock_out_in`, nhận lại tài khoản chưa xác minh)
/// và khi khoá tài khoản — không thì mở khoá lại làm chúng sống lại.
///
/// Ghi thêm event `auth.access_revoked` (hợp đồng `autoxide_kernel::unstable::accounts::ACCESS_REVOKED`, lý do `reason`):
/// module khác dừng thứ tài khoản dựng để làm thay nó (luật tự động của `automations`) mà không đọc bảng của
/// `auth`.
pub(crate) async fn revoke_durable_grants_in(
    connection: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    actor: Actor,
    id: Uuid,
    reason: &'static str,
) -> Result<(), Error> {
    crate::scim::revoke_created_by_in(connection, tenant, outbox, actor, id).await?;
    crate::oidc::provider::forget_configurer_in(connection, tenant, outbox, actor, id).await?;
    // Client MCP người dùng đã duyệt cũng làm thay họ.
    crate::oauth::revoke_user_grants_in(connection, tenant, outbox, actor, id).await?;
    let event = events::AccessRevoked {
        after: events::RevokedAccess { user_id: id, reason: reason.to_owned() },
    };
    outbox.record(connection, tenant, actor, events::user_subject(id), &event).await
}

/// Loại token một lần (`auth_tokens`) mà chủ (`subject`) là ID tài khoản và mở được một cửa vào: đặt lại mật khẩu,
/// link đăng nhập, xác nhận lại, xác minh / đổi email.
const PENDING_PURPOSES: [&str; 4] =
    ["email_verification", "password_reset", "login_link", "reauth"];

/// Thu hồi mọi thứ ĐANG CHỜ của tài khoản `id` trong `transaction` — đổi / đặt lại mật khẩu, khoá tài khoản: token
/// một lần ([`PENDING_PURPOSES`]), lượt chờ mã MFA, nghi thức passkey đang dở, mã đồng ý "xem như" chưa dùng. Thứ
/// phát trước lần đó không dùng được sau nó. Phiên và quyền đã cấp do bên gọi thu hồi theo chính sách của mình.
pub(crate) async fn revoke_pending_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<(), Error> {
    SessionService::drop_mfa_challenges(transaction, id).await?;
    crate::passkey::drop_ceremonies_in(transaction, id).await?;
    crate::view_as::drop_consents_in(transaction, id).await?;
    let subject = id.to_string();
    for purpose in PENDING_PURPOSES {
        OneTimeTokens::new("auth").revoke(transaction, tenant, purpose, &subject).await?;
    }
    Ok(())
}

/// Khoá dòng `auth_user` của `id` trong `transaction` (`SELECT … FOR UPDATE`; SQLite ghi tuần tự sẵn): việc thêm
/// yếu tố thứ hai và việc gỡ cửa vào của tài khoản (link đăng nhập nhận tài khoản chưa xác minh) xét lần lượt.
pub(crate) async fn lock_row_in(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    transaction.find::<UserRow>().filter(UserRow::ID.eq(id)).for_update().one().await?;
    Ok(())
}
