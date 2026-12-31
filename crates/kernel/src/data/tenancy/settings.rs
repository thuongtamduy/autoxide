//! Per-tenant configuration and secrets.
//!
//! - A module declares the per-tenant configuration it accepts through `Manifest::tenant_settings`
//!   ([`TenantSetting`], name `<module>.<key>`, e.g. `mail.connection.smtp.url`); the kernel declares
//!   `kernel.public_url`.
//! - A setting can be placed in a group ([`TenantSetting::group`]). The [`CONNECTION_GROUP`] group is
//!   connections to partners (SMTP server, SMS gateway, storage service…): the name must have the form
//!   `<module>.connection.<kind>.<field>` (e.g. `mail.connection.smtp.url`), and a secret field is declared
//!   with `.secret()`. `GET /api/v1/kernel/settings?group=connection` is the source of the "Partner
//!   connections" screen.
//! - Modules read through the [`TenantSettings`] trait (`context.require::<dyn TenantSettings>()`). When a
//!   tenant has not set a value, the module uses the shared configuration (environment variables) as before.
//! - Stored in the table `kernel_tenant_settings` (tenant level, in the tenant's database); a secret is
//!   encrypted with [`Sealer`](crate::secret::Sealer) and is **never** returned in the API, logs or events:
//!   the event `kernel.setting_changed` ([`SettingChanged`]) carries the old and new value of the others only.
//! - A module checks a new value against the tenant's data with a [`SettingGuard`].
//! - Managed through `GET /api/v1/kernel/settings`, `PUT` / `DELETE /api/v1/kernel/settings/{name}`
//!   (permission `kernel.settings.manage`) and the tool `kernel.list_settings`. Platform staff set values for
//!   any tenant through `…/kernel/tenants/{id}/settings…`.
//! - A setting can declare a checker ([`TenantSetting::checked`]): an invalid value is rejected when set (422).
//!   Modules read with [`parsed_setting`]: a stored value that is no longer valid (a stricter checker in a new
//!   version) logs a warning and uses the shared configuration, without breaking the request.
//! - Reads go through a per-tenant cache (one query fetches every setting of the tenant, kept for
//!   `AUTOXIDE_TENANCY_CACHE_SECONDS`): a module that reads on a hot path (a language setting on every
//!   request) adds no query. A set / remove on this server clears the cache at once; other servers see it
//!   within the TTL.

use crate::time::Timestamp;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::http::Validate;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use zeroize::Zeroizing;

use super::{DatabaseRegistry, TenantContext, TenantId};
use crate::access::{Permission, Principal, Risk};
use crate::db::{Queries as _, TenantKey};
use crate::error::{Error, FieldError};
use crate::event::{Actor, Event, EventInfo, Outbox};
use crate::response::{Data, Problem};
use crate::secret::SecretKey;
use uuid::Uuid;

/// Reads / writes the per-tenant configuration of the caller's own tenant.
pub const SETTINGS_MANAGE: Permission = Permission::new(
    "kernel.settings.manage",
    "Read and change the settings of this tenant (mail server, partner API keys…); secret values \
     can be replaced but never read back.",
)
.with_risk(Risk::SensitiveData);

/// Public URL of the tenant (links in emails…); when unset, `AUTOXIDE_HTTP_PUBLIC_URL`.
pub const PUBLIC_URL: TenantSetting = TenantSetting::new(
    "kernel.public_url",
    "Public address of this tenant's site, e.g. `https://app.example.com` (scheme and host only). \
     Links in mails sent for this tenant (sign-in links, invitations, password resets, email \
     checks, unsubscribe links) open on it: the server's link addresses keep \
     their path, only the start changes. When unset, the server's addresses are used as set. \
     With several tenants it must be `https`, on the default port, on a domain this tenant has \
     verified (or the platform's own host); a value stored before that no longer meets this is \
     ignored and flagged with `problem`. With one tenant, `https` except on `localhost`.",
)
.checked(site_origin)
// Đổi nơi link trong mail (đặt lại mật khẩu, đăng nhập bằng link) mở ra là đổi chỗ cửa vào tài khoản đi tới: phiên cũ bị
// lấy cắp không được trỏ nó về tên miền của kẻ chiếm (step-up).
.needs_step_up();

