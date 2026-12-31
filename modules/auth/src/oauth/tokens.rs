//! `/token`, `/revoke` và kiểm access token OAuth ở mỗi request.
//!
//! - Đổi mã: mã dùng một lần, sống 60 giây; kiểm PKCE (`S256`), `client_id`, `redirect_uri`, `resource`. Mã dùng lại
//!   (bị đánh cắp và dùng trước) → thu hồi cả grant và mọi token đã sinh từ nó (OAuth 2.1 §4.1.3).
//! - Refresh token xoay vòng mỗi lần dùng. Dùng lại refresh token cũ → thu hồi cả grant, không ân hạn (RFC 9700
//!   §4.14.2): kẻ trộm dùng trước thì người thật gửi lại cũng bị coi là dùng lại; client phải làm mới tuần tự. Gửi
//!   lại token đã xoay vòng SAU khi grant đã bị thu hồi (người dùng, quản trị…) cũng cảnh báo, nhờ dấu vết băm giữ lúc
//!   thu hồi.
//! - Mọi câu "đánh dấu đã dùng" là MỘT câu `UPDATE … WHERE used_at IS NULL`: hai request đồng thời, đúng một thắng
//!   trên cả hai database.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::Schema;
use autoxide_kernel::secret::random_token;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::OAuthAccess;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::consent::CODE_PREFIX;
use super::entity::{GrantRow, RevokedTokenRow, TokenRow};
use super::{OAuthError, OAuthService, token_digest};

/// Tiền tố của access token và refresh token.
pub(crate) const ACCESS_PREFIX: &str = "axo1_";
pub(crate) const REFRESH_PREFIX: &str = "axr1_";
/// Giá trị cột `kind`.
pub(crate) const CODE: &str = "code";
const ACCESS: &str = "access";
pub(super) const REFRESH: &str = "refresh";
/// Ghi `last_used_at` của grant thưa nhất mỗi chừng này.
const TOUCH_EVERY: Duration = Duration::from_secs(60);

/// Thân `POST /oauth/token` (`application/x-www-form-urlencoded`, OAuth 2.1 §3.2.2).
#[derive(Debug, Default, Deserialize, Schema)]
#[schema(as = OAuthTokenRequest)]
pub(crate) struct TokenForm {
    /// `authorization_code`, `refresh_token` or `urn:ietf:params:oauth:grant-type:token-exchange` (RFC 8693).
    pub grant_type: Option<String>,
    /// The code from the redirect (`authorization_code`).
    #[schema(write_only)]
    pub code: Option<String>,
    /// The PKCE verifier of the request (`authorization_code`).
    #[schema(write_only)]
    pub code_verifier: Option<String>,
    /// The same `redirect_uri` as in the authorization request (`authorization_code`).
    pub redirect_uri: Option<String>,
    /// The refresh token (`refresh_token`).
    #[schema(write_only)]
    pub refresh_token: Option<String>,
    /// The client's `client_id`.
    pub client_id: Option<String>,
    /// The resource, as in the authorization request (RFC 8707). Optional; when sent it must match.
    pub resource: Option<String>,
    /// Ignored when it lists only permissions of the approval; a token never carries more than was approved. Required
    /// for a token exchange: the permissions the new token carries, a subset of the `subject_token`'s.
    pub scope: Option<String>,
    /// The access token to exchange for a narrower one (token exchange).
    #[schema(write_only)]
    pub subject_token: Option<String>,
    /// Always `urn:ietf:params:oauth:token-type:access_token` (token exchange).
    pub subject_token_type: Option<String>,
    /// Optional; only `urn:ietf:params:oauth:token-type:access_token` (token exchange).
    pub requested_token_type: Option<String>,
    /// Optional (token exchange): when sent, it must be the original token's resource, like `resource`.
    pub audience: Option<String>,
    /// Not supported (token exchange); name the agent with `actor_name`.
    #[schema(write_only)]
    pub actor_token: Option<String>,
    /// Name of the agent that receives the exchanged token, 1 to 100 characters, shown in the person's list of
    /// approvals and in logs; defaults to `agent` (token exchange; an Autoxide extension parameter).
    pub actor_name: Option<String>,
}

/// Body of `POST /oauth/revoke` (`application/x-www-form-urlencoded`, RFC 7009 §2.1). `token_type_hint` is accepted
/// and ignored.
#[derive(Debug, Default, Deserialize, Schema)]
#[schema(as = OAuthRevokeRequest)]
pub(crate) struct RevokeForm {
    /// The access token or refresh token to revoke.
    #[schema(write_only)]
    pub token: Option<String>,
    /// The client's `client_id`.
    pub client_id: Option<String>,
}

