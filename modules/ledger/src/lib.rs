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

use autoxide_kernel::db::{ControlPlane, RecordInfo};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::BodyLimit;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};

use crate::service::LedgerService;

pub fn module() -> impl Module {
    LedgerModule::default()
}

#[derive(Default)]
struct LedgerModule {
    config: config::LedgerConfig,
}

const SEAL_ENTRIES: &str = "ledger.seal_entries";

/// Niêm phong bút toán mới vào chuỗi băm của từng sổ (mỗi database, 10 giây). Giữ handle control-plane của
/// `ledger`: job quét bút toán của mọi khách trên database của nó (`ControlPlane::all_tenants_in`).
struct SealEntries(ControlPlane);

#[autoxide_kernel::async_trait]
impl JobHandler for SealEntries {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        LedgerService::seal_entries(&self.0, &job.database).await.map(|_| ())
    }
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh (đọc lại sau `configure`, nên giới hạn
// thân webhook và chu kỳ kéo biến động lấy từ cấu hình), `start` dựng service rồi đăng ký những gì cần service.
impl Module for LedgerModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::module::navigation::{NavGroup, NavItem, Navigation};
        use autoxide_kernel::tenancy::{Relocation, TablePolicy};
        use std::time::Duration;
        let navigation =
            Navigation::default().group(NavGroup::new("finance", "Finance", "wallet", 80)).item(
                NavItem::new("finance.ledger", "finance", "Ledger", 10)
                    .permissions(&[crate::permissions::READ]),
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
        ])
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
        ])
        .body_limits([
            BodyLimit::post("/webhooks/{provider}", webhook),
            BodyLimit::post("/bank-feeds/{provider}", webhook),
            BodyLimit::post("/webhooks/{provider}/{hook}", webhook),
            BodyLimit::post("/bank-feeds/{provider}/{hook}", webhook),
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
            databases: context.kernel()?,
            control: context.kernel()?,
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
                .require::<autoxide_kernel::provider::ProviderAccounts>()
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
        context.job(JobRegistration::new(
            SEAL_ENTRIES,
            Arc::new(SealEntries(service.control.clone())),
        ))?;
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
            autoxide_kernel::doctor::Check::new(
                "chain",
                "No ledger entry was changed or removed after it was sealed, and new entries \
                 get sealed (hash chain).",
                Arc::new(chain::ChainProbe {
                    databases: service.databases.clone(),
                    control: service.control.clone(),
                }),
            )
            .with_timeout(chain::VERIFY_TIMEOUT),
        )?;
        context.check(
            autoxide_kernel::doctor::Check::new(
                "balances",
                "Every ledger account balance matches the sum of its entry lines.",
                Arc::new(chain::BalancesProbe {
                    databases: service.databases.clone(),
                    control: service.control.clone(),
                }),
            )
            .with_timeout(chain::VERIFY_TIMEOUT),
        )?;
        context.provide::<dyn api::Ledger>(Arc::new(provider::Provider(service)))
    }
}
