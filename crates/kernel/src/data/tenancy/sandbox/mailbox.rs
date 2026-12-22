//! The sandbox's fake mailbox: what the sandbox would have sent out but is held back: SMS, push
//! notifications, mail to people other than staff, webhooks to URLs not allowed.
//!
//! - The `kernel_sandbox_messages` table, tenant-level, in the sandbox's database (the same placement as
//!   the original tenant); deleted together with the sandbox in the tenant deletion flow. Append-only.
//! - Written with [`hold_back`] outside any transaction of the caller (a partner call must not sit inside a
//!   write transaction anyway): a row is a log for the person testing to look at; losing a row when the
//!   database fails does not break the business operation.
//! - People in the sandbox read it with `GET /api/v1/kernel/sandbox/messages` (`kernel.sandboxes.read`).
use crate::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use super::SANDBOXES_READ;
use crate::access::Principal;
use crate::db::{Queries as _, TenantKey};
use crate::error::Error;
use crate::pagination::{Page, PageRequest};
use crate::tenancy::TenantContext;

/// Maximum length of text written to the mailbox (subject, recipient): truncated instead of erroring.
const SHORT_MAX: usize = 320;

/// A row of the table `kernel_sandbox_messages`.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_sandbox_messages", scope = tenant)]
pub(crate) struct MessageRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub channel: String,
    pub provider: String,
    pub reason: String,
    pub recipient: Option<String>,
    pub subject: Option<String>,
    /// JSON: details of the call (amount, content...).
    pub body: String,
    pub created_at: Timestamp,
}

/// Channel of a held-back item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HeldChannel {
    Sms,
    /// Push notification to a browser / phone.
    Push,
    Mail,
    Webhook,
}

impl HeldChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            HeldChannel::Sms => "sms",
            HeldChannel::Push => "push",
            HeldChannel::Mail => "mail",
            HeldChannel::Webhook => "webhook",
        }
    }
}

/// Why it was held back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HeldReason {
    /// Partners are always simulated in a sandbox.
    Simulated,
    /// Mail to a person who is not a staff member who can enter the sandbox.
    RecipientNotAllowed,
    /// Webhook to a URL not in `kernel.sandbox.webhook_urls`.
    UrlNotAllowed,
}

impl HeldReason {
    pub fn as_str(self) -> &'static str {
        match self {
            HeldReason::Simulated => "simulated",
            HeldReason::RecipientNotAllowed => "recipient_not_allowed",
            HeldReason::UrlNotAllowed => "url_not_allowed",
        }
    }
}

/// Something the sandbox would have sent out.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct HeldMessage {
    pub channel: HeldChannel,
    /// Name of the partner (`smtp`, `fcm`...) or the module that sent it (`webhooks`).
    pub provider: String,
    pub reason: HeldReason,
    pub recipient: Option<String>,
    pub subject: Option<String>,
    pub body: Value,
}

impl HeldMessage {
    pub fn new(channel: HeldChannel, provider: impl Into<String>, reason: HeldReason) -> Self {
        HeldMessage {
            channel,
            provider: provider.into(),
            reason,
            recipient: None,
            subject: None,
            body: Value::Null,
        }
    }

    #[must_use]
    pub fn recipient(mut self, recipient: impl Into<String>) -> Self {
        self.recipient = Some(recipient.into());
        self
    }

    #[must_use]
    pub fn subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    #[must_use]
    pub fn body(mut self, body: Value) -> Self {
        self.body = body;
        self
    }
}

fn short(text: Option<String>) -> Option<String> {
    text.map(|text| text.chars().take(SHORT_MAX).collect())
}

/// Writes a held-back item into the fake mailbox of sandbox `tenant`. Call it outside a transaction.
pub async fn hold_back(tenant: &TenantContext, message: HeldMessage) -> Result<(), Error> {
    let write = tenant.db().begin_write().await?;
    hold_back_in(&write, tenant, message).await?;
    write.commit().await
}

/// Like [`hold_back`], in the caller's write transaction: rolled back with it.
pub(crate) async fn hold_back_in(
    transaction: &crate::db::TenantTx,
    tenant: &TenantContext,
    message: HeldMessage,
) -> Result<(), Error> {
    let id = Uuid::now_v7();
    let row = MessageRow {
        id,
        tenant_id: TenantKey::new(tenant.id()),
        channel: message.channel.as_str().to_owned(),
        provider: message.provider.chars().take(64).collect(),
        reason: message.reason.as_str().to_owned(),
        recipient: short(message.recipient),
        subject: short(message.subject),
        body: message.body.to_string(),
        created_at: Timestamp::now(),
    };
    transaction.insert(row).exec().await?;
    tracing::info!(
        message_id = %id,
        channel = message.channel.as_str(),
        reason = message.reason.as_str(),
        "sandbox held back an outgoing message"
    );
    metrics::counter!("kernel_sandbox_held_total", "channel" => message.channel.as_str())
        .increment(1);
    Ok(())
}

/// Something the sandbox would have sent out and kept instead: an SMS, a push notification, a mail to
/// someone who is not staff of the tenant, or a webhook to a URL not allowed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct SandboxMessage {
    pub id: Uuid,
    /// `sms`, `push`, `mail` or `webhook`.
    #[schema(example = "mail")]
    pub channel: String,
    /// The partner or module, e.g. `smtp`, `webhooks`.
    pub provider: String,
    /// `simulated` (partners are always simulated in a sandbox), `recipient_not_allowed` (mail
    /// to someone who cannot enter the sandbox) or `url_not_allowed` (webhook URL not listed in
    /// the tenant setting `kernel.sandbox.webhook_urls`).
    #[schema(example = "recipient_not_allowed")]
    pub reason: String,
    /// Address, phone number or URL it was meant for.
    pub recipient: Option<String>,
    /// Subject or short title.
    pub subject: Option<String>,
    /// Details of the call (amounts, text, payload).
    pub body: Value,
    pub created_at: Timestamp,
}

fn describe(row: MessageRow) -> SandboxMessage {
    SandboxMessage {
        id: row.id,
        channel: row.channel,
        provider: row.provider,
        reason: row.reason,
        recipient: row.recipient,
        subject: row.subject,
        body: serde_json::from_str(&row.body).unwrap_or(Value::Null),
        created_at: row.created_at,
    }
}

/// `tenancy.sandbox_only` (409): an action that only makes sense inside a sandbox.
pub fn sandbox_only() -> Error {
    Error::conflict(
        "tenancy.sandbox_only",
        "This only works inside a sandbox; send `Autoxide-Tenant: <sandbox id>`.",
    )
}

/// One page of the current sandbox's fake mailbox; `channel` filters by channel.
pub(crate) async fn list(
    tenant: &TenantContext,
    principal: &Principal,
    channel: Option<&str>,
    page: &PageRequest,
) -> Result<Page<SandboxMessage>, Error> {
    principal.require(&SANDBOXES_READ)?;
    if !tenant.is_sandbox() {
        return Err(sandbox_only());
    }
    let read = tenant.db().read();
    let mut find = read.find::<MessageRow>();
    if let Some(channel) = channel {
        find = find.filter(MessageRow::CHANNEL.eq(channel.to_owned()));
    }
    let page = find.page(MessageRow::ID, page).await?;
    Ok(page.map(describe))
}
