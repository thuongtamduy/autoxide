//! Verified identity of an account: what a module reads ([`IdentityVerification`], through
//! [`AccountVerification::identity`](super::AccountVerification::identity)) and the contract through which the module
//! that talks to an identity provider writes it ([`IdentityRecorder`]). Neither side ever carries who the person is:
//! no identification number, name or date of birth.

use uuid::Uuid;

use crate::error::Error;
use crate::event::Actor;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// Longest provider name.
const PROVIDER_MAX: usize = 64;

/// What the identity of an account was verified against.
///
/// The three `Electronic…` levels are electronic identification accounts issued by the State; for Vietnam, the ones of
/// Decree 69/2024/ND-CP, Article 7 (VNeID). They are not the four *authentication* levels of Article 20, which say how
/// many factors one confirmation used.
//
// `non_exhaustive`: hợp đồng ổn định, luật còn đổi mức (NĐ 320/2026 vừa bỏ mức của người nước ngoài).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IdentityLevel {
    /// An electronic identification account of level 1.
    Electronic1,
    /// An electronic identification account of level 2.
    Electronic2,
    /// An electronic identification account without a level (foreigners and organizations, in Vietnam), or whose level
    /// the provider does not tell.
    Electronic,
    /// Verified in another way (an identity document, a bank…): not an electronic identification account.
    Other,
}

impl IdentityLevel {
    /// The stable code of the level: `electronic_1`, `electronic_2`, `electronic`, `other`.
    pub const fn code(self) -> &'static str {
        match self {
            IdentityLevel::Electronic1 => "electronic_1",
            IdentityLevel::Electronic2 => "electronic_2",
            IdentityLevel::Electronic => "electronic",
            IdentityLevel::Other => "other",
        }
    }

    /// The level whose [`code`](Self::code) is `code`.
    pub fn from_code(code: &str) -> Option<Self> {
        [Self::Electronic1, Self::Electronic2, Self::Electronic, Self::Other]
            .into_iter()
            .find(|level| level.code() == code)
    }

    /// An electronic identification account, whatever its level.
    pub const fn is_electronic(self) -> bool {
        !matches!(self, IdentityLevel::Other)
    }
}

/// How the identity of an account was verified. Never says who the person is.
//
// Trường riêng, dựng bằng hai hàm có tên, như `PhoneVerification`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityVerification {
    level: IdentityLevel,
    by_owner: bool,
    provider: String,
    verified_at: Timestamp,
}

impl IdentityVerification {
    /// The owner of the account confirmed it themselves with provider `provider` (in the provider's app, or by signing
    /// in there) at `verified_at`.
    ///
    /// `provider` is a name the module chooses and keeps: a lowercase letter, then lowercase letters, digits, `_`, `-`
    /// or `.`, 64 characters at most. Another shape is a bug of the module: an internal error, so nothing about the
    /// person can end up there by mistake.
    pub fn by_owner(
        level: IdentityLevel,
        provider: &str,
        verified_at: Timestamp,
    ) -> Result<Self, Error> {
        Self::new(level, true, provider, verified_at)
    }

    /// Someone else recorded it for the account (staff who checked the person's documents); its owner confirmed
    /// nothing. `provider`: as for [`by_owner`](Self::by_owner).
    pub fn by_operator(
        level: IdentityLevel,
        provider: &str,
        verified_at: Timestamp,
    ) -> Result<Self, Error> {
        Self::new(level, false, provider, verified_at)
    }

    fn new(
        level: IdentityLevel,
        by_owner: bool,
        provider: &str,
        verified_at: Timestamp,
    ) -> Result<Self, Error> {
        let named = provider.len() <= PROVIDER_MAX
            && provider.starts_with(|first: char| first.is_ascii_lowercase())
            && provider
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'));
        if !named {
            // Không chép giá trị vào lỗi: module lỡ truyền số định danh thì nó không được vào log.
            return Err(Error::internal(
                "identity provider name must be a lowercase letter, then lowercase letters, digits, `_`, `-` or `.`, \
                 64 characters at most",
            ));
        }
        Ok(IdentityVerification { level, by_owner, provider: provider.to_owned(), verified_at })
    }

    /// What the identity was verified against.
    pub const fn level(&self) -> IdentityLevel {
        self.level
    }

    /// The owner of the account confirmed it themselves. `false`: someone recorded it for them.
    pub const fn is_by_owner(&self) -> bool {
        self.by_owner
    }

    /// The name the module that recorded it gives its provider.
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// When the provider verified it.
    pub const fn verified_at(&self) -> Timestamp {
        self.verified_at
    }

