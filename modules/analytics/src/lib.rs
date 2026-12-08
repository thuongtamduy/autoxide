//! Module `analytics`: số liệu truy cập và hành vi ngay trong Autoxide (bước 57) — không gửi dữ
//! liệu người đọc cho bên thứ ba, mặc định không cookie, chỉ giữ số đã gộp lâu dài.
//!
//! - Website gửi sự kiện qua `POST /api/v1/analytics/public/events`; module khác khai loại sự kiện
//!   (`UnstableManifest::analytics_events`) và phễu (`UnstableManifest::funnels`) của mình; sự kiện phía máy chủ rút từ
//!   event của module (`ingest.rs`).
//! - Phiên ẩn danh với khoá xoay mỗi ngày, không lưu IP hay user agent (`ingest.rs`).
//! - Job mỗi giờ gộp theo ngày (`rollup.rs`); báo cáo chỉ đọc bảng gộp (`reports.rs`).
//! - Theo dõi theo người chỉ khi đồng ý `analytics.personal` ở sổ đồng ý của `compliance`; rút đồng
//!   ý thì gỡ phần gắn người; hạn lưu là cấu hình (`privacy.rs`).
//!
//! Đăng ký SAU `compliance` (đọc sổ đồng ý qua `dyn ConsentLedger`). Hướng dẫn: `docs/ANALYTICS.md`.

pub mod api;
mod client;
mod config;
mod cross_tenant;
mod entity;
mod errors;
mod http;
mod ingest;
mod migration;
mod permissions;
mod privacy;
mod reports;
mod rollup;
mod service;
mod shared;
mod tools;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::analytics::{AnalyticsCatalog, AnalyticsEvent, Source};
use autoxide_kernel::unstable::http::BodyLimit;
use autoxide_kernel::unstable::summary::SummaryMetric;
use autoxide_kernel::unstable::tenancy::Relocation;

use crate::config::AnalyticsConfig;
use crate::service::AnalyticsService;

/// Module `analytics`, để binary đăng ký trong `crates/app/src/modules.rs` — SAU `compliance`.
pub fn module() -> impl Module {
    AnalyticsModule::default()
}

/// Loại sự kiện "xem trang" của chính module; `object` tuỳ chọn (trang là một đối tượng, vd bài
/// viết).
const PAGE_VIEW: AnalyticsEvent =
    AnalyticsEvent::browser(api::PAGE_VIEW, "A page of the website was shown.");

