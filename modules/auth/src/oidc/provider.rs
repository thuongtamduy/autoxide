//! Nhà cung cấp đăng nhập của khách (bảng `auth_oidc_provider`): quản trị khách khai
//! Google, Microsoft, GitHub hay một issuer OIDC bất kỳ. `client_secret` mã hoá khi lưu bằng lớp
//! AEAD của kernel và không bao giờ trả lại.

use autoxide_kernel::time::Timestamp;

use autoxide_kernel::access::{Principal, Realm};
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::json;
use uuid::Uuid;

use super::client::OidcClient;
use super::configurer::lock_configurer;
use super::provider_fields::{check, check_slug, default_scopes, domains, normalize_scopes};
use super::source::Source;
use crate::events;

/// Một nhà cung cấp đăng nhập (`auth_oidc_provider`). Khoá chính (`tenant_id`, `id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_oidc_provider", scope = tenant)]
pub(crate) struct ProviderRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub slug: String,
    pub kind: String,
    pub name: String,
    /// `None` với GitHub (github.com); GitHub Enterprise Server: địa chỉ gốc của máy chủ.
    pub issuer: Option<String>,
    pub client_id: String,
    /// `sealed:v1:<key_id>:…` (mang số phiên bản khoá).
    pub client_secret: String,
    pub scopes: String,
    /// JSON: mảng địa chỉ quay về được phép.
    pub redirect_uris: String,
    /// JSON: mảng tên miền email được phép; `None`: mọi tên miền.
    pub allowed_email_domains: Option<String>,
    pub allow_signup: bool,
    /// `staff` hay `end_user`: loại tài khoản đăng nhập bằng nhà cung cấp này.
    pub realm: String,
    pub default_org_id: Option<Uuid>,
    pub default_role_id: Option<Uuid>,
    pub enabled: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Người bảo lãnh nơi phát danh tính đang lưu: đã đặt chính `issuer` + `client_id` đó, hay xác nhận rõ ràng nó
    /// (`ProviderChanges::confirm_source`). `None`: chưa ai, hay người đó mất vai.
    pub configured_by: Option<Uuid>,
}

pub(crate) type Provider = ProviderRow;

/// Mục đích của lớp mã hoá cho `client_secret` (dữ liệu đi kèm: khách + ID nhà cung cấp).
const SECRET_PURPOSE: &str = "auth.oidc_client_secret";

pub(crate) const GOOGLE_ISSUER: &str = "https://accounts.google.com";
pub(crate) const MICROSOFT_ISSUER: &str = "https://login.microsoftonline.com/organizations/v2.0";

/// Loại nhà cung cấp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Google,
    Microsoft,
    Github,
    Oidc,
}

impl Kind {
    pub(crate) fn parse(raw: &str) -> Option<Kind> {
        match raw {
            "google" => Some(Kind::Google),
            "microsoft" => Some(Kind::Microsoft),
            "github" => Some(Kind::Github),
            "oidc" => Some(Kind::Oidc),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::Google => "google",
            Kind::Microsoft => "microsoft",
            Kind::Github => "github",
            Kind::Oidc => "oidc",
        }
    }
}

impl Provider {
    pub(crate) fn kind(&self) -> Kind {
        Kind::parse(&self.kind).unwrap_or(Kind::Oidc)
    }

    pub(crate) fn realm(&self) -> Realm {
        crate::user::realm_of(&self.realm)
    }

    pub(crate) fn redirect_uris(&self) -> Vec<String> {
        serde_json::from_str(&self.redirect_uris).unwrap_or_default()
    }

    pub(crate) fn allowed_email_domains(&self) -> Option<Vec<String>> {
        self.allowed_email_domains.as_deref().and_then(|raw| serde_json::from_str(raw).ok())
    }

    pub(crate) fn has_secret(&self) -> bool {
        !self.client_secret.is_empty()
    }
}

/// Nhà cung cấp mới.
pub(crate) struct NewProvider {
    pub slug: String,
    pub kind: String,
    pub name: String,
    pub issuer: Option<String>,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub scopes: Option<String>,
    pub redirect_uris: Vec<String>,
    pub allowed_email_domains: Option<Vec<String>>,
    pub allow_signup: bool,
    pub realm: Realm,
    pub default_org_id: Option<Uuid>,
    pub default_role_id: Option<Uuid>,
    pub enabled: bool,
}

