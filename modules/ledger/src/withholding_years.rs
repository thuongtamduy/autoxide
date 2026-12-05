//! Khấu trừ thay của sàn cho người bán là hộ / cá nhân kinh doanh: tính bằng `dyn TaxEngine` (ngoài transaction ghi),
//! rồi trong transaction ghi bút toán cộng doanh thu năm của người bán (`ledger_withholding_years`, khoá dòng) và chỉ
//! giảm TNCN khi doanh thu năm, gồm cả lần này, còn trong trần (giảm 30% TNCN 2026–2027 cho doanh thu ≤ 10 tỷ,
//! NQ 43/2026/QH16, NĐ 398/2026/NĐ-CP Điều 2 khoản 4).
//!
//! Lần làm vượt trần và mọi lần sau trong năm khấu trừ đủ mức; số đã giảm trước đó giữ ở `reduced_minor` — người bán
//! tự nộp lại (Mẫu 03), sàn không trừ thêm vào tiền của người bán.

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Date;
use uuid::Uuid;

use crate::api::Settlement;
use crate::entity::{Account, Book, Entry, Line, WithholdingYear};
use crate::service::{LedgerService, now};

/// `source_kind` của bút toán khấu trừ thay (`flows.rs`).
pub(crate) const WITHHELD_KIND: &str = "tax_withheld";

/// Khấu trừ thay đã tính ngoài transaction: số đủ mức, cộng mức giảm còn chờ so với doanh thu năm.
#[derive(Debug, Clone)]
pub(crate) struct Withheld {
    pub vat: Money,
    /// TNCN đủ mức (trước giảm).
    pub pit: Money,
    /// Doanh thu của lần này (cộng vào doanh thu năm).
    pub revenue: Money,
    /// Ngày khấu trừ: năm dương lịch của nó là năm cộng doanh thu.
    pub on: Date,
    /// Mức giảm TNCN và trần doanh thu năm (gồm cả lần này) còn được giảm.
    pub reduction: Option<(Money, Money)>,
    /// Phần trăm giảm của gói (chữ, ghi vào mô tả bút toán); rỗng khi không có mức giảm.
    pub reduction_percent: String,
}

impl LedgerService {
    /// Khấu trừ thay theo hồ sơ thuế của người bán (NĐ 252/2026/NĐ-CP Điều 43, 44): chỉ hộ / cá nhân kinh doanh
    /// (`household`); doanh nghiệp tự kê khai → `None`. Không giảm gì ở đây: mức giảm chờ doanh thu năm
    /// ([`apply_year`]).
    pub(crate) async fn withholding(
        &self,
        tenant: &TenantContext,
        input: &Settlement,
        on: Date,
        revenue: Money,
        business_line: &str,
    ) -> Result<Option<Withheld>, Error> {
        use autoxide_tax::api::WithholdingRequest;
        let Some(engine) = &self.tax else {
            return Err(Error::internal("withholding needs the `tax` module"));
        };
        let Some(profile) = engine.profile(tenant, input.seller).await? else {
            return Ok(None);
        };
        if profile.regime != "household" {
            return Ok(None);
        }
        let request = WithholdingRequest::new(
            profile.jurisdiction,
            on,
            "marketplace",
            profile.regime,
            business_line,
            revenue,
        )
        .payee_resident(profile.tax_resident);
        let quote = engine.withholding(tenant, request).await?;
        let sum = |kind: &str| {
            Money::sum(
                revenue.currency(),
                quote
                    .components
                    .iter()
                    .filter(|part| part.tax_kind == kind)
                    .map(|part| part.amount),
            )
        };
        let (vat, pit) = (sum("vat")?, sum("pit")?);
        if !vat.is_positive() && !pit.is_positive() {
            return Ok(None);
        }
        // Gói chỉ giảm TNCN; mức giảm của thuế khác (nếu gói sau có) không áp ở đây — khấu trừ đủ, không đoán.
        let mut reduction: Option<(Money, Money)> = None;
        let mut percents = Vec::new();
        for found in quote.reductions.iter().filter(|found| found.tax_kind == "pit") {
            if found.amount.currency() != revenue.currency()
                || found.annual_revenue_cap.currency() != revenue.currency()
            {
                continue;
            }
            percents.push(found.percent.clone());
            reduction = Some(match reduction {
                None => (found.amount, found.annual_revenue_cap),
                // Hai quy tắc chồng nhau: cộng mức giảm, lấy trần thấp hơn (chặt hơn).
                Some((amount, cap)) => (
                    amount.checked_add(found.amount)?,
                    if found.annual_revenue_cap.minor() < cap.minor() {
                        found.annual_revenue_cap
                    } else {
                        cap
                    },
                ),
            });
        }
        // Giảm không quá số TNCN.
        let reduction = reduction
            .map(|(amount, cap)| (if amount.minor() > pit.minor() { pit } else { amount }, cap));
        let reduction_percent = percents.join("+");
        Ok(Some(Withheld { vat, pit, revenue, on, reduction, reduction_percent }))
    }
}

