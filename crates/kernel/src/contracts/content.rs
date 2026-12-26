//! Checking what people write (banned goods, insults, spam…): how a module declares which of its input fields may be
//! read by a content scanner, and how a scanner reads them. The kernel holds the contract only: it scans nothing and
//! calls no AI service; a scanner is a module of another repository.
//!
//! **A module that takes text or pictures from people**
//!
//! 1. declares its records ([`ContentKind`]) and every input field ([`ContentField`]) in
//!    `Manifest::unstable(|unstable| unstable.content(KINDS, FIELDS))`. A field nobody declared is never read. A bad
//!    declaration (a password declared to be read, personal data declared to leave the server) stops the server from
//!    starting; the declaration is shown at `GET /api/v1/kernel/modules`;
//! 2. contributes a [`ContentSource`] that loads its records:
//!    `context.contribute::<dyn ContentSource>(Arc::new(…))?`. It may also receive the verdict of the scanner
//!    ([`ContentSource::concluded`]) and decide itself what follows.
//!
//! Without a scanner nothing of this runs. With one, scanning happens after the save, through the events the module
//! already emits, so a failing scanner never stops anybody from saving. A module that wants an answer *before* it saves
//! asks [`ContentChecker`] itself, and decides itself what a failure means.
//!
//! **A scanner** takes the handle [`Contents`] (`context.kernel::<Contents>()?`): which kinds there are, which events
//! change them, their current content, the ids of everything already saved, and where to return a verdict.

mod declared;
mod record;
mod registry;
mod source;
mod verdict;

pub(crate) use declared::ContentDeclaration;
pub use declared::{ContentField, ContentKind, EVERY_OTHER_INPUT, Reading};
pub use record::{ContentPicture, ContentRecord, ContentText, Want};
pub use registry::{ContentChange, Contents};
pub use source::{ContentChecker, ContentSource, MAX_IDS};
pub use verdict::{Coverage, Finding, OutsideUse, Place, Verdict};
