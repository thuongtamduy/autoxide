//! Webhooks a tenant's outside provider sends to a module: a payment notification, an order from a marketplace, a message
//! from a chat service. The module says how to check one and what to store; the kernel does the rest.
//!
//! - **An address per tenant.** A module declares an [`InboundWebhook`] with
//!   [`StartContext::inbound_webhook`](crate::module::StartContext::inbound_webhook) and writes no route: the kernel serves
//!   `<path>/{token}`. The token names the tenant and cannot be guessed. The tenant copies its address from
//!   `GET /api/v1/kernel/connections/webhooks`; code gets it from [`InboundWebhooks`].
//! - **The raw request.** An [`InboundReceiver`] gets the bytes as they were sent ([`InboundRequest`]), because signatures cover
//!   bytes. A body over [`max_bytes`](InboundWebhook::max_bytes) is refused (413) before the module sees it; more than
//!   [`per_minute`](InboundWebhook::per_minute) requests from one address get 429. The kernel logs neither the body, nor the
//!   headers, nor the address.
//! - **Checked, then stored once.** [`check`](InboundReceiver::check) verifies the signature with the secret of the tenant it is
//!   given and names the notification by the provider's own id. [`receive`](InboundReceiver::receive) then runs in a write
//!   transaction that also remembers that id for [`REMEMBERED_DAYS`] days: a notification sent again, even at the same moment
//!   to another server, is not received twice and gets the answer the first one got.
//! - **The module chooses the answer** ([`InboundAnswer`]), body included: some providers send again until they read
//!   exactly what they expect.
//! - **It follows the tenant.** After a split or a merge the provider still calls the address it was given: the kernel offers
//!   the request to the tenant that issued the address, then to those its data went to, until one accepts it. It never goes on
//!   to the next before the one it asked has answered: while that one is being split, merged or moved the answer is 503, so that
//!   the provider sends again. Refused by every tenant after a split or a merge: 503 `inbound.not_accepted` too, because the
//!   receiving tenant may not have set the provider's secret yet.
//! - **Plans apply.** A notification of a tenant whose plan leaves the module out gets `403 module_not_enabled`, of a read-only
//!   tenant `403 tenant_read_only`, of a suspended one `403 tenant_suspended`.
//!
//! ```
//! use std::sync::Arc;
//!
//! use autoxide_kernel::db::TenantTx;
//! use autoxide_kernel::error::Error;
//! use autoxide_kernel::inbound::{
//!     InboundAnswer, InboundCheck, InboundReceiver, InboundRequest, InboundWebhook,
//! };
//! use autoxide_kernel::module::StartContext;
//! use autoxide_kernel::secret::{constant_time_eq, hex, hmac_sha256};
//! use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings};
//!
//! /// What the provider signs with, set by each tenant.
//! const SECRET: TenantSetting =
//!     TenantSetting::new("shop.connection.pay.secret", "Webhook secret of the Pay account.").secret();
//!
//! const PAID: InboundWebhook = InboundWebhook::new(
//!     "shop.connection.pay",
//!     "/api/v1/shop/webhooks/pay",
//!     "Paste into Pay > Developers > Webhooks.",
//! );
//!
//! #[derive(serde::Deserialize)]
//! struct Notice {
//!     event_id: String,
//! }
//!
//! struct Payments {
//!     settings: Arc<dyn TenantSettings>,
//! }
//!
//! #[autoxide_kernel::async_trait]
//! impl InboundReceiver for Payments {
//!     async fn check(&self, tenant: &TenantContext, request: &InboundRequest) -> Result<InboundCheck, Error> {
//!         let Some(secret) = self.settings.get(tenant, &SECRET).await? else {
//!             return Ok(InboundCheck::Refused);
//!         };
//!         let wanted = hex(&hmac_sha256(secret.as_str().as_bytes(), request.body()));
//!         let given = request.headers().get("x-pay-signature").unwrap_or_default();
//!         if !constant_time_eq(wanted.as_bytes(), given.as_bytes()) {
//!             return Ok(InboundCheck::Refused);
//!         }
//!         Ok(InboundCheck::Delivery(request.json::<Notice>()?.event_id))
//!     }
//!
//!     async fn receive(
//!         &self,
//!         _tenant: &TenantContext,
//!         transaction: &TenantTx,
//!         request: &InboundRequest,
//!     ) -> Result<InboundAnswer, Error> {
//!         let notice: Notice = request.json()?;
//!         // Store it through `transaction`, or queue a job in it; the kernel commits.
//!         # let _ = (transaction, notice);
//!         Ok(InboundAnswer::json(200, r#"{"received":true}"#))
//!     }
//! }
//!
//! fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
//!     let settings = context.require::<dyn TenantSettings>()?;
//!     context.inbound_webhook(PAID, Arc::new(Payments { settings }))
//! }
//! # let _ = start;
//! ```

