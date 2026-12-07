//! Service của module `ledger`: sổ, tài khoản, đọc bút toán. Ghi bút toán ở [`crate::posting`], kỳ
//! và số dư ở [`crate::periods`], chuỗi băm ở [`crate::chain`]. Handler REST, tool MCP và bên cung
//! cấp `dyn Ledger` chỉ gọi vào đây.

use autoxide_kernel::time::{Date, Timestamp};
use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{
    Col, Cond, ControlPlane, Handle, InTenant, Queries as _, TenantDb, TenantKey, TenantTx,
};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Outbox;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::reference::Submitted;
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_organizations::api::OrgDirectory;
use uuid::Uuid;

use crate::api::{AccountKey, Entry, EntryLine, Side, normal_side_of};
use crate::entity::{Account, Balance, Book, Entry as EntryRow, Line, Period, Seal};
use crate::permissions::{ACCOUNTS_MANAGE, READ};

pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

pub(crate) struct LedgerService {
    pub databases: DatabaseRegistry,
    /// Handle control-plane của `ledger`: chỉ để mở handle quét mọi khách ở các việc nền cố ý quét cả database
    /// (job niêm phong, job hết hạn…, bước kiểm của `autoxide doctor`) — `ControlPlane::all_tenants_in`.
    pub control: ControlPlane,
    pub outbox: Outbox,
    /// Múi giờ và tiền tệ mặc định của nút (module `organizations`); không có thì UTC và VND.
    pub directory: Option<Arc<dyn OrgDirectory>>,
    /// Cổng thanh toán các module bộ nối góp vào (`StartContext::contribute`).
    pub gateways: Vec<Arc<dyn autoxide_kernel::unstable::payment::PaymentGateway>>,
    /// Đối tác chi hộ (`StartContext::contribute`).
    pub payout_gateways: Vec<Arc<dyn autoxide_kernel::unstable::payment::PayoutGateway>>,
    /// Nguồn biến động số dư ngân hàng (`StartContext::contribute`).
    pub bank_feeds: Vec<Arc<dyn autoxide_kernel::unstable::payment::BankFeed>>,
    /// Nguồn tỉ giá (`StartContext::contribute`).
    pub rate_sources: Vec<Arc<dyn autoxide_kernel::unstable::payment::ExchangeRateSource>>,
    /// Engine thuế (module `tax`, đăng ký trước) cho khấu trừ thay; không có thì không khấu trừ được.
    pub tax: Option<Arc<dyn autoxide_tax::api::TaxEngine>>,
    pub jobs: autoxide_kernel::job::JobQueue,
    pub config: crate::config::LedgerConfig,
    /// Định tuyến webhook về đúng khách theo định danh trong URL (bước 70 P7).
    pub accounts: Option<autoxide_kernel::unstable::provider::ProviderAccounts>,
    /// Cấu hình theo khách (cổng thanh toán mặc định khi có nhiều cổng).
    pub settings: Option<Arc<dyn autoxide_kernel::tenancy::TenantSettings>>,
    /// Tên miền đã xác minh của khách (chế độ nhiều khách): địa chỉ quay về sau khi trả (P-5).
    pub domains: Option<Arc<autoxide_kernel::unstable::tenancy::TenantDomains>>,
}

/// Cổng thanh toán dùng khi một lượt thu không nêu `provider` mà máy chủ có nhiều cổng (bước 70 P8).
pub(crate) const DEFAULT_PROVIDER: autoxide_kernel::tenancy::TenantSetting =
    autoxide_kernel::tenancy::TenantSetting::new(
        "ledger.payments.default_provider",
        "Payment partner used when a payment does not name one and this server has several (e.g. \
         `momo`). Unset: each payment must name its partner.",
    );

impl LedgerService {
    /// Khách của webhook tới `/api/v1/ledger/{kind}/{provider}/{hook}`: tìm từ định danh `hook`
    /// trước khi kiểm chữ ký. Định danh sai → `provider.webhook_unknown`.
    pub(crate) async fn webhook_tenant(
        &self,
        kind: &str,
        provider: &str,
        hook: &str,
    ) -> Result<autoxide_kernel::tenancy::TenantContext, Error> {
        let accounts = self
            .accounts
            .as_ref()
            .ok_or_else(autoxide_kernel::unstable::provider::webhook_unknown)?;
        accounts.resolve_webhook(&format!("/api/v1/ledger/{kind}/{provider}"), hook).await
    }
}

// ---- Lỗi ----------------------------------------------------------------------------------------

pub(crate) fn book_not_found() -> Error {
    Error::not_found(
        "ledger.book_not_found",
        "This unit has no book, or it is outside your scope. Open one with `POST /api/v1/ledger/books`.",
    )
}

pub(crate) fn account_not_found() -> Error {
    Error::not_found("ledger.account_not_found", "There is no such ledger account.")
}

pub(crate) fn entry_not_found() -> Error {
    Error::not_found("ledger.entry_not_found", "There is no such ledger entry.")
}

pub(crate) fn account_closed() -> Error {
    Error::conflict("ledger.account_closed", "The account is closed and takes no new entries.")
}

pub(crate) fn account_not_empty(balance: Money) -> Error {
    Error::conflict(
        "ledger.account_not_empty",
        "The account still has a balance of {balance}; post an entry that brings it to zero before closing it.",
    )
    .with_param("balance", balance)
}

pub(crate) fn currency_mixed() -> Error {
    Error::new(
        ErrorKind::Validation,
        "ledger.currency_mixed",
        "Every line of an entry, and its account, must use the same currency.",
    )
}

