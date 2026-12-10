//! Data processors: the parties outside the installation that receive a tenant's personal data while the server
//! serves it — the AI provider, the mail server, file storage, a shipping or e-invoice partner, the tenant's webhook
//! endpoints. Laws on personal data ask the data controller (the tenant) to know them and the country they are in;
//! sending data to a party in another country is a cross-border transfer (Vietnam: Personal Data Protection Law
//! 91/2025/QH15 Article 20, Decree 356/2025/ND-CP Article 17).
//!
//! - A module that sends personal data out implements [`DataProcessors`] and registers it with
//!   `context.contribute::<dyn DataProcessors>(…)`. The answer depends on the tenant: its own provider account,
//!   its own mail server, the server's configuration. A module that sends nothing out registers nothing.
//! - [`DataProcessorRegistry::for_tenant`] gathers every module's processors for one tenant; the compliance module
//!   keeps the register and warns about transfers that need an assessment.

// Vì sao một trait theo khách thay vì một hàm tĩnh trên `Manifest`: tài khoản nhà cung cấp và máy chủ mail riêng là
// cài đặt của từng khách, nên danh sách bên xử lý khác nhau giữa các khách; manifest không đọc được cài đặt khách.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use crate::error::Error;
use crate::tenancy::TenantContext;

/// What a processor does with the data.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProcessorService {
    /// Text generation, embeddings.
    Ai,
    /// Sending mail.
    Mail,
    /// Sending text messages.
    Sms,
    /// Keeping files, media or backups.
    Storage,
    /// Taking payments.
    Payment,
    /// Shipping parcels.
    Shipping,
    /// Issuing e-invoices.
    Invoicing,
    /// Delivering events to addresses the tenant chose.
    Webhook,
    /// Analytics and advertising tags in the browser.
    Tracking,
    Other,
}

impl ProcessorService {
    /// The name in snake case, as in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            ProcessorService::Ai => "ai",
            ProcessorService::Mail => "mail",
            ProcessorService::Sms => "sms",
            ProcessorService::Storage => "storage",
            ProcessorService::Payment => "payment",
            ProcessorService::Shipping => "shipping",
            ProcessorService::Invoicing => "invoicing",
            ProcessorService::Webhook => "webhook",
            ProcessorService::Tracking => "tracking",
            ProcessorService::Other => "other",
        }
    }

    /// The service named `name` (as in JSON), if any.
    pub fn parse(name: &str) -> Option<Self> {
        [
            ProcessorService::Ai,
            ProcessorService::Mail,
            ProcessorService::Sms,
            ProcessorService::Storage,
            ProcessorService::Payment,
            ProcessorService::Shipping,
            ProcessorService::Invoicing,
            ProcessorService::Webhook,
            ProcessorService::Tracking,
            ProcessorService::Other,
        ]
        .into_iter()
        .find(|service| service.as_str() == name)
    }
}

/// Kinds of personal data a processor receives, named like the basic and sensitive lists of Decree
/// 356/2025/ND-CP Articles 3 and 4. A module may name others (snake case, at most 64 characters).
pub mod data_kind {
    /// Full name.
    pub const NAME: &str = "name";
    pub const EMAIL: &str = "email";
    pub const PHONE: &str = "phone";
    /// Postal or delivery address.
    pub const ADDRESS: &str = "address";
    /// Text people wrote (messages, reviews, form answers), which may hold any personal data.
    pub const FREE_TEXT: &str = "free_text";
    /// Pictures and files people uploaded.
    pub const IMAGE: &str = "image";
    /// What a person did online (pages seen, clicks) — sensitive in Vietnam (Decree 356/2025/ND-CP Article 4).
    pub const ONLINE_ACTIVITY: &str = "online_activity";
    /// Payment details and history.
    pub const PAYMENT: &str = "payment";
    /// Tax code, account and other identifiers of a person.
    pub const IDENTIFIER: &str = "identifier";
}

