//! Thu hộ khi giao (COD, bước 44 mục 5). Hãng thu tiền và chuyển trả theo hợp đồng với hãng; core
//! chỉ ghi nghĩa vụ và đối soát, không nhận hay giữ tiền.
//!
//! - Giao xong có COD → job `shipping.post_cod`: Nợ `clearing.carrier_cod` (đối tượng: tài khoản
//!   hãng) / Có `receivable.customer` (đối tượng: đơn), mã `shipping.cod:<vận đơn>`.
//! - Nhập bảng kê của hãng (CSV chung `tracking_number,cod_amount,fee` hay API của hãng), khớp theo
//!   mã vận đơn. Dòng khớp → job ghi Nợ `shipping.settlement_in_transit` (số thực trả) + Nợ
//!   `expense.shipping` (phí hãng trừ) / Có `clearing.carrier_cod`, mã `shipping.cod_settle:<dòng>`;
//!   vận đơn `settled`, event `shipping.cod_settled` mang `seller_org_id` và nơi nhận tiền.
//! - Dòng lệch (tiền khác, mã lạ, chưa giao) → chênh lệch `open` + `shipping.cod_mismatch`. Giao xong
//!   quá `COD_SETTLEMENT_DAYS` mà chưa vào bảng kê → chênh lệch `overdue` (lịch hằng ngày).
//! - Giải quyết chênh lệch cần `resolution_code` của danh sách lý do `shipping.cod_resolution` và
//!   ghi chú; `written_off` ghi bút toán xoá khoản phải thu (`expense.cod_write_off`).
//!
//! Số tiền COD lấy từ yêu cầu giao (của `orders`), không từ webhook hay bảng kê của hãng.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Date, Duration};
use autoxide_ledger::api::Side;
use uuid::Uuid;

use crate::api::{CodStatement, CodStatementLine, ShipmentStatus};
use crate::carriers::within;
use crate::entity::{
    CarrierAccountRow, CodDiscrepancyRow, CodStatementLineRow, CodStatementRow, ShipmentRow,
};
use crate::errors;
use crate::jobs::SettleCod;
use crate::ledger::Account;
use crate::service::{ShippingService, now};
use crate::shipments::status_of;
use autoxide_kernel::event::Change;

/// Danh sách lý do giải quyết chênh lệch.
pub(crate) const RESOLUTION_LIST: &str = "shipping.cod_resolution";
/// Số dòng tối đa của một bảng kê.
const MAX_LINES: usize = 20_000;
/// Độ dài tối đa của mã bảng kê (cột `statement_reference`).
const REFERENCE_MAX: usize = 100;

