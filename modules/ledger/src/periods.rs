//! Kỳ kế toán (tháng), khoá sổ, số dư tại một ngày, bảng cân đối thử.
//!
//! Số dư suy từ bút toán: `ledger_account_balances` chỉ là bản cộng dồn để kiểm sàn nhanh. Số dư
//! cuối ngày D = số dư cuối kỳ khoá gần nhất (≤ D, ảnh chụp lúc khoá ở `ledger_period_balances`) +
//! tổng các dòng sau kỳ đó tới D. Tổng dùng `db::sum`: kernel ép về `BIGINT` (Postgres trả `numeric`
//! cho `SUM(bigint)`) và 0 khi không có dòng.

use autoxide_kernel::time::Date;
use std::collections::HashMap;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{
    AcceptedBy, ControlPlane, Expr, Handle, InTenant, Queries as _, Tenant, TenantKey, count, sum,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use serde_json::json;
use uuid::Uuid;

use crate::api::Side;
use crate::entity::{Account, Balance, Book, Entry as EntryRow, Line, Period, PeriodBalance, Seal};
use crate::events;
use crate::permissions::{PERIODS_CLOSE, READ};
use crate::service::{LedgerService, money, now};

fn period_not_found() -> Error {
    Error::not_found("ledger.period_not_found", "There is no such accounting period.")
}

fn period_order(previous: Date) -> Error {
    Error::conflict("ledger.period_order", "Close the earlier period ({previous}) before this one.")
        .with_param("previous", previous.format("%Y-%m-%d").to_string())
}

fn period_not_ended(ends_on: Date) -> Error {
    Error::conflict(
        "ledger.period_not_ended",
        "The period ends on {date}; close it after that day.",
    )
    .with_param("date", ends_on.format("%Y-%m-%d").to_string())
}

/// Số tiền có dấu theo bên nợ của một dòng (nợ +, có −), để cộng bằng `sum`.
fn signed_amount() -> Expr<Line, i64> {
    Expr::case_when(
        Line::SIDE.eq(Side::Debit.as_str().to_owned()),
        Line::AMOUNT_MINOR.expr(),
        -Line::AMOUNT_MINOR.expr(),
    )
}

/// Số tiền của dòng nếu dòng ở bên `side`, không thì 0.
fn side_amount(side: Side) -> Expr<Line, i64> {
    Expr::case_when(
        Line::SIDE.eq(side.as_str().to_owned()),
        Line::AMOUNT_MINOR.expr(),
        Expr::value(0),
    )
}

/// Đổi số có dấu theo bên nợ sang số theo bên thường của tài khoản.
pub(crate) fn to_normal(signed: i64, normal_side: &str) -> i64 {
    if normal_side == "credit" { signed.saturating_neg() } else { signed }
}

/// Tổng có dấu theo bên nợ của các dòng thuộc `accounts`, ngày trong `(after, through]`, theo tài
/// khoản. `after = None`: từ đầu.
pub(crate) async fn signed_sums<H: Handle<Access = InTenant>>(
    handle: &H,
    accounts: Option<&[Uuid]>,
    after: Option<Date>,
    through: Option<Date>,
) -> Result<HashMap<Uuid, i64>, Error> {
    let mut select = handle.find::<Line>();
    if let Some(accounts) = accounts {
        select = select.filter(Line::ACCOUNT_ID.is_in(accounts.to_vec()));
    }
    if let Some(after) = after {
        select = select.filter(Line::EFFECTIVE_DATE.gt(after));
    }
    if let Some(through) = through {
        select = select.filter(Line::EFFECTIVE_DATE.lte(through));
    }
    let rows: Vec<(Uuid, i64)> = select
        .select((Line::ACCOUNT_ID, sum(signed_amount())))
        .group_by(Line::ACCOUNT_ID)
        .all()
        .await?;
    Ok(rows.into_iter().collect())
}

/// Kỳ khoá gần nhất của sổ kết thúc trước hoặc đúng ngày `on`.
async fn last_closed<H: Handle<Access = InTenant>>(
    handle: &H,
    book_id: Uuid,
    on: Date,
) -> Result<Option<Period>, Error> {
    handle
        .find::<Period>()
        .filter(Period::BOOK_ID.eq(book_id))
        .filter(Period::STATUS.eq("closed".to_owned()))
        .filter(Period::ENDS_ON.lte(on))
        .order_desc(Period::ENDS_ON)
        .one()
        .await
}

/// Số dư theo bên thường cuối ngày `on` của các tài khoản (của một sổ): ảnh chụp kỳ khoá gần
/// nhất + các dòng sau đó.
pub(crate) async fn balances_as_of<H: Handle<Access = InTenant>>(
    handle: &H,
    book_id: Uuid,
    accounts: &[Account],
    on: Date,
) -> Result<HashMap<Uuid, i64>, Error> {
    let ids: Vec<Uuid> = accounts.iter().map(|row| row.id).collect();
    let snapshot = last_closed(handle, book_id, on).await?;
    let mut totals: HashMap<Uuid, i64> = HashMap::new();
    let after = match &snapshot {
        Some(closed) => {
            let rows = handle
                .find::<PeriodBalance>()
                .filter(PeriodBalance::PERIOD_ID.eq(closed.id))
                .filter(PeriodBalance::ACCOUNT_ID.is_in(ids.clone()))
                .all()
                .await?;
            totals.extend(rows.into_iter().map(|row| (row.account_id, row.closing_minor)));
            Some(closed.ends_on)
        }
        None => None,
    };
    let sums = signed_sums(handle, Some(&ids), after, Some(on)).await?;
    for found in accounts {
        let movement = to_normal(sums.get(&found.id).copied().unwrap_or(0), &found.normal_side);
        let slot = totals.entry(found.id).or_insert(0);
        *slot = slot.saturating_add(movement);
    }
    Ok(totals)
}

/// Một dòng của bảng cân đối thử.
#[derive(Debug, Clone)]
pub(crate) struct TrialRow {
    pub account: Account,
    pub opening: Money,
    pub debit: Money,
    pub credit: Money,
    pub closing: Money,
}

impl LedgerService {
    pub(crate) async fn list_periods(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        book_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<PeriodView>, Error> {
        let book = self.book_for(tenant, principal, &READ, book_id).await?;
        let read = tenant.db().read();
        let rows = read
            .find::<Period>()
            .filter(Period::BOOK_ID.eq(book.id))
            .page(Period::ID, page)
            .await?;
        let ids: Vec<Uuid> = rows.data.iter().map(|row| row.id).collect();
        let counts = period_counts(&read, book.id, &ids).await?;
        Ok(rows.map(|row| {
            let (entries, sealed) = counts.get(&row.id).copied().unwrap_or_default();
            PeriodView { period: row, entries, sealed }
        }))
    }

    /// Một kỳ kèm số bút toán (dùng sau khi khoá kỳ).
    pub(crate) async fn period_view(
        tenant: &TenantContext,
        row: Period,
    ) -> Result<PeriodView, Error> {
        let counts = period_counts(&tenant.db().read(), row.book_id, &[row.id]).await?;
        let (entries, sealed) = counts.get(&row.id).copied().unwrap_or_default();
        Ok(PeriodView { period: row, entries, sealed })
    }

    /// Số dư (theo bên thường) của tài khoản: hiện tại, hay cuối ngày `as_of`.
    pub(crate) async fn account_balance<H: Handle<Access = InTenant>>(
        handle: &H,
        found: &Account,
        as_of: Option<Date>,
    ) -> Result<Money, Error> {
        match as_of {
            None => Ok(Self::account_view(handle, found.clone()).await?.balance),
            Some(on) => {
                let totals =
                    balances_as_of(handle, found.book_id, std::slice::from_ref(found), on).await?;
                money(totals.get(&found.id).copied().unwrap_or(0), &found.currency)
            }
        }
    }

    pub(crate) async fn balance_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        as_of: Option<Date>,
    ) -> Result<(Account, Money), Error> {
        let found = self.account_for(tenant, principal, &READ, id).await?;
        let amount = Self::account_balance(&tenant.db().read(), &found, as_of).await?;
        Ok((found, amount))
    }

    /// Bảng cân đối thử của sổ `book_id` cho các ngày `[from, to]`: số dư đầu, phát sinh nợ / có,
    /// số dư cuối của từng tài khoản.
    pub(crate) async fn trial_balance(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        book_id: Uuid,
        from: Date,
        to: Date,
    ) -> Result<(Book, Vec<TrialRow>), Error> {
        if from > to {
            return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
                "from",
                "range",
                "must not be after `to`",
            )]));
        }
        let book = self.book_for(tenant, principal, &READ, book_id).await?;
        let read = tenant.db().read();
        let accounts = read
            .find::<Account>()
            .filter(Account::BOOK_ID.eq(book.id))
            .order_asc(Account::PURPOSE)
            .order_asc(Account::ID)
            .all()
            .await?;
        let opening = match from.pred() {
            Some(day) => balances_as_of(&read, book.id, &accounts, day).await?,
            None => HashMap::new(),
        };
        let movements: Vec<(Uuid, i64, i64)> = read
            .find::<Line>()
            .filter(Line::ACCOUNT_ID.is_in(accounts.iter().map(|row| row.id).collect::<Vec<_>>()))
            .filter(Line::EFFECTIVE_DATE.gte(from))
            .filter(Line::EFFECTIVE_DATE.lte(to))
            .select((
                Line::ACCOUNT_ID,
                sum(side_amount(Side::Debit)),
                sum(side_amount(Side::Credit)),
            ))
            .group_by(Line::ACCOUNT_ID)
            .all()
            .await?;
        let movements: HashMap<Uuid, (i64, i64)> =
            movements.into_iter().map(|(id, debit, credit)| (id, (debit, credit))).collect();
        let mut rows = Vec::with_capacity(accounts.len());
        for found in accounts {
            let start = opening.get(&found.id).copied().unwrap_or(0);
            let (debit, credit) = movements.get(&found.id).copied().unwrap_or((0, 0));
            let net = to_normal(debit.saturating_sub(credit), &found.normal_side);
            let closing = start.saturating_add(net);
            rows.push(TrialRow {
                opening: money(start, &found.currency)?,
                debit: money(debit, &found.currency)?,
                credit: money(credit, &found.currency)?,
                closing: money(closing, &found.currency)?,
                account: found,
            });
        }
        Ok((book, rows))
    }

    /// Khoá kỳ `id`: kỳ trước phải đã khoá; ghi số dư cuối kỳ; không mở lại được. Khoá lại kỳ đã
    /// khoá trả kỳ đó (gọi lại an toàn).
    pub(crate) async fn close_period(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Period, Error> {
        principal.require(&PERIODS_CLOSE)?;
        let read = tenant.db().read();
        let found = read
            .find::<Period>()
            .filter(Period::ID.eq(id))
            .one()
            .await?
            .ok_or_else(period_not_found)?;
        let owner = read
            .find::<Book>()
            .filter(Book::ID.eq(found.book_id))
            .one()
            .await?
            .ok_or_else(period_not_found)?;
        let org = OrgId::from_uuid(owner.org_id);
        principal.require_at(&read, &PERIODS_CLOSE, OrgTarget::new(org, None)).await.map_err(
            |error| {
                if error.code() == "org_out_of_scope" { period_not_found() } else { error }
            },
        )?;
        let today = self.today(tenant, org).await;
        let (db, outbox, found) = (tenant.db(), &self.outbox, &found);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            principal
                .require_write_at(&transaction, &PERIODS_CLOSE, OrgTarget::new(org, None))
                .await?;
            // Khoá độc quyền dòng sổ: chờ mọi bút toán đang giữ khoá chia sẻ trên nó.
            let book = transaction
                .find::<Book>()
                .filter(Book::ID.eq(found.book_id))
                .for_update()
                .one()
                .await?
                .ok_or_else(period_not_found)?;
            let current = transaction
                .find::<Period>()
                .filter(Period::ID.eq(found.id))
                .one()
                .await?
                .ok_or_else(period_not_found)?;
            if current.status == "closed" {
                return Ok(current);
            }
            if current.ends_on >= today {
                return Err(period_not_ended(current.ends_on));
            }
            let earlier = transaction
                .find::<Period>()
                .filter(Period::BOOK_ID.eq(book.id))
                .filter(Period::STATUS.eq("open".to_owned()))
                .filter(Period::STARTS_ON.lt(current.starts_on))
                .order_asc(Period::STARTS_ON)
                .one()
                .await?;
            if let Some(earlier) = earlier {
                return Err(period_order(earlier.starts_on));
            }
            let accounts =
                transaction.find::<Account>().filter(Account::BOOK_ID.eq(book.id)).all().await?;
            let closing = balances_as_of(&transaction, book.id, &accounts, current.ends_on).await?;
            let snapshot: Vec<PeriodBalance> = accounts
                .iter()
                .map(|found| PeriodBalance {
                    period_id: current.id,
                    account_id: found.id,
                    tenant_id: book.tenant_id,
                    closing_minor: closing.get(&found.id).copied().unwrap_or(0),
                    currency: found.currency.clone(),
                })
                .collect();
            transaction.insert_many(snapshot).exec().await?;
            let at = now();
            let saved = transaction
                .update::<Period>()
                .set(Period::STATUS, "closed".to_owned())
                .set(Period::CLOSED_AT, Some(at))
                .set(Period::CLOSED_BY, Some(principal.user_id()))
                .filter(Period::ID.eq(current.id))
                .returning()
                .await?
                .pop()
                .ok_or_else(period_not_found)?;
            let through =
                book.closed_through.map_or(current.ends_on, |through| through.max(current.ends_on));
            transaction
                .update::<Book>()
                .set(Book::CLOSED_THROUGH, Some(through))
                .filter(Book::ID.eq(book.id))
                .exec()
                .await?;
            let event = events::PeriodClosed(json!({
                "period_id": saved.id, "book_id": book.id, "org_id": book.org_id,
                "starts_on": saved.starts_on.format("%Y-%m-%d").to_string(),
                "ends_on": saved.ends_on.format("%Y-%m-%d").to_string(),
            }));
            outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::from(principal),
                    Some(format!("ledger.period:{}", saved.id)),
                    &event,
                )
                .await?;
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    /// Số dư (theo bên thường) của tài khoản mang khoá `key` (`dyn Ledger`); chưa có: 0.
    pub(crate) async fn balance_of_key(
        &self,
        tenant: &TenantContext,
        key: &crate::api::AccountKey,
        as_of: Option<Date>,
    ) -> Result<Money, Error> {
        let read = tenant.db().read();
        let Some(book) = Self::find_book(&read, key.book).await? else {
            return Ok(Money::zero(key.currency));
        };
        let (kind, id) = key
            .counterparty
            .as_ref()
            .map_or((String::new(), String::new()), |party| (party.kind.clone(), party.id.clone()));
        let found = read
            .find::<Account>()
            .filter(Account::BOOK_ID.eq(book.id))
            .filter(Account::PURPOSE.eq(key.purpose.clone()))
            .filter(Account::COUNTERPARTY_KIND.eq(kind))
            .filter(Account::COUNTERPARTY_ID.eq(id))
            .filter(Account::CURRENCY.eq(key.currency.code().to_owned()))
            .one()
            .await?;
        match found {
            Some(found) => Self::account_balance(&read, &found, as_of).await,
            None => Ok(Money::zero(key.currency)),
        }
    }

    /// Tài khoản lệch giữa bảng số dư cộng dồn và tổng các dòng (doctor `ledger.balances`), trên
    /// `database`: (khách, tài khoản, số trong bảng, số tính lại).
    pub(crate) async fn drifted(
        control: &ControlPlane,
        database: &autoxide_kernel::database::Database,
    ) -> Result<Vec<(Uuid, Uuid, i64, i64)>, Error> {
        // Bước kiểm của `autoxide doctor` so số dư của MỌI khách trên database (không có khách nào để lọc): handle
        // quét mọi khách, có lý do, đếm trong số đo `kernel_all_tenant_queries` của kernel.
        let snapshot = control
            .all_tenants_in(database, "doctor: compare every ledger balance with its lines")
            .begin_snapshot()
            .await?;
        let found = drifted_in(&snapshot).await;
        snapshot.finish().await?;
        found
    }
}

