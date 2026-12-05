//! Nhận tại cửa hàng (mục 5 của bước 45, B-c7): nhân viên
//! báo đơn sẵn sàng → mã nhận 6 số gửi người mua (event `orders.pickup_ready`), giữ hàng tới
//! `hold_until` (`hold_days` của phương thức nhận tại cửa hàng ở `shipping`); giao bằng mã hay cho
//! người nhận hộ đã khai lúc đặt → đơn `delivered`. Job `orders.expire_pickups` nhắc một lần trước 24
//! giờ, hết hạn thì làm theo `orders.pickup_expired_action`.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::time::Duration;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::OrderStatus;
use crate::checkout::Contact;
use crate::entity::order::Model as Order;
use crate::entity::pickup::Model as Pickup;
use crate::errors;
use crate::events::{
    PickupExpired, PickupExpiredSnapshot, PickupReady, PickupReminder, PickupSnapshot,
};
use crate::jobs::BATCH;
use crate::lifecycle::{self, Applied, Cause, Transition};
use crate::permissions::MANAGE;
use crate::service::OrdersService;

pub(crate) const READY: &str = "ready";
pub(crate) const PICKED_UP: &str = "picked_up";
pub(crate) const EXPIRED: &str = "expired";
/// Số ngày giữ hàng khi phương thức không khai `hold_days`.
const DEFAULT_HOLD_DAYS: i64 = 3;

/// Ai nhận hàng ở quầy.
#[derive(Debug, Clone)]
pub(crate) enum Collector {
    /// Người mua đọc mã nhận.
    Code(String),
    /// Người nhận hộ đã khai lúc đặt hàng.
    Proxy { name: String, phone: String },
}

/// Mã nhận 6 số. Lấy từ phần ngẫu nhiên của UUIDv7 (62 bit cuối do bộ sinh ngẫu nhiên của hệ điều
/// hành điền): mã chỉ để đối chiếu ở quầy, nhân viên nhập — không phải secret đăng nhập.
fn new_code() -> String {
    let random = Uuid::now_v7().as_u128() & ((1u128 << 62) - 1);
    format!("{:06}", random % 1_000_000)
}

/// Chỉ giữ chữ số (so số điện thoại bỏ qua dấu cách, `+`, `-`); `0…` và `84…` coi là một.
fn phone_digits(phone: &str) -> String {
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    match digits.strip_prefix("84") {
        Some(rest) if digits.len() > 10 => format!("0{rest}"),
        _ => digits,
    }
}

fn same_name(left: &str, right: &str) -> bool {
    let normal = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    normal(left) == normal(right)
}

