//! Lịch sử mua dựng từ event của `orders` (bước 47 mục 1): bảng `customers_order_facts` chép tóm tắt
//! đơn (không đọc bảng của `orders`), tổng chi và số đơn trên hồ sơ.
//!
//! - Tổng chi = Σ `goods_paid` của đơn `completed` − hoàn tiền.
//! - Số đơn = đơn đã đặt chưa bị huỷ.
//!
//! Event nhận lại không cộng hai lần: dòng của đơn chèn kiểu "trùng thì bỏ qua", trạng thái đổi bằng
//! câu cập nhật có điều kiện (đếm số dòng bị đổi), khoản hoàn khoá theo `refund_id`.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::db::{Bounds, Cond, Expr, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_orders::api::events as orders;
use serde_json::Value;
use uuid::Uuid;

use crate::entity::{order_fact, profile, refund_fact};
use crate::service::{CustomersService, now};

const COMPLETED: &str = "completed";
const CANCELLED: &str = "cancelled";

/// Bên nghe `orders.order_placed`, `orders.order_status_changed`, `orders.refund_completed`.
pub(crate) struct OrderEvents(pub Arc<CustomersService>);

#[autoxide_kernel::async_trait]
impl EventHandler for OrderEvents {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let after = &event.payload["after"];
        match event.name.as_str() {
            orders::ORDER_PLACED => {
                self.0.order_seen(&event.tenant, after).await?;
            }
            orders::ORDER_STATUS_CHANGED => {
                self.0.order_status(&event.tenant, after).await?;
            }
            orders::REFUND_COMPLETED => {
                self.0.order_refunded(&event.tenant, after).await?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// Tóm tắt đơn đọc từ thân event.
struct OrderInfo {
    order_id: Uuid,
    org_id: Uuid,
    number: String,
    channel: String,
    status: String,
    buyer_user_id: Option<Uuid>,
    buyer_key: Option<String>,
    goods_paid: Money,
    placed_at: Timestamp,
}

fn uuid_of(value: &Value) -> Option<Uuid> {
    value.as_str().and_then(|text| text.parse().ok())
}

fn read(after: &Value) -> Result<Option<OrderInfo>, Error> {
    let (Some(order_id), Some(org_id)) = (uuid_of(&after["order_id"]), uuid_of(&after["org_id"]))
    else {
        return Ok(None);
    };
    let Some(goods_paid) = after.get("goods_paid").filter(|value| !value.is_null()) else {
        // Event của bản `orders` cũ (chưa có `goods_paid`): không đủ để tính tổng chi.
        return Ok(None);
    };
    let goods_paid: Money = serde_json::from_value(goods_paid.clone()).map_err(Error::internal)?;
    let placed_at = after["placed_at"]
        .as_str()
        .and_then(|text| text.parse::<Timestamp>().ok())
        .unwrap_or_else(now);
    Ok(Some(OrderInfo {
        order_id,
        org_id,
        number: after["number"].as_str().unwrap_or_default().to_owned(),
        channel: after["channel"].as_str().unwrap_or("web").to_owned(),
        status: after["status"].as_str().unwrap_or("pending_payment").to_owned(),
        buyer_user_id: uuid_of(&after["buyer_user_id"]),
        buyer_key: after["buyer_key"].as_str().map(str::to_owned),
        goods_paid,
        placed_at,
    }))
}

impl CustomersService {
    /// Hồ sơ của người mua của đơn (tạo khi chưa có); đơn không có tài khoản lẫn số → `None`.
    async fn buyer_profile(
        &self,
        tenant: &TenantContext,
        order: &OrderInfo,
    ) -> Result<Option<profile::Model>, Error> {
        let org = OrgId::from_uuid(order.org_id);
        if let Some(user_id) = order.buyer_user_id {
            return Ok(Some(self.profile_for_user(tenant, user_id, org, Actor::system()).await?));
        }
        if let Some(key) = &order.buyer_key {
            return Ok(Some(self.profile_for_phone_key(tenant, key, org).await?));
        }
        Ok(None)
    }

    /// Ghi dòng lịch sử của đơn (lần đầu thấy đơn: cộng số đơn). Trả dòng hiện có và việc dòng vừa được tạo.
    async fn ensure_fact(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        profile_id: Uuid,
        order: &OrderInfo,
    ) -> Result<(order_fact::Model, bool), Error> {
        let at = now();
        let inserted = connection
            .insert(order_fact::Model {
                tenant_id: TenantKey::new(tenant.id()),
                order_id: order.order_id,
                profile_id,
                org_id: order.org_id,
                number: order.number.clone(),
                channel: order.channel.clone(),
                status: order.status.clone(),
                currency: order.goods_paid.currency().code().to_owned(),
                net_minor: order.goods_paid.minor(),
                refunded_minor: 0,
                placed_at: order.placed_at,
                completed_at: (order.status == COMPLETED).then_some(at),
                updated_at: at,
            })
            .on_conflict_do_nothing([
                order_fact::Model::TENANT_ID.key(),
                order_fact::Model::ORDER_ID.key(),
            ])
            .exec()
            .await?;
        if inserted == 1 && order.status != CANCELLED {
            connection
                .update::<profile::Model>()
                .adjust(profile::Model::ORDERS_COUNT, 1, Bounds::NON_NEGATIVE)
                .filter(profile::Model::ID.eq(profile_id))
                .exec()
                .await?;
            // `first_order_at = COALESCE(first_order_at, :placed_at)`: chỉ đặt lần đầu.
            connection
                .update::<profile::Model>()
                .set_expr(
                    profile::Model::FIRST_ORDER_AT,
                    Expr::coalesce(
                        profile::Model::FIRST_ORDER_AT,
                        Expr::value(Some(order.placed_at)),
                    ),
                )
                .set(profile::Model::LAST_ORDER_AT, Some(order.placed_at))
                .set(profile::Model::UPDATED_AT, at)
                .filter(profile::Model::ID.eq(profile_id))
                .filter(
                    Cond::any()
                        .with(profile::Model::LAST_ORDER_AT.is_null())
                        .with(profile::Model::LAST_ORDER_AT.lt(Some(order.placed_at))),
                )
                .exec()
                .await?;
            self.schedule_evaluation(connection, tenant, profile_id).await?;
        }
        let fact = connection
            .find::<order_fact::Model>()
            .filter(order_fact::Model::ORDER_ID.eq(order.order_id))
            .one()
            .await?
            .ok_or_else(|| Error::internal("customer order fact vanished"))?;
        Ok((fact, inserted == 1))
    }

    async fn order_seen(&self, tenant: &TenantContext, after: &Value) -> Result<(), Error> {
        let Some(order) = read(after)? else { return Ok(()) };
        let Some(profile) = self.buyer_profile(tenant, &order).await? else { return Ok(()) };
        let transaction = tenant.db().begin_write().await?;
        self.ensure_fact(&transaction, tenant, profile.id, &order).await?;
        transaction.commit().await?;
        // Người mua đã đặt đơn: thôi nhắc giỏ bỏ dở.
        if let Some(user) = order.buyer_user_id {
            self.cancel_reminders(tenant, user).await?;
        }
        Ok(())
    }

    async fn order_status(&self, tenant: &TenantContext, after: &Value) -> Result<(), Error> {
        let Some(order) = read(after)? else { return Ok(()) };
        let Some(profile) = self.buyer_profile(tenant, &order).await? else { return Ok(()) };
        let transaction = tenant.db().begin_write().await?;
        let (fact, created) = self.ensure_fact(&transaction, tenant, profile.id, &order).await?;
        let at = now();
        // Đơn đã huỷ / hoàn tất không đổi nữa (máy trạng thái của `orders`); điều kiện này cũng làm
        // event nhận lại thành không làm gì.
        let changed = transaction
            .update::<order_fact::Model>()
            .set(order_fact::Model::STATUS, order.status.clone())
            .set(order_fact::Model::UPDATED_AT, at)
            .set(order_fact::Model::COMPLETED_AT, (order.status == COMPLETED).then_some(at))
            .filter(order_fact::Model::ORDER_ID.eq(order.order_id))
            .filter(!order_fact::Model::STATUS.is_in([COMPLETED.to_owned(), CANCELLED.to_owned()]))
            .filter(order_fact::Model::STATUS.ne(order.status.clone()))
            .exec()
            .await?;
        // Event đầu tiên `customers` thấy của đơn đã là "hoàn tất" (event đặt đơn tới sau do thử lại, hay đơn đặt
        // trước khi cài module): dòng vừa tạo đã mang trạng thái cuối nên lệnh đổi trên không đổi gì, nhưng đơn vẫn
        // vừa hoàn tất với `customers` — phải cộng tổng chi, tích điểm, xét giới thiệu như mọi đơn hoàn tất.
        let completed = (changed == 1 || created) && order.status == COMPLETED;
        let referral = if completed {
            self.qualify_referral(&transaction, tenant, &fact).await?
        } else {
            None
        };
        if completed {
            self.add_spent(&transaction, tenant, &fact).await?;
        } else if changed == 1 && order.status == CANCELLED {
            transaction
                .update::<profile::Model>()
                .adjust(profile::Model::ORDERS_COUNT, -1, Bounds::NON_NEGATIVE)
                .filter(profile::Model::ID.eq(fact.profile_id))
                .exec()
                .await?;
            self.schedule_evaluation(&transaction, tenant, fact.profile_id).await?;
        }
        transaction.commit().await?;
        if completed {
            // Voucher sau khi mua: gọi `promotions` sau khi commit (không gọi trong transaction ghi);
            // event giao lại thì `source_ref` chống cấp thêm.
            self.purchase_vouchers(tenant, &fact).await?;
        }
        if let Some((row, rule)) = referral {
            self.referral_vouchers(tenant, &row, &rule).await?;
        }
        Ok(())
    }

    /// Đơn vừa hoàn tất: cộng tiền hàng (trừ phần đã hoàn) vào tổng chi của hồ sơ.
    async fn add_spent(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        fact: &order_fact::Model,
    ) -> Result<(), Error> {
        let amount = (fact.net_minor - fact.refunded_minor).max(0);
        self.change_spent(connection, tenant, fact.profile_id, &fact.currency, amount).await?;
        // Hạng trước, điểm sau: đơn vừa hoàn tất được tích theo hạng mà chính nó giúp đạt.
        self.evaluate_tier(connection, tenant, fact.profile_id).await?;
        self.earn_for_order(connection, tenant, fact).await?;
        self.schedule_evaluation(connection, tenant, fact.profile_id).await
    }

    /// Cộng `delta` vào tổng chi (tiền tệ đầu tiên của hồ sơ; đơn tiền tệ khác không cộng — tổng
    /// chi một số, không cộng lẫn hai đồng tiền).
    async fn change_spent(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        profile_id: Uuid,
        currency: &str,
        delta: i64,
    ) -> Result<(), Error> {
        connection
            .update::<profile::Model>()
            .set(profile::Model::CURRENCY, Some(currency.to_owned()))
            .filter(profile::Model::ID.eq(profile_id))
            .filter(profile::Model::CURRENCY.is_null())
            .exec()
            .await?;
        // Handle của khách tự lọc theo khách (không cần điều kiện `tenant_id`).
        let same_currency = Cond::all()
            .with(profile::Model::ID.eq(profile_id))
            .with(profile::Model::CURRENCY.eq(Some(currency.to_owned())));
        let changed = connection
            .update::<profile::Model>()
            .adjust(profile::Model::TOTAL_SPENT_MINOR, delta, Bounds::NON_NEGATIVE)
            .filter(same_currency.clone())
            .exec()
            .await?;
        if changed == 0 && delta < 0 {
            // Hoàn nhiều hơn phần còn tính: tổng chi về 0, không âm.
            connection
                .update::<profile::Model>()
                .set(profile::Model::TOTAL_SPENT_MINOR, 0_i64)
                .filter(same_currency)
                .exec()
                .await?;
        } else if changed == 0 {
            tracing::warn!(
                tenant_id = %tenant.id().as_uuid(),
                profile_id = %profile_id,
                "order in another currency not added to the customer's total spent"
            );
        }
        Ok(())
    }

    async fn order_refunded(&self, tenant: &TenantContext, after: &Value) -> Result<(), Error> {
        let (Some(order_id), Some(refund_id)) =
            (uuid_of(&after["order_id"]), uuid_of(&after["refund_id"]))
        else {
            return Ok(());
        };
        let amount: Money =
            serde_json::from_value(after["amount"].clone()).map_err(Error::internal)?;
        let transaction = tenant.db().begin_write().await?;
        let Some(fact) = transaction
            .find::<order_fact::Model>()
            .filter(order_fact::Model::ORDER_ID.eq(order_id))
            .one()
            .await?
        else {
            // Đơn đặt trước khi cài `customers`: không có lịch sử để trừ.
            return Ok(());
        };
        let inserted = transaction
            .insert(refund_fact::Model {
                tenant_id: TenantKey::new(tenant.id()),
                refund_id,
                order_id,
                amount_minor: amount.minor(),
                created_at: now(),
            })
            .on_conflict_do_nothing([
                refund_fact::Model::TENANT_ID.key(),
                refund_fact::Model::REFUND_ID.key(),
            ])
            .exec()
            .await?;
        if inserted == 1 {
            transaction
                .update::<order_fact::Model>()
                .adjust(order_fact::Model::REFUNDED_MINOR, amount.minor(), Bounds::NON_NEGATIVE)
                .filter(order_fact::Model::ORDER_ID.eq(order_id))
                .exec()
                .await?;
            if fact.status == COMPLETED {
                // Phần đã cộng vào tổng chi: trừ lại (không trừ quá tiền hàng của đơn).
                let counted = (fact.net_minor - fact.refunded_minor).max(0);
                let net_after = (counted - amount.minor()).max(0);
                self.revoke_referral(&transaction, tenant, &fact, net_after).await?;
                let delta = amount.minor().min(counted);
                if delta > 0 {
                    self.change_spent(
                        &transaction,
                        tenant,
                        fact.profile_id,
                        &fact.currency,
                        -delta,
                    )
                    .await?;
                    self.reverse_for_refund(&transaction, tenant, &fact, refund_id, delta).await?;
                    self.evaluate_tier(&transaction, tenant, fact.profile_id).await?;
                    self.schedule_evaluation(&transaction, tenant, fact.profile_id).await?;
                }
            }
        }
        transaction.commit().await?;
        Ok(())
    }
}
