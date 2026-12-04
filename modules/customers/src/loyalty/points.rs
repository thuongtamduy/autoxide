//! Lô điểm, sổ điểm và số dư (bước 47 mục 3).
//!
//! - Tích: một lô mới (`source_ref` unique — event nhận lại không tích hai lần), cộng số dư.
//! - Tiêu ngay (điều chỉnh âm, đổi lấy voucher, thu hồi khi hoàn): trừ số dư bằng `adjust` của lớp `db`
//!   TRƯỚC (thất bại → `customers.insufficient_points` trước khi đụng lô), rồi khoá các lô theo `id`
//!   (cùng thứ tự ở mọi transaction — không deadlock) và tiêu lô hết hạn sớm nhất trước.
//! - Hết hạn: job hằng ngày, phần chưa giữ của lô quá hạn.

use autoxide_kernel::db::{Bounds, Col, Expr, Handle, InTenant, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::ledger::{BREAKAGE, EXPENSE, LIABILITY, Line};
use super::{current_rule, current_tiers, expiry_after, mul_div};
use crate::entity::{order_fact, points_balance, points_entry, points_lot, profile};
use crate::events::{
    PointsAdjusted, PointsEarned, PointsExpired, PointsExpiredSnapshot, PointsSnapshot,
};
use crate::profiles::subject;
use crate::service::{CustomersService, now};
use autoxide_kernel::event::Change;

/// Một phần của lô bị tiêu: lô, số điểm, giá trị một điểm lúc tích.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) struct Taken {
    pub lot_id: Uuid,
    pub points: i64,
    pub value: i64,
}

/// Đơn vị của hồ sơ `profile_id` (đọc trong cùng transaction) cho payload event điểm: lô điểm không
/// giữ đơn vị. Hồ sơ không còn → `None` (payload ghi `null`).
pub(crate) async fn profile_org(
    transaction: &TenantTx,
    profile_id: Uuid,
) -> Result<Option<Uuid>, Error> {
    Ok(transaction
        .find::<profile::Model>()
        .filter(profile::Model::ID.eq(profile_id))
        .select((profile::Model::ORG_ID,))
        .limit(1)
        .all()
        .await?
        .into_iter()
        .next()
        .map(|(org_id,)| org_id))
}

/// Lô mới.
pub(crate) struct NewLot<'a> {
    pub profile_id: Uuid,
    pub points: i64,
    pub value: i64,
    pub currency: &'a str,
    pub valid_months: i32,
    /// Khoá chống tích hai lần, vd `orders:<id>:earn`.
    pub source_ref: String,
    /// `earn`, `adjust` hay `restore`.
    pub kind: &'static str,
    pub actor: Actor,
    pub reason: Option<String>,
}

pub(crate) fn insufficient(available: i64, requested: i64) -> Error {
    Error::new(
        ErrorKind::Conflict,
        "customers.insufficient_points",
        "Not enough points: {available} available, {requested} requested.",
    )
    .with_param("available", available)
    .with_param("requested", requested)
}

impl CustomersService {
    pub(crate) async fn ensure_balance(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        profile_id: Uuid,
    ) -> Result<(), Error> {
        transaction
            .insert(points_balance::Model {
                tenant_id: TenantKey::new(tenant.id()),
                profile_id,
                balance: 0,
                held: 0,
                updated_at: now(),
            })
            .on_conflict_do_nothing([
                points_balance::Model::TENANT_ID.key(),
                points_balance::Model::PROFILE_ID.key(),
            ])
            .exec()
            .await?;
        Ok(())
    }

    /// Cộng / trừ cột `column` (`BALANCE` hay `HELD`) của số dư (không âm): một câu `UPDATE` có điều
    /// kiện, vượt cận thì 0 dòng đổi. Trả `false` khi không đủ.
    pub(crate) async fn adjust_balance(
        &self,
        transaction: &TenantTx,
        profile_id: Uuid,
        column: Col<points_balance::Model, i64>,
        delta: i64,
    ) -> Result<bool, Error> {
        let changed = transaction
            .update::<points_balance::Model>()
            .adjust(column, delta, Bounds::NON_NEGATIVE)
            .filter(points_balance::Model::PROFILE_ID.eq(profile_id))
            .exec()
            .await?;
        Ok(changed == 1)
    }

    /// Số dư hiện tại (dùng được, đang giữ).
    pub(crate) async fn balance_of<H: Handle<Access = InTenant>>(
        &self,
        db: &H,
        profile_id: Uuid,
    ) -> Result<(i64, i64), Error> {
        let row = db
            .find::<points_balance::Model>()
            .filter(points_balance::Model::PROFILE_ID.eq(profile_id))
            .one()
            .await?;
        Ok(row.map_or((0, 0), |row| (row.balance, row.held)))
    }

