//! Đổi token cho agent (OAuth 2.0 Token Exchange, RFC 8693; D-20261128-agent-token-exchange).
//!
//! Một client đang giữ access token của một grant (người đã duyệt) xin một token **hẹp hơn** để giao cho agent khác
//! (agent con, công cụ chạy nền): `grant_type=urn:ietf:params:oauth:grant-type:token-exchange`, `subject_token` = access
//! token đang có, `scope` = tập con các permission của grant. Kết quả là một **grant con**:
//!
//! - gắn với đúng người đã duyệt grant cha (người làm thay vẫn là người đó — audit ghi người + id grant con);
//! - chỉ mang các permission xin, không bao giờ hơn grant cha (và ở mỗi request vẫn cắt theo quyền hiện tại của người);
//! - chỉ có access token, sống tối đa bằng access token thường và không quá hạn của token gốc lẫn grant cha; không
//!   refresh token;
//! - thu hồi được riêng (`DELETE /me/oauth-grants/{id}`) và chết theo grant cha (thu hồi cha thu hồi con);
//! - không đổi tiếp được (một tầng), và mỗi grant cha giữ tối đa [`MAX_LIVE_CHILDREN`] grant con còn sống.
//!
//! Hạn mức theo agent: giới hạn tốc độ theo credential của kernel đếm theo id grant, nên mỗi grant con có hạn mức riêng
//! (một client giữ tối đa 21 hạn mức: grant gốc và 20 grant con — chấp nhận, ghi trong quyết định).

use autoxide_kernel::secret::random_token;
use autoxide_kernel::tenancy::ScopeExt as _;
use autoxide_kernel::time::Timestamp;
use axum::http::StatusCode;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, PaginatorTrait as _,
    QueryFilter as _, Set,
};
use uuid::Uuid;

use super::entity::{grant, token};
use super::tokens::{ACCESS_PREFIX, TokenForm, TokenResponse};
use super::{OAuthError, OAuthService, token_digest};

/// `grant_type` của đổi token (RFC 8693 §2.1).
pub(crate) const GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
/// Loại token duy nhất nhận và phát (RFC 8693 §3).
pub(crate) const ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";
/// Số grant con còn sống tối đa của một grant cha: chặn một client sinh vô hạn dòng.
pub(crate) const MAX_LIVE_CHILDREN: u64 = 20;
/// Độ dài tối đa của `actor_name`.
const MAX_ACTOR_NAME: usize = 100;