/// Successful token response (OAuth 2.1 §3.2.3).
#[derive(Debug, Serialize, Schema)]
#[schema(as = OAuthTokenResponse)]
pub(crate) struct TokenResponse {
    /// Send it as `Authorization: Bearer <access_token>`.
    pub access_token: String,
    /// Always `Bearer`.
    pub token_type: &'static str,
    /// Seconds until the access token expires.
    pub expires_in: i64,
    /// Use once with `grant_type=refresh_token` to get new tokens; every use returns a new one. Not returned by a token
    /// exchange: an exchanged token cannot be refreshed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// The permissions granted, space-separated.
    pub scope: String,
    /// Token exchange only: `urn:ietf:params:oauth:token-type:access_token` (RFC 8693 §2.2.1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issued_token_type: Option<&'static str>,
}

/// Khách ghi trong token; sai dạng → `None`.
fn tenant_of(token: &str, prefix: &str) -> Option<TenantId> {
    OAuthService::tenant_in(token, prefix)
}

impl OAuthService {
    /// Khách trong mã / token: phải còn phục vụ. Không đòi khách ghi được: đổi mã và xoay refresh token là ghi sổ của chính
    /// credential, cho ở khách chỉ đọc như `/login`, `/refresh` (client vẫn đọc, xuất được dữ liệu).
    pub(super) async fn tenant(&self, id: TenantId) -> Result<TenantContext, OAuthError> {
        let tenant = self
            .tenants
            .open_other_tenant(id, &crate::cross_tenant::CREDENTIAL_TENANT)
            .await
            // Chỉ khách không có là token sai. Sổ khách chưa đọc được (database bận) là lỗi tạm: báo `invalid_grant` thì client bỏ
            // luôn một token còn tốt.
            .map_err(|error| match error.kind() {
                autoxide_kernel::error::ErrorKind::NotFound => {
                    OAuthError::invalid_grant("The code or token is not valid.")
                }
                _ => error.into(),
            })?;
        autoxide_kernel::unstable::tenancy::ensure_serving(&tenant)
            .map_err(|_| OAuthError::invalid_grant("The code or token is not valid."))?;
        Ok(tenant)
    }

    /// `POST /oauth/token`.
    pub(crate) async fn token(&self, form: TokenForm) -> Result<TokenResponse, OAuthError> {
        match form.grant_type.as_deref() {
            Some("authorization_code") => self.exchange_code(form).await,
            Some("refresh_token") => self.refresh(form).await,
            Some(super::exchange::GRANT_TYPE) => self.exchange_token(form).await,
            Some(_) => Err(OAuthError::new(
                400,
                "unsupported_grant_type",
                "grant_type must be `authorization_code`, `refresh_token` or \
                 `urn:ietf:params:oauth:grant-type:token-exchange`.",
            )),
            None => Err(OAuthError::invalid_request("grant_type is missing.")),
        }
    }

