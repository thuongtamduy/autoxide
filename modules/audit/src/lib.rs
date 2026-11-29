//! Module `audit`: audit log chỉ thêm — ai làm gì, với bản ghi nào, lúc nào, trước và
//! sau ra sao.
//!
//! Không module nào gọi audit trực tiếp: mọi module phát event về thay đổi của mình
//! (`autoxide_kernel::event`), audit đăng ký nhận MỌI event và ghi mỗi event thành
//! một dòng. Thêm module mới không phải sửa audit (D-055). Các dòng nối thành chuỗi băm;
//! `autoxide doctor` báo dòng đầu tiên bị sửa (D-183).

pub mod api;
mod chain;
mod entity;
mod http;
mod migration;
mod recorder;
mod relocation;
mod service;
mod tools;

use std::sync::Arc;

use autoxide_kernel::db::{ControlPlane, RecordInfo, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::navigation::{NavGroup, NavItem, Navigation};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
use autoxide_kernel::resource::RecordHistory;
use autoxide_kernel::tenancy::{DatabaseRegistry, TenantSeed};

use crate::recorder::Recorder;
use crate::service::AuditService;

/// Module `audit`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    AuditModule
}

struct AuditModule;

// Hợp đồng module (D-20261126-module-manifest): khai tĩnh trong `manifest`, đăng ký thứ cần service trong `start`.
impl Module for AuditModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "audit",
            "Append-only audit log: who changed what, on which record, when, before and after.",
        )
        // Module nền: không gói nào tắt được (bước 35, D-323).
        .always_enabled()
        .migrations(migration::all)
        .records([RecordInfo::of::<entity::AuditEntry>(), RecordInfo::of::<entity::ChainHead>()])
        .permissions([http::AUDIT_READ])
        .translation("vi", include_str!("../locales/vi.json"))
        .navigation(
            Navigation::default().group(NavGroup::new("settings", "Settings", "gear", 110)).item(
                NavItem::new("settings.audit", "settings", "Audit log", 40)
                    .permissions(&[crate::http::AUDIT_READ]),
            ),
        )
        // Audit log nối chuỗi băm (D-183) nên không cắt bớt từng dòng theo tuổi: giữ tới khi xoá hẳn
        // khách. Phần dữ liệu cá nhân (`before` / `after` / `details`) bị xoá khi tài khoản bị xoá.
        .retention([RetentionPolicy::new(
            "audit.entries",
            "Who did what and when. The personal details of an entry (before / after values) are \
             erased when the account they describe is deleted; the entry itself stays until the \
             tenant is deleted.",
            DataCategory::Security,
            Keep::UntilDeleted,
        )])
        // Tách / gộp khách (bước 38): ghi lại dòng vào chuỗi băm của khách nhận, nguồn giữ nguyên.
        .relocation(relocation::relocation())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = Arc::new(
            AuditService::new(context.kernel()?)
                .with_events(context.events().clone(), context.translations().clone()),
        );
        // Lịch sử theo bản ghi cho dòng hoạt động của kernel (bước 51 P13).
        context.provide::<dyn RecordHistory>(service.clone())?;
        // Gieo đầu chuỗi băm trống cho khách mới (bước 33, D-276).
        context.contribute::<dyn TenantSeed>(Arc::new(HeadSeed))?;
        let databases: DatabaseRegistry = context.kernel()?;
        let control: ControlPlane = context.kernel()?;
        context.check(
            autoxide_kernel::doctor::Check::new(
                "chain",
                "No audit log entry was changed, removed or inserted after it was written \
                 (hash chain, D-183).",
                Arc::new(chain::ChainProbe { databases, control }),
            )
            // Đọc cả audit log: lâu hơn bước kiểm thường.
            .with_timeout(chain::VERIFY_TIMEOUT),
        )?;
        context.subscribe(Subscription::new(Subscription::ALL, Arc::new(Recorder)))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))
    }
}

/// Gieo đầu chuỗi băm trống cho khách mới (bước 33, D-276).
struct HeadSeed;

#[autoxide_kernel::async_trait]
impl TenantSeed for HeadSeed {
    async fn seed(&self, tenant: &autoxide_kernel::tenancy::TenantContext) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        chain::seed_head(&transaction, TenantKey::new(tenant.id())).await?;
        transaction.commit().await
    }
}
