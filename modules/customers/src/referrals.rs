//! Giới thiệu bạn (bước 47 mục 5, 6): mỗi hồ sơ một mã; người được giới thiệu nhập mã trong
//! `REFERRAL_APPLY_DAYS` ngày sau khi tạo hồ sơ và trước đơn đầu tiên; đơn đầu hoàn tất với tiền hàng
//! tối thiểu thì thưởng cả hai bên theo quy tắc có ngày hiệu lực — điểm (mặc định) và / hoặc voucher qua
//! `Promotions::grant_voucher` (`source_ref = referral:<id>`). Chống gian lận: cùng số điện thoại hay
//! email với người giới thiệu → `rejected`.

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use autoxide_promotions::api::{GrantVoucher, VoucherSource};
use uuid::Uuid;

use crate::entity::{order_fact, referral, referral_code, referral_rule};
use crate::events::{ReferralRewarded, ReferralSnapshot};
use crate::loyalty::points::NewLot;
use crate::profiles::subject;
use crate::service::{CustomersService, now};
use autoxide_kernel::event::Change;

const PENDING: &str = "pending";
const REWARDED: &str = "rewarded";
const REJECTED: &str = "rejected";
/// Đơn đủ điều kiện bị hoàn tới dưới mức tối thiểu: điểm thưởng đã thu hồi (phần chưa dùng).
const REVOKED: &str = "revoked";
/// Chữ dễ đọc, không nhập nhằng (bỏ 0/O, 1/I/L).
const ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

fn code_invalid() -> Error {
    Error::new(
        ErrorKind::Validation,
        "customers.referral_code_invalid",
        "This referral code does not exist.",
    )
}

fn not_eligible() -> Error {
    Error::new(
        ErrorKind::Conflict,
        "customers.referral_not_eligible",
        "This account can no longer enter a referral code (already referred, already ordered, or too long after signing up).",
    )
}

fn self_referral() -> Error {
    Error::new(ErrorKind::Validation, "customers.self_referral", "You cannot refer yourself.")
}

/// Quy tắc thưởng giới thiệu mới (handler dựng, service kiểm và ghi).
#[derive(Debug, Clone)]
pub(crate) struct NewReferralRule {
    pub referrer_points: i64,
    pub referee_points: i64,
    pub referrer_promotion_id: Option<Uuid>,
    pub referee_promotion_id: Option<Uuid>,
    pub min_first_order_minor: i64,
    pub currency: String,
}

fn new_code() -> Result<String, Error> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|error| Error::internal(format!("random: {error}")))?;
    Ok(bytes.iter().map(|byte| char::from(ALPHABET[usize::from(*byte) % ALPHABET.len()])).collect())
}

impl CustomersService {
    /// Mã giới thiệu của chính người mua (tạo khi chưa có) và số người đã được thưởng nhờ mã.
    pub(crate) async fn my_referral(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<(String, u64), Error> {
        let profile = self.me(tenant, user).await?;
        let db = tenant.db();
        let existing = db
            .read()
            .find::<referral_code::Model>()
            .filter(referral_code::Model::PROFILE_ID.eq(profile.id))
            .one()
            .await?;
        let code = match existing {
            Some(row) => row.code,
            None => {
                // Tạo mã trong một transaction ghi ngắn; đọc lại trong đó thấy mã request song song vừa commit.
                let transaction = db.begin_write().await?;
                let mut code = String::new();
                for _ in 0..5 {
                    let candidate = new_code()?;
                    // Không nêu cột đích (`ON CONFLICT DO NOTHING`): trùng hồ sơ hay trùng mã đều bỏ qua.
                    let inserted = transaction
                        .insert(referral_code::Model {
                            tenant_id: TenantKey::new(tenant.id()),
                            profile_id: profile.id,
                            code: candidate.clone(),
                            created_at: now(),
                        })
                        .on_conflict_do_nothing([])
                        .exec()
                        .await?;
                    if inserted == 1 {
                        code = candidate;
                        break;
                    }
                    // Trùng hồ sơ (request song song) hay trùng mã: đọc lại hay thử mã khác.
                    if let Some(row) = transaction
                        .find::<referral_code::Model>()
                        .filter(referral_code::Model::PROFILE_ID.eq(profile.id))
                        .one()
                        .await?
                    {
                        code = row.code;
                        break;
                    }
                }
                transaction.commit().await?;
                if code.is_empty() {
                    return Err(Error::internal("could not create a unique referral code"));
                }
                code
            }
        };
        let rewarded = db
            .read()
            .find::<referral::Model>()
            .filter(referral::Model::REFERRER_PROFILE_ID.eq(profile.id))
            .filter(referral::Model::STATUS.eq(REWARDED.to_owned()))
            .count()
            .await?;
        // `count()` trả `i64` không âm; hợp đồng cũ của hàm là `u64`.
        Ok((code, u64::try_from(rewarded).unwrap_or(0)))
    }

    /// Người mua nhập mã của người giới thiệu.
    pub(crate) async fn apply_referral(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        code: &str,
    ) -> Result<referral::Model, Error> {
        let profile = self.me(tenant, user).await?;
        if profile.orders_count > 0
            || profile.created_at
                < now() - Duration::from_hours(24 * self.config.referral_apply_days)
        {
            return Err(not_eligible());
        }
        let code = code.trim().to_ascii_uppercase();
        let db = tenant.db();
        let read = db.read();
        let owner = read
            .find::<referral_code::Model>()
            .filter(referral_code::Model::CODE.eq(code))
            .one()
            .await?
            .ok_or_else(code_invalid)?;
        if owner.profile_id == profile.id {
            return Err(self_referral());
        }
        let referrer =
            self.find_profile(&read, owner.profile_id).await?.ok_or_else(code_invalid)?;
        let same_phone = referrer.phone_key.is_some() && referrer.phone_key == profile.phone_key;
        let same_email =
            referrer.email_lower.is_some() && referrer.email_lower == profile.email_lower;
        let at = now();
        let row = referral::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            referrer_profile_id: referrer.id,
            referee_profile_id: profile.id,
            status: if same_phone || same_email { REJECTED } else { PENDING }.to_owned(),
            reason: (same_phone || same_email).then(|| "same_contact".to_owned()),
            qualifying_order_id: None,
            created_at: at,
            updated_at: at,
        };
        let transaction = db.begin_write().await?;
        // Unique theo người được giới thiệu: nhập lần hai (hay hai request cùng lúc) → không đủ điều kiện.
        let inserted = transaction
            .insert(row)
            .on_conflict_do_nothing([
                referral::Model::TENANT_ID.key(),
                referral::Model::REFEREE_PROFILE_ID.key(),
            ])
            .exec()
            .await?;
        if inserted == 0 {
            return Err(not_eligible());
        }
        if same_phone || same_email {
            // Dòng `rejected` vẫn được lưu (chặn nhập lại), rồi mới báo lỗi.
            transaction.commit().await?;
            return Err(self_referral());
        }
        let row = transaction
            .find::<referral::Model>()
            .filter(referral::Model::REFEREE_PROFILE_ID.eq(profile.id))
            .one()
            .await?;
        transaction.commit().await?;
        row.ok_or_else(|| Error::internal("referral vanished"))
    }

