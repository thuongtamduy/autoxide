//! Dữ liệu mẫu của `menus` (bước 35, bước 71 G6): menu `main` ba mục cho khách mới được cấp phát kèm dữ liệu mẫu
//! (gói có `sample_data`) và cho `autoxide demo`. Đi qua service như mọi lần tạo menu khác — không SQL tay.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::SampleData;

use crate::items::ItemInput;
use crate::service::{MenuService, NewMenu};

/// Khoá của menu mẫu.
pub(crate) const SAMPLE_KEY: &str = "main";

pub(crate) struct SampleMenus(pub(crate) Arc<MenuService>);

fn link(label: &str, url: &str) -> ItemInput {
    ItemInput { label: Some(label.into()), url: Some(url.into()), ..ItemInput::default() }
}

// `#[async_trait]`: trait có hàm `async` gọi qua `dyn SampleData` (kernel giữ một danh sách `Arc<dyn …>`).
#[autoxide_kernel::async_trait]
impl SampleData for SampleMenus {
    async fn sample(&self, tenant: &TenantContext) -> Result<(), Error> {
        let input = NewMenu {
            key: SAMPLE_KEY.to_owned(),
            // Ngôn ngữ mặc định của khách.
            locale: None,
            org_id: None,
            items: vec![link("Home", "/"), link("About", "/about"), link("Contact", "/contact")],
        };
        // Không có principal: dữ liệu mẫu do hệ thống ghi. Chạy lại thì menu đã có — giữ
        // nguyên, không tạo bản thứ hai (luật của `SampleData`).
        match self.0.create_checked(tenant, None, input, false).await {
            Ok(_) => Ok(()),
            Err(error) if error.code() == "menus.menu_exists" => Ok(()),
            Err(error) => Err(error),
        }
    }
}
