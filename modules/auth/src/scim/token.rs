//! Token SCIM của khách: tạo (trả secret một lần), liệt kê, thu hồi, và xác thực request SCIM.
//! Xoay vòng: tạo token mới, đổi ở hệ thống danh tính, rồi thu hồi token cũ.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::secret as token;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::ensure_serving;
use uuid::Uuid;

use super::entity::ScimTokenRow;
use super::error::ScimError;
use super::{SCIM_FEATURE, ScimCaller, ScimService};
use crate::events;
use crate::permissions::SCIM_MANAGE;

/// Phần đầu của mọi token SCIM; sau nó là ID khách (32 chữ hex), `_`, phần ngẫu nhiên.
pub(crate) const TOKEN_PREFIX: &str = "axscim1_";
/// Số byte ngẫu nhiên của token (256 bit).
const TOKEN_BYTES: usize = 32;
/// Nhiều token nhất mỗi khách: đủ để xoay vòng, không để token cũ bị quên.
const MAX_TOKENS: u64 = 5;
/// Ghi `last_used_at` thưa nhất mỗi chừng này: không ghi database ở mọi request SCIM.
const TOUCH_EVERY_MINUTES: i64 = 5;
const NAME_MAX_LENGTH: usize = 100;
/// Hạn dài nhất (và mặc định) của token SCIM, theo ngày: như API key, token lộ ra không sống mãi.
pub(crate) const TOKEN_MAX_DAYS: i64 = 365;

/// Đầu vào tạo token SCIM.
pub(crate) struct NewScimToken {
    pub name: String,
    /// Số ngày tới khi hết hạn, 1 đến [`TOKEN_MAX_DAYS`]; `None`: [`TOKEN_MAX_DAYS`].
    pub expires_in_days: Option<i64>,
    /// Dải IP của nhà cung cấp danh tính; rỗng: mọi địa chỉ.
    pub allowed_ips: Vec<String>,
}

/// Một token SCIM, không có secret.
pub(crate) type ScimToken = ScimTokenRow;

/// Token vừa tạo: secret chỉ có ở đây, một lần.
pub(crate) struct CreatedScimToken {
    pub token: ScimToken,
    pub secret: String,
}

/// Ảnh chụp token cho event: không bao giờ có token hay hash của nó.
pub(crate) fn token_snapshot(row: &ScimTokenRow) -> events::ScimTokenSnapshot {
    events::ScimTokenSnapshot { id: row.id, name: row.name.clone(), prefix: row.prefix.clone() }
}

pub(crate) fn token_not_found(id: Uuid) -> Error {
    Error::not_found("auth.scim_token_not_found", "There is no SCIM token with id `{id}`.")
        .with_param("id", id)
}

/// Người tạo token còn làm token có hiệu lực không (token mạnh đúng bằng người tạo LÚC DÙNG): khác `Active` thì đồng bộ sẽ bị từ chối — phải xoay token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CreatorStatus {
    /// Người tạo còn hoạt động và còn `auth.scim.manage`.
    Active,
    /// Người tạo bị khoá (hay không còn là nhân sự).
    Disabled,
    /// Người tạo đã bị xoá.
    Deleted,
    /// Người tạo còn hoạt động nhưng không còn `auth.scim.manage`.
    MissingPermission,
}

impl ScimService {
    /// Tình trạng người tạo của từng token (`id` token → tình trạng). Khách có tối đa
    /// [`MAX_TOKENS`] token nên đọc từng người tạo một.
    pub(crate) async fn creator_statuses(
        &self,
        tenant: &TenantContext,
        tokens: &[ScimToken],
    ) -> Result<std::collections::HashMap<Uuid, CreatorStatus>, Error> {
        let mut by_creator = std::collections::HashMap::new();
        let mut statuses = std::collections::HashMap::new();
        for token in tokens {
            let status = match by_creator.get(&token.created_by) {
                Some(status) => *status,
                None => {
                    let status = match self.roles.user_principal(tenant, token.created_by).await? {
                        None => CreatorStatus::Deleted,
                        Some((user, _))
                            if !user.is_active()
                                || user.realm != autoxide_kernel::access::Realm::Staff =>
                        {
                            CreatorStatus::Disabled
                        }
                        // Như lúc dùng token (`authority_at`): rào của khách cấp trên áp trước khi xét quyền.
                        Some((_, principal)) => {
                            if self.guardrails.apply(principal).await?.has(&SCIM_MANAGE) {
                                CreatorStatus::Active
                            } else {
                                CreatorStatus::MissingPermission
                            }
                        }
                    };
                    by_creator.insert(token.created_by, status);
                    status
                }
            };
            statuses.insert(token.id, status);
        }
        Ok(statuses)
    }

