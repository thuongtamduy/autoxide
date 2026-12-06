//! Giữ → xác nhận → trả lượt dùng cho một đơn: như tồn kho. Mọi bộ đếm (lượt của chương
//! trình, của mã, ngân sách, lượt theo ngày, mỗi khoá người mua, suất flash sale, quà) đổi bằng
//! `Update::adjust` có trần trong MỘT transaction, theo thứ tự (`counter`, `counter_id`) cố định —
//! đủ hết hoặc không giữ gì; voucher đổi trạng thái bằng `UPDATE` có điều kiện. Mỗi bộ đếm đã cộng
//! ghi một dòng `promotions_redemption_holds`; trả lại đúng các dòng đó.
//!
//! Gọi `Catalog` (qua `evaluate`) TRƯỚC khi mở transaction; transaction chạy lại được
//! (`write_with_retry`) vì không gọi ra ngoài.

use autoxide_kernel::time::{Date, Duration, Timestamp};
use std::collections::BTreeMap;

use autoxide_kernel::db::{Bounds, Col, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::reference::Submitted;
use uuid::Uuid;

use crate::api::{Redemption, RedemptionStatus, ReserveRequest};
use crate::entity::{
    code, customer_usage, daily_usage, flash_item, gift_option, hold, promotion, redemption, stats,
    voucher,
};
use crate::evaluate::{Options, Outcome, canonical_cart};
use crate::events;
use crate::model::{Kind, Period};
use crate::service::{PromotionsService, now};
use autoxide_kernel::event::Change;

/// Một bộ đếm cần cộng khi giữ.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Counter {
    /// `budget`, `code`, `customer`, `daily`, `flash`, `gift`, `promotion`, `voucher`.
    counter: &'static str,
    /// Khoá của bộ đếm; đủ để trả lại: `<promotion>`, `<promotion>|<ngày>`,
    /// `<promotion>|<subject>|<kỳ>|<khoá người mua>`, `<promotion>|<biến thể>`, `<mã>|<promotion>`,
    /// `<voucher>|<promotion>`.
    counter_id: String,
    quantity: i64,
    promotion: Uuid,
    title: String,
}

fn redemption_not_found() -> Error {
    Error::not_found(
        "promotions.redemption_not_found",
        "No promotion usage is held for this order.",
    )
}

fn redemption_expired() -> Error {
    Error::conflict(
        "promotions.redemption_expired",
        "The promotion usage held for this order has expired or was released.",
    )
}

fn exhausted(counter: &Counter) -> Error {
    let error = match counter.counter {
        "budget" => Error::conflict(
            "promotions.budget_exhausted",
            "Promotion `{title}` has used up its budget.",
        ),
        "daily" => Error::conflict(
            "promotions.daily_limit_reached",
            "Promotion `{title}` has no uses left today.",
        ),
        "customer" => Error::conflict(
            "promotions.customer_limit_reached",
            "You have used all your uses of promotion `{title}`.",
        ),
        "flash" => Error::conflict(
            "promotions.flash_sold_out",
            "The flash-sale units of `{variant}` are sold out.",
        ),
        "gift" => {
            Error::conflict("promotions.gift_out_of_stock", "Gift `{variant}` is out of stock.")
        }
        "voucher" => Error::conflict("promotions.voucher_used", "The voucher has been used."),
        _ => Error::conflict("promotions.usage_exhausted", "Promotion `{title}` has no uses left."),
    };
    let variant = counter.counter_id.split('|').nth(1).unwrap_or_default().to_owned();
    error.with_param("title", &counter.title).with_param("variant", variant)
}

/// Chương trình giới hạn lượt mỗi người nhưng giỏ không có khoá người mua nào.
fn buyer_unidentified(title: &str) -> Error {
    Error::conflict(
        "promotions.buyer_unidentified",
        "Promotion `{title}` limits uses per buyer; sign in or give a phone number to use it.",
    )
    .with_param("title", title)
}

/// Khoá kỳ của hạn mức mỗi người theo giờ địa phương.
fn period_key(period: Period, local: Date) -> String {
    match period {
        Period::Lifetime => "lifetime".to_owned(),
        Period::Day => local.to_string(),
        Period::Week => {
            let (year, week) = iso_week(local);
            format!("{year}-W{week:02}")
        }
        Period::Month => format!("{}-{:02}", local.year(), local.month()),
    }
}

/// Năm và số tuần ISO 8601 của `day` (tuần bắt đầu thứ Hai; tuần 1 là tuần chứa thứ Năm đầu tiên của năm). Thứ
/// Năm của cùng tuần luôn nằm trong năm ISO của tuần đó, nên lấy năm và thứ tự ngày của nó.
fn iso_week(day: Date) -> (i16, i16) {
    let from_monday = i64::from(day.day_of_week().number_from_monday());
    let thursday = if from_monday <= 4 {
        day.checked_add_days(4 - from_monday)
    } else {
        day.checked_sub_days(from_monday - 4)
    };
    // Chỉ lệch ở hai đầu tận cùng của lịch (năm -9999 / 9999): giữ chính ngày đó.
    let thursday = thursday.unwrap_or(day);
    (thursday.year(), (thursday.ordinal() - 1) / 7 + 1)
}