pub(crate) fn exchange_rate_missing(base: Currency, quote: Currency, on: Date) -> Error {
    Error::new(
        ErrorKind::Validation,
        "ledger.exchange_rate_missing",
        "There is no {base}/{quote} exchange rate for {date}. Post in the book currency, or add \
         the rate first.",
    )
    .with_param("base", base.code())
    .with_param("quote", quote.code())
    .with_param("date", on.format("%Y-%m-%d").to_string())
}

// ---- Kiểm đầu vào -------------------------------------------------------------------------------

/// Mục đích: chữ thường, số, `_`, các phần cách nhau bằng `.`; tối đa 64 ký tự.
pub(crate) fn valid_purpose(purpose: &str) -> bool {
    let words_ok = purpose.split('.').all(|word| {
        let mut chars = word.chars();
        chars.next().is_some_and(|first| first.is_ascii_lowercase())
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    });
    (1..=64).contains(&purpose.len()) && words_ok
}

/// Mã module / loại chứng từ: như mục đích (vd `orders`, `order`).
pub(crate) fn valid_name(name: &str) -> bool {
    valid_purpose(name)
}

/// ID đối tượng: 1–100 ký tự ASCII nhìn thấy được.
pub(crate) fn valid_id(id: &str) -> bool {
    (1..=100).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_graphic())
}

/// Kiểm khoá tài khoản, thêm lỗi vào `problems` với tiền tố `field`.
pub(crate) fn check_key(key: &AccountKey, field: &str, problems: &mut Vec<FieldError>) {
    if !valid_purpose(&key.purpose) {
        problems.push(FieldError::new(
            format!("{field}purpose"),
            "format",
            "must be lowercase words joined by `.`, e.g. `revenue.sales`",
        ));
    }
    if let Some(party) = &key.counterparty {
        if !valid_name(&party.kind) {
            problems.push(FieldError::new(
                format!("{field}counterparty_kind"),
                "format",
                "must be lowercase words joined by `.`, e.g. `org` or `customer`",
            ));
        }
        if !valid_id(&party.id) {
            problems.push(FieldError::new(
                format!("{field}counterparty_id"),
                "format",
                "must be 1 to 100 visible ASCII characters",
            ));
        }
    }
}

// ---- Mô tả ----------------------------------------------------------------------------------------

/// Hạn của lượt thu mới: hạn thường (`at + expiry`) hay `expires_by` của bên tạo, cái nào sớm hơn — link ở
/// đối tác hết hạn cùng lúc với chứng từ nguồn (UT-6). `expires_by` đã qua → lỗi của ô đó vào `problems`.
pub(crate) fn payment_deadline(
    usual: Timestamp,
    expires_by: Option<Timestamp>,
    problems: &mut Vec<FieldError>,
) -> Timestamp {
    match expires_by {
        Some(cap) if cap <= Timestamp::now() => {
            problems.push(FieldError::new("expires_by", "past", "must be in the future"));
            usual
        }
        Some(cap) => cap.min(usual),
        None => usual,
    }
}

/// Chạy `work` (mở transaction ghi của mình rồi commit) như `reference::submit_once` của kernel, trên handle `db` của
/// khách: chạy lại khi database báo xung đột tạm (như `write_with_retry`), và chạy lại MỘT lần khi bên kia vừa ghi
/// cùng `reference` (vi phạm unique, Postgres — lớp `db` báo bằng mã `db.unique_violation`) để lần này thấy bản ghi
/// của bên kia. `work` phải chịu được chạy lại.
pub(crate) async fn submit_once<T, F, Work>(
    db: &TenantDb<'_>,
    mut work: F,
) -> Result<Submitted<T>, Error>
where
    F: FnMut() -> Work,
    Work: std::future::Future<Output = Result<Submitted<T>, Error>>,
{
    let mut raced = false;
    loop {
        match db.write_with_retry(&mut work).await {
            Err(error) if !raced && autoxide_kernel::db::is_unique_violation(&error) => {
                raced = true;
            }
            outcome => return outcome,
        }
    }
}

pub(crate) fn money(minor: i64, currency: &str) -> Result<Money, Error> {
    Money::from_columns(minor, currency)
}

fn describe_line(row: &Line) -> Result<EntryLine, Error> {
    Ok(EntryLine {
        line_no: row.line_no,
        account_id: row.account_id,
        side: Side::parse(&row.side)
            .ok_or_else(|| Error::internal("ledger line has a bad side"))?,
        amount: money(row.amount_minor, &row.amount_currency)?,
        base_amount: money(row.base_minor, &row.base_currency)?,
        exchange_rate: row.exchange_rate.clone(),
    })
}

// Hàm đọc nhận mọi handle của MỘT khách (`H: Handle<Access = InTenant>`: `TenantRead`, `TenantTx`, `TenantSnapshot`):
// generic như `C: ConnectionTrait` cũ, để cùng một hàm chạy trên kết nối đọc hay trong transaction ghi của bên gọi.
// Handle tự lọc theo khách nên hàm không cần `TenantContext`.

