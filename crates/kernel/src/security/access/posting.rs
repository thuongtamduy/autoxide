//! Account verification for posting content (Decree 147/2024/ND-CP): the single [`PostingVerifier`] and its
//! holder [`PostingVerification`] (split out of `access/mod.rs` by responsibility, code moved only).

use std::sync::Arc;

use uuid::Uuid;

use crate::error::Error;
use crate::tenancy::TenantContext;

/// Asks "has this account verified (phone number / identity) to post content" — the hook for the requirement
/// to verify accounts that post content under Decree 147/2024/ND-CP. The module that holds
/// verification state (step 37) registers it with
/// `context.contribute::<dyn PostingVerifier>(…)`; modules that accept
/// user content (e.g. `comments`) ask through [`PostingVerification`].
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait PostingVerifier: Send + Sync {
    /// Whether the user `user_id` of tenant `tenant` has verified to post content.
    async fn is_verified(&self, tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error>;

    /// Tenant `tenant` requires verification at EVERY place content is posted (not only the target kinds the
    /// asking party itself configures as "verified accounts only") — e.g. a tenant sets a policy that posting
    /// comments needs a phone number. Default `false`: old verifiers need no changes.
    async fn required_everywhere(&self, tenant: &TenantContext) -> Result<bool, Error> {
        let _ = tenant;
        Ok(false)
    }
}

/// Holder of the program's single [`PostingVerifier`]. Cheap to clone: all clones see the same
/// holder, even when the registering module starts AFTER the asking module.
///
/// If no module has registered, every signed-in account counts as verified — keeping the behavior
/// of earlier versions; a guest (no account) is rejected by the asking party itself.
#[derive(Clone, Default)]
pub struct PostingVerification {
    // Ghi một lần lúc khởi động; đọc mỗi lần hỏi. Không giữ khoá qua `await`.
    pub(super) verifier: Arc<std::sync::RwLock<Option<Registered>>>,
}

/// The registered verifier and the module that registered it.
type Registered = (&'static str, Arc<dyn PostingVerifier>);

impl std::fmt::Debug for PostingVerification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostingVerification").field("registered", &self.is_registered()).finish()
    }
}

impl PostingVerification {
    /// Registers the verifier of module `module`. Only one module may register.
    pub fn register(
        &self,
        module: &'static str,
        verifier: Arc<dyn PostingVerifier>,
    ) -> Result<(), Error> {
        let mut slot = self.verifier.write().map_err(|_| poisoned_verification())?;
        if let Some((owner, _)) = slot.as_ref() {
            return Err(Error::internal(format!(
                "module `{module}` registers an account verifier, but module `{owner}` already \
                 does; there is exactly one"
            )));
        }
        *slot = Some((module, verifier));
        Ok(())
    }

    /// Whether a module has registered a verifier yet.
    pub fn is_registered(&self) -> bool {
        self.verifier.read().is_ok_and(|slot| slot.is_some())
    }

    /// Whether the user `user_id` has verified; `true` when no module has registered a verifier.
    pub async fn is_verified(&self, tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error> {
        let verifier = {
            let slot = self.verifier.read().map_err(|_| poisoned_verification())?;
            slot.as_ref().map(|(_, verifier)| verifier.clone())
        };
        match verifier {
            Some(verifier) => verifier.is_verified(tenant, user_id).await,
            None => Ok(true),
        }
    }

    /// Whether tenant `tenant` requires verification at every place content is posted; `false` when no module
    /// has registered a verifier.
    pub async fn required_everywhere(&self, tenant: &TenantContext) -> Result<bool, Error> {
        let verifier = {
            let slot = self.verifier.read().map_err(|_| poisoned_verification())?;
            slot.as_ref().map(|(_, verifier)| verifier.clone())
        };
        match verifier {
            Some(verifier) => verifier.required_everywhere(tenant).await,
            None => Ok(false),
        }
    }
}

fn poisoned_verification() -> Error {
    Error::internal("the account verification slot is unusable after a panic")
}