/// Dòng doanh thu năm của `seller` trên sổ `book` cho năm và loại tiền của `withheld`, tạo nếu chưa có, khoá tới hết
/// `transaction` (hai lần khấu trừ đồng thời của cùng người bán xếp hàng, lần sau thấy doanh thu của lần trước).
pub(crate) async fn lock_year(
    transaction: &TenantTx,
    tenant: &TenantContext,
    book: &Book,
    seller: OrgId,
    withheld: &Withheld,
) -> Result<WithholdingYear, Error> {
    let year = i32::from(withheld.on.year());
    let currency = withheld.revenue.currency().code().to_owned();
    let at = now();
    // Tạo dòng nếu chưa có (lần đồng thời thứ hai gặp unique thì không làm gì), rồi khoá.
    let inserted = transaction
        .insert(WithholdingYear {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            book_id: book.id,
            org_id: book.org_id,
            seller_org_id: seller.as_uuid(),
            year,
            currency: currency.clone(),
            revenue_minor: 0,
            reduced_minor: 0,
            prior_unknown: false,
            created_at: at,
            updated_at: at,
        })
        .on_conflict_do_nothing([
            WithholdingYear::TENANT_ID.key(),
            WithholdingYear::BOOK_ID.key(),
            WithholdingYear::SELLER_ORG_ID.key(),
            WithholdingYear::YEAR.key(),
            WithholdingYear::CURRENCY.key(),
        ])
        .exec()
        .await?;
    // Dòng vừa tạo: người bán đã có khấu trừ thay năm này trên sổ (ghi trước khi sổ cộng doanh thu năm) thì doanh thu
    // năm không biết — đánh dấu, cả năm không giảm.
    if inserted > 0 && withheld_before(transaction, book, seller, withheld.on.year()).await? {
        transaction
            .update::<WithholdingYear>()
            .set(WithholdingYear::PRIOR_UNKNOWN, true)
            .filter(WithholdingYear::BOOK_ID.eq(book.id))
            .filter(WithholdingYear::SELLER_ORG_ID.eq(seller.as_uuid()))
            .filter(WithholdingYear::YEAR.eq(year))
            .filter(WithholdingYear::CURRENCY.eq(currency.clone()))
            .exec()
            .await?;
    }
    transaction
        .find::<WithholdingYear>()
        .filter(WithholdingYear::BOOK_ID.eq(book.id))
        .filter(WithholdingYear::SELLER_ORG_ID.eq(seller.as_uuid()))
        .filter(WithholdingYear::YEAR.eq(year))
        .filter(WithholdingYear::CURRENCY.eq(currency))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| Error::internal("the withholding year row vanished after it was written"))
}

/// Cộng doanh thu của `withheld` vào dòng năm `row` đã khoá ([`lock_year`]) và trả số TNCN phải khấu trừ: đã giảm nếu
/// doanh thu năm sau khi cộng còn trong trần, đủ mức nếu không, cùng tổng năm sau lần này. Số đã giảm cộng vào
/// `reduced_minor`.
pub(crate) async fn apply_year(
    transaction: &TenantTx,
    row: WithholdingYear,
    withheld: &Withheld,
) -> Result<(Money, crate::api::WithholdingYear), Error> {
    let at = now();
    let revenue =
        Money::from_columns(row.revenue_minor, &row.currency)?.checked_add(withheld.revenue)?;
    let reduced = match withheld.reduction {
        Some((amount, cap)) if !row.prior_unknown && revenue.minor() <= cap.minor() => amount,
        _ => Money::zero(withheld.pit.currency()),
    };
    let total_reduced =
        Money::from_columns(row.reduced_minor, &row.currency)?.checked_add(reduced)?;
    transaction
        .update::<WithholdingYear>()
        .set(WithholdingYear::REVENUE_MINOR, revenue.minor())
        .set(WithholdingYear::REDUCED_MINOR, total_reduced.minor())
        .set(WithholdingYear::UPDATED_AT, at)
        .filter(WithholdingYear::ID.eq(row.id))
        .exec()
        .await?;
    let totals = crate::api::WithholdingYear {
        year: row.year,
        revenue,
        reduced: total_reduced,
        reduced_now: reduced,
        prior_unknown: row.prior_unknown,
    };
    Ok((withheld.pit.checked_sub(reduced)?, totals))
}

/// Số bút toán hỏi một lần khi tìm khấu trừ thay cũ.
const BATCH: usize = 500;

/// Người bán `seller` đã có bút toán khấu trừ thay (`tax_withheld`) ngày hiệu lực trong năm `year` trên sổ `book`. Chỉ
/// chạy một lần cho mỗi (người bán, năm) — lúc tạo dòng năm: tìm dòng bút toán của tài khoản đối tượng là người bán
/// trong năm (index `ledger_lines_account_date_idx`), rồi xem bút toán nào là khấu trừ thay.
async fn withheld_before(
    transaction: &TenantTx,
    book: &Book,
    seller: OrgId,
    year: i16,
) -> Result<bool, Error> {
    let (Some(from), Some(to)) = (Date::new(year, 1, 1), Date::new(year.saturating_add(1), 1, 1))
    else {
        return Ok(false);
    };
    let accounts: Vec<Uuid> = transaction
        .find::<Account>()
        .filter(Account::BOOK_ID.eq(book.id))
        .filter(Account::COUNTERPARTY_KIND.eq("org".to_owned()))
        .filter(Account::COUNTERPARTY_ID.eq(seller.as_uuid().to_string()))
        .select((Account::ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
    if accounts.is_empty() {
        return Ok(false);
    }
    let mut entries: Vec<Uuid> = transaction
        .find::<Line>()
        .filter(Line::ACCOUNT_ID.is_in(accounts))
        .filter(Line::EFFECTIVE_DATE.gte(from))
        .filter(Line::EFFECTIVE_DATE.lt(to))
        .select((Line::ENTRY_ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
    entries.sort_unstable();
    entries.dedup();
    for chunk in entries.chunks(BATCH) {
        let found = transaction
            .find::<Entry>()
            .filter(Entry::ID.is_in(chunk.to_vec()))
            .filter(Entry::SOURCE_KIND.eq(WITHHELD_KIND.to_owned()))
            .one()
            .await?;
        if found.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}
