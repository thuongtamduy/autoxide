//! Giỏ bỏ dở (B-b9): người mua đã biết (đăng nhập) để giỏ không đổi quá
//! `AUTOXIDE_ORDERS_ABANDONED_AFTER_MINUTES` → giỏ `abandoned` và event `orders.cart_abandoned`
//! đúng một lần (bước 47 gửi nhắc). Sửa giỏ thì giỏ `active` lại. Nhân viên xem danh sách bằng
//! `GET /carts?status=abandoned`. Giỏ quá `AUTOXIDE_ORDERS_CART_TTL_DAYS` bị xoá.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AllTenants, Col, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Duration;
use serde_json::json;
use uuid::Uuid;

use crate::carts::{ABANDONED, ACTIVE};
use crate::entity::cart::Model as Cart;
use crate::entity::cart_line::Model as CartLine;
use crate::events::{CartAbandoned, CartLineSummary, CartSnapshot};
use crate::jobs::BATCH;
use crate::permissions::READ;
use crate::service::OrdersService;

impl OrdersService {
    /// Một lô giỏ bỏ dở trong `database` (mọi khách); trả số giỏ đã đánh dấu.
    pub(crate) async fn mark_abandoned(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        let before =
            crate::service::now() - Duration::from_mins(self.config.abandoned_after_minutes);
        // tenant-scope: job quét giỏ bỏ dở của mọi khách; xử lý từng giỏ theo `tenant_id` của nó.
        let read = database.read();
        let due = read
            .find::<Cart>()
            .filter(Cart::STATUS.eq(ACTIVE.to_owned()))
            .filter(Cart::BUYER_USER_ID.is_not_null())
            .filter(Cart::UPDATED_AT.lt(before))
            .filter(Cart::ID.in_sub(read.sub(CartLine::CART_ID)))
            .order_asc(Cart::UPDATED_AT)
            .limit(BATCH)
            .all()
            .await?;
        let mut marked = 0;
        for row in due {
            let tenant =
                self.databases.tenant(TenantId::from_uuid(row.tenant_id.as_uuid())).await?;
            if self.mark_one_abandoned(&tenant, &row).await? {
                marked += 1;
            }
        }
        Ok(marked)
    }

    async fn mark_one_abandoned(&self, tenant: &TenantContext, row: &Cart) -> Result<bool, Error> {
        let db = tenant.db();
        let lines = db.read().find::<CartLine>().filter(CartLine::CART_ID.eq(row.id)).all().await?;
        let summary: Vec<_> = lines
            .iter()
            .map(|line| CartLineSummary { variant_id: line.variant_id, quantity: line.quantity })
            .collect();
        let event = CartAbandoned(Change::created(CartSnapshot {
            cart_id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            org_id: row.org_id,
            buyer_user_id: row.buyer_user_id,
            currency: row.currency.clone(),
            lines: summary,
            updated_at: row.updated_at,
        }));
        let outbox = &self.outbox;
        let (id, updated_at, event) = (row.id, row.updated_at, &event);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            // Chỉ khi giỏ chưa đổi từ lúc đọc (người mua sửa giỏ thì thôi).
            let changed = transaction
                .update::<Cart>()
                .set(Cart::STATUS, ABANDONED.to_owned())
                .set(Cart::ABANDONED_NOTIFIED_AT, Some(crate::service::now()))
                .filter(Cart::ID.eq(id))
                .filter(Cart::STATUS.eq(ACTIVE.to_owned()))
                .filter(Cart::UPDATED_AT.eq(updated_at))
                .exec()
                .await?;
            if changed == 0 {
                return Ok(false);
            }
            outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    Some(format!("orders.cart:{id}")),
                    event,
                )
                .await?;
            transaction.commit().await?;
            Ok(true)
        })
        .await
    }

    /// Xoá một lô giỏ quá hạn trong `database` (mọi khách); trả số giỏ đã xoá.
    pub(crate) async fn purge_carts(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        purge_carts(database).await
    }

    /// Một trang giỏ theo trạng thái trong phạm vi `orders.read` của nhân viên, mới trước.
    pub(crate) async fn list_carts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        status: &str,
        org: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Cart>, Error> {
        let scope = principal.scope(&READ, Cart::ORG_ID, None::<Col<Cart, Uuid>>)?;
        let read = tenant.db().read();
        // Phạm vi quyền VÀ trạng thái VÀ nút (mỗi điều kiện một `filter`).
        let mut select =
            read.find::<Cart>().filter(scope).filter(Cart::STATUS.eq(status.to_owned()));
        if let Some(org) = org {
            select = select.filter(Cart::ORG_ID.eq(org));
        }
        select.page(Cart::ID, page).await
    }
}

/// Xoá một lô giỏ quá hạn trong `database` (mọi khách); trả số giỏ đã xoá. Dùng chung cho module bật (service) và
/// tắt (`jobs::DormantPurge`): giỏ của một người không được giữ quá hạn chỉ vì module tắt.
pub(crate) async fn purge_carts(database: &AllTenants<'_>) -> Result<u64, Error> {
    // tenant-scope: job xoá giỏ quá hạn của mọi khách; mỗi giỏ xoá theo đúng `tenant_id` của nó.
    let due: Vec<(TenantKey, Uuid)> = database
        .read()
        .find::<Cart>()
        .filter(Cart::EXPIRES_AT.lt(crate::service::now()))
        .select((Cart::TENANT_ID, Cart::ID))
        .limit(BATCH * 5)
        .all()
        .await?;
    let mut purged = 0;
    for (tenant_id, id) in due {
        let transaction = database.begin_write().await?;
        transaction
            .delete::<CartLine>()
            .filter(CartLine::TENANT_ID.eq(tenant_id))
            .filter(CartLine::CART_ID.eq(id))
            .exec()
            .await?;
        purged += transaction
            .delete::<Cart>()
            .filter(Cart::TENANT_ID.eq(tenant_id))
            .filter(Cart::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await?;
    }
    Ok(purged)
}
