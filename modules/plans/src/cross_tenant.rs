//! Mọi lý do `plans` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong `Manifest::cross_tenant`
//! để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở đây; mỗi khoá cũng nằm trong
//! `xtask/cross-tenant-baseline.txt`.
//!
//! Vì sao module này xuyên khách: `plans` là sổ thuê bao của nhà vận hành. Bảng `plans_*` nằm ở database điều khiển, mỗi
//! dòng mang khách nó thuộc về; event về thay đổi ghi dưới khách nền tảng.

use autoxide_kernel::db::AllTenants;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantId};

use crate::service::PlansService;

impl PlansService {
    /// Handle đọc / ghi bảng `plans_*` có `tenant_id` (và bảng global cùng transaction) trên database điều khiển, mọi
    /// khách — không tự lọc khách: câu nào chỉ về một khách tự lọc `tenant_id = key(tenant)`. Dùng cho quét nhiều khách
    /// và cho transaction ghi event (outbox dưới khách nền tảng — chốt lúc chạy chặn trên `ControlPlane::tenant`); việc
    /// khác của một khách đi qua `self.control.tenant(..)`. `reason`: một lý do khai ở file này (số đo
    /// `kernel_cross_tenant_access_total{module="plans"}`).
    pub(crate) fn every(&self, reason: &CrossTenant) -> Result<AllTenants<'_>, Error> {
        self.control.sweep_all_tenants(reason)
    }

    /// Khách nền tảng (nhà vận hành): event của module ghi dưới khách này.
    pub(crate) fn platform(&self) -> Result<TenantContext, Error> {
        self.directory.platform_tenant(&PLATFORM)
    }

    /// Ngữ cảnh của khách `tenant` (khác khách được trao), vì lý do `reason`; không có: `tenant_not_found`.
    pub(crate) async fn open(
        &self,
        tenant: TenantId,
        reason: &CrossTenant,
    ) -> Result<TenantContext, Error> {
        self.directory.open_other_tenant(tenant, reason).await
    }
}

/// Khách nền tảng (nhà vận hành): event của module, bên bán trên hoá đơn thuê bao, mail của đăng ký công khai.
pub(crate) const PLATFORM: CrossTenant = CrossTenant::new(
    "plans.platform",
    "The platform tenant (the operator): the events of `plans` are recorded under it, it is the seller on \
     subscription invoices and collects (or cancels) their payments through the ledger, and the mail of the public \
     sign-up is sent from it.",
);

/// Nhân sự nền tảng xem và đổi thuê bao, ghi đè, quyền dùng của bất kỳ khách nào.
pub(crate) const STAFF_SUBSCRIPTIONS: CrossTenant = CrossTenant::new(
    "plans.staff_subscriptions",
    "Platform staff (holding the `plans.subscriptions.*` operator permissions) list the subscriptions and overrides \
     of every tenant, assign a plan to a tenant, set or remove a tenant's override and see a tenant's entitlements.",
);

/// Nhân sự nền tảng xem, ghi nhận đã thu và huỷ kỳ thanh toán của bất kỳ khách nào.
pub(crate) const STAFF_BILLING: CrossTenant = CrossTenant::new(
    "plans.staff_billing",
    "Platform staff read, mark paid (reconciled by hand) and void the billing period of any tenant.",
);

/// Gói đang có bao nhiêu khách dùng (danh sách / xem gói, đổi gói đã có người dùng).
pub(crate) const PLAN_USAGE: CrossTenant = CrossTenant::new(
    "plans.plan_usage",
    "Platform staff see how many tenants use each plan, and changing a plan checks whether any tenant uses it.",
);

/// Danh sách khách của kernel (nhân sự nền tảng) lọc và mở rộng theo thuê bao, lượng dùng.
pub(crate) const TENANT_LIST: CrossTenant = CrossTenant::new(
    "plans.tenant_list",
    "The kernel's tenant list for platform staff filters tenants by subscription status or by a limit used past \
     80%, and expands each tenant with its subscription and usage.",
);

/// Thay đổi thuê bao của một khách ghi cùng transaction với event (event ghi dưới khách nền tảng).
pub(crate) const SUBSCRIPTION_CHANGE: CrossTenant = CrossTenant::new(
    "plans.subscription_change",
    "A change to one tenant's subscription (the tenant changing, cancelling or resuming it or setting its billing \
     profile; platform staff cancelling it) writes its rows and the event in one control-plane transaction; the \
     event is recorded under the platform tenant, so the transaction is not limited to the tenant (every statement \
     filters by it).",
);

