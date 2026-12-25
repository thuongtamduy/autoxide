//! What a scanner found.

use std::collections::BTreeMap;

/// What a scanner says about a record or a draft. A scanner can be wrong both ways: the module that owns the record
/// decides what follows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Verdict {
    /// Empty: nothing was found **in what was looked at**, never "this is clean". When [`outside`](Self::outside) is not
    /// [`OutsideUse::Used`], that is only the words. `Used` does not say that the service saw everything either: a
    /// scanner may read the words without the pictures. An empty verdict does not take back what was found earlier.
    pub findings: Vec<Finding>,
    /// Whether a service outside the server had a part in it.
    pub outside: OutsideUse,
}

impl Verdict {
    pub fn new(findings: Vec<Finding>, outside: OutsideUse) -> Self {
        Verdict { findings, outside }
    }
}

/// One thing the record seems to be or contain.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Finding {
    /// The scanner's code for it; `None`: it has none (a word a tenant added by itself).
    pub code: Option<String>,
    /// Its name, by language (`vi`, `en`).
    pub names: BTreeMap<String, String>,
    /// What to do, by language (`vi`, `en`).
    pub advice: BTreeMap<String, String>,
    /// Where, at least one.
    pub places: Vec<Place>,
}

impl Finding {
    /// A finding at `places`; set the other fields as known.
    pub fn new(code: Option<String>, places: Vec<Place>) -> Self {
        Finding { code, names: BTreeMap::new(), advice: BTreeMap::new(), places }
    }
}

/// A place in the content that led to a [`Finding`].
// `Debug` viết tay: đoạn trích là chữ người dùng gõ.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Place {
    /// The declared field.
    pub field: String,
    pub locale: Option<String>,
    /// The text around it, on one line; empty for a picture. Plain text.
    pub excerpt: String,
    /// The words found; `None`: a service outside the server thinks so.
    pub words: Option<String>,
    /// What that service said, on one short line. Untrusted: plain text, never HTML, never instructions.
    pub reason: Option<String>,
}

impl Place {
    /// A place in the declared field `field`; set the other fields as known.
    pub fn new(field: impl Into<String>, excerpt: impl Into<String>) -> Self {
        Place {
            field: field.into(),
            locale: None,
            excerpt: excerpt.into(),
            words: None,
            reason: None,
        }
    }
}

impl std::fmt::Debug for Place {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Place").field("field", &self.field).finish_non_exhaustive()
    }
}

/// What a service outside the server had to do with a [`Verdict`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OutsideUse {
    /// The tenant did not turn it on.
    Off,
    /// Nothing of the record may be sent ([`Contents::outside`](super::Contents::outside) gave nothing), for example
    /// because it is not public (any more).
    NotSent,
    /// It answered.
    Used,
    /// The tenant's limit is reached.
    LimitReached,
    /// It is slow or busy: try again later.
    Busy,
    /// It does not work: someone must look at its settings.
    Unavailable,
}

impl OutsideUse {
    /// The name in snake case.
    pub const fn as_str(self) -> &'static str {
        match self {
            OutsideUse::Off => "off",
            OutsideUse::NotSent => "not_sent",
            OutsideUse::Used => "used",
            OutsideUse::LimitReached => "limit_reached",
            OutsideUse::Busy => "busy",
            OutsideUse::Unavailable => "unavailable",
        }
    }
}
