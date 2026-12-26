//! Sending SMS: E.164 phone numbers and a neutral sending trait (SMS brandname). A provider
//! adapter is its own module that publishes `context.provide::<dyn SmsSender>(...)`. Tests use
//! `FakeSmsSender` from the testkit.

use std::fmt;

use crate::error::Error;
use crate::tenancy::TenantId;

/// Phone number in E.164 form (`+84912345678`). Only the masked form ([`masked`](Self::masked)) may be logged.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PhoneNumber(String);

impl PhoneNumber {
    /// Normalizes `raw`: strips spaces, dots, dashes, brackets; `0...` -> `+<default country code>...`;
    /// `00...` -> `+...`; `84...` (no `+`) with default country code `84` -> `+84...`. `None` when it is not
    /// 8-15 digits.
    ///
    /// ```
    /// use autoxide_kernel::unstable::phone::PhoneNumber;
    /// assert_eq!(PhoneNumber::parse("0912 345 678", "84").unwrap().as_str(), "+84912345678");
    /// ```
    pub fn parse(raw: &str, default_country_code: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let plus = trimmed.starts_with('+');
        let digits: String =
            trimmed.chars().filter(|c| !matches!(c, ' ' | '.' | '-' | '(' | ')' | '+')).collect();
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let international = if plus {
            digits
        } else if let Some(rest) = digits.strip_prefix("00") {
            rest.to_owned()
        } else if let Some(rest) = digits.strip_prefix('0') {
            format!("{default_country_code}{rest}")
        } else if digits.starts_with(default_country_code) && digits.len() > 9 {
            digits
        } else {
            return None;
        };
        if !(8..=15).contains(&international.len()) || international.starts_with('0') {
            return None;
        }
        Some(PhoneNumber(format!("+{international}")))
    }

    /// E.164 form, e.g. `+84912345678`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A mobile number of Vietnam: `+84` then 9 digits starting with 3, 5, 7, 8 or 9 (landlines start with 2 and have
    /// 10; short service numbers have fewer).
    //
    // Chỗ duy nhất biết đầu số di động Việt Nam. Quy hoạch kho số đổi thì sửa ở đây; đầu số lạ trả `false` (đóng).
    pub fn is_vietnam_mobile(&self) -> bool {
        self.0.strip_prefix("+84").is_some_and(|national| {
            national.len() == 9 && national.starts_with(['3', '5', '7', '8', '9'])
        })
    }

    /// Masked form for logs / showing to users: `+8491****678`.
    pub fn masked(&self) -> String {
        let text = &self.0;
        if text.len() <= 7 {
            return "****".to_owned();
        }
        format!("{}****{}", &text[..5], &text[text.len() - 3..])
    }
}

impl fmt::Debug for PhoneNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PhoneNumber({})", self.masked())
    }
}

/// Purpose of the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SmsPurpose {
    /// One-time code.
    Otp,
    /// Transactional message (account notices, reminders, ...).
    Transactional,
    /// Advertising message: sent only with prior consent, within the allowed hours (Decree 91/2020; needs verification).
    Marketing,
}

/// A message to send.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SmsMessage {
    pub tenant: TenantId,
    pub to: PhoneNumber,
    pub text: String,
    pub purpose: SmsPurpose,
    /// Code that prevents duplicate sends at the provider.
    pub reference: String,
}

impl SmsMessage {
    pub fn new(
        tenant: TenantId,
        to: PhoneNumber,
        text: impl Into<String>,
        purpose: SmsPurpose,
        reference: impl Into<String>,
    ) -> Self {
        SmsMessage { tenant, to, text: text.into(), purpose, reference: reference.into() }
    }
}

/// Provider's receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SmsReceipt {
    pub provider_reference: String,
}

impl SmsReceipt {
    pub fn new(provider_reference: impl Into<String>) -> Self {
        SmsReceipt { provider_reference: provider_reference.into() }
    }
}

/// An SMS sending provider.
///
/// The module that implements it sends personal data to a party outside the installation: it also registers a
/// [`DataProcessors`](crate::privacy::DataProcessors) that names that party, per tenant, so the tenant's register of
/// processors (and cross-border transfer check) sees it.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait SmsSender: Send + Sync {
    fn provider(&self) -> &'static str;

    /// The `Unavailable` error is temporary (retry); `Validation` is permanent (wrong number, blocked).
    async fn send(&self, message: SmsMessage) -> Result<SmsReceipt, Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chuan_hoa_so_viet_nam() {
        for raw in [
            "0912 345 678",
            "0912.345.678",
            "(091) 234-5678",
            "+84 912 345 678",
            "84912345678",
            "0084912345678",
        ] {
            let parsed = PhoneNumber::parse(raw, "84").unwrap_or_else(|| panic!("{raw}"));
            assert_eq!(parsed.as_str(), "+84912345678", "{raw}");
        }
        for bad in ["", "abc", "12", "0", "+", "09123456789012345"] {
            assert!(PhoneNumber::parse(bad, "84").is_none(), "{bad}");
        }
        let number = PhoneNumber::parse("0912345678", "84").unwrap();
        assert_eq!(number.masked(), "+8491****678");
        let shown = format!("{number:?}");
        assert!(shown.contains("+8491****678") && !shown.contains("912345678"), "{shown}");
    }

    #[test]
    fn so_di_dong_viet_nam() {
        for mobile in ["+84312345678", "+84512345678", "+84712345678", "0812345678", "0912345678"] {
            assert!(PhoneNumber::parse(mobile, "84").unwrap().is_vietnam_mobile(), "{mobile}");
        }
        for other in [
            "+842438251234", // cố định Hà Nội
            "+8424382512",   // đúng 8 chữ số
            "+84243825123",  // đúng 9 chữ số nhưng đầu 2
            "+84612345678",  // đầu 6 không phải di động
            "+84112345678",
            "+8408041234",   // số cơ quan nhà nước 080…
            "+840912345678", // thừa số 0 sau mã nước
            "+849123456789", // thừa một chữ số
            "+85512345678",  // Campuchia
            "+14155550123",
            "+8613812345678",
        ] {
            assert!(!PhoneNumber::parse(other, "84").unwrap().is_vietnam_mobile(), "{other}");
        }
    }
}