use serde::de::DeserializeOwned;

use crate::db::TenantTx;
use crate::error::Error;
use crate::http::Headers;
use crate::tenancy::{TenantContext, TenantId};

mod addresses;
mod receive;
mod store;

pub use addresses::InboundWebhooks;
pub(crate) use addresses::{routes, tools};
pub(crate) use receive::hook_routes;
pub(crate) use store::{DeliveryRow, InboundDeliveries, purge, retention_policy};

/// How long the kernel remembers a notification, in days: one with the same id is not received again meanwhile. Longer than
/// providers keep sending. A provider that signs the time of sending lets [`InboundReceiver::check`] refuse an old one.
pub const REMEMBERED_DAYS: u32 = 30;

/// Largest answer body, in bytes: it is kept with the notification, to be given again.
pub(crate) const MAX_ANSWER_BYTES: usize = 4 * 1024;

/// A webhook a module receives from a provider of its tenants, declared as a constant and registered with
/// [`StartContext::inbound_webhook`](crate::module::StartContext::inbound_webhook).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboundWebhook {
    connection: &'static str,
    path: &'static str,
    description: &'static str,
    max_bytes: usize,
    per_minute: u32,
    get: bool,
    while_read_only: bool,
}

impl InboundWebhook {
    /// The webhook of connection `connection` (`<module>.connection.<kind>`, the group of the tenant's settings for it),
    /// served at `path` followed by the tenant's token. `path` is the full path, below the module's own
    /// (`/api/v1/<module>/…`), and part of every address a tenant pasted at its provider: do not change it later.
    /// `description` (English) tells the tenant where to paste the address.
    pub const fn new(
        connection: &'static str,
        path: &'static str,
        description: &'static str,
    ) -> Self {
        InboundWebhook {
            connection,
            path,
            description,
            max_bytes: 256 * 1024,
            per_minute: 600,
            get: false,
            while_read_only: false,
        }
    }

    /// Largest body accepted, in bytes (256 KiB unless set): the provider's documented maximum.
    #[must_use]
    pub const fn max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Requests one client address may send to one tenant's webhook per minute (600 unless set). Above it: 429 with
    /// `Retry-After`, until a minute has passed. It takes the place of the server's limit per address
    /// (`AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE`), so that a provider that sends for many tenants from one address is not held back
    /// for one by the others. That limit still counts what this one does not: requests whose token is not genuine, those above
    /// this limit, and those no tenant can take now (under maintenance, deleted).
    #[must_use]
    pub const fn per_minute(mut self, requests: u32) -> Self {
        self.per_minute = requests;
        self
    }

    /// Also takes `GET` requests, for a provider that notifies through the query string or first asks the address to
    /// echo a challenge. Without it only `POST` is served.
    #[must_use]
    pub const fn also_get(mut self) -> Self {
        self.get = true;
        self
    }

    /// Receives while the tenant is read-only, by its status or its plan. Only for what the law requires at any time (a
    /// person refuses further mail), as for
    /// [`Routes::allowed_while_read_only`](crate::http::Routes::allowed_while_read_only).
    #[must_use]
    pub const fn allowed_while_read_only(mut self) -> Self {
        self.while_read_only = true;
        self
    }

