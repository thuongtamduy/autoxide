//! The `kernel` module's part for bulk export: settings, service, routes, tools, jobs and retention.

use std::sync::Arc;

use super::clean::{CLEAN_EXPORT_FILES, CleanExports};
use super::run::ExportRunner;
use super::service::{ExportService, RUN_EXPORT, RUN_FILTERED_EXPORT};
use crate::config::{ConfigReader, Invalid, Setting};
use crate::error::Error;
use crate::job::JobRegistration;
use crate::module::StartContext;
use crate::privacy::{DataCategory, Keep, RetentionPolicy};
use crate::time::Duration;

pub(crate) const MAX_ROWS: Setting = Setting::new(
    "AUTOXIDE_EXPORT_MAX_ROWS",
    "Most rows one bulk export writes (1 to 10000000); an export of more fails and keeps no file.",
)
.with_default("100000");

pub(crate) const RETENTION_DAYS: Setting = Setting::new(
    "AUTOXIDE_EXPORT_RETENTION_DAYS",
    "Days a bulk export and its file, which may hold personal data, are kept before they are deleted (1 to 30); at most \
     AUTOXIDE_SYNC_RETENTION_DAYS.",
)
.with_default("7");

/// The limits of bulk export, from the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExportSettings {
    pub max_rows: u64,
    pub retention_days: u32,
    /// How long an ended record share stays known (`AUTOXIDE_SYNC_RETENTION_DAYS`).
    pub shares_known: Duration,
}

impl Default for ExportSettings {
    fn default() -> Self {
        ExportSettings {
            max_rows: 100_000,
            retention_days: 7,
            shares_known: Duration::from_days(30),
        }
    }
}

impl ExportSettings {
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        let max_rows =
            reader.get_with(&MAX_ROWS, |raw| crate::config::parse_in_range(raw, 1u64, 10_000_000));
        let retention_days =
            reader.get_with(&RETENTION_DAYS, |raw| crate::config::parse_in_range(raw, 1u32, 30));
        Ok(ExportSettings {
            max_rows: max_rows?,
            retention_days: retention_days?,
            ..Default::default()
        })
    }

    /// How long a file is kept: never past the moment a revoked share could be forgotten, as the download looks for one
    /// (`reach`).
    pub(crate) fn retention(&self) -> Duration {
        Duration::from_days(i64::from(self.retention_days)).min(self.shares_known)
    }
}

/// Settings, then the service once the kernel module started.
#[derive(Default)]
pub(crate) struct Wiring {
    settings: ExportSettings,
    service: Option<Arc<ExportService>>,
}

impl Wiring {
    pub(crate) fn set(&mut self, settings: ExportSettings) {
        self.settings = settings;
    }

    pub(crate) fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        self.settings.shares_known = context.sync_keep.into();
        self.service = Some(Arc::new(ExportService::new(
            context.exports(),
            context.tenancy(),
            context.outbox()?,
            self.settings,
            context.entitlements(),
            context.recheck(),
            context.translations().clone(),
        )));
        Ok(())
    }

    pub(crate) fn retention_policy(&self) -> RetentionPolicy {
        // `Sensitive`: file chứa cột nào là do module khai, kernel không biết — xếp theo mức cao nhất có thể.
        RetentionPolicy::new(
            "kernel.exports",
            "Bulk export runs and their files, which hold rows of a module as the person exporting could see them, \
             personal data included. Deleted sooner when that person deletes the export or their account is deleted.",
            DataCategory::Sensitive,
            Keep::Days(u32::try_from(self.settings.retention().as_days()).unwrap_or(1)),
        )
        .setting(RETENTION_DAYS.name)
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
        let run = |kind| {
            JobRegistration::new(kind, Arc::new(ExportRunner(service.clone())))
                .timeout(std::time::Duration::from_secs(3600))
        };
        vec![
            run(RUN_EXPORT),
            run(RUN_FILTERED_EXPORT),
            JobRegistration::new(
                CLEAN_EXPORT_FILES,
                Arc::new(CleanExports(service.databases.clone())),
            )
            .timeout(std::time::Duration::from_secs(3600)),
        ]
    }
}