    /// Ghi một dòng sổ điểm.
    #[expect(clippy::too_many_arguments, reason = "một dòng sổ điểm có chừng đó trường")]
    pub(crate) async fn record_entry(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        profile_id: Uuid,
        lot_id: Option<Uuid>,
        kind: &str,
        points: i64,
        value_minor: i64,
        currency: &str,
        reference: &str,
        reason: Option<String>,
        actor: Actor,
    ) -> Result<Uuid, Error> {
        let id = Uuid::now_v7();
        transaction
            .insert(points_entry::Model {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                profile_id,
                lot_id,
                lot_key: lot_id.map(|id| id.to_string()).unwrap_or_default(),
                kind: kind.to_owned(),
                points,
                value_minor,
                currency: currency.to_owned(),
                reference: reference.to_owned(),
                reason,
                actor_id: actor.user_id,
                created_at: now(),
            })
            .exec()
            .await?;
        Ok(id)
    }

    /// Tạo lô mới; `None` khi `source_ref` đã có lô (gọi lại không tích thêm).
    pub(crate) async fn add_lot(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        lot: NewLot<'_>,
    ) -> Result<Option<Uuid>, Error> {
        if lot.points <= 0 {
            return Ok(None);
        }
        let id = Uuid::now_v7();
        let at = now();
        let inserted = transaction
            .insert(points_lot::Model {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                profile_id: lot.profile_id,
                earned: lot.points,
                remaining: lot.points,
                held: 0,
                value_minor_per_point: lot.value,
                currency: lot.currency.to_owned(),
                expires_at: expiry_after(at, lot.valid_months),
                source_ref: lot.source_ref.clone(),
                created_at: at,
            })
            .on_conflict_do_nothing([
                points_lot::Model::TENANT_ID.key(),
                points_lot::Model::SOURCE_REF.key(),
            ])
            .exec()
            .await?;
        if inserted == 0 {
            return Ok(None);
        }
        self.ensure_balance(transaction, tenant, lot.profile_id).await?;
        self.adjust_balance(
            transaction,
            lot.profile_id,
            points_balance::Model::BALANCE,
            lot.points,
        )
        .await?;
        let value = lot.points.saturating_mul(lot.value);
        let entry = self
            .record_entry(
                transaction,
                tenant,
                lot.profile_id,
                Some(id),
                lot.kind,
                lot.points,
                value,
                lot.currency,
                &lot.source_ref,
                lot.reason.clone(),
                lot.actor,
            )
            .await?;
        self.queue_posting(
            transaction,
            tenant,
            format!("customers:points:{entry}"),
            "Loyalty points earned",
            lot.currency,
            vec![Line::debit(EXPENSE, value), Line::credit(LIABILITY, value)],
        )
        .await?;
        let org_id = profile_org(transaction, lot.profile_id).await?;
        let payload = PointsSnapshot {
            profile_id: lot.profile_id,
            org_id,
            points: lot.points,
            source: lot.kind.to_owned(),
        };
        if lot.kind == "adjust" {
            self.outbox
                .record(
                    transaction,
                    tenant,
                    lot.actor,
                    Some(subject(lot.profile_id)),
                    &PointsAdjusted(Change::created(payload)),
                )
                .await?;
        } else {
            self.outbox
                .record(
                    transaction,
                    tenant,
                    lot.actor,
                    Some(subject(lot.profile_id)),
                    &PointsEarned(Change::created(payload)),
                )
                .await?;
        }
        Ok(Some(id))
    }

    /// Khoá các lô còn điểm chưa giữ của hồ sơ (theo `id`), trả theo thứ tự tiêu: hết hạn sớm
    /// nhất trước.
    pub(crate) async fn lock_lots(
        &self,
        transaction: &TenantTx,
        profile_id: Uuid,
    ) -> Result<Vec<points_lot::Model>, Error> {
        let mut lots = transaction
            .find::<points_lot::Model>()
            .filter(points_lot::Model::PROFILE_ID.eq(profile_id))
            .filter(points_lot::Model::REMAINING.expr().gt(points_lot::Model::HELD))
            .for_update()
            .order_asc(points_lot::Model::ID)
            .all()
            .await?;
        lots.sort_by(|a, b| a.expires_at.cmp(&b.expires_at).then(a.id.cmp(&b.id)));
        Ok(lots)
    }

    /// Chia `points` cho các lô theo thứ tự tiêu (đã khoá).
    pub(crate) fn allocate(lots: &[points_lot::Model], points: i64) -> Result<Vec<Taken>, Error> {
        let mut left = points;
        let mut taken = Vec::new();
        for lot in lots {
            if left == 0 {
                break;
            }
            let free = lot.remaining - lot.held;
            let take = Ord::min(free, left);
            if take > 0 {
                taken.push(Taken {
                    lot_id: lot.id,
                    points: take,
                    value: lot.value_minor_per_point,
                });
                left -= take;
            }
        }
        if left > 0 {
            return Err(Error::internal("points balance and lots disagree"));
        }
        Ok(taken)
    }

