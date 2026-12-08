//! Bước thiết lập của `content` (bước 51 P10): website có ít nhất một trang đã đăng. Tính từ dữ
//! liệu, không có nút "xong".

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::setup::{SetupInfo, SetupStep};
use autoxide_kernel::tenancy::TenantContext;

use crate::entries::Entry;
use crate::permissions::CONTENT_PUBLISH;

pub(crate) struct FirstPage;

#[autoxide_kernel::async_trait]
impl SetupStep for FirstPage {
    fn info(&self) -> SetupInfo {
        SetupInfo::new(
            "content.first_page",
            "Publish the first page of the website",
            "content.entries",
            30,
        )
    }

    fn permission(&self) -> Permission {
        CONTENT_PUBLISH.permission()
    }

    async fn done(&self, tenant: &TenantContext) -> Result<bool, Error> {
        let published = tenant
            .db()
            .read()
            .find::<Entry>()
            .filter(Entry::KIND.eq("page".to_owned()))
            .filter(Entry::STATUS.eq("published".to_owned()))
            .exists()
            .await?;
        Ok(published)
    }
}
