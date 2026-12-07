//! Kiểm tuân thủ trước khi bật (luật số hai): trần giảm theo luật đang hiệu lực,
//! giới hạn số ngày giảm giá, thông báo cho từng nơi nhận, mục tiêu, sàn giá của `catalog`, xung
//! đột. `activation-check` chỉ đọc; `activate` chạy cùng bộ kiểm, lỗi → `errors[]` của `Problem`,
//! cảnh báo không chặn. Hạn mức là dữ liệu (`promotions_legal_limits`); không có dữ liệu thì không
//! tự cho qua (`promotions.no_legal_data`).

use autoxide_kernel::time::{Date, Duration, TimeZone, Timestamp};
use std::collections::{BTreeMap, BTreeSet};

use autoxide_catalog::api::{FloorAction, PriceQuery};
use autoxide_kernel::db::{AcceptedBy, Queries, Tenant, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::http::Schema;
use autoxide_kernel::money::Currency;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use serde::Serialize;
use uuid::Uuid;

use crate::entity::{notice, promotion};
use crate::legal::legal_kind;
use crate::model::{Exclusivity, Kind, Program, RewardSelection, Scope, Status};
use crate::service::PromotionsService;

/// How serious a failed check is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = PromotionsCheckSeverity)]
pub(crate) enum Severity {
    /// Blocks `activate`.
    Error,
    /// Only a warning.
    Warning,
}

/// One check made before a promotion is turned on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
#[schema(as = PromotionsActivationCheck)]
pub(crate) struct Check {
    /// What was checked, or the error code when it failed: `legal_limit` /
    /// `promotions.exceeds_legal_limit`, `duration` / `promotions.exceeds_duration_limit`,
    /// `notice` / `promotions.notice_required`, `legal_data` / `promotions.no_legal_data`,
    /// `targets`, `window`, `price_floor`, `conflicts`.
    pub code: String,
    pub ok: bool,
    pub severity: Severity,
    /// Values of the check (limit, legal basis, authority…).
    pub params: BTreeMap<String, String>,
}

fn check(code: &str, ok: bool, severity: Severity) -> Check {
    Check { code: code.to_owned(), ok, severity, params: BTreeMap::new() }
}

impl Check {
    fn with(mut self, name: &str, value: impl ToString) -> Self {
        self.params.insert(name.to_owned(), value.to_string());
        self
    }
}

/// Ngày theo giờ của vùng luật (Việt Nam: UTC+7).
pub(crate) fn legal_day(at: Timestamp) -> Date {
    at.date_in(&legal_zone())
}

/// Đầu ngày `day` theo giờ của vùng luật, đổi ra UTC.
pub(crate) fn day_start(day: Date) -> Timestamp {
    // Việt Nam không đổi giờ theo mùa: luôn có đúng một thời điểm; nhánh dự phòng chỉ để không
    // phải `unwrap`.
    day.start_of_day_in(&legal_zone()).unwrap_or_else(|| day.start_of_day_utc())
}

/// Múi giờ của vùng luật. Dữ liệu múi giờ đóng gói sẵn nên luôn có; UTC chỉ để không phải `unwrap`.
fn legal_zone() -> TimeZone {
    TimeZone::get("Asia/Ho_Chi_Minh").unwrap_or(TimeZone::UTC)
}

/// Số ngày (theo lịch) chương trình chạy trong năm `year`.
fn days_in_year(starts_at: Timestamp, ends_at: Timestamp, year: i16) -> i64 {
    let (Some(first), Some(last)) = (Date::new(year, 1, 1), Date::new(year, 12, 31)) else {
        return 0;
    };
    let from = legal_day(starts_at).max(first);
    let to = legal_day(ends_at - Duration::from_micros(1)).min(last);
    if to < from { 0 } else { to.days_since(from) + 1 }
}

/// Mức giảm phần trăm lớn nhất chương trình có thể cho (biết trước, không cần giá).
fn static_percent(program: &Program) -> Option<i32> {
    let mut best: Option<i32> = program.value_bp.filter(|_| program.kind != Kind::BuyXGetY);
    let mut take = |bp: Option<i32>| {
        if let Some(bp) = bp {
            best = Some(best.map_or(bp, |current| current.max(bp)));
        }
    };
    for tier in &program.tiers {
        take(tier.value_bp);
    }
    for item in &program.flash_items {
        take(item.value_bp);
    }
    if program.kind == Kind::BuyXGetY {
        // Mua X tặng Y: mức giảm bình quân trên một đơn vị của nhóm.
        let buy = i64::from(program.buy_quantity.unwrap_or(1).max(1));
        let get = i64::from(program.get_quantity.unwrap_or(1).max(1));
        let reward = i64::from(program.reward_value_bp.unwrap_or(10_000));
        let average = if program.reward_selection == Some(RewardSelection::Specified) {
            reward
        } else {
            reward * get / (buy + get)
        };
        take(i32::try_from(average).ok());
    }
    best
}

/// Hai chương trình (đã biết trùng thời gian và mục tiêu) xung đột: cùng lớp và một bên độc quyền.
pub(crate) fn clashes(program: &Program, other: &Program) -> bool {
    other.class() == program.class()
        && (other.exclusivity != Exclusivity::None || program.exclusivity != Exclusivity::None)
}

impl PromotionsService {
    /// Mọi mục kiểm trước khi bật `program` (không ghi gì).
    pub(crate) async fn activation_checks(
        &self,
        tenant: &TenantContext,
        program: &Program,
    ) -> Result<Vec<Check>, Error> {
        let mut checks = Vec::new();
        let now = crate::service::now();
        checks.push(
            check(
                "window",
                program.ends_at > now && program.ends_at > program.starts_at,
                Severity::Error,
            )
            .with("starts_at", program.starts_at.to_rfc3339())
            .with("ends_at", program.ends_at.to_rfc3339()),
        );
        checks.push(self.targets_check(program));
        let legal = self.legal().await?;
        let jurisdiction = self.config.jurisdiction.clone();
        let kind = legal_kind(program);
        let start_day = legal_day(program.starts_at.max(now));
        let Some(limit) = legal.limit(&jurisdiction, kind, program.program_kind, start_day) else {
            checks.push(
                check("promotions.no_legal_data", false, Severity::Error)
                    .with("jurisdiction", &jurisdiction)
                    .with("promotion_kind", kind),
            );
            return Ok(checks);
        };
        checks.push(
            check("legal_data", true, Severity::Error).with("pack_basis", &limit.legal_basis),
        );
        // Trần giảm: phần trăm biết trước, và giảm theo số tiền / giá sốc của từng biến thể so
        // với giá tham chiếu (giá ngay trước khuyến mại) của `catalog`.
        let mut worst = static_percent(program).unwrap_or(0);
        let variants: Vec<Uuid> = program
            .flash_items
            .iter()
            .map(|item| item.variant_id)
            .chain(program.conditions_targets.variants.iter().copied())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .take(autoxide_catalog::api::MAX_IDS)
            .collect();
        let currency = Currency::parse(&program.currency)?;
        let amount_based = matches!(program.kind, Kind::AmountOff | Kind::FixedPrice)
            && program.scope == Scope::Items
            || program.flash_items.iter().any(|item| item.sale_price_minor.is_some());
        if amount_based && !variants.is_empty() {
            let query = PriceQuery::new(
                OrgId::from_uuid(program.org_id),
                currency,
                program.starts_at.max(now),
                variants.clone(),
            );
            let references = self.catalog.reference_prices(tenant, &query).await?;
            for reference in &references {
                let price = reference.amount.minor();
                if price <= 0 {
                    continue;
                }
                let discount = per_unit_discount(program, reference.variant_id, price);
                worst = worst.max(discount_bp(discount, price));
            }
        }
        // Quà theo ngưỡng đơn (`gift_choice`, loại luật `gift_value`): giá trị quà (giá tham chiếu cao nhất trong các
        // lựa chọn × số quà) so với giá trị hàng phải mua tối thiểu (`min_order`). Trước đây không kiểm, nên trần của
        // gói luật cho loại này không bao giờ được áp. Không có ngưỡng đơn thì không có mẫu số biết trước: không kiểm
        // ở đây (như giảm theo số tiền khi chưa có giá).
        if program.kind == Kind::GiftChoice
            && let Some(basis) = program.min_order_minor.filter(|minor| *minor > 0)
            && !program.gift_options.is_empty()
        {
            let gifts: Vec<Uuid> = program
                .gift_options
                .iter()
                .map(|option| option.variant_id)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .take(autoxide_catalog::api::MAX_IDS)
                .collect();
            let query = PriceQuery::new(
                OrgId::from_uuid(program.org_id),
                currency,
                program.starts_at.max(now),
                gifts,
            );
            let most = self
                .catalog
                .reference_prices(tenant, &query)
                .await?
                .iter()
                .map(|price| price.amount.minor())
                .max()
                .unwrap_or(0);
            let quantity = i64::from(program.gift_quantity.unwrap_or(1).max(1));
            worst = worst.max(discount_bp(most.saturating_mul(quantity), basis));
        }
        let over = worst > limit.max_bp;
        checks.push(
            check(
                if over { "promotions.exceeds_legal_limit" } else { "legal_limit" },
                !over,
                Severity::Error,
            )
            .with("value", format!("{}%", crate::engine::show_percent(worst)))
            .with("max", format!("{}%", crate::engine::show_percent(limit.max_bp)))
            .with("legal_basis", &limit.legal_basis),
        );
        checks.push(self.duration_check(&tenant.db().read(), program, limit).await?);
        checks.extend(self.notice_checks(tenant, program, &legal, start_day).await?);
        if !variants.is_empty() {
            checks.extend(self.floor_checks(tenant, program, currency, &variants).await?);
        }
        checks.push(self.conflict_check(tenant, program).await?);
        Ok(checks)
    }

    fn targets_check(&self, program: &Program) -> Check {
        let ok = match program.kind {
            Kind::FlashSale => !program.flash_items.is_empty(),
            Kind::AddOn => {
                !program.flash_items.is_empty() && !program.conditions_targets.is_empty()
            }
            Kind::BuyXGetY if program.reward_selection == Some(RewardSelection::Specified) => {
                !program.reward_targets.is_empty()
            }
            Kind::GiftChoice => !program.gift_options.is_empty(),
            _ => true,
        };
        check("targets", ok, Severity::Error).with("kind", program.kind.as_str())
    }

    /// Hạn mức luật áp cho `program` (cùng cách tìm như [`Self::activation_checks`]); `None`: không
    /// có dữ liệu luật. Đọc NGOÀI transaction ghi (dữ liệu luật ở database điều khiển).
    pub(crate) async fn legal_limit_of(
        &self,
        program: &Program,
    ) -> Result<Option<crate::legal::LegalLimit>, Error> {
        let legal = self.legal().await?;
        let day = legal_day(program.starts_at.max(crate::service::now()));
        Ok(legal
            .limit(&self.config.jurisdiction, legal_kind(program), program.program_kind, day)
            .cloned())
    }

    /// Số ngày giảm giá: của chương trình và cộng các chương trình giảm giá khác trên cùng mục
    /// tiêu trong năm. `connection`: kết nối đọc khi chỉ kiểm, transaction ghi khi bật
    /// (kiểm lại sau khi đã khoá — xem `write_activation`).
    pub(crate) async fn duration_check<H: Queries>(
        &self,
        connection: &H,
        program: &Program,
        limit: &crate::legal::LegalLimit,
    ) -> Result<Check, Error>
    where
        Tenant: AcceptedBy<H::Access>,
    {
        let own = ((program.ends_at - program.starts_at).as_secs() + 86_399) / 86_400;
        if let Some(max) = limit.max_days_per_program
            && own > i64::from(max)
        {
            return Ok(check("promotions.exceeds_duration_limit", false, Severity::Error)
                .with("max", max)
                .with("days", own)
                .with("legal_basis", &limit.legal_basis));
        }
        let Some(max) = limit.max_days_per_year else {
            return Ok(check("duration", true, Severity::Error).with("days", own));
        };
        let year = legal_day(program.starts_at).year();
        let others = self.overlapping_on(connection, program, false).await?;
        let mut days = days_in_year(program.starts_at, program.ends_at, year);
        for other in others.iter().filter(|other| legal_kind(other) == "price_reduction") {
            days += days_in_year(other.starts_at, other.ends_at, year);
        }
        let ok = days <= i64::from(max);
        Ok(check(
            if ok { "duration" } else { "promotions.exceeds_duration_limit" },
            ok,
            Severity::Error,
        )
        .with("max", max)
        .with("days", days)
        .with("legal_basis", &limit.legal_basis))
    }

    /// Một mục mỗi nơi nhận thông báo theo quy tắc đang hiệu lực.
    async fn notice_checks(
        &self,
        tenant: &TenantContext,
        program: &Program,
        legal: &crate::legal::LegalData,
        day: Date,
    ) -> Result<Vec<Check>, Error> {
        let Some(rule) = legal.rule(&self.config.jurisdiction, legal_kind(program), day) else {
            return Ok(Vec::new());
        };
        if !rule.notice_required {
            return Ok(vec![check("notice", true, Severity::Error).with("required", false)]);
        }
        let authorities = self.authorities(tenant, program, &rule.authority).await?;
        let recorded = tenant
            .db()
            .read()
            .find::<notice::Model>()
            .filter(notice::Model::PROMOTION_ID.eq(program.id))
            .all()
            .await?;
        let mut checks = Vec::new();
        for authority in authorities {
            let done = recorded.iter().any(|found| {
                found.authority_code == authority
                    && matches!(found.status.as_str(), "submitted" | "not_required")
            });
            checks.push(
                check(
                    if done { "notice" } else { "promotions.notice_required" },
                    done,
                    Severity::Error,
                )
                .with("authority", &authority)
                .with("legal_basis", &rule.legal_basis),
            );
        }
        Ok(checks)
    }

    /// Nơi nhận thông báo của chương trình: `province_of_store` → `province:<mã tỉnh>` từ cài đặt
    /// kế thừa `promotions.notice_province` của nút chạy chương trình; quy tắc khác → mã cố định.
    pub(crate) async fn authorities(
        &self,
        tenant: &TenantContext,
        program: &Program,
        authority: &str,
    ) -> Result<Vec<String>, Error> {
        if authority != "province_of_store" {
            return Ok(vec![authority.to_owned()]);
        }
        let province = self
            .setting(
                tenant,
                OrgId::from_uuid(program.org_id),
                crate::settings::NOTICE_PROVINCE.key(),
            )
            .await?
            .and_then(|value| value.as_str().map(str::to_owned));
        Ok(vec![
            province
                .map_or_else(|| "province:unknown".to_owned(), |code| format!("province:{code}")),
        ])
    }

    async fn floor_checks(
        &self,
        tenant: &TenantContext,
        program: &Program,
        currency: Currency,
        variants: &[Uuid],
    ) -> Result<Vec<Check>, Error> {
        let org = OrgId::from_uuid(program.org_id);
        let floors = self.catalog.price_floors(tenant, org, currency, variants).await?;
        if floors.is_empty() {
            return Ok(Vec::new());
        }
        let query = PriceQuery::new(
            org,
            currency,
            program.starts_at.max(crate::service::now()),
            variants.to_vec(),
        );
        let prices = self.catalog.prices(tenant, &query).await?;
        let mut checks = Vec::new();
        for floor in floors {
            let (Some(minimum), Some(price)) =
                (floor.floor, prices.iter().find(|price| price.variant_id == floor.variant_id))
            else {
                continue;
            };
            let unit = price.amount.minor();
            let after = unit - per_unit_discount(program, floor.variant_id, unit);
            if after >= minimum.minor() {
                continue;
            }
            let severity = if floor.action == FloorAction::Block {
                Severity::Error
            } else {
                Severity::Warning
            };
            checks.push(
                check("price_floor", false, severity)
                    .with("variant_id", floor.variant_id)
                    .with("floor", minimum.minor())
                    .with("price_after", after),
            );
        }
        Ok(checks)
    }

    async fn conflict_check(
        &self,
        tenant: &TenantContext,
        program: &Program,
    ) -> Result<Check, Error> {
        let others = self.overlapping_programs(tenant, program, true).await?;
        let conflicts: Vec<String> = others
            .iter()
            .filter(|other| clashes(program, other))
            .map(|other| other.id.to_string())
            .collect();
        Ok(check("conflicts", conflicts.is_empty(), Severity::Warning)
            .with("promotions", conflicts.join(",")))
    }

    /// Chương trình khác của cùng nút, trùng thời gian (`same_time`) hay cùng năm, chung mục tiêu.
    pub(crate) async fn overlapping_programs(
        &self,
        tenant: &TenantContext,
        program: &Program,
        same_time: bool,
    ) -> Result<Vec<Program>, Error> {
        self.overlapping_on(&tenant.db().read(), program, same_time).await
    }

    /// Như [`Self::overlapping_programs`], đọc qua `read` (kết nối đọc hay transaction ghi).
    async fn overlapping_on<H: Queries>(
        &self,
        read: &H,
        program: &Program,
        same_time: bool,
    ) -> Result<Vec<Program>, Error>
    where
        Tenant: AcceptedBy<H::Access>,
    {
        let mut select = read
            .find::<promotion::Model>()
            .filter(promotion::Model::ORG_ID.eq(program.org_id))
            .filter(promotion::Model::ID.ne(program.id))
            .filter(
                promotion::Model::STATUS.is_in(
                    [Status::Scheduled, Status::Active, Status::Paused, Status::Ended]
                        .map(|status| status.as_str().to_owned()),
                ),
            );
        if same_time {
            select = select
                .filter(promotion::Model::STARTS_AT.lt(program.ends_at))
                .filter(promotion::Model::ENDS_AT.gt(program.starts_at));
        } else {
            let year = legal_day(program.starts_at).year();
            let first =
                Date::new(year, 1, 1).map(|day| day.start_of_day_utc() - Duration::from_hours(7));
            if let Some(first) = first {
                select = select
                    .filter(promotion::Model::ENDS_AT.gt(first))
                    .filter(promotion::Model::STARTS_AT.lt(first + Duration::from_hours(24 * 366)));
            }
        }
        let rows = select.all().await?;
        let views = crate::programs::load_children(read, rows).await?;
        Ok(views
            .iter()
            .map(crate::compiled::program_of)
            .filter(|other| shares_targets(program, other))
            .collect())
    }

    /// Ghi nhận thông báo đã nộp (hay không cần) cho một nơi nhận.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn record_notice(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        promotion_id: Uuid,
        authority: &str,
        status: &str,
        reference: Option<String>,
        submitted_at: Option<Timestamp>,
        by: Option<Uuid>,
    ) -> Result<notice::Model, Error> {
        let existing = transaction
            .find::<notice::Model>()
            .filter(notice::Model::PROMOTION_ID.eq(promotion_id))
            .filter(notice::Model::AUTHORITY_CODE.eq(authority.to_owned()))
            .one()
            .await?;
        let now = crate::service::now();
        let row = match existing {
            Some(found) => {
                transaction
                    .update::<notice::Model>()
                    .set(notice::Model::STATUS, status.to_owned())
                    .set(notice::Model::REFERENCE, reference.clone())
                    .set(notice::Model::SUBMITTED_AT, submitted_at)
                    .set(notice::Model::SUBMITTED_BY, by)
                    .set(notice::Model::UPDATED_AT, now)
                    .filter(notice::Model::ID.eq(found.id))
                    .exec()
                    .await?;
                notice::Model {
                    status: status.to_owned(),
                    reference,
                    submitted_at,
                    submitted_by: by,
                    updated_at: now,
                    ..found
                }
            }
            None => {
                let row = notice::Model {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    promotion_id,
                    authority_code: authority.to_owned(),
                    status: status.to_owned(),
                    reference,
                    submitted_at,
                    submitted_by: by,
                    updated_at: now,
                };
                transaction.insert(row.clone()).exec().await?;
                row
            }
        };
        Ok(row)
    }
}