/// One party that receives a tenant's personal data.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Processor {
    /// `<module>.<name>`, stable, e.g. `ai.text`; at most 100 characters.
    pub key: String,
    /// Who receives the data, e.g. `Anthropic` or the mail server's host name; 1 to 200 characters, no secrets.
    pub name: String,
    pub service: ProcessorService,
    /// Kinds of personal data it receives ([`data_kind`]).
    pub data: Vec<String>,
    /// Whose data, e.g. `end_users`, `staff`, `subscribers`.
    pub subjects: Vec<String>,
    /// Where the data goes (ISO 3166-1 alpha-2): the receiving company's country, or the country its servers are in
    /// when that is another one. `None`: not known — the tenant declares it.
    pub country: Option<String>,
    /// What the data is sent for, in English, e.g. `Generating text the tenant asked for` (the purpose line of a
    /// transfer impact assessment); `None`: not stated. At most 200 characters.
    pub purpose: Option<String>,
}

impl Processor {
    pub fn new(key: impl Into<String>, name: impl Into<String>, service: ProcessorService) -> Self {
        Processor {
            key: key.into(),
            name: name.into(),
            service,
            data: Vec::new(),
            subjects: Vec::new(),
            country: None,
            purpose: None,
        }
    }

    /// Sets [`data`](Self::data).
    #[must_use]
    pub fn data(mut self, kinds: impl IntoIterator<Item = &'static str>) -> Self {
        self.data = kinds.into_iter().map(str::to_owned).collect();
        self
    }

    /// Sets [`subjects`](Self::subjects).
    #[must_use]
    pub fn subjects(mut self, subjects: impl IntoIterator<Item = &'static str>) -> Self {
        self.subjects = subjects.into_iter().map(str::to_owned).collect();
        self
    }

    /// Sets [`country`](Self::country).
    #[must_use]
    pub fn country(mut self, country: Option<&str>) -> Self {
        self.country = country.map(str::to_owned);
        self
    }

    /// Sets [`purpose`](Self::purpose).
    #[must_use]
    pub fn purpose(mut self, purpose: impl Into<String>) -> Self {
        self.purpose = Some(purpose.into());
        self
    }

    /// Whether the data leaves `home` (ISO 3166-1 alpha-2): the country differs, or is not known.
    pub fn outside(&self, home: &str) -> bool {
        self.country.as_deref() != Some(home)
    }

