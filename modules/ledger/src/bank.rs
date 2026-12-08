//! Chuyển khoản VietQR tự khớp (bước 36 mục 9): tài khoản ngân hàng của nút nhận, thanh toán
//! VietQR (mã QR mang mã chuyển khoản), biến động số dư qua `BankFeed` (webhook kiểu đẩy hay lịch
//! `ledger.poll_bank_feed` kiểu kéo), khớp tự động theo mã + số tiền (job
//! `ledger.match_bank_transaction`), sai lệch vào hàng chờ `ledger_exceptions`.
//!
//! Tiền vào thẳng tài khoản ngân hàng của người bán / khách (chế độ tự thu): nền tảng chỉ đọc
//! biến động để ghi sổ, không giữ tiền. Bút toán khi khớp: Nợ `cash.bank[tài khoản]` / Có
//! `receivable.customer`.

use autoxide_kernel::time::Duration;
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::unstable::payment::{
    BankAccountRef, BankBin, BankDirection, BankFeed, BankTransaction,
};
use autoxide_kernel::unstable::reference::{self, Reference, Submitted};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::api::{NewTransferPayment, Payment};
use crate::entity::{BankAccount, BankTransaction as BankTxnRow, Payment as PaymentRow};
use crate::events;
use crate::payments::{describe_payment, fresh};
use crate::permissions::{PAYMENTS_CREATE, READ, SETTINGS_MANAGE};
use crate::service::{
    LedgerService, exchange_rate_missing, now, submit_once, valid_id, valid_name,
};
use crate::vietqr;

pub(crate) const MATCH_BANK_TRANSACTION: &str = "ledger.match_bank_transaction";
pub(crate) const POLL_BANK_FEED: &str = "ledger.poll_bank_feed";
/// Tên "đối tác" của thanh toán chuyển khoản VietQR.
pub(crate) const VIETQR: &str = "vietqr";

pub(crate) fn bank_account_not_found() -> Error {
    Error::not_found(
        "ledger.bank_account_not_found",
        "There is no such bank account in your scope.",
    )
}

fn bank_feed_not_configured(provider: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "ledger.bank_feed_not_configured",
        "The bank feed `{provider}` is not set up on this server.",
    )
    .with_param("provider", provider)
}

/// Job khớp một biến động đã lưu.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct MatchBankTransaction {
    pub transaction_id: Uuid,
}

impl Job for MatchBankTransaction {
    const KIND: &'static str = MATCH_BANK_TRANSACTION;
}

/// Tài khoản ngân hàng mới (REST / MCP).
#[derive(Debug, Clone)]
pub(crate) struct NewBankAccount {
    pub org: OrgId,
    pub bank_bin: String,
    pub account_number: String,
    pub account_name: String,
    pub feed_provider: Option<String>,
}

/// Thay đổi tài khoản ngân hàng (REST). `None` là giữ nguyên; `feed_provider: Some(None)` là bỏ
/// nguồn biến động.
#[derive(Debug, Clone, Default)]
pub(crate) struct BankAccountChange {
    pub account_name: Option<String>,
    pub feed_provider: Option<Option<String>>,
    pub status: Option<String>,
}

/// Chuỗi VietQR mẫu và tài khoản nó trỏ tới.
#[derive(Debug, Clone)]
pub(crate) struct VietqrPreview {
    pub qr_payload: String,
    pub memo: String,
    pub amount: Money,
    pub account: BankAccount,
}

/// Lý do xuyên khách của lịch `ledger.poll_bank_feeds`: lịch chạy theo database (không có khách), việc tới hạn nằm rải ở mọi khách trên
/// database đó — quét mọi khách để tìm, rồi làm từng việc trong ngữ cảnh của đúng khách (`open_other_tenant`, cùng lý do).
pub(crate) const SWEEP_BANK_FEEDS: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "ledger.poll_bank_feeds",
        "Pull the bank statement lines of the bank accounts of every tenant that have a feed.",
    );

impl LedgerService {
    pub(crate) fn bank_feed(&self, provider: &str) -> Result<Arc<dyn BankFeed>, Error> {
        self.bank_feeds
            .iter()
            .find(|feed| feed.provider() == provider)
            .cloned()
            .ok_or_else(|| bank_feed_not_configured(provider))
    }