/// Dạng API của một lượt giữ đã lưu.
pub(crate) fn present(row: &redemption::Model) -> Result<Redemption, Error> {
    let status = match row.status.as_str() {
        "confirmed" => RedemptionStatus::Confirmed,
        "released" => RedemptionStatus::Released,
        "expired" => RedemptionStatus::Expired,
        _ => RedemptionStatus::Held,
    };
    let evaluation = serde_json::from_str(&row.evaluation)
        .map_err(|_| Error::internal("stored promotion evaluation is malformed"))?;
    Ok(Redemption {
        id: row.id,
        order_id: row.order_id,
        status,
        evaluation,
        expires_at: if status == RedemptionStatus::Held { row.expires_at } else { None },
    })
}

impl PromotionsService {
    /// Bộ đếm cần giữ cho kết quả tính `outcome`, theo thứ tự (`counter`, `counter_id`).
    async fn counters(
        &self,
        tenant: &TenantContext,
        outcome: &Outcome,
    ) -> Result<Vec<Counter>, Error> {
        let cart = &outcome.cart;
        let zone = self.timezone(tenant, cart.org_id).await?;
        let local = cart.at.date_in(&zone);
        let mut keys: Vec<String> = cart.buyer_keys.clone();
        keys.sort();
        keys.dedup();
        let mut counters = Vec::new();
        for (program, applied) in &outcome.applied {
            let (title, _) = program.text(&cart.locale);
            let pid = program.id;
            let push =
                |counters: &mut Vec<Counter>, counter: &'static str, id: String, quantity: i64| {
                    counters.push(Counter {
                        counter,
                        counter_id: id,
                        quantity,
                        promotion: pid,
                        title: title.clone(),
                    });
                };
            push(&mut counters, "promotion", pid.to_string(), 1);
            if program.budget_minor.is_some() {
                push(&mut counters, "budget", pid.to_string(), applied.total());
            }
            if program.daily_usage_limit.is_some() {
                push(&mut counters, "daily", format!("{pid}|{local}"), 1);
            }
            // Hạn mức mỗi người mà không có khoá người mua nào thì không đếm được: từ chối thay
            // vì cho qua không đếm.
            let per_customer = program.per_customer_limit.is_some()
                || applied.lines.iter().filter(|part| part.units > 0).any(|part| {
                    program
                        .flash_item(cart.lines[part.line].variant_id)
                        .is_some_and(|item| item.per_customer_quantity_limit.is_some())
                });
            if per_customer && keys.is_empty() {
                return Err(buyer_unidentified(&title));
            }
            if program.per_customer_limit.is_some() {
                let period = period_key(program.per_customer_period, local);
                for key in &keys {
                    push(&mut counters, "customer", format!("{pid}|-|{period}|{key}"), 1);
                }
            }
            for part in applied.lines.iter().filter(|part| part.units > 0) {
                let variant = cart.lines[part.line].variant_id;
                push(&mut counters, "flash", format!("{pid}|{variant}"), part.units);
                if program
                    .flash_item(variant)
                    .is_some_and(|item| item.per_customer_quantity_limit.is_some())
                {
                    for key in &keys {
                        push(
                            &mut counters,
                            "customer",
                            format!("{pid}|{variant}|lifetime|{key}"),
                            part.units,
                        );
                    }
                }
            }
            if program.kind == Kind::GiftChoice {
                for (variant, quantity) in &applied.gifts {
                    push(&mut counters, "gift", format!("{pid}|{variant}"), *quantity);
                }
            }
            if let Some(unlock) = &applied.unlock {
                if let Some(code_id) = unlock.code_id {
                    push(&mut counters, "code", format!("{code_id}|{pid}"), 1);
                }
                if let Some(voucher_id) = unlock.voucher_id {
                    push(&mut counters, "voucher", format!("{voucher_id}|{pid}"), 1);
                }
            }
        }
        counters.sort();
        Ok(counters)
    }

    /// Giữ mọi lượt của giỏ cho đơn `order_id`.
    pub(crate) async fn reserve(
        &self,
        tenant: &TenantContext,
        request: &ReserveRequest,
    ) -> Result<Submitted<Redemption>, Error> {
        let at = now();
        if request.expires_at <= at
            || request.expires_at > at + Duration::from_hours(self.config.max_hold_hours)
        {
            return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
                "expires_at",
                "range",
                "must be in the future and at most `AUTOXIDE_PROMOTIONS_MAX_HOLD_HOURS` from now",
            )]));
        }
        let request_fingerprint =
            autoxide_kernel::secret::sha256(&canonical_cart(&request.cart, None));
        if let Some(existing) = self.redemption_row(tenant, request.order_id).await? {
            return replay(&existing, &request_fingerprint, request.order_id);
        }
        let outcome = self.evaluate_cart(tenant, &request.cart, &Options::default()).await?;
        if request
            .expected_fingerprint
            .as_ref()
            .is_some_and(|expected| *expected != outcome.evaluation.fingerprint)
        {
            return Err(Error::conflict(
                "promotions.changed",
                "The promotions of the cart have changed; review them before placing the order.",
            ));
        }
        let counters = self.counters(tenant, &outcome).await?;
        let zone = self.timezone(tenant, request.cart.org_id).await?;
        let day = request.cart.at.date_in(&zone).to_string();
        let order_value: i64 = request
            .cart
            .lines
            .iter()
            .map(|line| line.unit_price.minor().saturating_mul(line.quantity))
            .sum();
        let evaluation_json = serde_json::to_string(&outcome.evaluation)
            .map_err(|_| Error::internal("cannot store the promotion evaluation"))?;
        let database = tenant.db();
        let (counters, request_fingerprint, evaluation_json, day) =
            (&counters, &request_fingerprint, &evaluation_json, &day);
        let outcome = &outcome;
        let created = database
            .write_with_retry(move || async move {
                let transaction = database.begin_write().await?;
                let id = Uuid::now_v7();
                // Unique `(tenant_id, order_id)`: một request khác cùng đơn vừa giữ thì không chèn (0 dòng).
                let inserted = transaction
                    .insert(redemption::Model {
                        id,
                        tenant_id: TenantKey::new(tenant.id()),
                        order_id: request.order_id,
                        org_id: request.cart.org_id.as_uuid(),
                        buyer_id: request.cart.buyer_id,
                        status: "held".to_owned(),
                        fingerprint: outcome.evaluation.fingerprint.clone(),
                        request_fingerprint: request_fingerprint.clone(),
                        evaluation: evaluation_json.clone(),
                        total_discount_minor: outcome.evaluation.total_discount.minor(),
                        order_value_minor: order_value,
                        currency: request.cart.currency.code().to_owned(),
                        day: day.clone(),
                        expires_at: Some(crate::service::micros(request.expires_at)),
                        created_at: now(),
                        updated_at: now(),
                    })
                    .on_conflict_do_nothing([
                        redemption::Model::TENANT_ID.key(),
                        redemption::Model::ORDER_ID.key(),
                    ])
                    .exec()
                    .await?;
                if inserted == 0 {
                    return Ok(None);
                }
                let mut exhausted_budgets = Vec::new();
                for counter in counters {
                    if !take(&transaction, tenant, counter, request).await? {
                        return Err(exhausted(counter));
                    }
                    if counter.counter == "budget"
                        && let Some(org_id) = budget_full(&transaction, counter.promotion).await?
                    {
                        exhausted_budgets.push((counter.promotion, org_id));
                    }
                    transaction
                        .insert(hold::Model {
                            id: Uuid::now_v7(),
                            tenant_id: TenantKey::new(tenant.id()),
                            redemption_id: id,
                            counter: counter.counter.to_owned(),
                            counter_id: counter.counter_id.clone(),
                            quantity: counter.quantity,
                        })
                        .exec()
                        .await?;
                }
                for (promotion_id, org_id) in exhausted_budgets {
                    self.outbox
                        .record(
                            &transaction,
                            tenant,
                            Actor::system(),
                            events::promotion_subject(promotion_id),
                            &events::BudgetExhausted(Change::created(events::PromotionRef {
                                id: promotion_id,
                                org_id,
                            })),
                        )
                        .await?;
                }
                transaction.commit().await?;
                Ok(Some(id))
            })
            .await?;
        let Some(_) = created else {
            // Một request khác cùng `order_id` vừa giữ xong.
            let existing = self
                .redemption_row(tenant, request.order_id)
                .await?
                .ok_or_else(redemption_not_found)?;
            return replay(&existing, request_fingerprint, request.order_id);
        };
        let row = self
            .redemption_row(tenant, request.order_id)
            .await?
            .ok_or_else(redemption_not_found)?;
        Ok(Submitted::Created(present(&row)?))
    }

    pub(crate) async fn redemption_row(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
    ) -> Result<Option<redemption::Model>, Error> {
        // Đọc qua transaction ghi (không qua kết nối đọc): vừa giữ xong ở request khác thì thấy ngay, kể cả khi
        // kết nối đọc là read replica còn trễ.
        let rows = crate::service::read_fresh(
            tenant,
            Cond::all().with(redemption::Model::ORDER_ID.eq(order_id)),
        )
        .await?;
        Ok(rows.into_iter().next())
    }

    /// Giữ → đã dùng.
    pub(crate) async fn confirm(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
    ) -> Result<Redemption, Error> {
        let database = tenant.db();
        database
            .write_with_retry(move || async move {
                let transaction = database.begin_write().await?;
                let row = transaction
                    .find::<redemption::Model>()
                    .filter(redemption::Model::ORDER_ID.eq(order_id))
                    .one()
                    .await?
                    .ok_or_else(redemption_not_found)?;
                match row.status.as_str() {
                    "confirmed" => return present(&row),
                    "held" => {}
                    _ => return Err(redemption_expired()),
                }
                let at = now();
                let changed = transaction
                    .update::<redemption::Model>()
                    .set(redemption::Model::STATUS, "confirmed".to_owned())
                    .set(redemption::Model::UPDATED_AT, at)
                    .filter(redemption::Model::ID.eq(row.id))
                    .filter(redemption::Model::STATUS.eq("held".to_owned()))
                    .filter(redemption::Model::EXPIRES_AT.gt(Some(at)))
                    .exec()
                    .await?;
                if changed == 0 {
                    return Err(redemption_expired());
                }
                let holds = holds_of(&transaction, row.id).await?;
                for found in holds.iter().filter(|found| found.counter == "voucher") {
                    let voucher_id = first_uuid(&found.counter_id);
                    transaction
                        .update::<voucher::Model>()
                        .set(voucher::Model::STATUS, "used".to_owned())
                        .set(voucher::Model::UPDATED_AT, at)
                        .filter(voucher::Model::ID.eq(voucher_id))
                        .filter(voucher::Model::STATUS.eq("held".to_owned()))
                        .exec()
                        .await?;
                    self.outbox
                        .record(
                            &transaction,
                            tenant,
                            Actor::system(),
                            Some(format!("promotions.voucher:{voucher_id}")),
                            &events::VoucherUsed(Change::created(events::VoucherUsedSnapshot {
                                id: voucher_id,
                                org_id: row.org_id,
                                order_id,
                            })),
                        )
                        .await?;
                }
                let redemption = present(&row)?;
                record_stats(&transaction, tenant, &row, &redemption, 1).await?;
                self.outbox
                    .record(
                        &transaction,
                        tenant,
                        Actor::system(),
                        Some(format!("promotions.redemption:{}", row.id)),
                        &events::RedemptionConfirmed(Change::created(
                            events::RedemptionConfirmedSnapshot {
                                order_id,
                                org_id: row.org_id,
                                total_discount: redemption.evaluation.total_discount,
                                promotions: redemption
                                    .evaluation
                                    .applied
                                    .iter()
                                    .map(|found| found.promotion_id)
                                    .collect(),
                            },
                        )),
                    )
                    .await?;
                transaction.commit().await?;
                let mut confirmed = redemption;
                confirmed.status = RedemptionStatus::Confirmed;
                confirmed.expires_at = None;
                Ok(confirmed)
            })
            .await
    }

    /// Trả lượt của đơn: đang giữ → trả mọi bộ đếm; đã xác nhận → trả lượt của chương trình cho
    /// phép (`return_usage_on_cancel`) và đưa voucher còn hạn về ví. Gọi lại: trả như cũ.
    pub(crate) async fn release(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        expired: bool,
    ) -> Result<Option<Redemption>, Error> {
        let database = tenant.db();
        database
            .write_with_retry(move || async move {
                let transaction = database.begin_write().await?;
                let Some(row) = transaction
                    .find::<redemption::Model>()
                    .filter(redemption::Model::ORDER_ID.eq(order_id))
                    .one()
                    .await?
                else {
                    return Ok(None);
                };
                let was_confirmed = match row.status.as_str() {
                    "held" => false,
                    "confirmed" if !expired => true,
                    _ => return Ok(Some(present(&row)?)),
                };
                let at = now();
                let next = if expired { "expired" } else { "released" };
                // Đổi có điều kiện: hai lần `release` đua nhau chỉ một lần trả bộ đếm.
                let changed = transaction
                    .update::<redemption::Model>()
                    .set(redemption::Model::STATUS, next.to_owned())
                    .set(redemption::Model::UPDATED_AT, at)
                    .filter(redemption::Model::ID.eq(row.id))
                    .filter(redemption::Model::STATUS.eq(row.status.clone()))
                    .exec()
                    .await?;
                if changed == 0 {
                    // Lần trả khác vừa xong trước: trả trạng thái mới, không cộng lại lần nữa.
                    let fresh = transaction
                        .find::<redemption::Model>()
                        .filter(redemption::Model::ID.eq(row.id))
                        .one()
                        .await?;
                    return fresh.as_ref().map(present).transpose();
                }
                let redemption = present(&row)?;
                let keep_usage: Vec<Uuid> = if was_confirmed {
                    redemption
                        .evaluation
                        .applied
                        .iter()
                        .filter(|found| !found.return_usage_on_cancel)
                        .map(|found| found.promotion_id)
                        .collect()
                } else {
                    Vec::new()
                };
                let holds = holds_of(&transaction, row.id).await?;
                for found in &holds {
                    give_back(&transaction, found, &keep_usage, at).await?;
                }
                if was_confirmed {
                    record_stats(&transaction, tenant, &row, &redemption, -1).await?;
                }
                self.outbox
                    .record(
                        &transaction,
                        tenant,
                        Actor::system(),
                        Some(format!("promotions.redemption:{}", row.id)),
                        &events::RedemptionReleased(Change::created(
                            events::RedemptionReleasedSnapshot {
                                order_id,
                                org_id: row.org_id,
                                status: next.to_owned(),
                                was_confirmed,
                            },
                        )),
                    )
                    .await?;
                transaction.commit().await?;
                let mut released = redemption;
                released.status =
                    if expired { RedemptionStatus::Expired } else { RedemptionStatus::Released };
                released.expires_at = None;
                Ok(Some(released))
            })
            .await
    }

    /// Job `promotions.expire_holds`: lượt giữ quá hạn → `expired`, trả bộ đếm.
    pub(crate) async fn expire_holds(&self, tenant: &TenantContext) -> Result<u64, Error> {
        let due = tenant
            .db()
            .read()
            .find::<redemption::Model>()
            .filter(redemption::Model::STATUS.eq("held".to_owned()))
            .filter(redemption::Model::EXPIRES_AT.lte(Some(now())))
            .order_asc(redemption::Model::EXPIRES_AT)
            .all()
            .await?;
        let mut count = 0;
        for row in due {
            if self.release(tenant, row.order_id, true).await?.is_some() {
                count += 1;
            }
        }
        Ok(count)
    }
}

