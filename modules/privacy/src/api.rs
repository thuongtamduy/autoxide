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
//!
//! A person may also ask to restrict, or object to, the processing of their data for a purpose (a data subject request
//! of kind `restrict` or `object`). From the moment it is recorded, [`Consents::has_consent`] answers `false` for that
//! purpose and [`Consents::is_restricted`] `true` — ask the latter before processing that does not rest on consent.
//! [`PROCESSING_RESTRICTED`] is recorded then; [`restriction`] reads it. When such a request is rejected, or cancelled
//! because the account was deleted, [`PROCESSING_RESUMED`] is recorded.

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

/// Name of the event recorded when a person asks to restrict, or objects to, the processing of their data. `payload`
/// has `request_id`, `user_id`, `kind` (`restrict` or `object`), `purpose_id` and `purpose_key` (both `null`: every
/// purpose).
pub const PROCESSING_RESTRICTED: &str = "privacy.processing_restricted";

/// Name of the event recorded when a request to restrict, or objection to, processing stops applying (rejected, or
/// cancelled because the account was deleted). Same payload as [`PROCESSING_RESTRICTED`]. Ask again before resuming:
/// another request, or the lack of consent, may still stop the processing.
pub const PROCESSING_RESUMED: &str = "privacy.processing_resumed";

/// `(user id, purpose key)` of a [`PROCESSING_RESTRICTED`] or [`PROCESSING_RESUMED`] event; the key is `None` when
/// every purpose is concerned. `None` for another event or a wrong shape.
pub fn restriction(event: &Delivered) -> Option<(Uuid, Option<String>)> {
    if event.name != PROCESSING_RESTRICTED && event.name != PROCESSING_RESUMED {
        return None;
    }
    let user = event.payload.get("user_id")?.as_str()?.parse().ok()?;
    let purpose = match event.payload.get("purpose_key")? {
        serde_json::Value::Null => None,
        key => Some(key.as_str()?.to_owned()),
    };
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
    /// (`consent_from_version`), and no request to restrict or object to it is in force (see [`is_restricted`]).
    /// Anything else is `false`: no answer (silence is not consent), a withdrawal, a purpose turned off, a consent to a
    /// replaced notice, a restriction or objection. The same rule as `effective` in the REST and MCP answers.
    /// A purpose the tenant never declared is the error `privacy.purpose_not_found`, so a typo fails loudly. Reads
    /// the latest committed state, never a lagging replica: a withdrawal counts at once.
    ///
    /// [`is_restricted`]: Consents::is_restricted
    async fn has_consent(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error>;

    /// Whether user `user_id` of tenant `tenant` asked to restrict, or objected to, the processing of their data for
    /// the purpose with key `purpose`, and that request is in force NOW: a request of kind `restrict` or `object` for
    /// this purpose (or for every purpose) that is open or was completed — not rejected, not cancelled — and that was
    /// recorded after the person's latest consent to the purpose (consenting again afterwards lifts it for that
    /// purpose). Ask it before processing that does not rest on consent; [`has_consent`](Consents::has_consent)
    /// already includes it. A purpose the tenant never declared is the error `privacy.purpose_not_found`. Reads the
    /// latest committed state.
    async fn is_restricted(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error>;
}
