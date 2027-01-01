//! Names of a module's records for the rest of the program. A module registers each kind of record it owns
//! (`<module>.<kind>`, e.g. `notes.note`) with a [`ResourceResolver`]; whoever holds only the ID of such a record asks
//! the kernel for its name, without depending on the owning module or reading its tables.
//!
//! - Register in `Module::start`:
//!   [`context.resource_type("notes.note", Arc::new(NoteResolver))?`](crate::module::StartContext::resource_type).
//! - Used by `GET /api/v1/files/{id}/usages` and `GET /api/v1/files?attached_to=…` (which records a file is attached to),
//!   the names in the audit log, and the activity of a record (`GET /api/v1/kernel/records/{kind}/{id}/activity`). A kind
//!   nobody registers has no name there and no activity: a caller learns nothing about its records.
//! - The routes on files and on activity ask only for a caller who holds the permission named exactly `<module>.read` across
//!   the whole tenant, so declare one: without it the kind is registered but never named. The registry does not tell which unit a record belongs to;
//!   for callers limited to some units, show what your records hold in your own routes.
//! - Every question carries the caller. Only the owning module knows who may see a record, so it decides; the kernel
//!   and the other modules show what it answers.
//!
//! ```
//! use std::collections::HashMap;
//! use std::sync::Arc;
//!
//! use autoxide_kernel::access::Principal;
//! use autoxide_kernel::error::Error;
//! use autoxide_kernel::i18n::Language;
//! use autoxide_kernel::module::StartContext;
//! use autoxide_kernel::resource::{Resource, ResourceResolver};
//! use autoxide_kernel::tenancy::TenantContext;
//!
//! /// Everybody has one profile, known only to themselves. A kind with a table runs one query for all `ids`.
//! struct Profiles;
//!
//! #[autoxide_kernel::async_trait]
//! impl ResourceResolver for Profiles {
//!     async fn resolve(
//!         &self,
//!         _tenant: &TenantContext,
//!         caller: &Principal,
//!         ids: &[String],
//!         _language: Language,
//!     ) -> Result<HashMap<String, Resource>, Error> {
//!         let own = caller.user_id().to_string();
//!         let asked = ids.contains(&own);
//!         Ok(asked.then(|| (own, Resource::new("Your profile"))).into_iter().collect())
//!     }
//! }
//!
//! fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
//!     context.resource_type("people.profile", Arc::new(Profiles))
//! }
//! ```

// Phần ổn định chỉ là thứ một module cần để KHAI loại bản ghi. Bên hỏi (`directory`) và các sổ đi kèm (`companions`,
// `labels`) còn ở hạng thử nghiệm: bên ngoài tới được qua `unstable::resource`.

pub(crate) mod companions;
pub(crate) mod directory;
pub(crate) mod labels;

use std::collections::HashMap;

#[cfg(feature = "unstable")]
use uuid::Uuid;

use crate::access::Principal;
use crate::error::Error;
use crate::i18n::Language;
use crate::tenancy::TenantContext;

/// What the caller may know about a record. Build it with [`Resource::new`].
//
// Trường chỉ bên hỏi ở hạng thử nghiệm đọc thì cũng chỉ có ở hạng đó: module điền chúng mà không ai trong core đọc là một
// lời hứa rỗng.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Resource {
    /// Name of the record, shown to the caller as it is: mask here what this caller sees masked elsewhere.
    pub title: String,
    /// Path of the record's page (without the domain), when there is one.
    pub url: Option<String>,
    /// Whether a stranger may see it (e.g. the article is published).
    #[cfg(feature = "unstable")]
    pub public: bool,
    /// Summary of the record.
    #[cfg(feature = "unstable")]
    pub summary: String,
    /// Language of the record (BCP 47), when there is one.
    #[cfg(feature = "unstable")]
    pub locale: Option<String>,
    /// Users who "own" the record (e.g. the author), to notify them when needed.
    #[cfg(feature = "unstable")]
    pub owner_user_ids: Vec<Uuid>,
    /// Representative image (ID of a file in `files`), when there is one. The asker checks itself whether the image is public.
    #[cfg(feature = "unstable")]
    pub image: Option<Uuid>,
}

impl Resource {
    /// A record named `title`, with nothing else known about it.
    pub fn new(title: impl Into<String>) -> Self {
        Resource {
            title: title.into(),
            url: None,
            #[cfg(feature = "unstable")]
            public: false,
            #[cfg(feature = "unstable")]
            summary: String::new(),
            #[cfg(feature = "unstable")]
            locale: None,
            #[cfg(feature = "unstable")]
            owner_user_ids: Vec::new(),
            #[cfg(feature = "unstable")]
            image: None,
        }
    }

    /// Sets the path of the record's page (without the domain).
    pub fn url(mut self, url: Option<String>) -> Self {
        self.url = url;
        self
    }
}

#[cfg(feature = "unstable")]
impl Resource {
    /// Sets whether strangers may see the record.
    pub const fn public(mut self, public: bool) -> Self {
        self.public = public;
        self
    }

    /// Sets the summary.
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = summary.into();
        self
    }

    /// Sets the language (BCP 47).
    pub fn locale(mut self, locale: Option<String>) -> Self {
        self.locale = locale;
        self
    }

    /// Sets the users who own the record.
    pub fn owner_user_ids(mut self, owner_user_ids: Vec<Uuid>) -> Self {
        self.owner_user_ids = owner_user_ids;
        self
    }

    /// Sets the representative image (an ID in the media library).
    pub const fn image(mut self, image: Option<Uuid>) -> Self {
        self.image = image;
        self
    }
}

/// Names the records of one kind for a caller. Register it with
/// [`StartContext::resource_type`](crate::module::StartContext::resource_type).
//
// Một hàm, bắt buộc cài, luôn có người gọi: không có bản mặc định nào "trả hết" để quên ghi đè, và không có đường hỏi thứ
// hai không nêu người gọi.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait ResourceResolver: Send + Sync {
    /// The records among `ids` that `caller` may know of, by ID as this module writes it. The asker looks each record up by
    /// the ID it asked, so one in another form (an upper-case UUID) counts as absent.
    ///
    /// - **Absent, never an error:** the IDs may have been typed by the caller. Leave out alike an ID that is malformed,
    ///   one that does not exist (or is in the trash) and one `caller` may not see; any difference tells the caller that
    ///   the record exists. An error means the question could not be answered (the database is down).
    /// - **Who may see it:** apply the rule of the module's own list: the permission and the units it reaches, including
    ///   the unit an API key is bound to, and records shared one by one. `tenant.db()` already keeps to the tenant.
    ///   Neither the kernel nor the asking module repeats this check for you.
    /// - **Read `tenant.db().read_latest()`**, in one query for all `ids`: the answer decides what the caller may open, and a
    ///   read replica (`read()`) can still show a record whose access was just withdrawn, or miss one just created.
    /// - **`language`** is the caller's, for a kind whose names are translated; other kinds ignore it.
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        language: Language,
    ) -> Result<HashMap<String, Resource>, Error>;
}