/// Thông báo của cửa hàng ứng dụng nêu giao dịch, không nêu khách: tìm khách đã gắn với chuỗi giao dịch.
pub(crate) const STORE_PURCHASES: CrossTenant = CrossTenant::new(
    "plans.store_purchases",
    "An app store purchase (proof sent by a tenant, or a notification of the store that names only the \
     transaction) is applied in one control-plane transaction that finds the tenant bound to the purchase and \
     records the event under the platform tenant.",
);

/// Khoản thu của nền tảng qua `ledger` nêu kỳ thanh toán của một khách: đánh dấu kỳ đã trả hay đưa vào đối soát.
pub(crate) const PAYMENTS: CrossTenant = CrossTenant::new(
    "plans.payments",
    "A payment the platform collected through the ledger names a billing period of a tenant: it marks that period \
     paid, or, when the period is no longer open, records the payment for reconciliation.",
);

/// Lịch vòng đời chuyển thuê bao tới hạn của mọi khách (dùng thử hết, quá hạn, tạm khoá, xoá).
pub(crate) const LIFECYCLE: CrossTenant = CrossTenant::new(
    "plans.lifecycle",
    "The lifecycle schedule finds the subscriptions of every tenant that are due (trial over, payment overdue, \
     suspended, cancelled, past retention) and moves each one to its next state.",
);

/// Lịch gia hạn lập kỳ thanh toán sắp tới cho thuê bao của mọi khách.
pub(crate) const RENEWALS: CrossTenant = CrossTenant::new(
    "plans.renewals",
    "The renewal schedule opens the next billing period of every tenant's paid subscription that ends soon.",
);

/// Lịch nhắc thanh toán gửi mail tới email thanh toán của mọi khách có kỳ còn mở.
pub(crate) const REMINDERS: CrossTenant = CrossTenant::new(
    "plans.reminders",
    "The reminder schedule finds the open billing periods of every tenant that are due for a reminder, then mails \
     the billing email of each tenant from that tenant.",
);

/// Job lập hoá đơn cho một kỳ thanh toán (của bất kỳ khách nào), lấy tên khách làm người mua.
pub(crate) const INVOICING: CrossTenant = CrossTenant::new(
    "plans.invoicing",
    "The invoicing job issues the invoice of a billing period of any tenant, reading the period and the tenant's \
     name as the buyer.",
);

/// Lịch trả các chỗ giữ hạn mức đã quá hạn của mọi khách.
pub(crate) const EXPIRE_HOLDS: CrossTenant = CrossTenant::new(
    "plans.expire_holds",
    "The hold schedule releases the limit holds of every tenant that expired without being confirmed.",
);

/// Lịch đối soát đếm lại lượng dùng thật ở database của từng khách có thuê bao, rồi báo khách gần chạm hạn mức.
pub(crate) const RECONCILE_USAGE: CrossTenant = CrossTenant::new(
    "plans.reconcile_usage",
    "The daily usage schedule counts the real usage in the database of every tenant with a subscription, corrects \
     the usage counters, then notifies the tenants that used 80% of a limit.",
);

/// Lượt cấp phát khách mới (job của nhà vận hành) mở khách vừa tạo để mời quản trị viên.
pub(crate) const PROVISIONING: CrossTenant = CrossTenant::new(
    "plans.provisioning",
    "A provisioning run creates a tenant and then opens it to invite its first administrator.",
);

/// Khách sandbox dùng quyền dùng của khách gốc: đọc sổ khách để biết khách gốc.
pub(crate) const SANDBOX_ENTITLEMENTS: CrossTenant = CrossTenant::new(
    "plans.sandbox_entitlements",
    "A sandbox tenant has the entitlements of the tenant it belongs to: computing entitlements opens the tenant \
     in the registry to find that owner.",
);

pub(crate) fn all() -> [CrossTenant; 16] {
    [
        PLATFORM,
        STAFF_SUBSCRIPTIONS,
        STAFF_BILLING,
        PLAN_USAGE,
        TENANT_LIST,
        SUBSCRIPTION_CHANGE,
        STORE_PURCHASES,
        PAYMENTS,
        LIFECYCLE,
        RENEWALS,
        REMINDERS,
        INVOICING,
        EXPIRE_HOLDS,
        RECONCILE_USAGE,
        PROVISIONING,
        SANDBOX_ENTITLEMENTS,
    ]
}
