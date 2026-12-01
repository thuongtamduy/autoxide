//! Giữ / xác nhận / trả giá trị của thẻ và số dư cho một đơn, và job dọn chỗ giữ quá hạn, thẻ hết hạn.

use autoxide_kernel::db::{Bounds, Expr, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{gift_card, store_credit, stored_value_hold};
use crate::loyalty::ledger::{Line, PREPAYMENTS};
use crate::service::{CustomersService, now};

use super::{BREAKAGE, CREDIT_LIABILITY, GIFT_CARD, GIFT_LIABILITY, HELD, insufficient};

impl CustomersService {
    /// Giữ giá trị của một công cụ cho đơn `reference`: ghi chỗ giữ trước ("trùng thì bỏ qua" —
    /// gọi lại hay hai lần cùng lúc chỉ giữ một lần), rồi trừ số dư bằng một câu có điều kiện.
    pub(super) async fn hold_value(
        &self,
        tenant: &TenantContext,
        instrument: &'static str,
        id: Uuid,
        reference: &str,
        wanted: Money,
        expires_at: Timestamp,
    ) -> Result<Money, Error> {
        let db = tenant.db();
        let transaction = db.begin_write().await?;
        let inserted = transaction
            .insert(stored_value_hold::Model {
                tenant_id: TenantKey::new(tenant.id()),
                reference: reference.to_owned(),
                instrument: instrument.to_owned(),
                instrument_id: id,
                amount_minor: wanted.minor(),
                currency: wanted.currency().code().to_owned(),
                status: HELD.to_owned(),
                expires_at,
                created_at: now(),
            })
            .on_conflict_do_nothing([
                stored_value_hold::Model::TENANT_ID.key(),
                stored_value_hold::Model::REFERENCE.key(),
                stored_value_hold::Model::INSTRUMENT.key(),
            ])
            .exec()
            .await?;
        if inserted == 0 {
            // Đọc chỗ giữ có sẵn trong chính transaction ghi (thấy dòng bên kia đã commit), rồi bỏ transaction.
            let existing = transaction
                .find::<stored_value_hold::Model>()
                .filter(stored_value_hold::Model::REFERENCE.eq(reference.to_owned()))
                .filter(stored_value_hold::Model::INSTRUMENT.eq(instrument.to_owned()))
                .one()
                .await?;
            transaction.rollback().await?;
            let existing = existing.ok_or_else(|| Error::internal("stored value hold vanished"))?;
            return Money::from_columns(existing.amount_minor, &existing.currency);
        }
        // Trừ số dư bằng một câu `UPDATE` có điều kiện (không âm): không đủ thì 0 dòng đổi.
        let changed = if instrument == GIFT_CARD {
            transaction
                .update::<gift_card::Model>()
                .adjust(gift_card::Model::BALANCE_MINOR, -wanted.minor(), Bounds::NON_NEGATIVE)
                .filter(gift_card::Model::ID.eq(id))
                .filter(gift_card::Model::STATUS.eq("active".to_owned()))
                .exec()
                .await?
        } else {
            // Chỉ trừ số dư cùng tiền tệ với khoản giữ (PT-6).
            transaction
                .update::<store_credit::Model>()
                .adjust(store_credit::Model::BALANCE_MINOR, -wanted.minor(), Bounds::NON_NEGATIVE)
                .filter(store_credit::Model::PROFILE_ID.eq(id))
                .filter(store_credit::Model::CURRENCY.eq(wanted.currency().code().to_owned()))
                .exec()
                .await?
        };
        if changed == 0 {
            transaction.rollback().await?;
            let read = db.read();
            let available = if instrument == GIFT_CARD {
                read.find::<gift_card::Model>()
                    .filter(gift_card::Model::ID.eq(id))
                    .one()
                    .await?
                    .map_or(0, |row| row.balance_minor)
            } else {
                self.credit_balance(&read, id).await?
            };
            return Err(insufficient(available));
        }
        self.sv_entry(
            &transaction,
            tenant,
            instrument,
            id,
            "hold",
            Money::new(-wanted.minor(), wanted.currency()),
            reference,
            Actor::system(),
        )
        .await?;
        transaction.commit().await?;
        Ok(wanted)
    }

    /// Xác nhận (`confirm`) hay trả (`!confirm`) mọi chỗ giữ thẻ / số dư của đơn `reference`.
    pub(crate) async fn settle_value_holds(
        &self,
        tenant: &TenantContext,
        reference: &str,
        confirm: bool,
    ) -> Result<(), Error> {
        let db = tenant.db();
        let holds = db
            .read()
            .find::<stored_value_hold::Model>()
            .filter(stored_value_hold::Model::REFERENCE.eq(reference.to_owned()))
            .filter(stored_value_hold::Model::STATUS.eq(HELD.to_owned()))
            .all()
            .await?;
        for hold in holds {
            let transaction = db.begin_write().await?;
            let changed = transaction
                .update::<stored_value_hold::Model>()
                .set(
                    stored_value_hold::Model::STATUS,
                    if confirm { "confirmed" } else { "released" }.to_owned(),
                )
                .filter(stored_value_hold::Model::REFERENCE.eq(reference.to_owned()))
                .filter(stored_value_hold::Model::INSTRUMENT.eq(hold.instrument.clone()))
                .filter(stored_value_hold::Model::STATUS.eq(HELD.to_owned()))
                .exec()
                .await?;
            if changed == 0 {
                continue;
            }
            let money = Money::from_columns(hold.amount_minor, &hold.currency)?;
            if confirm {
                self.sv_entry(
                    &transaction,
                    tenant,
                    &hold.instrument,
                    hold.instrument_id,
                    "redeem",
                    money,
                    reference,
                    Actor::system(),
                )
                .await?;
                let liability =
                    if hold.instrument == GIFT_CARD { GIFT_LIABILITY } else { CREDIT_LIABILITY };
                self.queue_posting(
                    &transaction,
                    tenant,
                    format!("customers:{}:redeem:{reference}", hold.instrument),
                    "Gift card or store credit used for an order",
                    &hold.currency,
                    vec![
                        Line::debit(liability, hold.amount_minor),
                        Line::credit(PREPAYMENTS, hold.amount_minor),
                    ],
                )
                .await?;
            } else {
                if hold.instrument == GIFT_CARD {
                    let returned = transaction
                        .update::<gift_card::Model>()
                        .set_expr(
                            gift_card::Model::BALANCE_MINOR,
                            gift_card::Model::BALANCE_MINOR.expr() + Expr::value(hold.amount_minor),
                        )
                        .filter(gift_card::Model::ID.eq(hold.instrument_id))
                        .filter(gift_card::Model::STATUS.eq("active".to_owned()))
                        .exec()
                        .await?;
                    // Thẻ đã huỷ / hết hạn trong lúc đang giữ: phần giữ không về thẻ mà thành thu
                    // nhập khác, như số dư lúc huỷ.
                    if returned == 0 {
                        self.queue_posting(
                            &transaction,
                            tenant,
                            format!("customers:gift_card:release:{reference}"),
                            "Gift card hold released after the card ended",
                            &hold.currency,
                            vec![
                                Line::debit(GIFT_LIABILITY, hold.amount_minor),
                                Line::credit(BREAKAGE, hold.amount_minor),
                            ],
                        )
                        .await?;
                    }
                } else {
                    transaction
                        .update::<store_credit::Model>()
                        .set_expr(
                            store_credit::Model::BALANCE_MINOR,
                            store_credit::Model::BALANCE_MINOR.expr()
                                + Expr::value(hold.amount_minor),
                        )
                        .filter(store_credit::Model::PROFILE_ID.eq(hold.instrument_id))
                        .exec()
                        .await?;
                }
                self.sv_entry(
                    &transaction,
                    tenant,
                    &hold.instrument,
                    hold.instrument_id,
                    "release",
                    money,
                    reference,
                    Actor::system(),
                )
                .await?;
            }
            transaction.commit().await?;
        }
        Ok(())
    }

    /// Trả chỗ giữ quá hạn và cho thẻ quá hạn hết hiệu lực (job, chỉ khi đã bật).
    pub(crate) async fn stored_value_sweep(&self, tenant: &TenantContext) -> Result<u64, Error> {
        if !self.config.stored_value_enabled {
            return Ok(0);
        }
        let db = tenant.db();
        let due = db
            .read()
            .find::<stored_value_hold::Model>()
            .filter(stored_value_hold::Model::STATUS.eq(HELD.to_owned()))
            .filter(stored_value_hold::Model::EXPIRES_AT.lte(now()))
            .all()
            .await?;
        let mut done = due.len() as u64;
        for hold in due {
            self.settle_value_holds(tenant, &hold.reference, false).await?;
        }
        let expired = db
            .read()
            .find::<gift_card::Model>()
            .filter(gift_card::Model::STATUS.eq("active".to_owned()))
            .filter(gift_card::Model::EXPIRES_AT.lte(Some(now())))
            .all()
            .await?;
        for card in expired {
            let transaction = db.begin_write().await?;
            let changed = transaction
                .update::<gift_card::Model>()
                .set(gift_card::Model::STATUS, "expired".to_owned())
                .set(gift_card::Model::BALANCE_MINOR, 0_i64)
                .filter(gift_card::Model::ID.eq(card.id))
                .filter(gift_card::Model::STATUS.eq("active".to_owned()))
                .filter(gift_card::Model::BALANCE_MINOR.eq(card.balance_minor))
                .exec()
                .await?;
            if changed == 1 && card.balance_minor > 0 {
                self.queue_posting(
                    &transaction,
                    tenant,
                    format!("customers:gift_card:{}:expire", card.id),
                    "Gift card expired",
                    &card.currency,
                    vec![
                        Line::debit(GIFT_LIABILITY, card.balance_minor),
                        Line::credit(BREAKAGE, card.balance_minor),
                    ],
                )
                .await?;
                done += 1;
            }
            transaction.commit().await?;
        }
        Ok(done)
    }
}