    /// Tiêu ngay `points` điểm (điều chỉnh âm, đổi voucher, thu hồi): trừ số dư rồi lô. Ghi một
    /// dòng sổ mỗi lô với `kind`, `reference`. Trả các phần đã tiêu.
    #[expect(clippy::too_many_arguments, reason = "tiêu điểm cần chừng đó ngữ cảnh")]
    pub(crate) async fn spend_now(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        profile_id: Uuid,
        points: i64,
        kind: &str,
        reference: &str,
        reason: Option<String>,
        actor: Actor,
    ) -> Result<Vec<Taken>, Error> {
        self.ensure_balance(transaction, tenant, profile_id).await?;
        if !self
            .adjust_balance(transaction, profile_id, points_balance::Model::BALANCE, -points)
            .await?
        {
            let (available, _) = self.balance_of(transaction, profile_id).await?;
            return Err(insufficient(available, points));
        }
        let lots = self.lock_lots(transaction, profile_id).await?;
        let taken = Self::allocate(&lots, points)?;
        for part in &taken {
            transaction
                .update::<points_lot::Model>()
                .set_expr(
                    points_lot::Model::REMAINING,
                    points_lot::Model::REMAINING.expr() - Expr::value(part.points),
                )
                .filter(points_lot::Model::ID.eq(part.lot_id))
                .exec()
                .await?;
            let currency = lots
                .iter()
                .find(|lot| lot.id == part.lot_id)
                .map_or("VND", |lot| lot.currency.as_str());
            self.record_entry(
                transaction,
                tenant,
                profile_id,
                Some(part.lot_id),
                kind,
                -part.points,
                -part.points.saturating_mul(part.value),
                currency,
                reference,
                reason.clone(),
                actor,
            )
            .await?;
        }
        Ok(taken)
    }

    /// Tích điểm cho đơn vừa hoàn tất (gọi trong transaction của `facts`): theo quy tắc hiện hành
    /// và hệ số hạng của hồ sơ, trên tiền hàng đã trả trừ phần hoàn.
    pub(crate) async fn earn_for_order(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        fact: &order_fact::Model,
    ) -> Result<(), Error> {
        let at = now();
        let Some(rule) = current_rule(transaction, at).await? else { return Ok(()) };
        if rule.currency != fact.currency || rule.earn_per_minor <= 0 {
            return Ok(());
        }
        let base = Ord::max(fact.net_minor - fact.refunded_minor, 0);
        let mut points = (base / rule.earn_per_minor).saturating_mul(rule.points_per_unit);
        let tier_code = transaction
            .find::<profile::Model>()
            .filter(profile::Model::ID.eq(fact.profile_id))
            .one()
            .await?
            .and_then(|row| row.tier_code);
        if let Some(code) = tier_code
            && let Some(tier) =
                current_tiers(transaction, at).await?.into_iter().find(|tier| tier.code == code)
        {
            points = mul_div(points, i64::from(tier.earn_multiplier_bp), 10_000);
        }
        let lot = NewLot {
            profile_id: fact.profile_id,
            points,
            value: rule.point_value_minor,
            currency: &rule.currency,
            valid_months: rule.points_valid_months,
            source_ref: format!("orders:{}:earn", fact.order_id),
            kind: "earn",
            actor: Actor::system(),
            reason: None,
        };
        self.add_lot(transaction, tenant, lot).await?;
        Ok(())
    }

    /// Hoàn tiền đơn đã hoàn tất: thu hồi phần điểm tương ứng của lô đã tích cho đơn — tối đa phần
    /// còn chưa dùng (không làm số dư âm; phần đã tiêu không thu hồi được, đã nằm ở chi phí).
    pub(crate) async fn reverse_for_refund(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        fact: &order_fact::Model,
        refund_id: Uuid,
        amount: i64,
    ) -> Result<(), Error> {
        self.take_back(
            transaction,
            tenant,
            &format!("orders:{}:earn", fact.order_id),
            |lot| mul_div(lot.earned, amount, Ord::max(fact.net_minor, 1)),
            &format!("orders:refund:{refund_id}"),
        )
        .await
    }

