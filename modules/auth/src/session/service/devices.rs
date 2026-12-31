//! Phiên đang mở của người dùng: liệt kê, thu hồi một hay mọi phiên, đăng xuất, ghi quốc gia.

use super::*;

impl SessionService {
    /// Đăng xuất: thu hồi họ của `refresh_token`. Token lạ hay đã thu hồi cũng coi
    /// như xong — gọi lại nhiều lần vẫn cùng kết quả. Khách lấy từ token như [`refresh`].
    ///
    /// [`refresh`]: Self::refresh
    pub(crate) async fn logout(
        &self,
        request: Option<&TenantContext>,
        refresh_token: &str,
    ) -> Result<(), Error> {
        let Some((tenant, refresh_token)) =
            token::resolve(&self.tenants, request, refresh_token).await?
        else {
            return Ok(());
        };
        let tenant = &tenant;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<RefreshTokenRow>()
            .filter(RefreshTokenRow::TOKEN_HASH.eq(token::hash_refresh_token(refresh_token)))
            .one()
            .await?;
        let Some(row) = row else {
            transaction.rollback().await?;
            return Ok(());
        };
        {
            // `signed_out`: chính người giữ token sống của phiên kết thúc nó, nên token đó gửi lại sau này (tab cũ)
            // không phải dấu hiệu bị đánh cắp. Đăng xuất bằng token đã đổi rồi (`used_at`) hay đã thu hồi thì không:
            // người cầm token cũ không được tắt cảnh báo cho token đang sống của chủ. `revoke_family` chỉ đụng dòng
            // chưa thu hồi: phiên đã bị thu hồi theo đường khác (quản trị viên, đổi mật khẩu) giữ nguyên.
            lock_user(&transaction, row.user_id).await?;
            // Đọc lại SAU khoá: một lượt refresh vừa commit (Postgres) có thể đã đổi token này.
            let current = transaction
                .find::<RefreshTokenRow>()
                .filter(RefreshTokenRow::ID.eq(row.id))
                .one()
                .await?;
            let signed_out = current
                .is_some_and(|current| current.used_at.is_none() && current.revoked_at.is_none());
            revoke_family(&transaction, row.family_id, signed_out).await?;
            let event = events::SignedOut::default();
            let subject = events::user_subject(row.user_id);
            self.outbox
                .record(&transaction, tenant, Actor::user(row.user_id), subject, &event)
                .await?;
            transaction.commit().await?;
            tracing::info!(user_id = %row.user_id, "signed out");
        }
        Ok(())
    }

    /// Thu hồi mọi refresh token của người dùng (vd sau khi đổi mật khẩu). Chạy
    /// trong `connection` để đi cùng transaction của bên gọi.
    /// Bỏ mọi lượt chờ mã MFA của `user_id` trong `connection`: đổi mật khẩu thì lượt mở bằng
    /// mật khẩu cũ hết dùng được.
    pub(crate) async fn drop_mfa_challenges(
        transaction: &TenantTx,
        user_id: Uuid,
    ) -> Result<(), Error> {
        challenge::drop_for_user(transaction, user_id).await
    }

