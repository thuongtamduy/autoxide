//! Module `compliance` (bước 37): tuân thủ pháp luật Việt Nam ở mức nền.
//!
//! - Định danh (KYC) qua nhà cung cấp ([`autoxide_kernel::unstable::identity::IdentityVerifier`]) hay duyệt tay;
//!   module khác chặn hoạt động cần định danh qua [`api::KycGate`].
//! - Quy tắc pháp lý là dữ liệu có ngày hiệu lực (gói `rules/vn.json`, nhập vào mặt điều khiển).
//! - Văn bản pháp lý có phiên bản, bằng chứng chấp nhận ([`api::AcceptanceGate`]).
//! - Sổ đồng ý theo mục đích ([`api::ConsentLedger`]).
//! - Xác thực tài khoản đăng nội dung (NĐ 147/2024): số điện thoại bằng mã SMS một lần, mức
//!   định danh từ KYC ([`api::AccountVerification`], [`api::PostingGate`], `PostingVerifier` của kernel).
//!
//! Mọi căn cứ pháp lý ghi trong quy tắc đều cần đối chiếu văn bản gốc / người có chuyên môn
//! pháp lý trước khi chạy thật.

pub mod api;
mod blocks;
mod cases;
mod checklist;
mod complaint_intake;
mod config;
mod consents;
mod consumer;
mod disclosures;
mod documents;
mod entity;
mod events;
mod http_cases;
mod http_kyc;
mod http_legal;
mod http_moit;
mod http_privacy;
mod http_tracking;
mod http_transfers;
mod http_verification;
mod incidents;
mod kyc;
mod kyc_details;
mod legal;
mod marketing_limits;
mod migration;
mod overview;
mod permissions;
mod phone_lock;
mod phone_locks;
mod privacy;
mod provider;
mod purposes;
mod service;
mod sign_in_codes;
mod sms_templates;
mod subject_requests;
mod tools;
mod tools_cases;
mod tools_privacy;
mod tools_transfers;
mod tracking;
mod transfers;
mod verification;
mod websites;

#[cfg(test)]
mod cases_deadline_tests;
#[cfg(test)]
mod cases_tests;
#[cfg(test)]
mod dormant_tests;
#[cfg(test)]
mod incident_deadline_tests;
#[cfg(test)]
mod kyc_callback_tests;
#[cfg(test)]
mod kyc_details_tests;
#[cfg(test)]
mod kyc_reconcile_tests;
#[cfg(test)]
mod marketing_limits_tests;
#[cfg(test)]
mod moit_tests;
#[cfg(test)]
mod pages_tests;
#[cfg(test)]
mod privacy_tests;
#[cfg(test)]
mod sign_in_codes_tests;
#[cfg(test)]
mod sms_templates_tests;
#[cfg(test)]
mod subject_requests_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tracking_tests;
#[cfg(test)]
mod transfers_keys_tests;
#[cfg(test)]
mod transfers_tests;
#[cfg(test)]
mod verification_tests;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};

use crate::service::ComplianceService;

/// Job nhập gói quy tắc đi kèm vào mặt điều khiển.
const RULES_REFRESH: &str = "compliance.rules_refresh";

pub fn module() -> impl Module {
    ComplianceModule { config: config::Config::default(), configured: false }
}

struct ComplianceModule {
    config: config::Config,
    /// `configure` đọc được cấu hình (module tắt mà cấu hình hỏng thì không dọn theo hạn mặc định).
    configured: bool,
}

struct RulesRefreshJob(Arc<ComplianceService>);

