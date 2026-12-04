//! Field-level access to personal data (step 54 P8).
//!
//! - A response field holding personal data is classified in OpenAPI with
//!   `#[schema(extensions(("x-data-class" = json!("personal"))))]` — [`DataClass`]: `personal` (email, phone number,
//!   address), `sensitive` (identity documents, health, free-form answers that may hold them), `financial`.
//! - A module declares `<module>.read_personal` (and `<module>.read_financial` when it has financial fields). Without
//!   it, the module's SERVICE returns the field masked ([`mask_email`], [`mask_phone`], [`mask_text`]), so REST and MCP
//!   answer the same. A person always sees their own data unmasked.
//! - Reading `sensitive` data unmasked is recorded ([`SensitiveReads::record`]: who, when, which records, which
//!   fields), as the Personal Data Protection Law 91/2025/QH15 asks for processing logs of sensitive data.

use uuid::Uuid;

use crate::access::Principal;
use crate::error::Error;
use crate::event::{Actor, EventInfo, Outbox};
use crate::tenancy::TenantContext;

/// The class of a field holding personal data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DataClass {
    /// Basic personal data: email, phone number, address.
    Personal,
    /// Sensitive personal data: identity documents, health… Reading it unmasked is audited.
    Sensitive,
    /// Financial data: cost prices, balances.
    Financial,
}

impl DataClass {
    /// The value of the `x-data-class` OpenAPI extension.
    pub fn as_str(self) -> &'static str {
        match self {
            DataClass::Personal => "personal",
            DataClass::Sensitive => "sensitive",
            DataClass::Financial => "financial",
        }
    }
}

/// What a masked value reads as.
pub const MASK: &str = "•••";

/// `ada@example.com` → `a•••@example.com`: the reader can tell addresses apart by domain without reading them.
/// A value that is not an address masks entirely.
pub fn mask_email(email: &str) -> String {
    match email.split_once('@') {
        Some((local, domain)) if !local.is_empty() && !domain.is_empty() => {
            let first: String = local.chars().take(1).collect();
            format!("{first}{MASK}@{domain}")
        }
        _ => MASK.to_owned(),
    }
}

/// `0901234567` → `090•••567`; `+84901234567` → `+84•••567`. Shorter than 8 characters: masked entirely.
pub fn mask_phone(phone: &str) -> String {
    let chars: Vec<char> = phone.chars().collect();
    if chars.len() < 8 {
        return MASK.to_owned();
    }
    let head: String = chars[..3].iter().collect();
    let tail: String = chars[chars.len() - 3..].iter().collect();
    format!("{head}{MASK}{tail}")
}

/// Any other text: masked entirely.
pub fn mask_text(_text: &str) -> String {
    MASK.to_owned()
}

/// Event: someone read sensitive personal data unmasked.
pub(crate) const SENSITIVE_DATA_READ: EventInfo = EventInfo::of::<SensitiveDataRead<'static>>(
    "Someone read sensitive personal data (which records, which fields).",
);

/// Payload of `kernel.sensitive_data_read`: which records of which module, and which fields (names only).
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
struct SensitiveDataRead<'a> {
    module: &'a str,
    kind: &'a str,
    ids: &'a [Uuid],
    fields: &'a [&'a str],
}

impl crate::event::Event for SensitiveDataRead<'_> {
    const NAME: &'static str = "kernel.sensitive_data_read";
}

/// Records reads of sensitive personal data (the audit log keeps them). Modules get it with
/// `context.require::<SensitiveReads>()`. Cheap to clone.
#[derive(Clone)]
pub struct SensitiveReads {
    outbox: Outbox,
}

impl SensitiveReads {
    pub(crate) fn new(outbox: Outbox) -> Self {
        SensitiveReads { outbox }
    }

    /// A recorder outside a running program (tests that build a module's service themselves).
    pub fn standalone() -> Self {
        SensitiveReads { outbox: Outbox::standalone("kernel") }
    }

    /// Records that `principal` read `fields` of the records `ids` of kind `kind` (module `module`) unmasked: one
    /// event for the whole read (a page is one event). Nothing is recorded for an empty `ids`. Call it after the read,
    /// outside any write transaction (it opens its own); if recording fails, the read fails — sensitive data is not
    /// handed out unlogged.
    pub async fn record(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        module: &str,
        kind: &str,
        ids: &[Uuid],
        fields: &[&str],
    ) -> Result<(), Error> {
        if ids.is_empty() {
            return Ok(());
        }
        // Lần vào giữ kín với khách (yêu cầu của cơ quan có thẩm quyền cấm thông báo, bước 54): không ghi vào outbox
        // của khách; lần cấp và người cấp đã ghi ở khách nền tảng.
        if principal.is_concealed() {
            tracing::info!(
                module,
                kind,
                records = ids.len(),
                "sensitive read kept from the tenant"
            );
            return Ok(());
        }
        let subject = match ids {
            [one] => Some(format!("{kind}:{one}")),
            _ => None,
        };
        let transaction = tenant.db().begin_write().await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                subject,
                &SensitiveDataRead { module, kind, ids, fields },
            )
            .await?;
        transaction.commit().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn che_email_so_dien_thoai_van_ban() {
        assert_eq!(mask_email("ada@example.com"), "a•••@example.com");
        assert_eq!(mask_email("not-an-address"), "•••");
        assert_eq!(mask_email("@example.com"), "•••");
        assert_eq!(mask_phone("0901234567"), "090•••567");
        assert_eq!(mask_phone("+84901234567"), "+84•••567");
        assert_eq!(mask_phone("12345"), "•••");
        assert_eq!(mask_text("Nguyễn Văn A"), "•••");
        assert_eq!(DataClass::Sensitive.as_str(), "sensitive");
    }
}