    /// Thu hồi điểm của lô mang `source` (`wanted` tính số điểm muốn thu từ lô) — tối đa phần còn
    /// chưa dùng; `entry_ref`: tham chiếu của dòng sổ điểm "reverse".
    pub(crate) async fn take_back(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        source: &str,
        wanted: impl FnOnce(&points_lot::Model) -> i64,
        entry_ref: &str,
    ) -> Result<(), Error> {
        let Some(lot) = transaction
            .find::<points_lot::Model>()
            .filter(points_lot::Model::SOURCE_REF.eq(source.to_owned()))
            .for_update()
            .one()
            .await?
        else {
            return Ok(());
        };
        let wanted = wanted(&lot);
        let free = Ord::max(lot.remaining - lot.held, 0);
        let take = Ord::min(wanted, free);
        if take <= 0 {
            return Ok(());
        }
        if !self
            .adjust_balance(transaction, lot.profile_id, points_balance::Model::BALANCE, -take)
            .await?
        {
            return Ok(());
        }
        transaction
            .update::<points_lot::Model>()
            .set_expr(
                points_lot::Model::REMAINING,
                points_lot::Model::REMAINING.expr() - Expr::value(take),
            )
            .filter(points_lot::Model::ID.eq(lot.id))
            .exec()
            .await?;
        let value = take.saturating_mul(lot.value_minor_per_point);
        let entry = self
            .record_entry(
                transaction,
                tenant,
                lot.profile_id,
                Some(lot.id),
                "reverse",
                -take,
                -value,
                &lot.currency,
                entry_ref,
                None,
                Actor::system(),
            )
            .await?;
        self.queue_posting(
            transaction,
            tenant,
            format!("customers:points:{entry}"),
            "Loyalty points taken back after a refund",
            &lot.currency,
            vec![Line::debit(LIABILITY, value), Line::credit(EXPENSE, value)],
        )
        .await?;
        let org_id = profile_org(transaction, lot.profile_id).await?;
        self.outbox
            .record(
                transaction,
                tenant,
                Actor::system(),
                Some(subject(lot.profile_id)),
                &PointsAdjusted(Change::created(PointsSnapshot {
                    profile_id: lot.profile_id,
                    org_id,
                    points: -take,
                    source: "refund".to_owned(),
                })),
            )
            .await
    }

    /// Hết hạn mọi lô quá hạn của khách (phần chưa giữ). Trả số lô đã xử lý.
    pub(crate) async fn expire_lots(
        &self,
        tenant: &TenantContext,
        at: Timestamp,
    ) -> Result<u64, Error> {
        let db = tenant.db();
        let due: Vec<Uuid> = db
            .read()
            .find::<points_lot::Model>()
            .filter(points_lot::Model::EXPIRES_AT.lte(at))
            .filter(points_lot::Model::REMAINING.expr().gt(points_lot::Model::HELD))
            .order_asc(points_lot::Model::ID)
            .select((points_lot::Model::ID,))
            .all()
            .await?
            .into_iter()
            .map(|(value,)| value)
            .collect();
        let mut done = 0;
        for id in due {
            let transaction = db.begin_write().await?;
            let Some(lot) = transaction
                .find::<points_lot::Model>()
                .filter(points_lot::Model::ID.eq(id))
                .for_update()
                .one()
                .await?
            else {
                continue;
            };
            let expired = lot.remaining - lot.held;
            if expired <= 0 || lot.expires_at > at {
                continue;
            }
            transaction
                .update::<points_lot::Model>()
                .set(points_lot::Model::REMAINING, lot.held)
                .filter(points_lot::Model::ID.eq(lot.id))
                .exec()
                .await?;
            // Số dư luôn gồm phần chưa giữ của lô; trừ không đủ nghĩa là sổ lệch — báo lỗi để
            // transaction rollback, không nuốt.
            if !self
                .adjust_balance(
                    &transaction,
                    lot.profile_id,
                    points_balance::Model::BALANCE,
                    -expired,
                )
                .await?
            {
                return Err(Error::internal("points balance lower than an expiring lot"));
            }
            let value = expired.saturating_mul(lot.value_minor_per_point);
            let entry = self
                .record_entry(
                    &transaction,
                    tenant,
                    lot.profile_id,
                    Some(lot.id),
                    "expire",
                    -expired,
                    -value,
                    &lot.currency,
                    &format!("expire:{}", lot.id),
                    None,
                    Actor::system(),
                )
                .await?;
            self.queue_posting(
                &transaction,
                tenant,
                format!("customers:points:{entry}"),
                "Loyalty points expired",
                &lot.currency,
                vec![Line::debit(LIABILITY, value), Line::credit(BREAKAGE, value)],
            )
            .await?;
            let org_id = profile_org(&transaction, lot.profile_id).await?;
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    Some(subject(lot.profile_id)),
                    &PointsExpired(Change::created(PointsExpiredSnapshot {
                        profile_id: lot.profile_id,
                        org_id,
                        points: expired,
                        lot_id: lot.id,
                    })),
                )
                .await?;
            transaction.commit().await?;
            done += 1;
        }
        Ok(done)
    }
}
