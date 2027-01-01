//! Verified identity of an account: what a module reads ([`IdentityVerification`], through
//! [`AccountVerification::identities`](super::AccountVerification::identities)) and the contract through which the module
//! that talks to an identity provider writes it ([`IdentityRecorder`]). Neither side ever carries who the person is:
//! no identification number, name or date of birth.

use std::borrow::Cow;

use uuid::Uuid;

use super::{Principal, PrincipalSnapshot};
use crate::error::Error;
use crate::event::Actor;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// Longest name of a provider, or of a method a module names itself.
const NAME_MAX: usize = 64;

/// Prefix of the code of [`IdentityMethod::Other`]: a method a module names never reads as a built-in one.
const OTHER: &str = "other:";

/// How the identity of an account was verified. Which methods are enough is for the module that asks (the law differs
/// by activity): see [`IdentityVerification::used_any_of`].
//
// `non_exhaustive`: hợp đồng ổn định, luật còn đổi (NĐ 320/2026 vừa bỏ mức của người nước ngoài).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IdentityMethod {
    /// An electronic identification account of level 1, issued by the State (Vietnam: VNeID, Decree 69/2024/ND-CP,
    /// Article 7). Not to be confused with the four *authentication* levels of its Article 20.
    ElectronicId1,
    /// An electronic identification account of level 2.
    ElectronicId2,
    /// An electronic identification account without a level (foreigners and organizations, in Vietnam), or whose level
    /// the provider does not tell.
    ElectronicId,
    /// The chip of the identity card was read, its holder's face compared with it, and the data confirmed by the
    /// national database through an authentication service (eKYC).
    IdCardChip,
    /// A signature made with a public digital certificate.
    DigitalSignature,
    /// Staff compared the identity documents with the person, who was there.
    InPerson,
    /// Another method, named by the module that records it, in the same shape as a provider name
    /// ([`IdentityVerification::by_owner`]).
    Other(Cow<'static, str>),
}

impl IdentityMethod {
    /// The stable code of the method: `electronic_id_1`, `electronic_id_2`, `electronic_id`, `id_card_chip`,
    /// `digital_signature`, `in_person`, or `other:<name>`.
    pub fn code(&self) -> Cow<'static, str> {
        Cow::Borrowed(match self {
            IdentityMethod::ElectronicId1 => "electronic_id_1",
            IdentityMethod::ElectronicId2 => "electronic_id_2",
            IdentityMethod::ElectronicId => "electronic_id",
            IdentityMethod::IdCardChip => "id_card_chip",
            IdentityMethod::DigitalSignature => "digital_signature",
            IdentityMethod::InPerson => "in_person",
            IdentityMethod::Other(name) => return Cow::Owned(format!("{OTHER}{name}")),
        })
    }

    /// The method whose [`code`](Self::code) is `code`. A code this version does not know (written by a newer one) is
    /// [`Other`](Self::Other), never a built-in method.
    pub fn from_code(code: &str) -> Self {
        let known = [
            Self::ElectronicId1,
            Self::ElectronicId2,
            Self::ElectronicId,
            Self::IdCardChip,
            Self::DigitalSignature,
            Self::InPerson,
        ];
        known.into_iter().find(|method| method.code() == code).unwrap_or_else(|| {
            Self::Other(Cow::Owned(code.strip_prefix(OTHER).unwrap_or(code).to_owned()))
        })
    }

    /// An electronic identification account, whatever its level.
    pub const fn is_electronic_id(&self) -> bool {
        matches!(self, Self::ElectronicId1 | Self::ElectronicId2 | Self::ElectronicId)
    }
}

/// Whether `name` has the shape of a provider or method name.
fn is_name(name: &str) -> bool {
    name.len() <= NAME_MAX
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name.bytes().all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
}

/// One verification of the identity of an account. Never says who the person is.
//
// Trường riêng, dựng bằng hai hàm có tên, như `PhoneVerification`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityVerification {
    method: IdentityMethod,
    by_owner: bool,
    provider: String,
    verified_at: Timestamp,
}

