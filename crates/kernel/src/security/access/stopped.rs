//! Teardown of [`PostingVerification`]: when the module registry is dropped, the registered verifier (which holds
//! its module's service) is replaced by one that always fails.

use std::sync::Arc;

use uuid::Uuid;

use super::{PostingVerification, PostingVerifier};
use crate::error::Error;
use crate::tenancy::TenantContext;

impl PostingVerification {
    /// Replaces the registered verifier with one that always fails (the module registry does this when it is
    /// dropped): the verifier holds its module's service, which may hold this holder. Never "everyone is
    /// verified" afterwards: a check through a handle kept past the program fails.
    pub(crate) fn release(&self) {
        let mut slot = self.verifier.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((module, _)) = slot.take() {
            *slot = Some((module, Arc::new(Stopped)));
        }
    }
}

/// What [`PostingVerification::release`] leaves in place of the verifier: every check fails.
struct Stopped;

#[async_trait::async_trait]
impl PostingVerifier for Stopped {
    async fn is_verified(&self, _tenant: &TenantContext, _user_id: Uuid) -> Result<bool, Error> {
        Err(crate::module::stopped())
    }

    async fn required_everywhere(&self, _tenant: &TenantContext) -> Result<bool, Error> {
        Err(crate::module::stopped())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nobody;

    #[async_trait::async_trait]
    impl PostingVerifier for Nobody {
        async fn is_verified(&self, _: &TenantContext, _: Uuid) -> Result<bool, Error> {
            Ok(false)
        }
    }

    // Dọn rồi thì mọi lần hỏi báo lỗi — không bao giờ rơi về "chưa ai đăng ký nên ai cũng đã xác minh".
    #[tokio::test]
    async fn don_roi_thi_hoi_bao_loi() {
        let holder = PostingVerification::default();
        let early = holder.clone();
        holder.register("auth", Arc::new(Nobody)).unwrap();
        holder.release();
        let tenant = crate::tenancy::test_tenant();
        let error = early.is_verified(&tenant, Uuid::now_v7()).await.unwrap_err();
        assert_eq!(error.code(), "shutting_down");
        assert!(early.required_everywhere(&tenant).await.is_err());
        assert!(early.is_registered());
        // Chưa ai đăng ký thì dọn không đổi gì: vẫn hành xử như trước.
        let empty = PostingVerification::default();
        empty.release();
        assert!(empty.is_verified(&tenant, Uuid::now_v7()).await.unwrap());
    }
}
