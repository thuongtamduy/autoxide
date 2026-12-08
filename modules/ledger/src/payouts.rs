//! Chi trả người bán (bước 36 mục 4): số dư khả dụng (`payable.seller_available`) → đối tác chi hộ
//! (`PayoutGateway`) trả từ tài khoản thu hộ. Chỉ ở chế độ thu hộ — core không giữ tiền.
//!
//! Một transaction ghi lượt chi (`pending`) và bút toán Nợ `payable.seller_available[S]` / Có
//! `clearing.gateway[đối tác]` — tài khoản khả dụng có sàn 0 nên gửi đồng thời không chi quá số dư.
//! Sau commit mới gọi đối tác (ngoài transaction); đối tác từ chối → bút toán ngược lại, số dư trở về.
//! Đối tác không trả lời → giữ `pending`: gửi lại cùng `reference`, hoặc lịch `ledger.check_payouts`
//! gửi lại (đối tác chống trùng theo ID lượt chi) và hỏi trạng thái lượt `sent`.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Col, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::unstable::payment::{PayoutGateway, PayoutIntent, PayoutStatus};
use autoxide_kernel::unstable::reference::{self, Reference, Submitted};
use serde_json::json;
use uuid::Uuid;

use crate::api::{
    AccountKey, Counterparty, FlowMode, LineAccount, NewEntry, NewLine, NewPayout, Payout,
};
use crate::entity::Payout as PayoutRow;
use crate::events;
use crate::flows::flow_mode_unsupported;
use crate::permissions::{PAYOUTS_CREATE, READ};
use crate::posting::{draft_for, write_in};
use crate::service::{LedgerService, money, now, submit_once};

pub(crate) const CHECK_PAYOUTS: &str = "ledger.check_payouts";

pub(crate) fn payout_not_found() -> Error {
    Error::not_found("ledger.payout_not_found", "There is no such payout.")
}

fn payout_not_configured(provider: &str) -> Error {
    Error::new(
        autoxide_kernel::error::ErrorKind::Validation,
        "ledger.payout_not_configured",
        "The payout partner `{provider}` is not set up for this unit or on this server.",
    )
    .with_param("provider", provider)
}

