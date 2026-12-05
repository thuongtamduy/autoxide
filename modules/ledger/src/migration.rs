//! Migration của module `ledger`, theo thứ tự áp dụng. Đã commit thì không sửa — thêm migration mới
//! vào cuối [`all`]. Mọi bảng là cấp khách hàng; mọi unique / index bắt đầu bằng `tenant_id`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, ForeignKey, Index, Plan, Table};

mod m0014_refund_retry_index;
mod m0015_exception_claims;
mod m0016_withholding_years;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreateLedger),
        autoxide_kernel::event::outbox_migration("m0002_create_events", "ledger"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "ledger"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_events",
            vec![autoxide_kernel::event::tenant_table("ledger")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "ledger"),
        autoxide_kernel::job::jobs_migration("m0005_create_jobs", "ledger"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("ledger")],
        ),
        Box::new(CreatePayments),
        Box::new(CreateFlows),
        Box::new(CreateExchangeRates),
        Box::new(AddListIndexes),
        Box::new(AddBankPaymentIndex),
        Box::new(AddCapturedAmount),
        Box::new(AddSandboxFlag),
        // Quét lượt hoàn treo để gửi lại.
        Box::new(m0014_refund_retry_index::Migration),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "ledger",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
        // Mục `resolving` nhớ thanh toán đang ghi thu; quét mục kẹt để hoàn tất.
        Box::new(m0015_exception_claims::Migration),
        // Doanh thu năm của người bán đã qua khấu trừ thay: trần của mức giảm TNCN.
        Box::new(m0016_withholding_years::Migration),
    ]
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

struct CreateLedger;

const TABLES: [&str; 9] = [
    "ledger_entry_seals",
    "ledger_chain_heads",
    "ledger_period_balances",
    // `ledger_entries` giữ foreign key tới `ledger_periods`: xoá bút toán trước kỳ (Postgres từ chối thứ tự
    // ngược lại; SQLite không kiểm).
    "ledger_lines",
    "ledger_entries",
    "ledger_periods",
    "ledger_account_balances",
    "ledger_accounts",
    "ledger_books",
];

