//! The addresses of the declared webhooks: each tenant's own, made and recognised without being stored.

use std::sync::{Arc, PoisonError, RwLock};

use axum::extract::{Query, State};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{InboundWebhook, webhook_unknown};
use crate::access::Principal;
use crate::error::{Error, ErrorKind};
use crate::http::Validate;
use crate::mcp::Tool;
use crate::public_url::PublicUrl;
use crate::response::Problem;
use crate::secret::{SecretKey, constant_time_eq, hmac_sha256};
use crate::tenancy::directory::Kind;
use crate::tenancy::{
    CrossTenant, DEFAULT_TENANT, DatabaseRegistry, SETTINGS_MANAGE, TenantContext, TenantDirectory,
    TenantId, TenantStatus, link_token, split_link_token,
};

/// Purpose of the derived key for the tokens. Never changed: tokens are in addresses tenants pasted at their providers.
const PURPOSE: &str = "kernel.provider_webhook";
/// Number of base64url characters in the raw part of a token (32 characters = 192 bits).
const TOKEN_LEN: usize = 32;

/// The tenant an inbound webhook is for.
const INBOUND: CrossTenant = CrossTenant::new(
    "kernel.inbound_webhook",
    "The address of an inbound webhook carries its tenant: a provider calls it without signing in.",
);

struct Inner {
    directory: TenantDirectory,
    secret: SecretKey,
    public_url: PublicUrl,
    declared: RwLock<Vec<InboundWebhook>>,
}

/// The addresses of the inbound webhooks, for a module that sends one to its provider in a request (`ipnUrl`,
/// `callback_url`) instead of having the tenant paste it: `context.require::<InboundWebhooks>()?`. Cheap to clone.
#[derive(Clone)]
pub struct InboundWebhooks(Arc<Inner>);

impl std::fmt::Debug for InboundWebhooks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("InboundWebhooks").field(&self.declared()).finish()
    }
}

impl InboundWebhooks {
    pub(crate) fn new(
        registry: DatabaseRegistry,
        secret: SecretKey,
        public_url: PublicUrl,
    ) -> Self {
        let directory = TenantDirectory::new(registry, crate::builtin::NAME, [INBOUND]);
        InboundWebhooks(Arc::new(Inner {
            directory,
            secret,
            public_url,
            declared: RwLock::default(),
        }))
    }

    /// The full address of `webhook` for `tenant`, built from `AUTOXIDE_HTTP_PUBLIC_URL`; not set: `public_url_missing` (503).
    /// Whoever knows the address can send requests to it, so treat it as something to give to the provider only.
    pub async fn url(
        &self,
        tenant: &TenantContext,
        webhook: &InboundWebhook,
    ) -> Result<String, Error> {
        self.0.public_url.link(&self.path(tenant, webhook).await?)
    }

    /// The path of `webhook` for `tenant` (`/api/v1/…/{token}`), without the server's address: for tests.
    pub async fn path(
        &self,
        tenant: &TenantContext,
        webhook: &InboundWebhook,
    ) -> Result<String, Error> {
        let key = self.0.secret.derive_for(tenant.id(), PURPOSE).await?;
        Ok(format!("{}/{}", webhook.path, link_token(tenant, &raw_token(&key, webhook.path))))
    }

    /// Declares `webhook` of `module`; the problem of a wrong declaration.
    pub(crate) fn declare(&self, module: &str, webhook: InboundWebhook) -> Result<(), Error> {
        let wrong = |problem: &str| {
            Err(Error::internal(format!(
                "module `{module}` declares the inbound webhook `{}`: {problem}",
                webhook.path
            )))
        };
        let own = format!("{}/{module}/", crate::http::API_PREFIX);
        let tail = webhook.path.strip_prefix(&own).unwrap_or_default();
        let segment = |part: &str| {
            !part.is_empty()
                && part.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte)
                })
        };
        if !tail.split('/').all(segment) {
            return wrong(&format!(
                "its path must be `{own}<name>`, of lowercase letters, digits, `-` and `_`"
            ));
        }
        let kind = webhook.connection.strip_prefix(module).unwrap_or_default();
        let kind = kind.strip_prefix(".connection.").unwrap_or_default();
        if !kind.split('.').all(segment) {
            return wrong(&format!("its connection must be `{module}.connection.<kind>`"));
        }
        if webhook.description.trim().is_empty() {
            return wrong("its description must say where to paste the address");
        }
        if webhook.per_minute == 0 || webhook.max_bytes == 0 {
            return wrong("a limit of zero refuses every request");
        }
        let mut declared = self.0.declared.write().unwrap_or_else(PoisonError::into_inner);
        if declared.iter().any(|known| known.path == webhook.path) {
            return wrong("the path is declared twice");
        }
        // Tên thao tác trong OpenAPI (và trong SDK) lấy từ đường dẫn: `a-b` và `a/b` ra cùng một tên.
        if declared.iter().any(|known| operation_name(known.path) == operation_name(webhook.path)) {
            return wrong(
                "another webhook of the module has a path that differs only by `-`, `_` or `/`",
            );
        }
        declared.push(webhook);
        Ok(())
    }

    fn declared(&self) -> Vec<InboundWebhook> {
        self.0.declared.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(super) fn directory(&self) -> &TenantDirectory {
        &self.0.directory
    }

    /// The tenant that gave out the address of `path` with token `token`, not opened yet. A token that is not one:
    /// [`webhook_unknown`].
    pub(super) async fn issuer_of(&self, path: &str, token: &str) -> Result<TenantId, Error> {
        let (named, raw) = split_link_token(token).ok_or_else(webhook_unknown)?;
        let id = named.unwrap_or(DEFAULT_TENANT);
        // Mọi khoá còn kiểm được (khoá gốc cũ khi đang xoay): địa chỉ đã dán ở nhà cung cấp dùng tiếp được tới khi khoá cũ bị
        // bỏ.
        let keys = self.0.secret.verification_keys_for(id, PURPOSE).await?;
        let genuine = keys
            .iter()
            .any(|key| constant_time_eq(raw_token(key, path).as_bytes(), raw.as_bytes()));
        if genuine { Ok(id) } else { Err(webhook_unknown()) }
    }

    /// Opens the tenant that [`issuer_of`](Self::issuer_of) named, whether it serves right now or not. One that was deleted:
    /// [`webhook_unknown`]. Counts one cross-tenant access: call it once for a request, then [`reopen`](Self::reopen).
    pub(super) async fn open(&self, id: TenantId) -> Result<TenantContext, Error> {
        let kind = if id == DEFAULT_TENANT { Kind::Platform } else { Kind::Tenant };
        self.0.directory.admit(&INBOUND, kind)?;
        self.reopen(id).await
    }

    /// The same as [`open`](Self::open) for a request that was counted already: its tenant as it is now.
    pub(super) async fn reopen(&self, id: TenantId) -> Result<TenantContext, Error> {
        let registry = self.0.directory.registry();
        let found = if id == DEFAULT_TENANT {
            Ok(registry.default_tenant())
        } else {
            registry.tenant(id).await
        };
        match found {
            Ok(tenant) if tenant.status() == TenantStatus::Deleted => Err(webhook_unknown()),
            Err(error) if error.kind() == ErrorKind::NotFound => Err(webhook_unknown()),
            found => found,
        }
    }

    /// Every declared webhook with its address for `tenant`, by path. The webhooks are declared in code (a fixed set per
    /// build), so the page is cut in memory; the path is unique (it ends with the token).
    async fn page(
        &self,
        tenant: &TenantContext,
        page: &crate::pagination::PageRequest,
    ) -> Result<crate::pagination::Page<ConnectionWebhook>, Error> {
        let mut found = Vec::new();
        for webhook in self.declared() {
            let path = self.path(tenant, &webhook).await?;
            found.push(ConnectionWebhook {
                connection: webhook.connection.to_owned(),
                description: webhook.description.to_owned(),
                url: self.0.public_url.link(&path).ok(),
                path,
            });
        }
        crate::pagination::page_of(found, |hook| hook.path.clone(), page)
    }
}