fn site_origin(raw: &str) -> Result<(), FieldError> {
    if origin_of(raw.trim()).is_some_and(|origin| origin == raw.trim().trim_end_matches('/')) {
        Ok(())
    } else {
        Err(FieldError::new(
            "value",
            "invalid",
            "must be an address such as `https://shop.example`, with no path",
        ))
    }
}

/// The `scheme://host[:port]` head of an http(s) address; `None` when it is not one.
fn origin_of(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let host_len = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if host_len == 0 || rest[..host_len].contains(['@', ' ', '{', '}']) {
        return None;
    }
    Some(&url[..url.len() - rest.len() + host_len])
}

/// Maximum length of one value.
const VALUE_MAX: usize = 4000;

/// Value checker of a setting: `Err` with an error for the `value` field (the message template has a
/// translation like every `FieldError`).
pub type SettingCheck = fn(&str) -> Result<(), FieldError>;

/// Group of settings for connections to partners (cross-check design batch 2): the name must have the form
/// `<module>.connection.<kind>.<field>`.
pub const CONNECTION_GROUP: &str = "connection";

/// A setting a module accepts per tenant.
#[derive(Debug, Clone, Copy)]
pub struct TenantSetting {
    name: &'static str,
    description: &'static str,
    secret: bool,
    check: Option<SettingCheck>,
    group: Option<&'static str>,
    /// Placeholders a link setting must contain ([`TenantSetting::link`]).
    placeholders: &'static [&'static str],
    /// Changing it needs the session's recent authentication ([`TenantSetting::needs_step_up`]).
    step_up: bool,
}

// So theo tên (tên là duy nhất trong sổ); không so con trỏ hàm của bộ kiểm.
impl PartialEq for TenantSetting {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.secret == other.secret
    }
}

impl Eq for TenantSetting {}

impl TenantSetting {
    /// Setting `name` (`<module>.<key>`; the key is one or more segments of lowercase letters, digits, `_`
    /// joined by dots), with an English description for administrators.
    pub const fn new(name: &'static str, description: &'static str) -> Self {
        TenantSetting {
            name,
            description,
            secret: false,
            check: None,
            group: None,
            placeholders: &[],
            step_up: false,
        }
    }

    /// Setting or removing the value needs the session's recent authentication (step-up): for a setting whose
    /// change weakens security (e.g. the step-up policy), so a stolen old session cannot switch it off first.
    pub const fn needs_step_up(mut self) -> Self {
        self.step_up = true;
        self
    }

    /// A link in mail the tenant may point at its own page (group `LINK_GROUP`, see [`SiteLinks::link`]):
    /// the value is a whole `https://` address on one of the tenant's hosts that contains every one of
    /// `placeholders` (e.g. `{token}`). Name it `<module>.link.<key>`.
    pub const fn link(
        name: &'static str,
        description: &'static str,
        placeholders: &'static [&'static str],
    ) -> Self {
        let mut setting = TenantSetting::new(name, description).checked(links::link_template);
        setting.group = Some(LINK_GROUP);
        setting.placeholders = placeholders;
        setting
    }

    /// A domain of the tenant's own (group `DOMAIN_GROUP`, see [`SiteLinks::own_domain`]): a bare domain name
    /// that, in multi-tenant mode, this tenant has verified (`POST /api/v1/kernel/domains`) — checked when set
    /// and again every time it is used, so a domain the tenant loses or that moves to another tenant stops
    /// counting at once. Name it `<module>.<key>`.
    pub const fn own_domain(name: &'static str, description: &'static str) -> Self {
        let mut setting = TenantSetting::new(name, description).checked(links::domain_name);
        setting.group = Some(DOMAIN_GROUP);
        setting
    }

    /// The value is a secret: stored encrypted, never returned.
    pub const fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    /// The value must pass `check` when set (422 `validation_failed`, the error on the `value` field). A module
    /// uses the same value-parsing function for the checker and for [`parsed_setting`].
    pub const fn checked(mut self, check: SettingCheck) -> Self {
        self.check = Some(check);
        self
    }

    /// Places the setting in group `group` (lowercase, digits, `_`): the list can be filtered by group
    /// (`?group=`). The [`CONNECTION_GROUP`] group requires names of the form
    /// `<module>.connection.<kind>.<field>`.
    pub const fn group(mut self, group: &'static str) -> Self {
        self.group = Some(group);
        self
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The setting's group, if any.
    pub fn group_name(&self) -> Option<&'static str> {
        self.group
    }

    /// The stored row of this setting in `rows`, if the tenant has set it.
    fn row_in<'a>(&self, rows: &'a [SettingRow]) -> Option<&'a SettingRow> {
        rows.iter().find(|row| row.name == self.name)
    }

    pub fn description(&self) -> &'static str {
        self.description
    }

    pub fn is_secret(&self) -> bool {
        self.secret
    }
}

