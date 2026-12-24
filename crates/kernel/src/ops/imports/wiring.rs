//! The `kernel` module's part for bulk import: settings, service, routes, tools, jobs, schedule, body limit and
//! retention.

use std::sync::Arc;

use crate::config::{ConfigReader, Invalid, Setting};
use crate::error::Error;
use crate::job::JobRegistration;
use crate::module::StartContext;
use crate::privacy::{DataCategory, Keep, RetentionPolicy};

use super::clean::{CLEAN_IMPORTS, CleanImports};
use super::run::ImportRunner;
use super::service::{ImportService, RUN_IMPORT};

pub(crate) const MAX_BYTES: Setting = Setting::new(
    "AUTOXIDE_IMPORT_MAX_BYTES",
    "Largest file a bulk import accepts, in bytes (1024 to 1073741824). The file is kept in the tenant's database \
     until the import ends.",
)
.with_default("20971520");

pub(crate) const MAX_ROWS: Setting = Setting::new(
    "AUTOXIDE_IMPORT_MAX_ROWS",
    "Most data rows one bulk import reads (1 to 10000000); a larger file fails before any row is written.",
)
.with_default("100000");

pub(crate) const MAX_ERRORS: Setting = Setting::new(
    "AUTOXIDE_IMPORT_MAX_ERRORS",
    "Most row errors kept per bulk import for download (0 to 1000000); rows past it still count as failed.",
)
.with_default("10000");

pub(crate) const RETENTION_DAYS: Setting = Setting::new(
    "AUTOXIDE_IMPORT_RETENTION_DAYS",
    "Days a bulk import and the errors of its rows are kept before a daily job deletes them (1 to 365).",
)
.with_default("30");

/// The limits of bulk import, from the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImportSettings {
    pub max_bytes: usize,
    pub max_rows: u64,
    pub max_errors: u64,
    pub retention_days: u32,
}

impl Default for ImportSettings {
    fn default() -> Self {
        ImportSettings {
            max_bytes: 20 * 1024 * 1024,
            max_rows: 100_000,
            max_errors: 10_000,
            retention_days: 30,
        }
    }
}

impl ImportSettings {
    /// Reads the four settings.
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        let max_bytes = reader.get_with(&MAX_BYTES, |raw| {
            crate::config::parse_in_range(raw, 1024usize, 1024 * 1024 * 1024)
        });
        let max_rows =
            reader.get_with(&MAX_ROWS, |raw| crate::config::parse_in_range(raw, 1u64, 10_000_000));
        let max_errors =
            reader.get_with(&MAX_ERRORS, |raw| crate::config::parse_in_range(raw, 0u64, 1_000_000));
        let retention_days =
            reader.get_with(&RETENTION_DAYS, |raw| crate::config::parse_in_range(raw, 1u32, 365));
        Ok(ImportSettings {
            max_bytes: max_bytes?,
            max_rows: max_rows?,
            max_errors: max_errors?,
            retention_days: retention_days?,
        })
    }
}

/// Settings, then the service once the kernel module started.
#[derive(Default)]
pub(crate) struct Wiring {
    settings: ImportSettings,
    service: Option<Arc<ImportService>>,
}

impl Wiring {
    pub(crate) fn set(&mut self, settings: ImportSettings) {
        self.settings = settings;
    }

    pub(crate) fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = ImportService::new(
            context.imports(),
            context.outbox()?,
            self.settings,
            context.entitlements(),
            // `later`: module `files` (bên cung cấp) đăng ký sau kernel.
            context.later::<dyn super::UploadedFiles>(),
            // Kiểm lại người nhập lúc job chạy; bộ xác thực của module tài khoản (đăng ký sau kernel) lấy muộn.
            context.recheck(),
            context.translations().clone(),
        );
        self.service = Some(Arc::new(service));
        Ok(())
    }

    fn retention(&self) -> crate::time::Duration {
        crate::time::Duration::from_days(i64::from(self.settings.retention_days))
    }

    /// Runs and their row errors (which may quote values of the file) are kept the retention days; the file itself
    /// only until the run ends.
    pub(crate) fn retention_policies(&self) -> Vec<RetentionPolicy> {
        vec![
            RetentionPolicy::new(
                "kernel.imports",
                "Bulk import runs and the errors of their rows, which may quote values of the imported file. The \
                 uploaded file itself is deleted as soon as the run ends.",
                DataCategory::Basic,
                Keep::Days(self.settings.retention_days),
            )
            .setting(RETENTION_DAYS.name),
        ]
    }

    /// The upload route takes files up to `AUTOXIDE_IMPORT_MAX_BYTES`.
    pub(crate) fn upload_routes(&self) -> crate::http::Routes {
        let router = self
            .service
            .clone()
            .map_or_else(utoipa_axum::router::OpenApiRouter::new, super::rest::upload_routes);
        crate::http::Routes::from_router(router).body_limit(self.settings.max_bytes)
    }

    pub(crate) fn routes(&self) -> utoipa_axum::router::OpenApiRouter {
        self.service
            .clone()
            .map_or_else(utoipa_axum::router::OpenApiRouter::new, super::rest::routes)
    }

    pub(crate) fn tools(&self) -> Vec<crate::mcp::Tool> {
        self.service.clone().map_or_else(Vec::new, super::tools::all)
    }

    pub(crate) fn jobs(&self) -> Vec<JobRegistration> {
        let Some(service) = &self.service else { return Vec::new() };
        vec![
            // Lượt lớn chạy lâu: worker gia hạn giữ job trong lúc chạy; chết giữa chừng thì lượt sau đi tiếp từ lô cuối.
            JobRegistration::new(RUN_IMPORT, Arc::new(ImportRunner(service.clone())))
                .timeout(std::time::Duration::from_secs(3600)),
            JobRegistration::new(
                CLEAN_IMPORTS,
                Arc::new(CleanImports { retention: self.retention() }),
            ),
        ]
    }
}
