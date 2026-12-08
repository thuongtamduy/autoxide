//! Bảng giá suy ra và quy tắc làm tròn giá đẹp.
//!
//! Bảng suy ra (`derived_from`) lấy giá của bảng gốc (chỉ một tầng — bảng gốc không được là bảng
//! suy ra, `catalog.derived_chain`), điều chỉnh `adjust_bp` (phần vạn, có dấu) rồi `adjust_minor`,
//! làm tròn theo `rounding_rule_id`. Job `catalog.derive_prices` **ghi dòng giá thật** vào bảng suy
//! ra (`source = derived`, `reference = derived:<id dòng gốc>`, cùng `valid_from` / `valid_to`):
//! đọc giá không tính công thức, và chạy lại không nhân đôi. Dòng tay (`manual`) đang hiệu lực trong
//! bảng suy ra ghim giá biến thể đó: job bỏ qua tới khi dòng tay hết `valid_to`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::price::PriceRow;
use crate::entity::price_list::PriceListRow;
use crate::entity::rounding_rule::RoundingRuleRow;
use crate::permissions::PRICES_WRITE;
use crate::rounding::{RoundingMode, round};
use crate::service::{CatalogService, check_length, fail_if_any, now};

/// Loại job ghi dòng giá của bảng suy ra.
pub(crate) const DERIVE_PRICES: &str = "catalog.derive_prices";
/// Số dòng gốc mỗi transaction.
const BATCH: u64 = 500;

/// Job: ghi dòng giá của mọi bảng suy ra từ `source` (hay chỉ `target`).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct DerivePrices {
    pub source: Uuid,
    pub target: Option<Uuid>,
}

impl Job for DerivePrices {
    const KIND: &'static str = DERIVE_PRICES;
}

/// Quy tắc làm tròn mới.
#[derive(Debug, Clone)]
pub(crate) struct NewRoundingRule {
    pub name: String,
    pub step_minor: i64,
    pub mode: String,
    pub ending_minor: Option<i64>,
}

/// Giá suy ra từ giá gốc `amount`: `amount × (10000 + bp) / 10000` (làm tròn nửa lên), cộng
/// `adjust_minor`, làm tròn theo `rule`; không âm. Số nguyên, không số thực.
pub(crate) fn derive_amount(
    amount: i64,
    adjust_bp: i64,
    adjust_minor: Option<i64>,
    rule: Option<&RoundingRuleRow>,
) -> i64 {
    let scaled = i128::from(amount) * i128::from(10_000 + adjust_bp);
    let mut value = (scaled + 5_000).div_euclid(10_000) + i128::from(adjust_minor.unwrap_or(0));
    if value < 0 {
        value = 0;
    }
    let value = i64::try_from(value).unwrap_or(i64::MAX);
    match rule {
        Some(rule) => round(
            value,
            rule.step_minor,
            rule.ending_minor.unwrap_or(0),
            RoundingMode::parse(&rule.mode).unwrap_or(RoundingMode::Nearest),
        ),
        None => value,
    }
}