/// The value of a tenant setting. `Debug` does not print the secret; memory is wiped on drop.
#[derive(Clone)]
pub struct SettingValue {
    value: Zeroizing<String>,
    secret: bool,
}

impl SettingValue {
    /// A non-secret value (for fakes in tests; modules read through [`TenantSettings`]).
    pub fn new(value: impl Into<String>) -> Self {
        SettingValue { value: Zeroizing::new(value.into()), secret: false }
    }

    pub fn as_str(&self) -> &str {
        &self.value
    }
}

impl std::fmt::Debug for SettingValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.secret { f.write_str("SettingValue(<secret>)") } else { self.value.fmt(f) }
    }
}

/// The value of `setting` for `tenant`, parsed with `parse`; `None` when the tenant has not set it. A stored
/// value that `parse` rejects (e.g. the checker of a newer version is stricter) → a warning in the log and
/// `None`: the module uses the shared configuration instead of breaking the tenant's request.
pub async fn parsed_setting<T>(
    settings: &dyn TenantSettings,
    tenant: &TenantContext,
    setting: &TenantSetting,
    parse: impl FnOnce(&str) -> Result<T, FieldError>,
) -> Result<Option<T>, Error> {
    let Some(value) = settings.get(tenant, setting).await? else {
        return Ok(None);
    };
    match parse(value.as_str()) {
        Ok(parsed) => Ok(Some(parsed)),
        Err(problem) => {
            tracing::warn!(
                setting = setting.name,
                tenant_id = %tenant.id(),
                problem = %problem.message,
                "a tenant setting is not valid any more; the server-wide value is used"
            );
            Ok(None)
        }
    }
}

/// Reads a tenant's settings. Published by the `kernel` module.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait TenantSettings: Send + Sync {
    /// The value of `setting` for tenant `tenant`; `None` when the tenant has not set it.
    async fn get(
        &self,
        tenant: &TenantContext,
        setting: &TenantSetting,
    ) -> Result<Option<SettingValue>, Error>;

    /// The value of `setting` for a decision inside a write transaction of the module: takes the tenant's settings lock
    /// until `transaction` ends, then reads what is stored, without the cache of [`get`](Self::get). A save of that
    /// setting at the same moment, its [`SettingGuard`] included, runs entirely before or entirely after `transaction`:
    /// the way to close the gap a guard cannot see (the data it approved changes while the setting is being saved).
    ///
    /// Call it last, after every other row the transaction locks (units of the organization tree above all: their lock
    /// comes before this one). The default, for implementations in tests, is [`get`](Self::get).
    async fn get_locked(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        setting: &TenantSetting,
    ) -> Result<Option<SettingValue>, Error> {
        let _ = transaction;
        self.get(tenant, setting).await
    }
}

