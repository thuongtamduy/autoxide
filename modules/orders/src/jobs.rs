//! Job và lịch định kỳ của `orders`. Lịch chạy trên cả database (mọi khách): mỗi lượt một lô tìm bằng
//! `JobContext::sweep_all_tenants`, mỗi bản ghi mở ngữ cảnh khách bằng `TenantDirectory::open_other_tenant` (cùng lý
//! do, khai trong manifest) rồi gọi service.

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantId};

use crate::service::OrdersService;

/// Đánh dấu giỏ bỏ dở và phát `orders.cart_abandoned` (mỗi 10 phút).
pub(crate) const MARK_ABANDONED_CARTS: &str = "orders.mark_abandoned_carts";
/// Xoá giỏ quá hạn (mỗi ngày).
pub(crate) const PURGE_CARTS: &str = "orders.purge_carts";

/// Huỷ đơn quá hạn thanh toán (mỗi phút).
pub(crate) const EXPIRE_UNPAID: &str = "orders.expire_unpaid";
/// Trả chỗ của lượt đặt treo (mỗi phút).
pub(crate) const RECOVER_CHECKOUTS: &str = "orders.recover_checkouts";

/// Hoàn tất đơn đã giao quá hạn đổi trả (mỗi giờ).
pub(crate) const COMPLETE_DELIVERED: &str = "orders.complete_delivered";
/// Huỷ đơn cửa hàng không nhận kịp (mỗi 10 phút).
pub(crate) const EXPIRE_UNACCEPTED: &str = "orders.expire_unaccepted";

/// Nhắc / hết hạn giữ hàng chờ nhận tại cửa hàng (mỗi giờ).
pub(crate) const EXPIRE_PICKUPS: &str = "orders.expire_pickups";

/// Đánh dấu bảo hành hết hạn (mỗi ngày).
pub(crate) const EXPIRE_WARRANTIES: &str = "orders.expire_warranties";

/// Quá hạn trả phần còn lại của đơn trả trước một phần (mỗi giờ).
pub(crate) const EXPIRE_PREORDER_BALANCES: &str = "orders.expire_preorder_balances";

/// Gửi lại lượt hoàn `pending` đứng yên (mỗi 5 phút).
pub(crate) const RESEND_REFUNDS: &str = "orders.resend_refunds";

/// Số bản ghi một lượt của job định kỳ.
pub(crate) const BATCH: u64 = 100;

// Lý do xuyên khách của các lịch: lịch chạy một lần cho cả database (không có khách), còn việc tới hạn (theo giờ) nằm rải
// ở mọi khách trên database đó — tìm bằng một lượt quét mọi khách, rồi xử lý từng bản ghi trong ngữ cảnh của đúng khách.
pub(crate) const SWEEP_ABANDONED: CrossTenant = CrossTenant::new(
    "orders.mark_abandoned_carts",
    "Mark the idle carts of signed-in buyers of every tenant as abandoned.",
);
const SWEEP_PURGE_CARTS: CrossTenant = CrossTenant::new(
    "orders.purge_carts",
    "Delete the expired carts of every tenant, also while the module is turned off (they may hold personal data).",
);
pub(crate) const SWEEP_UNPAID: CrossTenant = CrossTenant::new(
    "orders.expire_unpaid",
    "Cancel the orders of every tenant not paid by their payment deadline.",
);
pub(crate) const SWEEP_CHECKOUTS: CrossTenant = CrossTenant::new(
    "orders.recover_checkouts",
    "Release the stock and promotion holds of checkouts of every tenant that got stuck midway.",
);
pub(crate) const SWEEP_DELIVERED: CrossTenant = CrossTenant::new(
    "orders.complete_delivered",
    "Complete the delivered orders of every tenant once their return window has passed.",
);
pub(crate) const SWEEP_UNACCEPTED: CrossTenant = CrossTenant::new(
    "orders.expire_unaccepted",
    "Cancel the orders of every tenant that the shop did not accept in time.",
);
pub(crate) const SWEEP_PICKUPS: CrossTenant = CrossTenant::new(
    "orders.expire_pickups",
    "Remind about and expire the in-store pickups of every tenant past their hold time.",
);
const SWEEP_WARRANTIES: CrossTenant = CrossTenant::new(
    "orders.expire_warranties",
    "Mark the warranties of every tenant past their end date as expired.",
);
pub(crate) const SWEEP_BALANCES: CrossTenant = CrossTenant::new(
    "orders.expire_preorder_balances",
    "Handle the pre-orders of every tenant whose remaining balance was not paid in time.",
);
pub(crate) const SWEEP_REFUNDS: CrossTenant = CrossTenant::new(
    "orders.resend_refunds",
    "Send again the refunds of every tenant that stalled before the payment partner took them.",
);

/// Lý do xuyên khách của các lịch (khai trong `Manifest::cross_tenant`).
pub(crate) const CROSS_TENANT: [CrossTenant; 10] = [
    SWEEP_ABANDONED,
    SWEEP_PURGE_CARTS,
    SWEEP_UNPAID,
    SWEEP_CHECKOUTS,
    SWEEP_DELIVERED,
    SWEEP_UNACCEPTED,
    SWEEP_PICKUPS,
    SWEEP_WARRANTIES,
    SWEEP_BALANCES,
    SWEEP_REFUNDS,
];