fn replay(
    existing: &redemption::Model,
    fingerprint: &str,
    order_id: Uuid,
) -> Result<Submitted<Redemption>, Error> {
    if existing.request_fingerprint == fingerprint {
        Ok(Submitted::Replayed(present(existing)?))
    } else {
        Err(Error::conflict(
            "promotions.reference_reused",
            "Order `{order_id}` already holds promotion usage for a different cart.",
        )
        .with_param("order_id", order_id))
    }
}

fn first_uuid(text: &str) -> Uuid {
    text.split('|').next().and_then(|part| part.parse().ok()).unwrap_or_default()
}

fn part_uuid(text: &str, index: usize) -> Uuid {
    text.split('|').nth(index).and_then(|part| part.parse().ok()).unwrap_or_default()
}

async fn holds_of(transaction: &TenantTx, redemption_id: Uuid) -> Result<Vec<hold::Model>, Error> {
    transaction
        .find::<hold::Model>()
        .filter(hold::Model::REDEMPTION_ID.eq(redemption_id))
        .order_asc(hold::Model::COUNTER)
        .order_asc(hold::Model::COUNTER_ID)
        .all()
        .await
}

/// Ngân sách của chương trình đã dùng hết chưa (để phát event).
/// Chương trình `id` đã dùng hết ngân sách thì trả đơn vị của nó (cho event), chưa hết: `None`.
async fn budget_full(transaction: &TenantTx, id: Uuid) -> Result<Option<Uuid>, Error> {
    let row =
        transaction.find::<promotion::Model>().filter(promotion::Model::ID.eq(id)).one().await?;
    Ok(row
        .filter(|row| row.budget_minor.is_some_and(|budget| row.budget_used_minor >= budget))
        .map(|row| row.org_id))
}