/// Thay đổi của nhà cung cấp; `None`: giữ nguyên. `Some(None)`: xoá giá trị.
#[derive(Default)]
pub(crate) struct ProviderChanges {
    pub name: Option<String>,
    pub issuer: Option<Option<String>>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub scopes: Option<String>,
    pub redirect_uris: Option<Vec<String>>,
    pub allowed_email_domains: Option<Option<Vec<String>>>,
    pub allow_signup: Option<bool>,
    pub default_org_id: Option<Option<Uuid>>,
    pub default_role_id: Option<Option<Uuid>>,
    pub enabled: Option<bool>,
    /// Người sửa bảo lãnh nơi phát danh tính đang lưu, thay người trước.
    pub confirm_source: bool,
}

/// Nhà cung cấp sau khi sửa.
pub(crate) struct UpdatedProvider {
    pub provider: Provider,
    /// Số liên kết tài khoản đã gỡ vì nơi phát danh tính đổi; `None`: nơi phát không đổi.
    pub removed_links: Option<u64>,
}

pub(crate) struct ProviderService {
    pub secrets: SecretKey,
    pub outbox: Outbox,
    /// Danh mục permission: kiểm "chỉ cấp được quyền mình có" cho role mặc định.
    pub catalog: autoxide_kernel::unstable::access::PermissionCatalog,
}

impl ProviderService {
    /// Mọi nhà cung cấp của khách, theo thứ tự tạo.
    pub(crate) async fn list(&self, tenant: &TenantContext) -> Result<Vec<Provider>, Error> {
        tenant.db().read().find::<ProviderRow>().order_asc(ProviderRow::ID).all().await
    }