    pub(crate) async fn add_referral_rule(
        &self,
        tenant: &TenantContext,
        rule: NewReferralRule,
    ) -> Result<referral_rule::Model, Error> {
        let mut problems = Vec::new();
        for (field, points) in
            [("referrer_points", rule.referrer_points), ("referee_points", rule.referee_points)]
        {
            if !(0..=1_000_000).contains(&points) {
                problems.push(autoxide_kernel::error::FieldError::new(
                    field,
                    "range",
                    "must be from 0 to 1000000",
                ));
            }
        }
        if rule.min_first_order_minor < 0 {
            problems.push(autoxide_kernel::error::FieldError::new(
                "min_first_order_minor",
                "range",
                "must not be negative",
            ));
        }
        if autoxide_kernel::money::Currency::parse(&rule.currency).is_err() {
            problems.push(autoxide_kernel::error::FieldError::new(
                "currency",
                "invalid",
                "must be an ISO 4217 currency code like `VND`",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let at = now();
        let row = referral_rule::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            referrer_points: rule.referrer_points,
            referee_points: rule.referee_points,
            referrer_promotion_id: rule.referrer_promotion_id,
            referee_promotion_id: rule.referee_promotion_id,
            min_first_order_minor: rule.min_first_order_minor,
            currency: rule.currency,
            effective_from: at,
            created_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        transaction.commit().await?;
        Ok(row)
    }

    pub(crate) async fn referral_rules(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<referral_rule::Model>, Error> {
        // Như quy tắc nhắc giỏ: hiệu lực từ lúc tạo, keyset theo id (index `customers_referral_rules_page`).
        tenant.db().read().find::<referral_rule::Model>().page(referral_rule::Model::ID, page).await
    }

    /// Đơn vừa hoàn tất (trong transaction của `facts`): đơn đầu tiên của người được giới thiệu đạt tiền
    /// tối thiểu → thưởng điểm hai bên. Trả `(id giới thiệu, quy tắc)` để cấp voucher sau commit.
    pub(crate) async fn qualify_referral(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        fact: &order_fact::Model,
    ) -> Result<Option<(referral::Model, referral_rule::Model)>, Error> {
        let Some(row) = transaction
            .find::<referral::Model>()
            .filter(referral::Model::REFEREE_PROFILE_ID.eq(fact.profile_id))
            .filter(referral::Model::STATUS.eq(PENDING.to_owned()))
            .one()
            .await?
        else {
            return Ok(None);
        };
        let Some(rule) = transaction
            .find::<referral_rule::Model>()
            .filter(referral_rule::Model::EFFECTIVE_FROM.lte(now()))
            .order_desc(referral_rule::Model::EFFECTIVE_FROM)
            .one()
            .await?
        else {
            return Ok(None);
        };
        let net = (fact.net_minor - fact.refunded_minor).max(0);
        if rule.currency != fact.currency || net < rule.min_first_order_minor {
            return Ok(None);
        }
        let changed = transaction
            .update::<referral::Model>()
            .set(referral::Model::STATUS, REWARDED.to_owned())
            .set(referral::Model::QUALIFYING_ORDER_ID, Some(fact.order_id))
            .set(referral::Model::UPDATED_AT, now())
            .filter(referral::Model::ID.eq(row.id))
            .filter(referral::Model::STATUS.eq(PENDING.to_owned()))
            .exec()
            .await?;
        if changed == 0 {
            return Ok(None);
        }
        if let Some(points_rule) = crate::loyalty::current_rule(transaction, now()).await? {
            for (profile_id, points, side) in [
                (row.referrer_profile_id, rule.referrer_points, "referrer"),
                (row.referee_profile_id, rule.referee_points, "referee"),
            ] {
                let lot = NewLot {
                    profile_id,
                    points,
                    value: points_rule.point_value_minor,
                    currency: &points_rule.currency,
                    valid_months: points_rule.points_valid_months,
                    source_ref: format!("referral:{}:{side}", row.id),
                    kind: "earn",
                    actor: Actor::system(),
                    reason: Some("referral".to_owned()),
                };
                self.add_lot(transaction, tenant, lot).await?;
            }
        }
        // Đơn vị của event: đơn vị hồ sơ người giới thiệu (chủ thể của event).
        let org_id =
            crate::loyalty::points::profile_org(transaction, row.referrer_profile_id).await?;
        self.outbox
            .record(
                transaction,
                tenant,
                Actor::system(),
                Some(subject(row.referrer_profile_id)),
                &ReferralRewarded(Change::created(ReferralSnapshot {
                    referral_id: row.id,
                    org_id,
                    referrer_profile_id: row.referrer_profile_id,
                    referee_profile_id: row.referee_profile_id,
                    order_id: fact.order_id,
                })),
            )
            .await?;
        Ok(Some((row, rule)))
    }

    /// Đơn đủ điều kiện `fact` vừa được hoàn (trong transaction của `facts`; `net_after`: tiền hàng
    /// còn lại sau lần hoàn): tụt dưới mức tối thiểu của quy tắc lúc thưởng → `revoked` và thu hồi
    /// điểm thưởng hai bên (phần chưa dùng, như hoàn tiền thu hồi điểm tích của đơn). Voucher đã cấp
    /// không thu hồi ở đây. Gọi lại (event giao lại) không thu thêm: chỉ dòng còn `rewarded` đổi.
    pub(crate) async fn revoke_referral(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        fact: &order_fact::Model,
        net_after: i64,
    ) -> Result<(), Error> {
        let Some(row) = transaction
            .find::<referral::Model>()
            .filter(referral::Model::QUALIFYING_ORDER_ID.eq(Some(fact.order_id)))
            .filter(referral::Model::STATUS.eq(REWARDED.to_owned()))
            .one()
            .await?
        else {
            return Ok(());
        };
        let rule = transaction
            .find::<referral_rule::Model>()
            .filter(referral_rule::Model::EFFECTIVE_FROM.lte(row.updated_at))
            .order_desc(referral_rule::Model::EFFECTIVE_FROM)
            .one()
            .await?;
        let minimum = rule.map_or(1, |rule| Ord::max(rule.min_first_order_minor, 1));
        if net_after >= minimum {
            return Ok(());
        }
        let changed = transaction
            .update::<referral::Model>()
            .set(referral::Model::STATUS, REVOKED.to_owned())
            .set(referral::Model::UPDATED_AT, now())
            .filter(referral::Model::ID.eq(row.id))
            .filter(referral::Model::STATUS.eq(REWARDED.to_owned()))
            .exec()
            .await?;
        if changed == 0 {
            return Ok(());
        }
        for side in ["referrer", "referee"] {
            self.take_back(
                transaction,
                tenant,
                &format!("referral:{}:{side}", row.id),
                |lot| lot.earned,
                &format!("referral:{}:{side}:revoked", row.id),
            )
            .await?;
        }
        Ok(())
    }

    /// Voucher thưởng giới thiệu (sau commit, ngoài transaction ghi).
    pub(crate) async fn referral_vouchers(
        &self,
        tenant: &TenantContext,
        row: &referral::Model,
        rule: &referral_rule::Model,
    ) -> Result<(), Error> {
        let Some(promotions) = &self.promotions else { return Ok(()) };
        let db = tenant.db();
        let read = db.read();
        for (profile_id, promotion) in [
            (row.referrer_profile_id, rule.referrer_promotion_id),
            (row.referee_profile_id, rule.referee_promotion_id),
        ] {
            let (Some(promotion), Some(user)) = (
                promotion,
                self.find_profile(&read, profile_id).await?.and_then(|profile| profile.user_id),
            ) else {
                continue;
            };
            let request = GrantVoucher::new(
                promotion,
                user,
                VoucherSource::Referral,
                format!("referral:{}", row.id),
            );
            if let Err(error) = promotions.grant_voucher(tenant, &request).await {
                if error.kind().status() >= 500 {
                    return Err(error);
                }
                tracing::warn!(code = error.code(), referral_id = %row.id, "referral voucher not granted");
            }
        }
        Ok(())
    }
}
