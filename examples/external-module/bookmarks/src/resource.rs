//! Names of bookmarks for the rest of the program: other modules hold only the key `bookmarks.bookmark:<id>` (a file
//! attached to a bookmark, a line of the audit log) and ask the kernel for the name.
//!
//! Nobody checks after this file who may see a bookmark: filter exactly as the module's own list does.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::Bookmark;
use crate::permissions::BOOKMARKS_READ;

pub(crate) const BOOKMARK: &str = "bookmarks.bookmark";

pub(crate) struct BookmarkResolver;

#[autoxide_kernel::async_trait]
impl ResourceResolver for BookmarkResolver {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        // The caller may have typed the IDs: one that is malformed is left out like one that does not exist.
        let ids: Vec<Uuid> = ids.iter().filter_map(|id| id.parse().ok()).collect();
        if ids.is_empty() || caller.require(&BOOKMARKS_READ).is_err() {
            return Ok(HashMap::new());
        }
        let found = tenant
            .db()
            .read_latest()
            .find::<Bookmark>()
            .filter(Bookmark::ID.is_in(ids))
            .filter(Bookmark::OWNER_ID.eq(caller.user_id()))
            .all()
            .await?;
        Ok(found
            .into_iter()
            .map(|bookmark| (bookmark.id.to_string(), Resource::new(bookmark.title)))
            .collect())
    }
}
