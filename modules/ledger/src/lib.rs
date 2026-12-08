//! Module `ledger` (bước 36 mục 2 và một nửa mục 7): sổ cái kép. Mỗi nút (đơn vị kế toán)
//! có một sổ; tài khoản theo mục đích (`revenue.sales`, `payable.seller_held`…); bút toán chỉ thêm,
//! sửa sai bằng bút toán đảo; số dư có sàn, chịu được ghi đồng thời; kỳ tháng khoá được; chuỗi băm
//! phát hiện sửa ngoài module. Sổ cái chỉ ghi nghĩa vụ — core không giữ tiền. Module khác
//! ghi sổ qua [`api::Ledger`]. Thêm (mục 4, 9): ba chế độ dòng tiền và tạm giữ ([`flows`]), chi trả
//! ([`payouts`]), VietQR và biến động số dư ngân hàng ([`bank`], [`vietqr`]).

pub mod api;
mod bank;
mod chain;
mod config;
mod entity;
mod events;
mod flows;
mod fx;
mod http;
mod http_flows;
mod http_fx;
mod http_payments;
mod journal;
mod migration;
mod payment_refunds;
mod payments;
mod payouts;
mod periods;
mod permissions;
mod posting;
mod provider;
mod reconcile;
mod refund_retry;
mod resolving;
mod return_url;
mod service;
mod simulate;
mod tools;
mod tools_flows;
mod vietqr;
mod withholding_years;

#[cfg(test)]
mod flows_tests;
#[cfg(test)]
mod fx_tests;
#[cfg(test)]
mod payments_tests;
#[cfg(test)]
mod provider_webhooks_tests;
#[cfg(test)]
mod refund_followup_tests;
#[cfg(test)]
mod resolving_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod vietqr_tests;

use std::sync::Arc;

use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::http::BodyLimit;

use crate::service::LedgerService;

pub fn module() -> impl Module {
    LedgerModule::default()
}

#[derive(Default)]
struct LedgerModule {
    config: config::LedgerConfig,
}

const SEAL_ENTRIES: &str = "ledger.seal_entries";

/// Niêm phong bút toán mới vào chuỗi băm của từng sổ (mỗi database, 10 giây): job quét bút toán của mọi khách trên
/// database của nó (`JobContext::sweep_all_tenants`, lý do `chain::SEAL`).
struct SealEntries;