#[autoxide_kernel::async_trait]
impl JobHandler for RulesRefreshJob {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        self.0.import_bundled().await.map(|_| ())
    }
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (endpoint, tool MCP, lệnh, kiểm tra của `doctor`, job, event nghe, trait cho module khác).
impl Module for ComplianceModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "compliance",
            "Vietnamese compliance basics: identity checks, legal documents and acceptances, \
             website registration, personal data requests and incidents.",
        )
        // Tuân thủ pháp luật không phải tính năng bán theo gói (Luật số hai của CLAUDE.md).
        .always_enabled()
        .navigation(navigation())
        // Tách / gộp khách (bước 38).
        .relocation(relocation())
        .migrations(migration::all)
        .records(
            [
                entity::records(),
                vec![autoxide_kernel::db::RecordInfo::of::<marketing_limits::record::Model>()],
            ]
            .concat(),
        )
        .control_plane_tables(["compliance_rules"])
        // Bằng chứng chấp nhận và đồng ý phải giữ để chứng minh, kể cả khi xoá hẳn khách; sổ cung cấp thông tin cho
        // cơ quan cũng vậy.
        .retained_tables([
            "compliance_disclosures",
            "compliance_documents",
            "compliance_document_versions",
            "compliance_acceptances",
            "compliance_consents",
            "compliance_consent_records",
            // Lần ghi đã nộp hồ sơ chuyển dữ liệu ra nước ngoài: chứng cứ trả lời cơ quan.
            "compliance_transfer_filings",
        ])
        .tenant_settings(tenant_settings())
        .retention(self.retention())
        .permissions(permissions::all())
        .events(events::all())
        .schedules(schedules())
        .cross_tenant([kyc::PENDING_ATTEMPTS, transfers::CROSS_BORDER, privacy::RESIDENCY])
        .translation("vi", include_str!("../locales/vi.json"))
        .unstable(|unstable| unstable.blocks(blocks::all()))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = config::read(reader)?;
        self.configured = true;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = Arc::new(ComplianceService {
            // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu của trường cho trình biên dịch biết lấy handle nào.
            databases: context.kernel()?,
            tenants: context.kernel()?,
            control: context.kernel()?,
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            verifier: context
                .require::<dyn autoxide_kernel::unstable::identity::IdentityVerifier>()
                .ok(),
            callback_retention_days: self.config.callback_retention_days,
            sms: context.require::<dyn autoxide_kernel::unstable::sms::SmsSender>().ok(),
            settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?,
            domains: context.require::<autoxide_kernel::unstable::tenancy::TenantDomains>().ok(),
            secret: (*context.require::<autoxide_kernel::secret::SecretKey>()?).clone(),
            otp: self.config.otp,
            sms_codes: (*context
                .require::<autoxide_kernel::unstable::throttle::SmsCodeBudget>()?)
            .clone(),
            units: context.require::<dyn autoxide_address::api::AdministrativeUnits>().ok(),
            resources: context.kernel()?,
            templates: (*context
                .require::<autoxide_kernel::unstable::template::TemplateEngine>()?)
            .clone(),
            facts: Arc::new(checklist::FactRegistry::default()),
            mailer: context.require::<dyn autoxide_kernel::unstable::mail::Mailer>().ok(),
            users: context.require::<dyn autoxide_auth::api::Users>().ok(),
            translations: context.translations().clone(),
            personal_data: context.kernel()?,
            retention: context.kernel()?,
            processors: context.kernel()?,
            cookie_consents_per_hour: self.config.cookie_consents_per_hour,
            guard: (*context.require::<autoxide_kernel::unstable::antispam::SpamGuard>()?).clone(),
            public_reports_per_hour: self.config.public_reports_per_hour,
            case_tracking_url: self.config.case_tracking_url.clone(),
            purposes_tenant_max: self.config.purposes_tenant_max,
            links: context
                .require::<autoxide_kernel::unstable::tenancy::SiteLinks>()
                .map(|links| (*links).clone())
                .unwrap_or_default(),
        });
        // Chân trang pháp lý mà `content` tự gắn dưới mọi trang dựng từ khối (bước 67).
        context.block_data(
            blocks::LEGAL_FOOTER.name,
            Arc::new(blocks::LegalFooter(service.clone())),
        )?;
        self.register(context, &service)?;
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(
            privacy::CompliancePersonalData,
        ))?;
        context.contribute::<dyn autoxide_kernel::privacy::DataProcessors>(Arc::new(
            transfers::TrackingProcessors(service.clone()),
        ))?;
        // Mã đăng nhập bằng số cho `auth` (đăng ký trước): không có `auth` (chương trình rút gọn) thì bỏ qua.
        if let Ok(extensions) = context.require::<dyn autoxide_auth::api::AuthExtensions>() {
            extensions.set_phone_codes(Arc::new(sign_in_codes::SignInCodes(service.clone())))?;
        }
        let provider = Arc::new(provider::Provider(service));
        context.provide::<dyn api::KycGate>(provider.clone())?;
        context.provide::<dyn api::AcceptanceGate>(provider.clone())?;
        context.provide::<dyn api::ConsentLedger>(provider.clone())?;
        context.provide::<dyn api::MarketingLimits>(provider.clone())?;
        context.provide::<dyn api::PostingGate>(provider.clone())?;
        context.provide::<dyn api::AccountVerification>(provider.clone())?;
        context.provide::<dyn api::LegalProfiles>(provider.clone())?;
        context.provide::<dyn api::ComplianceFacts>(provider.clone())?;
        context.provide::<dyn autoxide_kernel::unstable::moderation::ModerationPolicy>(
            provider.clone(),
        )?;
        // Phiếu hỗ trợ chuyển thành khiếu nại người tiêu dùng (bước 53).
        context.provide::<dyn api::ComplaintIntake>(provider.clone())?;
        // Bộ hỏi "đã xác thực để đăng nội dung chưa" của kernel — `comments` hỏi qua nó.
        context.contribute::<dyn autoxide_kernel::unstable::access::PostingVerifier>(
            provider.clone(),
        )?;
        context.provide::<dyn api::ComplianceRules>(provider)
    }

    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::CompliancePersonalData))?;
        context.on_user_deleted(Arc::new(privacy::UserDeletedListener))?;
        if !self.configured {
            tracing::warn!(
                "turned-off module `compliance` has no readable configuration: its KYC clean-up does not run"
            );
            return Ok(());
        }
        // Callback KYC, mã xác thực điện thoại quá hạn lưu vẫn được xoá khi module tắt, theo lịch
        // `compliance.kyc_expiry`, chỉ ở database có bảng của `compliance` (`kyc/jobs.rs`). Bằng chứng đồng ý cookie
        // KHÔNG dọn khi tắt: thời hạn giữ của nó là quy tắc pháp lý theo vùng (`privacy.consent_proof_days`) đọc từ
        // kho quy tắc của module — không có module thì không biết hạn đúng, xoá sớm hơn hạn phải giữ còn tệ hơn giữ lâu.
        context.retention_job(JobRegistration::new(
            kyc::KYC_EXPIRY,
            Arc::new(kyc::DormantKycCleanup {
                callback_retention_days: self.config.callback_retention_days,
            }),
        ))
    }
}