    /// Một trang nhà cung cấp của khách (`enabled_only`: chỉ cái đang bật), mới nhất trước trừ `order=asc`; keyset trên khoá chính (tenant_id, id) / index (tenant_id, enabled, id).
    pub(crate) async fn page(
        &self,
        tenant: &TenantContext,
        enabled_only: bool,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<Provider>, Error> {
        let read = tenant.db().read();
        let mut select = read.find::<ProviderRow>();
        if enabled_only {
            select = select.filter(ProviderRow::ENABLED.eq(true));
        }
        select.page_keyed(ProviderRow::ID, |row| row.id, page).await
    }

    pub(crate) async fn get(&self, tenant: &TenantContext, id: Uuid) -> Result<Provider, Error> {
        tenant
            .db()
            .read()
            .find::<ProviderRow>()
            .filter(ProviderRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found_id(id))
    }

    /// Nhà cung cấp đang bật mang `slug` của khách; không có (kể cả của khách khác) thì
    /// `auth.oidc_provider_not_found`. Bản vừa commit: lượt đăng nhập ghi theo nó.
    pub(crate) async fn enabled_by_slug(
        &self,
        tenant: &TenantContext,
        slug: &str,
    ) -> Result<Provider, Error> {
        tenant
            .db()
            .read_latest()
            .find::<ProviderRow>()
            .filter(ProviderRow::SLUG.eq(slug.to_owned()))
            .filter(ProviderRow::ENABLED.eq(true))
            .one()
            .await?
            .ok_or_else(|| not_found_slug(slug))
    }

    /// Nhà cung cấp `id`, bản vừa commit; `None`: không còn.
    pub(super) async fn latest(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<Provider>, Error> {
        let latest = tenant.db().read_latest();
        latest.find::<ProviderRow>().filter(ProviderRow::ID.eq(id)).one().await
    }

    /// `client_secret` đã giải mã.
    pub(crate) async fn secret(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
    ) -> Result<String, Error> {
        if !provider.has_secret() {
            return Ok(String::new());
        }
        let sealer = self.secrets.sealer().await?;
        let opened = sealer.open(
            tenant.id(),
            SECRET_PURPOSE,
            &provider.id.to_string(),
            &provider.client_secret,
        )?;
        String::from_utf8(opened.to_vec()).map_err(Error::internal)
    }

    async fn seal(&self, tenant: &TenantContext, id: Uuid, secret: &str) -> Result<String, Error> {
        if secret.is_empty() {
            return Ok(String::new());
        }
        let sealer = self.secrets.sealer().await?;
        sealer.seal(tenant.id(), SECRET_PURPOSE, &id.to_string(), secret.as_bytes())
    }

    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        client: &OidcClient,
        input: NewProvider,
    ) -> Result<Provider, Error> {
        // Nhà cung cấp tự liên kết tài khoản theo quyền của người cấu hình,
        // không theo phạm vi key: API key không được thêm hay sửa nó (pentest 2026-11).
        crate::access::require_session(principal)?;
        // Người cấu hình được ghi lại và quyền của họ ở khách này quyết việc tự liên kết: người vào bằng uỷ quyền / hỗ
        // trợ không có tài khoản ở đây.
        crate::access::require_home_account(principal)?;
        let mut problems = Vec::new();
        let slug = input.slug.trim().to_ascii_lowercase();
        problems.extend(check_slug(&slug));
        let kind = Kind::parse(&input.kind);
        if kind.is_none() {
            problems.push(FieldError::new(
                "kind",
                "invalid",
                "must be `google`, `microsoft`, `github` or `oidc`",
            ));
        }
        let kind = kind.unwrap_or(Kind::Oidc);
        let id = Uuid::now_v7();
        let now = Timestamp::now();
        let mut row = Provider {
            tenant_id: TenantKey::new(tenant.id()),
            id,
            slug: slug.clone(),
            kind: kind.as_str().to_owned(),
            name: input.name.trim().to_owned(),
            issuer: input.issuer.map(|issuer| issuer.trim().trim_end_matches('/').to_owned()),
            client_id: input.client_id.trim().to_owned(),
            client_secret: String::new(),
            scopes: input
                .scopes
                .map_or_else(|| default_scopes(kind).to_owned(), |s| normalize_scopes(&s)),
            redirect_uris: json!(input.redirect_uris).to_string(),
            allowed_email_domains: input
                .allowed_email_domains
                .as_ref()
                .map(|list| json!(domains(list)).to_string()),
            allow_signup: input.allow_signup,
            realm: crate::user::entity::realm_str(input.realm).to_owned(),
            default_org_id: input.default_org_id,
            default_role_id: input.default_role_id,
            enabled: input.enabled,
            created_at: now,
            updated_at: now,
            configured_by: Some(principal.user_id()),
        };
        if kind == Kind::Google && row.issuer.is_none() {
            row.issuer = Some(GOOGLE_ISSUER.to_owned());
        }
        if kind == Kind::Microsoft && row.issuer.is_none() {
            row.issuer = Some(MICROSOFT_ISSUER.to_owned());
        }
        let secret = input.client_secret.unwrap_or_default();
        problems.extend(check(
            &row,
            client,
            &input.redirect_uris,
            input.allowed_email_domains.as_deref(),
        ));
        if kind != Kind::Oidc && secret.trim().is_empty() {
            problems.push(FieldError::new(
                "client_secret",
                "required",
                "is required for Google, Microsoft and GitHub",
            ));
        }
        let latest = tenant.db().read_latest();
        problems.extend(self.check_defaults(&latest, tenant, principal, &row).await?);
        crate::role::refuse_grants(problems)?;
        row.client_secret = self.seal(tenant, id, secret.trim()).await?;
        let transaction = tenant.db().begin_write().await?;
        if let Err(error) = lock_configurer(&transaction, principal).await {
            transaction.rollback().await?;
            return Err(error);
        }
        if let Err(error) = self.require_default_unit_active(&transaction, tenant, &row).await {
            transaction.rollback().await?;
            return Err(error);
        }
        match transaction.insert(row.clone()).exec().await {
            Ok(_) => {}
            Err(error) if is_unique_violation(&error) => return Err(slug_taken(&slug)),
            Err(error) => return Err(error),
        }
        let event = events::OidcProviderCreated(Change::created(describe(&row)));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(row.id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(provider_id = %row.id, kind = row.kind.as_str(), "sign-in provider added");
        Ok(row)
    }

    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        client: &OidcClient,
        id: Uuid,
        expected: Option<Timestamp>,
        changes: ProviderChanges,
    ) -> Result<UpdatedProvider, Error> {
        crate::access::require_session(principal)?;
        crate::access::require_home_account(principal)?;
        let sealed = match &changes.client_secret {
            Some(secret) => Some(self.seal(tenant, id, secret.trim()).await?),
            None => None,
        };
        let transaction = tenant.db().begin_write().await?;
        if let Err(error) = lock_configurer(&transaction, principal).await {
            transaction.rollback().await?;
            return Err(error);
        }
        // Sửa trên bản vừa khoá, không trên bản đọc từ trước: hai người cùng sửa thì người sau không trả lại giá trị người
        // trước vừa đổi (bật lại nhà cung cấp vừa tắt, secret cũ).
        let Some(before) = locked(&transaction, id).await? else {
            transaction.rollback().await?;
            return Err(not_found_id(id));
        };
        if expected.is_some_and(|version| version != before.updated_at) {
            transaction.rollback().await?;
            return Err(autoxide_kernel::version::changed());
        }
        // Người sửa có tự nêu đủ nơi phát không (Google chỉ có một issuer). Nêu một nửa thì nửa kia là của người khác, có thể vừa
        // đổi ngay trước đó.
        let names_source = changes.client_id.is_some()
            && (changes.issuer.is_some() || before.kind() == Kind::Google);
        let mut row = before.clone();
        if let Some(name) = changes.name {
            row.name = name.trim().to_owned();
        }
        if let Some(issuer) = changes.issuer {
            row.issuer = issuer.map(|issuer| issuer.trim().trim_end_matches('/').to_owned());
            match row.kind() {
                Kind::Google if row.issuer.is_none() => row.issuer = Some(GOOGLE_ISSUER.to_owned()),
                Kind::Microsoft if row.issuer.is_none() => {
                    row.issuer = Some(MICROSOFT_ISSUER.to_owned());
                }
                _ => {}
            }
        }
        if let Some(client_id) = changes.client_id {
            row.client_id = client_id.trim().to_owned();
        }
        if let Some(scopes) = changes.scopes {
            row.scopes = normalize_scopes(&scopes);
        }
        let redirect_uris = changes.redirect_uris.unwrap_or_else(|| before.redirect_uris());
        row.redirect_uris = json!(redirect_uris).to_string();
        let allowed = match changes.allowed_email_domains {
            Some(list) => list,
            None => before.allowed_email_domains(),
        };
        row.allowed_email_domains = allowed.as_ref().map(|list| json!(domains(list)).to_string());
        if let Some(allow) = changes.allow_signup {
            row.allow_signup = allow;
        }
        if let Some(org) = changes.default_org_id {
            row.default_org_id = org;
        }
        if let Some(role) = changes.default_role_id {
            row.default_role_id = role;
        }
        if let Some(enabled) = changes.enabled {
            row.enabled = enabled;
        }
        let secret_changed = sealed.is_some();
        if let Some(sealed) = sealed {
            row.client_secret = sealed;
        }
        let mut problems = check(&row, client, &redirect_uris, allowed.as_deref());
        // Mọi lần sửa, không chỉ khi đổi trường mặc định: người sửa nhà cung cấp còn role mặc định
        // (issuer, client, tự đăng ký, tên miền…) quyết định ai nhận role đó, nên phải tự trao được nó.
        problems.extend(self.check_defaults(&transaction, tenant, principal, &row).await?);
        if secret_changed && row.kind() != Kind::Oidc && !row.has_secret() {
            problems.push(FieldError::new(
                "client_secret",
                "required",
                "is required for Google, Microsoft and GitHub",
            ));
        }
        // Secret đang lưu là của client ở issuer cũ: không bao giờ gửi nó tới một máy chủ khác.
        if row.issuer != before.issuer && before.has_secret() && !secret_changed {
            problems.push(FieldError::new(
                "client_secret",
                "required",
                "is required when `issuer` changes, because the stored secret belongs to the old \
                 issuer (an empty string for a public client)",
            ));
        }
        if let Err(error) = crate::role::refuse_grants(problems) {
            transaction.rollback().await?;
            return Err(error);
        }
        // Chỉ khi lần này đặt nút hay role mặc định: nút ngừng hoạt động về sau không được cản việc tắt hay sửa nhà cung cấp.
        let defaults = |row: &Provider| (row.default_org_id, row.default_role_id);
        if defaults(&row) != defaults(&before)
            && let Err(error) = self.require_default_unit_active(&transaction, tenant, &row).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        // Người bảo lãnh nơi phát là người đã đặt chính nó: đổi tên, sửa trường khác hay chỉ đổi một nửa nơi phát không biến
        // ai thành người bảo lãnh phần do người khác đặt.
        let moved = Source::of(&row) != Source::of(&before);
        if changes.confirm_source || (moved && names_source) {
            row.configured_by = Some(principal.user_id());
        } else if before.configured_by != Some(principal.user_id()) && opens_more(&before, &row) {
            transaction.rollback().await?;
            return Err(Error::validation(vec![source_unconfirmed()]));
        }
        row.updated_at = Timestamp::now();
        // Chỉ các cột đổi được; khoá chính, `slug`, `kind`, `realm`, `created_at` giữ nguyên.
        transaction
            .update::<ProviderRow>()
            .set(ProviderRow::NAME, row.name.clone())
            .set(ProviderRow::ISSUER, row.issuer.clone())
            .set(ProviderRow::CLIENT_ID, row.client_id.clone())
            .set(ProviderRow::CLIENT_SECRET, row.client_secret.clone())
            .set(ProviderRow::SCOPES, row.scopes.clone())
            .set(ProviderRow::REDIRECT_URIS, row.redirect_uris.clone())
            .set(ProviderRow::ALLOWED_EMAIL_DOMAINS, row.allowed_email_domains.clone())
            .set(ProviderRow::ALLOW_SIGNUP, row.allow_signup)
            .set(ProviderRow::DEFAULT_ORG_ID, row.default_org_id)
            .set(ProviderRow::DEFAULT_ROLE_ID, row.default_role_id)
            .set(ProviderRow::ENABLED, row.enabled)
            .set(ProviderRow::UPDATED_AT, row.updated_at)
            .set(ProviderRow::CONFIGURED_BY, row.configured_by)
            .filter(ProviderRow::ID.eq(id))
            .exec()
            .await?;
        // Liên kết chỉ có giá trị với nơi phát đã tạo ra nó (`source.rs`).
        let removed_links = if Source::of(&row) == Source::of(&before) {
            None
        } else {
            Some(super::identity::delete_for_provider(&transaction, id).await?)
        };
        let after = events::UpdatedOidcProvider {
            provider: describe(&row),
            secret_changed,
            configured_by: (row.configured_by != before.configured_by).then_some(row.configured_by),
            removed_links,
        };
        let event = events::OidcProviderUpdated { before: describe(&before), after };
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(provider_id = %id, removed_links, "sign-in provider changed");
        Ok(UpdatedProvider { provider: row, removed_links })
    }

    /// Xoá nhà cung cấp `id` cùng mọi liên kết tài khoản tới nó (người chỉ đăng nhập bằng nó phải
    /// đặt lại mật khẩu bằng email).
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng trước khi xoá liên kết: lượt đăng nhập đang thêm liên kết hoặc xong trước (bị xoá ở đây), hoặc thấy nhà
        // cung cấp không còn.
        let Some(before) = locked(&transaction, id).await? else {
            transaction.rollback().await?;
            return Err(not_found_id(id));
        };
        if expected.is_some_and(|version| version != before.updated_at) {
            transaction.rollback().await?;
            return Err(autoxide_kernel::version::changed());
        }
        super::identity::delete_for_provider(&transaction, id).await?;
        transaction.delete::<ProviderRow>().filter(ProviderRow::ID.eq(id)).exec().await?;
        let event = events::OidcProviderDeleted(Change::deleted(describe(&before)));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(provider_id = %id, "sign-in provider removed");
        Ok(())
    }
}