/// Số tiền nguyên (đơn vị nhỏ nhất, ≥ 0) của một ô CSV: chữ số, cho phép dấu nhóm nghìn — một loại trong `.`, `,`,
/// khoảng trắng — khi nhóm đầu có 1–3 chữ số không bắt đầu bằng `0` và mọi nhóm sau đúng 3 chữ số (`15.000`,
/// `1,500,000`, `520 000`). Mọi dạng khác (`15000.00`, `15,5`, `0.500`, `12 3456`, số âm) là `None`: bỏ hết dấu từng
/// biến `15000.00` thành 1 500 000.
fn whole_amount(raw: &str) -> Option<i64> {
    let text = raw.trim();
    let is_separator = |c: char| matches!(c, '.' | ',' | ' ');
    let separators: Vec<char> = text.chars().filter(|c| is_separator(*c)).collect();
    if let Some(&separator) = separators.first() {
        if separators.iter().any(|c| *c != separator) {
            return None;
        }
        let mut groups = text.split(separator);
        let first = groups.next()?;
        if first.is_empty() || first.len() > 3 || first.starts_with('0') {
            return None;
        }
        if groups.any(|group| group.len() != 3) {
            return None;
        }
    }
    let digits: String = text.chars().filter(|c| !is_separator(*c)).collect();
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Đọc bảng kê CSV chung: cột `tracking_number`, `cod_amount`, `fee` (đơn vị nhỏ nhất).
pub(crate) fn parse_csv(
    text: &str,
    currency: autoxide_kernel::money::Currency,
) -> Result<Vec<CodStatementLine>, Error> {
    let rows = autoxide_kernel::unstable::csv::read(text, MAX_LINES + 1).map_err(|error| {
        Error::validation(vec![
            FieldError::new("csv", "csv", "is not valid CSV: {problem}")
                .with_param("problem", error),
        ])
    })?;
    let mut rows = rows.into_iter();
    let header: Vec<String> = rows
        .next()
        .unwrap_or_default()
        .into_iter()
        .map(|cell| cell.trim().to_ascii_lowercase())
        .collect();
    let column = |name: &str| header.iter().position(|cell| cell == name);
    let (Some(tracking), Some(cod), Some(fee)) =
        (column("tracking_number"), column("cod_amount"), column("fee"))
    else {
        return Err(Error::validation(vec![FieldError::new(
            "csv",
            "columns",
            "needs the columns `tracking_number`, `cod_amount` and `fee`",
        )]));
    };
    let mut lines = Vec::new();
    let mut problems = Vec::new();
    for (index, row) in rows.enumerate() {
        let cell = |at: usize| row.get(at).map(|value| value.trim().to_owned()).unwrap_or_default();
        let number = |at: usize| whole_amount(&cell(at));
        match (cell(tracking), number(cod), number(fee)) {
            (code, Some(cod), Some(fee)) if !code.is_empty() => {
                lines.push(CodStatementLine::new(
                    code,
                    Money::new(cod, currency),
                    Money::new(fee, currency),
                ));
            }
            _ => problems.push(FieldError::new(
                format!("csv[{}]", index + 2),
                "row",
                "needs a tracking number and two whole amounts of 0 or more in the smallest unit, without decimals (like `15000` or `15.000`)",
            )),
        }
    }
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    Ok(lines)
}

fn content_hash(statement: &CodStatement) -> String {
    let mut text =
        format!("{}|{}|{}", statement.reference, statement.period_from, statement.period_to);
    for line in &statement.lines {
        text.push_str(&format!(
            "|{}:{}:{}",
            line.tracking_number,
            line.cod.minor(),
            line.fee.minor()
        ));
    }
    sha256(&text)
}

impl ShippingService {
    /// Ghi sổ cái khi giao xong có COD (job). Chạy lại không ghi hai lần (mã tham chiếu).
    pub(crate) async fn post_cod(
        &self,
        tenant: &TenantContext,
        shipment_id: Uuid,
    ) -> Result<(), Error> {
        let Some(ledger) = &self.ledger else {
            tracing::warn!(shipment_id = %shipment_id, "cash on delivery collected but the ledger module is not installed");
            return Ok(());
        };
        let row = crate::shipments::find_shipment(&tenant.db().read(), shipment_id).await?;
        let (Some(minor), Some(account)) = (row.cod_minor, row.carrier_account_id) else {
            return Ok(());
        };
        let amount = Money::from_columns(minor, &row.currency)?;
        crate::ledger::post(
            ledger.as_ref(),
            tenant,
            OrgId::from_uuid(row.org_id),
            "cod_collected",
            format!("shipping.cod:{shipment_id}"),
            "Cash on delivery collected by the carrier",
            shipment_id,
            vec![
                (Side::Debit, Account::CarrierCod(account), amount),
                (Side::Credit, Account::BuyerReceivable(row.order_id), amount),
            ],
        )
        .await?;
        Ok(())
    }

    /// Nhập một bảng kê (CSV hay API của hãng). Nhập lại cùng nội dung → bảng kê cũ; cùng mã khác
    /// nội dung → `shipping.statement_duplicate`.
    pub(crate) async fn import_statement(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        account_id: Uuid,
        statement: CodStatement,
    ) -> Result<(CodStatementRow, bool), Error> {
        // Mã bảng kê là khoá chống nhập trùng: dài hơn cột thì từ chối, không cắt (cắt rồi so mã đầy đủ thì lần nhập
        // lại không thấy bản cũ và đụng index unique).
        let mut statement = statement;
        statement.reference = statement.reference.trim().to_owned();
        let length = statement.reference.chars().count();
        let mut problems = Vec::new();
        if length == 0 || length > REFERENCE_MAX {
            problems.push(
                FieldError::new("reference", "length", "must be 1 to {max} characters long")
                    .with_param("max", REFERENCE_MAX),
            );
        }
        // Bảng kê lấy qua API của hãng (bộ nối ở repo khác) không qua bộ đọc CSV: số âm thì bút toán không cân và
        // tổng có thể tràn.
        for (position, line) in statement.lines.iter().enumerate() {
            if line.tracking_number.trim().is_empty()
                || line.cod.minor() < 0
                || line.fee.minor() < 0
            {
                problems.push(FieldError::new(
                    format!("lines[{position}]"),
                    "row",
                    "needs a tracking number and two whole amounts of 0 or more in the smallest unit, without decimals (like `15000` or `15.000`)",
                ));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let read = tenant.db().read();
        let account = crate::carriers::find_account(&read, account_id).await?;
        let hash = content_hash(&statement);
        if let Some(found) = self.imported(tenant, account_id, &statement, &hash).await? {
            return found;
        }
        match self
            .insert_statement(tenant, principal, account_id, &account, &statement, hash.clone())
            .await
        {
            // Hai lần nhập cùng mã cùng lúc: lần sau đụng index unique — trả bảng kê lần trước đã ghi, như nhập lại.
            Err(error) if autoxide_kernel::db::is_unique_violation(&error) => {
                match self.imported(tenant, account_id, &statement, &hash).await? {
                    Some(found) => found,
                    None => Err(error),
                }
            }
            outcome => outcome,
        }
    }

    /// Bảng kê cùng mã đã nhập: cùng nội dung → nó (không tạo mới); khác nội dung → `shipping.statement_duplicate`.
    async fn imported(
        &self,
        tenant: &TenantContext,
        account_id: Uuid,
        statement: &CodStatement,
        hash: &str,
    ) -> Result<Option<Result<(CodStatementRow, bool), Error>>, Error> {
        let existing = tenant
            .db()
            .read_latest()
            .find::<CodStatementRow>()
            .filter(CodStatementRow::CARRIER_ACCOUNT_ID.eq(account_id))
            .filter(CodStatementRow::STATEMENT_REFERENCE.eq(statement.reference.clone()))
            .one()
            .await?;
        Ok(existing.map(|existing| {
            if existing.content_hash == hash {
                Ok((existing, false))
            } else {
                Err(errors::statement_duplicate(&statement.reference))
            }
        }))
    }

    /// Ghi bảng kê mới cùng các dòng, chênh lệch và việc chốt vận đơn, trong một transaction.
    async fn insert_statement(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        account_id: Uuid,
        account: &CarrierAccountRow,
        statement: &CodStatement,
        hash: String,
    ) -> Result<(CodStatementRow, bool), Error> {
        let currency = statement
            .lines
            .first()
            .map_or(autoxide_kernel::money::Currency::VND, |line| line.cod.currency());
        // Cộng có kiểm (PT-5): số trong file đối soát do người gọi gửi; tổng vượt `i64` hay các dòng
        // khác tiền tệ là lỗi 422 (`money.overflow` / `money.currency_mismatch`), không panic.
        let total_cod = Money::sum(currency, statement.lines.iter().map(|line| line.cod))?.minor();
        let total_fee = Money::sum(currency, statement.lines.iter().map(|line| line.fee))?.minor();
        let at = now();
        let id = Uuid::now_v7();
        let transaction = tenant.db().begin_write().await?;
        let mut mismatches = 0usize;
        let mut settled = Vec::new();
        for (position, line) in statement.lines.iter().enumerate() {
            let found = transaction
                .find::<ShipmentRow>()
                // Chỉ vận đơn đặt qua đúng tài khoản hãng của bảng kê (như webhook, rà soát bảo mật 2026-11): bảng
                // kê của người bán này không chốt vận đơn của người bán khác dùng cùng hãng.
                .filter(ShipmentRow::CARRIER_ACCOUNT_ID.eq(Some(account_id)))
                .filter(ShipmentRow::CARRIER_CODE.eq(Some(account.carrier_code.clone())))
                .filter(ShipmentRow::TRACKING_NUMBER.eq(Some(line.tracking_number.clone())))
                .one()
                .await?;
            let kind = match &found {
                None => "unknown_tracking",
                Some(row) if !matches!(status_of(row), ShipmentStatus::Delivered) => {
                    "not_delivered"
                }
                // Khác tiền tệ cũng là lệch số tiền (PT-6): không đối chiếu số đơn vị nhỏ của hai tiền.
                Some(row)
                    if row.cod_minor.unwrap_or(0) != line.cod.minor()
                        || row.currency != line.cod.currency().code() =>
                {
                    "amount_mismatch"
                }
                Some(_) => "matched",
            };
            let line_id = Uuid::now_v7();
            transaction
                .insert(CodStatementLineRow {
                    id: line_id,
                    tenant_id: TenantKey::new(tenant.id()),
                    statement_id: id,
                    position: i32::try_from(position + 1).unwrap_or(i32::MAX),
                    tracking_number: line.tracking_number.chars().take(100).collect(),
                    cod_minor: line.cod.minor(),
                    fee_minor: line.fee.minor(),
                    shipment_id: found.as_ref().map(|row| row.id),
                    r#match: kind.to_owned(),
                })
                .exec()
                .await?;
            if kind == "matched" {
                if let Some(row) = &found {
                    settled.push((line_id, row.clone()));
                }
            } else {
                mismatches += 1;
                let expected = found.as_ref().and_then(|row| row.cod_minor).unwrap_or(0);
                self.open_discrepancy(
                    &transaction,
                    tenant,
                    format!("line:{line_id}"),
                    Some(line_id),
                    found.as_ref(),
                    kind,
                    expected,
                    line.cod.minor(),
                    currency.code(),
                )
                .await?;
            }
        }
        let row = CodStatementRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            carrier_account_id: account_id,
            statement_reference: statement.reference.clone(),
            content_hash: hash,
            period_from: statement.period_from,
            period_to: statement.period_to,
            total_cod_minor: total_cod,
            total_fee_minor: total_fee,
            // Hai tổng đều ≥ 0 (đã kiểm từng dòng): hiệu không tràn `i64`.
            net_paid_minor: total_cod - total_fee,
            currency: currency.code().to_owned(),
            status: if mismatches > 0 { "has_mismatch" } else { "reconciled" }.to_owned(),
            imported_by: Some(principal.user_id()),
            imported_at: at,
        };
        transaction.insert(row.clone()).exec().await?;
        // Chốt theo ID vận đơn tăng dần: `settle_shipment` khoá từng vận đơn, hai bảng kê chồng
        // nhau khoá cùng thứ tự thì không deadlock.
        settled.sort_by_key(|(_, shipment)| shipment.id);
        for (line_id, shipment) in settled {
            self.settle_shipment(&transaction, tenant, shipment.id, line_id).await?;
        }
        transaction.commit().await?;
        Ok((row, true))
    }

    /// Lấy bảng kê qua API của hãng rồi nhập.
    pub(crate) async fn fetch_statement(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        account_id: Uuid,
        from: Date,
        to: Date,
    ) -> Result<(CodStatementRow, bool), Error> {
        let (_, account, carrier) = self.account(tenant, account_id).await?;
        let statement =
            within(self.config.carrier_timeout_seconds, carrier.cod_statement(&account, from, to))
                .await?
                .ok_or_else(errors::statement_not_available)?;
        self.import_statement(tenant, principal, account_id, statement).await
    }

    /// Dòng khớp: vận đơn `settled`, event `shipping.cod_settled`, job ghi sổ.
    async fn settle_shipment(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        shipment_id: Uuid,
        line_id: Uuid,
    ) -> Result<(), Error> {
        // Khoá vận đơn rồi mới xét `settled`: hai bảng kê cùng có tracking này (khác mã, hay
        // một bảng kê lặp dòng) nối đuôi nhau — bên sau thấy vận đơn đã chốt và không ghi sổ lần
        // hai. Bản đọc lúc đối chiếu dòng không khoá nên có thể đã cũ; ghi từ bản vừa khoá để không
        // đè cột webhook vừa đổi.
        let row = crate::shipments::lock_shipment(transaction, shipment_id).await?;
        if row.cod_status == "settled" {
            return Ok(());
        }
        let mut after = row;
        after.cod_status = "settled".to_owned();
        after.updated_at = now();
        crate::shipments::save_shipment(transaction, &after, None).await?;
        // tiền COD về người bán (hay đối tác thu hộ của người bán), không về nhà vận hành sàn.
        let event = crate::events::CodSettled(Change::created(crate::events::CodSettledSnapshot {
            shipment: crate::shipments::event_of(&after),
            seller_org_id: after.org_id,
            paid_to: crate::events::CodPaidTo {
                kind: "carrier_account_payee".to_owned(),
                carrier_account_id: after.carrier_account_id,
            },
            statement_line_id: line_id,
        }));
        self.outbox
            .record(
                transaction,
                tenant,
                Actor::system(),
                crate::events::shipment_subject(after.id),
                &event,
            )
            .await?;
        self.jobs
            .enqueue(
                transaction,
                tenant,
                &SettleCod { line_id },
                EnqueueOptions::default().unique_key(format!("settle_cod:{line_id}")),
            )
            .await?;
        Ok(())
    }

    /// Ghi sổ cái cho một dòng bảng kê khớp (job).
    pub(crate) async fn post_settlement(
        &self,
        tenant: &TenantContext,
        line_id: Uuid,
    ) -> Result<(), Error> {
        let Some(ledger) = &self.ledger else { return Ok(()) };
        let read = tenant.db().read();
        let Some(line) = read
            .find::<CodStatementLineRow>()
            .filter(CodStatementLineRow::ID.eq(line_id))
            .one()
            .await?
        else {
            return Ok(());
        };
        let Some(shipment_id) = line.shipment_id else { return Ok(()) };
        let row = crate::shipments::find_shipment(&read, shipment_id).await?;
        let Some(account) = row.carrier_account_id else { return Ok(()) };
        let currency = autoxide_kernel::money::Currency::parse(&row.currency)?;
        let cod = Money::new(line.cod_minor, currency);
        let fee = Money::new(line.fee_minor, currency);
        let net = cod.checked_sub(fee)?;
        // Nợ = Có ở mọi trường hợp: hãng trả `cod - fee`. Phí lớn hơn tiền thu hộ (đơn COD nhỏ, đơn không COD
        // mà hãng vẫn kê phí) thì phần vượt là người bán nợ lại hãng — bên Có của tiền đang chuyển về. Sổ cái
        // từ chối dòng 0 nên dòng bằng 0 bị bỏ.
        let mut lines = Vec::new();
        if net.is_positive() {
            lines.push((Side::Debit, Account::InTransit(account), net));
        }
        if fee.is_positive() {
            lines.push((Side::Debit, Account::CarrierFee, fee));
        }
        if cod.is_positive() {
            lines.push((Side::Credit, Account::CarrierCod(account), cod));
        }
        let owed = net.checked_neg()?;
        if owed.is_positive() {
            lines.push((Side::Credit, Account::InTransit(account), owed));
        }
        if lines.is_empty() {
            return Ok(());
        }
        crate::ledger::post(
            ledger.as_ref(),
            tenant,
            OrgId::from_uuid(row.org_id),
            "cod_settled",
            format!("shipping.cod_settle:{line_id}"),
            "Cash on delivery settled by the carrier statement",
            shipment_id,
            lines,
        )
        .await?;
        Ok(())
    }

    #[expect(clippy::too_many_arguments, reason = "các trường của một dòng chênh lệch")]
    async fn open_discrepancy(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        key: String,
        line_id: Option<Uuid>,
        shipment: Option<&ShipmentRow>,
        kind: &str,
        expected: i64,
        reported: i64,
        currency: &str,
    ) -> Result<bool, Error> {
        let exists = transaction
            .find::<CodDiscrepancyRow>()
            .filter(CodDiscrepancyRow::DISCREPANCY_KEY.eq(key.clone()))
            .exists()
            .await?;
        if exists {
            return Ok(false);
        }
        let id = Uuid::now_v7();
        let row = CodDiscrepancyRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            discrepancy_key: key,
            statement_line_id: line_id,
            shipment_id: shipment.map(|row| row.id),
            kind: kind.to_owned(),
            expected_minor: expected,
            reported_minor: reported,
            currency: currency.to_owned(),
            status: "open".to_owned(),
            resolution_code: None,
            resolution_note: String::new(),
            resolved_by: None,
            resolved_at: None,
            created_at: now(),
        };
        transaction.insert(row.clone()).exec().await?;
        // Chỉ đánh `mismatch` khi tiền đã thu (`collected`) hay vận đơn không COD (`none`), xét trên dòng hiện tại
        // của database (bản `shipment` có thể đã cũ): vận đơn chưa giao (`pending`) giữ `pending` để lúc giao xong
        // vẫn ghi "đã thu" và phải thu hãng; vận đơn vừa được bảng kê chốt (`settled`) không bị ghi đè.
        if let Some(shipment) = shipment {
            transaction
                .update::<ShipmentRow>()
                .set(ShipmentRow::COD_STATUS, "mismatch".to_owned())
                .filter(ShipmentRow::ID.eq(shipment.id))
                .filter(ShipmentRow::COD_STATUS.is_in(["collected".to_owned(), "none".to_owned()]))
                .exec()
                .await?;
        }
        let event =
            crate::events::CodMismatch(Change::created(crate::events::CodMismatchSnapshot {
                discrepancy_id: row.id,
                kind: row.kind.clone(),
                shipment_id: row.shipment_id,
                // Đơn vị của vận đơn; báo cáo không khớp vận đơn nào → `null` (cả khách).
                org_id: shipment.map(|row| row.org_id),
                order_id: shipment.map(|row| row.order_id),
                expected: Money::from_columns(expected, currency).ok(),
                reported: Money::from_columns(reported, currency).ok(),
            }));
        self.outbox
            .record(
                transaction,
                tenant,
                Actor::system(),
                crate::events::discrepancy_subject(id),
                &event,
            )
            .await?;
        Ok(true)
    }

    /// Lịch hằng ngày: vận đơn giao xong có COD chưa đối soát quá `COD_SETTLEMENT_DAYS`.
    pub(crate) async fn cod_aging(&self, tenant: &TenantContext) -> Result<u64, Error> {
        let limit = now() - Duration::from_hours(24 * self.config.cod_settlement_days);
        let rows = tenant
            .db()
            .read()
            .find::<ShipmentRow>()
            .filter(ShipmentRow::COD_STATUS.eq("collected".to_owned()))
            .filter(ShipmentRow::DELIVERED_AT.lte(Some(limit)))
            .order_asc(ShipmentRow::ID)
            .all()
            .await?;
        let mut opened = 0;
        for row in rows {
            opened += u64::from(self.open_overdue(tenant, &row).await?);
        }
        Ok(opened)
    }

    /// Mở chênh lệch `overdue` cho vận đơn `row` (bản đọc của lịch). `false` khi đã mở rồi.
    pub(crate) async fn open_overdue(
        &self,
        tenant: &TenantContext,
        row: &ShipmentRow,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Lịch đọc danh sách ngoài transaction: khoá vận đơn rồi xét lại, bảng kê có thể vừa chốt nó.
        let row = &crate::shipments::lock_shipment(&transaction, row.id).await?;
        if row.cod_status != "collected" {
            return Ok(false);
        }
        let created = self
            .open_discrepancy(
                &transaction,
                tenant,
                format!("overdue:{}", row.id),
                None,
                Some(row),
                "overdue",
                row.cod_minor.unwrap_or(0),
                0,
                &row.currency,
            )
            .await?;
        transaction.commit().await?;
        Ok(created)
    }

    pub(crate) async fn list_discrepancies(
        &self,
        tenant: &TenantContext,
        status: Option<String>,
        page: &PageRequest,
    ) -> Result<Page<CodDiscrepancyRow>, Error> {
        let read = tenant.db().read();
        let mut select = read.find::<CodDiscrepancyRow>();
        if let Some(status) = status {
            select = select.filter(CodDiscrepancyRow::STATUS.eq(status));
        }
        select.page(CodDiscrepancyRow::ID, page).await
    }

    pub(crate) async fn list_statements(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<CodStatementRow>, Error> {
        tenant.db().read().find::<CodStatementRow>().page(CodStatementRow::ID, page).await
    }

    pub(crate) async fn get_statement(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(CodStatementRow, Vec<CodStatementLineRow>), Error> {
        let read = tenant.db().read();
        let row = read
            .find::<CodStatementRow>()
            .filter(CodStatementRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::statement_not_found(id))?;
        let lines = read
            .find::<CodStatementLineRow>()
            .filter(CodStatementLineRow::STATEMENT_ID.eq(id))
            .order_asc(CodStatementLineRow::POSITION)
            .all()
            .await?;
        Ok((row, lines))
    }

    /// Giải quyết chênh lệch: mã lý do của danh sách `shipping.cod_resolution` + ghi chú bắt buộc.
    /// `written_off` → bút toán xoá khoản phải thu của hãng (job ghi sổ, mã tham chiếu riêng).
    pub(crate) async fn resolve_discrepancy(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        code: String,
        note: String,
    ) -> Result<CodDiscrepancyRow, Error> {
        let mut problems = Vec::new();
        if let Err(error) = self.reasons.ensure(tenant, RESOLUTION_LIST, &code).await {
            problems.push(
                FieldError::new("resolution_code", "unknown", "must be an active code of `{list}`")
                    .with_param("list", RESOLUTION_LIST),
            );
            tracing::debug!(code = %error.code(), "resolution code refused");
        }
        crate::service::check_length(&mut problems, "note", note.trim(), 1, 1000);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        // Khoá chênh lệch rồi mới xét `resolved`: hai người xử lý cùng lúc thì bên sau thấy
        // đã xử lý — không ghi đè cách xử lý của bên trước trong khi job xoá nợ của bên đó đã xếp.
        let mut row = transaction
            .find::<CodDiscrepancyRow>()
            .filter(CodDiscrepancyRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| errors::discrepancy_not_found(id))?;
        if row.status == "resolved" {
            return Err(errors::discrepancy_resolved());
        }
        row.status = "resolved".to_owned();
        row.resolution_code = Some(code.clone());
        row.resolution_note = note.trim().to_owned();
        row.resolved_by = Some(principal.user_id());
        row.resolved_at = Some(now());
        transaction
            .update::<CodDiscrepancyRow>()
            .set(CodDiscrepancyRow::STATUS, row.status.clone())
            .set(CodDiscrepancyRow::RESOLUTION_CODE, row.resolution_code.clone())
            .set(CodDiscrepancyRow::RESOLUTION_NOTE, row.resolution_note.clone())
            .set(CodDiscrepancyRow::RESOLVED_BY, row.resolved_by)
            .set(CodDiscrepancyRow::RESOLVED_AT, row.resolved_at)
            .filter(CodDiscrepancyRow::ID.eq(id))
            .exec()
            .await?;
        // Đơn vị của vận đơn (bảng chênh lệch không giữ cột này); không có vận đơn → `null`.
        let org_id = match row.shipment_id {
            Some(shipment_id) => transaction
                .find::<ShipmentRow>()
                .filter(ShipmentRow::ID.eq(shipment_id))
                .one()
                .await?
                .map(|shipment| shipment.org_id),
            None => None,
        };
        let change = Change::created(crate::events::CodResolvedSnapshot {
            discrepancy_id: id,
            org_id,
            resolution_code: code.to_owned(),
            shipment_id: row.shipment_id,
        });
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::user(principal.user_id()),
                crate::events::discrepancy_subject(id),
                &crate::events::CodDiscrepancyResolved(change),
            )
            .await?;
        if code == "written_off" {
            self.jobs
                .enqueue(
                    &transaction,
                    tenant,
                    &crate::jobs::WriteOffCod { discrepancy_id: id },
                    EnqueueOptions::default().unique_key(format!("write_off:{id}")),
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(row)
    }

    /// Bút toán xoá khoản COD không thu được: Nợ `expense.cod_write_off` / Có `clearing.carrier_cod`.
    pub(crate) async fn post_write_off(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let Some(ledger) = &self.ledger else { return Ok(()) };
        let read = tenant.db().read();
        let Some(row) =
            read.find::<CodDiscrepancyRow>().filter(CodDiscrepancyRow::ID.eq(id)).one().await?
        else {
            return Ok(());
        };
        let Some(shipment_id) = row.shipment_id else { return Ok(()) };
        let shipment = crate::shipments::find_shipment(&read, shipment_id).await?;
        let Some(account) = shipment.carrier_account_id else { return Ok(()) };
        let gap = (row.expected_minor - row.reported_minor).max(0);
        if gap == 0 {
            return Ok(());
        }
        let currency = autoxide_kernel::money::Currency::parse(&row.currency)?;
        let amount = Money::new(gap, currency);
        crate::ledger::post(
            ledger.as_ref(),
            tenant,
            OrgId::from_uuid(shipment.org_id),
            "cod_written_off",
            format!("shipping.cod_write_off:{id}"),
            "Cash on delivery written off after reconciliation",
            shipment_id,
            vec![
                (Side::Debit, Account::WriteOff, amount),
                (Side::Credit, Account::CarrierCod(account), amount),
            ],
        )
        .await?;
        Ok(())
    }

    /// Hỏi lại hành trình của vận đơn có chênh lệch (gọi hãng ngoài transaction ghi).
    pub(crate) async fn refresh_discrepancy(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<CodDiscrepancyRow, Error> {
        let row = tenant
            .db()
            .read()
            .find::<CodDiscrepancyRow>()
            .filter(CodDiscrepancyRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::discrepancy_not_found(id))?;
        if let Some(shipment_id) = row.shipment_id {
            self.refresh_tracking(tenant, shipment_id).await?;
        }
        Ok(row)
    }
}
