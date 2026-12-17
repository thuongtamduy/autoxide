//! Contract of the `notes` module for other modules: only what is here may be used from
//! outside (`autoxide_notes::api::…`). Other modules obtain the trait at startup:
//!
//! ```text
//! let notes = context.require::<dyn autoxide_notes::api::Notes>()?;
//! ```
//!
//! That module must be registered AFTER `notes` in `crates/app/src/modules.rs`.

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

/// Summary of a note for other modules (without its text). The title is personal data and is NOT masked here (no
/// caller): a module that shows it to a person masks it for readers without `notes.read_personal`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NoteSummary {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub title: String,
}

/// Looks up notes, e.g. so another module can check that a note ID really exists (no cross-module
/// foreign key — architecture rule 4).
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`; macro này
// đổi hàm `async` thành hàm trả về `Box<dyn Future>` để gọi được.
#[autoxide_kernel::async_trait]
pub trait Notes: Send + Sync {
    /// The note with ID `id` of tenant `tenant`, or `None` if there is none.
    ///
    /// No permission check and no masking: it takes no caller, so `title` is returned in clear even for a note whose
    /// title the REST API masks (`notes.read_personal`). Use it only to check that a note exists or to link to it;
    /// before showing the title to a person, check their access yourself (`Principal::access_on`) or read the note
    /// through the REST API / MCP tools, which mask.
    async fn find(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<NoteSummary>, Error>;
}
