//! Xoay vòng refresh token và phát hiện dùng lại (thu hồi cả họ phiên).

use super::*;

impl SessionService {
    /// Đổi refresh token lấy cặp token mới. Refresh token cũ hết dùng được. Khách lấy từ token
    /// (`request`: khách của request, nếu xác định được — xem [`token::resolve`]).
    pub(crate) async fn refresh(
        &self,
        request: Option<&TenantContext>,
        refresh_token: &str,
    ) -> Result<Tokens, Error> {
        let Some((tenant, raw)) = token::resolve(&self.tenants, request, refresh_token).await?
        else {
            return Err(invalid_refresh_token());
        };
        self.refresh_in(&tenant, raw).await
    }

    pub(super) async fn refresh_in(
        &self,
        tenant: &TenantContext,
        refresh_token: &str,
    ) -> Result<Tokens, Error> {
        let now = Timestamp::now();
        // Đọc trên kết nối ghi: token vừa cấp có thể chưa kịp sang read replica.
        let read = tenant.db().begin_write().await?;
        let row = read
            .find::<RefreshTokenRow>()
            .filter(RefreshTokenRow::TOKEN_HASH.eq(token::hash_refresh_token(refresh_token)))
            .one()
            .await?;
        read.commit().await?;
        let row = row.ok_or_else(invalid_refresh_token)?;
        // Kiểm "đã dùng" TRƯỚC "đã thu hồi": token đã dùng luôn bị báo là dùng lại,
        // kể cả khi một request đồng thời khác vừa thu hồi cả họ — client nhận cùng
        // một mã cho cùng một tình huống.
        if row.used_at.is_some() {
            return Err(self.reuse_detected(tenant, &row).await);
        }
        if row.revoked_at.is_some() {
            // Phiên đã bị kết thúc mà token chưa hết hạn vẫn được gửi tới: có thể token đã bị lấy cắp (chủ đổi mật khẩu,
            // kết thúc phiên lạ, quản trị viên thu hồi). Không báo khi chính người giữ token đã đăng xuất bằng nó (tab
            // cũ làm mới sau đăng xuất là chuyện thường), hay token đã hết hạn (thiết bị để lâu không dùng). Client nhận
            // cùng một lỗi như trước: không lộ token này thuộc phiên đã kết thúc vì sao.
            if !row.signed_out && row.expires_at > now {
                // Phiên quá hạn tuyệt đối (khách vừa siết hạn, `expire_family`): kết thúc theo chính sách, không phải
                // dấu hiệu bị đánh cắp.
                // Đọc hạn lỗi: coi như chưa quá hạn (báo thừa hơn bỏ sót), client vẫn nhận 401.
                let within = match self.session_limits(tenant).await {
                    Ok((_, max)) => session_started(&row) + max > now,
                    Err(error) => {
                        tracing::warn!(error = %error, "could not read the session lifetime");
                        true
                    }
                };
                if within {
                    self.revoked_token_used(tenant, &row).await;
                }
            }
            return Err(invalid_refresh_token());
        }
        // Hạn tuyệt đối tính từ lần đăng nhập mở phiên: refresh không kéo dài phiên quá mốc này. Đọc hạn ở mỗi lượt
        // nên khách vừa siết `auth.session_max_days` thì phiên đang mở theo ngay ở lần refresh kế. Kiểm TRƯỚC hạn của
        // chính token: token cuối của phiên hết hạn đúng ở mốc, nên refresh sau mốc nhận mã riêng và họ bị thu hồi.
        let (ttl, max) = self.session_limits(tenant).await?;
        let started_at = session_started(&row);
        let deadline = started_at + max;
        if deadline <= now {
            let transaction = tenant.db().begin_write().await?;
            self.expire_family(&transaction, tenant, row.user_id, row.family_id).await?;
            transaction.commit().await?;
            return Err(session_expired());
        }
        if row.expires_at <= now {
            return Err(invalid_refresh_token());
        }
        let user = self.users.get(tenant, row.user_id).await?.ok_or_else(invalid_refresh_token)?;
        if !user.is_active() {
            end_family(tenant, row.user_id, row.family_id).await?;
            return Err(crate::user::user_disabled());
        }

        let expires_at = (now + ttl).min(deadline);
        let authenticated_at = row.authenticated_at.unwrap_or(started_at);
        let multi_factor = row.authenticated_acr.as_deref()
            == Some(autoxide_kernel::unstable::access::ACR_MULTI_FACTOR);
        let session = SessionDetails {
            started_at,
            authenticated_at,
            multi_factor,
            user_agent: row.user_agent.clone(),
            sign_in_method: row.sign_in_method.clone(),
            country: row.country.clone(),
        };
        let (new_token, new_row) =
            new_refresh_token(tenant, user.id, row.family_id, now, expires_at, session)?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng TRƯỚC (Postgres khoá dòng này tới hết transaction): đổi mật
        // khẩu hay khoá tài khoản cũng ghi dòng này trước khi thu hồi phiên, nên hai việc
        // nối đuôi nhau — token mới không lọt qua lệnh thu hồi. Tài khoản vừa bị
        // khoá thì dừng ở đây.
        if !lock_active_user(&transaction, user.id).await? {
            transaction.rollback().await?;
            end_family(tenant, row.user_id, row.family_id).await?;
            return Err(crate::user::user_disabled());
        }
        // Đánh dấu "đã dùng" CÓ ĐIỀU KIỆN: hai request cùng đổi một token thì chỉ một
        // bên cập nhật được dòng này (database khoá dòng), bên kia thấy 0 dòng.
        let claimed = transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::USED_AT, Some(now))
            .filter(RefreshTokenRow::ID.eq(row.id))
            .filter(RefreshTokenRow::USED_AT.is_null())
            .filter(RefreshTokenRow::REVOKED_AT.is_null())
            .exec()
            .await?;
        if claimed == 0 {
            transaction.rollback().await?;
            // Thua cuộc đua: lượt khác vừa đổi token này (dùng lại) hay vừa thu hồi phiên (đăng xuất, thu hồi) — đọc lại
            // để biết. Thu hồi đồng thời không phải dấu hiệu bị đánh cắp: chỉ báo phiên đã kết thúc.
            let fresh = tenant
                .db()
                .read_latest()
                .find::<RefreshTokenRow>()
                .filter(RefreshTokenRow::ID.eq(row.id))
                .one()
                .await?;
            if let Some(fresh) = fresh.filter(|fresh| fresh.used_at.is_none()) {
                // Bị thu hồi đúng lúc này mà không phải do người giữ token đăng xuất: báo như mọi lần gửi token của phiên
                // đã kết thúc (hạn tuyệt đối đã kiểm ở trên).
                if fresh.revoked_at.is_some() && !fresh.signed_out {
                    self.revoked_token_used(tenant, &fresh).await;
                }
                return Err(invalid_refresh_token());
            }
            return Err(self.reuse_detected(tenant, &row).await);
        }
        transaction.insert(new_row).exec().await?;
        transaction.commit().await?;
        let session =
            Stamp { id: row.family_id, authenticated_at, multi_factor, ends_at: expires_at };
        self.tokens(tenant, user.id, session, &new_token, expires_at, now).await
    }

    /// Thu hồi cả họ của `row` và trả lỗi báo token bị dùng lại.
    /// Phiên `session` của người dùng `user_id` vừa xác nhận lại danh tính (`POST /me/reauth`, bước
    /// 54 P5): ghi lần xác thực mới vào dòng refresh token còn dùng được của phiên (refresh sau đó
    /// giữ nó) và cấp ngay một access token mang `auth_time` mới.
    pub(crate) async fn reconfirm(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        session: Uuid,
        multi_factor: bool,
    ) -> Result<String, Error> {
        let now = Timestamp::now();
        // Đọc cài đặt khách TRƯỚC transaction ghi: transaction ngắn.
        let (_, max) = self.session_limits(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        // Dòng refresh token còn dùng được của phiên (mỗi phiên đúng một dòng): lấy mốc của phiên để access token mới
        // không sống quá nó. Phiên đã hết hạn thì cũng coi như đã kết thúc.
        let live = transaction
            .find::<RefreshTokenRow>()
            .filter(RefreshTokenRow::FAMILY_ID.eq(session))
            .filter(RefreshTokenRow::USER_ID.eq(user_id))
            .filter(RefreshTokenRow::USED_AT.is_null())
            .filter(RefreshTokenRow::REVOKED_AT.is_null())
            .filter(RefreshTokenRow::EXPIRES_AT.gt(now))
            .one()
            .await?;
        let Some(live) = live else {
            transaction.rollback().await?;
            // Phiên đã kết thúc (đăng xuất, thu hồi, hết hạn): không cấp token mới cho nó.
            return Err(crate::token::invalid_token());
        };
        // Xác nhận lại không kéo dài phiên: quá mốc (khách vừa siết hạn) thì kết thúc phiên như lúc refresh.
        let deadline = session_started(&live) + max;
        if deadline <= now {
            self.expire_family(&transaction, tenant, user_id, session).await?;
            transaction.commit().await?;
            return Err(session_expired());
        }
        // Cập nhật theo HỌ như trước (không theo id dòng vừa đọc): một lượt refresh commit chen giữa thì câu này vẫn
        // gặp dòng mới của họ (Postgres xét lại theo ảnh chụp của câu), không báo nhầm là phiên đã kết thúc.
        let updated = transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::AUTHENTICATED_AT, Some(now))
            .set(RefreshTokenRow::AUTHENTICATED_ACR, Some(super::acr(multi_factor).to_owned()))
            .filter(RefreshTokenRow::FAMILY_ID.eq(session))
            .filter(RefreshTokenRow::USER_ID.eq(user_id))
            .filter(RefreshTokenRow::USED_AT.is_null())
            .filter(RefreshTokenRow::REVOKED_AT.is_null())
            .exec()
            .await?;
        transaction.commit().await?;
        if updated == 0 {
            return Err(crate::token::invalid_token());
        }
        // Dòng mới của một lượt refresh chen giữa có hạn không trước hạn dòng đã đọc, và mọi dòng đều không quá mốc.
        let ends_at = live.expires_at.min(deadline);
        let stamp = Stamp { id: session, authenticated_at: now, multi_factor, ends_at };
        self.access_tokens.issue(tenant.id(), user_id, now, stamp).await
    }

    /// Kết thúc họ `family_id` vì đã quá hạn tuyệt đối, trong `transaction` của bên gọi, kèm event `auth.session_expired`
    /// (audit biết phiên kết thúc vì sao, cùng transaction với lần thu hồi).
    async fn expire_family(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        user_id: Uuid,
        family_id: Uuid,
    ) -> Result<(), Error> {
        revoke_family_locked(transaction, user_id, family_id).await?;
        tracing::info!(user_id = %user_id, family_id = %family_id, "session reached its absolute lifetime");
        let event =
            events::SessionExpired { after: events::EndedSession { session_id: family_id } };
        let subject = events::user_subject(user_id);
        self.outbox.record(transaction, tenant, Actor::system(), subject, &event).await
    }

    /// Ghi event `auth.revoked_refresh_token_used` cho token của phiên đã kết thúc (thư cảnh báo tới chủ tài khoản).
    /// Cố gắng: ghi lỗi (database bận) thì chỉ log, client vẫn nhận 401 như mọi token hết dùng được — không thì client
    /// thấy lỗi tạm thời và thử lại thay vì đăng nhập lại. Mỗi phiên tối đa một event mỗi giờ: client cũ (hay kẻ cầm
    /// token) gửi lại liên tục không làm phình bảng event; thư cảnh báo cũng chỉ một thư mỗi giờ.
    async fn revoked_token_used(&self, tenant: &TenantContext, row: &RefreshTokenRow) {
        tracing::warn!(
            user_id = %row.user_id,
            family_id = %row.family_id,
            "refresh token of an ended session was sent again"
        );
        let recorded = async {
            let limiter = autoxide_kernel::unstable::throttle::Throttle::new(
                "auth",
                1,
                std::time::Duration::from_secs(3600),
            )?;
            let key = format!("revoked-use:{}", row.family_id);
            if limiter.take(tenant, &key, 1).await?.granted == 0 {
                return Ok(());
            }
            let written = async {
                let transaction = tenant.db().begin_write().await?;
                let event = events::RevokedRefreshTokenUsed {
                    after: events::EndedSession { session_id: row.family_id },
                };
                let subject = events::user_subject(row.user_id);
                self.outbox
                    .record(&transaction, tenant, Actor::user(row.user_id), subject, &event)
                    .await?;
                transaction.commit().await
            }
            .await;
            // Ghi lỗi thì trả suất: lần gửi lại sau vẫn ghi được event.
            if written.is_err() {
                limiter.clear(tenant, &key).await?;
            }
            written
        }
        .await;
        if let Err(error) = recorded {
            tracing::warn!(user_id = %row.user_id, error = %error, "could not record the ended-session alert");
        }
    }

    pub(super) async fn reuse_detected(
        &self,
        tenant: &TenantContext,
        row: &RefreshTokenRow,
    ) -> Error {
        tracing::warn!(
            user_id = %row.user_id,
            family_id = %row.family_id,
            "refresh token reused; revoking the whole session"
        );
        let ended = async {
            let transaction = tenant.db().begin_write().await?;
            revoke_family_locked(&transaction, row.user_id, row.family_id).await?;
            // Mang ID phiên: thư cảnh báo tới chủ tài khoản nêu quốc gia lúc mở phiên đó.
            let event = events::RefreshTokenReused {
                after: events::EndedSession { session_id: row.family_id },
            };
            let subject = events::user_subject(row.user_id);
            self.outbox
                .record(&transaction, tenant, Actor::user(row.user_id), subject, &event)
                .await?;
            transaction.commit().await?;
            Ok::<(), Error>(())
        }
        .await;
        if let Err(error) = ended {
            return error;
        }
        Error::unauthenticated(
            "auth.refresh_token_reused",
            "This refresh token was already used. The session has been ended for safety; sign \
             in again. Use each refresh token once and keep only the newest one.",
        )
    }
}