impl OAuthService {
    /// `POST /oauth/token` với `grant_type` đổi token.
    pub(crate) async fn exchange_token(
        &self,
        form: TokenForm,
    ) -> Result<TokenResponse, OAuthError> {
        let subject = form
            .subject_token
            .as_deref()
            .ok_or_else(|| OAuthError::invalid_request("subject_token is missing."))?;
        if form.subject_token_type.as_deref() != Some(ACCESS_TOKEN_TYPE) {
            return Err(OAuthError::invalid_request(format!(
                "subject_token_type must be `{ACCESS_TOKEN_TYPE}`."
            )));
        }
        if form.requested_token_type.as_deref().is_some_and(|kind| kind != ACCESS_TOKEN_TYPE) {
            return Err(OAuthError::invalid_request(format!(
                "requested_token_type must be `{ACCESS_TOKEN_TYPE}` (or left out)."
            )));
        }
        if form.actor_token.is_some() {
            return Err(OAuthError::invalid_request(
                "actor_token is not supported; name the agent with `actor_name`.",
            ));
        }
        let client_id = form
            .client_id
            .as_deref()
            .ok_or_else(|| OAuthError::invalid_request("client_id is missing."))?;
        let actor_name = actor_name(form.actor_name.as_deref())?;
        let invalid = || {
            OAuthError::invalid_grant("The subject_token is not valid, has expired or was revoked.")
        };
        let tenant = self
            .tenant(OAuthService::tenant_in(subject, ACCESS_PREFIX).ok_or_else(invalid)?)
            .await?;
        let now = Timestamp::now();
        let row = token::Entity::find()
            .filter(token::Column::TokenHash.eq(token_digest(subject)))
            .filter(token::Column::Kind.eq("access"))
            .filter(token::Column::ExpiresAt.gt(now))
            .scoped(&tenant)
            .one(&tenant.db().read())
            .await?
            .ok_or_else(invalid)?;
        let parent = self
            .live_grant(&tenant.db().read(), &tenant, row.grant_id)
            .await?
            .ok_or_else(invalid)?;
        // Chỉ client giữ token mới đổi được (cùng `client_id`) — client công khai không có secret, nên đây là kiểm
        // khớp chứ không phải xác thực; người giữ token vốn đã làm được mọi việc token cho phép.
        if parent.client_id != client_id {
            return Err(invalid());
        }
        if parent.parent_grant_id.is_some() {
            return Err(OAuthError::invalid_request(
                "A token obtained by an exchange cannot be exchanged again; exchange the original token.",
            ));
        }
        // `resource` và `audience` (RFC 8693 §2.1) chỉ được nêu đúng resource của grant cha: token đổi giữ resource.
        let targets = [form.resource.as_deref(), form.audience.as_deref()];
        if targets.into_iter().flatten().any(|target| {
            self.resource_of(Some(target)).as_deref() != Some(parent.resource.as_str())
        }) {
            return Err(OAuthError::new(
                StatusCode::BAD_REQUEST,
                "invalid_target",
                "resource or audience does not match the original token's; an exchanged token keeps its \
                 resource.",
            ));
        }
        let scope = narrowed(form.scope.as_deref(), &parent)?;
        self.ensure_user_alive(&tenant, parent.user_id).await?;
        let child_id = Uuid::now_v7();
        // Không quá hạn của chính token gốc: kẻ chỉ lấy được access token sắp hết hạn không đổi được nó thành token sống
        // trọn một `access_ttl` mới.
        let expires_at = parent.expires_at.min(row.expires_at).min(now + self.config.access_ttl);
        let access =
            format!("{ACCESS_PREFIX}{}_{}", tenant.id().as_uuid().simple(), random_token(32)?);
        let transaction = tenant.db().begin_write().await?;
        // Giữ dòng cha trước khi ghi con (như `issue`): thu hồi cha đồng thời hoặc xong trước — ta thấy 0 dòng — hoặc
        // chờ ta commit rồi thấy luôn grant con để thu hồi theo. Không bao giờ còn grant con sống của cha đã thu hồi.
        let held = grant::Entity::update_many()
            .col_expr(grant::Column::LastUsedAt, Expr::value(Some(now)))
            .filter(grant::Column::TenantId.eq(tenant.id().as_uuid()))
            .filter(grant::Column::Id.eq(parent.id))
            .filter(grant::Column::RevokedAt.is_null())
            .filter(grant::Column::ExpiresAt.gt(now))
            .exec(&transaction)
            .await?;
        if held.rows_affected != 1 {
            return Err(invalid());
        }
        let live_children = grant::Entity::find()
            .filter(grant::Column::ParentGrantId.eq(parent.id))
            .filter(grant::Column::RevokedAt.is_null())
            .filter(grant::Column::ExpiresAt.gt(now))
            .scoped(&tenant)
            .count(&transaction)
            .await?;
        if live_children >= MAX_LIVE_CHILDREN {
            return Err(OAuthError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                format!(
                    "This approval already has {MAX_LIVE_CHILDREN} exchanged tokens alive; wait for one to \
                     expire or revoke one first."
                ),
            ));
        }
        grant::ActiveModel {
            tenant_id: Set(tenant.id().as_uuid()),
            id: Set(child_id),
            user_id: Set(parent.user_id),
            client_id: Set(parent.client_id.clone()),
            client_name: Set(parent.client_name.clone()),
            registration: Set(parent.registration.clone()),
            redirect_uri: Set(parent.redirect_uri.clone()),
            resource: Set(parent.resource.clone()),
            // Không có mã uỷ quyền nào cho grant con: không giá trị PKCE nào khớp chuỗi rỗng.
            code_challenge: Set(String::new()),
            scope: Set(scope.clone()),
            created_at: Set(now),
            expires_at: Set(expires_at),
            last_used_at: Set(None),
            revoked_at: Set(None),
            parent_grant_id: Set(Some(parent.id)),
            actor_name: Set(Some(actor_name.clone())),
        }
        .insert(&transaction)
        .await?;
        token::ActiveModel {
            tenant_id: Set(tenant.id().as_uuid()),
            id: Set(Uuid::now_v7()),
            grant_id: Set(child_id),
            kind: Set("access".to_owned()),
            token_hash: Set(token_digest(&access)),
            expires_at: Set(expires_at),
            used_at: Set(None),
            created_at: Set(now),
        }
        .insert(&transaction)
        .await?;
        transaction.commit().await?;
        metrics::counter!("auth_oauth_token_exchanges_total").increment(1);
        tracing::info!(
            parent_grant_id = %parent.id,
            grant_id = %child_id,
            user_id = %parent.user_id,
            "OAuth token exchanged for an agent"
        );
        Ok(TokenResponse {
            access_token: access,
            token_type: "Bearer",
            expires_in: (expires_at - now).as_secs(),
            refresh_token: None,
            scope,
            issued_token_type: Some(ACCESS_TOKEN_TYPE),
        })
    }
}

