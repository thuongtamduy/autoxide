//! The two traits: what a module with content implements, and what a scanner offers to be asked before a save.

use uuid::Uuid;

use super::{ContentRecord, Verdict, Want};
use crate::access::Principal;
use crate::error::Error;
use crate::i18n::Language;
use crate::tenancy::TenantContext;

/// Most ids the kernel gives one call of [`ContentSource::load`] and asks one call of [`ContentSource::ids_after`] for.
pub const MAX_IDS: usize = 100;

/// Loads the content of a module for a scanner. One per module, contributed at start:
/// `context.contribute::<dyn ContentSource>(Arc::new(…))?`; required when the module declares a
/// [`ContentKind`](super::ContentKind). Only the kernel calls it (through [`Contents`](super::Contents)), in the
/// background, for a tenant that has the module.
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait ContentSource: Send + Sync {
    /// The records `ids` (at most [`MAX_IDS`]) of the kind `kind` as they are saved now, read from the primary database
    /// (`tenant.db().read_latest()`), in any order, with the text and pictures of every field declared for that kind.
    /// Leave out the ones that do not exist or are in the trash. A constant number of queries, whatever the number of
    /// ids.
    ///
    /// Give only declared fields: any other is an error, and nothing of the answer is read.
    async fn load(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[Uuid],
        want: Want,
    ) -> Result<Vec<ContentRecord>, Error>;

    /// The next `limit` ids (at most [`MAX_IDS`]) of the kind `kind` after `after`, ascending, `Uuid::nil()` being the
    /// start: to walk through what was saved before scanning was turned on.
    async fn ids_after(
        &self,
        tenant: &TenantContext,
        kind: &str,
        after: Uuid,
        limit: u64,
    ) -> Result<Vec<Uuid>, Error>;

    /// A scanner finished with `record`, which still says what the scanner read. The module decides what follows: hide
    /// it, ask someone, or nothing (the default). It may come more than once for the same content; an error makes the
    /// scanner try again later. Only [`Verdict::is_clean`] says that all of it was looked at and nothing was found.
    ///
    /// A module that hides what was found must not show it again by itself because of an empty verdict: once hidden, the
    /// record is not sent outside any more ([`OutsideUse::NotSent`](super::OutsideUse::NotSent)), so the next verdict is
    /// empty although nothing changed.
    ///
    /// `record` may change right after: the event of that change brings a new verdict.
    async fn concluded(
        &self,
        tenant: &TenantContext,
        kind: &str,
        record: &ContentRecord,
        verdict: &Verdict,
    ) -> Result<(), Error> {
        let _ = (tenant, kind, record, verdict);
        Ok(())
    }
}

/// Answers about content before it is saved. A scanner publishes it (`context.provide::<dyn ContentChecker>(…)`); a
/// module that wants to ask holds `context.later::<dyn ContentChecker>()` (`None`: no scanner is installed).
///
/// The module that asks decides everything: whether it asks at all, how long it waits, and whether a finding, an error
/// or a missing scanner stops the save. Ask before the write transaction, never inside it.
#[async_trait::async_trait]
pub trait ContentChecker: Send + Sync {
    /// What `draft` ([`ContentRecord::draft`]) seems to be. The scanner first refuses undeclared fields with
    /// [`Contents::only_declared`](super::Contents::only_declared). Nothing is stored. Trouble with a service outside is told in
    /// [`Verdict::outside`], and a draft not looked at to the end in [`Verdict::coverage`], not as an error: accept a draft
    /// without a person on [`Verdict::is_clean`], never on empty findings.
    ///
    /// **Check first that `principal` may write such a record**: this does not. `language`: of the reasons.
    async fn check(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        draft: &ContentRecord,
        language: Language,
    ) -> Result<Verdict, Error>;
}