impl OrdersService {
    async fn pickup_order(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Order, Error> {
        principal.require(&MANAGE)?;
        let row = self.order(tenant, id).await?;
        let target = OrgTarget::new(OrgId::from_uuid(row.org_id), None);
        principal.require_at(&tenant.db().read(), &MANAGE, target).await?;
        if row.pickup_org_id.is_none() {
            let status = OrderStatus::parse(&row.status).unwrap_or(OrderStatus::Cancelled);
            return Err(errors::pickup_not_allowed(status));
        }
        Ok(row)
    }

    /// Dòng nhận tại cửa hàng của đơn `id`, nếu đã sẵn sàng.
    pub(crate) async fn pickup_of(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<Pickup>, Error> {
        tenant.db().read().find::<Pickup>().filter(Pickup::ORDER_ID.eq(id)).one().await
    }

    /// Báo đơn nhận tại cửa hàng `id` đã sẵn sàng (`orders.manage`): nhận đơn nếu còn
    /// `confirmed`, tạo mã nhận, giữ hàng `hold_days`. Gọi lại khi đã sẵn sàng: kết quả cũ.
    pub(crate) async fn pickup_ready(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Pickup, Error> {
        let row = self.pickup_order(tenant, principal, id).await?;
        let hold_days = row
            .shipping_option
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|option| option["hold_days"].as_i64())
            .filter(|days| *days > 0)
            .unwrap_or(DEFAULT_HOLD_DAYS);
        let actor = Actor::user(principal.user_id());
        let (db, outbox) = (tenant.db(), &self.outbox);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let current = lifecycle::lock(&transaction, id).await?;
            if let Some(existing) =
                transaction.find::<Pickup>().filter(Pickup::ORDER_ID.eq(id)).one().await?
            {
                return Ok(existing);
            }
            let status = OrderStatus::parse(&current.status).unwrap_or(OrderStatus::Cancelled);
            let current = match status {
                OrderStatus::Confirmed => {
                    let accept = Transition::new(OrderStatus::Preparing, Cause::Staff, actor);
                    lifecycle::apply(&transaction, tenant, outbox, current, &accept, |update| {
                        update
                    })
                    .await?;
                    lifecycle::lock(&transaction, id).await?
                }
                OrderStatus::Preparing => current,
                other => return Err(errors::pickup_not_allowed(other)),
            };
            let now = crate::service::now();
            let pickup_org = current.pickup_org_id.unwrap_or(current.org_id);
            let saved = Pickup {
                tenant_id: TenantKey::new(tenant.id()),
                order_id: id,
                pickup_org_id: pickup_org,
                status: READY.to_owned(),
                code: new_code(),
                ready_at: now,
                hold_until: now + Duration::from_hours(24 * hold_days),
                reminded_at: None,
                handed_over_at: None,
                handed_over_to: None,
                created_at: now,
                updated_at: now,
            };
            transaction.insert(saved.clone()).exec().await?;
            let event = PickupReady(Change::created(PickupSnapshot {
                order_id: id,
                tenant_id: current.tenant_id.as_uuid(),
                org_id: current.org_id,
                channel: current.channel.clone(),
                number: current.number.clone(),
                buyer_user_id: current.buyer_user_id,
                pickup_org_id: pickup_org,
                pickup_code: Some(saved.code.clone()),
                hold_until: saved.hold_until,
            }));
            outbox.record(&transaction, tenant, actor, subject(id), &event).await?;
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    /// Giao đơn nhận tại cửa hàng `id` (`orders.manage`) cho người đọc đúng mã, hay cho người nhận
    /// hộ đã khai lúc đặt (tên và số điện thoại khớp) → đơn `delivered`.
    pub(crate) async fn pickup_handover(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        collector: Collector,
    ) -> Result<Order, Error> {
        self.pickup_order(tenant, principal, id).await?;
        let actor = Actor::user(principal.user_id());
        let (db, outbox, collector) = (tenant.db(), &self.outbox, &collector);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let current = lifecycle::lock(&transaction, id).await?;
            let stored = transaction
                .find::<Pickup>()
                .filter(Pickup::ORDER_ID.eq(id))
                .one()
                .await?
                .ok_or_else(errors::pickup_not_ready)?;
            if stored.status == PICKED_UP {
                return Ok(current);
            }
            let handed_to = match collector {
                Collector::Code(code) if code.trim() == stored.code => json!({"by": "code"}),
                Collector::Proxy { name, phone } => {
                    let contact: Option<Contact> = serde_json::from_str(&current.contact).ok();
                    let matches = contact.is_some_and(|contact| {
                        contact.proxy_name.is_some_and(|proxy| same_name(&proxy, name))
                            && contact
                                .proxy_phone
                                .is_some_and(|proxy| phone_digits(&proxy) == phone_digits(phone))
                    });
                    if !matches {
                        return Err(errors::pickup_code_invalid());
                    }
                    json!({"by": "proxy", "name": name, "phone": phone})
                }
                Collector::Code(_) => return Err(errors::pickup_code_invalid()),
            };
            let status = OrderStatus::parse(&current.status).unwrap_or(OrderStatus::Cancelled);
            if status != OrderStatus::Preparing {
                return Err(errors::pickup_not_allowed(status));
            }
            let deliver = Transition::new(OrderStatus::Delivered, Cause::Staff, actor);
            lifecycle::apply(&transaction, tenant, outbox, current, &deliver, |update| update)
                .await?;
            let now = crate::service::now();
            transaction
                .update::<Pickup>()
                .set(Pickup::STATUS, PICKED_UP.to_owned())
                .set(Pickup::HANDED_OVER_AT, Some(now))
                .set(Pickup::HANDED_OVER_TO, Some(handed_to.to_string()))
                .set(Pickup::UPDATED_AT, now)
                .filter(Pickup::ORDER_ID.eq(stored.order_id))
                .exec()
                .await?;
            let delivered = lifecycle::lock(&transaction, id).await?;
            transaction.commit().await?;
            Ok(delivered)
        })
        .await
    }

    /// Job `orders.expire_pickups`: nhắc một lần khi còn dưới 24 giờ; hết hạn thì huỷ và hoàn
    /// tiền (`cancel_refund`, mặc định) hay chỉ đánh dấu hết hạn, vẫn giao được (`keep_waiting`).
    pub(crate) async fn expire_pickups(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        let soon = crate::service::now() + Duration::from_hours(24);
        // tenant-scope: job nhắc / hết hạn giữ hàng của mọi khách; mỗi đơn xử lý qua khách của nó.
        let due: Vec<(TenantKey, Uuid)> = database
            .read()
            .find::<Pickup>()
            .filter(Pickup::STATUS.eq(READY.to_owned()))
            .filter(Pickup::HOLD_UNTIL.lte(soon))
            .select((Pickup::TENANT_ID, Pickup::ORDER_ID))
            .order_asc(Pickup::HOLD_UNTIL)
            .limit(BATCH)
            .all()
            .await?;
        let mut handled = 0;
        for (tenant_id, id) in due {
            let tenant = self.databases.tenant(TenantId::from_uuid(tenant_id.as_uuid())).await?;
            match self.expire_pickup(&tenant, id).await {
                Ok(true) => handled += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(order_id = %id, code = error.code(), "pickup not expired");
                }
            }
        }
        Ok(handled)
    }