    /// Một trang token SCIM của khách, mới nhất trước trừ `order=asc` (keyset trên khoá chính).
    pub(crate) async fn tokens_page(
        &self,
        tenant: &TenantContext,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<ScimToken>, Error> {
        tenant
            .db()
            .read()
            .find::<ScimTokenRow>()
            .page_keyed(ScimTokenRow::ID, |row| row.id, page)
            .await
    }

    /// Tạo token mới tên `name`; cần tính năng `auth.scim` của gói.
    pub(crate) async fn create_token(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewScimToken,
    ) -> Result<CreatedScimToken, Error> {
        // Token SCIM tạo và đổi email được mọi tài khoản mà người tạo bao trùm: một API key (dù chỉ
        // mang `auth.scim.manage`) không được tạo nó, như key không tạo được key (pentest 2026-11).
        crate::access::require_session(principal)?;
        crate::access::require_home_account(principal)?;
        // Token SCIM là quyền bền làm thay người tạo (như API key): đòi lần xác thực gần đây, và tài khoản tự đăng ký
        // chưa xác minh email không tạo được (đọc sớm; lần kiểm dưới khoá ở transaction ghi).
        principal.require_fresh(&crate::permissions::SCIM_MANAGE)?;
        crate::pending_registration::refuse_pending(tenant, principal.user_id()).await?;
        // Mọi lỗi đầu vào báo một lần.
        let name = input.name.trim().to_owned();
        let mut problems = Vec::new();
        if !(1..=NAME_MAX_LENGTH).contains(&name.chars().count()) {
            problems.push(
                FieldError::new("name", "length", "must be 1 to {max} characters")
                    .with_param("max", NAME_MAX_LENGTH),
            );
        }
        let days = input.expires_in_days.unwrap_or(TOKEN_MAX_DAYS);
        if !(1..=TOKEN_MAX_DAYS).contains(&days) {
            problems.push(
                FieldError::new("expires_in_days", "range", "must be from 1 to {max}")
                    .with_param("max", TOKEN_MAX_DAYS),
            );
        }
        let networks = match crate::api_key::rules::networks(&input.allowed_ips) {
            Ok(networks) => networks,
            Err(found) => {
                problems.extend(found);
                Vec::new()
            }
        };
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        self.entitlements.require_feature(tenant.id(), &SCIM_FEATURE).await?;
        let random = token::random_token(TOKEN_BYTES)?;
        let secret = format!("{TOKEN_PREFIX}{}_{random}", tenant.id().as_uuid().simple());
        let tail: String =
            random.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        let row = ScimTokenRow {
            tenant_id: TenantKey::new(tenant.id()),
            id: Uuid::now_v7(),
            name,
            prefix: format!("{TOKEN_PREFIX}…{tail}"),
            token_hash: token::sha256(&secret),
            created_by: principal.user_id(),
            created_at: Timestamp::now(),
            last_used_at: None,
            expires_at: Some(Timestamp::now() + Duration::from_days(days)),
            allowed_ips: crate::api_key::rules::stored(&networks),
            expiry_noticed_at: None,
        };
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người tạo rồi mới xét phiên (cùng thứ tự khoá với đổi mật khẩu / khoá tài khoản / nhận lại tài khoản
        // tự đăng ký): `lock_out_in` chen giữa đã kết thúc phiên thì không tạo token; đến sau thì chờ transaction này
        // rồi thu hồi cả token vừa tạo (`revoke_created_by_in`).
        let user_id = principal.user_id();
        if !crate::session::lock_grant(&transaction, user_id, None).await?
            || (principal.session_id().is_some()
                && !crate::session::session_live_in(&transaction, principal).await?)
        {
            transaction.rollback().await?;
            return Err(crate::token::session_ended());
        }
        // Lớp phòng thủ thêm: trạng thái chờ chỉ đi một chiều, lần đọc sớm ở trên đã chặn tài khoản đang chờ.
        if crate::pending_registration::is_pending_in(&transaction, user_id).await? {
            transaction.rollback().await?;
            return Err(crate::pending_registration::verify_email_first());
        }
        // Đếm trong transaction ghi: hai lần tạo đồng thời không vượt trần (SQLite một bên ghi;
        // Postgres khoá theo thứ tự nhờ dòng đếm không có — trần chỉ là chặn nhầm, không bảo mật).
        // Token đã hết hạn không tính: chúng không làm được gì, người quản trị không phải gỡ trước khi tạo token mới.
        let existing = transaction
            .find::<ScimTokenRow>()
            .filter(ScimTokenRow::EXPIRES_AT.gt(Some(Timestamp::now())))
            .count()
            .await?;
        if existing.unsigned_abs() >= MAX_TOKENS {
            transaction.rollback().await?;
            return Err(Error::conflict(
                "auth.scim_token_limit",
                "This tenant already has {limit} SCIM tokens. Revoke one you no longer use first.",
            )
            .with_param("limit", MAX_TOKENS));
        }
        transaction.insert(row.clone()).exec().await?;
        let event = events::ScimTokenCreated(Change::created(token_snapshot(&row)));
        let subject = Some(format!("auth.scim_token:{}", row.id));
        self.outbox.record(&transaction, tenant, Actor::from(principal), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(token_id = %row.id, "SCIM token created");
        Ok(CreatedScimToken { token: row, secret })
    }

    /// Thu hồi token `id`: request SCIM mang nó bị từ chối ngay.
    pub(crate) async fn revoke_token(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let Some(row) =
            transaction.find::<ScimTokenRow>().filter(ScimTokenRow::ID.eq(id)).one().await?
        else {
            transaction.rollback().await?;
            return Err(token_not_found(id));
        };
        let deleted =
            transaction.delete::<ScimTokenRow>().filter(ScimTokenRow::ID.eq(id)).exec().await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Err(token_not_found(id));
        }
        let event = events::ScimTokenRevoked(Change::deleted(token_snapshot(&row)));
        let subject = Some(format!("auth.scim_token:{id}"));
        self.outbox.record(&transaction, tenant, Actor::from(principal), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(token_id = %id, "SCIM token revoked");
        Ok(())
    }

    /// Xác thực request SCIM từ header `Authorization`. Khách lấy từ chính token (như API key);
    /// token phải còn trong bảng của khách đó và gói của khách phải có `auth.scim`.
    pub(crate) async fn authenticate(
        &self,
        authorization: Option<&str>,
        facts: crate::role::conditions::RequestFacts,
    ) -> Result<ScimCaller, ScimError> {
        let secret =
            crate::session::bearer_token(authorization).map_err(|_| ScimError::unauthorized())?;
        let tenant_id = tenant_of(secret).ok_or_else(ScimError::unauthorized)?;
        let tenant = match self
            .tenants
            .open_other_tenant(tenant_id, &crate::cross_tenant::CREDENTIAL_TENANT)
            .await
        {
            Ok(tenant) => tenant,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(ScimError::unauthorized());
            }
            Err(error) => return Err(error.into()),
        };
        ensure_serving(&tenant)?;
        // Bản vừa commit: token vừa thu hồi bị từ chối ngay ở request kế tiếp.
        let row = tenant
            .db()
            .read_latest()
            .find::<ScimTokenRow>()
            .filter(ScimTokenRow::TOKEN_HASH.eq(token::sha256(secret)))
            .one()
            .await?
            .ok_or_else(ScimError::unauthorized)?;
        // Hết hạn, hay gọi từ địa chỉ ngoài danh sách: như token lạ (401), log nói lý do cho người vận hành.
        if row.expires_at.is_none_or(|at| at <= Timestamp::now()) {
            tracing::info!(token_id = %row.id, "SCIM token refused: expired");
            return Err(ScimError::unauthorized());
        }
        let networks = crate::api_key::rules::parse_stored(row.allowed_ips.as_deref());
        if !networks.is_empty()
            && !facts.client.is_some_and(|ip| networks.iter().any(|range| range.contains(ip)))
        {
            tracing::info!(token_id = %row.id, "SCIM token refused: address not in its allowed_ips");
            return Err(ScimError::unauthorized());
        }
        self.entitlements.require_feature(tenant.id(), &SCIM_FEATURE).await?;
        // Token chỉ làm được điều người tạo làm được LÚC NÀY — kể cả đọc danh bạ: người tạo không còn
        // `auth.scim.manage` (bị gỡ quyền, khoá, xoá, hay điều kiện membership không thoả ở request này) thì mọi thao tác
        // bằng token bị từ chối. Thao tác ghi còn kiểm quyền người tạo trên từng tài khoản / role (`authority`).
        let rail = self.guardrails.allowed(tenant.id()).await?;
        let creator =
            self.authority_at(&tenant, Some(row.created_by), Some(&facts), Some(&rail)).await?;
        if !creator.has(&crate::permissions::SCIM_MANAGE) {
            tracing::info!(token_id = %row.id, "SCIM token refused: its creator cannot manage SCIM now");
            return Err(creator_cannot_manage());
        }
        let now = Timestamp::now();
        if row.last_used_at.is_none_or(|used| used < now - Duration::from_mins(TOUCH_EVERY_MINUTES))
        {
            // Ghi lỗi thì chỉ ghi log: dấu "dùng lần cuối" không đáng làm hỏng lần đồng bộ.
            let touched = async {
                let transaction = tenant.db().begin_write().await?;
                transaction
                    .update::<ScimTokenRow>()
                    .set(ScimTokenRow::LAST_USED_AT, Some(now))
                    .filter(ScimTokenRow::ID.eq(row.id))
                    .exec()
                    .await?;
                transaction.commit().await
            }
            .await;
            if let Err(error) = touched {
                tracing::warn!(token_id = %row.id, %error, "could not record the use of a SCIM token");
            }
        }
        tracing::debug!(token_id = %row.id, "SCIM request authenticated");
        Ok(ScimCaller { tenant, created_by: row.created_by, facts, rail })
    }
}

/// 403 khi người tạo token không còn quyền quản lý SCIM.
fn creator_cannot_manage() -> ScimError {
    ScimError::new(
        403,
        None,
        "The person who created this SCIM token cannot manage SCIM now (`auth.scim.manage`), or their \
         account is disabled or gone. Create a new token with someone who can.",
    )
}

/// Thu hồi mọi token SCIM do người `user_id` tạo, trong `transaction` (transaction khoá tài khoản),
/// mỗi token một event `auth.scim_token_revoked`. Token SCIM mạnh đúng bằng người tạo lúc dùng: tài
/// khoản bị khoá hết đường vào (đổi email qua SCIM, "không phải tôi"…) mà token nó tạo còn sống thì
/// kẻ đã giữ tài khoản vẫn hành động với quyền sau này của tài khoản.
pub(crate) async fn revoke_created_by_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    actor: Actor,
    user_id: Uuid,
) -> Result<(), Error> {
    let rows = transaction
        .find::<ScimTokenRow>()
        .filter(ScimTokenRow::CREATED_BY.eq(user_id))
        .all()
        .await?;
    for row in rows {
        transaction.delete::<ScimTokenRow>().filter(ScimTokenRow::ID.eq(row.id)).exec().await?;
        let event = events::ScimTokenRevoked(Change::deleted(token_snapshot(&row)));
        let subject = Some(format!("auth.scim_token:{}", row.id));
        outbox.record(transaction, tenant, actor, subject, &event).await?;
        tracing::info!(token_id = %row.id, %user_id, "SCIM token revoked with its creator's credentials");
    }
    Ok(())
}

/// Khách ghi trong token SCIM; `None` khi chuỗi không phải token SCIM.
fn tenant_of(secret: &str) -> Option<TenantId> {
    let rest = secret.strip_prefix(TOKEN_PREFIX)?;
    let hex = rest.get(..32)?;
    let random = rest.get(32..)?.strip_prefix('_')?;
    if random.is_empty() || !hex.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    Uuid::try_parse(hex).ok().map(TenantId::from_uuid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_khach_tu_token() {
        let id = Uuid::now_v7();
        let secret = format!("{TOKEN_PREFIX}{}_abc", id.simple());
        assert_eq!(tenant_of(&secret), Some(TenantId::from_uuid(id)));
        assert_eq!(tenant_of(&format!("{TOKEN_PREFIX}{}_", id.simple())), None);
        assert_eq!(tenant_of("axk1_abc"), None);
        assert_eq!(tenant_of(&format!("{TOKEN_PREFIX}XYZ")), None);
    }
}
