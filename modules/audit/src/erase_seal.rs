//! Niêm chuỗi audit của khách sắp bị xoá hẳn (`BeforeTenantErased`): trước khi kernel xoá dòng và huỷ khoá của khách,
//! ký một checkpoint cuối của đầu chuỗi và gửi ra nơi lưu ngoài (`anchor.rs`) — phần audit giữ lại theo luật
//! (`erased.rs`) sau đó so được với một mốc ký nằm ngoài database, đúng lúc khách bị xoá. Khoá chuỗi và khoá ký được giữ
//! khi xoá khách (`Manifest::retained_keys`), nên checkpoint này kiểm được về sau.
//!
//! Lỗi (nơi lưu không với tới, đầu chuỗi ký sai, chuỗi không khớp checkpoint trước) thì kernel dừng trước khi xoá gì:
//! khách vẫn `suspended`, xoá lại thì chạy lại. Chạy lại vô hại: checkpoint của cùng số thứ tự không gửi lần hai.
//! Không cấu hình nơi lưu thì không làm gì (đầu chuỗi trong database đã được ký).

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::security::DataKeys;
use autoxide_kernel::unstable::tenancy::BeforeTenantErased;

use crate::anchor::{self, Anchors};

/// Ký checkpoint cuối của chuỗi audit trước khi khách bị xoá hẳn.
pub(crate) struct SealBeforeErase {
    pub anchors: Anchors,
    pub keys: DataKeys,
}

#[autoxide_kernel::async_trait]
impl BeforeTenantErased for SealBeforeErase {
    async fn before_erase(&self, tenant: &TenantContext) -> Result<(), Error> {
        let Some(store) = self.anchors.get() else { return Ok(()) };
        // Bản vừa commit: khách đã tạm khoá, không còn dòng mới; checkpoint phải phủ tới dòng cuối cùng.
        let keys = self.keys.for_tenant(tenant);
        let sent = anchor::checkpoint(store.as_ref(), &keys, &tenant.db().read_latest()).await?;
        tracing::info!(tenant_id = %tenant.id(), sent, "audit chain sealed before the tenant is erased");
        Ok(())
    }
}