pub(crate) fn describe_payout(row: &PayoutRow) -> Result<Payout, Error> {
    Ok(Payout {
        id: row.id,
        book_id: row.book_id,
        org_id: row.org_id,
        payee_org_id: row.payee_org_id,
        amount: money(row.amount_minor, &row.amount_currency)?,
        provider: row.provider.clone(),
        provider_ref: row.provider_ref.clone(),
        status: row.status.clone(),
        failure_reason: row.failure_reason.clone(),
        description: row.description.clone(),
        reference: row.reference.clone(),
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

/// Bộ lọc danh sách lượt chi.
#[derive(Debug, Clone, Default)]
pub(crate) struct PayoutFilter {
    pub status: Option<String>,
    pub payee_org_id: Option<Uuid>,
}

fn seller_available(book: OrgId, payee: Uuid, amount: Money) -> LineAccount {
    LineAccount::Key(
        AccountKey::new(book, "payable.seller_available", amount.currency())
            .with_counterparty(Counterparty::new("org", payee.to_string())),
    )
}

fn clearing(book: OrgId, provider: &str, amount: Money) -> LineAccount {
    LineAccount::Key(
        AccountKey::new(book, "clearing.gateway", amount.currency())
            .with_counterparty(Counterparty::new("partner", provider.to_owned())),
    )
}

/// Lý do xuyên khách của lịch `ledger.check_payouts`: lịch chạy theo database (không có khách), việc tới hạn nằm rải ở mọi khách trên
/// database đó — quét mọi khách để tìm, rồi làm từng việc trong ngữ cảnh của đúng khách (`open_other_tenant`, cùng lý do).
pub(crate) const SWEEP_PAYOUTS: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "ledger.check_payouts",
        "Send again or ask about the waiting payouts of every tenant.",
    );

impl LedgerService {
    pub(crate) fn payout_gateway(&self, provider: &str) -> Result<Arc<dyn PayoutGateway>, Error> {
        self.payout_gateways
            .iter()
            .find(|gateway| gateway.provider() == provider)
            .cloned()
            .ok_or_else(|| payout_not_configured(provider))
    }

    /// Chi trả qua REST / MCP: cần `ledger.payouts_create` ở nút người nhận.
    pub(crate) async fn create_payout_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewPayout,
    ) -> Result<Submitted<Payout>, Error> {
        principal.may_attempt(&PAYOUTS_CREATE)?;
        principal
            .require_at(&tenant.db().read(), &PAYOUTS_CREATE, OrgTarget::unowned(input.payee))
            .await?;
        self.create_payout(tenant, Actor::from(principal), input).await
    }

    /// Chi trả (`dyn Ledger`).
    pub(crate) async fn create_payout(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        input: NewPayout,
    ) -> Result<Submitted<Payout>, Error> {
        let mut problems = Vec::new();
        let reference = Reference::checked(&input.reference, "reference", &mut problems);
        if !input.amount.is_positive() {
            problems.push(FieldError::new("amount", "range", "must be greater than zero"));
        }
        let description = input.description.trim().to_owned();
        if !(1..=140).contains(&description.chars().count()) {
            problems.push(FieldError::new(
                "description",
                "length",
                "must be 1 to 140 characters long (no personal data)",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let Some(reference) = reference else {
            return Err(Error::internal("a checked reference went missing"));
        };
        let settings = self.flow_settings(tenant, input.payee).await?;
        let (FlowMode::PartnerCollect, Some(operator)) = (settings.mode, settings.source_org_id)
        else {
            return Err(flow_mode_unsupported(settings.mode, "-"));
        };
        let provider = settings.payout_provider.clone().unwrap_or_default();
        let gateway = self.payout_gateway(&provider)?;
        let book_org = OrgId::from_uuid(operator);
        let book = self.ensure_book(tenant, book_org).await?;
        let day = self.today(tenant, book_org).await;
        let fingerprint = reference::fingerprint(&json!({
            "payee": input.payee.as_uuid(), "amount": input.amount.minor(),
            "currency": input.amount.currency().code(), "description": description,
        }))?;
        let (db, outbox) = (tenant.db(), &self.outbox);
        let (reference, fingerprint, input, book, description, provider) =
            (&reference, &fingerprint, &input, &book, &description, gateway.provider());
        let db = &db;
        let submitted = submit_once(db, move || async move {
            // Transaction ghi của lớp `db` (`TenantTx`): bút toán ghi qua `posting::write_in` trong cùng transaction.
            let transaction = db.begin_write().await?;
            let stored = transaction
                .find::<PayoutRow>()
                .filter(PayoutRow::REFERENCE.eq(reference.as_str().to_owned()))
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
            let at = now();
            let payee = input.payee.as_uuid();
            let entry = NewEntry::new(
                book_org,
                "ledger",
                "payout",
                format!("payout:{id}"),
                "Seller payout sent to the payout partner",
                vec![
                    NewLine::debit(seller_available(book_org, payee, input.amount), input.amount),
                    NewLine::credit(clearing(book_org, provider, input.amount), input.amount),
                ],
            )
            .source_id(id.to_string());
            let draft = draft_for(entry, book.clone(), day, None, None, None)?;
            // Số dư khả dụng có sàn 0: không đủ → `ledger.insufficient_balance`, cả lượt chi bỏ.
            write_in(&transaction, tenant, actor, &draft, outbox).await?;
            let saved = PayoutRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                book_id: book.id,
                org_id: book.org_id,
                payee_org_id: payee,
                amount_minor: input.amount.minor(),
                amount_currency: input.amount.currency().code().to_owned(),
                provider: provider.to_owned(),
                provider_ref: None,
                status: "pending".to_owned(),
                failure_reason: None,
                description: description.clone(),
                reference: reference.as_str().to_owned(),
                reference_fingerprint: fingerprint.clone(),
                created_by: actor.user_id,
                created_at: at,
                updated_at: at,
            };
            transaction.insert(saved.clone()).exec().await?;
            transaction.commit().await?;
            Ok(Submitted::Created(saved))
        })
        .await?;
        let created = matches!(submitted, Submitted::Created(_));
        let row = submitted.into_inner();
        let row = if row.status == "pending" { self.send_payout(tenant, &row).await? } else { row };
        let described = describe_payout(&row)?;
        Ok(if created { Submitted::Created(described) } else { Submitted::Replayed(described) })
    }

    /// Gửi (lại) lệnh chi tới đối tác, ngoài transaction; ghi kết quả.
    async fn send_payout(
        &self,
        tenant: &TenantContext,
        row: &PayoutRow,
    ) -> Result<PayoutRow, Error> {
        let gateway = self.payout_gateway(&row.provider)?;
        let amount = money(row.amount_minor, &row.amount_currency)?;
        let intent =
            PayoutIntent::new(row.id, row.payee_org_id.to_string(), amount, &row.description);
        let answer = gateway.payout(tenant.id(), &intent).await?;
        self.apply_payout(tenant, row.id, Some(answer.provider_ref), answer.status).await
    }

    /// Ghi kết quả của đối tác cho lượt chi `id` (chỉ đi tới: đã xong thì giữ nguyên).
    async fn apply_payout(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        provider_ref: Option<String>,
        status: PayoutStatus,
    ) -> Result<PayoutRow, Error> {
        let current = tenant
            .db()
            .read()
            .find::<PayoutRow>()
            .filter(PayoutRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(payout_not_found)?;
        let book_org = OrgId::from_uuid(current.org_id);
        let book = self.ensure_book(tenant, book_org).await?;
        let day = self.today(tenant, book_org).await;
        let (outbox, book, provider_ref, status) = (&self.outbox, &book, &provider_ref, &status);
        let db = tenant.db();
        db.write_with_retry(move || async move {
            // Transaction ghi của lớp `db` (`TenantTx`), như khi tạo lượt chi. Khoá dòng lượt chi: job và người
            // gửi lại cùng lúc thì chỉ một bên ghi kết quả (và bút toán trả lại số dư).
            let transaction = db.begin_write().await?;
            let row = transaction
                .find::<PayoutRow>()
                .filter(PayoutRow::ID.eq(id))
                .for_update()
                .one()
                .await?
                .ok_or_else(payout_not_found)?;
            if row.status == "succeeded" || row.status == "failed" {
                return Ok(row);
            }
            let amount = money(row.amount_minor, &row.amount_currency)?;
            let mut update = transaction.update::<PayoutRow>();
            if let Some(found) = provider_ref {
                update = update.set(PayoutRow::PROVIDER_REF, Some(found.clone()));
            }
            let subject = Some(format!("ledger.payout:{id}"));
            match status {
                PayoutStatus::Pending => {
                    update = update.set(PayoutRow::STATUS, "sent".to_owned());
                }
                PayoutStatus::Succeeded => {
                    update = update.set(PayoutRow::STATUS, "succeeded".to_owned());
                    let event = events::PayoutSent {
                        payout_id: id,
                        org_id: row.org_id,
                        payee_org_id: row.payee_org_id,
                        amount,
                        provider: row.provider.clone(),
                    };
                    outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
                }
                PayoutStatus::Failed { reason } => {
                    // Trả lại số dư khả dụng: bút toán ngược với lúc chi.
                    let entry = NewEntry::new(
                        book_org,
                        "ledger",
                        "payout_failed",
                        format!("payout:{id}:failed"),
                        "Seller payout refused by the partner; balance restored",
                        vec![
                            NewLine::debit(clearing(book_org, &row.provider, amount), amount),
                            NewLine::credit(
                                seller_available(book_org, row.payee_org_id, amount),
                                amount,
                            ),
                        ],
                    )
                    .source_id(id.to_string());
                    let draft = draft_for(entry, book.clone(), day, None, None, None)?;
                    write_in(&transaction, tenant, Actor::system(), &draft, outbox).await?;
                    let reason: String = reason.chars().take(200).collect();
                    update = update
                        .set(PayoutRow::STATUS, "failed".to_owned())
                        .set(PayoutRow::FAILURE_REASON, Some(reason.clone()));
                    let event = events::PayoutFailed {
                        payout_id: id,
                        org_id: row.org_id,
                        payee_org_id: row.payee_org_id,
                        amount,
                        provider: row.provider.clone(),
                        reason,
                    };
                    outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
                }
            }
            // Đọc lại dòng vừa sửa trong cùng transaction (`RETURNING`).
            let saved = update
                .set(PayoutRow::UPDATED_AT, now())
                .filter(PayoutRow::ID.eq(id))
                .returning()
                .await?
                .pop()
                .ok_or_else(payout_not_found)?;
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    pub(crate) async fn payout_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<PayoutRow, Error> {
        principal.may_attempt(&READ)?;
        let read = tenant.db().read();
        let found = read
            .find::<PayoutRow>()
            .filter(PayoutRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(payout_not_found)?;
        principal
            .require_at(&read, &READ, OrgTarget::unowned(OrgId::from_uuid(found.org_id)))
            .await
            .map_err(
                |error| if error.code() == "org_out_of_scope" { payout_not_found() } else { error },
            )?;
        Ok(found)
    }

    pub(crate) async fn list_payouts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: PayoutFilter,
        page: &PageRequest,
    ) -> Result<Page<PayoutRow>, Error> {
        let condition = principal.scope(&READ, PayoutRow::ORG_ID, None::<Col<PayoutRow, Uuid>>)?;
        let read = tenant.db().read();
        let mut select = read.find::<PayoutRow>().filter(condition);
        if let Some(status) = filter.status {
            select = select.filter(PayoutRow::STATUS.eq(status));
        }
        if let Some(payee) = filter.payee_org_id {
            select = select.filter(PayoutRow::PAYEE_ORG_ID.eq(payee));
        }
        select.page(PayoutRow::ID, page).await
    }

    /// Lịch `ledger.check_payouts`: gửi lại lượt `pending` cũ hơn một phút (đối tác chống trùng theo
    /// ID), hỏi trạng thái lượt `sent`. Lỗi của một lượt không chặn lượt khác.
    pub(crate) async fn check_payouts(
        &self,
        all: autoxide_kernel::db::AllTenants<'_>,
    ) -> Result<u64, Error> {
        let stale = Timestamp::now() - Duration::from_mins(1);
        // Job chạy theo database, không theo khách: tìm lượt chi chờ của MỌI khách trên database (handle quét mọi
        // khách, có lý do), rồi kiểm từng lượt trong ngữ cảnh của đúng khách đó.
        let due: Vec<(TenantKey, Uuid)> = all
            .read()
            .find::<PayoutRow>()
            .filter(PayoutRow::STATUS.is_in(["pending".to_owned(), "sent".to_owned()]))
            .filter(PayoutRow::UPDATED_AT.lt(stale))
            .select((PayoutRow::TENANT_ID, PayoutRow::ID))
            .limit(200)
            .all()
            .await?;
        let mut done = 0;
        for (tenant, id) in due {
            let tenant = self
                .tenants
                .open_other_tenant(TenantId::from_uuid(tenant.as_uuid()), &SWEEP_PAYOUTS)
                .await?;
            let outcome = self.check_payout(&tenant, id).await;
            match outcome {
                Ok(()) => done += 1,
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant.id(), payout_id = %id, error = %error, "cannot check a payout");
                }
            }
        }
        Ok(done)
    }

    async fn check_payout(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let Some(row) =
            tenant.db().read().find::<PayoutRow>().filter(PayoutRow::ID.eq(id)).one().await?
        else {
            return Ok(());
        };
        match (row.status.as_str(), row.provider_ref.as_deref()) {
            ("pending", _) => {
                self.send_payout(tenant, &row).await?;
            }
            ("sent", Some(provider_ref)) => {
                let gateway = self.payout_gateway(&row.provider)?;
                let status = gateway.payout_status(tenant.id(), provider_ref).await?;
                if status != PayoutStatus::Pending {
                    self.apply_payout(tenant, id, None, status).await?;
                } else {
                    // Chưa xong: dời mốc để lượt sau hỏi lại, không quét mãi một dòng.
                    // Một câu trong transaction ngắn (như câu tự commit trước đây).
                    let transaction = tenant.db().begin_write().await?;
                    transaction
                        .update::<PayoutRow>()
                        .set(PayoutRow::UPDATED_AT, now())
                        .filter(PayoutRow::ID.eq(id))
                        .filter(PayoutRow::STATUS.eq("sent".to_owned()))
                        .exec()
                        .await?;
                    transaction.commit().await?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Lịch `ledger.check_payouts` (5 phút, mọi database).
pub(crate) struct CheckPayoutsJob(pub Arc<LedgerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for CheckPayoutsJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.check_payouts(job.sweep_all_tenants(&SWEEP_PAYOUTS)?).await.map(|_| ())
    }
}