/// `scope` của đổi token: bắt buộc, không rỗng, mọi permission nằm trong grant cha. Trả chuỗi đã chuẩn hoá (bỏ trùng,
/// theo thứ tự của grant cha).
fn narrowed(scope: Option<&str>, parent: &grant::Model) -> Result<String, OAuthError> {
    let asked: Vec<&str> = scope.unwrap_or_default().split_whitespace().collect();
    if asked.is_empty() {
        return Err(OAuthError::new(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "scope is required: list the permissions the agent needs, a subset of the original token's.",
        ));
    }
    let approved = parent.permissions();
    if asked.iter().any(|item| !approved.iter().any(|name| name == item)) {
        return Err(OAuthError::new(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "scope lists a permission the original token does not have.",
        ));
    }
    Ok(approved
        .iter()
        .filter(|name| asked.contains(&name.as_str()))
        .cloned()
        .collect::<Vec<_>>()
        .join(" "))
}

/// Tên agent: tuỳ chọn (mặc định `agent`), 1–100 ký tự, không ký tự điều khiển.
fn actor_name(raw: Option<&str>) -> Result<String, OAuthError> {
    let name = raw.map_or("agent", str::trim);
    if name.is_empty()
        || name.chars().count() > MAX_ACTOR_NAME
        || name.chars().any(char::is_control)
    {
        return Err(OAuthError::invalid_request(format!(
            "actor_name must be 1 to {MAX_ACTOR_NAME} characters, without control characters."
        )));
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parent(scope: &str) -> grant::Model {
        let now = Timestamp::now();
        grant::Model {
            tenant_id: Uuid::nil(),
            id: Uuid::nil(),
            user_id: Uuid::nil(),
            client_id: "c".to_owned(),
            client_name: "c".to_owned(),
            registration: "dynamic".to_owned(),
            redirect_uri: String::new(),
            resource: String::new(),
            code_challenge: String::new(),
            scope: scope.to_owned(),
            created_at: now,
            expires_at: now,
            last_used_at: None,
            revoked_at: None,
            parent_grant_id: None,
            actor_name: None,
        }
    }

    #[test]
    fn scope_phai_la_tap_con_khong_rong() {
        let grant = parent("notes.read notes.write");
        assert_eq!(narrowed(Some("notes.write notes.write"), &grant).unwrap(), "notes.write");
        assert_eq!(
            narrowed(Some("notes.write notes.read"), &grant).unwrap(),
            "notes.read notes.write"
        );
        assert!(narrowed(None, &grant).is_err());
        assert!(narrowed(Some("  "), &grant).is_err());
        assert!(narrowed(Some("notes.read notes.delete"), &grant).is_err());
    }

    #[test]
    fn ten_agent() {
        assert_eq!(actor_name(None).unwrap(), "agent");
        assert_eq!(actor_name(Some(" Researcher ")).unwrap(), "Researcher");
        assert!(actor_name(Some("")).is_err());
        assert!(actor_name(Some("a\nb")).is_err());
        assert!(actor_name(Some(&"x".repeat(101))).is_err());
    }
}
