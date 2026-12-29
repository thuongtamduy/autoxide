//! Module `audit`: audit log chỉ thêm — ai làm gì, với bản ghi nào, lúc nào, trước và
//! sau ra sao.
//!
//! Không module nào gọi audit trực tiếp: mọi module phát event về thay đổi của mình
//! (`autoxide_kernel::event`), audit đăng ký nhận MỌI event và ghi mỗi event thành
//! một dòng. Thêm module mới không phải sửa audit. Các dòng nối thành chuỗi băm;
//! `autoxide doctor` báo dòng đầu tiên bị sửa.

#[cfg(test)]
mod activity_tests;
mod anchor;
pub mod api;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod chain;
mod cross_tenant;
#[cfg(test)]
mod declared_events;
mod entity;
mod erase_seal;
mod erased;
mod events;
mod export;
mod forgotten;
#[cfg(test)]
mod history_tests;
mod http;
#[cfg(test)]
mod http_tests;
#[cfg(test)]
mod list_plan_tests;
mod migration;
#[cfg(test)]
mod origin_tests;
mod payload;
mod personal;
#[cfg(test)]
mod personal_tests;
#[cfg(test)]
mod query_tests;
mod recorder;
mod relocation;
#[cfg(test)]
mod relocation_tests;
mod retention;
#[cfg(test)]
mod revived_tests;
mod rotation;
mod scheduled_check;
#[cfg(test)]
mod scheduled_check_tests;
mod service;
mod tools;
mod unkeyed;
mod verification;

use std::sync::Arc;

use autoxide_kernel::db::{RecordInfo, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::TenantSeed;
use autoxide_kernel::unstable::content::ContentField;
use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
use autoxide_kernel::unstable::resource::RecordHistory;
use autoxide_kernel::unstable::security::DataKeys;

use crate::recorder::Recorder;
use crate::service::AuditService;

/// Lệnh người vận hành gieo dữ liệu đo vào khách nêu theo tên (chỉ có khi bật feature `bench-seed`; khai luôn để
/// danh sách lý do xuyên khách của module không đổi theo feature).
pub(crate) const BENCH_SEED: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "audit.bench_seed",
        "The operator's benchmark seed command fills the tenant it names by short name with made-up audit log entries on its hash chain.",
    );

/// Module `audit`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    AuditModule {
        keys: relocation::KeySlot::default(),
        anchor_dir: None,
        retention_months: retention::MINIMUM_MONTHS,
    }
}

struct AuditModule {
    /// Khoá chuỗi của mọi khách: điền ở `start`, chính sách tách / gộp (khai trong manifest) dùng sau đó.
    keys: relocation::KeySlot,
    /// `AUTOXIDE_AUDIT_ANCHOR_DIR`: thư mục checkpoint; điền ở `configure`.
    anchor_dir: Option<std::path::PathBuf>,
    /// `AUTOXIDE_AUDIT_RETENTION_MONTHS`: thời hạn lưu (tháng, ≥ 12); điền ở `configure`.
    retention_months: u32,
}

