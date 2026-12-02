//! Xác nhận / trả chỗ giữ sau khi đơn đã tồn tại đi qua event của chính `orders` (đặc tả 45 "quy ước
//! một cách làm"): `inventory` tự nghe `orders.order_confirmed` / `orders.order_cancelled`;
//! `promotions` không nghe `orders` nên `orders` tự nghe event của mình rồi gọi
//! `Promotions::confirm` / `release` — cả hai chịu được gọi lại. Lượt đặt treo ở `reserving` quá
//! `AUTOXIDE_ORDERS_CHECKOUT_STUCK_MINUTES` (máy chết giữa giữ chỗ và tạo đơn) được job
//! `orders.recover_checkouts` trả chỗ.

use autoxide_kernel::time::Duration;
use std::sync::Arc;

use autoxide_inventory::api::ReleaseReason;
use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::tenancy::TenantId;
use uuid::Uuid;

use crate::api::events as names;
use crate::checkout::{Holds, RESERVING};
use crate::entity::checkout::Model as Checkout;
use crate::jobs::BATCH;
use crate::service::OrdersService;

pub(crate) fn subscriptions(service: &Arc<OrdersService>) -> Vec<Subscription> {
    let listener = Arc::new(OwnEvents(service.clone()));
    vec![
        Subscription::new(names::ORDER_CONFIRMED, listener.clone()),
        Subscription::new(names::ORDER_CANCELLED, listener),
    ]
}

struct OwnEvents(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl EventHandler for OwnEvents {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(promotions) = &self.0.sources.promotions else { return Ok(()) };
        let Some(order) =
            event.payload["after"]["order_id"].as_str().and_then(|id| id.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        let outcome = match event.name.as_str() {
            names::ORDER_CONFIRMED => promotions.confirm(&event.tenant, order).await.map(|_| ()),
            names::ORDER_CANCELLED => promotions.release(&event.tenant, order).await.map(|_| ()),
            _ => Ok(()),
        };
        match outcome {
            // Đơn không có lượt khuyến mại nào được giữ, hay lỗi nghiệp vụ: giao lại không chữa được.
            Err(error) if error.kind().status() < 500 => {
                tracing::debug!(order_id = %order, code = error.code(), "promotion hold not changed");
                Ok(())
            }
            other => other,
        }
    }
}

impl OrdersService {
    /// Một lô lượt đặt treo ở `reserving` trong `database` (mọi khách): trả chỗ, đánh dấu `failed`.
    pub(crate) async fn recover_checkouts(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        let before =
            crate::service::now() - Duration::from_mins(self.config.checkout_stuck_minutes);
        // tenant-scope: job trả chỗ của lượt đặt treo của mọi khách; mỗi lượt xử lý qua khách của nó.
        let stuck: Vec<(TenantKey, Uuid)> = database
            .read()
            .find::<Checkout>()
            .filter(Checkout::STATE.eq(RESERVING.to_owned()))
            .filter(Checkout::CREATED_AT.lt(before))
            .select((Checkout::TENANT_ID, Checkout::ID))
            .order_asc(Checkout::CREATED_AT)
            .limit(BATCH)
            .all()
            .await?;
        let mut recovered = 0;
        for (tenant_id, id) in stuck {
            let tenant = self.databases.tenant(TenantId::from_uuid(tenant_id.as_uuid())).await?;
            // Không biết đã giữ tới đâu: trả cả hai (trả khi chưa giữ là không làm gì).
            let holds = Holds { inventory: true, promotions: true, tenders: self.all_tenders() };
            self.release_holds(&tenant, id, &holds, ReleaseReason::CheckoutAborted).await;
            self.fail_checkout(&tenant, id, "orders.checkout_stuck").await?;
            recovered += 1;
        }
        Ok(recovered)
    }
}