/// A row of the table `kernel_tenant_settings` (primary key: tenant and name).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_tenant_settings", scope = tenant)]
pub(crate) struct SettingRow {
    pub tenant_id: TenantKey,
    pub name: String,
    /// Plain text for ordinary settings, `sealed:…` for secrets.
    pub value: String,
    pub secret: bool,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

// Một cấu hình đã khai và trạng thái của nó ở khách hiện tại.
/// A setting the installed modules take per tenant, and its state in the current tenant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = TenantSettingState)]
pub(crate) struct SettingState {
    /// `<module>.<key>`, e.g. `kernel.public_url`; a partner connection is named
    /// `<module>.connection.<kind>.<field>`, e.g. `mail.connection.smtp.url`.
    #[schema(example = "kernel.public_url")]
    name: String,
    description: String,
    /// Group of the setting, to filter the list by (`?group=`); `connection`: a connection to a
    /// partner service (mail server, SMS gateway, storage service…). `null`: no group.
    #[schema(example = "connection")]
    group: Option<String>,
    /// Secret settings are stored encrypted and never returned: `value` is always `null`.
    secret: bool,
    /// Whether this tenant has set it; otherwise the server-wide configuration applies.
    is_set: bool,
    /// The value, for settings that are not secret and are set.
    value: Option<String>,
    updated_at: Option<Timestamp>,
    /// Version of the stored value (it changes each time the setting is set): send it as it is in `If-Match` (MCP:
    /// `version`) when removing the setting. `null`: this tenant has not set it.
    #[schema(example = "\"1766570000000000\"")]
    version: Option<String>,
    /// For a setting of a partner connection: the last time the connection was used (or tested
    /// with `POST /api/v1/kernel/settings/{name}/test`).
    #[serde(skip_serializing_if = "Option::is_none")]
    last_used_at: Option<Timestamp>,
    /// For a setting of a partner connection: why its last use failed; omitted when it worked.
    #[serde(skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
    /// The stored value is not used any more, and why: `kernel.public_url_unverified` /
    /// `kernel.link_unverified` / `kernel.domain_unverified` (its host is not a verified domain of this
    /// tenant — verify the domain or change the value). Omitted when the value is used.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "kernel.public_url_unverified")]
    problem: Option<String>,
}

/// The stored settings of one tenant (secret values still encrypted), kept in the cache.
type Stored = Arc<Vec<SettingRow>>;

/// When the cache holds more tenants than this, expired entries are dropped when a new entry is added.
const CACHE_PRUNE_AT: usize = 10_000;

/// Per-tenant settings service.
pub(crate) struct SettingsService {
    catalog: Catalog,
    secret: SecretKey,
    outbox: Outbox,
    /// How long the cache is kept (`AUTOXIDE_TENANCY_CACHE_SECONDS`).
    ttl: Duration,
    cache: Mutex<HashMap<TenantId, (Instant, Stored)>>,
    /// What a link setting's host is checked against (filled once the domains service exists).
    links: OnceLock<LinkTrust>,
    /// The per-node scope of the same system: store, cache, cross-checks (`system`).
    tree: system::Tree,
    /// Generation of each tenant's settings on this server, raised by every write: a read that missed the cache
    /// stores what it loaded only when no write happened meanwhile, so it never puts back values a write replaced.
    generations: Mutex<HashMap<TenantId, u64>>,
}

/// Purpose (AAD) when encrypting a secret value. The row name is also in the AAD, so a secret value cannot be
/// moved to another setting's row and opened there.
pub(crate) const PURPOSE: &str = "kernel.tenant_setting";

/// State of `setting` at a tenant, from the stored row `row` (if the tenant has set it).
fn state(setting: &TenantSetting, row: Option<&SettingRow>) -> SettingState {
    SettingState {
        name: setting.name.to_owned(),
        description: setting.description.to_owned(),
        group: setting.group.map(str::to_owned),
        secret: setting.secret,
        is_set: row.is_some(),
        // Dòng đã niêm phong của setting nay khai thường: giá trị lưu là bản mã hoá, không đưa ra.
        value: row.filter(|row| !setting.secret && !row.secret).map(|row| row.value.clone()),
        updated_at: row.map(|row| row.updated_at),
        version: row.map(|row| crate::version::etag(row.updated_at)),
        last_used_at: None,
        last_error: None,
        problem: None,
    }
}

impl SettingsService {
    pub(crate) fn new(catalog: Catalog, secret: SecretKey, outbox: Outbox, ttl: Duration) -> Self {
        SettingsService {
            catalog,
            secret,
            outbox,
            ttl,
            cache: Mutex::default(),
            links: OnceLock::new(),
            tree: system::Tree::default(),
            generations: Mutex::default(),
        }
    }

    /// Sets what link settings are checked against when set (once, at start).
    pub(crate) fn use_link_trust(&self, trust: LinkTrust) {
        let _ = self.links.set(trust);
    }