    /// The owner linked the account to an electronic identification account, of any level: what Vietnamese law asks of
    /// accounts on social networks, of sellers in electronic commerce and in other listed sectors (Decree
    /// 69/2024/ND-CP, Article 40.9, added by Decree 320/2026/ND-CP). The law names no level there; check
    /// [`level`](Self::level) when your own rule needs one.
    pub const fn owner_linked_electronic_id(&self) -> bool {
        self.by_owner && self.level.is_electronic()
    }
}

/// Records that the identity of an account was verified. Published by the module that owns accounts (`auth`); used by
/// the module that talks to an identity provider, with `context.require::<dyn IdentityRecorder>()?` in `start`
/// (register it after `auth`). Tests use `autoxide_testkit::FakeAccountVerification`.
///
/// The caller decides that the provider's answer is genuine and belongs to this account: check its signature, and tie
/// each confirmation to the account that started it (a single-use value) before calling. Call it once per
/// confirmation: an old answer replayed after the verification was removed would bring it back.
//
// Hợp đồng ổn định: hàm thêm sau phải có thân mặc định.
#[async_trait::async_trait]
pub trait IdentityRecorder: Send + Sync {
    /// Account `user_id` of tenant `tenant` is verified as `identity` says; replaces what was recorded before. A
    /// `verified_at` in the future is stored as now. Recording the same thing again changes nothing.
    ///
    /// `reference`: the provider's code of this confirmation, to compare later with
    /// [`matches_reference`](Self::matches_reference); only a keyed hash of it is stored. Never pass an identification
    /// number.
    ///
    /// Errors: 404 `auth.user_not_found`, 409 `auth.not_a_person` (a service account), 403
    /// `auth.email_verification_required` (the account signed up by itself and did not confirm its email yet).
    async fn record(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        identity: IdentityVerification,
        reference: Option<&str>,
    ) -> Result<(), Error>;

    /// Provider `provider` no longer vouches for account `user_id`, or its owner withdrew: forget the verification.
    /// `false`: the account had none from this provider, nothing changed.
    async fn remove(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        provider: &str,
    ) -> Result<bool, Error>;

    /// Whether the current verification of account `user_id` was recorded by `provider` with this `reference`: settles
    /// a question from the provider, an authority or the person. `false` also when it was recorded without a
    /// reference, before the account moved to this tenant (split, merge), or under a server key that is gone.
    async fn matches_reference(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        provider: &str,
        reference: &str,
    ) -> Result<bool, Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ma_muc_doi_qua_lai_va_chi_other_khong_phai_dinh_danh_dien_tu() {
        for level in [
            IdentityLevel::Electronic1,
            IdentityLevel::Electronic2,
            IdentityLevel::Electronic,
            IdentityLevel::Other,
        ] {
            assert_eq!(IdentityLevel::from_code(level.code()), Some(level));
            assert_eq!(level.is_electronic(), level != IdentityLevel::Other);
        }
        assert_eq!(IdentityLevel::from_code("level_2"), None);
    }

    #[test]
    fn ten_nha_cung_cap_sai_dang_bi_tu_choi_va_khong_lo_gia_tri() {
        let now = Timestamp::now();
        let name = |provider: &str| {
            IdentityVerification::by_owner(IdentityLevel::Electronic2, provider, now)
        };
        for good in ["acme", "acme-id.v2", &"a".repeat(PROVIDER_MAX)] {
            assert_eq!(name(good).unwrap().provider(), good);
        }
        for bad in
            ["", "Acme", "001099012345", "nguyen van a", "nguyễn", &"a".repeat(PROVIDER_MAX + 1)]
        {
            let error = name(bad).unwrap_err();
            assert!(bad.is_empty() || !format!("{error:?}").contains(bad), "{error:?}");
        }
    }

    #[test]
    fn chi_chu_tu_lien_ket_dinh_danh_dien_tu_moi_dat() {
        let now = Timestamp::now();
        let owner = |level| IdentityVerification::by_owner(level, "acme", now).unwrap();
        assert!(owner(IdentityLevel::Electronic1).owner_linked_electronic_id());
        assert!(owner(IdentityLevel::Electronic).owner_linked_electronic_id());
        assert!(!owner(IdentityLevel::Other).owner_linked_electronic_id());
        let staff =
            IdentityVerification::by_operator(IdentityLevel::Electronic2, "acme", now).unwrap();
        assert!(!staff.owner_linked_electronic_id());
        assert!(!staff.is_by_owner());
    }
}
