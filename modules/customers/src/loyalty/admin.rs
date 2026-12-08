//! Quản trị chương trình điểm (bước 47 mục 3, 6): quy tắc và hạng là dữ liệu có ngày hiệu lực, chỉ
//! thêm (không sửa dòng đã hiệu lực, không thêm dòng hiệu lực trong quá khứ); chương trình voucher
//! tặng; điều chỉnh điểm tay có `reference` + lý do; xem điểm và sổ điểm.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::current_rule;
use super::ledger::{EXPENSE, LIABILITY, Line};
use super::points::NewLot;
use crate::entity::{
    loyalty_rule, points_balance, points_entry, points_lot, tier, voucher_program,
};
use crate::permissions::{LOYALTY_ADJUST, LOYALTY_MANAGE};
use crate::service::{CustomersService, now};

/// Quy tắc mới.
#[derive(Debug, Clone)]
pub(crate) struct NewRule {
    pub earn_per_minor: i64,
    pub points_per_unit: i64,
    pub point_value_minor: i64,
    pub currency: String,
    pub points_valid_months: i32,
    pub min_redeem_points: i64,
    pub max_redeem_ratio_bp: i32,
    pub effective_from: Option<Timestamp>,
}

/// Hạng mới (hay bản mới của một hạng).
#[derive(Debug, Clone)]
pub(crate) struct NewTier {
    pub code: String,
    pub name: String,
    pub threshold_minor: i64,
    pub currency: String,
    pub earn_multiplier_bp: i32,
    pub rank: i32,
    pub effective_from: Option<Timestamp>,
}

/// Chương trình voucher tặng.
#[derive(Debug, Clone)]
pub(crate) struct NewProgram {
    pub kind: String,
    pub promotion_id: Uuid,
    pub points_cost: Option<i64>,
    pub min_order_minor: Option<i64>,
}

/// Điểm của một hồ sơ.
#[derive(Debug, Clone)]
pub(crate) struct PointsView {
    pub balance: i64,
    pub held: i64,
    /// Lô còn điểm, hết hạn sớm nhất trước.
    pub lots: Vec<points_lot::Model>,
    pub rule: Option<loyalty_rule::Model>,
}

fn past_effective() -> Error {
    Error::new(
        ErrorKind::Validation,
        "customers.rule_effective_in_past",
        "A rule cannot take effect in the past; give `effective_from` now or later.",
    )
}

fn positive(field: &str, value: i64, problems: &mut Vec<FieldError>) {
    if value <= 0 {
        problems.push(FieldError::new(field, "range", "must be greater than 0"));
    }
}

fn currency_ok(field: &str, code: &str, problems: &mut Vec<FieldError>) {
    if autoxide_kernel::money::Currency::parse(code).is_err() {
        problems.push(FieldError::new(
            field,
            "invalid",
            "must be an ISO 4217 currency code like `VND`",
        ));
    }
}

/// Mốc hiệu lực: bỏ trống = ngay; trước lúc này quá 1 phút = lỗi (đồng hồ hai máy lệch nhẹ).
fn effective(from: Option<Timestamp>) -> Result<Timestamp, Error> {
    let at = now();
    match from {
        None => Ok(at),
        Some(from) if from < at - Duration::from_mins(1) => Err(past_effective()),
        Some(from) => Ok(from),
    }
}

/// Trần số điểm một lần điều chỉnh tay (mỗi phía của 0).
const MAX_ADJUST_POINTS: i64 = 1_000_000_000;

impl CustomersService {
    /// Mọi quyền quản trị điểm là quyền ở cả khách (chương trình chung của khách).
    async fn require_tenant_wide(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::Permission,
    ) -> Result<(), Error> {
        principal
            .require_at(
                &tenant.db().read(),
                permission,
                OrgTarget::unowned(autoxide_kernel::tenancy::root_of(tenant.id())),
            )
            .await
    }

