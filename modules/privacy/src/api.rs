//! Contract of the `privacy` module for other modules: only what is here may be used from outside
//! (`autoxide_privacy::api::…`). Another module asks whether a person consents to a purpose before processing their
//! data for it:
//!
//! ```text
//! let consents = context.require::<dyn autoxide_privacy::api::Consents>()?;
//! if consents.has_consent(&tenant, user_id, "marketing.email").await? { … }
//! ```
//!
//! That module must be registered AFTER `privacy` in `crates/app/src/modules.rs`. A module that keeps processing
//! running (a mailing list, a recurring export) also subscribes to [`CONSENT_RECORDED`] and stops when
//! [`withdrawal`] returns the person and purpose; consent also stops counting for everyone at once when a purpose is
//! turned off or a notice requiring consent again is published (`privacy.purpose_updated`), so it asks
//! [`Consents::has_consent`] again before each run.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Delivered;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

/// Name of the event recorded each time a person gives or withdraws consent to a purpose. `payload.after` has
/// `user_id`, `purpose_key`, `granted`, `notice_version` and `channel`.
pub const CONSENT_RECORDED: &str = "privacy.consent_recorded";

/// `(user id, purpose key)` of a [`CONSENT_RECORDED`] event that withdraws consent; `None` for a grant, another
/// event or a wrong shape.
pub fn withdrawal(event: &Delivered) -> Option<(Uuid, String)> {
    if event.name != CONSENT_RECORDED {
        return None;
    }
    let after = event.payload.get("after")?;
    if after.get("granted")?.as_bool()? {
        return None;
    }
    let user = after.get("user_id")?.as_str()?.parse().ok()?;
    let purpose = after.get("purpose_key")?.as_str()?.to_owned();
    Some((user, purpose))
}

/// Consent of data subjects to the purposes the tenant declared.
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Consents: Send + Sync {
    /// Whether the consent of user `user_id` of tenant `tenant` to the purpose with key `purpose` counts NOW: their
    /// latest answer is a consent, the purpose is on, its notice in use was published by this tenant, and the
    /// consent was given to a notice version not replaced by a change that requires consent again
    /// (`consent_from_version`). Anything else is `false`: no answer (silence is not consent), a withdrawal, a
    /// purpose turned off, a consent to a replaced notice. The same rule as `effective` in the REST and MCP answers.
    /// A purpose the tenant never declared is the error `privacy.purpose_not_found`, so a typo fails loudly. Reads
    /// the latest committed state, never a lagging replica: a withdrawal counts at once.
    async fn has_consent(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error>;
}