impl ComplianceModule {
    // Phần đăng ký của `start` cần service đã dựng.
    fn register(
        &self,
        context: &mut StartContext<'_>,
        service: &Arc<ComplianceService>,
    ) -> Result<(), Error> {
        // Endpoint của module (`#[endpoint]`), dưới `/api/v1/compliance`. Clone service chỉ là clone một `Arc`.
        context.routes(
            http_cases::routes()
                .merge(http_kyc::routes())
                .merge(http_legal::routes())
                .merge(http_moit::routes())
                .merge(http_privacy::routes())
                .merge(http_tracking::routes())
                .merge(http_transfers::routes())
                .merge(http_verification::routes())
                .merge(phone_locks::routes())
                .merge(overview::routes())
                .with_state(service.clone()),
        )?;
        let mut tools = tools::all(service);
        tools.push(phone_locks::tool(service));
        context.tools(tools)?;
        context.task(phone_locks::task(service.clone()))?;
        let service = service.clone();
        for check in [
            autoxide_kernel::unstable::doctor::Check::new(
                "moit_readiness",
                "Every website has a legal profile and, before it is submitted to the Ministry of \
                     Industry and Trade (Vietnam), nothing its checklist needs is missing.",
                Arc::new(checklist::ReadinessProbe {
                    databases: service.databases.clone(),
                    service: service.clone(),
                }),
            )
            .with_timeout(Duration::from_secs(60)),
            autoxide_kernel::unstable::doctor::Check::new(
                "retention",
                "No kind of personal data is kept forever or longer than the legal rule \
                     `privacy.retention_limits` allows.",
                Arc::new(privacy::RetentionProbe(service.clone())),
            ),
            autoxide_kernel::unstable::doctor::Check::new(
                "data_residency",
                "Every tenant that must keep its data in one country is on a placement in that \
                     country.",
                Arc::new(privacy::ResidencyProbe(service.clone())),
            ),
            autoxide_kernel::unstable::doctor::Check::new(
                "cross_border",
                "Every party abroad that receives a tenant's personal data is covered by a recorded transfer \
                     impact assessment, or the tenant declared an exception (Vietnam).",
                Arc::new(transfers::CrossBorderProbe(service.clone())),
            )
            .with_timeout(Duration::from_secs(60)),
            autoxide_kernel::unstable::doctor::Check::new(
                "privacy_deadlines",
                "No personal data breach is past its 72-hour reporting deadline and no data \
                     subject request is past its due date.",
                Arc::new(privacy::DeadlinesProbe(service.clone())),
            )
            .with_timeout(Duration::from_secs(60)),
        ] {
            context.check(check)?;
        }
        for job in [
            JobRegistration::new(
                cases::CASE_DEADLINES,
                Arc::new(cases::DeadlinesJob(service.clone())),
            ),
            JobRegistration::new(kyc::KYC_PROCESS, Arc::new(kyc::ProcessJob(service.clone()))),
            JobRegistration::new(
                transfers::PROCESSORS_SNAPSHOT,
                Arc::new(transfers::SnapshotJob(service.clone())),
            ),
            JobRegistration::new(kyc::KYC_EXPIRY, Arc::new(kyc::ExpiryJob(service.clone()))),
            JobRegistration::new(kyc::KYC_RECONCILE, Arc::new(kyc::ReconcileJob(service.clone()))),
            JobRegistration::new(
                incidents::INCIDENT_DEADLINES,
                Arc::new(incidents::DeadlinesJob(service.clone())),
            ),
            JobRegistration::new(
                tracking::CONSENT_PROOF_PURGE,
                Arc::new(tracking::PurgeJob(service.clone())),
            ),
            JobRegistration::new(RULES_REFRESH, Arc::new(RulesRefreshJob(service))),
        ] {
            context.job(job)?;
        }
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            Arc::new(privacy::UserDeletedListener),
        ))
    }

    fn retention(&self) -> Vec<autoxide_kernel::privacy::RetentionPolicy> {
        use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
        let callback_days = u32::try_from(self.config.callback_retention_days).unwrap_or(u32::MAX);
        vec![
            RetentionPolicy::new(
                "compliance.kyc_callbacks",
                "Raw callbacks of identity providers (identity verification results).",
                DataCategory::Sensitive,
                Keep::Days(callback_days),
            )
            .setting(config::KYC_CALLBACK_RETENTION_DAYS.name),
            RetentionPolicy::new(
                "compliance.kyc_profiles",
                "Identity verification results: verified name, document kind, last 4 digits and a \
                 hash of the document number (no image, no biometrics).",
                DataCategory::Sensitive,
                Keep::UntilDeleted,
            ),
            RetentionPolicy::new(
                "compliance.phone_verifications",
                "Verified phone number of an account; deleted with the account.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            ),
            RetentionPolicy::new(
                "compliance.phone_challenges",
                "One-time codes sent by SMS (hashed), deleted after a day.",
                DataCategory::Security,
                Keep::Days(1),
            ),
            RetentionPolicy::new(
                "compliance.consents",
                "Proof of consents and of accepted legal documents, kept to prove them.",
                DataCategory::Accounting,
                Keep::Forever,
            ),
            RetentionPolicy::new(
                "compliance.cookie_consents",
                "Anonymous proof of cookie consents (random id, categories, hashed network block), \
                 kept for the days of the legal rule `privacy.consent_proof_days`.",
                DataCategory::Accounting,
                Keep::Days(1825),
            ),
            RetentionPolicy::new(
                "compliance.marketing_sends",
                "Count of marketing messages sent to one phone number or email address in the last 24 hours \
                 (a keyed hash of the address, never the address), deleted after 2 days.",
                // Khoá HMAC của địa chỉ vẫn nhận ra một người khi có khoá: dữ liệu cá nhân cơ bản, giữ ngắn.
                DataCategory::Basic,
                Keep::Days(
                    u32::try_from((marketing_limits::KEEP_HOURS + 23) / 24).unwrap_or(u32::MAX),
                ),
            ),
            RetentionPolicy::new(
                "compliance.cases",
                "Reports of infringements and consumer complaints with the reporter's name and \
                 contact, the log and the record of disclosures to authorities, kept to answer \
                 later disputes and inspections.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            ),
        ]
    }
}

// Menu của giao diện quản trị.
fn navigation() -> autoxide_kernel::unstable::module::navigation::Navigation {
    use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
    Navigation::default().group(NavGroup::new("compliance", "Compliance", "shield", 100)).item(
        NavItem::new("compliance.overview", "compliance", "Compliance", 10).permissions(&[
            crate::permissions::KYC_READ,
            crate::permissions::DOCUMENTS_READ,
            crate::permissions::PRIVACY_READ,
            crate::permissions::RULES_READ,
            crate::permissions::LEGAL_READ,
            crate::permissions::CASES_READ,
        ]),
    )
}

fn relocation() -> autoxide_kernel::unstable::tenancy::Relocation {
    use autoxide_kernel::unstable::tenancy::Relocation;
    Relocation::new()
        .copy_on_split(&["compliance_policies", "compliance_documents", "compliance_purposes"])
        .follow("compliance_document_versions", "document_id", "compliance_documents")
        .by_org(&[
            "compliance_legal_profiles",
            "compliance_websites",
            "compliance_tracking_tags",
            "compliance_cookie_settings",
            "compliance_cookie_consents",
        ])
        .table(
            "compliance_website_pages",
            autoxide_kernel::unstable::tenancy::TablePolicy::FollowParent {
                parent_table: "compliance_websites",
                column: "website_id",
                parent_column: "id",
            },
        )
        .table(
            "compliance_cases",
            autoxide_kernel::unstable::tenancy::TablePolicy::ByOrg { column: "respondent_org_id" },
        )
        .follow("compliance_case_respondents", "case_id", "compliance_cases")
        .follow("compliance_case_entries", "case_id", "compliance_cases")
        .follow("compliance_disclosures", "case_id", "compliance_cases")
        // Dữ liệu cá nhân theo khách (định danh, đồng ý, yêu cầu của chủ thể): ở lại khách nguồn
        // khi tách, chuyển khi gộp.
        .stay(&[
            "compliance_kyc_profiles",
            "compliance_acceptances",
            "compliance_consents",
            "compliance_account_verifications",
            "compliance_incidents",
            "compliance_subject_requests",
            // Hồ sơ chuyển dữ liệu ra nước ngoài đã nộp: của pháp nhân nguồn.
            "compliance_transfer_filings",
        ])
        // Sổ bên xử lý, module đã khai, khai báo của khách: khoá duy nhất theo khách, gộp theo khoá (xem
        // `transfers/relocation.rs`).
        .custom(transfers::PROCESSORS_TABLE, Arc::new(transfers::ProcessorsRelocation))
        .handled_by("compliance_processor_sources", transfers::PROCESSORS_TABLE)
        .handled_by("compliance_processor_declarations", transfers::PROCESSORS_TABLE)
        .follow("compliance_kyc_attempts", "profile_id", "compliance_kyc_profiles")
        .follow("compliance_consent_records", "consent_id", "compliance_consents")
        .follow("compliance_incident_entries", "incident_id", "compliance_incidents")
        .ephemeral(&[
            // Bộ đếm tin quảng cáo 24 giờ: chỉ cần trong cửa sổ đếm, không mang theo khi tách / gộp.
            "compliance_marketing_sends",
            "compliance_kyc_callbacks",
            "compliance_phone_challenges",
            "compliance_phone_known_clients",
            "compliance_phone_failures",
            "compliance_throttle",
            "compliance_antispam_nonces",
        ])
}

fn tenant_settings() -> Vec<autoxide_kernel::tenancy::TenantSetting> {
    let mut settings = sms_templates::all();
    settings.push(config::CASE_TRACKING_LINK);
    settings.push(config::KYC_RETURN_ORIGINS);
    settings
}

fn schedules() -> Vec<Schedule> {
    vec![
        Schedule::new(kyc::KYC_EXPIRY, kyc::KYC_EXPIRY, Duration::from_secs(86_400)),
        Schedule::new(kyc::KYC_RECONCILE, kyc::KYC_RECONCILE, Duration::from_secs(600)),
        Schedule::new(
            incidents::INCIDENT_DEADLINES,
            incidents::INCIDENT_DEADLINES,
            Duration::from_secs(900),
        ),
        Schedule::new(
            tracking::CONSENT_PROOF_PURGE,
            tracking::CONSENT_PROOF_PURGE,
            Duration::from_secs(86_400),
        ),
        Schedule::new(cases::CASE_DEADLINES, cases::CASE_DEADLINES, Duration::from_secs(3_600)),
        Schedule::new(RULES_REFRESH, RULES_REFRESH, Duration::from_secs(3_600)).on_control_only(),
        // Sổ bên xử lý của mọi khách, từ database điều khiển (danh sách khách ở đó).
        Schedule::new(
            transfers::PROCESSORS_SNAPSHOT,
            transfers::PROCESSORS_SNAPSHOT,
            Duration::from_secs(86_400),
        )
        .on_control_only(),
    ]
}