impl CatalogService {
    /// Tạo quy tắc làm tròn của khách: dữ liệu của cả khách (không gắn nút), nên cần `catalog.prices.write` ở nút gốc.
    pub(crate) async fn create_rounding_rule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewRoundingRule,
    ) -> Result<RoundingRuleRow, Error> {
        principal.require_at_root(&PRICES_WRITE)?;
        let mut problems = Vec::new();
        check_length(&mut problems, "name", input.name.trim(), 1, 200);
        if input.step_minor <= 0 {
            problems.push(FieldError::new("step_minor", "range", "must be greater than 0"));
        }
        if RoundingMode::parse(&input.mode).is_none() {
            problems.push(FieldError::new("mode", "one_of", "must be `up`, `down` or `nearest`"));
        }
        if input.ending_minor.is_some_and(|ending| !(0..input.step_minor.max(1)).contains(&ending))
        {
            problems.push(FieldError::new(
                "ending_minor",
                "range",
                "must be 0 or more and below `step_minor`",
            ));
        }
        fail_if_any(problems)?;
        let row = RoundingRuleRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            name: input.name.trim().to_owned(),
            step_minor: input.step_minor,
            mode: input.mode,
            ending_minor: input.ending_minor,
            created_at: now(),
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Mọi quy tắc làm tròn của khách.
    pub(crate) async fn list_rounding_rules(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<RoundingRuleRow>, Error> {
        // Theo thứ tự tạo, keyset trong database (index `catalog_rounding_rules_idx` (tenant_id, id)).
        tenant.db().read().find::<RoundingRuleRow>().page(RoundingRuleRow::ID, page).await
    }

    /// Xếp job ghi giá cho các bảng suy ra từ `source` (trong transaction của thay đổi). Không có
    /// bảng suy ra thì không xếp gì.
    pub(crate) async fn queue_derivation(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        source: Uuid,
        target: Option<Uuid>,
    ) -> Result<(), Error> {
        let mut targets =
            connection.find::<PriceListRow>().filter(PriceListRow::DERIVED_FROM.eq(Some(source)));
        if let Some(target) = target {
            targets = targets.filter(PriceListRow::ID.eq(target));
        }
        if !targets.exists().await? {
            return Ok(());
        }
        self.jobs
            .enqueue(
                connection,
                tenant,
                &DerivePrices { source, target },
                EnqueueOptions::default(),
            )
            .await?;
        Ok(())
    }

    /// Ghi dòng giá của bảng suy ra `target` từ mọi dòng của bảng gốc, theo lô [`BATCH`] dòng,
    /// mỗi lô một transaction ngắn. Chạy lại không nhân đôi (khoá `reference`).
    pub(crate) async fn derive_into(
        &self,
        tenant: &TenantContext,
        target: &PriceListRow,
    ) -> Result<u64, Error> {
        let Some(source) = target.derived_from else { return Ok(0) };
        let db = tenant.db();
        let rule = match target.rounding_rule_id {
            Some(id) => {
                db.read().find::<RoundingRuleRow>().filter(RoundingRuleRow::ID.eq(id)).one().await?
            }
            None => None,
        };
        let mut after: Option<Uuid> = None;
        let mut written = 0;
        loop {
            let read = db.read();
            let mut select = read
                .find::<PriceRow>()
                .filter(PriceRow::PRICE_LIST_ID.eq(source))
                .order_asc(PriceRow::ID)
                .limit(BATCH);
            if let Some(after) = after {
                select = select.filter(PriceRow::ID.gt(after));
            }
            let rows = select.all().await?;
            let Some(last) = rows.last() else { break };
            after = Some(last.id);
            let transaction = db.begin_write().await?;
            let references: Vec<Option<String>> =
                rows.iter().map(|row| Some(format!("derived:{}", row.id))).collect();
            let done: Vec<String> = transaction
                .find::<PriceRow>()
                .filter(PriceRow::PRICE_LIST_ID.eq(target.id))
                .filter(PriceRow::REFERENCE.is_in(references))
                .select((PriceRow::REFERENCE,))
                .all()
                .await?
                .into_iter()
                .filter_map(|(reference,)| reference)
                .collect();
            let variants: Vec<Uuid> = rows.iter().map(|row| row.variant_id).collect();
            self.queue_variants(&transaction, tenant, variants.clone()).await?;
            let pins = transaction
                .find::<PriceRow>()
                .filter(PriceRow::PRICE_LIST_ID.eq(target.id))
                .filter(PriceRow::VARIANT_ID.is_in(variants))
                .filter(PriceRow::SOURCE.eq("manual".to_owned()))
                .all()
                .await?;
            for row in &rows {
                let reference = format!("derived:{}", row.id);
                if done.contains(&reference) {
                    continue;
                }
                // Dòng tay đang hiệu lực lúc dòng gốc bắt đầu: ghim giá, bỏ qua.
                let pinned = pins.iter().any(|pin| {
                    pin.variant_id == row.variant_id
                        && pin.valid_from <= row.valid_from
                        && pin.valid_to.is_none_or(|to| to > row.valid_from)
                });
                if pinned {
                    continue;
                }
                let amount = derive_amount(
                    row.amount_minor,
                    target.adjust_bp,
                    target.adjust_minor,
                    rule.as_ref(),
                );
                let compare_at = row.compare_at_minor.map(|minor| {
                    derive_amount(minor, target.adjust_bp, target.adjust_minor, rule.as_ref())
                });
                transaction
                    .insert(PriceRow {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        price_list_id: target.id,
                        variant_id: row.variant_id,
                        amount_minor: amount,
                        amount_currency: target.currency.clone(),
                        compare_at_minor: compare_at.filter(|compare| *compare > amount),
                        valid_from: row.valid_from,
                        valid_to: row.valid_to,
                        source: "derived".to_owned(),
                        reference: Some(reference),
                        reference_fingerprint: None,
                        created_by: None,
                        created_at: now(),
                    })
                    .exec()
                    .await?;
                written += 1;
            }
            transaction.commit().await?;
        }
        Ok(written)
    }
}

/// Bộ chạy job [`DerivePrices`].
pub(crate) struct Deriver(pub(crate) Arc<CatalogService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Deriver {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let input: DerivePrices = serde_json::from_value(job.payload.clone())
            .map_err(|error| Error::internal(format!("bad derive_prices payload: {error}")))?;
        let db = tenant.db();
        let read = db.read();
        let mut targets =
            read.find::<PriceListRow>().filter(PriceListRow::DERIVED_FROM.eq(Some(input.source)));
        if let Some(target) = input.target {
            targets = targets.filter(PriceListRow::ID.eq(target));
        }
        for target in targets.all().await? {
            let written = self.0.derive_into(tenant, &target).await?;
            tracing::info!(price_list_id = %target.id, written, "derived prices written");
        }
        Ok(())
    }
}
