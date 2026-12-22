//! Fake of the stable contracts `autoxide_kernel::access::AccountVerification` and `IdentityRecorder`.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use autoxide_kernel::access::{
    AccountVerification, IdentityRecorder, IdentityVerification, PhoneVerification,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use uuid::Uuid;

/// In-memory [`AccountVerification`] and [`IdentityRecorder`]: accounts are unverified until the test, or the module
/// under test, says otherwise. Publish it where the `auth` module is not installed:
/// `builder.provide::<dyn AccountVerification>(fake.clone())`, and for a module that connects an identity provider
/// `builder.provide::<dyn IdentityRecorder>(fake.clone())`.
///
/// It knows no accounts: recording works for any id, where `auth` refuses an unknown account, a service account, and
/// one whose owner did not confirm its email yet.
#[derive(Debug, Default)]
pub struct FakeAccountVerification(Mutex<HashMap<(TenantId, Uuid), Verified>>);

/// What the fake knows of one account; the reference of the provider as given.
#[derive(Debug, Default)]
struct Verified {
    phone: Option<PhoneVerification>,
    identity: Option<(IdentityVerification, Option<String>)>,
}

impl FakeAccountVerification {
    /// Account `user_id` of tenant `tenant` has a phone number verified as `phone` says.
    pub fn set_phone(&self, tenant: TenantId, user_id: Uuid, phone: PhoneVerification) {
        self.accounts().entry((tenant, user_id)).or_default().phone = Some(phone);
    }

    /// The verified phone number of account `user_id` of tenant `tenant` was removed.
    pub fn remove_phone(&self, tenant: TenantId, user_id: Uuid) {
        self.accounts().entry((tenant, user_id)).or_default().phone = None;
    }

    /// The identity of account `user_id` of tenant `tenant` was verified as `identity` says.
    pub fn set_identity(&self, tenant: TenantId, user_id: Uuid, identity: IdentityVerification) {
        self.accounts().entry((tenant, user_id)).or_default().identity = Some((identity, None));
    }

    /// The identity verification of account `user_id` of tenant `tenant` was removed.
    pub fn remove_identity(&self, tenant: TenantId, user_id: Uuid) {
        self.accounts().entry((tenant, user_id)).or_default().identity = None;
    }

    fn accounts(&self) -> MutexGuard<'_, HashMap<(TenantId, Uuid), Verified>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait::async_trait]
impl AccountVerification for FakeAccountVerification {
    async fn phone(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<PhoneVerification>, Error> {
        Ok(self.accounts().get(&(tenant.id(), user_id)).and_then(|account| account.phone))
    }

    async fn identity(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<IdentityVerification>, Error> {
        let accounts = self.accounts();
        let identity = accounts.get(&(tenant.id(), user_id)).and_then(|a| a.identity.as_ref());
        Ok(identity.map(|(identity, _)| identity.clone()))
    }
}

#[async_trait::async_trait]
impl IdentityRecorder for FakeAccountVerification {
    async fn record(
        &self,
        tenant: &TenantContext,
        _actor: Actor,
        user_id: Uuid,
        identity: IdentityVerification,
        reference: Option<&str>,
    ) -> Result<(), Error> {
        let reference = reference.map(str::to_owned);
        self.accounts().entry((tenant.id(), user_id)).or_default().identity =
            Some((identity, reference));
        Ok(())
    }

    async fn remove(
        &self,
        tenant: &TenantContext,
        _actor: Actor,
        user_id: Uuid,
        provider: &str,
    ) -> Result<bool, Error> {
        let mut accounts = self.accounts();
        let account = accounts.entry((tenant.id(), user_id)).or_default();
        let recorded = account.identity.as_ref().is_some_and(|(i, _)| i.provider() == provider);
        if recorded {
            account.identity = None;
        }
        Ok(recorded)
    }

    async fn matches_reference(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        provider: &str,
        reference: &str,
    ) -> Result<bool, Error> {
        let accounts = self.accounts();
        let identity = accounts.get(&(tenant.id(), user_id)).and_then(|a| a.identity.as_ref());
        Ok(identity.is_some_and(|(identity, recorded)| {
            identity.provider() == provider && recorded.as_deref() == Some(reference)
        }))
    }
}