impl IdentityVerification {
    /// The owner of the account verified themselves with provider `provider` (in the provider's app, by signing in or
    /// signing there…) at `verified_at`.
    ///
    /// `provider` is a name the module chooses and keeps: a lowercase letter, then lowercase letters, digits, `_`, `-`
    /// or `.`, 64 characters at most; so is the name in [`IdentityMethod::Other`]. Another shape is a bug of the
    /// module: an internal error. This stops common mistakes (an identification number, a name with capitals or spaces),
    /// not all: never build it from the person's data.
    pub fn by_owner(
        method: IdentityMethod,
        provider: &str,
        verified_at: Timestamp,
    ) -> Result<Self, Error> {
        Self::new(method, true, provider, verified_at)
    }

    /// Someone else recorded it for the account (staff who checked the person's documents); nothing shows that its
    /// owner took part. `provider`: as for [`by_owner`](Self::by_owner).
    pub fn by_operator(
        method: IdentityMethod,
        provider: &str,
        verified_at: Timestamp,
    ) -> Result<Self, Error> {
        Self::new(method, false, provider, verified_at)
    }

    fn new(
        method: IdentityMethod,
        by_owner: bool,
        provider: &str,
        verified_at: Timestamp,
    ) -> Result<Self, Error> {
        let method_named = match &method {
            IdentityMethod::Other(name) => is_name(name),
            _ => true,
        };
        if !is_name(provider) || !method_named {
            // Không chép giá trị vào lỗi: module lỡ truyền số định danh thì nó không được vào log.
            return Err(Error::internal(
                "the name of an identity provider or method must be a lowercase letter, then lowercase letters, digits, \
                 `_`, `-` or `.`, 64 characters at most",
            ));
        }
        Ok(IdentityVerification { method, by_owner, provider: provider.to_owned(), verified_at })
    }

    /// How the identity was verified.
    pub const fn method(&self) -> &IdentityMethod {
        &self.method
    }

    /// The method is one of `methods`. Says nothing about who took part: check
    /// [`is_by_owner`](Self::is_by_owner) too when the owner must have verified themselves.
    pub fn used_any_of(&self, methods: &[IdentityMethod]) -> bool {
        methods.contains(&self.method)
    }

    /// The owner of the account verified themselves. `false`: someone recorded it for them.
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
    /// 69/2024/ND-CP, Article 40.9, added by Decree 320/2026/ND-CP). It names no level, and accepts no other method; use
    /// [`used_any_of`](Self::used_any_of) for a rule of your own.
    pub fn owner_linked_electronic_id(&self) -> bool {
        self.by_owner && self.method.is_electronic_id()
    }
}

/// Where a verification comes from, for [`IdentityRecorder::record`]: the sign-in session it began in, and the
/// provider's reference.
//
// Lý do có phiên: kẻ chiếm phiên bắt đầu xác thực, chủ thật khoá tài khoản, rồi câu trả lời của nhà cung cấp mới tới — không
// gắn với phiên thì danh tính của kẻ chiếm dính vào tài khoản đã trả lại chủ.
#[derive(Clone, PartialEq, Eq)]
pub struct IdentityConfirmation {
    begun: Begun,
    reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Begun {
    // Người dùng, và phiên của họ (`None`: họ không gọi bằng phiên — bị từ chối lúc ghi).
    By(Uuid, Option<Uuid>),
    Unattended,
}

impl IdentityConfirmation {
    /// It began, and ends, in the request of `principal`.
    pub fn by(principal: &Principal) -> Self {
        Self::begun(Begun::By(principal.user_id(), principal.session_id()))
    }

    /// It began earlier in the request `principal` was taken from: the provider answers later, by a webhook. Store
    /// `principal.snapshot()` with the single-use value. Refused when that session has ended meanwhile (signed out,
    /// revoked, account locked out).
    pub fn begun_by(principal: &PrincipalSnapshot) -> Self {
        Self::begun(Begun::By(principal.user_id(), principal.session_id()))
    }