    pub(crate) async fn revoke_user(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
        // Chỉ token chưa dùng: token đã đổi lấy token mới thì không dùng lại được nữa, và bảng
        // giữ hàng nghìn dòng như vậy mỗi phiên (một dòng mỗi lần refresh). Gửi lại token đã dùng
        // vẫn bị phát hiện (dòng còn đó với `used_at`) và thu hồi cả họ.
        transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::REVOKED_AT, Some(Timestamp::now()))
            .filter(RefreshTokenRow::USER_ID.eq(user_id))
            .filter(RefreshTokenRow::USED_AT.is_null())
            .filter(RefreshTokenRow::REVOKED_AT.is_null())
            .exec()
            .await?;
        Ok(())
    }

    /// Một trang phiên còn hiệu lực của người dùng `user_id`, mới bắt đầu trước (mặc
    /// định). Mỗi phiên là refresh token còn dùng được của một họ.
    /// Ghi quốc gia gần đúng `country` (đã kiểm: hai chữ hoa ISO 3166-1) cho phiên `session_id`
    /// vừa mở. Chỉ ghi khi phiên chưa có: phiên không đổi quốc gia giữa chừng. Thông tin
    /// để người dùng nhận ra phiên, không dùng để quyết định gì — lỗi ghi thì bỏ qua ở bên gọi.
    ///
    /// Người dùng đã có phiên (còn lưu) mở từ quốc gia khác mà CHƯA phiên nào từ quốc gia này: ghi event
    /// `auth.new_country_sign_in` cùng transaction (thư cảnh báo nghe nó). Lần đăng nhập đầu, hay chưa phiên nào có quốc
    /// gia, thì không — không có gì để so.
    pub(crate) async fn note_country(
        &self,
        tenant: &TenantContext,
        session_id: Uuid,
        country: &str,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let noted = transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::COUNTRY, Some(country.to_owned()))
            .filter(RefreshTokenRow::FAMILY_ID.eq(session_id))
            .filter(RefreshTokenRow::COUNTRY.is_null())
            .exec()
            .await?;
        let owner = if noted > 0 {
            transaction
                .find::<RefreshTokenRow>()
                .filter(RefreshTokenRow::FAMILY_ID.eq(session_id))
                .one()
                .await?
                .map(|row| row.user_id)
        } else {
            None
        };
        if let Some(user_id) = owner {
            // Các phiên khác (còn lưu) của người đó: đi index (`tenant_id`, `user_id`, `family_id`).
            let others = || {
                transaction
                    .find::<RefreshTokenRow>()
                    .filter(RefreshTokenRow::USER_ID.eq(user_id))
                    .filter(RefreshTokenRow::FAMILY_ID.ne(session_id))
                    .filter(RefreshTokenRow::COUNTRY.is_not_null())
            };
            let known = others().exists().await?;
            let seen = others()
                .filter(RefreshTokenRow::COUNTRY.eq(Some(country.to_owned())))
                .exists()
                .await?;
            if known && !seen {
                let event = events::NewCountrySignIn {
                    after: events::NewCountry { session_id, country: country.to_owned() },
                };
                let subject = events::user_subject(user_id);
                self.outbox
                    .record(&transaction, tenant, Actor::user(user_id), subject, &event)
                    .await?;
            }
        }
        transaction.commit().await?;
        Ok(())
    }

    pub(crate) async fn list_sessions(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Session>, Error> {
        // Họ token sinh bằng UUIDv7 lúc đăng nhập: xếp theo `family_id` là xếp theo lúc
        // phiên bắt đầu, và mỗi họ chỉ có một token còn sống — cursor ổn định.
        let page = tenant
            .db()
            .read()
            .find::<RefreshTokenRow>()
            .filter(live_tokens(user_id, Timestamp::now()))
            .page_keyed(RefreshTokenRow::FAMILY_ID, |row| row.family_id, page)
            .await?;
        Ok(page.map(Session::from))
    }

    /// Kết thúc phiên `session_id` của người dùng `user_id` (đăng xuất một thiết bị).
    /// Access token đã cấp cho phiên đó cũng hết dùng được ngay: mỗi request kiểm phiên (`sid` trong token) còn sống
    /// (`access.rs`), phiên bị thu hồi thì 401 `auth.session_ended`.
    pub(crate) async fn revoke_session(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        session_id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng trước, như refresh: refresh đang chạy dở xong hẳn rồi mới
        // tới lượt thu hồi, nên token nó vừa cấp cũng bị thu hồi.
        lock_user(&transaction, user_id).await?;
        let revoked = transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::REVOKED_AT, Some(Timestamp::now()))
            .filter(RefreshTokenRow::USER_ID.eq(user_id))
            .filter(RefreshTokenRow::FAMILY_ID.eq(session_id))
            .filter(RefreshTokenRow::REVOKED_AT.is_null())
            .exec()
            .await?;
        if revoked == 0 {
            transaction.rollback().await?;
            return Err(session_not_found(session_id));
        }
        let event = events::SignedOut { after: Some(events::EndedSession { session_id }) };
        let subject = events::user_subject(user_id);
        self.outbox.record(&transaction, tenant, Actor::user(user_id), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, "session ended");
        Ok(())
    }

    /// Kết thúc mọi phiên của người dùng `user_id`, trừ phiên `keep` (nếu có). Trả số
    /// phiên đã kết thúc. Dùng cho "đăng xuất mọi thiết bị khác" và cho quản trị viên.
    pub(crate) async fn revoke_sessions<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        user_id: Uuid,
        keep: Option<Uuid>,
    ) -> Result<u64, Error> {
        let by = by.into();
        let actor = by.actor();
        let transaction = tenant.db().begin_write().await?;
        by.recheck(&transaction, tenant, user_id).await?;
        lock_user(&transaction, user_id).await?;
        let ended =
            Self::revoke_sessions_in(&transaction, tenant, &self.outbox, actor, user_id, keep)
                .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, sessions = ended, "sessions ended");
        Ok(ended)
    }

    /// Phần ghi của [`revoke_sessions`](Self::revoke_sessions), trong `transaction` của bên gọi — bên gọi đã khoá dòng
    /// người dùng (`lock_row_in`), như refresh: refresh đang chạy dở xong hẳn rồi mới tới lượt thu hồi, nên token nó
    /// vừa cấp cũng bị thu hồi. Bật TOTP dùng nó để kết thúc mọi phiên khác, giữ phiên đang bật.
    pub(crate) async fn revoke_sessions_in(
        transaction: &TenantTx,
        tenant: &TenantContext,
        outbox: &Outbox,
        actor: Actor,
        user_id: Uuid,
        keep: Option<Uuid>,
    ) -> Result<u64, Error> {
        let now = Timestamp::now();
        let mut live = transaction.find::<RefreshTokenRow>().filter(live_tokens(user_id, now));
        let mut revoke = transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::REVOKED_AT, Some(now))
            .filter(RefreshTokenRow::USER_ID.eq(user_id))
            .filter(RefreshTokenRow::REVOKED_AT.is_null());
        if let Some(keep) = keep {
            live = live.filter(RefreshTokenRow::FAMILY_ID.ne(keep));
            revoke = revoke.filter(RefreshTokenRow::FAMILY_ID.ne(keep));
        }
        let ended = live.count().await?.unsigned_abs();
        revoke.exec().await?;
        // Đăng xuất khắp nơi cũng cắt các client MCP người dùng đã duyệt.
        crate::oauth::revoke_user_grants_in(transaction, tenant, outbox, actor, user_id).await?;
        if ended > 0 {
            let event = events::SessionsRevoked {
                after: events::EndedSessions { count: ended, kept: keep },
            };
            let subject = events::user_subject(user_id);
            outbox.record(transaction, tenant, actor, subject, &event).await?;
        }
        Ok(ended)
    }
}

pub(super) fn session_not_found(id: Uuid) -> Error {
    Error::not_found("auth.session_not_found", "You have no active session `{id}`.")
        .with_param("id", id)
}

/// Thu hồi mọi refresh token còn chưa thu hồi của họ `family_id`; `signed_out`: phiên kết thúc vì người giữ token
/// sống của nó đăng xuất (xem `RefreshTokenRow::signed_out`).
pub(super) async fn revoke_family(
    transaction: &TenantTx,
    family_id: Uuid,
    signed_out: bool,
) -> Result<(), Error> {
    transaction
        .update::<RefreshTokenRow>()
        .set(RefreshTokenRow::REVOKED_AT, Some(Timestamp::now()))
        .set(RefreshTokenRow::SIGNED_OUT, signed_out)
        .filter(RefreshTokenRow::FAMILY_ID.eq(family_id))
        .filter(RefreshTokenRow::REVOKED_AT.is_null())
        .exec()
        .await?;
    Ok(())
}