/// `SET column = column + delta` trên các dòng khớp `filter`, chỉ khi kết quả nằm trong `bounds` (một câu `UPDATE`,
/// không đọc trước: trên Postgres hai lần trừ cùng lúc xếp hàng trên dòng, bên sau xét lại điều kiện trên giá trị
/// mới). Số dòng đã đổi; `0` = không có dòng hay vượt cận.
async fn adjust<R: autoxide_kernel::db::Record<Scope = autoxide_kernel::db::Tenant>>(
    transaction: &TenantTx,
    column: Col<R, i64>,
    filter: Cond<R>,
    delta: i64,
    bounds: Bounds,
) -> Result<u64, Error> {
    transaction.update::<R>().adjust(column, delta, bounds).filter(filter).exec().await
}

/// Cộng một bộ đếm trong transaction; `false` khi vượt giới hạn (đọc trong cùng transaction).
async fn take(
    transaction: &TenantTx,
    tenant: &TenantContext,
    counter: &Counter,
    request: &ReserveRequest,
) -> Result<bool, Error> {
    let pid = counter.promotion;
    let quantity = counter.quantity;
    let row =
        transaction.find::<promotion::Model>().filter(promotion::Model::ID.eq(pid)).one().await?;
    let Some(program) = row else { return Ok(false) };
    let changed = match counter.counter {
        "promotion" => {
            let ceiling = program.usage_limit.unwrap_or(i64::MAX);
            adjust(
                transaction,
                promotion::Model::USAGE_COUNT,
                promotion::Model::ID.eq(pid),
                quantity,
                Bounds::new(0, ceiling),
            )
            .await?
        }
        "budget" => {
            let ceiling = program.budget_minor.unwrap_or(i64::MAX);
            adjust(
                transaction,
                promotion::Model::BUDGET_USED_MINOR,
                promotion::Model::ID.eq(pid),
                quantity,
                Bounds::new(0, ceiling),
            )
            .await?
        }
        "daily" => {
            let day = counter.counter_id.split('|').nth(1).unwrap_or_default().to_owned();
            transaction
                .insert(daily_usage::Model {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    promotion_id: pid,
                    day: day.clone(),
                    used: 0,
                })
                .on_conflict_do_nothing([
                    daily_usage::Model::TENANT_ID.key(),
                    daily_usage::Model::PROMOTION_ID.key(),
                    daily_usage::Model::DAY.key(),
                ])
                .exec()
                .await?;
            adjust(
                transaction,
                daily_usage::Model::USED,
                Cond::all()
                    .with(daily_usage::Model::PROMOTION_ID.eq(pid))
                    .with(daily_usage::Model::DAY.eq(day)),
                quantity,
                Bounds::new(0, program.daily_usage_limit.unwrap_or(i64::MAX)),
            )
            .await?
        }
        "customer" => {
            let mut parts = counter.counter_id.splitn(4, '|');
            let (_, subject, period, key) =
                (parts.next(), parts.next(), parts.next(), parts.next());
            let (subject, period, key) = (
                subject.unwrap_or("-").to_owned(),
                period.unwrap_or_default().to_owned(),
                key.unwrap_or_default().to_owned(),
            );
            let ceiling = if subject == "-" {
                program.per_customer_limit.unwrap_or(i64::MAX)
            } else {
                let variant: Uuid = subject.parse().unwrap_or_default();
                transaction
                    .find::<flash_item::Model>()
                    .filter(flash_item::Model::PROMOTION_ID.eq(pid))
                    .filter(flash_item::Model::VARIANT_ID.eq(variant))
                    .one()
                    .await?
                    .and_then(|item| item.per_customer_quantity_limit)
                    .unwrap_or(i64::MAX)
            };
            transaction
                .insert(customer_usage::Model {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    promotion_id: pid,
                    subject: subject.clone(),
                    buyer_key: key.clone(),
                    period_key: period.clone(),
                    used: 0,
                })
                .on_conflict_do_nothing([
                    customer_usage::Model::TENANT_ID.key(),
                    customer_usage::Model::PROMOTION_ID.key(),
                    customer_usage::Model::SUBJECT.key(),
                    customer_usage::Model::BUYER_KEY.key(),
                    customer_usage::Model::PERIOD_KEY.key(),
                ])
                .exec()
                .await?;
            adjust(
                transaction,
                customer_usage::Model::USED,
                Cond::all()
                    .with(customer_usage::Model::PROMOTION_ID.eq(pid))
                    .with(customer_usage::Model::SUBJECT.eq(subject))
                    .with(customer_usage::Model::BUYER_KEY.eq(key))
                    .with(customer_usage::Model::PERIOD_KEY.eq(period)),
                quantity,
                Bounds::new(0, ceiling),
            )
            .await?
        }
        "flash" => {
            let variant = part_uuid(&counter.counter_id, 1);
            let item = transaction
                .find::<flash_item::Model>()
                .filter(flash_item::Model::PROMOTION_ID.eq(pid))
                .filter(flash_item::Model::VARIANT_ID.eq(variant))
                .one()
                .await?;
            let Some(item) = item else { return Ok(false) };
            adjust(
                transaction,
                flash_item::Model::QUANTITY_USED,
                flash_item::Model::ID.eq(item.id),
                quantity,
                Bounds::new(0, item.quantity_limit.unwrap_or(i64::MAX)),
            )
            .await?
        }
        "gift" => {
            let variant = part_uuid(&counter.counter_id, 1);
            let gift = transaction
                .find::<gift_option::Model>()
                .filter(gift_option::Model::PROMOTION_ID.eq(pid))
                .filter(gift_option::Model::VARIANT_ID.eq(variant))
                .one()
                .await?;
            let Some(gift) = gift else { return Ok(false) };
            adjust(
                transaction,
                gift_option::Model::QUANTITY_USED,
                gift_option::Model::ID.eq(gift.id),
                quantity,
                Bounds::new(0, gift.stock_limit.unwrap_or(i64::MAX)),
            )
            .await?
        }
        "code" => {
            let code_id = first_uuid(&counter.counter_id);
            let found =
                transaction.find::<code::Model>().filter(code::Model::ID.eq(code_id)).one().await?;
            let Some(found) = found else { return Ok(false) };
            adjust(
                transaction,
                code::Model::USAGE_COUNT,
                code::Model::ID.eq(code_id),
                quantity,
                Bounds::new(0, found.usage_limit.unwrap_or(i64::MAX)),
            )
            .await?
        }
        "voucher" => {
            let voucher_id = first_uuid(&counter.counter_id);
            let Some(buyer) = request.cart.buyer_id else { return Ok(false) };
            // Đổi có điều kiện: chỉ voucher còn `available` của đúng người mua; hai đơn đua nhau thì một bên 0 dòng.
            transaction
                .update::<voucher::Model>()
                .set(voucher::Model::STATUS, "held".to_owned())
                .set(voucher::Model::USED_ORDER_ID, Some(request.order_id))
                .set(voucher::Model::UPDATED_AT, now())
                .filter(voucher::Model::ID.eq(voucher_id))
                .filter(voucher::Model::STATUS.eq("available".to_owned()))
                .filter(voucher::Model::HOLDER_USER_ID.eq(Some(buyer)))
                .exec()
                .await?
        }
        _ => 0,
    };
    Ok(changed > 0)
}