/// Dòng nhà cung cấp `id`, khoá tới hết `transaction`.
async fn locked(transaction: &TenantTx, id: Uuid) -> Result<Option<Provider>, Error> {
    transaction.find::<ProviderRow>().filter(ProviderRow::ID.eq(id)).for_update().one().await
}

/// Lần sửa `before` → `row` (cùng nơi phát) có mở thêm đường vào không: ai đăng nhập được, tài khoản mới nhận gì, trình
/// duyệt quay về đâu, bật lại. Đổi tên, thay `client_secret`, đóng tự đăng ký, tắt nhà cung cấp thì không — ai quản lý nhà
/// cung cấp cũng làm được ngay mà không phải bảo lãnh nơi phát.
fn opens_more(before: &Provider, row: &Provider) -> bool {
    let mut same = row.clone();
    same.name.clone_from(&before.name);
    same.client_secret.clone_from(&before.client_secret);
    if !row.allow_signup {
        same.allow_signup = before.allow_signup;
    }
    if !row.enabled {
        same.enabled = before.enabled;
    }
    same != *before
}

fn source_unconfirmed() -> FieldError {
    FieldError::new(
        "confirm_source",
        "required",
        "must be `true` for this change, because someone else set `issuer` and `client_id` (or nobody \
         answers for them now): check both, then send it to answer for them yourself. Accounts linked by \
         email or created by this provider then open only within your permissions",
    )
}

