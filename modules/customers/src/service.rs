//! Service của module `customers`: phần dùng chung của mọi file (ngữ cảnh, giờ, che liên hệ). Logic
//! nằm ở đây và các file cùng cấp, không ở handler (luật kiến trúc 5).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::custom_fields::CustomFields;
use autoxide_kernel::unstable::phone::PhoneNumber;
use autoxide_kernel::unstable::tenancy::TenantDirectory;

/// Mã nước mặc định khi chuẩn hoá số điện thoại nhập không có `+` (Việt Nam).
pub(crate) const DEFAULT_COUNTRY: &str = "84";

/// Loại bản ghi của hồ sơ khách trong sổ đối tượng (nhãn, ghi chú, trường tự định nghĩa).
pub(crate) const CUSTOMER: &str = "customers.customer";

pub(crate) struct CustomersService {
    /// Cửa sang khách khác của `customers`: chỉ cho các lịch quét mọi khách mở khách có việc (lý do ở
    /// `cross_tenant`).
    pub tenants: TenantDirectory,
    pub outbox: Outbox,
    pub jobs: JobQueue,
    pub secret: SecretKey,
    /// Số đã xác thực của tài khoản (bước 37); thiếu `compliance` thì không gắn hồ sơ theo số.
    pub accounts: Option<Arc<dyn autoxide_compliance::api::AccountVerification>>,
    pub custom_fields: CustomFields,
    /// Sổ cái (nghĩa vụ điểm); chưa cài thì không ghi bút toán.
    pub ledger: Option<Arc<dyn autoxide_ledger::api::Ledger>>,
    /// Cấp voucher tặng; chưa cài thì không tặng voucher.
    pub promotions: Option<Arc<dyn autoxide_promotions::api::Promotions>>,
    /// Sổ đồng ý (tin quảng cáo); chưa cài thì không nhắc giỏ.
    pub consents: Option<Arc<dyn autoxide_compliance::api::ConsentLedger>>,
    /// Gửi tin (nhắc giỏ); chưa cài thì không gửi.
    pub notifier: Option<Arc<dyn autoxide_notifications::api::Notifier>>,
    pub config: crate::config::CustomersConfig,
    /// Giá công khai, biến thể → sản phẩm (báo yêu thích); thiếu thì không báo giảm giá.
    pub catalog: Option<Arc<dyn autoxide_catalog::api::Catalog>>,
    /// Tồn bán được (báo yêu thích có hàng lại); thiếu thì không có loại báo này.
    pub inventory: Option<Arc<dyn autoxide_inventory::api::Inventory>>,
    /// Khung giờ gửi quảng cáo (`notifications.send_windows`); thiếu thì 07:00–22:00.
    pub rules: Option<Arc<dyn autoxide_compliance::api::ComplianceRules>>,
    /// Tính năng theo khách (thẻ quà tặng, số dư).
    pub entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
}

impl CustomersService {
    /// Khoá liên hệ của số `phone` trong khách `tenant` — cùng hàm `orders` dùng cho `buyer_key`.
    pub(crate) async fn phone_key(
        &self,
        tenant: TenantId,
        phone: &PhoneNumber,
    ) -> Result<String, Error> {
        self.secret.phone_key(tenant, phone).await
    }
}

/// Giờ hiện tại, cắt tới micro giây (Postgres lưu tới micro giây; `If-Match` so đúng từng số).
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

// Che số điện thoại / email cho nhân viên: hàm che chung của kernel (`+84•••412`, `n•••@gmail.com`).
pub(crate) use autoxide_kernel::privacy::{mask_email, mask_phone};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn che_so_dien_thoai_va_email() {
        assert_eq!(mask_phone("+84912345412"), "+84•••412");
        assert_eq!(mask_phone("+6591234412"), "+65•••412");
        assert_eq!(mask_email("nam.nguyen@gmail.com"), "n•••@gmail.com");
        assert_eq!(mask_email("bad"), "•••");
    }
}