/// Trả một bộ đếm (giữ lượt của chương trình trong `keep_usage`; voucher còn hạn về ví).
async fn give_back(
    transaction: &TenantTx,
    found: &hold::Model,
    keep_usage: &[Uuid],
    at: Timestamp,
) -> Result<(), Error> {
    let quantity = -found.quantity;
    let pid = match found.counter.as_str() {
        "code" | "voucher" => part_uuid(&found.counter_id, 1),
        _ => first_uuid(&found.counter_id),
    };
    if found.counter == "voucher" {
        let voucher_id = first_uuid(&found.counter_id);
        // Voucher về ví nếu còn hạn, không thì hết hạn.
        for (status, still_valid) in [("available", true), ("expired", false)] {
            let expiry = if still_valid {
                voucher::Model::EXPIRES_AT.gt(at)
            } else {
                voucher::Model::EXPIRES_AT.lte(at)
            };
            transaction
                .update::<voucher::Model>()
                .set(voucher::Model::STATUS, status.to_owned())
                .set(voucher::Model::USED_ORDER_ID, None)
                .set(voucher::Model::UPDATED_AT, at)
                .filter(voucher::Model::ID.eq(voucher_id))
                .filter(voucher::Model::STATUS.is_in(["held".to_owned(), "used".to_owned()]))
                .filter(expiry)
                .exec()
                .await?;
        }
        return Ok(());
    }
    if keep_usage.contains(&pid) {
        return Ok(());
    }
    match found.counter.as_str() {
        "promotion" | "budget" => {
            let column = if found.counter == "promotion" {
                promotion::Model::USAGE_COUNT
            } else {
                promotion::Model::BUDGET_USED_MINOR
            };
            adjust(
                transaction,
                column,
                promotion::Model::ID.eq(pid),
                quantity,
                Bounds::NON_NEGATIVE,
            )
            .await?;
        }
        "daily" => {
            let day = found.counter_id.split('|').nth(1).unwrap_or_default().to_owned();
            adjust(
                transaction,
                daily_usage::Model::USED,
                Cond::all()
                    .with(daily_usage::Model::PROMOTION_ID.eq(pid))
                    .with(daily_usage::Model::DAY.eq(day)),
                quantity,
                Bounds::NON_NEGATIVE,
            )
            .await?;
        }
        "customer" => {
            let mut parts = found.counter_id.splitn(4, '|');
            let (_, subject, period, key) =
                (parts.next(), parts.next(), parts.next(), parts.next());
            adjust(
                transaction,
                customer_usage::Model::USED,
                Cond::all()
                    .with(customer_usage::Model::PROMOTION_ID.eq(pid))
                    .with(customer_usage::Model::SUBJECT.eq(subject.unwrap_or("-").to_owned()))
                    .with(
                        customer_usage::Model::PERIOD_KEY.eq(period.unwrap_or_default().to_owned()),
                    )
                    .with(customer_usage::Model::BUYER_KEY.eq(key.unwrap_or_default().to_owned())),
                quantity,
                Bounds::NON_NEGATIVE,
            )
            .await?;
        }
        "flash" => {
            let variant = part_uuid(&found.counter_id, 1);
            adjust(
                transaction,
                flash_item::Model::QUANTITY_USED,
                Cond::all()
                    .with(flash_item::Model::PROMOTION_ID.eq(pid))
                    .with(flash_item::Model::VARIANT_ID.eq(variant)),
                quantity,
                Bounds::NON_NEGATIVE,
            )
            .await?;
        }
        "gift" => {
            let variant = part_uuid(&found.counter_id, 1);
            adjust(
                transaction,
                gift_option::Model::QUANTITY_USED,
                Cond::all()
                    .with(gift_option::Model::PROMOTION_ID.eq(pid))
                    .with(gift_option::Model::VARIANT_ID.eq(variant)),
                quantity,
                Bounds::NON_NEGATIVE,
            )
            .await?;
        }
        "code" => {
            adjust(
                transaction,
                code::Model::USAGE_COUNT,
                code::Model::ID.eq(first_uuid(&found.counter_id)),
                quantity,
                Bounds::NON_NEGATIVE,
            )
            .await?;
        }
        _ => {}
    }
    Ok(())
}

