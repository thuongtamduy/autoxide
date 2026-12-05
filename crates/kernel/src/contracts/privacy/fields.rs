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

use crate::access::{Decision, OrgTarget, Permission, Principal};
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

/// `0901234567` → `090•••567`; `+84901234567` → `+84•••567`; `090 123 4567` → `090•••567` (spaces, dots, dashes and
/// brackets are ignored). A short number never shows more than half its digits: 8 or 9 digits keep 2 at each end
/// (`12345678` → `12•••78`); fewer than 8 digits mask entirely. The one phone mask of every module.
pub fn mask_phone(phone: &str) -> String {
    // Số quốc tế: dấu `+` đứng trước chữ số đầu tiên (`(+84) 90…` cũng vậy).
    let plus = phone.chars().find(|c| c.is_ascii_digit() || *c == '+') == Some('+');
    let digits: Vec<char> = phone.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 8 {
        return MASK.to_owned();
    }
    // Số ngắn (8–9 chữ số): mỗi đầu 2 số, không lộ quá nửa; số dài: đầu 3 (số quốc tế: `+` và 2 số), đuôi 3.
    let side = if digits.len() < 10 { 2 } else { 3 };
    let head_len = if plus { 2 } else { side };
    let head: String = digits[..head_len].iter().collect();
    let tail: String = digits[digits.len() - side..].iter().collect();
    format!("{}{head}{MASK}{tail}", if plus { "+" } else { "" })
}

/// A web address: keeps only the scheme and host (`https://shop.example`). Sign-in details, the path, the query and the
/// fragment are dropped: forms, trackers and links put emails, phone numbers, order numbers and tokens in any of them
/// (`/unsubscribe/ada@x.vn`, `?email=…`), and the site is what a reader without the permission needs. A value that is
/// not an absolute address masks entirely.
pub fn mask_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return MASK.to_owned();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    if scheme.is_empty() || host.is_empty() {
        return MASK.to_owned();
    }
    format!("{scheme}://{host}")
}

/// Any other text: masked entirely.
pub fn mask_text(_text: &str) -> String {
    MASK.to_owned()
}

impl Principal {
    /// Whether the caller sees personal data guarded by `permission` (`<module>.read_personal`) unmasked, for data
    /// that belongs to no organization unit: `Ok(false)` without the permission (the service masks), `Ok(true)` with
    /// it. When the caller holds it but the tenant asks for a recent sign-in to use it and the session is too old,
    /// the answer is the error `step_up_required` (401) — never a silent masked answer the client cannot tell from
    /// "you lack the permission". A person's own data is not masked whatever this answers (the service decides).
    pub fn sees_personal(&self, permission: &Permission) -> Result<bool, Error> {
        if !self.has(permission) {
            return Ok(false);
        }
        // Có permission: `require` chỉ còn có thể đòi xác nhận lại (step-up) — trả lỗi đó, không che lặng lẽ.
        self.require(permission)?;
        Ok(true)
    }

    /// [`sees_personal`](Self::sees_personal) for a record at unit `target`: `permission` must also reach that unit
    /// (declare it `scoped` so a role grants it at some units only). A caller reading a page asks once per distinct
    /// unit.
    pub async fn sees_personal_at<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
        target: OrgTarget,
    ) -> Result<bool, Error> {
        if !self.sees_personal(permission)? {
            return Ok(false);
        }
        Ok(self.check(db, permission, target).await? == Decision::Allow)
    }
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
        SensitiveReads { outbox: Outbox::of_kernel() }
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
    use crate::access::StepUp;

    // Có `read_personal` mà phiên cần xác nhận lại: lỗi `step_up_required`, không trả "không thấy" (che lặng lẽ).
    #[test]
    fn sees_personal_bao_step_up_ro_rang() {
        const PERSONAL: Permission = Permission::new("forms.read_personal", "See personal data.");
        let window = crate::time::Duration::from_mins(15);
        let marked = || StepUp::new(None, window).with_marked(["forms.read_personal".to_owned()]);
        let holder = Principal::new(Uuid::now_v7(), ["forms.read_personal".to_owned()]);
        assert!(holder.sees_personal(&PERSONAL).unwrap());
        let stale = holder.clone().with_step_up(marked());
        assert_eq!(stale.sees_personal(&PERSONAL).unwrap_err().code(), "step_up_required");
        let fresh = holder.with_step_up(
            StepUp::new(Some(crate::time::Timestamp::now()), window)
                .with_marked(["forms.read_personal".to_owned()]),
        );
        assert!(fresh.sees_personal(&PERSONAL).unwrap());
        let without = Principal::new(Uuid::now_v7(), Vec::<String>::new()).with_step_up(marked());
        assert!(!without.sees_personal(&PERSONAL).unwrap());
    }

    #[test]
    fn che_email_so_dien_thoai_van_ban() {
        assert_eq!(mask_email("ada@example.com"), "a•••@example.com");
        assert_eq!(mask_email("not-an-address"), "•••");
        assert_eq!(mask_email("@example.com"), "•••");
        assert_eq!(mask_phone("0901234567"), "090•••567");
        assert_eq!(mask_phone("+84901234567"), "+84•••567");
        assert_eq!(mask_phone("12345"), "•••");
        assert_eq!(mask_phone("090 123-4567"), "090•••567");
        assert_eq!(mask_phone("(+84) 90.123.4567"), "+84•••567");
        assert_eq!(mask_phone("12345678"), "12•••78");
        assert_eq!(mask_phone("+65 9123 4412"), "+65•••412");
        assert_eq!(mask_phone("+65 9123 441"), "+65•••41");
        assert_eq!(mask_phone("1234567"), "•••");
        assert_eq!(mask_text("Nguyễn Văn A"), "•••");
        assert_eq!(
            mask_url("https://ada:pw@shop.example/unsubscribe/ada@b.vn?email=a@b.vn#top"),
            "https://shop.example"
        );
        assert_eq!(mask_url("https://shop.example"), "https://shop.example");
        assert_eq!(mask_url("/relative?x=1"), "•••");
        assert_eq!(mask_url("https://?q=1"), "•••");
        assert_eq!(DataClass::Sensitive.as_str(), "sensitive");
    }
}