impl OrdersService {
    /// Ngữ cảnh của khách sở hữu bản ghi `tenant` mà lịch vừa quét được (`reason`: lý do của lượt quét đó).
    pub(crate) async fn open_swept(
        &self,
        tenant: TenantKey,
        reason: &CrossTenant,
    ) -> Result<TenantContext, Error> {
        self.tenants.open_other_tenant(TenantId::from_uuid(tenant.as_uuid()), reason).await
    }
}

pub(crate) fn registrations(service: &Arc<OrdersService>) -> Vec<JobRegistration> {
    vec![
        JobRegistration::new(MARK_ABANDONED_CARTS, Arc::new(MarkAbandoned(service.clone()))),
        JobRegistration::new(PURGE_CARTS, Arc::new(Purge(service.clone()))),
        JobRegistration::new(EXPIRE_UNPAID, Arc::new(ExpireUnpaid(service.clone()))),
        JobRegistration::new(RECOVER_CHECKOUTS, Arc::new(Recover(service.clone()))),
        JobRegistration::new(COMPLETE_DELIVERED, Arc::new(Complete(service.clone()))),
        JobRegistration::new(EXPIRE_UNACCEPTED, Arc::new(Unaccepted(service.clone()))),
        JobRegistration::new(EXPIRE_PICKUPS, Arc::new(Pickups(service.clone()))),
        JobRegistration::new(EXPIRE_WARRANTIES, Arc::new(Warranties(service.clone()))),
        JobRegistration::new(EXPIRE_PREORDER_BALANCES, Arc::new(Balances(service.clone()))),
        JobRegistration::new(RESEND_REFUNDS, Arc::new(ResendRefunds(service.clone()))),
    ]
    .into_iter()
    .chain(crate::reviews::registrations(service))
    .collect()
}

pub(crate) fn schedules() -> Vec<Schedule> {
    vec![
        Schedule::new(MARK_ABANDONED_CARTS, MARK_ABANDONED_CARTS, Duration::from_secs(600)),
        Schedule::new(PURGE_CARTS, PURGE_CARTS, Duration::from_secs(86_400)),
        Schedule::new(EXPIRE_UNPAID, EXPIRE_UNPAID, Duration::from_secs(60)),
        Schedule::new(RECOVER_CHECKOUTS, RECOVER_CHECKOUTS, Duration::from_secs(60)),
        Schedule::new(COMPLETE_DELIVERED, COMPLETE_DELIVERED, Duration::from_secs(3600)),
        Schedule::new(EXPIRE_UNACCEPTED, EXPIRE_UNACCEPTED, Duration::from_secs(600)),
        Schedule::new(EXPIRE_PICKUPS, EXPIRE_PICKUPS, Duration::from_secs(3600)),
        Schedule::new(EXPIRE_WARRANTIES, EXPIRE_WARRANTIES, Duration::from_secs(86_400)),
        Schedule::new(
            EXPIRE_PREORDER_BALANCES,
            EXPIRE_PREORDER_BALANCES,
            Duration::from_secs(3600),
        ),
        Schedule::new(RESEND_REFUNDS, RESEND_REFUNDS, Duration::from_secs(300)),
    ]
}

struct MarkAbandoned(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for MarkAbandoned {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.mark_abandoned(&job.sweep_all_tenants(&SWEEP_ABANDONED)?).await.map(|_| ())
    }
}

struct Purge(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Purge {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.purge_carts(&job.sweep_all_tenants(&SWEEP_PURGE_CARTS)?).await.map(|_| ())
    }
}

/// Job xoá giỏ quá hạn khi module đang tắt (chế độ nghỉ, bước 70 P9; `DormantContext::retention_job`): cùng việc với
/// lúc bật, không cần service.
pub(crate) struct DormantPurge;

#[autoxide_kernel::async_trait]
impl JobHandler for DormantPurge {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        crate::abandoned::purge_carts(&job.sweep_all_tenants(&SWEEP_PURGE_CARTS)?).await.map(|_| ())
    }
}

struct ExpireUnpaid(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ExpireUnpaid {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.expire_unpaid(&job.sweep_all_tenants(&SWEEP_UNPAID)?).await.map(|_| ())
    }
}

struct Recover(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Recover {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.recover_checkouts(&job.sweep_all_tenants(&SWEEP_CHECKOUTS)?).await.map(|_| ())
    }
}

struct Complete(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Complete {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.complete_delivered(&job.sweep_all_tenants(&SWEEP_DELIVERED)?).await.map(|_| ())
    }
}

struct Unaccepted(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Unaccepted {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.expire_unaccepted(&job.sweep_all_tenants(&SWEEP_UNACCEPTED)?).await.map(|_| ())
    }
}

struct Pickups(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Pickups {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.expire_pickups(&job.sweep_all_tenants(&SWEEP_PICKUPS)?).await.map(|_| ())
    }
}

struct Warranties(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Warranties {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.expire_warranties(&job.sweep_all_tenants(&SWEEP_WARRANTIES)?).await.map(|_| ())
    }
}

struct Balances(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Balances {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.expire_preorder_balances(&job.sweep_all_tenants(&SWEEP_BALANCES)?).await.map(|_| ())
    }
}

struct ResendRefunds(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ResendRefunds {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.resend_refunds(&job.sweep_all_tenants(&SWEEP_REFUNDS)?).await.map(|_| ())
    }
}
