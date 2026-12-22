//! Kiểu payload của event về thứ tài khoản đã chứng minh: số điện thoại, danh tính. `///` vào schema hợp đồng nên viết
//! tiếng Anh, cho bên nhận event.

use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;

// --- Số điện thoại ---

/// A phone number of an account, E.164 (`+84912345678`).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneSnapshot {
    /// The number.
    pub phone: String,
}

/// A phone number that became the account's verified number.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct VerifiedPhone {
    /// The number.
    pub phone: String,
    /// `true`: an administrator set it; `false`: the owner typed the code sent to it.
    pub by_administrator: bool,
}

/// Payload of `auth.phone_verified`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneVerified {
    /// The verified number it replaced; absent when the account had none. The same number as `after.phone` when the
    /// owner verified the number an administrator had set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<PhoneSnapshot>,
    /// The new verified number.
    pub after: VerifiedPhone,
}

/// Why a verified phone number was removed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RemovedPhone {
    /// `user`, `administrator` or `locked_out`.
    pub reason: String,
}

/// Payload of `auth.phone_removed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneRemoved {
    /// The number that was removed.
    pub before: PhoneSnapshot,
    /// Why.
    pub after: RemovedPhone,
}

// Số điện thoại chỉ lưu dạng băm ở bản sao bền (audit): `EventInfo::hashed`.
pub(crate) const PHONE_VERIFIED_HASHED: &[&str] = &["before.phone", "after.phone"];
pub(crate) const PHONE_REMOVED_HASHED: &[&str] = &["before.phone"];

// --- Xác thực danh tính ---

/// One identity verification of an account; never who the person is.
#[derive(Debug, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct IdentitySnapshot {
    /// `electronic_id_1`, `electronic_id_2`, `electronic_id`, `id_card_chip`, `digital_signature`, `in_person` or
    /// `other:<name>`; more values may come.
    pub method: String,
    /// `true`: the owner of the account verified themselves; `false`: someone recorded it for them.
    pub by_owner: bool,
    /// Name of the identity provider, as the module that connects it calls it.
    pub provider: String,
    /// When the provider verified it.
    pub verified_at: Timestamp,
    /// Kind of document staff compared with the person (`identity_card`, `passport`, `other`); absent for other methods.
    /// Never its number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
}

/// Payload of `auth.identity_verified`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IdentityVerified {
    /// The verification by the same method it replaced; absent when there was none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<IdentitySnapshot>,
    /// The verification now.
    pub after: IdentitySnapshot,
}

/// Why an identity verification was removed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RemovedIdentity {
    /// `provider`, `administrator` or `locked_out`.
    pub reason: String,
}

/// Payload of `auth.identity_verification_removed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IdentityVerificationRemoved {
    /// The verification that was removed.
    pub before: IdentitySnapshot,
    /// Why.
    pub after: RemovedIdentity,
}