/// Mô tả các bút toán `rows` kèm dòng và bút toán đảo chúng: hai câu cho cả trang.
pub(crate) async fn describe_entries<H: Handle<Access = InTenant>>(
    handle: &H,
    rows: Vec<EntryRow>,
) -> Result<Vec<Entry>, Error> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    let lines = handle
        .find::<Line>()
        .filter(Line::ENTRY_ID.is_in(ids.clone()))
        .order_asc(Line::ENTRY_ID)
        .order_asc(Line::LINE_NO)
        .all()
        .await?;
    let mut by_entry: HashMap<Uuid, Vec<EntryLine>> = HashMap::new();
    for row in &lines {
        by_entry.entry(row.entry_id).or_default().push(describe_line(row)?);
    }
    let reversals = handle
        .find::<EntryRow>()
        .filter(EntryRow::REVERSES_ENTRY_ID.is_in(ids.iter().copied().map(Some)))
        .all()
        .await?;
    let seals: HashMap<Uuid, (i64, Timestamp)> = handle
        .find::<Seal>()
        .filter(Seal::ENTRY_ID.is_in(ids.clone()))
        .all()
        .await?
        .into_iter()
        .map(|row| (row.entry_id, (row.sequence, row.sealed_at)))
        .collect();
    let reversed_by: HashMap<Uuid, Uuid> = reversals
        .iter()
        .filter_map(|row| row.reverses_entry_id.map(|original| (original, row.id)))
        .collect();
    Ok(rows
        .into_iter()
        .map(|row| Entry {
            lines: by_entry.remove(&row.id).unwrap_or_default(),
            sequence: seals.get(&row.id).map(|seal| seal.0),
            sealed_at: seals.get(&row.id).map(|seal| seal.1),
            reversed_by_entry_id: reversed_by.get(&row.id).copied(),
            id: row.id,
            book_id: row.book_id,
            org_id: row.org_id,
            period_id: row.period_id,
            effective_date: row.effective_date,
            posted_at: row.posted_at,
            description: row.description,
            source_module: row.source_module,
            source_kind: row.source_kind,
            source_id: row.source_id,
            reference: row.reference,
            reverses_entry_id: row.reverses_entry_id,
            actor_user_id: row.actor_user_id,
        })
        .collect())
}

pub(crate) async fn describe_entry<H: Handle<Access = InTenant>>(
    handle: &H,
    row: EntryRow,
) -> Result<Entry, Error> {
    describe_entries(handle, vec![row])
        .await?
        .pop()
        .ok_or_else(|| Error::internal("a described ledger entry vanished"))
}

/// Một tài khoản kèm số dư hiện tại.
#[derive(Debug, Clone)]
pub(crate) struct AccountView {
    pub account: Account,
    pub balance: Money,
}

/// Cách sửa một tài khoản (`PATCH`): trường `None` thì giữ nguyên; `Some(None)` thì bỏ giá trị.
#[derive(Debug, Clone, Default)]
pub(crate) struct AccountChange {
    pub name: Option<Option<String>>,
    pub floor: Option<Option<Money>>,
    pub external_code: Option<Option<String>>,
    pub status: Option<String>,
}

/// Bộ lọc danh sách tài khoản.
#[derive(Debug, Clone, Default)]
pub(crate) struct AccountFilter {
    pub purpose: Option<String>,
    pub counterparty_kind: Option<String>,
    pub counterparty_id: Option<String>,
}

/// Bộ lọc danh sách bút toán.
#[derive(Debug, Clone, Default)]
pub(crate) struct EntryFilter {
    pub book_org: Option<OrgId>,
    pub source_module: Option<String>,
    pub source_id: Option<String>,
    pub from: Option<Date>,
    pub to: Option<Date>,
}

impl LedgerService {
    // ---- Cài đặt của nút --------------------------------------------------------------------

    async fn setting(&self, tenant: &TenantContext, org: OrgId, key: &str) -> Option<String> {
        let directory = self.directory.as_ref()?;
        match directory.setting(tenant, org, key).await {
            Ok(found) => found?.value?.as_str().map(str::to_owned),
            Err(error) => {
                tracing::warn!(error = %error, key, "cannot read a unit setting; using the default");
                None
            }
        }
    }

    /// Hôm nay của nút theo ngày thuế (`TaxEngine::tax_date`: múi giờ của vùng thuế trong hồ sơ thuế, rồi
    /// `organizations.timezone`, rồi UTC). Ngày ghi sổ phải trùng ngày lập hoá đơn và ngày thuế của đơn — bút
    /// toán GTGT đầu ra lúc 00:30 ngày 01/01/2027 giờ Việt Nam thuộc năm 2027 (LG-2). Không có `tax`: múi giờ
    /// của nút.
    pub(crate) async fn today(&self, tenant: &TenantContext, org: OrgId) -> Date {
        if let Some(engine) = &self.tax {
            match engine.tax_date(tenant, org, Timestamp::now()).await {
                Ok(day) => return day,
                Err(error) => {
                    tracing::warn!(error = %error, "cannot compute the tax date; using the unit time zone");
                }
            }
        }
        let zone = self
            .setting(tenant, org, "organizations.timezone")
            .await
            .and_then(|name| autoxide_kernel::time::TimeZone::get(&name));
        match zone {
            Some(zone) => Timestamp::now().date_in(&zone),
            None => Timestamp::now().date_utc(),
        }
    }

    /// Tiền hạch toán mặc định của sổ mới: `organizations.currency` của nút, hay VND.
    async fn default_currency(&self, tenant: &TenantContext, org: OrgId) -> Currency {
        let code = self.setting(tenant, org, "organizations.currency").await;
        code.and_then(|code| Currency::parse(&code).ok()).unwrap_or(Currency::VND)
    }

    /// Tiền hạch toán của sổ của `org` (chưa mở: tiền mặc định của nút).
    pub(crate) async fn book_currency(
        &self,
        tenant: &TenantContext,
        org: OrgId,
    ) -> Result<Currency, Error> {
        match Self::find_book(&tenant.db().read(), org).await? {
            Some(book) => Currency::parse(&book.base_currency),
            None => Ok(self.default_currency(tenant, org).await),
        }
    }