    /// The connection given to [`new`](Self::new).
    pub const fn connection(&self) -> &'static str {
        self.connection
    }

    /// The path given to [`new`](Self::new), without the token.
    pub const fn path(&self) -> &'static str {
        self.path
    }
}

/// A request to a webhook, exactly as it was sent. `Debug` shows neither the body, nor the query, nor header values.
#[derive(Clone)]
pub struct InboundRequest {
    method: String,
    query: String,
    headers: Headers,
    body: bytes::Bytes,
    issuer: TenantId,
}

impl InboundRequest {
    /// A request, to test an [`InboundReceiver`] without a server. `query`: without the `?`. Its address is one of the default
    /// tenant, unless [`at_address_of`](Self::at_address_of) says another.
    pub fn new(method: &str, query: &str, headers: Headers, body: impl Into<bytes::Bytes>) -> Self {
        InboundRequest {
            method: method.to_owned(),
            query: query.to_owned(),
            headers,
            body: body.into(),
            issuer: crate::tenancy::DEFAULT_TENANT,
        }
    }

    /// The same request, sent to the address of `tenant`: for tests of [`issued_by`](Self::issued_by).
    #[must_use]
    pub fn at_address_of(mut self, tenant: TenantId) -> Self {
        self.issuer = tenant;
        self
    }

    /// The tenant whose address was called: the one [`InboundWebhooks`] made it for, whatever happened to that tenant since. It
    /// is the tenant given to [`check`](InboundReceiver::check) and [`receive`](InboundReceiver::receive), except after a split
    /// or a merge, when the address leads to the tenant that has the data now.
    ///
    /// For a module that keeps several accounts at one provider for a tenant: once two tenants are merged, both addresses lead
    /// to the same tenant, and each account may number its records alike. Store it with a record, unique together with the
    /// provider's id. An address keeps its tenant through splits, merges and moves; an account whose webhook is moved to
    /// another address does not. With one account per tenant, keep the provider's id unique on its own instead, if no
    /// two accounts of that provider share an id.
    ///
    /// Known from the address, not from the sender: it says nothing about whether the request is genuine. It may be a tenant
    /// that no longer exists, or one the tenant given has no right to see: compare it and store it, never open that tenant
    /// with it, never show it to people.
    pub fn issued_by(&self) -> TenantId {
        self.issuer
    }

    /// `POST`, or `GET` when the webhook takes it ([`InboundWebhook::also_get`]).
    pub fn method(&self) -> &str {
        &self.method
    }

    /// The raw query string, without the `?`; empty when there is none.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The parameters of the query string, decoded, in the order they were sent.
    pub fn query_pairs(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(self.query.as_bytes()).into_owned().collect()
    }

    pub fn headers(&self) -> &Headers {
        &self.headers
    }

    /// The raw body: compute the signature over these bytes.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The body read as JSON. Not JSON of that shape: `400 bad_request`, without quoting the body.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, Error> {
        // Không nêu câu của serde: nó trích giá trị trong thân, mà lỗi thì vào log của nhà cung cấp.
        serde_json::from_slice(&self.body).map_err(|error| {
            Error::bad_request(
                "bad_request",
                "The body of the webhook is not the JSON expected (line {line}, column {column}).",
            )
            .with_param("line", error.line())
            .with_param("column", error.column())
        })
    }
}

impl std::fmt::Debug for InboundRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InboundRequest")
            .field("method", &self.method)
            .field("headers", &self.headers)
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// What the module answers to the provider: always a success (2xx). To say that something failed and the provider must
/// send again, return an error instead.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InboundAnswer {
    pub status: u16,
    pub content_type: String,
    pub body: String,
}

impl InboundAnswer {
    /// `status` with the JSON text `body`.
    pub fn json(status: u16, body: impl Into<String>) -> Self {
        Self::text(status, "application/json", body)
    }

    /// `status` with `body`, of type `content_type`: `text/plain` for a challenge to echo, `application/xml`….
    pub fn text(status: u16, content_type: impl Into<String>, body: impl Into<String>) -> Self {
        InboundAnswer { status, content_type: content_type.into(), body: body.into() }
    }