impl autoxide_kernel::migration::Migration for CreateLedger {
    fn name(&self) -> &'static str {
        "m0001_create_ledger"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("ledger_books")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("base_currency", 3))
                .column(schema::integer("fiscal_year_start_month"))
                .column(schema::date_null("closed_through"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(plan, "ledger_books", "ledger_books_org_idx", &["tenant_id", "org_id"], true);
        plan.create_table(
            Table::new("ledger_accounts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("book_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("purpose", 64))
                .column(schema::string_len("counterparty_kind", 64))
                .column(schema::string_len("counterparty_id", 100))
                .column(schema::string_len("currency", 3))
                .column(schema::string_len("normal_side", 8))
                .column(schema::big_integer_null("floor_minor"))
                .column(schema::string_len_null("external_code", 32))
                .column(schema::string_len_null("name", 200))
                .column(schema::string_len("status", 8))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .foreign_key(
                    ForeignKey::new("ledger_accounts_book_fk")
                        .from("ledger_accounts", ["book_id"])
                        .to("ledger_books", ["id"]),
                ),
        );
        index(
            plan,
            "ledger_accounts",
            "ledger_accounts_key_idx",
            &[
                "tenant_id",
                "book_id",
                "purpose",
                "counterparty_kind",
                "counterparty_id",
                "currency",
            ],
            true,
        );
        plan.create_table(
            Table::new("ledger_account_balances")
                .column(schema::pk_uuid("account_id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::big_integer("balance_minor"))
                .column(schema::string_len("currency", 3))
                .foreign_key(
                    ForeignKey::new("ledger_account_balances_account_fk")
                        .from("ledger_account_balances", ["account_id"])
                        .to("ledger_accounts", ["id"]),
                ),
        );
        plan.create_table(
            Table::new("ledger_periods")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("book_id"))
                .column(schema::date("starts_on"))
                .column(schema::date("ends_on"))
                .column(schema::string_len("status", 8))
                .column(schema::timestamp_with_time_zone_null("closed_at"))
                .column(schema::uuid_null("closed_by"))
                .foreign_key(
                    ForeignKey::new("ledger_periods_book_fk")
                        .from("ledger_periods", ["book_id"])
                        .to("ledger_books", ["id"]),
                ),
        );
        index(
            plan,
            "ledger_periods",
            "ledger_periods_start_idx",
            &["tenant_id", "book_id", "starts_on"],
            true,
        );
        plan.create_table(
            Table::new("ledger_entries")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("book_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("period_id"))
                .column(schema::date("effective_date"))
                .column(schema::timestamp_with_time_zone("posted_at"))
                .column(schema::string_len("description", 200))
                .column(schema::string_len("source_module", 64))
                .column(schema::string_len("source_kind", 64))
                .column(schema::string_len_null("source_id", 100))
                .column(schema::string_len("reference", 100))
                .column(schema::string_len("reference_fingerprint", 64))
                .column(schema::uuid_null("reverses_entry_id"))
                .column(schema::uuid_null("actor_user_id"))
                .column(schema::string_len("actor_kind", 16))
                .foreign_key(
                    ForeignKey::new("ledger_entries_book_fk")
                        .from("ledger_entries", ["book_id"])
                        .to("ledger_books", ["id"]),
                )
                .foreign_key(
                    ForeignKey::new("ledger_entries_period_fk")
                        .from("ledger_entries", ["period_id"])
                        .to("ledger_periods", ["id"]),
                ),
        );
        index(
            plan,
            "ledger_entries",
            "ledger_entries_reference_idx",
            &["tenant_id", "source_module", "reference"],
            true,
        );
        // Mỗi bút toán đảo được một lần; nhiều `NULL` không đụng nhau trên cả hai database.
        index(
            plan,
            "ledger_entries",
            "ledger_entries_reverses_idx",
            &["tenant_id", "reverses_entry_id"],
            true,
        );
        index(
            plan,
            "ledger_entries",
            "ledger_entries_book_date_idx",
            &["tenant_id", "book_id", "effective_date", "id"],
            false,
        );
        index(
            plan,
            "ledger_entries",
            "ledger_entries_source_idx",
            &["tenant_id", "source_module", "source_id"],
            false,
        );
        plan.create_table(
            Table::new("ledger_lines")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("entry_id"))
                .column(schema::integer("line_no"))
                .column(schema::uuid("account_id"))
                .column(schema::string_len("side", 8))
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("amount_currency", 3))
                .column(schema::big_integer("base_minor"))
                .column(schema::string_len("base_currency", 3))
                .column(schema::string_len_null("exchange_rate", 40))
                .column(schema::date("effective_date"))
                .foreign_key(
                    ForeignKey::new("ledger_lines_entry_fk")
                        .from("ledger_lines", ["entry_id"])
                        .to("ledger_entries", ["id"]),
                )
                .foreign_key(
                    ForeignKey::new("ledger_lines_account_fk")
                        .from("ledger_lines", ["account_id"])
                        .to("ledger_accounts", ["id"]),
                ),
        );
        index(
            plan,
            "ledger_lines",
            "ledger_lines_account_date_idx",
            &["tenant_id", "account_id", "effective_date", "id"],
            false,
        );
        index(plan, "ledger_lines", "ledger_lines_entry_idx", &["tenant_id", "entry_id"], false);
        plan.create_table(
            Table::new("ledger_period_balances")
                .column(schema::uuid("period_id"))
                .column(schema::uuid("account_id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::big_integer("closing_minor"))
                .column(schema::string_len("currency", 3))
                .primary_key(["period_id", "account_id"])
                .foreign_key(
                    ForeignKey::new("ledger_period_balances_period_fk")
                        .from("ledger_period_balances", ["period_id"])
                        .to("ledger_periods", ["id"]),
                ),
        );
        plan.create_table(
            Table::new("ledger_chain_heads")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("book_id"))
                .column(schema::big_integer("last_sequence"))
                .column(schema::string_len("last_hash", 64))
                .primary_key(["tenant_id", "book_id"]),
        );
        plan.create_table(
            Table::new("ledger_entry_seals")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("book_id"))
                .column(schema::big_integer("sequence"))
                .column(schema::uuid("entry_id"))
                .column(schema::string_len("entry_hash", 64))
                .column(schema::string_len("chain_hash", 64))
                .column(schema::timestamp_with_time_zone("sealed_at"))
                .primary_key(["tenant_id", "book_id", "sequence"]),
        );
        index(
            plan,
            "ledger_entry_seals",
            "ledger_entry_seals_entry_idx",
            &["tenant_id", "entry_id"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}

/// Thanh toán, hoàn tiền, thông báo đối tác, sao kê, hàng chờ sai lệch, lượt đối soát (bước 36 mục 5).
struct CreatePayments;

const PAYMENT_TABLES: [&str; 6] = [
    "ledger_reconciliations",
    "ledger_exceptions",
    "ledger_statement_lines",
    "ledger_gateway_events",
    "ledger_refunds",
    "ledger_payments",
];

impl autoxide_kernel::migration::Migration for CreatePayments {
    fn name(&self) -> &'static str {
        "m0007_create_payments"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("ledger_payments")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("book_id"))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len_null("provider_ref", 100))
                .column(schema::string_len("method", 32))
                .column(schema::string_len("description", 140))
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("amount_currency", 3))
                .column(schema::big_integer("refunded_minor"))
                .column(schema::string_len("status", 16))
                .column(schema::text_null("checkout_url"))
                .column(schema::text_null("qr_payload"))
                .column(schema::text_null("return_url"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("captured_at"))
                .column(schema::string_len("source_module", 64))
                .column(schema::string_len_null("source_id", 100))
                .column(schema::string_len("reference", 100))
                .column(schema::string_len("reference_fingerprint", 64))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .foreign_key(
                    ForeignKey::new("ledger_payments_book_fk")
                        .from("ledger_payments", ["book_id"])
                        .to("ledger_books", ["id"]),
                ),
        );
        index(
            plan,
            "ledger_payments",
            "ledger_payments_reference_idx",
            &["tenant_id", "source_module", "reference"],
            true,
        );
        // Nhiều `NULL` (chưa gọi đối tác) không đụng nhau trên cả hai database.
        index(
            plan,
            "ledger_payments",
            "ledger_payments_provider_ref_idx",
            &["tenant_id", "provider", "provider_ref"],
            true,
        );
        index(
            plan,
            "ledger_payments",
            "ledger_payments_expiry_sweep_idx",
            &["status", "expires_at"],
            false,
        );
        index(
            plan,
            "ledger_payments",
            "ledger_payments_source_idx",
            &["tenant_id", "source_module", "source_id"],
            false,
        );
        plan.create_table(
            Table::new("ledger_refunds")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("payment_id"))
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("amount_currency", 3))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("provider_ref", 100))
                .column(schema::string_len("reason", 200))
                .column(schema::string_len("reference", 100))
                .column(schema::string_len("reference_fingerprint", 64))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .foreign_key(
                    ForeignKey::new("ledger_refunds_payment_fk")
                        .from("ledger_refunds", ["payment_id"])
                        .to("ledger_payments", ["id"]),
                ),
        );
        index(
            plan,
            "ledger_refunds",
            "ledger_refunds_reference_idx",
            &["tenant_id", "payment_id", "reference"],
            true,
        );
        index(
            plan,
            "ledger_refunds",
            "ledger_refunds_provider_ref_idx",
            &["tenant_id", "provider_ref"],
            false,
        );
        plan.create_table(
            Table::new("ledger_gateway_events")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len("provider_event_id", 100))
                .column(schema::string_len("kind", 16))
                .column(schema::text("body"))
                .column(schema::text("notification"))
                .column(schema::string_len("status", 16))
                .column(schema::text_null("error"))
                .column(schema::timestamp_with_time_zone("received_at"))
                .column(schema::timestamp_with_time_zone_null("processed_at")),
        );
        index(
            plan,
            "ledger_gateway_events",
            "ledger_gateway_events_provider_idx",
            &["tenant_id", "provider", "provider_event_id"],
            true,
        );
        plan.create_table(
            Table::new("ledger_reconciliations")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("provider", 32))
                .column(schema::date("on_date"))
                .column(schema::string_len("status", 16))
                .column(schema::big_integer("lines"))
                .column(schema::big_integer("matched"))
                .column(schema::big_integer("exceptions"))
                .column(schema::text_null("error"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "ledger_reconciliations",
            "ledger_reconciliations_created_idx",
            &["tenant_id", "created_at"],
            false,
        );
        plan.create_table(
            Table::new("ledger_statement_lines")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len("provider_line_id", 100))
                .column(schema::string_len("provider_ref", 100))
                .column(schema::string_len("kind", 16))
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("amount_currency", 3))
                .column(schema::big_integer("fee_minor"))
                .column(schema::date("booked_on"))
                .column(schema::string_len("match_status", 16))
                .column(schema::uuid_null("payment_id"))
                .column(schema::uuid("reconciliation_id")),
        );
        index(
            plan,
            "ledger_statement_lines",
            "ledger_statement_lines_provider_idx",
            &["tenant_id", "provider", "provider_line_id"],
            true,
        );
        plan.create_table(
            Table::new("ledger_exceptions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 32))
                .column(schema::string_len("subject", 100))
                .column(schema::text("details"))
                .column(schema::string_len("dedupe_key", 200))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("resolution", 32))
                .column(schema::string_len_null("note", 500))
                .column(schema::uuid_null("resolved_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "ledger_exceptions",
            "ledger_exceptions_dedupe_idx",
            &["tenant_id", "dedupe_key"],
            true,
        );
        index(
            plan,
            "ledger_exceptions",
            "ledger_exceptions_status_idx",
            &["tenant_id", "status", "created_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in PAYMENT_TABLES {
            plan.drop_table(table);
        }
    }
}

/// Chế độ dòng tiền, tạm giữ, chi trả, tài khoản ngân hàng và biến động số dư (VietQR), mã chuyển
/// khoản trên thanh toán (bước 36 mục 4 và 9).
struct CreateFlows;

const FLOW_TABLES: [&str; 5] = [
    "ledger_bank_transactions",
    "ledger_bank_accounts",
    "ledger_payouts",
    "ledger_holds",
    "ledger_flow_settings",
];

impl autoxide_kernel::migration::Migration for CreateFlows {
    fn name(&self) -> &'static str {
        "m0008_create_flows"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("ledger_flow_settings")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("mode", 24))
                .column(schema::string_len_null("payment_provider", 32))
                .column(schema::string_len_null("payout_provider", 32))
                .column(schema::integer("hold_days"))
                .column(schema::string_len("cod_remittance", 24))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "ledger_flow_settings",
            "ledger_flow_settings_org_idx",
            &["tenant_id", "org_id"],
            true,
        );
        plan.create_table(
            Table::new("ledger_holds")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("book_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("seller_org_id"))
                .column(schema::big_integer("amount_minor"))
                .column(schema::big_integer("original_minor"))
                .column(schema::string_len("currency", 3))
                .column(schema::timestamp_with_time_zone("release_at"))
                .column(schema::string_len("status", 16))
                .column(schema::string_len("source_module", 64))
                .column(schema::string_len("source_id", 100))
                .column(schema::uuid_null("release_entry_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .foreign_key(
                    ForeignKey::new("ledger_holds_book_fk")
                        .from("ledger_holds", ["book_id"])
                        .to("ledger_books", ["id"]),
                ),
        );
        // Một lượt bán (chứng từ nguồn) một khoản tạm giữ.
        index(
            plan,
            "ledger_holds",
            "ledger_holds_source_idx",
            &["tenant_id", "source_module", "source_id"],
            true,
        );
        index(
            plan,
            "ledger_holds",
            "ledger_holds_status_idx",
            &["tenant_id", "status", "release_at"],
            false,
        );
        index(
            plan,
            "ledger_holds",
            "ledger_holds_seller_idx",
            &["tenant_id", "seller_org_id"],
            false,
        );
        index(
            plan,
            "ledger_holds",
            "ledger_holds_release_sweep_idx",
            &["status", "release_at"],
            false,
        );
        plan.create_table(
            Table::new("ledger_payouts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("book_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("payee_org_id"))
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("amount_currency", 3))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len_null("provider_ref", 100))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("failure_reason", 200))
                .column(schema::string_len("description", 140))
                .column(schema::string_len("reference", 100))
                .column(schema::string_len("reference_fingerprint", 64))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .foreign_key(
                    ForeignKey::new("ledger_payouts_book_fk")
                        .from("ledger_payouts", ["book_id"])
                        .to("ledger_books", ["id"]),
                ),
        );
        index(
            plan,
            "ledger_payouts",
            "ledger_payouts_reference_idx",
            &["tenant_id", "reference"],
            true,
        );
        index(
            plan,
            "ledger_payouts",
            "ledger_payouts_payee_idx",
            &["tenant_id", "payee_org_id"],
            false,
        );
        index(
            plan,
            "ledger_payouts",
            "ledger_payouts_status_sweep_idx",
            &["status", "updated_at"],
            false,
        );
        plan.create_table(
            Table::new("ledger_bank_accounts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("bank_bin", 8))
                .column(schema::string_len("account_number", 19))
                .column(schema::string_len("account_name", 50))
                .column(schema::string_len_null("feed_provider", 32))
                .column(schema::text_null("feed_cursor"))
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "ledger_bank_accounts",
            "ledger_bank_accounts_number_idx",
            &["tenant_id", "bank_bin", "account_number"],
            true,
        );
        index(
            plan,
            "ledger_bank_accounts",
            "ledger_bank_accounts_lookup_idx",
            &["tenant_id", "account_number"],
            false,
        );
        index(
            plan,
            "ledger_bank_accounts",
            "ledger_bank_accounts_org_idx",
            &["tenant_id", "org_id"],
            false,
        );
        index(
            plan,
            "ledger_bank_accounts",
            "ledger_bank_accounts_feed_sweep_idx",
            &["feed_provider", "status"],
            false,
        );
        plan.create_table(
            Table::new("ledger_bank_transactions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("bank_account_id"))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len("provider_txn_id", 100))
                .column(schema::string_len("direction", 8))
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("amount_currency", 3))
                .column(schema::string_len("memo", 500))
                .column(schema::timestamp_with_time_zone("booked_at"))
                .column(schema::string_len("match_status", 16))
                .column(schema::uuid_null("payment_id"))
                .column(schema::timestamp_with_time_zone("received_at"))
                .foreign_key(
                    ForeignKey::new("ledger_bank_transactions_account_fk")
                        .from("ledger_bank_transactions", ["bank_account_id"])
                        .to("ledger_bank_accounts", ["id"]),
                ),
        );
        index(
            plan,
            "ledger_bank_transactions",
            "ledger_bank_transactions_provider_idx",
            &["tenant_id", "provider", "provider_txn_id"],
            true,
        );
        // Thanh toán chuyển khoản VietQR: mã trong nội dung chuyển khoản, tài khoản nhận.
        plan.alter_table(
            Alter::table("ledger_payments")
                .add_column(schema::string_len_null("transfer_code", 16)),
        );
        plan.alter_table(
            Alter::table("ledger_payments").add_column(schema::uuid_null("bank_account_id")),
        );
        // Nhiều `NULL` (thanh toán qua cổng) không đụng nhau trên cả hai database.
        index(
            plan,
            "ledger_payments",
            "ledger_payments_transfer_code_idx",
            &["tenant_id", "transfer_code"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("ledger_payments_transfer_code_idx", "ledger_payments");
        for column in ["bank_account_id", "transfer_code"] {
            plan.alter_table(Alter::table("ledger_payments").drop_column(column));
        }
        for table in FLOW_TABLES {
            plan.drop_table(table);
        }
    }
}

/// Tỉ giá có ngày hiệu lực theo cặp tiền (bước 36 mục 10) và index đọc sổ nhật ký chung
/// theo ngày (xuất kế toán).
struct CreateExchangeRates;

impl autoxide_kernel::migration::Migration for CreateExchangeRates {
    fn name(&self) -> &'static str {
        "m0009_create_exchange_rates"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("ledger_fx_rates")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("base", 3))
                .column(schema::string_len("quote", 3))
                // Chữ thập phân chuẩn hoá (`decimal::to_column`), không dùng kiểu số của database.
                .column(schema::string_len("rate", 40))
                .column(schema::date("effective_date"))
                // `manual` hay `provider:<tên>`.
                .column(schema::string_len("source", 64))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "ledger_fx_rates",
            "ledger_fx_rates_key_idx",
            &["tenant_id", "base", "quote", "effective_date", "source"],
            true,
        );
        index(
            plan,
            "ledger_lines",
            "ledger_lines_journal_idx",
            &["tenant_id", "effective_date", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("ledger_lines_journal_idx", "ledger_lines");
        plan.drop_table("ledger_fx_rates");
    }
}