    async fn exchange_code(&self, form: TokenForm) -> Result<TokenResponse, OAuthError> {
        let code =
            form.code.as_deref().ok_or_else(|| OAuthError::invalid_request("code is missing."))?;
        let verifier = form.code_verifier.as_deref().ok_or_else(|| {
            OAuthError::invalid_request("code_verifier is missing (PKCE is required).")
        })?;
        let client_id = form
            .client_id
            .as_deref()
            .ok_or_else(|| OAuthError::invalid_request("client_id is missing."))?;
        let invalid =
            || OAuthError::invalid_grant("The code is not valid, has expired or was already used.");
        let tenant = self.tenant(tenant_of(code, CODE_PREFIX).ok_or_else(invalid)?).await?;
        let secret = code.get(CODE_PREFIX.len() + 33..).unwrap_or_default();
        // MỘT transaction từ lúc đánh dấu mã đã dùng tới lúc ghi token mới: hỏng giữa chừng (database bận) thì mã còn nguyên và
        // client gửi lại được; không thì lần gửi lại bị coi là dùng lại mã. Lần đổi sai (PKCE, client…) vẫn đốt mã: commit rồi từ
        // chối. Giữ grant TRƯỚC khi đụng dòng token, cùng thứ tự với lệnh thu hồi (grant, rồi token), không khoá chéo trên Postgres.
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<TokenRow>()
            .filter(TokenRow::TOKEN_HASH.eq(token_digest(secret)))
            .filter(TokenRow::KIND.eq(CODE.to_owned()))
            .one()
            .await?
            .ok_or_else(invalid)?;
        let now = Timestamp::now();
        let held = hold_grant(&transaction, row.grant_id, now).await?;
        let claimed = mark_used(&transaction, row.id, now).await?;
        if !claimed {
            // Mã dùng lại: có thể đã bị đánh cắp. Thu hồi mọi thứ sinh từ nó trong CÙNG transaction với lúc phát hiện:
            // tiến trình chết giữa chừng thì không có trạng thái "đã phát hiện mà grant vẫn sống".
            reuse_detected(&transaction, &tenant, &self.outbox, row.grant_id, Reused::Code).await?;
            transaction.commit().await?;
            return Err(invalid());
        }
        let grant = if held { self.live_grant(&transaction, row.grant_id).await? } else { None };
        let Some(grant) = grant.filter(|_| row.expires_at > now) else {
            transaction.commit().await?;
            return Err(invalid());
        };
        let checked = match self.check_exchange(&form, &grant, verifier, client_id) {
            Ok(()) => self.ensure_user_alive_in(&transaction, &tenant, grant.user_id).await,
            refused => refused,
        };
        if let Err(refused) = checked {
            // Lỗi máy chủ thì huỷ transaction: mã chưa bị đốt.
            if refused.status < 500 {
                transaction.commit().await?;
            }
            return Err(refused);
        }
        let tokens = self.issue(&transaction, &tenant, &grant, now).await?;
        transaction.commit().await?;
        Ok(tokens)
    }

    /// Lệnh đổi mã khớp yêu cầu đã duyệt `grant`: client, `redirect_uri`, `resource`, PKCE, `scope`.
    fn check_exchange(
        &self,
        form: &TokenForm,
        grant: &GrantRow,
        verifier: &str,
        client_id: &str,
    ) -> Result<(), OAuthError> {
        if grant.client_id != client_id {
            return Err(OAuthError::invalid_grant(
                "The code is not valid, has expired or was already used.",
            ));
        }
        if form.redirect_uri.as_deref().is_some_and(|uri| uri != grant.redirect_uri) {
            return Err(OAuthError::invalid_grant(
                "redirect_uri does not match the authorization request.",
            ));
        }
        if let Some(resource) = form.resource.as_deref()
            && self.resource_of(Some(resource)).as_deref() != Some(grant.resource.as_str())
        {
            return Err(OAuthError::new(
                400,
                "invalid_target",
                "resource does not match the approval.",
            ));
        }
        if !pkce_matches(verifier, &grant.code_challenge) {
            return Err(OAuthError::invalid_grant(
                "code_verifier does not match the code_challenge.",
            ));
        }
        narrower_scope(form.scope.as_deref(), grant)
    }