    // ---- Sổ ------------------------------------------------------------------------------------

    pub(crate) async fn find_book<H: Handle<Access = InTenant>>(
        handle: &H,
        org: OrgId,
    ) -> Result<Option<Book>, Error> {
        handle.find::<Book>().filter(Book::ORG_ID.eq(org.as_uuid())).one().await
    }

    /// Sổ của nút `org`, mở (tiền hạch toán mặc định) nếu chưa có. Cho module khác qua `dyn Ledger`.
    pub(crate) async fn ensure_book(
        &self,
        tenant: &TenantContext,
        org: OrgId,
    ) -> Result<Book, Error> {
        if let Some(found) = Self::find_book(&tenant.db().read(), org).await? {
            return Ok(found);
        }
        let currency = self.default_currency(tenant, org).await;
        let (_, book) = self.insert_book(tenant, org, currency, 1, None).await?;
        Ok(book)
    }

    /// Mở sổ nếu chưa có; trả (số dòng vừa thêm, sổ của nút). Sổ đọc lại TRONG transaction ghi (như đọc trên kết nối
    /// ghi trước đây): không đọc replica có thể chưa thấy dòng vừa thêm.
    async fn insert_book(
        &self,
        tenant: &TenantContext,
        org: OrgId,
        currency: Currency,
        fiscal_year_start_month: i32,
        guard: Option<&Principal>,
    ) -> Result<(u64, Book), Error> {
        let row = Book {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org.as_uuid(),
            base_currency: currency.code().to_owned(),
            fiscal_year_start_month,
            closed_through: None,
            created_at: now(),
        };
        let transaction = tenant.db().begin_write().await?;
        if let Some(principal) = guard {
            principal
                .require_write_at(&transaction, &ACCOUNTS_MANAGE, OrgTarget::new(org, None))
                .await?;
        }
        // `ON CONFLICT DO NOTHING`: hai bên cùng mở sổ cho một nút thì một bên thắng, không lỗi
        // giữa transaction.
        let inserted = transaction
            .insert(row)
            .on_conflict_do_nothing([Book::TENANT_ID.key(), Book::ORG_ID.key()])
            .exec()
            .await?;
        let book = Self::find_book(&transaction, org)
            .await?
            .ok_or_else(|| Error::internal("a ledger book vanished after it was written"))?;
        transaction.commit().await?;
        Ok((inserted, book))
    }