/// Index cho hai đường đọc của màn kế toán (đề bài giao diện): lọc thanh toán theo số tiền
/// (hàng chờ sai lệch) và đếm bút toán theo kỳ (danh sách kỳ).
struct AddListIndexes;

impl autoxide_kernel::migration::Migration for AddListIndexes {
    fn name(&self) -> &'static str {
        "m0010_add_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        index(
            plan,
            "ledger_payments",
            "ledger_payments_amount_idx",
            &["tenant_id", "amount_minor", "id"],
            false,
        );
        index(
            plan,
            "ledger_entries",
            "ledger_entries_period_idx",
            &["tenant_id", "period_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for (table, name) in [
            ("ledger_entries", "ledger_entries_period_idx"),
            ("ledger_payments", "ledger_payments_amount_idx"),
        ] {
            plan.drop_index(name, table);
        }
    }
}

/// Index tra biến động số dư theo thanh toán: khớp một biến động mới kiểm biến động khác đã nhận
/// cùng thanh toán chưa (hai lần chuyển tiền cho một mã).
struct AddBankPaymentIndex;

impl autoxide_kernel::migration::Migration for AddBankPaymentIndex {
    fn name(&self) -> &'static str {
        "m0011_add_bank_payment_index"
    }

    fn up(&self, plan: &mut Plan) {
        index(
            plan,
            "ledger_bank_transactions",
            "ledger_bank_transactions_payment_idx",
            &["tenant_id", "payment_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("ledger_bank_transactions_payment_idx", "ledger_bank_transactions");
    }
}

/// Số thực thu của thanh toán (rà soát bảo mật 2026-11): trần hoàn tiền là số đã thu, không phải số
/// phải thu. Thanh toán có sẵn: `NULL` (đọc như số phải thu).
struct AddCapturedAmount;

impl autoxide_kernel::migration::Migration for AddCapturedAmount {
    fn name(&self) -> &'static str {
        "m0012_add_captured_amount"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("ledger_payments").add_column(schema::big_integer_null("captured_minor")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("ledger_payments").drop_column("captured_minor"));
    }
}

/// Lượt thu tạo khi khách là sandbox (UT-4): chỉ lượt đó mới giả lập
/// được phản hồi của đối tác. Lượt có sẵn: `false`.
struct AddSandboxFlag;

impl autoxide_kernel::migration::Migration for AddSandboxFlag {
    fn name(&self) -> &'static str {
        "m0013_add_sandbox_flag"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("ledger_payments").add_column(schema::boolean("sandbox").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("ledger_payments").drop_column("sandbox"));
    }
}
