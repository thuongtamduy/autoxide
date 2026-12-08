//! Mọi lý do `newsletter` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở đây;
//! mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Lịch dọn theo hạn (một job mỗi database, cả khi module tắt): quét bảng của mọi khách trên database, rồi mở khách
/// của từng dòng để xoá đăng ký chưa xác nhận quá hạn kèm event ở đúng khách đó.
pub(crate) const CLEANUP: CrossTenant = CrossTenant::new(
    "newsletter.cleanup",
    "The retention schedule (one job per database, also while the module is turned off) sweeps the newsletter \
     tables of every tenant: it finds the tenants that have subscribers, deletes each tenant's expired unconfirmed \
     subscriptions in that tenant, and deletes expired tokens and nonces.",
);

/// Lịch ghi sổ đồng ý phần còn sót: quét đăng ký của mọi khách trên database chưa ghi sổ.
pub(crate) const CONSENT_BACKFILL: CrossTenant = CrossTenant::new(
    "newsletter.consent_backfill",
    "The hourly consent backfill (one job per database) finds the subscriptions of every tenant that the consent \
     ledger does not know yet, records each one in the ledger under the subscription's own tenant and marks it \
     recorded.",
);

/// Token trong link của thư (xác nhận đăng ký, huỷ một chạm, trang lựa chọn) mang khách của nó.
pub(crate) const LINK_TOKEN: CrossTenant = CrossTenant::new(
    "newsletter.link_token",
    "A token in an emailed link (confirm a subscription, one-click unsubscribe, the preferences page) names its \
     tenant: when the request does not name the tenant, the tenant written in the token is opened (a token without \
     one belongs to the platform tenant), and the token is then looked up in that tenant only.",
);

/// Mọi lý do của module, khai trong `Manifest::cross_tenant`.
pub(crate) const ALL: [CrossTenant; 3] = [CLEANUP, CONSENT_BACKFILL, LINK_TOKEN];