/// Phần đọc của [`LedgerService::drifted`] trên một handle (thường là snapshot mọi khách).
async fn drifted_in<H: Handle>(handle: &H) -> Result<Vec<(Uuid, Uuid, i64, i64)>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let accounts: Vec<(Uuid, TenantKey, String)> = handle
        .find::<Account>()
        .select((Account::ID, Account::TENANT_ID, Account::NORMAL_SIDE))
        .all()
        .await?;
    let stored: HashMap<Uuid, i64> = handle
        .find::<Balance>()
        .all()
        .await?
        .into_iter()
        .map(|row| (row.account_id, row.balance_minor))
        .collect();
    let sums: HashMap<Uuid, i64> = handle
        .find::<Line>()
        .select((Line::ACCOUNT_ID, sum(signed_amount())))
        .group_by(Line::ACCOUNT_ID)
        .all()
        .await?
        .into_iter()
        .collect();
    let mut drifted = Vec::new();
    for (id, tenant, side) in accounts {
        let expected = to_normal(sums.get(&id).copied().unwrap_or(0), &side);
        let actual = stored.get(&id).copied().unwrap_or(0);
        if expected != actual {
            drifted.push((tenant.as_uuid(), id, actual, expected));
        }
    }
    Ok(drifted)
}

/// Một kỳ kèm số bút toán ghi vào kỳ và số đã niêm phong vào chuỗi băm.
#[derive(Debug, Clone)]
pub(crate) struct PeriodView {
    pub period: Period,
    pub entries: i64,
    pub sealed: i64,
}