// Hợp đồng module: khai tĩnh trong `manifest`, đăng ký thứ cần service trong `start`.
impl Module for AuditModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "audit",
            "Append-only audit log: who changed what, on which record, when, before and after.",
        )
        // Module nền: không gói nào tắt được.
        .always_enabled()
        // Nơi lưu checkpoint của module bộ nối, nếu có (`anchor.rs`).
        .optional::<dyn autoxide_kernel::unstable::security::AuditAnchor>()
        .migrations(migration::all)
        .upgrades(migration::upgrades)
        .records([
            RecordInfo::of::<entity::AuditEntry>(),
            RecordInfo::of::<entity::ChainedEntry>(),
            RecordInfo::of::<entity::OriginEntry>(),
            RecordInfo::of::<entity::ChainHead>(),
            RecordInfo::of::<entity::ForgottenSubject>(),
            RecordInfo::of::<entity::Verification>(),
        ])
        // Xoá hẳn khách: nhật ký giữ đủ thời hạn luật rồi job dọn mới xoá; phần dữ liệu bỏ ngay (`erased.rs`).
        .retained_tables(erased::RETAINED)
        // Khoá chuỗi và khoá ký checkpoint (bọc bằng khoá bản cài) giữ cùng các bảng đó: phần giữ lại vẫn kiểm được sau
        // khi xoá khách; job dọn bỏ chúng khi khách đã xoá hết dòng (`erased.rs`).
        .retained_keys([chain::KEY_PURPOSE, anchor::SIGN_PURPOSE])
        // Tách / gộp khách: ghi lại dòng vào chuỗi băm của khách nhận, nguồn giữ nguyên.
        .relocation(relocation::relocation(self.keys.clone()))
        // Ký checkpoint neo chuỗi ra ngoài mỗi 15 phút (không có nơi lưu thì job không làm gì); dọn dòng quá hạn
        // lưu mỗi ngày; kiểm chuỗi băm của từng khách mỗi tuần một đêm.
        .schedules([anchor::schedule(), retention::schedule(), scheduled_check::schedule()])
        .permissions([http::AUDIT_READ.permission(), http::AUDIT_VERIFY, http::AUDIT_READ_ORIGIN])
        // Mỗi lần xuất audit log để lại dấu vết; chuỗi băm hỏng thì báo (`events.rs`).
        .events(events::all())
        // Mọi lý do chạm khách khác khách được trao: một chỗ, xem `cross_tenant.rs`.
        .cross_tenant(cross_tenant::all().into_iter().chain([BENCH_SEED]))
        .translation("vi", include_str!("../locales/vi.json"))
        // Không trường nào cho bộ quét nội dung đọc (docs/DECISIONS.md, "MCP bắt buộc, năm thứ làm khi cần").
        .unstable(|unstable| {
            unstable.content(
                [],
                [ContentField::never_the_rest(
                    "The audit log only records what the server did; it holds the data of every \
                     module, personal data included.",
                )],
            )
        })
        .navigation(
            Navigation::default().group(NavGroup::new("settings", "Settings", "gear", 110)).item(
                NavItem::new("settings.audit", "settings", "Audit log", 40)
                    .permissions(&[crate::http::AUDIT_READ.permission()]),
            ),
        )
        // Giữ `AUTOXIDE_AUDIT_RETENTION_MONTHS` tháng (ít nhất 12, NĐ 333/2026/NĐ-CP), xoá theo đoạn đầu chuỗi băm
        // (`retention.rs`), kể cả sau khi khách bị xoá hẳn (`erased.rs`). Phần dữ liệu cá nhân (`before` / `after` /
        // `details`) bị xoá sớm hơn, khi tài khoản hay cả khách bị xoá.
        .retention([RetentionPolicy::new(
            "audit.entries",
            "Who did what and when. The personal details of an entry (before / after values) are \
             erased when the account they describe, or the whole tenant, is deleted; the entry itself \
             is removed once it is older than the retention period (at least 12 months), also after \
             its tenant was deleted. The id of a deleted account is kept (with no other data) as proof \
             that its entries were erased on purpose.",
            DataCategory::Security,
            Keep::Days(retention::days(self.retention_months)),
        )
        .setting(retention::RETENTION_MONTHS.name),
        // IP và cổng nguồn của request đằng sau mỗi dòng (NĐ 333/2026 Điều 16 khoản 6 điểm b, c): giữ cùng dòng, không bỏ
        // khi xoá tài khoản hay khách — là nhật ký hệ thống luật bắt giữ ít nhất 12 tháng.
        RetentionPolicy::new(
            "audit.request_origin",
            "The request id, client IP address and source port of the request behind each entry (the log of \
             sign-ins, sign-outs and changes the law requires). Kept with the entry for the retention period (at \
             least 12 months), also after the account or the tenant is deleted, then removed with it. Shown only \
             with `audit.read_origin`.",
            DataCategory::Security,
            Keep::Days(retention::days(self.retention_months)),
        )
        .setting(retention::RETENTION_MONTHS.name)])
    }

    fn configure(
        &mut self,
        reader: &mut autoxide_kernel::config::ConfigReader<'_>,
    ) -> Result<(), autoxide_kernel::config::Invalid> {
        self.anchor_dir = anchor::read_dir(reader)?;
        self.retention_months = retention::read_months(reader)?;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // Khoá chuỗi băm của mọi khách.
        let keys = (*context.require::<DataKeys>()?).clone();
        // Nơi lưu checkpoint: của module bộ nối nếu có (kernel cho nó start trước), hay thư mục đã cấu hình.
        let anchors = anchor::Anchors::choose(
            context.optional::<dyn autoxide_kernel::unstable::security::AuditAnchor>()?,
            self.anchor_dir.clone(),
        )?;
        let service = Arc::new(
            AuditService::new(context.kernel()?)
                .with_events(context.events().clone(), context.translations().clone())
                .with_chain(service::ChainAccess { keys: keys.clone(), anchors: anchors.clone() })
                .with_outbox(context.kernel()?)
                .with_jobs(context.kernel()?),
        );
        // Phần của audit trong bản xuất dữ liệu cá nhân (`personal.rs`).
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(
            personal::AuditPersonalData,
        ))?;
        // Lịch sử theo bản ghi cho dòng hoạt động của kernel.
        context.provide::<dyn RecordHistory>(service.clone())?;
        // Gieo đầu chuỗi băm trống (đã ký) cho khách mới.
        context.contribute::<dyn TenantSeed>(Arc::new(HeadSeed { keys: keys.clone() }))?;
        self.keys.fill(keys.clone());
        // Lệnh gieo dữ liệu đo: chỉ có khi bật feature `bench-seed` (bản phát hành không có).
        #[cfg(feature = "bench-seed")]
        context.task(bench_seed::task(
            context.kernel::<autoxide_kernel::tenancy::TenantDirectory>()?,
            keys.clone(),
        ))?;
        let tenants: TenantDirectory = context.kernel()?;
        context.job(autoxide_kernel::job::JobRegistration::new(
            anchor::ANCHOR_JOB,
            Arc::new(anchor::AnchorJob {
                anchors: anchors.clone(),
                keys: keys.clone(),
                tenants: tenants.clone(),
            }),
        ))?;
        // Đọc cả audit log của khách: lâu hơn hạn mặc định của job, như bước kiểm của doctor.
        context.job(
            autoxide_kernel::job::JobRegistration::new(
                verification::VERIFY_JOB,
                Arc::new(verification::VerifyJob(service.clone())),
            )
            .timeout(chain::VERIFY_TIMEOUT),
        )?;
        // Nhật ký của khách chỉ đọc vẫn có thể bị sửa: vẫn kiểm.
        context.job(
            autoxide_kernel::job::JobRegistration::new(
                scheduled_check::SCHEDULED_CHECK,
                Arc::new(scheduled_check::ScheduledCheck(service.clone())),
            )
            .timeout(chain::VERIFY_TIMEOUT)
            .allowed_while_read_only(),
        )?;
        context.job(autoxide_kernel::job::JobRegistration::new(
            retention::PURGE_JOB,
            Arc::new(retention::PurgeJob {
                keys: keys.clone(),
                tenants: tenants.clone(),
                months: self.retention_months,
            }),
        ))?;
        context.task(autoxide_kernel::unstable::task::Task::new(
            "verify_anchors",
            "Check every tenant's audit chain against every checkpoint kept outside the database. \
             Changes nothing.",
            Arc::new(chain::VerifyAnchors {
                probe: chain::ChainProbe {
                    tenants: tenants.clone(),
                    keys: keys.clone(),
                    anchors: anchors.clone(),
                    late: anchor::LATE,
                },
            }),
        ))?;
        let mut rotate = autoxide_kernel::unstable::task::Task::new(
            rotation::TASK,
            rotation::DESCRIPTION,
            Arc::new(rotation::RotateChainKeys {
                probe: chain::ChainProbe {
                    tenants: tenants.clone(),
                    keys: keys.clone(),
                    anchors: anchors.clone(),
                    late: anchor::LATE,
                },
            }),
        );
        for argument in rotation::arguments() {
            rotate = rotate.argument(argument);
        }
        context.task(rotate)?;
        let mut clear_unkeyed = autoxide_kernel::unstable::task::Task::new(
            unkeyed::TASK,
            unkeyed::DESCRIPTION,
            Arc::new(unkeyed::ClearUnkeyedHashes { tenants: tenants.clone(), keys: keys.clone() }),
        );
        for argument in unkeyed::arguments() {
            clear_unkeyed = clear_unkeyed.argument(argument);
        }
        context.task(clear_unkeyed)?;
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "unkeyed_hashes",
            "No audit log entry still holds a SHA-256 hash written by an older version.",
            Arc::new(unkeyed::UnkeyedProbe { tenants: tenants.clone() }),
        ))?;
        context.check(
            autoxide_kernel::unstable::doctor::Check::new(
                "chain",
                "No audit log entry was changed, removed or inserted after it was written \
                 (hash chain).",
                Arc::new(chain::ChainProbe {
                    tenants,
                    keys: keys.clone(),
                    anchors: anchors.clone(),
                    late: anchor::LATE,
                }),
            )
            // Đọc cả audit log: lâu hơn bước kiểm thường.
            .with_timeout(chain::VERIFY_TIMEOUT),
        )?;
        context.subscribe(erased::subscription(context.kernel()?, keys.clone()))?;
        // Niêm chuỗi (checkpoint cuối ra nơi lưu ngoài) trước khi khách bị xoá hẳn.
        context.contribute::<dyn autoxide_kernel::unstable::tenancy::BeforeTenantErased>(
            std::sync::Arc::new(erase_seal::SealBeforeErase {
                anchors: anchors.clone(),
                keys: keys.clone(),
            }),
        )?;
        context.subscribe(Subscription::new(
            Subscription::ALL,
            Arc::new(Recorder::new(keys).with_catalog(
                context.events(),
                (*context.require::<autoxide_kernel::secret::SecretKey>()?).clone(),
            )),
        ))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))
    }

    // Chế độ "nghỉ": audit tắt mà database còn bảng của nó thì bản xuất dữ liệu cá nhân vẫn có phần audit, như khi bật.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(personal::AuditPersonalData))
    }
}

/// Gieo đầu chuỗi băm trống (đã ký) cho khách mới.
struct HeadSeed {
    keys: DataKeys,
}

#[autoxide_kernel::async_trait]
impl TenantSeed for HeadSeed {
    async fn seed(&self, tenant: &autoxide_kernel::tenancy::TenantContext) -> Result<(), Error> {
        let id = TenantKey::new(tenant.id());
        let key = chain::active_key(&self.keys.for_tenant(tenant)).await?;
        let transaction = tenant.db().begin_write().await?;
        chain::seed_head(&transaction, id, &key).await?;
        transaction.commit().await
    }
}