/// Cộng (`sign` = 1) hay trừ (−1) số liệu ngày của mỗi chương trình đã áp, cùng transaction.
async fn record_stats(
    transaction: &TenantTx,
    tenant: &TenantContext,
    row: &redemption::Model,
    redemption: &Redemption,
    sign: i64,
) -> Result<(), Error> {
    let mut by_program: BTreeMap<Uuid, (i64, i64, i64)> = BTreeMap::new();
    for line in &redemption.evaluation.lines {
        let entry = by_program.entry(line.promotion_id).or_default();
        entry.0 += line.amount.minor();
        for share in &line.funding {
            if share.payer_kind == crate::api::PayerKind::Platform {
                entry.1 += share.amount.minor();
            } else {
                entry.2 += share.amount.minor();
            }
        }
    }
    for found in &redemption.evaluation.shipping {
        let entry = by_program.entry(found.promotion_id).or_default();
        entry.0 += found.amount.minor();
        for share in &found.funding {
            if share.payer_kind == crate::api::PayerKind::Platform {
                entry.1 += share.amount.minor();
            } else {
                entry.2 += share.amount.minor();
            }
        }
    }
    for applied in &redemption.evaluation.applied {
        by_program.entry(applied.promotion_id).or_default();
    }
    for (promotion_id, (discount, platform, seller)) in by_program {
        transaction
            .insert(stats::Model {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                promotion_id,
                day: row.day.clone(),
                redemptions: 0,
                discount_minor: 0,
                order_value_minor: 0,
                platform_funded_minor: 0,
                seller_funded_minor: 0,
            })
            .on_conflict_do_nothing([
                stats::Model::TENANT_ID.key(),
                stats::Model::PROMOTION_ID.key(),
                stats::Model::DAY.key(),
            ])
            .exec()
            .await?;
        // Số liệu thống kê: cộng / trừ không cận (chỉ chặn tràn `i64`).
        transaction
            .update::<stats::Model>()
            .adjust(stats::Model::REDEMPTIONS, sign, Bounds::ANY)
            .adjust(stats::Model::DISCOUNT_MINOR, sign * discount, Bounds::ANY)
            .adjust(stats::Model::ORDER_VALUE_MINOR, sign * row.order_value_minor, Bounds::ANY)
            .adjust(stats::Model::PLATFORM_FUNDED_MINOR, sign * platform, Bounds::ANY)
            .adjust(stats::Model::SELLER_FUNDED_MINOR, sign * seller, Bounds::ANY)
            .filter(stats::Model::PROMOTION_ID.eq(promotion_id))
            .filter(stats::Model::DAY.eq(row.day.clone()))
            .exec()
            .await?;
    }
    Ok(())
}