    async fn refresh(&self, form: TokenForm) -> Result<TokenResponse, OAuthError> {
        let presented = form
            .refresh_token
            .as_deref()
            .ok_or_else(|| OAuthError::invalid_request("refresh_token is missing."))?;
        let client_id = form
            .client_id
            .as_deref()
            .ok_or_else(|| OAuthError::invalid_request("client_id is missing."))?;
        let invalid = || {
            OAuthError::invalid_grant("The refresh token is not valid, has expired or was revoked.")
        };
        let tenant = self.tenant(tenant_of(presented, REFRESH_PREFIX).ok_or_else(invalid)?).await?;
        // Đường xoay vòng đọc trên kết nối ghi (transaction ngắn): không đọc bản trễ của read replica.
        let transaction = tenant.db().begin_write().await?;
        let hash = token_digest(presented);
        let row = transaction
            .find::<TokenRow>()
            .filter(TokenRow::TOKEN_HASH.eq(hash.clone()))
            .filter(TokenRow::KIND.eq(REFRESH.to_owned()))
            .one()
            .await?;
        let Some(row) = row else {
            // Không còn dòng token: token lạ, hay token của một grant đã thu hồi. Token đã xoay vòng của grant đã thu
            // hồi bị gửi lại thì vẫn là dùng lại (cảnh báo); câu trả lời cho client y như token lạ.
            revoked_reuse(&transaction, &tenant, &self.outbox, hash).await?;
            transaction.commit().await?;
            return Err(invalid());
        };
        if row.used_at.is_some() {
            // Refresh token đã dùng bị gửi lại: thu hồi ngay, trước mọi kiểm khác (client, scope), cùng transaction.
            metrics::counter!("auth_oauth_refresh_reused_total").increment(1);
            reuse_detected(&transaction, &tenant, &self.outbox, row.grant_id, Reused::Refresh)
                .await?;
            transaction.commit().await?;
            return Err(invalid());
        }
        let grant = self.live_grant(&transaction, row.grant_id).await?;
        transaction.commit().await?;
        let now = Timestamp::now();
        let grant = grant.ok_or_else(invalid)?;
        if grant.client_id != client_id {
            return Err(invalid());
        }
        if row.expires_at <= now {
            return Err(invalid());
        }
        // Scope sai không được đốt mất refresh token: kiểm trước khi đánh dấu đã dùng.
        narrower_scope(form.scope.as_deref(), &grant)?;
        // Như `exchange_code`: đánh dấu đã dùng và ghi cặp mới trong MỘT transaction, giữ grant trước. Grant vừa bị thu hồi thì không
        // đánh dấu: token gửi tới vẫn là token mới nhất của client, gửi lại không bị coi là kẻ trộm.
        let transaction = tenant.db().begin_write().await?;
        let claimed = hold_grant(&transaction, grant.id, now).await?
            && mark_used(&transaction, row.id, now).await?;
        if !claimed {
            // Hoặc một request khác vừa dùng token này (dùng lại), hoặc grant vừa bị thu hồi (dòng token đã bị xoá) hay hết hạn.
            let used = transaction
                .find::<TokenRow>()
                .filter(TokenRow::ID.eq(row.id))
                .filter(TokenRow::USED_AT.is_not_null())
                .exists()
                .await?;
            if used {
                // Không phân biệt được kẻ trộm với client gửi trùng, nên thu hồi cả grant (RFC 9700 §4.14.2, OAuth
                // 2.1 §4.3.1), cùng transaction với lúc phát hiện. Client phải làm mới tuần tự. Đếm để đo báo nhầm
                // (client làm mới song song) so với đánh cắp thật; grant bị thu hồi giữa chừng không bị đếm.
                metrics::counter!("auth_oauth_refresh_reused_total").increment(1);
                reuse_detected(&transaction, &tenant, &self.outbox, grant.id, Reused::Refresh)
                    .await?;
            } else {
                // Grant vừa bị thu hồi: nếu token này đã được một lượt khác dùng trước lúc thu hồi (dấu vết "đã dùng"),
                // lượt này là lần dùng thứ hai — cảnh báo như gửi lại sau khi thu hồi.
                revoked_reuse(&transaction, &tenant, &self.outbox, hash).await?;
            }
            transaction.commit().await?;
            return Err(invalid());
        }
        self.ensure_user_alive_in(&transaction, &tenant, grant.user_id).await?;
        let tokens = self.issue(&transaction, &tenant, &grant, now).await?;
        transaction.commit().await?;
        Ok(tokens)
    }

    /// Grant còn hiệu lực (chưa thu hồi, chưa hết hạn).
    pub(super) async fn live_grant<H: Handle<Access = InTenant>>(
        &self,
        handle: &H,
        id: Uuid,
    ) -> Result<Option<GrantRow>, Error> {
        let now = Timestamp::now();
        Ok(handle
            .find::<GrantRow>()
            .filter(GrantRow::ID.eq(id))
            .one()
            .await?
            .filter(|grant| grant.revoked_at.is_none() && grant.expires_at > now))
    }

    /// Ghi một cặp access + refresh token mới cho `grant` trong `transaction`, SAU khi [`hold_grant`] đã giữ nó: một lần thu hồi
    /// đồng thời hoặc xong trước (không giữ được, không cấp), hoặc chờ `transaction` commit rồi mới xoá token, thấy luôn token vừa
    /// ghi. Không bao giờ còn token sống của một grant đã thu hồi, và client không nhận token chết. Bên gọi commit rồi mới trả.
    async fn issue(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        grant: &GrantRow,
        now: Timestamp,
    ) -> Result<TokenResponse, OAuthError> {
        let tenant_hex = tenant.id().as_uuid().simple().to_string();
        let access = format!("{ACCESS_PREFIX}{tenant_hex}_{}", random_token(32)?);
        let refresh = format!("{REFRESH_PREFIX}{tenant_hex}_{}", random_token(32)?);
        let access_expires = now + self.config.access_ttl;
        for (kind, value, expires_at) in
            [(ACCESS, &access, access_expires), (REFRESH, &refresh, grant.expires_at)]
        {
            transaction
                .insert(TokenRow {
                    tenant_id: TenantKey::new(tenant.id()),
                    id: Uuid::now_v7(),
                    grant_id: grant.id,
                    kind: kind.to_owned(),
                    token_hash: token_digest(value),
                    expires_at,
                    used_at: None,
                    created_at: now,
                })
                .exec()
                .await?;
        }
        Ok(TokenResponse {
            access_token: access,
            token_type: "Bearer",
            expires_in: self.config.access_ttl.as_secs(),
            refresh_token: Some(refresh),
            scope: grant.scope.clone(),
            issued_token_type: None,
        })
    }