/// Bỏ "người cấu hình" (`configured_by = NULL`) của mọi nhà cung cấp do người `user_id` cấu hình,
/// trong `connection` (transaction khoá tài khoản), mỗi nhà cung cấp một event
/// `auth.oidc_provider_updated`. Vai này đo bằng quyền HIỆN TẠI của người đó, nên hết cùng lúc tài khoản bị khoá hay được
/// lấy lại, không trở về khi tài khoản mở lại. Từ đó tới khi có người quản lý
/// xác nhận nơi phát (`confirm_source`): không tự liên kết, và liên kết tự gộp chỉ mở tài khoản không có quyền nào; liên
/// kết chủ tài khoản tự gắn vẫn đăng nhập được.
pub(crate) async fn forget_configurer_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
) -> Result<(), Error> {
    let rows = transaction
        .find::<ProviderRow>()
        .filter(ProviderRow::CONFIGURED_BY.eq(Some(user_id)))
        .order_asc(ProviderRow::ID)
        .for_update()
        .all()
        .await?;
    for row in rows {
        let before = describe(&row);
        transaction
            .update::<ProviderRow>()
            .set(ProviderRow::CONFIGURED_BY, None)
            .set(ProviderRow::UPDATED_AT, Timestamp::now())
            .filter(ProviderRow::ID.eq(row.id))
            .exec()
            .await?;
        // `configured_by: null`: người cấu hình vừa bị bỏ; bí mật không đổi.
        let after = events::UpdatedOidcProvider {
            provider: describe(&row),
            secret_changed: false,
            configured_by: Some(None),
            removed_links: None,
        };
        let event = events::OidcProviderUpdated { before, after };
        outbox.record(transaction, tenant, actor, subject(row.id), &event).await?;
        tracing::info!(provider_id = %row.id, %user_id, "sign-in provider lost its configurer");
    }
    Ok(())
}