    /// Every stored setting of tenant `tenant`, through the cache. The `mutex` lock is held only within each
    /// statement, never across an `await`.
    async fn stored(&self, tenant: &TenantContext) -> Result<Stored, Error> {
        let cached =
            self.cache.lock().unwrap_or_else(PoisonError::into_inner).get(&tenant.id()).cloned();
        if let Some((at, rows)) = cached
            && at.elapsed() < self.ttl
        {
            return Ok(rows);
        }
        let generation = self.generation(tenant.id());
        let rows: Stored = Arc::new(tenant.db().read().find::<SettingRow>().all().await?);
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.len() >= CACHE_PRUNE_AT {
            let ttl = self.ttl;
            cache.retain(|_, (at, _)| at.elapsed() < ttl);
        }
        // Có lần ghi trong lúc đọc: không giữ bản vừa đọc (có thể đã cũ); lần đọc sau đọc lại.
        if self.generation(tenant.id()) == generation {
            cache.insert(tenant.id(), (Instant::now(), rows.clone()));
        }
        Ok(rows)
    }

    /// The current generation of tenant `tenant`'s settings (see `generations`).
    fn generation(&self, tenant: TenantId) -> u64 {
        self.generations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&tenant)
            .copied()
            .unwrap_or_default()
    }

    /// Drops tenant `tenant`'s settings from the cache (after a set / remove on this server).
    pub(crate) fn forget(&self, tenant: TenantId) {
        // Thế hệ tăng trước khi xoá: lần đọc trượt cache đang chạy sẽ thấy và không chèn bản cũ.
        *self
            .generations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(tenant)
            .or_default() += 1;
        self.cache.lock().unwrap_or_else(PoisonError::into_inner).remove(&tenant);
        self.tree.forget(tenant);
    }

    /// One page of [`list`](Self::list), by name. The settings are declared in code by the modules (a fixed
    /// set per build) and joined with the tenant's few stored values, so the page is cut in memory.
    pub(crate) async fn page(
        &self,
        tenant: &TenantContext,
        group: Option<&str>,
        page: &crate::pagination::PageRequest,
    ) -> Result<crate::pagination::Page<SettingState>, Error> {
        crate::pagination::page_of(
            self.list(tenant, group).await?,
            |state| state.name.clone(),
            page,
        )
    }