    /// Mở sổ cho nút `org` (REST): `ledger.book_exists` khi đã có.
    pub(crate) async fn create_book(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: OrgId,
        base_currency: Option<String>,
        fiscal_year_start_month: Option<i32>,
    ) -> Result<Book, Error> {
        principal.require(&ACCOUNTS_MANAGE)?;
        let mut problems = Vec::new();
        let currency = match base_currency {
            Some(code) => match Currency::parse(&code) {
                Ok(currency) => Some(currency),
                Err(_) => {
                    problems.push(FieldError::new(
                        "base_currency",
                        "invalid",
                        "must be an ISO 4217 currency code, e.g. `VND`",
                    ));
                    None
                }
            },
            None => None,
        };
        let month = fiscal_year_start_month.unwrap_or(1);
        if !(1..=12).contains(&month) {
            problems.push(FieldError::new("fiscal_year_start_month", "range", "must be 1 to 12"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        principal
            .require_at(&tenant.db().read(), &ACCOUNTS_MANAGE, OrgTarget::new(org, None))
            .await?;
        self.require_unit(tenant, org).await?;
        let currency = match currency {
            Some(currency) => currency,
            None => self.default_currency(tenant, org).await,
        };
        let (inserted, book) =
            self.insert_book(tenant, org, currency, month, Some(principal)).await?;
        if inserted == 0 {
            return Err(Error::conflict(
                "ledger.book_exists",
                "This unit already has a book. Each unit has at most one.",
            ));
        }
        Ok(book)
    }

    pub(crate) async fn list_books(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Book>, Error> {
        let condition = principal.scope(&READ, Book::ORG_ID, None::<Col<Book, Uuid>>)?;
        tenant.db().read().find::<Book>().filter(condition).page(Book::ID, page).await
    }

    /// Sổ `id` cho người có `permission` ở nút của sổ; ngoài phạm vi: như không có.
    pub(crate) async fn book_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::Permission,
        id: Uuid,
    ) -> Result<Book, Error> {
        principal.require(permission)?;
        let read = tenant.db().read();
        let found =
            read.find::<Book>().filter(Book::ID.eq(id)).one().await?.ok_or_else(book_not_found)?;
        principal
            .require_at(&read, permission, OrgTarget::new(OrgId::from_uuid(found.org_id), None))
            .await
            .map_err(
                |error| if error.code() == "org_out_of_scope" { book_not_found() } else { error },
            )?;
        Ok(found)
    }

    /// Sổ của nút `org` cho người có `permission` ở nút đó.
    pub(crate) async fn book_of(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::Permission,
        org: OrgId,
    ) -> Result<Book, Error> {
        principal.require(permission)?;
        let read = tenant.db().read();
        principal.require_at(&read, permission, OrgTarget::new(org, None)).await.map_err(
            |error| if error.code() == "org_out_of_scope" { book_not_found() } else { error },
        )?;
        Self::find_book(&read, org).await?.ok_or_else(book_not_found)
    }

    // ---- Tài khoản -----------------------------------------------------------------------------

    /// Tìm hay mở tài khoản mang khoá `key` trong sổ `book`, trong `transaction` ghi của bút toán.
    /// Mở mới cần `normal_side` (mặc định theo mục đích cơ bản).
    pub(crate) async fn find_or_open(
        transaction: &TenantTx,
        book: &Book,
        key: &AccountKey,
        normal_side: Option<Side>,
        floor_minor: Option<i64>,
        name: Option<String>,
    ) -> Result<(Account, bool), Error> {
        let (kind, id) = key
            .counterparty
            .as_ref()
            .map_or((String::new(), String::new()), |party| (party.kind.clone(), party.id.clone()));
        let matches = Cond::all()
            .with(Account::BOOK_ID.eq(book.id))
            .with(Account::PURPOSE.eq(key.purpose.clone()))
            .with(Account::COUNTERPARTY_KIND.eq(kind.clone()))
            .with(Account::COUNTERPARTY_ID.eq(id.clone()))
            .with(Account::CURRENCY.eq(key.currency.code().to_owned()));
        if let Some(found) = transaction.find::<Account>().filter(matches.clone()).one().await? {
            return Ok((found, false));
        }
        let Some(side) = normal_side.or_else(|| normal_side_of(&key.purpose)) else {
            return Err(Error::validation(vec![FieldError::new(
                "normal_side",
                "required",
                "is required for a purpose outside the basic set; open the account first",
            )]));
        };
        let at = now();
        let account_id = Uuid::now_v7();
        let row = Account {
            id: account_id,
            tenant_id: book.tenant_id,
            book_id: book.id,
            org_id: book.org_id,
            purpose: key.purpose.clone(),
            counterparty_kind: kind,
            counterparty_id: id,
            currency: key.currency.code().to_owned(),
            normal_side: side.as_str().to_owned(),
            floor_minor,
            external_code: None,
            name,
            status: "active".to_owned(),
            created_at: at,
            updated_at: at,
        };
        let inserted = transaction
            .insert(row)
            .on_conflict_do_nothing([
                Account::TENANT_ID.key(),
                Account::BOOK_ID.key(),
                Account::PURPOSE.key(),
                Account::COUNTERPARTY_KIND.key(),
                Account::COUNTERPARTY_ID.key(),
                Account::CURRENCY.key(),
            ])
            .exec()
            .await?;
        if inserted == 1 {
            transaction
                .insert(Balance {
                    account_id,
                    tenant_id: book.tenant_id,
                    balance_minor: 0,
                    currency: key.currency.code().to_owned(),
                })
                .exec()
                .await?;
        }
        let found = transaction
            .find::<Account>()
            .filter(matches)
            .one()
            .await?
            .ok_or_else(|| Error::internal("a ledger account vanished"))?;
        Ok((found, inserted == 1))
    }

    /// Mở tài khoản (REST, `dyn Ledger`): trả tài khoản đã có nếu cùng khoá (`false`: đã có).
    pub(crate) async fn open_account(
        &self,
        tenant: &TenantContext,
        key: &AccountKey,
        normal_side: Option<Side>,
        floor_minor: Option<i64>,
        name: Option<String>,
        guard: Option<&Principal>,
    ) -> Result<(Account, bool), Error> {
        let (found, created, _) = self
            .open_account_inner(tenant, key, normal_side, floor_minor, name, guard, false)
            .await?;
        Ok((found, created))
    }

    /// Như [`open_account`](Self::open_account); `with_balance`: đọc luôn số dư trong cùng transaction ghi (REST
    /// trả kèm số dư — đọc trên kết nối ghi như trước, không đọc replica có thể chậm).
    #[allow(clippy::too_many_arguments)]
    async fn open_account_inner(
        &self,
        tenant: &TenantContext,
        key: &AccountKey,
        normal_side: Option<Side>,
        floor_minor: Option<i64>,
        name: Option<String>,
        guard: Option<&Principal>,
        with_balance: bool,
    ) -> Result<(Account, bool, Option<Money>), Error> {
        let mut problems = Vec::new();
        check_key(key, "", &mut problems);
        check_name(name.as_deref(), &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let book = self.ensure_book(tenant, key.book).await?;
        let (book, key) = (&book, key);
        let db = tenant.db();
        db.write_with_retry(move || {
            let name = name.clone();
            async move {
                let transaction = db.begin_write().await?;
                if let Some(principal) = guard {
                    let target = OrgTarget::new(key.book, None);
                    principal.require_write_at(&transaction, &ACCOUNTS_MANAGE, target).await?;
                }
                let (found, created) =
                    Self::find_or_open(&transaction, book, key, normal_side, floor_minor, name)
                        .await?;
                let balance = if with_balance {
                    Some(Self::account_view(&transaction, found.clone()).await?.balance)
                } else {
                    None
                };
                transaction.commit().await?;
                Ok((found, created, balance))
            }
        })
        .await
    }

    /// Mở tài khoản qua REST / MCP: cần `ledger.accounts_manage` ở nút của sổ.
    pub(crate) async fn open_account_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &AccountKey,
        normal_side: Option<Side>,
        floor: Option<Money>,
        name: Option<String>,
    ) -> Result<(AccountView, bool), Error> {
        principal.require(&ACCOUNTS_MANAGE)?;
        if floor.is_some_and(|floor| floor.currency() != key.currency) {
            return Err(Error::validation(vec![FieldError::new(
                "floor",
                "currency",
                "must be in the currency of the account",
            )]));
        }
        let floor_minor = floor.map(Money::minor);
        principal
            .require_at(&tenant.db().read(), &ACCOUNTS_MANAGE, OrgTarget::new(key.book, None))
            .await?;
        self.require_unit(tenant, key.book).await?;
        let (row, created, balance) = self
            .open_account_inner(tenant, key, normal_side, floor_minor, name, Some(principal), true)
            .await?;
        let balance = match balance {
            Some(balance) => balance,
            None => money(0, &row.currency)?,
        };
        Ok((AccountView { account: row, balance }, created))
    }

    /// Nút `org` có trong cây tổ chức (khi có module `organizations`).
    async fn require_unit(&self, tenant: &TenantContext, org: OrgId) -> Result<(), Error> {
        if let Some(directory) = &self.directory
            && directory.unit(tenant, org).await?.is_none()
        {
            return Err(Error::validation(vec![FieldError::new(
                "org_id",
                "unknown",
                "there is no organization unit with this id",
            )]));
        }
        Ok(())
    }

    pub(crate) async fn account_view<H: Handle<Access = InTenant>>(
        handle: &H,
        row: Account,
    ) -> Result<AccountView, Error> {
        let found = handle.find::<Balance>().filter(Balance::ACCOUNT_ID.eq(row.id)).one().await?;
        let balance = money(found.map_or(0, |found| found.balance_minor), &row.currency)?;
        Ok(AccountView { account: row, balance })
    }

    /// Tài khoản `id` cho người có `permission` ở nút của sổ; ngoài phạm vi: như không có.
    pub(crate) async fn account_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::Permission,
        id: Uuid,
    ) -> Result<Account, Error> {
        principal.require(permission)?;
        let read = tenant.db().read();
        let found = read
            .find::<Account>()
            .filter(Account::ID.eq(id))
            .one()
            .await?
            .ok_or_else(account_not_found)?;
        principal
            .require_at(&read, permission, OrgTarget::new(OrgId::from_uuid(found.org_id), None))
            .await
            .map_err(|error| {
                if error.code() == "org_out_of_scope" { account_not_found() } else { error }
            })?;
        Ok(found)
    }

    /// Tài khoản `id` kèm số dư hiện tại, cho người có `ledger.read` ở nút của sổ.
    pub(crate) async fn account_detail(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<AccountView, Error> {
        let found = self.account_for(tenant, principal, &READ, id).await?;
        Self::account_view(&tenant.db().read(), found).await
    }

    pub(crate) async fn list_accounts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        book_id: Uuid,
        filter: AccountFilter,
        page: &PageRequest,
    ) -> Result<Page<AccountView>, Error> {
        let book = self.book_for(tenant, principal, &READ, book_id).await?;
        let mut condition = Cond::all().with(Account::BOOK_ID.eq(book.id));
        if let Some(purpose) = filter.purpose {
            condition = condition.with(Account::PURPOSE.eq(purpose));
        }
        if let Some(kind) = filter.counterparty_kind {
            condition = condition.with(Account::COUNTERPARTY_KIND.eq(kind));
        }
        if let Some(id) = filter.counterparty_id {
            condition = condition.with(Account::COUNTERPARTY_ID.eq(id));
        }
        let read = tenant.db().read();
        let page = read.find::<Account>().filter(condition).page(Account::ID, page).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|row| row.id).collect();
        let balances: HashMap<Uuid, i64> = read
            .find::<Balance>()
            .filter(Balance::ACCOUNT_ID.is_in(ids))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.account_id, row.balance_minor))
            .collect();
        let Page { data, pagination } = page;
        let mut views = Vec::with_capacity(data.len());
        for row in data {
            let balance = money(balances.get(&row.id).copied().unwrap_or(0), &row.currency)?;
            views.push(AccountView { account: row, balance });
        }
        Ok(Page { data: views, pagination })
    }

    /// Sửa tên, sàn, mã ngoài, trạng thái của tài khoản `id`.
    pub(crate) async fn update_account(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: AccountChange,
    ) -> Result<AccountView, Error> {
        let found = self.account_for(tenant, principal, &ACCOUNTS_MANAGE, id).await?;
        let mut problems = Vec::new();
        if let Some(Some(name)) = &change.name {
            check_name(Some(name), &mut problems);
        }
        if let Some(Some(code)) = &change.external_code
            && !(1..=32).contains(&code.len())
        {
            problems.push(FieldError::new("external_code", "length", "must be 1 to 32 characters"));
        }
        if let Some(Some(floor)) = change.floor
            && floor.currency().code() != found.currency
        {
            problems.push(FieldError::new(
                "floor",
                "currency",
                "must be in the currency of the account",
            ));
        }
        if let Some(status) = &change.status
            && !["active", "closed"].contains(&status.as_str())
        {
            problems.push(FieldError::new("status", "invalid", "must be `active` or `closed`"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(
                &transaction,
                &ACCOUNTS_MANAGE,
                OrgTarget::new(OrgId::from_uuid(found.org_id), None),
            )
            .await?;
        // Khoá dòng tài khoản trước (cùng thứ tự với bút toán: tài khoản rồi số dư): bút toán đang
        // ghi xong thì mới đổi; bút toán sau chờ và thấy sàn / trạng thái mới. Sửa từ bản vừa khoá
        // để không ghi đè thay đổi của người khác bằng bản đọc ở trên.
        let found = transaction
            .find::<Account>()
            .filter(Account::ID.eq(found.id))
            .for_update()
            .one()
            .await?
            .ok_or_else(account_not_found)?;
        // Sàn mới phải đúng với số dư hiện tại; đóng tài khoản cần số dư 0 (đóng rồi thì không bút toán nào — kể cả bút
        // toán đảo — đưa số dư về 0 được, và bút toán `ledger` tự ghi vào tài khoản đó hỏng mãi): khoá dòng số dư rồi so.
        let floor = change.floor.and_then(|floor| floor.map(Money::minor));
        let closing = change.status.as_deref() == Some("closed") && found.status != "closed";
        if floor.is_some() || closing {
            let current = transaction
                .find::<Balance>()
                .filter(Balance::ACCOUNT_ID.eq(found.id))
                .for_update()
                .one()
                .await?
                .map_or(0, |row| row.balance_minor);
            if closing && current != 0 {
                return Err(account_not_empty(money(current, &found.currency)?));
            }
            if let Some(floor) = floor
                && current < floor
            {
                return Err(Error::validation(vec![
                    FieldError::new(
                        "floor",
                        "above_balance",
                        "must not be above the current balance ({balance})",
                    )
                    .with_param("balance", money(current, &found.currency)?),
                ]));
            }
        }
        let mut update = transaction
            .update::<Account>()
            .set(Account::UPDATED_AT, now())
            .filter(Account::ID.eq(found.id));
        if let Some(name) = change.name {
            update = update.set(Account::NAME, name);
        }
        if let Some(floor) = change.floor {
            update = update.set(Account::FLOOR_MINOR, floor.map(Money::minor));
        }
        if let Some(code) = change.external_code {
            update = update.set(Account::EXTERNAL_CODE, code);
        }
        if let Some(status) = change.status {
            update = update.set(Account::STATUS, status);
        }
        let saved = update
            .returning()
            .await?
            .pop()
            .ok_or_else(|| Error::internal("a locked ledger account vanished"))?;
        let view = Self::account_view(&transaction, saved).await?;
        transaction.commit().await?;
        Ok(view)
    }

    // ---- Bút toán (đọc) ------------------------------------------------------------------------

    pub(crate) async fn entry_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Entry, Error> {
        principal.require(&READ)?;
        let read = tenant.db().read();
        let found = read
            .find::<EntryRow>()
            .filter(EntryRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(entry_not_found)?;
        principal
            .require_at(&read, &READ, OrgTarget::new(OrgId::from_uuid(found.org_id), None))
            .await
            .map_err(
                |error| if error.code() == "org_out_of_scope" { entry_not_found() } else { error },
            )?;
        describe_entry(&read, found).await
    }

    pub(crate) async fn list_entries(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: EntryFilter,
        page: &PageRequest,
    ) -> Result<Page<Entry>, Error> {
        let mut condition =
            principal.scope(&READ, EntryRow::ORG_ID, None::<Col<EntryRow, Uuid>>)?;
        if let Some(org) = filter.book_org {
            condition = condition.with(EntryRow::ORG_ID.eq(org.as_uuid()));
        }
        if let Some(module) = filter.source_module {
            condition = condition.with(EntryRow::SOURCE_MODULE.eq(module));
        }
        if let Some(id) = filter.source_id {
            condition = condition.with(EntryRow::SOURCE_ID.eq(Some(id)));
        }
        if let Some(from) = filter.from {
            condition = condition.with(EntryRow::EFFECTIVE_DATE.gte(from));
        }
        if let Some(to) = filter.to {
            condition = condition.with(EntryRow::EFFECTIVE_DATE.lte(to));
        }
        let read = tenant.db().read();
        let page = read.find::<EntryRow>().filter(condition).page(EntryRow::ID, page).await?;
        let Page { data, pagination } = page;
        Ok(Page { data: describe_entries(&read, data).await?, pagination })
    }

    /// Các dòng của tài khoản `id`, mới nhất trước theo mặc định.
    pub(crate) async fn account_lines(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Line>, Error> {
        let found = self.account_for(tenant, principal, &READ, id).await?;
        tenant
            .db()
            .read()
            .find::<Line>()
            .filter(Line::ACCOUNT_ID.eq(found.id))
            .page(Line::ID, page)
            .await
    }
}

fn check_name(name: Option<&str>, problems: &mut Vec<FieldError>) {
    if name.is_some_and(|name| !(1..=200).contains(&name.chars().count())) {
        problems.push(FieldError::new("name", "length", "must be 1 to 200 characters long"));
    }
}

/// Số đếm niêm phong của một sổ (hay một kỳ của sổ).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SealStatus {
    pub total: u64,
    pub sealed: u64,
    pub oldest_unsealed_at: Option<Timestamp>,
}

/// Khoá tối đa của một lần [`LedgerService::balances_of_keys`].
pub(crate) const MAX_BALANCE_KEYS: usize = 500;

impl LedgerService {
    /// Số dư của nhiều khoá tài khoản, cùng thứ tự (`dyn Ledger::balances`). Hiện tại: hai câu cho
    /// mọi khoá (tài khoản, số dư cộng dồn); tại ngày `as_of`: mỗi tài khoản tìm thấy một lần tính.
    pub(crate) async fn balances_of_keys(
        &self,
        tenant: &TenantContext,
        keys: &[AccountKey],
        as_of: Option<Date>,
    ) -> Result<Vec<Money>, Error> {
        if keys.len() > MAX_BALANCE_KEYS {
            return Err(Error::validation(vec![
                FieldError::new("keys", "count", "must be at most {max} keys")
                    .with_param("max", MAX_BALANCE_KEYS),
            ]));
        }
        let read = tenant.db().read();
        let orgs: Vec<Uuid> = keys.iter().map(|key| key.book.as_uuid()).collect();
        let books = read.find::<Book>().filter(Book::ORG_ID.is_in(orgs)).all().await?;
        let book_of =
            |org: OrgId| books.iter().find(|row| row.org_id == org.as_uuid()).map(|row| row.id);
        let party = |key: &AccountKey| {
            key.counterparty.as_ref().map_or((String::new(), String::new()), |found| {
                (found.kind.clone(), found.id.clone())
            })
        };
        let mut any = Cond::any();
        let mut wanted = false;
        for key in keys {
            let Some(book_id) = book_of(key.book) else { continue };
            let (kind, id) = party(key);
            wanted = true;
            any = any.with(
                Cond::all()
                    .with(Account::BOOK_ID.eq(book_id))
                    .with(Account::PURPOSE.eq(key.purpose.clone()))
                    .with(Account::COUNTERPARTY_KIND.eq(kind))
                    .with(Account::COUNTERPARTY_ID.eq(id))
                    .with(Account::CURRENCY.eq(key.currency.code().to_owned())),
            );
        }
        let accounts =
            if wanted { read.find::<Account>().filter(any).all().await? } else { Vec::new() };
        let current: HashMap<Uuid, i64> = if as_of.is_none() && !accounts.is_empty() {
            read.find::<Balance>()
                .filter(Balance::ACCOUNT_ID.is_in(accounts.iter().map(|row| row.id)))
                .all()
                .await?
                .into_iter()
                .map(|row| (row.account_id, row.balance_minor))
                .collect()
        } else {
            HashMap::new()
        };
        let mut found = Vec::with_capacity(keys.len());
        for key in keys {
            let (kind, id) = party(key);
            let matched = book_of(key.book).and_then(|book_id| {
                accounts.iter().find(|row| {
                    row.book_id == book_id
                        && row.purpose == key.purpose
                        && row.counterparty_kind == kind
                        && row.counterparty_id == id
                        && row.currency == key.currency.code()
                })
            });
            let amount = match (matched, as_of) {
                (None, _) => Money::zero(key.currency),
                (Some(row), None) => {
                    money(current.get(&row.id).copied().unwrap_or(0), &row.currency)?
                }
                (Some(row), Some(_)) => Self::account_balance(&read, row, as_of).await?,
            };
            found.push(amount);
        }
        Ok(found)
    }

    /// Kiểm lại cả chuỗi băm của sổ `book_id` theo yêu cầu: đọc lại mọi bút toán đã niêm phong trên
    /// một bức ảnh nhất quán, so dấu băm. Chỉ đọc; tốn tỉ lệ với số bút toán của sổ.
    pub(crate) async fn verify_book(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        book_id: Uuid,
    ) -> Result<crate::chain::Verdict, Error> {
        let book = self.book_for(tenant, principal, &READ, book_id).await?;
        let snapshot = tenant.db().begin_snapshot().await?;
        let verdict = crate::chain::verify(&snapshot, TenantKey::new(tenant.id()), book.id).await;
        snapshot.finish().await?;
        let verdict = verdict?;
        if let crate::chain::Verdict::Broken { sequence, reason, .. } = &verdict {
            tracing::warn!(tenant_id = %tenant.id(), book_id = %book.id, sequence, reason, "ledger hash chain is broken");
        }
        Ok(verdict)
    }

    /// Bút toán của sổ `book_id` (hay kỳ `period_id`) đã vào chuỗi băm chưa: tổng, đã niêm phong,
    /// bút toán chưa niêm phong lâu nhất. Đếm theo index (sổ, ngày) và (bút toán) — không quét bảng.
    pub(crate) async fn seal_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        book_id: Uuid,
        period_id: Option<Uuid>,
    ) -> Result<SealStatus, Error> {
        let book = self.book_for(tenant, principal, &READ, book_id).await?;
        let read = tenant.db().read();
        let mut entries = Cond::all().with(EntryRow::BOOK_ID.eq(book.id));
        if let Some(period_id) = period_id {
            let found = read
                .find::<Period>()
                .filter(Period::ID.eq(period_id))
                .filter(Period::BOOK_ID.eq(book.id))
                .one()
                .await?
                .ok_or_else(|| {
                    Error::not_found(
                        "ledger.period_not_found",
                        "There is no such accounting period.",
                    )
                })?;
            entries = entries
                .with(EntryRow::EFFECTIVE_DATE.gte(found.starts_on))
                .with(EntryRow::EFFECTIVE_DATE.lte(found.ends_on));
        }
        let total = read.find::<EntryRow>().filter(entries.clone()).count().await?;
        // Câu con lọc theo sổ để đi theo khoá chính của bảng niêm phong (handle tự thêm lọc khách).
        let sealed_ids = read.sub(Seal::ENTRY_ID).filter(Seal::BOOK_ID.eq(book.id));
        let unsealed = entries.with(!EntryRow::ID.in_sub(sealed_ids));
        let pending = read.find::<EntryRow>().filter(unsealed.clone()).count().await?;
        let oldest = read
            .find::<EntryRow>()
            .filter(unsealed)
            .order_asc(EntryRow::ID)
            .one()
            .await?
            .map(|row| row.posted_at);
        let total = u64::try_from(total).unwrap_or_default();
        let pending = u64::try_from(pending).unwrap_or_default();
        Ok(SealStatus { total, sealed: total.saturating_sub(pending), oldest_unsealed_at: oldest })
    }
}