    fn check(&self, module: &str) -> Result<(), String> {
        let name_ok = |name: &str| {
            !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        };
        match self.key.strip_prefix(module).and_then(|rest| rest.strip_prefix('.')) {
            Some(rest) if name_ok(rest) && self.key.len() <= 100 => {}
            _ => return Err(format!("key `{}` must be `{module}.<name>` in snake case", self.key)),
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 200 {
            return Err(format!("processor `{}` needs a name of 1 to 200 characters", self.key));
        }
        if self
            .purpose
            .as_ref()
            .is_some_and(|purpose| purpose.trim().is_empty() || purpose.chars().count() > 200)
        {
            return Err(format!("processor `{}` needs a purpose of 1 to 200 characters", self.key));
        }
        if let Some(kind) = self.data.iter().chain(&self.subjects).find(|kind| !name_ok(kind)) {
            return Err(format!("processor `{}`: `{kind}` is not a snake case name", self.key));
        }
        if let Some(country) = &self.country
            && (country.len() != 2 || !country.bytes().all(|byte| byte.is_ascii_uppercase()))
        {
            return Err(format!(
                "processor `{}`: country `{country}` is not a two-letter ISO 3166-1 code",
                self.key
            ));
        }
        Ok(())
    }
}

/// A module's processors for a tenant.
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`.
#[async_trait::async_trait]
pub trait DataProcessors: Send + Sync {
    /// The parties that receive personal data of tenant `tenant` from this module now, by the tenant's settings and
    /// the server's configuration. Empty when the feature is off.
    async fn processors(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error>;
}

/// A module's processors: (module name, its [`DataProcessors`]).
type Source = (&'static str, Arc<dyn DataProcessors>);

/// Registry of every module's [`DataProcessors`]. Cheap to clone: every clone sees the same registry, including
/// registrations made after the clone.
#[derive(Clone, Default)]
pub struct DataProcessorRegistry {
    // Ghi chỉ lúc khởi động; đọc mỗi lần hỏi. Không giữ khoá qua `await` (chép danh sách ra trước).
    entries: Arc<RwLock<Vec<Source>>>,
    released: Arc<AtomicBool>,
}

impl DataProcessorRegistry {
    // Đăng ký bên xử lý của module `module`: chỉ kernel gọi (từ `context.contribute::<dyn DataProcessors>(…)`), nên
    // không thuộc hợp đồng công khai.
    pub(crate) fn register(
        &self,
        module: &'static str,
        processors: Arc<dyn DataProcessors>,
    ) -> Result<(), Error> {
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        if entries.iter().any(|(name, _)| *name == module) {
            return Err(Error::internal(format!(
                "module `{module}` registers its data processors twice; register them once"
            )));
        }
        entries.push((module, processors));
        Ok(())
    }

    /// Drops every registration (the module registry does this when it is dropped), cutting the cycle between
    /// a module's service and this registry. Asking after this fails instead of answering an empty list.
    pub(crate) fn release(&self) {
        self.released.store(true, Ordering::Release);
        self.entries.write().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// Names of the modules that registered their processors, in registration order — also those that answer none
    /// for a tenant. The compliance module uses it to tell a processor a tenant just configured from one a module
    /// started declaring after an upgrade (which may have received data long before).
    pub fn modules(&self) -> Vec<&'static str> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(name, _)| *name)
            .collect()
    }

    /// Every processor of tenant `tenant`, module by module in registration order. A module that answers a
    /// malformed processor (key outside its name, bad country code) is an error: the register must not silently
    /// miss a party.
    pub async fn for_tenant(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner).clone();
        if self.released.load(Ordering::Acquire) {
            return Err(crate::module::stopped());
        }
        let mut all: Vec<Processor> = Vec::new();
        for (module, source) in entries {
            for processor in source.processors(tenant).await? {
                processor.check(module).map_err(|problem| {
                    Error::internal(format!(
                        "module `{module}` declares a bad data processor: {problem}"
                    ))
                })?;
                if all.iter().any(|known| known.key == processor.key) {
                    return Err(Error::internal(format!(
                        "module `{module}` declares data processor `{}` twice",
                        processor.key
                    )));
                }
                all.push(processor);
            }
        }
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kiem_khoa_ten_nuoc() {
        let good = Processor::new("ai.text", "Anthropic", ProcessorService::Ai)
            .data([data_kind::FREE_TEXT])
            .subjects(["end_users"])
            .country(Some("US"));
        assert!(good.check("ai").is_ok());
        assert!(good.outside("VN"));
        assert!(!good.clone().country(Some("VN")).outside("VN"));
        assert!(good.clone().country(None).outside("VN"));
        assert!(good.check("mail").is_err());
        assert!(Processor::new("ai.Text", "x", ProcessorService::Ai).check("ai").is_err());
        assert!(Processor::new("ai.text", " ", ProcessorService::Ai).check("ai").is_err());
        assert!(good.clone().country(Some("usa")).check("ai").is_err());
        assert!(good.clone().data(["Email"]).check("ai").is_err());
    }

    #[test]
    fn ten_dich_vu_doc_lai_duoc() {
        for name in [
            "ai",
            "mail",
            "sms",
            "storage",
            "payment",
            "shipping",
            "invoicing",
            "webhook",
            "tracking",
            "other",
        ] {
            assert_eq!(ProcessorService::parse(name).map(ProcessorService::as_str), Some(name));
        }
        assert_eq!(ProcessorService::parse("nope"), None);
    }
}
