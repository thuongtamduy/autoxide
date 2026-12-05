//! Bảng của module `ledger` — mọi bảng là cấp khách hàng (`tenant_id`).
//!
//! `ledger_entries` và `ledger_lines` **chỉ thêm**: module không bao giờ `UPDATE` hay `DELETE` hai
//! bảng này (sửa sai bằng bút toán đảo); chuỗi băm (`ledger_entry_seals`) phát hiện ai sửa ngoài
//! module.

// Record của lớp `db`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_books", scope = tenant)]
pub(crate) struct Book {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub base_currency: String,
    pub fiscal_year_start_month: i32,
    /// Ngày cuối của kỳ khoá gần nhất: không bút toán nào được mang ngày ≤ ngày này.
    pub closed_through: Option<Date>,
    pub created_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_accounts", scope = tenant)]
pub(crate) struct Account {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub book_id: Uuid,
    /// Nút của sổ (chép từ sổ, để lọc theo phạm vi).
    pub org_id: Uuid,
    pub purpose: String,
    /// Chuỗi rỗng khi không có đối tượng: unique chạy như nhau trên hai database.
    pub counterparty_kind: String,
    pub counterparty_id: String,
    pub currency: String,
    /// `debit` hay `credit`.
    pub normal_side: String,
    pub floor_minor: Option<i64>,
    pub external_code: Option<String>,
    pub name: Option<String>,
    /// `active` hay `closed`.
    pub status: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_account_balances", scope = tenant)]
pub(crate) struct Balance {
    #[record(primary_key)]
    pub account_id: Uuid,
    pub tenant_id: TenantKey,
    /// Theo bên thường của tài khoản.
    pub balance_minor: i64,
    pub currency: String,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_entries", scope = tenant)]
pub(crate) struct Entry {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub book_id: Uuid,
    pub org_id: Uuid,
    pub period_id: Uuid,
    pub effective_date: Date,
    pub posted_at: Timestamp,
    pub description: String,
    pub source_module: String,
    pub source_kind: String,
    pub source_id: Option<String>,
    pub reference: String,
    pub reference_fingerprint: String,
    pub reverses_entry_id: Option<Uuid>,
    pub actor_user_id: Option<Uuid>,
    /// `user`, `api_key` hay `system`.
    pub actor_kind: String,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_lines", scope = tenant)]
pub(crate) struct Line {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub entry_id: Uuid,
    pub line_no: i32,
    pub account_id: Uuid,
    pub side: String,
    pub amount_minor: i64,
    pub amount_currency: String,
    pub base_minor: i64,
    pub base_currency: String,
    pub exchange_rate: Option<String>,
    pub effective_date: Date,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_periods", scope = tenant)]
pub(crate) struct Period {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub book_id: Uuid,
    pub starts_on: Date,
    pub ends_on: Date,
    /// `open` hay `closed`.
    pub status: String,
    pub closed_at: Option<Timestamp>,
    pub closed_by: Option<Uuid>,
}

// Khoá chính ghép (period_id, account_id): không ghi `#[record(primary_key)]` (macro chỉ nhận một cột).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_period_balances", scope = tenant)]
pub(crate) struct PeriodBalance {
    pub period_id: Uuid,
    pub account_id: Uuid,
    pub tenant_id: TenantKey,
    /// Số dư cuối kỳ theo bên thường.
    pub closing_minor: i64,
    pub currency: String,
}

// Khoá chính ghép (tenant_id, book_id): không ghi `#[record(primary_key)]` (macro chỉ nhận một cột).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_chain_heads", scope = tenant)]
pub(crate) struct ChainHead {
    pub tenant_id: TenantKey,
    pub book_id: Uuid,
    pub last_sequence: i64,
    pub last_hash: String,
}

// Khoá chính ghép (tenant_id, book_id, sequence): không ghi `#[record(primary_key)]` (macro chỉ nhận một cột).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_entry_seals", scope = tenant)]
pub(crate) struct Seal {
    pub tenant_id: TenantKey,
    pub book_id: Uuid,
    pub sequence: i64,
    pub entry_id: Uuid,
    pub entry_hash: String,
    pub chain_hash: String,
    pub sealed_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_payments", scope = tenant)]
pub(crate) struct Payment {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút nhận tiền (sổ ghi bút toán).
    pub org_id: Uuid,
    pub book_id: Uuid,
    pub provider: String,
    pub provider_ref: Option<String>,
    pub method: String,
    pub description: String,
    pub amount_minor: i64,
    pub amount_currency: String,
    /// Đã hoàn hay đang hoàn (giữ chỗ khi tạo lượt hoàn): không vượt `amount_minor`.
    pub refunded_minor: i64,
    /// `pending`, `succeeded`, `failed`, `expired`, `needs_review`.
    pub status: String,
    pub checkout_url: Option<String>,
    pub qr_payload: Option<String>,
    pub return_url: Option<String>,
    pub expires_at: Timestamp,
    pub captured_at: Option<Timestamp>,
    pub source_module: String,
    pub source_id: Option<String>,
    pub reference: String,
    pub reference_fingerprint: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// VietQR: mã chuyển khoản trong nội dung (`AX…`), duy nhất theo khách.
    pub transfer_code: Option<String>,
    /// VietQR: tài khoản ngân hàng nhận (của người bán / khách — nền tảng không giữ tiền).
    pub bank_account_id: Option<Uuid>,
    /// Số thực thu lúc ghi thu (đơn vị nhỏ nhất, tiền tệ của `amount_currency`); `None`: chưa thu,
    /// hay thu trước m0012.
    pub captured_minor: Option<i64>,
    /// Tạo khi khách là sandbox (lượt thu do bộ giả của kernel trả lời, không tới đối tác thật):
    /// điều kiện để giả lập phản hồi của đối tác (m0013).
    pub sandbox: bool,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_refunds", scope = tenant)]
pub(crate) struct Refund {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub payment_id: Uuid,
    pub amount_minor: i64,
    pub amount_currency: String,
    /// `pending`, `succeeded`, `failed`, `unknown` (đối tác có thể đã nhận mà phản hồi bị mất: giữ phần giữ chỗ).
    pub status: String,
    pub provider_ref: Option<String>,
    pub reason: String,
    pub reference: String,
    pub reference_fingerprint: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_gateway_events", scope = tenant)]
pub(crate) struct GatewayEvent {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub provider: String,
    pub provider_event_id: String,
    pub kind: String,
    /// Thân webhook nguyên văn.
    pub body: String,
    /// Thông báo đã kiểm chữ ký, dạng JSON (để job xử lý mà không kiểm lại).
    pub notification: String,
    /// `pending`, `processed`, `ignored`, `failed`.
    pub status: String,
    pub error: Option<String>,
    pub received_at: Timestamp,
    pub processed_at: Option<Timestamp>,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_statement_lines", scope = tenant)]
pub(crate) struct StatementLine {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub provider: String,
    pub provider_line_id: String,
    pub provider_ref: String,
    pub kind: String,
    pub amount_minor: i64,
    pub amount_currency: String,
    pub fee_minor: i64,
    pub booked_on: Date,
    /// `matched`, `unmatched`, `exception`.
    pub match_status: String,
    pub payment_id: Option<Uuid>,
    pub reconciliation_id: Uuid,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_exceptions", scope = tenant)]
pub(crate) struct Exception {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// `amount_mismatch`, `unmatched_credit`, `duplicate_payment`, `missing_in_statement`,
    /// `unknown_in_statement`, `late_payment`, `refund_failed`.
    pub kind: String,
    /// Bản ghi liên quan, vd `ledger.payment:<id>`.
    pub subject: String,
    /// JSON.
    pub details: String,
    /// Mở một lần cho mỗi vấn đề: chạy lại đối soát không mở trùng.
    pub dedupe_key: String,
    /// `open`, `resolving` (một lệnh khớp đang ghi thu), `resolved`, `ignored`.
    pub status: String,
    /// Người xử lý: `match`, `accept_received`, `ignore`, `refunded_outside`; `ledger` tự đóng: `refunded`, `kept`,
    /// `failed` (mục `refund_unknown` khi đối tác báo kết quả).
    pub resolution: Option<String>,
    pub note: Option<String>,
    pub resolved_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Mục `resolving`: thanh toán mà lệnh khớp / nhận số thực thu đang ghi thu (cùng `resolution`, `note`,
    /// `resolved_by` của lệnh đó) — gọi lại cùng cách xử lý hay lịch `ledger.finish_resolving` hoàn tất đúng lệnh đó.
    pub claimed_payment_id: Option<Uuid>,
    /// Lệnh đã nhận mục chính là bên ghi thu `claimed_payment_id` (đặt cùng transaction chuyển thanh toán
    /// `succeeded`): chỉ khi đó mục mới được đóng — thanh toán được thu bằng đường khác thì tiền của mục chưa vào sổ.
    pub claim_captured: bool,
    /// Mã của lần nhận mục (UUIDv7, đặt lúc `open` → `resolving`): bên hoàn tất chỉ mở lại / đóng mục khi mục còn đúng
    /// lần nhận của mình — không đụng lần nhận sau của người khác.
    pub claim_id: Option<Uuid>,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_reconciliations", scope = tenant)]
pub(crate) struct Reconciliation {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub provider: String,
    pub on_date: Date,
    /// `completed` hay `failed`.
    pub status: String,
    pub lines: i64,
    pub matched: i64,
    pub exceptions: i64,
    pub error: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_flow_settings", scope = tenant)]
pub(crate) struct FlowSetting {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút đặt cài đặt; nút con kế thừa. Ở chế độ thu hộ / chia tại cổng, sổ của nút này (sàn)
    /// nhận bút toán.
    pub org_id: Uuid,
    /// `self_collect`, `partner_collect`, `split_at_gateway`.
    pub mode: String,
    pub payment_provider: Option<String>,
    pub payout_provider: Option<String>,
    pub hold_days: i32,
    /// `partner_collection` hay `seller_direct`.
    pub cod_remittance: String,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_holds", scope = tenant)]
pub(crate) struct Hold {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub book_id: Uuid,
    /// Nút của sổ (sàn).
    pub org_id: Uuid,
    pub seller_org_id: Uuid,
    /// Còn đang giữ (giảm theo phí, khấu trừ thay, hoàn tiền; không âm).
    pub amount_minor: i64,
    pub original_minor: i64,
    pub currency: String,
    pub release_at: Timestamp,
    /// `held`, `released`.
    pub status: String,
    pub source_module: String,
    pub source_id: String,
    pub release_entry_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_payouts", scope = tenant)]
pub(crate) struct Payout {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub book_id: Uuid,
    pub org_id: Uuid,
    pub payee_org_id: Uuid,
    pub amount_minor: i64,
    pub amount_currency: String,
    pub provider: String,
    pub provider_ref: Option<String>,
    /// `pending` (chưa gửi được), `sent` (đối tác đang làm), `succeeded`, `failed`.
    pub status: String,
    pub failure_reason: Option<String>,
    pub description: String,
    pub reference: String,
    pub reference_fingerprint: String,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_bank_accounts", scope = tenant)]
pub(crate) struct BankAccount {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút sở hữu tài khoản (tiền vào thẳng tài khoản này).
    pub org_id: Uuid,
    pub bank_bin: String,
    pub account_number: String,
    pub account_name: String,
    /// Nguồn biến động số dư (`BankFeed`), nếu có.
    pub feed_provider: Option<String>,
    pub feed_cursor: Option<String>,
    /// `active`, `disabled`.
    pub status: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_bank_transactions", scope = tenant)]
pub(crate) struct BankTransaction {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub bank_account_id: Uuid,
    pub provider: String,
    pub provider_txn_id: String,
    pub direction: String,
    pub amount_minor: i64,
    pub amount_currency: String,
    pub memo: String,
    pub booked_at: Timestamp,
    /// `pending`, `matched`, `exception`, `ignored`.
    pub match_status: String,
    pub payment_id: Option<Uuid>,
    pub received_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_fx_rates", scope = tenant)]
pub(crate) struct FxRate {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// 1 `base` = `rate` `quote`.
    pub base: String,
    pub quote: String,
    /// Chữ thập phân chuẩn hoá.
    pub rate: String,
    pub effective_date: Date,
    /// `manual` hay `provider:<tên>`.
    pub source: String,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
}

/// Doanh thu trong năm của một người bán đã qua khấu trừ thay trên sổ của sàn (phạm vi khấu trừ của sàn), theo năm
/// dương lịch của ngày khấu trừ và loại tiền: so với trần của mức giảm khấu trừ (giảm 30% TNCN, NQ 43/2026/QH16).
/// Một dòng cho mỗi (sổ, người bán, năm), theo loại tiền của lần khấu trừ đầu; cộng dồn trong transaction ghi bút
/// toán, khoá dòng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "ledger_withholding_years", scope = tenant)]
pub(crate) struct WithholdingYear {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub book_id: Uuid,
    /// Nút của sổ (sàn).
    pub org_id: Uuid,
    pub seller_org_id: Uuid,
    pub year: i32,
    pub currency: String,
    /// Doanh thu đã khấu trừ thay trong năm.
    pub revenue_minor: i64,
    /// Tổng số thuế đã được giảm trong năm (người bán vượt trần thì phải nộp lại phần này).
    pub reduced_minor: i64,
    /// Doanh thu năm thật không biết → cả năm không giảm (khấu trừ đủ, hướng sai an toàn): người bán đã có bút toán
    /// khấu trừ thay của năm này trước khi dòng được tạo (dữ liệu trước khi nâng cấp), hay có doanh thu loại tiền khác.
    pub revenue_unknown: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
