//! Job hằng giờ gom hàng đợi báo yêu thích thành tin: mỗi hồ sơ một tin (tối đa [`MAX_ITEMS`] sản
//! phẩm), chỉ trong khung giờ quảng cáo, có trần tin mỗi ngày. Trước khi gửi kiểm lại: còn bật, còn
//! đồng ý, còn hàng / còn giảm đủ, còn bán. Transaction ngắn đánh dấu "đã báo" có điều kiện (worker
//! khác đã báo thì bỏ dòng đó), rồi sau commit mới gọi `Notifier` với `dedupe_key` theo lô.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;

use autoxide_kernel::db::{Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_notifications::api::{Notification, Recipient};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{BACK_IN_STOCK, COOLDOWN_DAYS, MAX_ITEMS, PRICE_DROP, WISHLIST_ALERT, dropped};
use crate::entity::{
    wishlist_alert_batch, wishlist_alert_queue, wishlist_alert_setting, wishlist_item,
};
use crate::events::{WishlistAlertItem, WishlistAlertSent, WishlistAlertSnapshot};
use crate::profiles::subject;
use crate::service::{CustomersService, now};
use autoxide_kernel::event::Change;

pub(crate) const SEND_WISHLIST_ALERTS: &str = "customers.send_wishlist_alerts";

const PENDING: &str = "pending";
const SENT: &str = "sent";
/// Giờ Việt Nam khi quy tắc không nêu độ lệch.
const DEFAULT_OFFSET_MINUTES: i64 = 7 * 60;

/// `HH:MM` → số phút trong ngày.
fn minutes(raw: &str) -> Option<i64> {
    let (hours, mins) = raw.split_once(':')?;
    let (hours, mins) = (hours.parse::<i64>().ok()?, mins.parse::<i64>().ok()?);
    ((0..24).contains(&hours) && (0..60).contains(&mins)).then_some(hours * 60 + mins)
}

/// `at` có nằm trong khung `{"from": "07:00", "to": "22:00"}` (giờ địa phương lệch `offset` phút)
/// không. Khung hỏng thì coi như không mở.
fn inside(window: &Value, offset: i64, at: Timestamp) -> bool {
    let (Some(from), Some(to)) = (
        window.get("from").and_then(Value::as_str).and_then(minutes),
        window.get("to").and_then(Value::as_str).and_then(minutes),
    ) else {
        return false;
    };
    let local = at + Duration::from_mins(offset);
    let now_minutes = local.as_unix_seconds().rem_euclid(86_400) / 60;
    if from <= to {
        (from..to).contains(&now_minutes)
    } else {
        now_minutes >= from || now_minutes < to
    }
}

/// Khung giờ gửi được lúc `at` theo thân quy tắc `notifications.send_windows`: phải nằm trong MỌI
/// khung của các kênh có khung (kênh `null` không giới hạn); không kênh nào có khung → 07:00–22:00.
/// Trả (trong khung không, độ lệch giờ phút).
pub(crate) fn window_open(body: Option<&Value>, at: Timestamp) -> (bool, i64) {
    let offset = body
        .and_then(|body| body.get("utc_offset_minutes"))
        .and_then(Value::as_i64)
        .unwrap_or(DEFAULT_OFFSET_MINUTES);
    let windows: Vec<&Value> = body
        .and_then(|body| body.get("marketing"))
        .and_then(Value::as_object)
        .map(|channels| channels.values().filter(|window| !window.is_null()).collect())
        .unwrap_or_default();
    let open = if windows.is_empty() {
        inside(&json!({"from": "07:00", "to": "22:00"}), offset, at)
    } else {
        windows.iter().all(|window| inside(window, offset, at))
    };
    (open, offset)
}

/// Một sản phẩm trong tin.
struct Item {
    queue: wishlist_alert_queue::Model,
    row: wishlist_item::Model,
}

impl CustomersService {
    /// Một lượt của job cho khách `tenant`: gửi lại lô còn `pending`, rồi gom hàng đợi. Trả số tin.
    pub(crate) async fn send_wishlist_alerts(&self, tenant: &TenantContext) -> Result<u64, Error> {
        if self.notifier.is_none() {
            return Ok(0);
        }
        let at = now();
        let body = match &self.rules {
            Some(rules) => rules
                .effective(tenant.id(), "notifications.send_windows", at)
                .await?
                .map(|rule| rule.body),
            None => None,
        };
        let (open, offset) = window_open(body.as_ref(), at);
        let mut sent = 0;
        // Lô đã ghi mà chưa gửi xong (lỗi giữa chừng): gửi lại cùng `dedupe_key`, không gửi hai lần.
        let db = tenant.db();
        let pending = db
            .read()
            .find::<wishlist_alert_batch::Model>()
            .filter(wishlist_alert_batch::Model::STATUS.eq(PENDING.to_owned()))
            .limit(100)
            .all()
            .await?;
        for batch in pending {
            self.deliver_batch(tenant, &batch).await?;
            sent += 1;
        }
        if !open {
            return Ok(sent);
        }
        // Mỗi hồ sơ một lần (`GROUP BY` thay `DISTINCT`).
        let profiles: Vec<Uuid> = db
            .read()
            .find::<wishlist_alert_queue::Model>()
            .select((wishlist_alert_queue::Model::PROFILE_ID,))
            .group_by(wishlist_alert_queue::Model::PROFILE_ID)
            .limit(1000)
            .all()
            .await?
            .into_iter()
            .map(|(value,)| value)
            .collect();
        let day = (at + Duration::from_mins(offset)).date_utc().to_string();
        for profile in profiles {
            if self.alert_profile(tenant, profile, &day, at).await? {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Bỏ các dòng hàng đợi `drop` của hồ sơ.
    async fn drop_queued(
        &self,
        tenant: &TenantContext,
        drop: &[&wishlist_alert_queue::Model],
    ) -> Result<(), Error> {
        if drop.is_empty() {
            return Ok(());
        }
        // Các câu xoá đi chung một transaction ngắn.
        let transaction = tenant.db().begin_write().await?;
        for queued in drop {
            transaction
                .delete::<wishlist_alert_queue::Model>()
                .filter(wishlist_alert_queue::Model::PROFILE_ID.eq(queued.profile_id))
                .filter(wishlist_alert_queue::Model::PRODUCT_ID.eq(queued.product_id))
                .filter(wishlist_alert_queue::Model::VARIANT_KEY.eq(queued.variant_key.clone()))
                .filter(wishlist_alert_queue::Model::KIND.eq(queued.kind.clone()))
                .exec()
                .await?;
        }
        transaction.commit().await
    }

    /// Gom và gửi một tin cho hồ sơ `profile` nếu còn gì đáng báo. Trả có gửi không.
    async fn alert_profile(
        &self,
        tenant: &TenantContext,
        profile: Uuid,
        day: &str,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let db = tenant.db();
        let read = db.read();
        let Some(setting) = read
            .find::<wishlist_alert_setting::Model>()
            .filter(wishlist_alert_setting::Model::PROFILE_ID.eq(profile))
            .one()
            .await?
        else {
            self.stop_wishlist_alerts(tenant, profile).await?;
            return Ok(false);
        };
        let today = read
            .find::<wishlist_alert_batch::Model>()
            .filter(wishlist_alert_batch::Model::PROFILE_ID.eq(profile))
            .filter(wishlist_alert_batch::Model::LOCAL_DAY.eq(day.to_owned()))
            .count()
            .await?;
        // `count()` trả `i64` không âm; trần cấu hình kiểu `u64`.
        if u64::try_from(today).unwrap_or(0) >= self.config.wishlist_alerts_per_day {
            return Ok(false);
        }
        if !self.alert_consented(tenant, setting.user_id).await? {
            self.stop_wishlist_alerts(tenant, profile).await?;
            return Ok(false);
        }
        let queued = read
            .find::<wishlist_alert_queue::Model>()
            .filter(wishlist_alert_queue::Model::PROFILE_ID.eq(profile))
            .order_asc(wishlist_alert_queue::Model::QUEUED_AT)
            .limit(50)
            .all()
            .await?;
        let items = self.still_true(tenant, &setting, &queued).await?;
        if items.is_empty() {
            return Ok(false);
        }
        // Transaction ngắn: đánh dấu "đã báo" có điều kiện, đặt mốc mới, xoá hàng đợi, ghi lô.
        let transaction = db.begin_write().await?;
        let mut lines = Vec::new();
        let cutoff = at - Duration::from_hours(24 * COOLDOWN_DAYS);
        for item in &items {
            let (column, price_drop) = if item.queue.kind == PRICE_DROP {
                (wishlist_item::Model::PRICE_DROP_ALERTED_AT, true)
            } else {
                (wishlist_item::Model::BACK_IN_STOCK_ALERTED_AT, false)
            };
            let mut update = transaction
                .update::<wishlist_item::Model>()
                .set(column, Some(at))
                .filter(wishlist_item::Model::PROFILE_ID.eq(profile))
                .filter(wishlist_item::Model::PRODUCT_ID.eq(item.row.product_id))
                .filter(wishlist_item::Model::VARIANT_KEY.eq(item.row.variant_key.clone()))
                .filter(Cond::any().with(column.is_null()).with(column.lt(Some(cutoff))));
            if price_drop {
                // Mốc mới = giá đã báo: lần sau phải giảm tiếp so với giá này.
                update = update
                    .set(wishlist_item::Model::BASELINE_PRICE_MINOR, item.queue.price_minor)
                    .set(wishlist_item::Model::BASELINE_CURRENCY, item.queue.currency.clone())
                    .set(wishlist_item::Model::BASELINE_AT, Some(at));
            }
            let changed = update.exec().await?;
            transaction
                .delete::<wishlist_alert_queue::Model>()
                .filter(wishlist_alert_queue::Model::PROFILE_ID.eq(profile))
                .filter(wishlist_alert_queue::Model::PRODUCT_ID.eq(item.queue.product_id))
                .filter(wishlist_alert_queue::Model::VARIANT_KEY.eq(item.queue.variant_key.clone()))
                .filter(wishlist_alert_queue::Model::KIND.eq(item.queue.kind.clone()))
                .exec()
                .await?;
            if changed == 1 {
                lines.push(json!({
                    "kind": item.queue.kind, "product_id": item.row.product_id,
                    "variant_id": item.queue.variant_id.or(item.row.variant_id),
                    "price": item.queue.price_minor.map(|minor| json!({
                        "amount": minor.to_string(), "currency": item.queue.currency,
                    })),
                }));
            }
        }
        if lines.is_empty() {
            transaction.commit().await?;
            return Ok(false);
        }
        let batch = wishlist_alert_batch::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            profile_id: profile,
            user_id: setting.user_id,
            local_day: day.to_owned(),
            items: Value::Array(lines).to_string(),
            status: PENDING.to_owned(),
            created_at: at,
            sent_at: None,
        };
        transaction.insert(batch.clone()).exec().await?;
        transaction.commit().await?;
        self.deliver_batch(tenant, &batch).await?;
        Ok(true)
    }

    /// Kiểm lại từng dòng hàng đợi; bỏ dòng không còn đúng. Trả tối đa [`MAX_ITEMS`] dòng còn đúng.
    async fn still_true(
        &self,
        tenant: &TenantContext,
        setting: &wishlist_alert_setting::Model,
        queued: &[wishlist_alert_queue::Model],
    ) -> Result<Vec<Item>, Error> {
        let rows: HashMap<(Uuid, String), wishlist_item::Model> = tenant
            .db()
            .read()
            .find::<wishlist_item::Model>()
            .filter(wishlist_item::Model::PROFILE_ID.eq(setting.profile_id))
            .filter(wishlist_item::Model::PRODUCT_ID.is_in(queued.iter().map(|row| row.product_id)))
            .all()
            .await?
            .into_iter()
            .map(|row| ((row.product_id, row.variant_key.clone()), row))
            .collect();
        let products: Vec<Uuid> = queued.iter().map(|row| row.product_id).collect();
        let variants: Vec<Uuid> = queued.iter().filter_map(|row| row.variant_id).collect();
        let prices = match &self.catalog {
            Some(catalog) => catalog.display_prices(tenant, &products, &variants).await?,
            None => autoxide_catalog::api::DisplayPrices::default(),
        };
        let stocked: Vec<Uuid> = match &self.inventory {
            Some(inventory) if !variants.is_empty() => {
                let mut totals: HashMap<Uuid, i64> = HashMap::new();
                for level in inventory.availability(tenant, root_of(tenant.id()), &variants).await?
                {
                    *totals.entry(level.variant_id).or_default() += level.available;
                }
                totals.into_iter().filter(|(_, total)| *total > 0).map(|(id, _)| id).collect()
            }
            _ => Vec::new(),
        };
        let mut items = Vec::new();
        let mut drop = Vec::new();
        for queue in queued {
            let row = rows.get(&(queue.product_id, queue.variant_key.clone()));
            let ok = match (row, queue.kind.as_str()) {
                (None, _) => false,
                (Some(_), BACK_IN_STOCK) => {
                    setting.back_in_stock
                        && queue.variant_id.is_some_and(|variant| {
                            stocked.contains(&variant) && prices.variants.contains_key(&variant)
                        })
                }
                (Some(row), PRICE_DROP) => {
                    let current = match row.variant_id {
                        Some(variant) => prices.variants.get(&variant),
                        None => prices.products.get(&row.product_id),
                    };
                    setting.price_drop
                        && match (
                            current,
                            row.baseline_price_minor,
                            row.baseline_currency.as_deref(),
                        ) {
                            (Some(current), Some(baseline), Some(currency)) => {
                                currency == current.currency().code()
                                    && dropped(
                                        current.minor(),
                                        baseline,
                                        self.config.price_drop_min_bp,
                                    )
                            }
                            _ => false,
                        }
                }
                _ => false,
            };
            match (ok, row) {
                (true, Some(row)) if items.len() < MAX_ITEMS => {
                    let mut queue = queue.clone();
                    if queue.kind == PRICE_DROP {
                        // Giá báo là giá hiện tại, không phải giá lúc xếp hàng.
                        let current = match row.variant_id {
                            Some(variant) => prices.variants.get(&variant),
                            None => prices.products.get(&row.product_id),
                        };
                        if let Some(current) = current {
                            queue.price_minor = Some(current.minor());
                            queue.currency = Some(current.currency().code().to_owned());
                        }
                    }
                    items.push(Item { queue, row: row.clone() });
                }
                (true, _) => {}
                (false, _) => drop.push(queue),
            }
        }
        self.drop_queued(tenant, &drop).await?;
        Ok(items)
    }

    /// Gửi một lô (gọi lại an toàn: `dedupe_key` theo lô), rồi đặt `sent` và phát event.
    async fn deliver_batch(
        &self,
        tenant: &TenantContext,
        batch: &wishlist_alert_batch::Model,
    ) -> Result<(), Error> {
        let Some(notifier) = &self.notifier else { return Ok(()) };
        let items: Value = serde_json::from_str(&batch.items).map_err(Error::internal)?;
        let count = items.as_array().map_or(0, Vec::len);
        let notification = Notification::new(
            WISHLIST_ALERT.template.key,
            Recipient::User(batch.user_id),
            json!({"count": count, "items": items}),
            format!("customers.wishlist_alert:{}", batch.id),
        );
        notifier.notify(tenant.id(), notification).await?;
        let transaction = tenant.db().begin_write().await?;
        let changed = transaction
            .update::<wishlist_alert_batch::Model>()
            .set(wishlist_alert_batch::Model::STATUS, SENT.to_owned())
            .set(wishlist_alert_batch::Model::SENT_AT, Some(now()))
            .filter(wishlist_alert_batch::Model::ID.eq(batch.id))
            .filter(wishlist_alert_batch::Model::STATUS.eq(PENDING.to_owned()))
            .exec()
            .await?;
        if changed == 1 {
            let org_id =
                crate::loyalty::points::profile_org(&transaction, batch.profile_id).await?;
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    Some(subject(batch.profile_id)),
                    &WishlistAlertSent(Change::created(WishlistAlertSnapshot {
                        profile_id: batch.profile_id,
                        org_id,
                        batch_id: batch.id,
                        items: serde_json::from_value::<Vec<WishlistAlertItem>>(items)
                            .map_err(Error::internal)?,
                    })),
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}