    /// No one began it in a session here (an import, a decision of the operator). Nothing then protects an account
    /// that changed hands meanwhile: never use it for an answer to something a person began here.
    pub fn unattended() -> Self {
        Self::begun(Begun::Unattended)
    }

    /// The provider's code of this confirmation, to compare later with
    /// [`IdentityRecorder::matches_reference`]; only a keyed hash of it is stored. Never an identification number.
    #[must_use]
    pub fn reference(mut self, reference: &str) -> Self {
        self.reference = Some(reference.trim().to_owned()).filter(|given| !given.is_empty());
        self
    }

    fn begun(begun: Begun) -> Self {
        IdentityConfirmation { begun, reference: None }
    }

    /// The user and the session it began in, for the module that implements [`IdentityRecorder`]; `None`: unattended.
    /// A user without a session called with an API key or another credential that is not a session.
    #[autoxide_macros::unstable_pub]
    pub fn session(&self) -> Option<(Uuid, Option<Uuid>)> {
        match self.begun {
            Begun::By(user, session) => Some((user, session)),
            Begun::Unattended => None,
        }
    }

    /// The reference as given, for the module that implements [`IdentityRecorder`]: hash it, never store it.
    #[autoxide_macros::unstable_pub]
    pub fn given_reference(&self) -> Option<&str> {
        self.reference.as_deref()
    }
}

// Không in mã tham chiếu ra log.
impl std::fmt::Debug for IdentityConfirmation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IdentityConfirmation")
            .field("begun", &self.begun)
            .field("reference", &self.reference.as_ref().map(|_| "…"))
            .finish()
    }
}

/// Records that the identity of an account was verified. Published by the module that owns accounts (`auth`); used by
/// the module that talks to an identity provider, with `context.require::<dyn IdentityRecorder>()?` in `start`
/// (register it after `auth`). Tests use `autoxide_testkit::FakeAccountVerification`.
///
/// The caller decides that the provider's answer is genuine and belongs to this account: check its signature, and tie
/// each confirmation to the account that started it (a single-use value) before calling. Call it once per
/// confirmation: an old answer replayed after the verification was removed would bring it back, and of two answers by
/// the same method the last call wins, whatever their times.
///
/// The provider name `autoxide` is taken by the verification built into `auth` (staff compared the documents): using it
/// here is an internal error.
//
// Hợp đồng ổn định: hàm thêm sau phải có thân mặc định.
#[async_trait::async_trait]
pub trait IdentityRecorder: Send + Sync {
    /// Account `user_id` of tenant `tenant` is verified as `identity` says. An account has one verification per method:
    /// this replaces the one of the same method and leaves the others. A `verified_at` in the future is stored as now.
    /// Recording the same `identity` again changes nothing, except a new reference.
    ///
    /// `confirmation` says where it comes from. A verification [by the owner](IdentityVerification::by_owner) must have
    /// begun in a session of that same account, or be unattended.
    ///
    /// Errors: 404 `auth.user_not_found`, 409 `auth.not_a_person` (a service account), 403
    /// `auth.email_verification_required` (the account signed up by itself and did not confirm its email yet), 403
    /// `auth.session_required` (it began with an API key or an app's token), 401 `auth.session_ended` (the session it
    /// began in is over: the person starts again).
    async fn record(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        identity: IdentityVerification,
        confirmation: IdentityConfirmation,
    ) -> Result<(), Error>;

    /// Provider `provider` no longer vouches for account `user_id`, or its owner withdrew: forget every verification
    /// recorded under this provider. `false`: there was none, nothing changed.
    async fn remove(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        provider: &str,
    ) -> Result<bool, Error>;