    /// Người dùng phải còn: bị khoá, rời khách hay bị xoá thì không cấp tiếp.
    pub(super) async fn ensure_user_alive(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<(), OAuthError> {
        require_active(self.roles.user_principal(tenant, user_id).await?)
    }

    /// [`ensure_user_alive`](Self::ensure_user_alive), đọc trong `transaction` cấp token.
    async fn ensure_user_alive_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<(), OAuthError> {
        require_active(self.roles.user_principal_on_handle(transaction, tenant, user_id).await?)
    }

    /// Bộ xác thực: access token OAuth → người gọi. `invalid` là lỗi 401 chung của token.
    pub(crate) async fn authenticate(
        &self,
        token: &str,
        step_up: &crate::step_up::StepUpPolicy,
        facts: &crate::role::conditions::RequestFacts,
    ) -> Result<Principal, Error> {
        let invalid = crate::token::invalid_token;
        let tenant_id = tenant_of(token, ACCESS_PREFIX).ok_or_else(invalid)?;
        let tenant = self
            .tenants
            .open_other_tenant(tenant_id, &crate::cross_tenant::CREDENTIAL_TENANT)
            .await
            // Như phiên và API key: sổ khách chưa đọc được là lỗi tạm, không phải token sai.
            .map_err(|error| match error.kind() {
                autoxide_kernel::error::ErrorKind::NotFound => invalid(),
                _ => error,
            })?;
        autoxide_kernel::unstable::tenancy::ensure_serving(&tenant)?;
        let now = Timestamp::now();
        // Bản vừa commit: grant vừa thu hồi (người dùng, đổi mật khẩu, khoá tài khoản) bị từ chối ngay.
        // MỘT câu cho token và grant (đường nóng, mỗi request của client): grant còn sống có access token này còn hạn.
        // Trước: hai câu (token, rồi grant).
        let read = tenant.db().read_latest();
        let token_grant = read
            .sub(TokenRow::GRANT_ID)
            .filter(TokenRow::TOKEN_HASH.eq(token_digest(token)))
            .filter(TokenRow::KIND.eq(ACCESS.to_owned()))
            .filter(TokenRow::EXPIRES_AT.gt(now));
        let grant = read
            .find::<GrantRow>()
            .filter(GrantRow::ID.in_sub(token_grant))
            .filter(GrantRow::REVOKED_AT.is_null())
            .filter(GrantRow::EXPIRES_AT.gt(now))
            .one()
            .await?
            .ok_or_else(invalid)?;
        // Grant con (đổi token): grant cha cũng phải còn — lớp bảo vệ thứ hai, ngoài việc thu hồi cha thu hồi con.
        // Một câu thêm chỉ cho token con (hiếm): `parent_grant_id` cho phép NULL nên không lồng được vào câu trên.
        if let Some(parent) = grant.parent_grant_id
            && self.live_grant(&read, parent).await?.is_none()
        {
            return Err(invalid());
        }
        let (user, principal) = self
            .roles
            .user_principal_at(&tenant, grant.user_id, facts)
            .await?
            .ok_or_else(invalid)?;
        if !user.is_active() {
            return Err(crate::user::user_disabled());
        }
        if user.realm == autoxide_kernel::access::Realm::EndUser {
            return Err(invalid());
        }
        let principal = principal
            .within_scope(&grant.permissions(), &self.catalog)
            .with_actor_kind(ActorKind::Agent)
            .with_oauth(OAuthAccess::new(
                grant.id,
                grant.client_id.clone(),
                grant.resource.clone(),
            ));
        // Không có lần xác nhận lại nào gắn với token của client: permission nhạy cảm theo chính sách step-up của
        // khách vẫn bị đòi xác nhận (tức là không dùng được qua client).
        let principal = step_up.apply(&tenant, principal, None, false).await?;
        if grant.last_used_at.is_none_or(|last| last + TOUCH_EVERY < now) {
            touch(&tenant, grant.id, now).await;
        }
        Ok(principal)
    }

    /// `POST /oauth/revoke` (RFC 7009): thu hồi cả grant của token. Token lạ, sai client: vẫn 200 (§2.2).
    pub(crate) async fn revoke_token(
        &self,
        token: &str,
        client_id: Option<&str>,
    ) -> Result<(), OAuthError> {
        let tenant_id =
            tenant_of(token, ACCESS_PREFIX).or_else(|| tenant_of(token, REFRESH_PREFIX));
        let Some(tenant_id) = tenant_id else { return Ok(()) };
        let opened =
            self.tenants.open_other_tenant(tenant_id, &crate::cross_tenant::CREDENTIAL_TENANT);
        let tenant = match opened.await {
            Ok(tenant) => tenant,
            Err(error) if error.kind() == autoxide_kernel::error::ErrorKind::NotFound => {
                return Ok(());
            }
            // Chưa hỏi được sổ khách: 200 là nói đã thu hồi trong khi token còn sống (RFC 7009 §2.2.1: 503, client gửi lại).
            Err(error) => return Err(error.into()),
        };
        // Bản vừa commit: token vừa cấp chưa tới bản sao vẫn thu hồi được.
        let read = tenant.db().read_latest();
        let row = read
            .find::<TokenRow>()
            .filter(TokenRow::TOKEN_HASH.eq(token_digest(token)))
            .filter(TokenRow::KIND.is_in([ACCESS.to_owned(), REFRESH.to_owned()]))
            .one()
            .await?;
        let Some(row) = row else { return Ok(()) };
        let grant = read.find::<GrantRow>().filter(GrantRow::ID.eq(row.grant_id)).one().await?;
        if grant.is_some_and(|grant| client_id.is_none_or(|client| client == grant.client_id)) {
            super::grants::revoke_grant(self, &tenant, row.grant_id, "client_revoked").await?;
        }
        Ok(())
    }
}

fn require_active(found: Option<(crate::api::User, Principal)>) -> Result<(), OAuthError> {
    if found.is_some_and(|(user, _)| user.is_active()) {
        return Ok(());
    }
    Err(OAuthError::invalid_grant("The account that approved this client can no longer sign in."))
}

/// `scope` gửi kèm lệnh đổi token chỉ được liệt kê permission đã duyệt (OAuth 2.1 §4.3.1); token luôn mang đúng các
/// permission của grant (không thu hẹp riêng từng token).
fn narrower_scope(scope: Option<&str>, grant: &GrantRow) -> Result<(), OAuthError> {
    let approved = grant.permissions();
    let outside = scope
        .unwrap_or_default()
        .split_whitespace()
        .any(|item| item != "offline_access" && !approved.iter().any(|name| name == item));
    if outside {
        return Err(OAuthError::new(
            400,
            "invalid_scope",
            "scope lists a permission the person did not approve.",
        ));
    }
    Ok(())
}

/// `UPDATE … SET used_at = now WHERE id = ? AND used_at IS NULL`: `true` khi câu này là câu đánh dấu.
async fn mark_used(transaction: &TenantTx, id: Uuid, now: Timestamp) -> Result<bool, Error> {
    let changed = transaction
        .update::<TokenRow>()
        .set(TokenRow::USED_AT, Some(now))
        .filter(TokenRow::ID.eq(id))
        .filter(TokenRow::USED_AT.is_null())
        .exec()
        .await?;
    Ok(changed == 1)
}

/// Giữ grant `id` còn sống trong `transaction` (ghi `last_used_at` có điều kiện): `false` khi grant đã bị thu hồi hay
/// hết hạn. Câu `UPDATE` khoá dòng grant (Postgres) hay chạy trong lúc giữ quyền ghi (SQLite) tới hết transaction.
pub(super) async fn hold_grant(
    transaction: &TenantTx,
    id: Uuid,
    now: Timestamp,
) -> Result<bool, Error> {
    let held = transaction
        .update::<GrantRow>()
        .set(GrantRow::LAST_USED_AT, Some(now))
        .filter(GrantRow::ID.eq(id))
        .filter(GrantRow::REVOKED_AT.is_null())
        .filter(GrantRow::EXPIRES_AT.gt(now))
        .exec()
        .await?;
    Ok(held == 1)
}

/// Ghi lần dùng gần nhất; hỏng thì chỉ ghi log (không từ chối request hợp lệ vì một dòng thống kê).
async fn touch(tenant: &TenantContext, id: Uuid, now: Timestamp) {
    let result: Result<(), Error> = async {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<GrantRow>()
            .set(GrantRow::LAST_USED_AT, Some(now))
            .filter(GrantRow::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(grant_id = %id, %error, "could not record the use of an OAuth grant");
    }
}

/// PKCE S256 (RFC 7636 §4.6): `BASE64URL(SHA256(verifier)) == challenge`; verifier 43–128 ký tự không dành riêng.
fn pkce_matches(verifier: &str, challenge: &str) -> bool {
    let valid = (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'));
    if !valid {
        return false;
    }
    use sha2::Digest as _;
    let computed = URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    // So hằng thời gian: độ dài cố định (43), so từng byte không dừng sớm.
    computed.len() == challenge.len()
        && computed
            .bytes()
            .zip(challenge.bytes())
            .fold(0u8, |acc, (left, right)| acc | (left ^ right))
            == 0
}

/// Thứ bị dùng lại.
#[derive(Clone, Copy)]
enum Reused {
    /// Mã uỷ quyền.
    Code,
    /// Refresh token đã xoay vòng.
    Refresh,
}

/// Phát hiện mã hay refresh token bị dùng lại: thu hồi grant `grant_id` trong transaction `transaction` của bên gọi,
/// để phát hiện và thu hồi cùng commit.
///
/// Refresh token dùng lại (grant còn hạn) còn ghi `auth.oauth_refresh_token_reused` cùng transaction: thư cảnh báo
/// tới người đã duyệt client (`security_mail.rs`). Chỉ lượt thật sự thu hồi grant ghi event: nhiều lượt dùng lại đồng
/// thời (hay gửi lại sau khi grant đã bị thu hồi) không sinh thêm event. Mã dùng lại không cảnh báo: client gửi lại
/// lệnh đổi mã khi mạng chập chờn là chuyện thường, và mã chỉ sống 60 giây.
async fn reuse_detected(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    grant_id: Uuid,
    reused: Reused,
) -> Result<(), Error> {
    let reason = match reused {
        Reused::Code => "code_reused",
        Reused::Refresh => "refresh_reused",
    };
    let revoked =
        super::grants::revoke_in(transaction, tenant, outbox, Actor::system(), grant_id, reason)
            .await?;
    tracing::info!(grant_id = %grant_id, reason, "OAuth grant revoked");
    if !revoked && matches!(reused, Reused::Refresh) {
        // Grant vừa bị thu hồi bởi lượt khác ngay trước câu thu hồi của lượt này (người dùng bấm thu hồi đúng lúc kẻ
        // gian gửi lại token đã dùng): lần thu hồi kia đã giữ dấu vết, nên vẫn cảnh báo như gửi lại sau khi thu hồi.
        return claim_revoked(transaction, tenant, outbox, grant_id).await;
    }
    if revoked && matches!(reused, Reused::Refresh) {
        let grant = transaction.find::<GrantRow>().filter(GrantRow::ID.eq(grant_id)).one().await?;
        // Grant đã hết hạn (job dọn chưa xoá token): token của nó vô dụng, thư "đã thu hồi quyền" sẽ sai ngữ cảnh.
        if let Some(grant) = grant.filter(|grant| grant.expires_at > Timestamp::now()) {
            tracing::warn!(
                grant_id = %grant.id,
                user_id = %grant.user_id,
                "OAuth refresh token reused; approval revoked"
            );
            record_reuse(transaction, tenant, outbox, grant, false).await?;
        }
    }
    Ok(())
}

/// Refresh token không còn dòng trong `auth_oauth_tokens`: nếu nó là token ĐÃ XOAY VÒNG của một grant đã thu hồi (dấu
/// vết ở `auth_oauth_revoked_tokens`, `grants.rs`) thì là dùng lại sau khi thu hồi — ghi
/// `auth.oauth_refresh_token_reused` (`already_revoked`) cùng transaction. Token mới nhất (chưa dùng) của grant đã thu
/// hồi là client hợp lệ chưa biết người dùng đã thu hồi: không cảnh báo.
///
/// Một cảnh báo mỗi grant: lượt cảnh báo xoá mọi dấu vết của grant, và chỉ lượt mà câu `DELETE` xoá được dòng mới ghi
/// event — nhiều lượt gửi lại đồng thời (Postgres: lượt sau chờ khoá dòng rồi thấy dòng đã mất; SQLite: một người ghi)
/// chỉ sinh một event; gửi lại về sau trông như token lạ.
async fn revoked_reuse(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    hash: String,
) -> Result<(), Error> {
    let now = Timestamp::now();
    let trace = transaction
        .find::<RevokedTokenRow>()
        .filter(RevokedTokenRow::TOKEN_HASH.eq(hash))
        .filter(RevokedTokenRow::EXPIRES_AT.gt(now))
        .one()
        .await?;
    let Some(trace) = trace.filter(|trace| trace.used) else {
        return Ok(());
    };
    // Đếm ở đây (không trong `claim_revoked`): đường dùng lại khi grant còn sống đã đếm trước khi gọi.
    metrics::counter!("auth_oauth_refresh_reused_total").increment(1);
    claim_revoked(transaction, tenant, outbox, trace.grant_id).await
}

/// Cảnh báo dùng lại sau khi thu hồi cho grant `grant_id`, nếu lượt này là lượt đầu: xoá mọi dấu vết của grant, và chỉ
/// khi câu `DELETE` xoá được dòng mới ghi event (`already_revoked`). Không còn dấu vết (đã cảnh báo, grant thu hồi vì
/// chính lần dùng lại, hết hạn): không làm gì.
async fn claim_revoked(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    grant_id: Uuid,
) -> Result<(), Error> {
    let claimed = transaction
        .delete::<RevokedTokenRow>()
        .filter(RevokedTokenRow::GRANT_ID.eq(grant_id))
        .exec()
        .await?;
    if claimed == 0 {
        return Ok(());
    }
    let grant = transaction.find::<GrantRow>().filter(GrantRow::ID.eq(grant_id)).one().await?;
    if let Some(grant) = grant {
        tracing::warn!(
            grant_id = %grant.id,
            user_id = %grant.user_id,
            "used OAuth refresh token of a revoked approval sent again"
        );
        record_reuse(transaction, tenant, outbox, grant, true).await?;
    }
    Ok(())
}

/// Ghi `auth.oauth_refresh_token_reused` cho `grant` (chủ đề: người đã duyệt client); `already_revoked`: grant đã bị
/// thu hồi từ trước lần gửi lại này.
async fn record_reuse(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    grant: GrantRow,
    already_revoked: bool,
) -> Result<(), Error> {
    let event = crate::events::OauthRefreshTokenReused {
        after: crate::events::ReusedOauthGrant {
            grant_id: grant.id,
            client_host: super::clients::host_of(&grant.client_id),
            client_id: grant.client_id,
            client_name: grant.client_name,
            already_revoked,
        },
    };
    let subject = crate::events::user_subject(grant.user_id);
    outbox.record(transaction, tenant, Actor::system(), subject, &event).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_s256_theo_rfc_7636() {
        // Verifier sinh ngẫu nhiên mỗi lần chạy; challenge tính theo định nghĩa của RFC 7636 §4.2:
        // BASE64URL(SHA256(ASCII(code_verifier))).
        use sha2::Digest as _;
        let verifier = random_token(32).unwrap();
        let challenge = URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
        assert!(pkce_matches(&verifier, &challenge));
        // Đổi một ký tự của challenge: không khớp.
        let mut other = challenge.clone().into_bytes();
        other[0] = if other[0] == b'A' { b'B' } else { b'A' };
        assert!(!pkce_matches(&verifier, &String::from_utf8(other).unwrap()));
        assert!(!pkce_matches("short", &challenge));
    }

    #[test]
    fn khach_trong_token() {
        let id = Uuid::now_v7();
        let token = format!("{ACCESS_PREFIX}{}_abc", id.simple());
        assert_eq!(tenant_of(&token, ACCESS_PREFIX), Some(TenantId::from_uuid(id)));
        assert_eq!(tenant_of(&token, REFRESH_PREFIX), None);
        assert_eq!(tenant_of("axo1_nothex_abc", ACCESS_PREFIX), None);
        assert_eq!(tenant_of(&format!("{ACCESS_PREFIX}{}_", id.simple()), ACCESS_PREFIX), None);
    }
}