    // ---- Tài khoản ngân hàng ------------------------------------------------------------------

    pub(crate) async fn create_bank_account(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewBankAccount,
    ) -> Result<BankAccount, Error> {
        principal.may_attempt(&SETTINGS_MANAGE)?;
        principal
            .require_at(&tenant.db().read(), &SETTINGS_MANAGE, OrgTarget::unowned(input.org))
            .await?;
        let mut problems = Vec::new();
        if vietqr::bank(&input.bank_bin).is_none() {
            problems.push(FieldError::new(
                "bank_bin",
                "unknown",
                "is not a known bank BIN (6 digits, e.g. `970436`)",
            ));
        }
        let number = input.account_number.trim().to_owned();
        if !(1..=19).contains(&number.len()) || !number.bytes().all(|b| b.is_ascii_alphanumeric()) {
            problems.push(FieldError::new(
                "account_number",
                "format",
                "must be 1 to 19 letters or digits",
            ));
        }
        let name = input.account_name.trim().to_owned();
        if !(1..=50).contains(&name.chars().count()) {
            problems.push(FieldError::new(
                "account_name",
                "length",
                "must be 1 to 50 characters long",
            ));
        }
        if let Some(provider) = input.feed_provider.as_deref()
            && self.bank_feed(provider).is_err()
        {
            problems.push(FieldError::new(
                "feed_provider",
                "unknown",
                "is not a bank feed set up on this server",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let id = Uuid::now_v7();
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(&transaction, &SETTINGS_MANAGE, OrgTarget::unowned(input.org))
            .await?;
        let at = now();
        let saved = BankAccount {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: input.org.as_uuid(),
            bank_bin: input.bank_bin.clone(),
            account_number: number,
            account_name: name,
            feed_provider: input.feed_provider.clone(),
            feed_cursor: None,
            status: "active".to_owned(),
            created_at: at,
            updated_at: at,
        };
        // Trùng (khách, ngân hàng, số tài khoản) thì không chèn gì (0 dòng) → báo đã đăng ký.
        let inserted = transaction
            .insert(saved.clone())
            .on_conflict_do_nothing([
                BankAccount::TENANT_ID.key(),
                BankAccount::BANK_BIN.key(),
                BankAccount::ACCOUNT_NUMBER.key(),
            ])
            .exec()
            .await?;
        if inserted == 0 {
            return Err(Error::conflict(
                "ledger.bank_account_exists",
                "This bank account is already registered.",
            ));
        }
        transaction.commit().await?;
        Ok(saved)
    }

    /// Sửa tài khoản ngân hàng: tên chủ tài khoản, nguồn biến động, trạng thái. Mã ngân hàng và số
    /// tài khoản không đổi — tài khoản khác thì đăng ký mới (khoá chống trùng dựa vào hai cột đó).
    pub(crate) async fn update_bank_account(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: BankAccountChange,
    ) -> Result<BankAccount, Error> {
        principal.may_attempt(&SETTINGS_MANAGE)?;
        let read = tenant.db().read();
        // Ngoài phạm vi đọc thì như không có (404); đọc được mà không có quyền sửa ở nút → 403.
        let condition =
            principal.scope(&READ, BankAccount::ORG_ID, None::<Col<BankAccount, Uuid>>)?;
        let found = read
            .find::<BankAccount>()
            .filter(BankAccount::ID.eq(id))
            .filter(condition)
            .one()
            .await?
            .ok_or_else(bank_account_not_found)?;
        let org = OrgTarget::unowned(OrgId::from_uuid(found.org_id));
        principal.require_at(&read, &SETTINGS_MANAGE, org).await?;

        let mut problems = Vec::new();
        let name = change.account_name.as_deref().map(|name| name.trim().to_owned());
        if let Some(name) = &name
            && !(1..=50).contains(&name.chars().count())
        {
            problems.push(FieldError::new(
                "account_name",
                "length",
                "must be 1 to 50 characters long",
            ));
        }
        if let Some(Some(provider)) = change.feed_provider.as_ref()
            && self.bank_feed(provider).is_err()
        {
            problems.push(FieldError::new(
                "feed_provider",
                "unknown",
                "is not a bank feed set up on this server",
            ));
        }
        if let Some(status) = &change.status
            && !["active", "disabled"].contains(&status.as_str())
        {
            problems.push(FieldError::new("status", "invalid", "must be `active` or `disabled`"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }

        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &SETTINGS_MANAGE, org).await?;
        let mut update = transaction
            .update::<BankAccount>()
            .set(BankAccount::UPDATED_AT, now())
            .filter(BankAccount::ID.eq(found.id));
        if let Some(name) = name {
            update = update.set(BankAccount::ACCOUNT_NAME, name);
        }
        if let Some(provider) = change.feed_provider {
            // Đổi nguồn biến động thì con trỏ của nguồn cũ vô nghĩa với nguồn mới: đọc lại từ đầu.
            if provider != found.feed_provider {
                update = update.set(BankAccount::FEED_CURSOR, None);
            }
            update = update.set(BankAccount::FEED_PROVIDER, provider);
        }
        if let Some(status) = change.status {
            update = update.set(BankAccount::STATUS, status);
        }
        let saved = update.returning().await?.pop().ok_or_else(bank_account_not_found)?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// Chuỗi VietQR mẫu cho tài khoản `id` (không tạo thanh toán, không ghi gì): để kiểm số tài khoản
    /// đã đúng bằng cách quét thử bằng ứng dụng ngân hàng trước khi nhận tiền thật. Nội dung mặc định
    /// là một mã chuyển khoản mẫu cùng dạng mã thật.
    pub(crate) async fn preview_vietqr(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        amount: Money,
        memo: Option<String>,
    ) -> Result<VietqrPreview, Error> {
        principal.may_attempt(&READ)?;
        let condition =
            principal.scope(&READ, BankAccount::ORG_ID, None::<Col<BankAccount, Uuid>>)?;
        let account = tenant
            .db()
            .read()
            .find::<BankAccount>()
            .filter(BankAccount::ID.eq(id))
            .filter(condition)
            .one()
            .await?
            .ok_or_else(bank_account_not_found)?;
        let mut problems = Vec::new();
        if !amount.is_positive() || amount.currency() != Currency::VND {
            problems.push(FieldError::new(
                "amount",
                "range",
                "must be a positive amount in VND (VietQR transfers are in VND)",
            ));
        }
        let memo = memo.map(|memo| memo.trim().to_owned());
        if let Some(memo) = &memo
            && (!(1..=25).contains(&memo.len())
                || !memo.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' '))
        {
            problems.push(FieldError::new(
                "memo",
                "format",
                "must be 1 to 25 letters, digits or spaces, without accents",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let memo = memo.unwrap_or_else(|| vietqr::transfer_code(Uuid::now_v7()));
        let qr_payload = vietqr::payload(&account.bank_bin, &account.account_number, amount, &memo)
            .ok_or_else(|| Error::internal("a checked VietQR transfer did not fit the QR"))?;
        Ok(VietqrPreview { qr_payload, memo, amount, account })
    }

    pub(crate) async fn list_bank_accounts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<BankAccount>, Error> {
        let condition =
            principal.scope(&READ, BankAccount::ORG_ID, None::<Col<BankAccount, Uuid>>)?;
        let read = tenant.db().read();
        read.find::<BankAccount>().filter(condition).page(BankAccount::ID, page).await
    }

    // ---- Thanh toán VietQR --------------------------------------------------------------------

    /// Thanh toán VietQR qua REST / MCP: cần `ledger.payments_create` ở nút nhận tiền.
    pub(crate) async fn create_transfer_payment_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewTransferPayment,
    ) -> Result<Submitted<Payment>, Error> {
        principal.may_attempt(&PAYMENTS_CREATE)?;
        principal
            .require_at(&tenant.db().read(), &PAYMENTS_CREATE, OrgTarget::unowned(input.org))
            .await?;
        self.create_transfer_payment(tenant, Actor::from(principal), input).await
    }

    /// Thanh toán VietQR (`dyn Ledger`).
    pub(crate) async fn create_transfer_payment(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        input: NewTransferPayment,
    ) -> Result<Submitted<Payment>, Error> {
        let mut problems = Vec::new();
        let reference = Reference::checked(&input.reference, "reference", &mut problems);
        if !input.amount.is_positive() || input.amount.currency() != Currency::VND {
            problems.push(FieldError::new(
                "amount",
                "range",
                "must be a positive amount in VND (VietQR transfers are in VND)",
            ));
        }
        let description = input.description.trim().to_owned();
        if !(1..=140).contains(&description.chars().count()) {
            problems.push(FieldError::new(
                "description",
                "length",
                "must be 1 to 140 characters long (no personal data)",
            ));
        }
        if !valid_name(&input.source_module) {
            problems.push(FieldError::new("source_module", "format", "must be a module name"));
        }
        if input.source_id.as_deref().is_some_and(|id| !valid_id(id)) {
            problems.push(FieldError::new(
                "source_id",
                "format",
                "must be 1 to 100 visible ASCII characters",
            ));
        }
        let expiry = Duration::from_mins(self.config.payment_expiry_minutes);
        let deadline =
            crate::service::payment_deadline(now() + expiry, input.expires_by, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let Some(reference) = reference else {
            return Err(Error::internal("a checked reference went missing"));
        };
        let read = tenant.db().read();
        let mut select = read
            .find::<BankAccount>()
            .filter(BankAccount::ORG_ID.eq(input.org.as_uuid()))
            .filter(BankAccount::STATUS.eq("active".to_owned()));
        if let Some(id) = input.bank_account {
            select = select.filter(BankAccount::ID.eq(id));
        }
        let accounts = select.limit(2).all().await?;
        let account = match accounts.as_slice() {
            [only] => only.clone(),
            [] => return Err(bank_account_not_found()),
            _ => {
                return Err(Error::validation(vec![FieldError::new(
                    "bank_account_id",
                    "required",
                    "is required: this unit has several bank accounts",
                )]));
            }
        };
        let book = self.ensure_book(tenant, input.org).await?;
        if book.base_currency != input.amount.currency().code() {
            let base = Currency::parse(&book.base_currency)?;
            let today = self.today(tenant, input.org).await;
            return Err(exchange_rate_missing(base, input.amount.currency(), today));
        }
        let fingerprint = reference::fingerprint(&json!({
            "org": input.org.as_uuid(), "bank_account": account.id, "amount": input.amount.minor(),
            "description": description, "source_id": input.source_id,
        }))?;
        let (db, outbox) = (tenant.db(), &self.outbox);
        let (reference, fingerprint, input, book, description, account) =
            (&reference, &fingerprint, &input, &book, &description, &account);
        let db = &db;
        let submitted = submit_once(db, move || async move {
            let transaction = db.begin_write().await?;
            let stored = transaction
                .find::<PaymentRow>()
                .filter(PaymentRow::SOURCE_MODULE.eq(input.source_module.clone()))
                .filter(PaymentRow::REFERENCE.eq(reference.as_str().to_owned()))
                .one()
                .await?
                .map(|row| {
                    let fingerprint = row.reference_fingerprint.clone();
                    (row, fingerprint)
                });
            if let Some(existing) = reference::replayed(stored, reference, fingerprint)? {
                return Ok(Submitted::Replayed(existing));
            }
            let id = Uuid::now_v7();
            let code = vietqr::transfer_code(id);
            let qr =
                vietqr::payload(&account.bank_bin, &account.account_number, input.amount, &code)
                    .ok_or_else(|| Error::internal("the VietQR payload does not fit"))?;
            let at = now();
            let saved = PaymentRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                org_id: book.org_id,
                book_id: book.id,
                provider: VIETQR.to_owned(),
                provider_ref: None,
                method: VIETQR.to_owned(),
                description: description.clone(),
                amount_minor: input.amount.minor(),
                amount_currency: input.amount.currency().code().to_owned(),
                refunded_minor: 0,
                status: "pending".to_owned(),
                checkout_url: None,
                qr_payload: Some(qr),
                return_url: None,
                expires_at: deadline,
                captured_at: None,
                source_module: input.source_module.clone(),
                source_id: input.source_id.clone(),
                reference: reference.as_str().to_owned(),
                reference_fingerprint: fingerprint.clone(),
                created_at: at,
                updated_at: at,
                transfer_code: Some(code),
                bank_account_id: Some(account.id),
                captured_minor: None,
                sandbox: tenant.is_sandbox(),
            };
            transaction.insert(saved.clone()).exec().await?;
            let event = events::PaymentCreated {
                payment_id: saved.id,
                org_id: saved.org_id,
                provider: saved.provider.clone(),
                provider_ref: None,
                amount: input.amount,
                source_module: saved.source_module.clone(),
                source_id: saved.source_id.clone(),
                reference: saved.reference.clone(),
            };
            outbox
                .record(&transaction, tenant, actor, Some(format!("ledger.payment:{id}")), &event)
                .await?;
            transaction.commit().await?;
            Ok(Submitted::Created(saved))
        })
        .await?;
        Ok(match submitted {
            Submitted::Created(row) => Submitted::Created(describe_payment(&row)?),
            Submitted::Replayed(row) => Submitted::Replayed(describe_payment(&row)?),
        })
    }

    // ---- Biến động số dư ----------------------------------------------------------------------

    /// Webhook của nguồn biến động `provider`: kiểm chữ ký trên thân thô, lưu biến động và xếp job
    /// khớp trong một transaction. Trả số biến động mới.
    pub(crate) async fn receive_bank_feed(
        &self,
        tenant: &TenantContext,
        provider: &str,
        headers: &autoxide_kernel::http::Headers,
        body: &[u8],
    ) -> Result<u64, Error> {
        let feed = self.bank_feed(provider)?;
        let transactions = match feed.verify_signed(tenant.id(), headers, body).await {
            Ok(found) => found,
            Err(error) => {
                metrics::counter!("ledger_bank_feed_rejected_total", "provider" => feed.provider())
                    .increment(1);
                tracing::warn!(provider = feed.provider(), "bank feed webhook rejected");
                return Err(error);
            }
        };
        self.store_bank_transactions(tenant, feed.provider(), None, &transactions, None).await
    }

    /// Lưu biến động (gửi lại không ghi hai lần) và xếp job khớp, trong một transaction; kiểu kéo
    /// thì cập nhật con trỏ của tài khoản `account` cùng lúc. Biến động của tài khoản không đăng ký
    /// bị bỏ qua.
    ///
    /// Tài khoản nhận: kiểu kéo là đúng tài khoản `account` đang đọc; kiểu đẩy là tài khoản có cùng số và (khi đối tác
    /// nêu) cùng BIN ngân hàng — cùng một số tài khoản có thể có ở hai ngân hàng. Đối tác không nêu BIN mà có hơn một
    /// tài khoản cùng số: không đoán, biến động lưu ở trạng thái `ambiguous` và job khớp mở mục chờ đối soát cho
    /// người quyết.
    async fn store_bank_transactions(
        &self,
        tenant: &TenantContext,
        provider: &str,
        account: Option<Uuid>,
        transactions: &[BankTransaction],
        cursor: Option<String>,
    ) -> Result<u64, Error> {
        let db = tenant.db();
        let numbers: Vec<String> =
            transactions.iter().map(|txn| txn.account_number.clone()).collect();
        let accounts = db
            .read()
            .find::<BankAccount>()
            .filter(BankAccount::ACCOUNT_NUMBER.is_in(numbers))
            // Thứ tự cố định (cả SQLite và Postgres): tài khoản lưu kèm biến động mơ hồ là cùng một tài khoản ở mọi lần.
            .order_asc(BankAccount::ID)
            .all()
            .await?;
        let (db, jobs, accounts, cursor) = (&db, &self.jobs, &accounts, &cursor);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let mut stored = 0;
            for txn in transactions {
                let candidates: Vec<&BankAccount> = accounts
                    .iter()
                    .filter(|found| {
                        // Kiểu kéo: chỉ tài khoản đang đọc — biến động của tài khoản khác đối tác trả kèm không ghi vào đó.
                        account.is_none_or(|id| found.id == id)
                            && found.account_number == txn.account_number
                            && txn
                                .bank_bin
                                .as_ref()
                                .is_none_or(|bin| found.bank_bin == bin.as_str())
                    })
                    .collect();
                let Some(owner) = candidates.first() else {
                    tracing::warn!(provider, "bank transaction for an unknown account skipped");
                    continue;
                };
                let status = if candidates.len() > 1 { "ambiguous" } else { "pending" };
                let id = Uuid::now_v7();
                // Unique (khách, nguồn, mã giao dịch): biến động gửi lại không chèn gì (0 dòng), không xếp job.
                let inserted = transaction
                    .insert(BankTxnRow {
                        id,
                        tenant_id: TenantKey::new(tenant.id()),
                        bank_account_id: owner.id,
                        provider: provider.to_owned(),
                        provider_txn_id: txn.provider_txn_id.clone(),
                        direction: txn.direction.as_str().to_owned(),
                        amount_minor: txn.amount.minor(),
                        amount_currency: txn.amount.currency().code().to_owned(),
                        memo: txn.memo.chars().take(500).collect(),
                        booked_at: txn.booked_at,
                        match_status: status.to_owned(),
                        payment_id: None,
                        received_at: now(),
                    })
                    .on_conflict_do_nothing([
                        BankTxnRow::TENANT_ID.key(),
                        BankTxnRow::PROVIDER.key(),
                        BankTxnRow::PROVIDER_TXN_ID.key(),
                    ])
                    .exec()
                    .await?;
                if inserted == 1 {
                    stored += 1;
                    jobs.enqueue(
                        &transaction,
                        tenant,
                        &MatchBankTransaction { transaction_id: id },
                        EnqueueOptions::default().unique_key(id.to_string()),
                    )
                    .await?;
                }
            }
            if let Some(account) = account {
                transaction
                    .update::<BankAccount>()
                    .set(BankAccount::FEED_CURSOR, cursor.clone())
                    .set(BankAccount::UPDATED_AT, now())
                    .filter(BankAccount::ID.eq(account))
                    .exec()
                    .await?;
            }
            transaction.commit().await?;
            Ok(stored)
        })
        .await
    }

    /// Lịch `ledger.poll_bank_feed`: kéo biến động của mọi tài khoản có nguồn trên database của `all`. Lỗi
    /// của một tài khoản không chặn tài khoản khác.
    pub(crate) async fn poll_bank_feeds(
        &self,
        all: autoxide_kernel::db::AllTenants<'_>,
    ) -> Result<u64, Error> {
        // Lịch chạy theo database, không theo khách: tìm tài khoản có nguồn của MỌI khách trên database (handle quét
        // mọi khách, có lý do), rồi kéo từng tài khoản trong ngữ cảnh của đúng khách đó.
        let accounts = all
            .read()
            .find::<BankAccount>()
            .filter(BankAccount::FEED_PROVIDER.is_not_null())
            .filter(BankAccount::STATUS.eq("active".to_owned()))
            .limit(500)
            .all()
            .await?;
        let mut stored = 0;
        for account in accounts {
            let tenant = self
                .tenants
                .open_other_tenant(
                    TenantId::from_uuid(account.tenant_id.as_uuid()),
                    &SWEEP_BANK_FEEDS,
                )
                .await?;
            match self.poll_account(&tenant, &account).await {
                Ok(count) => stored += count,
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant.id(), bank_account_id = %account.id, error = %error, "cannot read a bank feed");
                }
            }
        }
        Ok(stored)
    }

    async fn poll_account(
        &self,
        tenant: &TenantContext,
        account: &BankAccount,
    ) -> Result<u64, Error> {
        let Some(provider) = account.feed_provider.as_deref() else { return Ok(0) };
        let feed = self.bank_feed(provider)?;
        let reference =
            BankAccountRef::new(BankBin::parse(&account.bank_bin)?, &account.account_number);
        let mut cursor = account.feed_cursor.clone();
        let mut stored = 0;
        // Tối đa 10 trang một lượt: tài khoản nhiều giao dịch không chiếm cả lịch.
        for _ in 0..10 {
            let batch = feed.fetch(tenant.id(), &reference, cursor.clone()).await?;
            let next = batch.next_cursor.clone().or(cursor.clone());
            stored += self
                .store_bank_transactions(
                    tenant,
                    feed.provider(),
                    Some(account.id),
                    &batch.transactions,
                    next.clone(),
                )
                .await?;
            cursor = next;
            if !batch.has_more {
                break;
            }
        }
        Ok(stored)
    }

    /// Khớp biến động `id` (job). Chạy lại vô hại: chỉ xử lý biến động còn `pending`.
    pub(crate) async fn match_bank_transaction(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        // Đọc bản commit mới nhất (bản vừa lưu; read replica có thể chưa thấy).
        let Some(txn) = fresh(tenant, BankTxnRow::ID.eq(id)).await? else {
            return Ok(());
        };
        let amount = Money::from_columns(txn.amount_minor, &txn.amount_currency)?;
        let subject = format!("ledger.bank_transaction:{id}");
        if txn.match_status == "ambiguous" {
            // Đối tác không nêu ngân hàng mà có nhiều tài khoản cùng số: không tự khớp vào thanh toán nào (tiền có thể
            // nằm ở ngân hàng khác). Tiền ra: bỏ qua như mọi khoản ra. Tiền vào: mục chờ đối soát nêu mọi tài khoản ứng
            // viên — người quyết ghi cho thanh toán chờ ở đúng tài khoản tiền đã vào (`reconcile::same_place`).
            let status = if txn.direction == BankDirection::Credit.as_str() {
                let read = tenant.db().read();
                let stored_on = read
                    .find::<BankAccount>()
                    .filter(BankAccount::ID.eq(txn.bank_account_id))
                    .one()
                    .await?
                    .map(|found| found.account_number)
                    .unwrap_or_default();
                let candidates: Vec<String> = read
                    .find::<BankAccount>()
                    .filter(BankAccount::ACCOUNT_NUMBER.eq(stored_on))
                    .order_asc(BankAccount::ID)
                    .all()
                    .await?
                    .into_iter()
                    .map(|found| found.id.to_string())
                    .collect();
                self.open_exception(
                    tenant,
                    "unmatched_credit",
                    &subject,
                    json!({"bank_transaction_id": id, "provider": txn.provider, "amount": amount,
                           "received_minor": amount.minor(), "reason": "ambiguous_account",
                           "candidate_bank_account_ids": candidates}),
                    &format!("unmatched_credit:bank:{id}"),
                )
                .await?;
                "exception"
            } else {
                "ignored"
            };
            let transaction = tenant.db().begin_write().await?;
            transaction
                .update::<BankTxnRow>()
                .set(BankTxnRow::MATCH_STATUS, status.to_owned())
                .filter(BankTxnRow::ID.eq(id))
                .exec()
                .await?;
            transaction.commit().await?;
            return Ok(());
        }
        if txn.match_status != "pending" {
            return Ok(());
        }
        let (status, payment_id) = if txn.direction != BankDirection::Credit.as_str() {
            ("ignored", None)
        } else {
            let codes = vietqr::codes_in(&txn.memo);
            let found = if codes.is_empty() {
                None
            } else {
                // Chỉ thanh toán chờ tiền vào đúng tài khoản nhận biến động này: mã của người bán B
                // trong nội dung một khoản vào tài khoản của người bán A không làm B "đã nhận tiền"
                // (tiền nằm ở A) — khoản đó vào hàng chờ đối soát (rà soát bảo mật 2026-11).
                fresh(
                    tenant,
                    Cond::all()
                        .with(PaymentRow::TRANSFER_CODE.is_in(codes.into_iter().map(Some)))
                        .with(
                            Cond::any()
                                .with(PaymentRow::BANK_ACCOUNT_ID.eq(Some(txn.bank_account_id)))
                                .with(PaymentRow::BANK_ACCOUNT_ID.is_null()),
                        ),
                )
                .await?
            };
            match found {
                None => {
                    self.open_exception(
                        tenant,
                        "unmatched_credit",
                        &subject,
                        json!({"bank_transaction_id": id, "provider": txn.provider,
                               "amount": amount, "received_minor": amount.minor()}),
                        &format!("unmatched_credit:bank:{id}"),
                    )
                    .await?;
                    ("exception", None)
                }
                Some(paid) => match self.claim_payment(tenant, id, paid.id).await? {
                    // Thanh toán đã xong, hay một biến động khác đã nhận nó trước (hai lần chuyển
                    // tiền cho một mã, kể cả khi tới cùng lúc): tiền lần này vào hàng chờ để người
                    // quyết hoàn hay giữ — không mất, không cộng hai lần.
                    Claim::Taken => {
                        self.open_exception(
                            tenant,
                            "duplicate_payment",
                            &format!("ledger.payment:{}", paid.id),
                            json!({"payment_id": paid.id, "bank_transaction_id": id,
                                   "amount": amount, "received_minor": amount.minor()}),
                            &format!("duplicate_payment:bank:{id}"),
                        )
                        .await?;
                        ("exception", Some(paid.id))
                    }
                    Claim::Ours { was } => {
                        // Về muộn (hết hạn, quá hạn hay đối tác đã báo hỏng): cùng luật với `capture`, không
                        // phải "khớp sạch" — mục `late_payment` đã mở.
                        let late = self.capture(tenant, paid.id, amount, "bank_feed").await?;
                        let after = Self::fresh_payment(tenant, paid.id).await?;
                        let clean = !late
                            && was != "expired"
                            && after.is_some_and(|row| {
                                row.status == "succeeded" && row.amount_minor == amount.minor()
                            });
                        (if clean { "matched" } else { "exception" }, Some(paid.id))
                    }
                },
            }
        };
        // Một câu trong transaction ngắn (như câu tự commit trước đây).
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<BankTxnRow>()
            .set(BankTxnRow::MATCH_STATUS, status.to_owned())
            .set(BankTxnRow::PAYMENT_ID, payment_id)
            .filter(BankTxnRow::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(())
    }
}

/// Kết quả nhận một thanh toán cho một biến động số dư.
enum Claim {
    /// Biến động này giữ thanh toán (vừa nhận, hay đã nhận ở lần chạy trước); `was`: trạng thái của
    /// thanh toán lúc nhận.
    Ours { was: String },
    /// Thanh toán đã xong, hay một biến động khác đã nhận nó.
    Taken,
}

impl LedgerService {
    /// Biến động `txn` nhận thanh toán `payment_id` (ghi `payment_id` lên biến động) nếu chưa biến
    /// động nào khác nhận và thanh toán chưa xong. Khoá dòng thanh toán trong transaction ghi: hai
    /// biến động cùng mã chạy song song thì chỉ một bên nhận được (Postgres `FOR UPDATE`; SQLite một
    /// bên ghi mỗi lúc). Chạy lại cho cùng biến động → vẫn là của nó.
    async fn claim_payment(
        &self,
        tenant: &TenantContext,
        txn: Uuid,
        payment_id: Uuid,
    ) -> Result<Claim, Error> {
        let db = tenant.db();
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let Some(paid) = transaction
                .find::<PaymentRow>()
                .filter(PaymentRow::ID.eq(payment_id))
                .for_update()
                .one()
                .await?
            else {
                return Ok(Claim::Taken);
            };
            let mine = transaction
                .find::<BankTxnRow>()
                .filter(BankTxnRow::ID.eq(txn))
                .one()
                .await?
                .is_some_and(|row| row.payment_id == Some(payment_id));
            if mine {
                return Ok(Claim::Ours { was: paid.status });
            }
            let other = transaction
                .find::<BankTxnRow>()
                .filter(BankTxnRow::PAYMENT_ID.eq(Some(payment_id)))
                .filter(BankTxnRow::ID.ne(txn))
                .exists()
                .await?;
            if paid.status == "succeeded" || other {
                return Ok(Claim::Taken);
            }
            transaction
                .update::<BankTxnRow>()
                .set(BankTxnRow::PAYMENT_ID, Some(payment_id))
                .filter(BankTxnRow::ID.eq(txn))
                .exec()
                .await?;
            transaction.commit().await?;
            Ok(Claim::Ours { was: paid.status })
        })
        .await
    }
}

/// Job `ledger.match_bank_transaction`.
pub(crate) struct MatchBankTransactionJob(pub Arc<LedgerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for MatchBankTransactionJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: MatchBankTransaction =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("ledger.match_bank_transaction needs a tenant"))?;
        self.0.match_bank_transaction(tenant, payload.transaction_id).await
    }
}

/// Lịch `ledger.poll_bank_feed` (mọi database).
pub(crate) struct PollBankFeedJob(pub Arc<LedgerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for PollBankFeedJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.poll_bank_feeds(job.sweep_all_tenants(&SWEEP_BANK_FEEDS)?).await.map(|_| ())
    }
}