pub(super) fn invalid_refresh_token() -> Error {
    Error::unauthenticated("auth.invalid_refresh_token", "Your session has ended. Sign in again.")
}

/// Lúc phiên của `row` bắt đầu. Dòng cũ chưa có `session_started_at` lấy lúc cấp chính dòng đó; refresh ghi mốc ấy vào
/// token mới, nên phiên cũ cũng hết hạn sau tối đa một hạn phiên.
fn session_started(row: &RefreshTokenRow) -> Timestamp {
    row.session_started_at.unwrap_or(row.created_at)
}

/// Phiên đã sống hết hạn tuyệt đối (`AUTOXIDE_AUTH_SESSION_MAX_DAYS`, `auth.session_max_days`).
pub(super) fn session_expired() -> Error {
    Error::unauthenticated(
        "auth.session_expired",
        "This session has reached its maximum lifetime. Sign in again to continue.",
    )
}

/// Thu hồi họ `family_id` của người dùng `user_id` trong một transaction riêng, sau khi khoá dòng người dùng (xem
/// [`revoke_family_locked`]).
async fn end_family(tenant: &TenantContext, user_id: Uuid, family_id: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    revoke_family_locked(&transaction, user_id, family_id).await?;
    transaction.commit().await
}

/// Thu hồi họ `family_id` SAU KHI khoá dòng người dùng `user_id`. Refresh cũng khoá dòng này trước khi đánh dấu token cũ
/// và ghi token mới, nên thu hồi chạy đồng thời với một lượt refresh của cùng họ đợi lượt đó commit rồi mới chạy câu
/// thu hồi — thấy luôn token lượt đó vừa ghi. Không khoá thì trên Postgres (READ COMMITTED) câu thu hồi chỉ chờ dòng
/// token cũ rồi xét lại nó; token mới không có trong ảnh chụp của câu, sống sót, và phiên vừa đăng xuất (hay vừa bị
/// phát hiện dùng lại) vẫn dùng được. SQLite vốn chỉ một bên ghi nên không gặp.
pub(super) async fn revoke_family_locked(
    transaction: &TenantTx,
    user_id: Uuid,
    family_id: Uuid,
) -> Result<(), Error> {
    lock_user(transaction, user_id).await?;
    revoke_family(transaction, family_id, false).await
}
