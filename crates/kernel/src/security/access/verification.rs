//! How an account was verified ([`AccountVerification`]): a contract the module that owns accounts (`auth`)
//! publishes, so another module can let only verified accounts do something (publish content) without depending on
//! that module and without ever seeing the phone number or who the person is.

use uuid::Uuid;

use super::IdentityVerification;
use crate::error::Error;
use crate::tenancy::TenantContext;

/// Tells how an account was verified. Published by the module that owns accounts (`auth`); get it in `start` with
/// `context.require::<dyn AccountVerification>()?`, from a module registered after that one. Tests use
/// `autoxide_testkit::FakeAccountVerification`.
///
/// ```
/// use autoxide_kernel::access::{AccountVerification, Principal};
/// use autoxide_kernel::error::Error;
/// use autoxide_kernel::tenancy::TenantContext;
///
/// async fn ensure_may_publish(
///     accounts: &dyn AccountVerification,
///     tenant: &TenantContext,
///     principal: &Principal,
/// ) -> Result<(), Error> {
///     let phone = accounts.phone(tenant, principal.user_id()).await?;
///     if phone.is_some_and(|phone| phone.owner_proved_vietnam_mobile()) {
///         return Ok(());
///     }
///     Err(Error::forbidden(
///         "forum.phone_not_verified",
///         "Verify a Vietnamese mobile number with `PUT /api/v1/auth/me/phone` before posting.",
///     ))
/// }
/// ```
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`. Hợp đồng ổn định: hàm thêm sau phải có thân mặc định, không thì vỡ
// module / đồ giả đang cài trait.
#[async_trait::async_trait]
pub trait AccountVerification: Send + Sync {
    /// How the current verified phone number of account `user_id` of tenant `tenant` was verified. `None`: the
    /// account has no verified number (never had one, only waits for its code, or it was removed), is a service
    /// account, does not exist, or belongs to another tenant (a caller working in `tenant` from their own tenant
    /// has no account there).
    ///
    /// Answers from the latest committed state: ask right before the action it allows, do not keep the answer. It
    /// does not say whether the account is disabled.
    async fn phone(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<PhoneVerification>, Error>;

    /// The current identity verifications of account `user_id` of tenant `tenant`, newest first, at most one per
    /// [method](super::IdentityMethod). Empty: its identity is not verified; also in the cases where
    /// [`phone`](Self::phone) answers `None` (service account, unknown account, account of another tenant), and always
    /// when the server has no module that records them ([`IdentityRecorder`](super::IdentityRecorder)).
    ///
    /// The module that asks decides which methods are enough:
    /// `identities.iter().any(|identity| identity.is_by_owner() && identity.used_any_of(&[…]))`.
    ///
    /// Answers from the latest committed state, like [`phone`](Self::phone). It proves something about the account, not
    /// about the current request: never use it to sign someone in, to recover an account or as a second factor.
    async fn identities(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Vec<IdentityVerification>, Error> {
        let _ = (tenant, user_id);
        Ok(Vec::new())
    }
}

/// How the verified phone number of an account was verified. Never carries the number.
//
// Trường riêng, dựng bằng hai hàm có tên: hai `bool` cạnh nhau trong một `new(true, false)` rất dễ đặt ngược.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhoneVerification {
    by_owner: bool,
    vietnam_mobile: bool,
}

impl PhoneVerification {
    /// The owner of the account typed the code sent to the number. `vietnam_mobile`: see
    /// [`is_vietnam_mobile`](Self::is_vietnam_mobile).
    pub const fn by_owner(vietnam_mobile: bool) -> Self {
        PhoneVerification { by_owner: true, vietnam_mobile }
    }

    /// An administrator set the number for the account; its owner proved nothing. `vietnam_mobile`: see
    /// [`is_vietnam_mobile`](Self::is_vietnam_mobile).
    pub const fn by_administrator(vietnam_mobile: bool) -> Self {
        PhoneVerification { by_owner: false, vietnam_mobile }
    }

    /// The owner of the account proved the number by typing the code sent to it. `false`: an administrator set it.
    pub const fn is_by_owner(self) -> bool {
        self.by_owner
    }

    /// The number is a mobile number of Vietnam (`+84`, mobile range). `false`: a number of another country, or a
    /// Vietnamese number that is not mobile.
    pub const fn is_vietnam_mobile(self) -> bool {
        self.vietnam_mobile
    }

    /// The owner proved a mobile number of Vietnam: what Vietnamese law asks of a social network account before it
    /// may post, comment or share (Decree 147/2024/ND-CP, Article 23.3.e and Article 27.3.b). The law also has cases
    /// this does not cover, for the module to handle: a person without a Vietnamese mobile number is verified by
    /// their personal identification number instead, selling by livestream needs that number, and accounts are to be
    /// linked to electronic identification ([`AccountVerification::identities`]). One number may verify several accounts.
    pub const fn owner_proved_vietnam_mobile(self) -> bool {
        self.by_owner && self.vietnam_mobile
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Luật đòi CẢ hai: chính chủ nhập mã, và số di động Việt Nam. Thiếu một là chưa đủ.
    #[test]
    fn chi_chinh_chu_xac_nhan_so_di_dong_viet_nam_moi_du() {
        for (phone, by_owner, vietnam_mobile, enough) in [
            (PhoneVerification::by_owner(true), true, true, true),
            (PhoneVerification::by_owner(false), true, false, false),
            (PhoneVerification::by_administrator(true), false, true, false),
            (PhoneVerification::by_administrator(false), false, false, false),
        ] {
            assert_eq!(phone.is_by_owner(), by_owner, "{phone:?}");
            assert_eq!(phone.is_vietnam_mobile(), vietnam_mobile, "{phone:?}");
            assert_eq!(phone.owner_proved_vietnam_mobile(), enough, "{phone:?}");
        }
    }
}