/// Số bút toán và số đã niêm phong của từng kỳ trong `periods` (cùng sổ `book_id`): hai câu đếm
/// gộp theo kỳ cho cả trang, không đếm từng kỳ một.
async fn period_counts<H: Handle<Access = InTenant>>(
    handle: &H,
    book_id: Uuid,
    periods: &[Uuid],
) -> Result<HashMap<Uuid, (i64, i64)>, Error> {
    if periods.is_empty() {
        return Ok(HashMap::new());
    }
    let entries = || {
        handle
            .find::<EntryRow>()
            .filter(EntryRow::BOOK_ID.eq(book_id))
            .filter(EntryRow::PERIOD_ID.is_in(periods.to_vec()))
    };
    let mut counts: HashMap<Uuid, (i64, i64)> = HashMap::new();
    let totals: Vec<(Uuid, i64)> = entries()
        .select((EntryRow::PERIOD_ID, count()))
        .group_by(EntryRow::PERIOD_ID)
        .all()
        .await?;
    for (period, total) in totals {
        counts.entry(period).or_default().0 = total;
    }
    // Câu con lọc theo sổ để đi theo khoá chính của bảng niêm phong (handle tự thêm lọc khách).
    let sealed = handle.sub(Seal::ENTRY_ID).filter(Seal::BOOK_ID.eq(book_id));
    let sealed: Vec<(Uuid, i64)> = entries()
        .filter(EntryRow::ID.in_sub(sealed))
        .select((EntryRow::PERIOD_ID, count()))
        .group_by(EntryRow::PERIOD_ID)
        .all()
        .await?;
    for (period, count) in sealed {
        counts.entry(period).or_default().1 = count;
    }
    Ok(counts)
}