    pub(crate) async fn add_rule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewRule,
    ) -> Result<loyalty_rule::Model, Error> {
        self.require_tenant_wide(tenant, principal, &LOYALTY_MANAGE).await?;
        let mut problems = Vec::new();
        positive("earn_per_minor", input.earn_per_minor, &mut problems);
        positive("points_per_unit", input.points_per_unit, &mut problems);
        positive("point_value_minor", input.point_value_minor, &mut problems);
        currency_ok("currency", &input.currency, &mut problems);
        if !(1..=120).contains(&input.points_valid_months) {
            problems.push(FieldError::new("points_valid_months", "range", "must be from 1 to 120"));
        }
        if input.min_redeem_points < 0 {
            problems.push(FieldError::new("min_redeem_points", "range", "must not be negative"));
        }
        if !(1..=10_000).contains(&input.max_redeem_ratio_bp) {
            problems.push(FieldError::new(
                "max_redeem_ratio_bp",
                "range",
                "must be from 1 to 10000",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let from = effective(input.effective_from)?;
        let row = loyalty_rule::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            earn_per_minor: input.earn_per_minor,
            points_per_unit: input.points_per_unit,
            point_value_minor: input.point_value_minor,
            currency: input.currency,
            points_valid_months: input.points_valid_months,
            min_redeem_points: input.min_redeem_points,
            max_redeem_ratio_bp: input.max_redeem_ratio_bp,
            effective_from: from,
            created_at: now(),
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        transaction.commit().await?;
        Ok(row)
    }

    pub(crate) async fn rules(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<loyalty_rule::Model>, Error> {
        tenant.db().read().find::<loyalty_rule::Model>().page(loyalty_rule::Model::ID, page).await
    }

    pub(crate) async fn add_tier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewTier,
    ) -> Result<tier::Model, Error> {
        self.require_tenant_wide(tenant, principal, &LOYALTY_MANAGE).await?;
        let mut problems = Vec::new();
        let code_ok = !input.code.is_empty()
            && input.code.len() <= 64
            && input
                .code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !code_ok {
            problems.push(FieldError::new(
                "code",
                "invalid",
                "must be up to 64 characters of `a-z`, `0-9` and `_`",
            ));
        }
        if !(1..=100).contains(&input.name.trim().chars().count()) {
            problems.push(FieldError::new("name", "length", "must be 1 to 100 characters"));
        }
        if input.threshold_minor < 0 {
            problems.push(FieldError::new("threshold_minor", "range", "must not be negative"));
        }
        currency_ok("currency", &input.currency, &mut problems);
        if !(0..=100_000).contains(&input.earn_multiplier_bp) {
            problems.push(FieldError::new(
                "earn_multiplier_bp",
                "range",
                "must be from 0 to 100000",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let from = effective(input.effective_from)?;
        let row = tier::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            code: input.code,
            name: input.name.trim().to_owned(),
            threshold_minor: input.threshold_minor,
            currency: input.currency,
            earn_multiplier_bp: input.earn_multiplier_bp,
            rank: input.rank,
            effective_from: from,
            created_at: now(),
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        transaction.commit().await?;
        Ok(row)
    }

    pub(crate) async fn tiers(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<tier::Model>, Error> {
        tenant.db().read().find::<tier::Model>().page(tier::Model::ID, page).await
    }

    pub(crate) async fn add_program(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewProgram,
    ) -> Result<voucher_program::Model, Error> {
        self.require_tenant_wide(tenant, principal, &LOYALTY_MANAGE).await?;
        let mut problems = Vec::new();
        if ![super::vouchers::BIRTHDAY, super::vouchers::PURCHASE, super::vouchers::POINTS]
            .contains(&input.kind.as_str())
        {
            problems.push(FieldError::new(
                "kind",
                "invalid",
                "must be `birthday`, `purchase` or `points`",
            ));
        }
        match (input.kind.as_str(), input.points_cost) {
            (super::vouchers::POINTS, None) => {
                problems.push(FieldError::new(
                    "points_cost",
                    "required",
                    "is required for `points`",
                ));
            }
            (_, Some(cost)) if cost <= 0 => {
                problems.push(FieldError::new("points_cost", "range", "must be greater than 0"));
            }
            _ => {}
        }
        if input.min_order_minor.is_some_and(|min| min < 0) {
            problems.push(FieldError::new("min_order_minor", "range", "must not be negative"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let at = now();
        let row = voucher_program::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            kind: input.kind,
            promotion_id: input.promotion_id,
            points_cost: input.points_cost,
            min_order_minor: input.min_order_minor,
            active: true,
            created_at: at,
            updated_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Bật / tắt một chương trình voucher.
    pub(crate) async fn set_program_active(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        active: bool,
    ) -> Result<voucher_program::Model, Error> {
        self.require_tenant_wide(tenant, principal, &LOYALTY_MANAGE).await?;
        let db = tenant.db();
        let mut row = db
            .read()
            .find::<voucher_program::Model>()
            .filter(voucher_program::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| {
                Error::not_found(
                    "customers.voucher_program_not_found",
                    "No active voucher reward with this id.",
                )
            })?;
        let at = now();
        let transaction = db.begin_write().await?;
        transaction
            .update::<voucher_program::Model>()
            .set(voucher_program::Model::ACTIVE, active)
            .set(voucher_program::Model::UPDATED_AT, at)
            .filter(voucher_program::Model::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await?;
        row.active = active;
        row.updated_at = at;
        Ok(row)
    }

    pub(crate) async fn programs_page(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
        only_active: bool,
    ) -> Result<Page<voucher_program::Model>, Error> {
        let db = tenant.db();
        let read = db.read();
        let mut select = read.find::<voucher_program::Model>();
        if only_active {
            select = select.filter(voucher_program::Model::ACTIVE.eq(true));
        }
        select.page(voucher_program::Model::ID, page).await
    }

    /// Điểm của hồ sơ `profile_id` (không kiểm quyền).
    pub(crate) async fn points_view(
        &self,
        tenant: &TenantContext,
        profile_id: Uuid,
    ) -> Result<PointsView, Error> {
        let db = tenant.db();
        let read = db.read();
        let (balance, held) = self.balance_of(&read, profile_id).await?;
        let lots = read
            .find::<points_lot::Model>()
            .filter(points_lot::Model::PROFILE_ID.eq(profile_id))
            .filter(points_lot::Model::REMAINING.gt(0))
            .order_asc(points_lot::Model::EXPIRES_AT)
            .all()
            .await?;
        let rule = current_rule(&read, now()).await?;
        Ok(PointsView { balance, held, lots, rule })
    }

    /// Sổ điểm của hồ sơ.
    pub(crate) async fn points_entries(
        &self,
        tenant: &TenantContext,
        profile_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<points_entry::Model>, Error> {
        tenant
            .db()
            .read()
            .find::<points_entry::Model>()
            .filter(points_entry::Model::PROFILE_ID.eq(profile_id))
            .page(points_entry::Model::ID, page)
            .await
    }

    /// Điều chỉnh tay (`customers.loyalty.adjust` ở nút của hồ sơ): cộng thành lô mới theo quy tắc
    /// hiện hành, trừ thì tiêu lô cũ nhất trước. `reference` chống làm hai lần.
    pub(crate) async fn adjust_points(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        profile_id: Uuid,
        points: i64,
        reference: &str,
        reason: &str,
    ) -> Result<PointsView, Error> {
        let row = self.get(tenant, principal, profile_id).await?;
        let db = tenant.db();
        let read = db.read();
        principal
            .require_at(&read, &LOYALTY_ADJUST, OrgTarget::unowned(OrgId::from_uuid(row.org_id)))
            .await?;
        let mut problems = Vec::new();
        // Có trần: `-points` và điểm × giá trị điểm không được tràn `i64` (PT-5).
        if points == 0 || points.unsigned_abs() > MAX_ADJUST_POINTS.unsigned_abs() {
            problems.push(
                FieldError::new("points", "range", "must be from -{max} to {max}, and not 0")
                    .with_param("max", MAX_ADJUST_POINTS),
            );
        }
        if !(1..=200).contains(&reference.trim().chars().count()) {
            problems.push(FieldError::new("reference", "length", "must be 1 to 200 characters"));
        }
        if !(1..=500).contains(&reason.trim().chars().count()) {
            problems.push(FieldError::new("reason", "length", "must be 1 to 500 characters"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Tham chiếu thuộc từng hồ sơ (như điều chỉnh ví `store_credit`): cùng chuỗi dùng cho khách khác là một lần
        // điều chỉnh khác, không bị coi là "đã làm" rồi bỏ qua im lặng. Lưu dạng băm ngắn cố định (ASCII, 39 ký tự):
        // tham chiếu người dùng tới 200 ký tự bất kỳ, ghép thẳng vào sẽ vượt khoá bút toán sổ cái (≤ 100 ký tự ASCII
        // — job sổ cái lỗi mãi, điểm và sổ lệch nhau) và cột `varchar(200)` (Postgres từ chối, SQLite thì không).
        let hash = autoxide_kernel::secret::sha256(&format!("{profile_id}:{}", reference.trim()));
        let reference = format!("adjust:{}", &hash[..32]);
        let actor = Actor::user(principal.user_id());
        let rule = current_rule(&read, now()).await?.ok_or_else(|| {
            Error::new(
                ErrorKind::Conflict,
                "customers.no_loyalty_rule",
                "Add a loyalty rule before adjusting points.",
            )
        })?;
        let transaction = db.begin_write().await?;
        // Lệnh ghi: kiểm lại theo luật ghi trong transaction (nút của hồ sơ đang khoá, độ sâu `own`).
        principal
            .require_write_at(
                &transaction,
                &LOYALTY_ADJUST,
                OrgTarget::unowned(OrgId::from_uuid(row.org_id)),
            )
            .await?;
        // Khoá dòng số dư của hồ sơ rồi mới xét "đã làm" trên chính transaction ghi: hai lần gửi cùng lúc một lệnh
        // (bấm hai lần, client gửi lại) nối đuôi nhau, lần sau thấy dòng sổ lần trước vừa ghi. Xét ngoài transaction
        // thì cả hai cùng "chưa làm" và trừ hai lần (mỗi lần tiêu một lô khác nên khoá duy nhất của sổ không chặn).
        self.ensure_balance(&transaction, tenant, profile_id).await?;
        transaction
            .find::<points_balance::Model>()
            .filter(points_balance::Model::PROFILE_ID.eq(profile_id))
            .for_update()
            .one()
            .await?;
        let done = transaction
            .find::<points_entry::Model>()
            .filter(points_entry::Model::REFERENCE.eq(reference.clone()))
            .exists()
            .await?;
        if done {
            transaction.rollback().await?;
        } else {
            if points > 0 {
                let lot = NewLot {
                    profile_id,
                    points,
                    value: rule.point_value_minor,
                    currency: &rule.currency,
                    valid_months: rule.points_valid_months,
                    source_ref: reference.clone(),
                    kind: "adjust",
                    actor,
                    reason: Some(reason.trim().to_owned()),
                };
                self.add_lot(&transaction, tenant, lot).await?;
            } else {
                let taken = self
                    .spend_now(
                        &transaction,
                        tenant,
                        profile_id,
                        -points,
                        "adjust",
                        &reference,
                        Some(reason.trim().to_owned()),
                        actor,
                    )
                    .await?;
                let value: i64 = taken
                    .iter()
                    .map(|part| part.points.saturating_mul(part.value))
                    .fold(0i64, i64::saturating_add);
                self.queue_posting(
                    &transaction,
                    tenant,
                    format!("customers:points:{reference}"),
                    "Loyalty points adjusted down",
                    &rule.currency,
                    vec![Line::debit(LIABILITY, value), Line::credit(EXPENSE, value)],
                )
                .await?;
            }
            transaction.commit().await?;
        }
        self.points_view(tenant, profile_id).await
    }
}