    /// Every declared setting, by name, with its state at tenant `tenant`; `group`: only the settings of that
    /// group (a group nobody declares: an empty list).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        group: Option<&str>,
    ) -> Result<Vec<SettingState>, Error> {
        // Trang quản trị đọc thẳng database: thấy ngay giá trị vừa đặt ở máy chủ khác.
        let rows = tenant.db().read().find::<SettingRow>().all().await?;
        let mut states: Vec<SettingState> = self
            .catalog
            .all()
            .iter()
            .filter(|setting| group.is_none_or(|group| setting.group == Some(group)))
            .map(|setting| state(setting, setting.row_in(&rows)))
            .collect();
        // Lần dùng / lỗi cuối của kết nối ra ngoài, gắn vào từng cài đặt của kết nối.
        let connections = crate::ops::connections::statuses(tenant).await?;
        for state in &mut states {
            if let Some(status) = crate::ops::connections::connection_of(&state.name)
                .and_then(|connection| connections.get(connection))
            {
                state.last_used_at = status.last_used_at;
                state.last_error = status.last_error.clone();
            }
        }
        // Giá trị đã lưu mà nay không dùng được (tên miền chưa / không còn xác minh): báo cho quản trị.
        let trust = self.links.get().cloned().unwrap_or_default();
        for state in &mut states {
            if let (Some(value), Ok(setting)) = (&state.value, self.catalog.find(&state.name)) {
                // Không đọc được ảnh chụp tên miền: trang vẫn trả, chỉ bỏ trống cờ (gửi thư vẫn từ chối — fail closed).
                match links::stored_problem(&trust, self, tenant, &setting, value).await {
                    Ok(problem) => state.problem = problem.map(str::to_owned),
                    Err(error) => tracing::warn!(
                        %error,
                        setting = setting.name(),
                        "cannot check a stored setting against the verified domains"
                    ),
                }
            }
        }
        states.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(states)
    }

    /// Sets setting `name` of tenant `tenant` (overwriting if present).
    pub(crate) async fn put(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        name: &str,
        value: &str,
    ) -> Result<SettingState, Error> {
        let setting = self.catalog.find(name)?;
        connection_step_up(&setting, principal)?;
        let name = setting.name;
        let value = value.trim();
        if value.is_empty() || value.chars().count() > VALUE_MAX {
            return Err(Error::validation(vec![
                FieldError::new(
                    "value",
                    "length",
                    "must be 1 to {value_max} characters long; remove the setting with `DELETE` \
                     instead of setting it empty",
                )
                .with_param("value_max", VALUE_MAX),
            ]));
        }
        if let Some(check) = setting.check
            && let Err(mut problem) = check(value)
        {
            problem.field = "value".to_owned();
            return Err(Error::validation(vec![problem]));
        }
        let trust = self.links.get().cloned().unwrap_or_default();
        if setting.group == Some(LINK_GROUP) {
            links::check_link(&trust, self, tenant, &setting, value)
                .await?
                .map_err(|problem| Error::validation(vec![problem]))?;
        }
        if setting.group == Some(DOMAIN_GROUP) {
            links::check_own_domain(&trust, tenant, value)
                .await?
                .map_err(|problem| Error::validation(vec![problem]))?;
        }
        if setting.name == PUBLIC_URL.name {
            links::check_public_url(&trust, tenant, value)
                .await?
                .map_err(|problem| Error::validation(vec![problem]))?;
        }
        let stored = if setting.secret {
            // Mã hoá TRƯỚC transaction: dẫn khoá có thể đọc database (khoá gốc giữ trong đó).
            let sealer = self.secret.sealer().await?;
            sealer.seal(tenant.id(), PURPOSE, name, value.as_bytes())?
        } else {
            value.to_owned()
        };
        let now = Timestamp::now();
        let row = SettingRow {
            tenant_id: TenantKey::new(tenant.id()),
            name: name.to_owned(),
            value: stored,
            secret: setting.secret,
            updated_by: Some(principal.user_id()),
            updated_at: now,
        };
        let transaction = tenant.db().begin_write().await?;
        let before = self.locked_row(&transaction, tenant, name).await?;
        self.check_tenant_change(&transaction, tenant, &setting, Some(value)).await?;
        transaction
            .insert(row)
            .on_conflict_update(
                [SettingRow::TENANT_ID.key(), SettingRow::NAME.key()],
                [
                    SettingRow::VALUE.updated(),
                    SettingRow::SECRET.updated(),
                    SettingRow::UPDATED_BY.updated(),
                    SettingRow::UPDATED_AT.updated(),
                ],
            )
            .exec()
            .await?;
        let event = SettingChanged::of(&setting, before.as_ref(), Some(value));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), Some(subject(name)), &event)
            .await?;
        transaction.commit().await?;
        self.forget(tenant.id());
        tracing::info!(setting = name, tenant_id = %tenant.id(), "tenant setting changed");
        Ok(SettingState {
            is_set: true,
            value: (!setting.secret).then(|| value.to_owned()),
            updated_at: Some(now),
            version: Some(crate::version::etag(now)),
            ..state(&setting, None)
        })
    }

    /// Like [`put`](Self::put) but rejects secret settings (MCP tool): a secret is set through REST only.
    pub(crate) async fn put_plain(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        name: &str,
        value: &str,
    ) -> Result<SettingState, Error> {
        if self.catalog.find(name)?.secret {
            return Err(Error::forbidden(
                "kernel.setting_secret_rest_only",
                "Setting `{name}` is secret: set it with `PUT /api/v1/kernel/settings/{name}`, \
                 not through a tool.",
            )
            .with_param("name", name));
        }
        self.put(tenant, principal, name, value).await
    }

    /// Takes the tenant's settings lock, then reads the stored row of `name`: two saves of one tenant run one after
    /// the other, so the value read is the one this save replaces.
    async fn locked_row(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        name: &str,
    ) -> Result<Option<SettingRow>, Error> {
        system::lock(transaction, tenant).await?;
        transaction.find::<SettingRow>().filter(SettingRow::NAME.eq(name.to_owned())).one().await
    }

    /// Removes setting `name` of tenant `tenant` (back to the shared configuration). Changes nothing if it is
    /// absent. `expected`: the version read (`If-Match`).
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        name: &str,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let setting = self.catalog.find(name)?;
        connection_step_up(&setting, principal)?;
        let name = setting.name;
        let transaction = tenant.db().begin_write().await?;
        let before = self.locked_row(&transaction, tenant, name).await?;
        // Người gọi đã thấy một giá trị: giá trị đó đã đổi hay đã bị bỏ thì báo (kèm bản hiện tại, bí mật vẫn che).
        if expected.is_some() && expected != before.as_ref().map(|row| row.updated_at) {
            return Err(match &before {
                Some(row) => {
                    crate::version::changed_with(&state(&setting, Some(row)), row.updated_at)
                }
                None => crate::version::changed(),
            });
        }
        self.check_tenant_change(&transaction, tenant, &setting, None).await?;
        let deleted = transaction
            .delete::<SettingRow>()
            .filter(SettingRow::NAME.eq(name.to_owned()))
            .exec()
            .await?;
        if deleted > 0 {
            let event = SettingChanged::of(&setting, before.as_ref(), None);
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), Some(subject(name)), &event)
                .await?;
        }
        transaction.commit().await?;
        self.forget(tenant.id());
        Ok(())
    }
}

