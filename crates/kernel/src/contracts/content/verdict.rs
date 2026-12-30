//! What a scanner found.

use std::collections::BTreeMap;

/// What a scanner says about a record or a draft. A scanner can be wrong both ways: the module that owns the record
/// decides what follows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Verdict {
    /// Empty: nothing was found **in what was looked at**, which is not "this is clean": ask [`is_clean`](Self::is_clean).
    /// An empty verdict does not take back what was found earlier.
    pub findings: Vec<Finding>,
    /// Whether a service outside the server had a part in it.
    pub outside: OutsideUse,
    /// How much of the record was looked at.
    pub coverage: Coverage,
}

impl Verdict {
    /// What was found so far, of a record not looked at to the end ([`Coverage::Partial`]) until the scanner says
    /// [`complete`](Self::complete).
    pub fn new(findings: Vec<Finding>, outside: OutsideUse) -> Self {
        Verdict { findings, outside, coverage: Coverage::Partial }
    }

    /// The scanner went through **every** text and picture of the record, to the end, by every means the tenant turned
    /// on. Not when a text was cut, a picture was left out or could not be read, or time ran out.
    #[must_use]
    pub fn complete(self) -> Self {
        Verdict { coverage: Coverage::Complete, ..self }
    }

    /// Nothing was found, everything was looked at, and the service outside the server, if the tenant turned one on,
    /// answered. `false` is not "bad": there may be nothing wrong with a record nobody finished looking at. The scanner can
    /// still be wrong.
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
            && self.coverage == Coverage::Complete
            && matches!(self.outside, OutsideUse::Off | OutsideUse::Used)
    }
}

/// How much of a record a [`Verdict`] speaks of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Coverage {
    /// Not all of it: too long, out of time, a picture nobody read. The rest may hold anything.
    // Mặc định là "chưa kiểm hết": bộ quét quên nói thì bên gọi không tưởng là sạch.
    #[default]
    Partial,
    /// Every text and picture.
    Complete,
}

impl Coverage {
    /// The name in snake case.
    pub const fn as_str(self) -> &'static str {
        match self {
            Coverage::Partial => "partial",
            Coverage::Complete => "complete",
        }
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
    /// Nothing of the record may be sent ([`Contents::outside_part`](super::Contents::outside_part) gave nothing), for example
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chi_sach_khi_da_xem_het_va_khong_thay_gi() {
        let empty = |outside| Verdict::new(Vec::new(), outside);
        assert_eq!(Coverage::default(), Coverage::Partial);
        for outside in [OutsideUse::Off, OutsideUse::Used] {
            assert!(!empty(outside).is_clean(), "bộ quét chưa nói đã xem hết");
            assert!(empty(outside).complete().is_clean());
            let found = vec![Finding::new(None, vec![Place::new("name", "x")])];
            assert!(!Verdict::new(found, outside).complete().is_clean());
        }
        // Dịch vụ bên ngoài đã bật mà không trả lời được: chưa xem hết, dù bộ quét nói gì.
        for outside in [
            OutsideUse::NotSent,
            OutsideUse::LimitReached,
            OutsideUse::Busy,
            OutsideUse::Unavailable,
        ] {
            assert!(!empty(outside).complete().is_clean(), "{outside:?}");
        }
    }
}