    /// `204` without a body.
    pub fn no_content() -> Self {
        Self::text(204, "text/plain", "")
    }
}

/// What [`InboundReceiver::check`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InboundCheck {
    /// Genuine, and about this tenant: a notification with this id, the provider's own (an event or transaction id, the same
    /// each time the notification is sent). [`receive`](InboundReceiver::receive) is called unless it was received before **at
    /// the same address**: two addresses may lead to two accounts that number their notifications alike. Where one account may
    /// send the same notification to two addresses (the tenant pasted a new one meanwhile), also keep the provider's id unique
    /// in the module's own table.
    Delivery(String),
    /// Genuine, with nothing to store (a test ping, a challenge to echo): the answer.
    Answer(InboundAnswer),
    /// Not for this tenant: the signature is wrong under its secret, it has no account at this provider, or the record the
    /// request is about is not here. The kernel offers the request to the next tenant the address leads to; refused by all:
    /// `401 inbound.refused`, or [`refusal`](InboundReceiver::refusal); after a split or a merge `503 inbound.not_accepted`.
    Refused,
}

/// Checks and stores the requests of one [`InboundWebhook`].
#[crate::async_trait]
pub trait InboundReceiver: Send + Sync {
    /// Whether `request` is genuine for `tenant`: verify its signature or key, in constant time
    /// ([`constant_time_eq`](crate::secret::constant_time_eq)), over the raw body, with the secret of `tenant`, **before
    /// trusting anything it says**. The address alone proves nothing.
    ///
    /// Asked for one tenant after another when the address leads to several (after a split or a merge): answer for the tenant
    /// given only, with `Refused` when it is not its own. After a split both tenants may hold the same secret: also look for
    /// the record the request is about, and answer `Refused` where it is not. The settings of a merged tenant do not travel:
    /// set the provider's secret again at the receiving tenant.
    ///
    /// Changes nothing: it may run again for the same request. An error (`5xx`) makes the provider send again.
    async fn check(
        &self,
        tenant: &TenantContext,
        request: &InboundRequest,
    ) -> Result<InboundCheck, Error>;

    /// Stores a genuine notification of `tenant` through `transaction` and answers the provider. Called once for each id; the
    /// kernel commits `transaction`, together with the id. An error rolls everything back, and the notification is received
    /// when it is sent again. Do not call the network here: queue a job in `transaction`. The body of the answer (at most
    /// 4 KiB) is kept for [`REMEMBERED_DAYS`] days: put no personal data in it.
    async fn receive(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        request: &InboundRequest,
    ) -> Result<InboundAnswer, Error>;

    /// What to answer when every tenant refused the request, for a provider that expects its own wording even then. `None`
    /// (the default): `401 inbound.refused`.
    fn refusal(&self) -> Option<InboundAnswer> {
        None
    }
}

/// `inbound.webhook_unknown` (404): the token of the address belongs to no tenant.
fn webhook_unknown() -> Error {
    Error::not_found(
        "inbound.webhook_unknown",
        "This webhook address is not known. Copy it again from \
         `GET /api/v1/kernel/connections/webhooks`.",
    )
}

/// `inbound.refused` (401): the module accepted the request for no tenant of the address.
fn refused() -> Error {
    Error::new(
        crate::error::ErrorKind::Unauthenticated,
        "inbound.refused",
        "The webhook was refused: its signature or key does not match the account set for this address.",
    )
}

/// `inbound.not_accepted` (503): refused by every tenant the address leads to, after a split or a merge.
fn not_accepted() -> Error {
    Error::unavailable(
        "inbound.not_accepted",
        "No tenant accepted the webhook. The tenant of this address was split or merged: set the provider's secret again at the \
         tenant that has its data now. Send the webhook again later.",
    )
}

/// `inbound.rate_limited` (429): too many requests from one client address.
fn rate_limited(seconds: u64) -> Error {
    Error::too_many_requests(
        "inbound.rate_limited",
        "Too many requests to this webhook. Send again in {seconds} seconds.",
    )
    .with_param("seconds", seconds)
    .with_retry_after(seconds)
}

#[cfg(test)]
mod tests;