fn subject(id: Uuid) -> Option<String> {
    Some(format!("auth.oidc_provider:{id}"))
}

/// Bản mô tả cho event — không bao giờ có `client_secret`.
fn describe(row: &Provider) -> events::OidcProviderSnapshot {
    events::OidcProviderSnapshot {
        slug: row.slug.clone(),
        kind: row.kind.clone(),
        name: row.name.clone(),
        issuer: row.issuer.clone(),
        client_id: row.client_id.clone(),
        scopes: row.scopes.clone(),
        redirect_uris: row.redirect_uris(),
        allowed_email_domains: row.allowed_email_domains(),
        allow_signup: row.allow_signup,
        realm: row.realm.clone(),
        default_org_id: row.default_org_id,
        default_role_id: row.default_role_id,
        enabled: row.enabled,
    }
}

fn not_found_id(id: Uuid) -> Error {
    Error::not_found(
        "auth.oidc_provider_not_found",
        "There is no sign-in provider `{slug}`. See the list at `GET /api/v1/auth/oidc/providers`.",
    )
    .with_param("slug", id)
}

pub(crate) fn not_found_slug(slug: &str) -> Error {
    Error::not_found(
        "auth.oidc_provider_not_found",
        "There is no sign-in provider `{slug}`. See the list at `GET /api/v1/auth/oidc/providers`.",
    )
    .with_param("slug", slug)
}

fn slug_taken(slug: &str) -> Error {
    Error::conflict("auth.oidc_slug_taken", "There is already a sign-in provider named `{slug}`.")
        .with_param("slug", slug)
}