#[autoxide_kernel::async_trait]
impl JobHandler for SealEntries {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        LedgerService::seal_entries(job.sweep_all_tenants(&chain::SEAL)?).await.map(|_| ())
    }
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh (đọc lại sau `configure`, nên giới hạn
// thân webhook và chu kỳ kéo biến động lấy từ cấu hình), `start` dựng service rồi đăng ký những gì cần service.
impl Module for LedgerModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
        use autoxide_kernel::unstable::tenancy::{Relocation, TablePolicy};
        use std::time::Duration;
        let navigation =
            Navigation::default().group(NavGroup::new("finance", "Finance", "wallet", 80)).item(
                NavItem::new("finance.ledger", "finance", "Ledger", 10)
                    .permissions(&[crate::permissions::READ.permission()]),
            );
        let webhook = self.config.webhook_max_bytes;
        Manifest::new(
            "ledger",
            "Double-entry ledger per organization unit: accounts, append-only entries, balances, \
             holds, payouts and payments through licensed partners.",
        )
        // Thử nghiệm từ bước 71 G1: chưa có người dùng thật; quy định thuế, hoá đơn, kế
        // toán còn chờ rà pháp lý (71-G12). Chỉ chạy khi `AUTOXIDE_MODULES` nêu tên.
        .stability(autoxide_kernel::module::Stability::Experimental)
        // Module nền: không gói nào tắt được (bước 35).
        .always_enabled()
        .navigation(navigation)
        // Tách / gộp khách (bước 38).
        .relocation(
            Relocation::new()
                // Sổ đi theo nút của sổ; mọi thứ của sổ đi theo sổ — kể cả tài khoản đối tượng là nút
                // ngoài nhánh (sổ của nút giữ nghĩa vụ đó). Chuỗi niêm phong không băm `tenant_id`.
                .by_org(&["ledger_books", "ledger_flow_settings", "ledger_bank_accounts"])
                .follow("ledger_accounts", "book_id", "ledger_books")
                .table(
                    "ledger_account_balances",
                    TablePolicy::FollowParent {
                        parent_table: "ledger_accounts",
                        column: "account_id",
                        parent_column: "id",
                    },
                )
                .follow("ledger_periods", "book_id", "ledger_books")
                .follow("ledger_entries", "book_id", "ledger_books")
                .follow("ledger_lines", "entry_id", "ledger_entries")
                .follow("ledger_period_balances", "period_id", "ledger_periods")
                .follow("ledger_chain_heads", "book_id", "ledger_books")
                .follow("ledger_entry_seals", "book_id", "ledger_books")
                .follow("ledger_payments", "book_id", "ledger_books")
                .follow("ledger_refunds", "payment_id", "ledger_payments")
                .follow("ledger_holds", "book_id", "ledger_books")
                .follow("ledger_withholding_years", "book_id", "ledger_books")
                .follow("ledger_payouts", "book_id", "ledger_books")
                .follow("ledger_bank_transactions", "bank_account_id", "ledger_bank_accounts")
                .copy_on_split(&["ledger_fx_rates"])
                .stay(&[
                    "ledger_gateway_events",
                    "ledger_reconciliations",
                    "ledger_statement_lines",
                    "ledger_exceptions",
                ]),
        )
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::Book>(),
            RecordInfo::of::<entity::Account>(),
            RecordInfo::of::<entity::Balance>(),
            RecordInfo::of::<entity::Entry>(),
            RecordInfo::of::<entity::Line>(),
            RecordInfo::of::<entity::Period>(),
            RecordInfo::of::<entity::PeriodBalance>(),
            RecordInfo::of::<entity::ChainHead>(),
            RecordInfo::of::<entity::Seal>(),
            RecordInfo::of::<entity::Payment>(),
            RecordInfo::of::<entity::Refund>(),
            RecordInfo::of::<entity::GatewayEvent>(),
            RecordInfo::of::<entity::StatementLine>(),
            RecordInfo::of::<entity::Exception>(),
            RecordInfo::of::<entity::Reconciliation>(),
            RecordInfo::of::<entity::FlowSetting>(),
            RecordInfo::of::<entity::Hold>(),
            RecordInfo::of::<entity::Payout>(),
            RecordInfo::of::<entity::BankAccount>(),
            RecordInfo::of::<entity::BankTransaction>(),
            RecordInfo::of::<entity::FxRate>(),
            RecordInfo::of::<entity::WithholdingYear>(),
        ])
        // Dữ liệu cá nhân trong sổ (bước 37): tài khoản ngân hàng và nội dung chuyển khoản là dữ liệu nhạy cảm (NĐ
        // 356/2025/NĐ-CP Điều 4: thông tin tài khoản ngân hàng), nhưng là chứng từ kế toán phải giữ ≥ 10 năm → loại
        // `accounting`, mô tả nêu rõ nhạy cảm.
        .retention(retention())
        // Sổ kế toán phải lưu ít nhất 10 năm, kể cả khi xoá hẳn khách (Luật Kế toán 88/2015, Điều 41).
        .retained_tables([
            "ledger_books",
            "ledger_accounts",
            "ledger_account_balances",
            "ledger_entries",
            "ledger_lines",
            "ledger_periods",
            "ledger_period_balances",
            "ledger_chain_heads",
            "ledger_entry_seals",
            "ledger_payments",
            "ledger_refunds",
            "ledger_gateway_events",
            "ledger_statement_lines",
            "ledger_exceptions",
            "ledger_reconciliations",
            "ledger_flow_settings",
            "ledger_holds",
            "ledger_payouts",
            "ledger_bank_accounts",
            "ledger_bank_transactions",
            // Tỉ giá đã dùng cho chứng từ, bút toán ngoại tệ (Luật Kế toán 88/2015, Điều 11).
            "ledger_fx_rates",
            // Doanh thu năm đã khấu trừ thay và số thuế đã giảm: căn cứ của tờ khai thuế (Mẫu 02, NĐ 398/2026).
            "ledger_withholding_years",
        ])
        .body_limits([
            BodyLimit::post("/webhooks/{provider}", webhook),
            BodyLimit::post("/bank-feeds/{provider}", webhook),
            BodyLimit::post("/webhooks/{provider}/{hook}", webhook),
            BodyLimit::post("/bank-feeds/{provider}/{hook}", webhook),
        ])
        .cross_tenant([
            chain::SEAL,
            chain::DOCTOR_CHAIN,
            chain::DOCTOR_BALANCES,
            payments::SWEEP_EXPIRE,
            refund_retry::SWEEP_REFUNDS,
            flows::SWEEP_HOLDS,
            resolving::SWEEP_RESOLVING,
            payouts::SWEEP_PAYOUTS,
            bank::SWEEP_BANK_FEEDS,
            reconcile::SWEEP_RECONCILE,
        ])
        .schedules([
            Schedule::new(SEAL_ENTRIES, SEAL_ENTRIES, Duration::from_secs(10)),
            Schedule::new(
                payments::EXPIRE_PAYMENTS,
                payments::EXPIRE_PAYMENTS,
                Duration::from_secs(60),
            ),
            Schedule::new(
                reconcile::RECONCILE_JOB,
                reconcile::RECONCILE_JOB,
                Duration::from_secs(86_400),
            ),
            Schedule::new(flows::RELEASE_HOLDS, flows::RELEASE_HOLDS, Duration::from_secs(300)),
            Schedule::new(payouts::CHECK_PAYOUTS, payouts::CHECK_PAYOUTS, Duration::from_secs(300)),
            Schedule::new(
                refund_retry::RETRY_REFUNDS,
                refund_retry::RETRY_REFUNDS,
                Duration::from_secs(60),
            ),
            Schedule::new(
                reconcile::FINISH_RESOLVING,
                reconcile::FINISH_RESOLVING,
                Duration::from_secs(300),
            ),
            Schedule::new(
                bank::POLL_BANK_FEED,
                bank::POLL_BANK_FEED,
                Duration::from_secs(self.config.bank_feed_poll_seconds),
            ),
        ])
        .tenant_settings([service::DEFAULT_PROVIDER, return_url::RETURN_ORIGINS])
        .permissions(permissions::all())
        .events(events::all())
        .unstable(|unstable| unstable.facts(events::facts()))
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn configure(
        &mut self,
        reader: &mut autoxide_kernel::config::ConfigReader<'_>,
    ) -> Result<(), autoxide_kernel::config::Invalid> {
        self.config = config::read(reader)?;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu của trường cho trình biên dịch biết lấy handle nào.
        let service = Arc::new(LedgerService {
            tenants: context.kernel()?,
            outbox: context.kernel()?,
            directory: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            gateways: context
                .contributions::<dyn autoxide_kernel::unstable::payment::PaymentGateway>(),
            payout_gateways: context
                .contributions::<dyn autoxide_kernel::unstable::payment::PayoutGateway>(),
            bank_feeds: context.contributions::<dyn autoxide_kernel::unstable::payment::BankFeed>(),
            rate_sources: context
                .contributions::<dyn autoxide_kernel::unstable::payment::ExchangeRateSource>(),
            tax: context.require::<dyn autoxide_tax::api::TaxEngine>().ok(),
            jobs: context.kernel()?,
            config: self.config,
            accounts: context
                .require::<autoxide_kernel::unstable::provider::ProviderAccounts>()
                .ok()
                .map(|accounts| (*accounts).clone()),
            settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>().ok(),
            domains: context.require::<autoxide_kernel::unstable::tenancy::TenantDomains>().ok(),
        });
        context.routes(
            http::routes(service.clone())
                .merge(http_payments::routes(service.clone()))
                .merge(http_flows::routes(service.clone()))
                .merge(http_fx::routes(service.clone())),
        )?;
        let mut tools = tools::all(&service);
        tools.extend(tools_flows::all(&service));
        context.tools(tools)?;
        context.job(JobRegistration::new(SEAL_ENTRIES, Arc::new(SealEntries)))?;
        context.job(JobRegistration::new(
            payments::PROCESS_GATEWAY_EVENT,
            Arc::new(payments::ProcessGatewayEventJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            payments::EXPIRE_PAYMENTS,
            Arc::new(payments::ExpirePaymentsJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            reconcile::RECONCILE_JOB,
            Arc::new(reconcile::ReconcileJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            flows::RELEASE_HOLDS,
            Arc::new(flows::ReleaseHoldsJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            payouts::CHECK_PAYOUTS,
            Arc::new(payouts::CheckPayoutsJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            refund_retry::RETRY_REFUNDS,
            Arc::new(refund_retry::RetryRefundsJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            reconcile::FINISH_RESOLVING,
            Arc::new(resolving::FinishResolvingJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            bank::MATCH_BANK_TRANSACTION,
            Arc::new(bank::MatchBankTransactionJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            bank::POLL_BANK_FEED,
            Arc::new(bank::PollBankFeedJob(service.clone())),
        ))?;
        context.check(
            autoxide_kernel::unstable::doctor::Check::new(
                "chain",
                "No ledger entry was changed or removed after it was sealed, and new entries \
                 get sealed (hash chain).",
                Arc::new(chain::ChainProbe { tenants: service.tenants.clone() }),
            )
            .with_timeout(chain::VERIFY_TIMEOUT),
        )?;
        context.check(
            autoxide_kernel::unstable::doctor::Check::new(
                "balances",
                "Every ledger account balance matches the sum of its entry lines.",
                Arc::new(chain::BalancesProbe { tenants: service.tenants.clone() }),
            )
            .with_timeout(chain::VERIFY_TIMEOUT),
        )?;
        context.provide::<dyn api::Ledger>(Arc::new(provider::Provider(service)))
    }
}

/// Loại dữ liệu cá nhân và thời hạn lưu của sổ. Không có phần [`PersonalData`](autoxide_kernel::privacy::PersonalData):
/// sổ không giữ dữ liệu theo tài khoản người dùng (tài khoản ngân hàng thuộc nút tổ chức, nội dung chuyển khoản do ngân
/// hàng gửi) nên không có gì để xuất theo một người dùng.
fn retention() -> Vec<autoxide_kernel::privacy::RetentionPolicy> {
    use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
    vec![
        RetentionPolicy::new(
            "ledger.bank_accounts",
            "Bank accounts of organization units that receive money directly (bank, account number, account \
             holder name — a person's name for a household business): sensitive bank account data, kept as \
             accounting records (Accounting Law 88/2015/QH13, Article 41: at least 10 years).",
            // Loại `accounting`: chứng từ luật buộc giữ ≥ 10 năm (quy tắc `privacy.retention_limits` chỉ cho loại
            // này giữ vĩnh viễn); mô tả vẫn nêu là dữ liệu nhạy cảm.
            DataCategory::Accounting,
            Keep::Forever,
        ),
        RetentionPolicy::new(
            "ledger.bank_transactions",
            "Bank transfers reported by a bank feed, with the transfer memo (it may name the payer): sensitive \
             bank account data, kept as accounting records (Accounting Law 88/2015/QH13, Article 41: at least 10 \
             years).",
            DataCategory::Accounting,
            Keep::Forever,
        ),
        RetentionPolicy::new(
            "ledger.withholding_years",
            "Revenue withheld from each household seller per year on a marketplace book and the PIT reductions \
             granted on it (for the withholding declaration). Kept as tax records.",
            DataCategory::Accounting,
            Keep::Forever,
        ),
        RetentionPolicy::new(
            "ledger.entries",
            "Append-only journal entries, holds and payouts of organization units, with their descriptions. \
             Kept as accounting records (Accounting Law 88/2015/QH13, Article 41: at least 10 years).",
            DataCategory::Accounting,
            Keep::Forever,
        ),
    ]
}