impl PromotionsService {
    /// Một trang lượt giữ trong phạm vi `promotions.read` của người gọi.
    pub(crate) async fn redemptions(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        order_id: Option<Uuid>,
        status: Option<String>,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<redemption::Model>, Error> {
        let mut condition = Cond::all().with(principal.scope(
            &crate::permissions::READ,
            redemption::Model::ORG_ID,
            None::<Col<redemption::Model, Uuid>>,
        )?);
        if let Some(order) = order_id {
            condition = condition.with(redemption::Model::ORDER_ID.eq(order));
        }
        if let Some(status) = status {
            condition = condition.with(redemption::Model::STATUS.eq(status));
        }
        tenant
            .db()
            .read()
            .find::<redemption::Model>()
            .filter(condition)
            .page(redemption::Model::ID, page)
            .await
    }

    /// Gỡ kẹt bằng tay: trả lượt giữ `id` như khi huỷ đơn (`promotions.publish` ở cửa hàng).
    pub(crate) async fn release_by_id(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        id: Uuid,
    ) -> Result<Redemption, Error> {
        // Kiểm quyền ghi trong transaction ghi: `writable` khoá nút tổ chức (`FOR SHARE`, nút không bị
        // khoá trong lúc ghi), Postgres cấm khoá trên kết nối đọc. `release` mở transaction riêng của nó.
        let check = tenant.db().begin_write().await?;
        let row = check
            .find::<redemption::Model>()
            .filter(redemption::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(redemption_not_found)?;
        crate::service::writable(
            principal,
            &check,
            &crate::permissions::PUBLISH,
            row.org_id,
            redemption_not_found,
        )
        .await?;
        check.commit().await?;
        self.release(tenant, row.order_id, false).await?.ok_or_else(redemption_not_found)
    }
}

#[cfg(test)]
mod tests {
    use super::{Period, period_key};
    use autoxide_kernel::time::Date;

    #[test]
    fn khoa_ky_theo_ngay_tuan_thang() {
        let day = Date::new(2026, 11, 18).unwrap();
        assert_eq!(period_key(Period::Lifetime, day), "lifetime");
        assert_eq!(period_key(Period::Day, day), "2026-11-18");
        assert_eq!(period_key(Period::Week, day), "2026-W47");
        assert_eq!(period_key(Period::Month, day), "2026-11");
    }

    // Tuần ISO ở hai đầu năm: thứ Năm của tuần quyết định năm.
    #[test]
    fn tuan_iso_o_dau_va_cuoi_nam() {
        let week = |y, m, d| period_key(Period::Week, Date::new(y, m, d).unwrap());
        assert_eq!(week(2026, 1, 1), "2026-W01"); // thứ Năm
        assert_eq!(week(2027, 1, 1), "2026-W53"); // thứ Sáu: còn thuộc tuần cuối năm trước
        assert_eq!(week(2024, 12, 30), "2025-W01"); // thứ Hai: đã thuộc tuần 1 năm sau
        assert_eq!(week(2021, 1, 3), "2020-W53"); // Chủ nhật
        assert_eq!(week(2026, 12, 28), "2026-W53");
    }
}
