//! Fake of the stable contract `autoxide_kernel::access::AccountVerification`.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use autoxide_kernel::access::{AccountVerification, PhoneVerification};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use uuid::Uuid;

/// In-memory [`AccountVerification`]: accounts are unverified until the test says otherwise. Publish it where the
/// `auth` module is not installed: `builder.provide::<dyn AccountVerification>(fake.clone())`.
#[derive(Debug, Default)]
pub struct FakeAccountVerification(Mutex<HashMap<(TenantId, Uuid), PhoneVerification>>);

impl FakeAccountVerification {
    /// Account `user_id` of tenant `tenant` has a phone number verified as `phone` says.
    pub fn set_phone(&self, tenant: TenantId, user_id: Uuid, phone: PhoneVerification) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert((tenant, user_id), phone);
    }

    /// The verified phone number of account `user_id` of tenant `tenant` was removed.
    pub fn remove_phone(&self, tenant: TenantId, user_id: Uuid) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&(tenant, user_id));
    }
}

#[async_trait::async_trait]
impl AccountVerification for FakeAccountVerification {
    async fn phone(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<PhoneVerification>, Error> {
        let phones = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(phones.get(&(tenant.id(), user_id)).copied())
    }
}