    /// Whether a current verification of account `user_id` was recorded by `provider` with this `reference`: settles a
    /// question from the provider, an authority or the person. `false` also when it was recorded without a reference, before the account moved to this tenant (split, merge), or under a server key that is gone.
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
    fn ma_phuong_thuc_doi_qua_lai_va_ma_la_khong_thanh_phuong_thuc_san_co() {
        let all = [
            (IdentityMethod::ElectronicId1, "electronic_id_1", true),
            (IdentityMethod::ElectronicId2, "electronic_id_2", true),
            (IdentityMethod::ElectronicId, "electronic_id", true),
            (IdentityMethod::IdCardChip, "id_card_chip", false),
            (IdentityMethod::DigitalSignature, "digital_signature", false),
            (IdentityMethod::InPerson, "in_person", false),
            (IdentityMethod::Other("bank".into()), "other:bank", false),
            // Module đặt tên trùng phương thức có sẵn: vẫn là phương thức khác.
            (IdentityMethod::Other("electronic_id_2".into()), "other:electronic_id_2", false),
        ];
        for (method, code, electronic) in all {
            assert_eq!(method.code(), code);
            assert_eq!(method.is_electronic_id(), electronic);
            assert_eq!(IdentityMethod::from_code(code), method);
        }
        let newer = IdentityMethod::from_code("electronic_id_3");
        assert_eq!(newer, IdentityMethod::Other("electronic_id_3".into()));
        assert!(!newer.is_electronic_id());
    }

    #[test]
    fn ten_sai_dang_bi_tu_choi_va_khong_lo_gia_tri() {
        let now = Timestamp::now();
        let (long, longer) = ("a".repeat(NAME_MAX), "a".repeat(NAME_MAX + 1));
        let provider =
            |name: &str| IdentityVerification::by_owner(IdentityMethod::InPerson, name, now);
        let method = |name: &str| {
            let method = IdentityMethod::Other(name.to_owned().into());
            IdentityVerification::by_operator(method, "acme", now)
        };
        for good in ["acme", "acme-id.v2", &long] {
            assert_eq!(provider(good).unwrap().provider(), good);
            assert!(method(good).is_ok());
        }
        for bad in ["", "Acme", "001099012345", "nguyen van a", "nguyễn", "a:b", &longer] {
            for error in [provider(bad).unwrap_err(), method(bad).unwrap_err()] {
                assert!(bad.is_empty() || !format!("{error:?}").contains(bad), "{error:?}");
            }
        }
    }

    #[test]
    fn hoi_theo_phuong_thuc_va_chinh_chu() {
        let now = Timestamp::now();
        let owner = |method| IdentityVerification::by_owner(method, "acme", now).unwrap();
        for electronic in [IdentityMethod::ElectronicId1, IdentityMethod::ElectronicId] {
            assert!(owner(electronic.clone()).is_by_owner());
            assert!(owner(electronic).owner_linked_electronic_id());
        }
        let chip = owner(IdentityMethod::IdCardChip);
        assert!(!chip.owner_linked_electronic_id());
        assert!(chip.used_any_of(&[IdentityMethod::InPerson, IdentityMethod::IdCardChip]));
        assert!(!chip.used_any_of(&[IdentityMethod::ElectronicId2]));
        assert!(!chip.used_any_of(&[]));
        let staff =
            IdentityVerification::by_operator(IdentityMethod::ElectronicId2, "acme", now).unwrap();
        assert!(!staff.owner_linked_electronic_id());
        assert!(!staff.is_by_owner());
    }

    #[test]
    fn nguon_goc_mang_phien_va_khong_in_ma_tham_chieu() {
        let (user, session) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let principal = Principal::with_all_permissions(user).with_session(session);
        let now = IdentityConfirmation::by(&principal).reference(" tx-1 ");
        assert_eq!(now.session(), Some((user, Some(session))));
        assert_eq!(now.given_reference(), Some("tx-1"));
        assert!(!format!("{now:?}").contains("tx-1"));
        let later = IdentityConfirmation::begun_by(&principal.snapshot());
        assert_eq!(later.session(), Some((user, Some(session))));
        assert_eq!(later.reference("  ").given_reference(), None);
        let key = IdentityConfirmation::by(&Principal::with_all_permissions(user));
        assert_eq!(key.session(), Some((user, None)));
        assert_eq!(IdentityConfirmation::unattended().session(), None);
    }
}