#[derive(Default)]
struct AnalyticsModule {
    /// Có sau `configure`.
    config: Option<AnalyticsConfig>,
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, job, nghe event, dữ liệu cá nhân, số liệu tóm tắt).
impl Module for AnalyticsModule {
    fn manifest(&self) -> Manifest {
        let hour = Duration::from_secs(3600);
        Manifest::new(
            "analytics",
            "Cookieless website analytics kept in your own database: pages, sources, UTM campaigns, \
             most viewed objects and funnels; per-person tracking only with consent.",
        )
        // Thử nghiệm (bước 70 P3): API và bảng còn có thể đổi; chỉ chạy khi `AUTOXIDE_MODULES` nêu tên.
        .stability(autoxide_kernel::module::Stability::Experimental)
        // Tách / gộp khách (bước 38): sự kiện và bảng gộp theo website
        // (`site_org_id`, không phải `org_id`) ở lại khách nguồn khi tách — khách mới bắt đầu số liệu từ đầu; khoá
        // ẩn danh theo ngày, dấu đã gộp và bộ đếm chống dò là dữ liệu tạm.
        .relocation(
            Relocation::new()
                .stay(&["analytics_events", "analytics_daily", "analytics_funnel_daily"])
                .ephemeral(&["analytics_day_keys", "analytics_rollups", "analytics_throttle"]),
        )
        .retention(self.retention())
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::EventRow>(),
            RecordInfo::of::<entity::DailyRow>(),
            RecordInfo::of::<entity::FunnelDailyRow>(),
            RecordInfo::of::<entity::DayKeyRow>(),
            RecordInfo::of::<entity::RollupRow>(),
        ])
        .permissions(permissions::all())
        .tenant_settings([config::TENANT_ALLOWED_HOSTS])
        .translation("vi", include_str!("../locales/vi.json"))
        .unstable(|unstable| unstable.analytics_events([PAGE_VIEW]))
        // 20 sự kiện, mỗi sự kiện vài trăm byte.
        .body_limits([BodyLimit::post("/public/events", 64 * 1024)])
        .schedules([
            Schedule::new(rollup::ROLLUP, rollup::ROLLUP, hour),
            Schedule::new(privacy::CLEANUP, privacy::CLEANUP, hour * 24),
        ])
        .cross_tenant(cross_tenant::ALL)
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(AnalyticsConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self.config.clone().ok_or_else(|| {
            Error::internal("module `analytics` started before it was configured")
        })?;
        let catalog: AnalyticsCatalog = context.kernel()?;
        let service = Arc::new(AnalyticsService {
            config,
            catalog,
            secret: (*context.require::<SecretKey>()?).clone(),
            consents: context.require::<dyn autoxide_compliance::api::ConsentLedger>().ok(),
            tenants: context.kernel()?,
            settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>().ok(),
        });
        // Nghe event của module khác bằng tên — chỉ khi module đó có trong chương trình (đăng ký nhận một event
        // không ai khai là lỗi khởi động).
        let listen_consents =
            context.events().contains(autoxide_compliance::api::CONSENT_WITHDRAWN);
        context.contribute::<dyn PersonalData>(service.clone())?;
        context.contribute::<dyn SummaryMetric>(Arc::new(shared::Visitors))?;
        context.provide::<dyn api::Analytics>(service.clone())?;
        let forget = Arc::new(privacy::Forget(service.clone()));
        context
            .subscribe(Subscription::new(autoxide_kernel::privacy::USER_DELETED, forget.clone()))?;
        if listen_consents {
            context.subscribe(Subscription::new(
                autoxide_compliance::api::CONSENT_WITHDRAWN,
                forget,
            ))?;
        }
        // Sự kiện phía máy chủ: mỗi loại nghe event của module khai nó.
        for declared in service.catalog.events() {
            if let Source::Server { event, .. } = declared.source {
                context.subscribe(Subscription::new(
                    event,
                    Arc::new(ServerHits { service: service.clone(), declared: *declared }),
                ))?;
            }
        }
        context
            .job(JobRegistration::new(rollup::ROLLUP, Arc::new(rollup::Rollup(service.clone()))))?;
        context.job(JobRegistration::new(
            privacy::CLEANUP,
            Arc::new(privacy::Cleanup(service.clone())),
        ))?;
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service))
    }

    // Chế độ nghỉ (bước 70 P9): module tắt vẫn xuất sự kiện gắn với người dùng và gỡ `user_id` khi
    // tài khoản bị xoá — cùng hàm với lúc bật, không cần service (xem `privacy.rs`).
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::DormantPrivacy))?;
        context.on_user_deleted(Arc::new(privacy::DormantPrivacy))?;
        // Dọn theo hạn vẫn chạy khi module tắt, theo lịch `analytics.cleanup`, chỉ ở database có bảng của module.
        if let Some(config) = &self.config {
            context.retention_job(JobRegistration::new(
                privacy::CLEANUP,
                Arc::new(privacy::DormantCleanup(config.clone())),
            ))?;
        } else {
            tracing::warn!(
                "turned-off module `analytics` has no readable configuration: its retention clean-up does not run"
            );
        }
        Ok(())
    }
}

impl AnalyticsModule {
    // Thời hạn lưu dữ liệu (bước 37 C5), đọc từ cấu hình đang có (rỗng trước `configure`).
    fn retention(&self) -> Vec<autoxide_kernel::privacy::RetentionPolicy> {
        use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
        let Some(config) = &self.config else {
            return Vec::new();
        };
        vec![
            RetentionPolicy::new(
                "analytics.events",
                "Single visit events (page, referring site, campaign, anonymous daily session; the \
                 account only with the separate consent `analytics.personal`). Sensitive: linked to an \
                 account they are a history of online activity.",
                // Nhạy cảm: khi gắn tài khoản (chỉ khi có đồng ý riêng `analytics.personal`), sự kiện là lịch sử hoạt
                // động trực tuyến của một người — NĐ 356/2025/NĐ-CP Điều 4 khoản 1 xếp vào dữ liệu nhạy cảm.
                DataCategory::Sensitive,
                Keep::Days(config.raw_retention_days),
            )
            .setting(config::RAW_RETENTION_DAYS.name),
            RetentionPolicy::new(
                "analytics.daily_totals",
                "Daily totals of visits per website (no person in them).",
                DataCategory::Basic,
                Keep::Days(config.retention_days),
            )
            .setting(config::RETENTION_DAYS.name),
        ]
    }
}

/// Bên nhận event của module cho một loại sự kiện phía máy chủ.
struct ServerHits {
    service: Arc<AnalyticsService>,
    declared: AnalyticsEvent,
}

#[autoxide_kernel::async_trait]
impl EventHandler for ServerHits {
    async fn handle(&self, delivered: &Delivered) -> Result<(), Error> {
        if !self.service.config.enabled {
            return Ok(());
        }
        let Source::Server { extract, .. } = self.declared.source else {
            return Ok(());
        };
        match extract(delivered)? {
            Some(hit) => {
                self.service
                    .record_server_hit(&self.declared, delivered, hit, crate::service::now())
                    .await
            }
            None => Ok(()),
        }
    }
}