/// The path as part of the name of its operation in OpenAPI.
pub(super) fn operation_name(path: &str) -> String {
    path.trim_matches('/').replace(['/', '-'], "_")
}

/// Raw part of the token of `path` under `key`: HMAC-SHA256, base64url, cut to [`TOKEN_LEN`]. Stored nowhere; the same
/// tenant and path always give the same one.
fn raw_token(key: &[u8; 32], path: &str) -> String {
    let mut encoded = URL_SAFE_NO_PAD.encode(hmac_sha256(key, path.as_bytes()));
    encoded.truncate(TOKEN_LEN);
    encoded
}

/// A webhook address of this tenant at a partner connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct ConnectionWebhook {
    /// The connection, `<module>.connection.<kind>`.
    #[schema(example = "mail.connection.smtp")]
    connection: String,
    /// Where to paste the address at the partner.
    description: String,
    /// Path of the address; its last part identifies this tenant and cannot be guessed.
    #[schema(example = "/api/v1/mail/delivery-reports/acme/Zk3v…")]
    path: String,
    /// Full address, when the server has `AUTOXIDE_HTTP_PUBLIC_URL`; otherwise put the server's
    /// public address in front of `path`.
    url: Option<String>,
}

/// List the webhook addresses of this tenant.
///
/// Requires `kernel.settings.manage`. One line per webhook an installed partner connection
/// receives (delivery reports, status updates…), by path (`order=desc`
/// reverses it); paged with `limit` / `cursor`. Each address is this tenant's own: paste it into
/// the partner's settings page. The partner's notifications are still checked with this tenant's
/// secret (signature or API key) before anything is stored.
#[utoipa::path(
    get,
    path = "/connections/webhooks",
    extensions(("x-permissions" = json!(["kernel.settings.manage"]))),
    operation_id = "list_connection_webhooks",
    security(("bearer" = [])),
    params(crate::pagination::NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of webhook addresses, by path.", body = crate::pagination::Page<ConnectionWebhook>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.settings.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_connection_webhooks(
    State(webhooks): State<InboundWebhooks>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<crate::pagination::NaturalOrderPageQuery>,
) -> Result<crate::pagination::Page<ConnectionWebhook>, Error> {
    principal.require(&SETTINGS_MANAGE)?;
    let page = crate::pagination::PageRequest::try_from(page)?;
    webhooks.page(&tenant, &page).await
}

pub(crate) fn routes(webhooks: InboundWebhooks) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(list_connection_webhooks)).with_state(webhooks)
}

/// Which page of webhook addresses.
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListConnectionWebhooks {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (by path, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of items) on the first page.
    count: Option<bool>,
}

pub(crate) fn tools(webhooks: InboundWebhooks) -> Vec<Tool> {
    vec![
        Tool::new(
            "list_connection_webhooks",
            "List the webhook addresses of the current tenant: one per webhook an installed \
             partner connection receives (delivery reports, status \
             updates…), to paste into the partner's settings page.",
            move |tenant: TenantContext, _principal: Principal, input: ListConnectionWebhooks| {
                let webhooks = webhooks.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST.
                    let page = crate::mcp::PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .natural_page()?;
                    webhooks.page(&tenant, &page).await
                }
            },
        )
        .requires(SETTINGS_MANAGE)
        .read_only(),
    ]
}
