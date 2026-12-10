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
//! [`withdrawal`] returns the person and purpose.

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
    /// Whether user `user_id` of tenant `tenant` consents NOW to the purpose with key `purpose` (their latest
    /// record is a grant). No record, or a withdrawal, is `false`: silence is not consent. A purpose the tenant
    /// never declared is the error `privacy.purpose_not_found`, so a typo fails loudly. Reads the latest committed
    /// state, never a lagging replica: a withdrawal counts at once.
    async fn has_consent(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error>;
}