impl PromotionsService {
    /// Ghi nhận thông báo cho một nơi nhận (người nộp là con người; ở đây chỉ ghi nhận).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn submit_notice(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        id: Uuid,
        authority: &str,
        status: &str,
        reference: Option<String>,
        submitted_at: Option<Timestamp>,
    ) -> Result<notice::Model, Error> {
        let mut problems = Vec::new();
        if !matches!(status, "submitted" | "not_required") {
            problems.push(FieldError::new(
                "status",
                "invalid",
                "must be `submitted` or `not_required`",
            ));
        }
        if authority.is_empty()
            || authority.len() > 32
            || !authority
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
        {
            problems.push(FieldError::new(
                "authority_code",
                "invalid",
                "1 to 32 letters, digits, `:`, `_` or `-`",
            ));
        }
        if reference.as_ref().is_some_and(|text| text.chars().count() > 100) {
            problems.push(FieldError::new(
                "reference",
                "length",
                "must be at most 100 characters long",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let actor = autoxide_kernel::event::Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let program = transaction
            .find::<promotion::Model>()
            .filter(promotion::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| crate::programs::not_found(id))?;
        crate::service::writable(
            principal,
            &transaction,
            &crate::permissions::COMPLIANCE,
            program.org_id,
            || crate::programs::not_found(id),
        )
        .await?;
        let when = (status == "submitted")
            .then(|| submitted_at.map_or_else(crate::service::now, crate::service::micros));
        let row = self
            .record_notice(
                &transaction,
                tenant,
                id,
                authority,
                status,
                reference,
                when,
                Some(principal.user_id()),
            )
            .await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                actor,
                crate::events::promotion_subject(id),
                &crate::events::NoticeSubmitted(autoxide_kernel::event::Change::created(
                    crate::events::NoticeSnapshot {
                        id,
                        org_id: program.org_id,
                        authority_code: authority.to_owned(),
                        status: status.to_owned(),
                        reference: row.reference.clone(),
                    },
                )),
            )
            .await?;
        transaction.commit().await?;
        Ok(row)
    }
}

/// Tiền giảm trên một đơn vị giá `price` của biến thể (giảm theo số tiền, giá cố định, giá sốc).
fn per_unit_discount(program: &Program, variant: Uuid, price: i64) -> i64 {
    if let Some(item) = program.flash_item(variant) {
        if let Some(sale) = item.sale_price_minor {
            return price.saturating_sub(sale).max(0);
        }
        if let Some(bp) = item.value_bp {
            return percent_of(price, bp);
        }
    }
    match program.kind {
        Kind::AmountOff => program.value_minor.unwrap_or(0).min(price),
        Kind::FixedPrice => price.saturating_sub(program.value_minor.unwrap_or(price)).max(0),
        Kind::PercentOff => percent_of(price, program.value_bp.unwrap_or(0)),
        _ => 0,
    }
}

/// `bp` phần vạn của `price`, làm tròn xuống. Nhân trong `i128` (P17): `i64 × i32` không tràn ở đó; trước
/// đây nhân thẳng trong `i64` thì giá rất lớn làm phép nhân tràn (panic khi debug, sai số khi release).
fn percent_of(price: i64, bp: i32) -> i64 {
    // Phần vạn trong 0..=10000 (đã kiểm lúc lưu) thì kết quả không vượt `price` nên luôn vừa `i64`.
    i64::try_from(i128::from(price) * i128::from(bp) / 10_000).unwrap_or(price)
}

/// Mức giảm `discount` trên giá `price > 0` tính bằng phần vạn. Nhân trong `i128` (P17): trước đây
/// `discount.saturating_mul(10_000)` bão hoà lặng lẽ ở giá rất lớn nên mức giảm bị tính thấp hơn thật —
/// chương trình vượt trần luật có thể lọt kiểm. Kết quả vượt `i32` (giảm hơn 21 triệu lần giá) kẹp ở
/// `i32::MAX`: vẫn bị coi là vượt trần.
fn discount_bp(discount: i64, price: i64) -> i32 {
    let bp = i128::from(discount) * 10_000 / i128::from(price.max(1));
    i32::try_from(bp).unwrap_or(if bp < 0 { 0 } else { i32::MAX })
}

/// Hai chương trình chung mục tiêu (không mục tiêu = mọi hàng).
fn shares_targets(a: &Program, b: &Program) -> bool {
    let all_a = a.conditions_targets.is_empty() && a.flash_items.is_empty();
    let all_b = b.conditions_targets.is_empty() && b.flash_items.is_empty();
    if all_a || all_b {
        return true;
    }
    let variants = |program: &Program| -> BTreeSet<Uuid> {
        program
            .conditions_targets
            .variants
            .iter()
            .copied()
            .chain(program.flash_items.iter().map(|item| item.variant_id))
            .collect()
    };
    !variants(a).is_disjoint(&variants(b))
        || !a.conditions_targets.products.is_disjoint(&b.conditions_targets.products)
        || !a.conditions_targets.categories.is_disjoint(&b.conditions_targets.categories)
}

/// Lỗi của `activate` từ các mục không đạt: mã của mục đầu, mọi mục trong `errors[]`.
pub(crate) fn activation_error(failed: &[&Check]) -> Error {
    let first: &str =
        failed.first().map(|found| found.code.as_str()).unwrap_or("promotions.invalid_transition");
    let mut error = match first {
        "promotions.no_legal_data" => Error::conflict(
            "promotions.no_legal_data",
            "No promotion law limit is in force; run `autoxide task promotions.load_legal_data`.",
        ),
        "promotions.notice_required" => Error::conflict(
            "promotions.notice_required",
            "The promotion must be notified to {authority} before it starts; record the notice as \
             submitted.",
        ),
        "promotions.exceeds_duration_limit" => Error::new(
            ErrorKind::Validation,
            "promotions.exceeds_duration_limit",
            "The discount days exceed the limit of {max} days under {legal_basis} in force.",
        ),
        "promotions.exceeds_legal_limit" => Error::new(
            ErrorKind::Validation,
            "promotions.exceeds_legal_limit",
            "The discount {value} exceeds the limit {max} under {legal_basis} in force.",
        ),
        _ => Error::new(
            ErrorKind::Validation,
            "promotions.activation_failed",
            "The promotion cannot be turned on: see `errors`.",
        ),
    };
    if let Some(found) = failed.first() {
        for (name, value) in &found.params {
            error = error.with_param(name.clone(), value);
        }
    }
    for found in failed {
        let mut field = FieldError::new(&found.code, &found.code, "check `{code}` failed")
            .with_param("code", &found.code);
        for (name, value) in &found.params {
            field = field.with_param(name.clone(), value);
        }
        error = error.with_field(field);
    }
    error
}

#[cfg(test)]
mod tests {
    use super::{days_in_year, discount_bp, percent_of};
    use autoxide_kernel::time::Timestamp;

    #[test]
    fn muc_giam_phan_van_khong_bao_hoa_o_gia_rat_lon() {
        // Giá gần trần `i64`: `discount × 10_000` vượt `i64`. Trước đây bão hoà ở `i64::MAX` nên giảm
        // 100% chỉ được tính ~1% — chương trình vượt trần luật lọt kiểm.
        let price = i64::MAX / 100;
        assert_eq!(discount_bp(price, price), 10_000);
        assert_eq!(discount_bp(price / 2, price), 5_000);
        assert_eq!(discount_bp(i64::MAX, i64::MAX), 10_000);
        assert_eq!(discount_bp(i64::MAX, 1), i32::MAX, "vượt `i32` thì kẹp, vẫn là vượt trần");
        assert_eq!(discount_bp(0, 100), 0);
        assert_eq!(discount_bp(3_000, 10_000), 3_000);
    }

    #[test]
    fn phan_van_cua_gia_rat_lon_khong_tran() {
        assert_eq!(percent_of(i64::MAX, 10_000), i64::MAX);
        assert_eq!(percent_of(i64::MAX, 5_000), i64::MAX / 2);
        assert_eq!(percent_of(100_000, 3_000), 30_000);
        assert_eq!(percent_of(i64::MAX, i32::MAX), i64::MAX, "phần vạn hỏng: kẹp ở giá");
    }

    #[test]
    fn dem_ngay_theo_gio_viet_nam() {
        // 17:00 UTC 31/12/2025 = 00:00 1/1/2026 giờ Việt Nam.
        let start = Timestamp::from_utc(2025, 12, 31, 17, 0, 0).unwrap();
        let end = Timestamp::from_utc(2026, 1, 10, 17, 0, 0).unwrap();
        assert_eq!(days_in_year(start, end, 2026), 10);
        assert_eq!(days_in_year(start, end, 2025), 0);
    }
}