    async fn expire_pickup(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        let Some(stored) = self.pickup_of(tenant, id).await? else { return Ok(false) };
        let row = self.order(tenant, id).await?;
        let now = crate::service::now();
        if stored.status != READY {
            return Ok(false);
        }
        if stored.hold_until > now {
            if stored.reminded_at.is_some() {
                return Ok(false);
            }
            return self.remind_pickup(tenant, &row, stored).await;
        }
        let policy = self.policy(tenant, OrgId::from_uuid(row.org_id)).await?;
        let cancel = policy.pickup_cancel_on_expiry;
        let (db, outbox) = (tenant.db(), &self.outbox);
        let applied = db
            .write_with_retry(move || async move {
                let transaction = db.begin_write().await?;
                let current = lifecycle::lock(&transaction, id).await?;
                let Some(latest) = transaction
                    .find::<Pickup>()
                    .filter(Pickup::ORDER_ID.eq(id))
                    .filter(Pickup::STATUS.eq(READY.to_owned()))
                    .one()
                    .await?
                else {
                    return Ok(None);
                };
                let mut changed = None;
                if cancel {
                    let transition =
                        Transition::new(OrderStatus::Cancelled, Cause::System, Actor::system())
                            .reason("pickup_expired")
                            .refund_paid(0);
                    let reason = transition.reason.clone();
                    changed = Some(
                        lifecycle::apply(
                            &transaction,
                            tenant,
                            outbox,
                            current.clone(),
                            &transition,
                            |update| update.set(Order::CANCEL_REASON, reason),
                        )
                        .await?,
                    );
                }
                transaction
                    .update::<Pickup>()
                    .set(Pickup::STATUS, EXPIRED.to_owned())
                    .set(Pickup::UPDATED_AT, crate::service::now())
                    .filter(Pickup::ORDER_ID.eq(latest.order_id))
                    .exec()
                    .await?;
                let event = PickupExpired(Change::created(PickupExpiredSnapshot {
                    order_id: id,
                    tenant_id: current.tenant_id.as_uuid(),
                    org_id: current.org_id,
                    channel: current.channel.clone(),
                    number: current.number.clone(),
                    buyer_user_id: current.buyer_user_id,
                    action: if cancel { "cancel_refund" } else { "keep_waiting" }.to_owned(),
                }));
                outbox.record(&transaction, tenant, Actor::system(), subject(id), &event).await?;
                transaction.commit().await?;
                Ok(changed)
            })
            .await?;
        if matches!(applied, Some(Applied::Changed)) {
            self.send_order_refunds(tenant, id).await?;
        }
        Ok(true)
    }

    async fn remind_pickup(
        &self,
        tenant: &TenantContext,
        row: &Order,
        stored: Pickup,
    ) -> Result<bool, Error> {
        let (db, outbox) = (tenant.db(), &self.outbox);
        let (row, stored) = (row, &stored);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let changed = transaction
                .update::<Pickup>()
                .set(Pickup::REMINDED_AT, Some(crate::service::now()))
                .filter(Pickup::ORDER_ID.eq(row.id))
                .filter(Pickup::REMINDED_AT.is_null())
                .exec()
                .await?;
            if changed == 0 {
                return Ok(false);
            }
            let event = PickupReminder(Change::created(PickupSnapshot {
                order_id: row.id,
                tenant_id: row.tenant_id.as_uuid(),
                org_id: row.org_id,
                channel: row.channel.clone(),
                number: row.number.clone(),
                buyer_user_id: row.buyer_user_id,
                pickup_org_id: stored.pickup_org_id,
                pickup_code: None,
                hold_until: stored.hold_until,
            }));
            outbox.record(&transaction, tenant, Actor::system(), subject(row.id), &event).await?;
            transaction.commit().await?;
            Ok(true)
        })
        .await
    }
}

fn subject(order_id: Uuid) -> Option<String> {
    Some(format!("orders.order:{order_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ma_nhan_sau_so_va_so_dien_thoai_so_khop_bo_dinh_dang() {
        let code = new_code();
        assert_eq!(code.len(), 6);
        assert!(code.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(phone_digits("+84 901 234 567"), phone_digits("0901-234-567"));
        assert!(same_name("  Nguyễn  Văn A ", "nguyễn văn a"));
    }
}
