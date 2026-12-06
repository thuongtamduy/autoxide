//! Bộ tra loại đối tượng `conversations.thread` cho sổ đối tượng: phiếu hỗ trợ chuyển từ
//! chat liên kết về cuộc trò chuyện. Không công khai, không lộ nội dung.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::{Resource, ResourceResolver};

pub(crate) struct ThreadResolver;

#[autoxide_kernel::async_trait]
impl ResourceResolver for ThreadResolver {
    async fn resolve(&self, tenant: &TenantContext, id: &str) -> Result<Option<Resource>, Error> {
        let Ok(id) = id.parse::<uuid::Uuid>() else {
            return Ok(None);
        };
        use crate::entity::thread::Model as Thread;
        let row = tenant.db().read().find::<Thread>().filter(Thread::ID.eq(id)).one().await?;
        Ok(row.map(|_| {
            Resource::new("Customer conversation".to_owned())
                .url(Some(format!("/conversations/threads/{id}")))
        }))
    }
}