/// A partner connection field (group `connection`: where money arrives, where data goes), a link in mail or a domain
/// of the tenant (groups `link`, `domain`: where password-reset and sign-in links open) and a setting marked
/// [`TenantSetting::needs_step_up`] need the session's recent authentication, though `kernel.settings.manage` is
/// not a high-risk kind.
fn connection_step_up(setting: &TenantSetting, principal: &Principal) -> Result<(), Error> {
    let sensitive_group = [CONNECTION_GROUP, LINK_GROUP, DOMAIN_GROUP]
        .iter()
        .any(|group| setting.group == Some(*group));
    if sensitive_group || setting.step_up {
        principal.require_fresh(&SETTINGS_MANAGE)?;
    }
    Ok(())
}

fn subject(name: &str) -> String {
    format!("kernel.setting:{name}")
}

#[async_trait::async_trait]
impl TenantSettings for SettingsService {
    async fn get(
        &self,
        tenant: &TenantContext,
        setting: &TenantSetting,
    ) -> Result<Option<SettingValue>, Error> {
        let rows = self.stored(tenant).await?;
        match setting.row_in(&rows) {
            Some(row) => self.value_of(tenant, setting, row).await.map(Some),
            None => Ok(None),
        }
    }

    async fn get_locked(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        setting: &TenantSetting,
    ) -> Result<Option<SettingValue>, Error> {
        match self.locked_row(transaction, tenant, setting.name).await? {
            Some(row) => self.value_of(tenant, setting, &row).await.map(Some),
            None => Ok(None),
        }
    }
}

impl SettingsService {
    /// The value in the stored row `row` of `setting`, opened when it is sealed.
    async fn value_of(
        &self,
        tenant: &TenantContext,
        setting: &TenantSetting,
        row: &SettingRow,
    ) -> Result<SettingValue, Error> {
        // Theo khai báo, không theo cờ của dòng: dòng chữ trơn (`secret = false`) của setting khai secret là dòng bị sửa
        // hay ghi sai — không đọc thẳng. Dòng đã niêm phong của setting nay khai thường thì vẫn mở được.
        if setting.secret && !row.secret {
            return Err(Error::internal(format!(
                "tenant setting `{}` is declared secret but stored in plain text; set it again",
                row.name
            )));
        }
        let value = if row.secret {
            let sealer = self.secret.sealer().await?;
            let plain = sealer.open(tenant.id(), PURPOSE, &row.name, &row.value)?;
            Zeroizing::new(String::from_utf8_lossy(&plain).into_owned())
        } else {
            Zeroizing::new(row.value.clone())
        };
        Ok(SettingValue { value, secret: row.secret || setting.secret })
    }
}

mod catalog;
mod changed;
mod guard;
pub(crate) mod links;
mod rest;
mod stale;
pub(crate) mod system;
mod tools;
pub(crate) use catalog::{Catalog, declaration_problems};
pub(crate) use changed::SETTING_CHANGED;
pub use changed::SettingChanged;
pub use guard::{ProposedSetting, SettingGuard};
pub(crate) use links::LinkTrust;
pub use links::{DOMAIN_GROUP, LINK_GROUP, SiteLinks};
pub(crate) use rest::{PlatformSettings, routes};
pub use stale::StaleTenantSettings;
#[cfg(feature = "unstable")]
pub use stale::{StaleReport, StaleSetting};
pub(crate) use system::SettingSystem;
pub(crate) use tools::{platform_tools, tools};
