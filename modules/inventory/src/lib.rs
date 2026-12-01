//! Module `inventory` (bước 42): tồn theo biến thể × kho (nút `warehouse` / `store`), sổ biến động
//! chỉ thêm, giữ chỗ không bao giờ bán quá tồn, chuyển kho, kiểm kê, nhập hàng. `orders` và module
//! khác dùng qua `autoxide_inventory::api`, không đọc bảng `inventory_…`. Hướng dẫn:
//! `docs/INVENTORY.md`; đặc tả: `docs/steps/42-inventory.md`.

mod alerts;
pub mod api;
mod config;
mod contract;
mod counts;
mod delivery;
mod entity;
mod errors;
mod events;
mod fulfil_plan;
mod http;
mod levels;
mod lots;
mod migration;
mod orders_events;
mod partial;
mod permissions;
mod preorders;
mod public;
mod purchasing;
mod receipts;
mod relocation;
mod reservations;
mod service;
mod settings;
mod stock;
mod tools;
mod transfers;
mod verify;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, Module, Stability, StartContext};

use crate::config::InventoryConfig;
use crate::service::{InventoryService, Parts};

/// Module `inventory`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    InventoryModule::default()
}

#[derive(Default)]
struct InventoryModule {
    config: Option<InventoryConfig>,
}

// Hợp đồng module (D-20261126-module-manifest): `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, job, event nghe, lệnh kiểm, trait cho module khác).
impl Module for InventoryModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "inventory",
            "Stock per variant and warehouse with an append-only movement ledger, reservations that \
             never oversell, transfers, stock counts, lots, serials and purchasing.",
        )
        // Thử nghiệm từ bước 71 G1 (D-20261130-module-tiers-1-0): chưa có người dùng thật. Chỉ chạy khi
        // `AUTOXIDE_MODULES` nêu tên.
        .stability(Stability::Experimental)
        // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được
        // bật kèm (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
        .depends_on(["catalog"])
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::level::Model>(),
            RecordInfo::of::<entity::movement::Model>(),
            RecordInfo::of::<entity::adjustment::Model>(),
            RecordInfo::of::<entity::settings::Model>(),
            RecordInfo::of::<entity::source::Model>(),
            RecordInfo::of::<entity::reservation::Model>(),
            RecordInfo::of::<entity::reservation_line::Model>(),
            RecordInfo::of::<entity::fulfilment::Model>(),
            RecordInfo::of::<entity::restock::Model>(),
            RecordInfo::of::<entity::transfer::Model>(),
            RecordInfo::of::<entity::transfer_line::Model>(),
            RecordInfo::of::<entity::count::Model>(),
            RecordInfo::of::<entity::count_line::Model>(),
            RecordInfo::of::<entity::lot::Model>(),
            RecordInfo::of::<entity::serial::Model>(),
            RecordInfo::of::<entity::supplier::Model>(),
            RecordInfo::of::<entity::purchase_order::Model>(),
            RecordInfo::of::<entity::purchase_order_line::Model>(),
            RecordInfo::of::<entity::receipt::Model>(),
            RecordInfo::of::<entity::receipt_line::Model>(),
            RecordInfo::of::<entity::supplier_return::Model>(),
            RecordInfo::of::<entity::supplier_return_line::Model>(),
            RecordInfo::of::<entity::preorder_counter::Model>(),
            RecordInfo::of::<entity::restock_alert::Model>(),
            RecordInfo::of::<entity::line_release::Model>(),
        ])
        .permissions(permissions::all())
        .events(events::all())
        .translation("vi", include_str!("../locales/vi.json"))
        .features(service::features())
        .limits([service::WAREHOUSES_LIMIT])
        .relocation(relocation::relocation())
        .org_settings([lots::EXPIRING_DAYS])
        .reason_lists(levels::reason_lists())
        .tenant_settings([config::RESTOCK_CONFIRM_LINK])
        .schedules(contract::schedules())
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(config::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self.config.clone().unwrap_or_default();
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu đích cho trình biên dịch biết lấy handle nào.
        let databases: autoxide_kernel::tenancy::DatabaseRegistry = context.kernel()?;
        let parts = Parts {
            outbox: context.kernel()?,
            entitlements: context.kernel()?,
            databases: databases.clone(),
            // `catalog` đăng ký trước `inventory` và là bắt buộc: tồn là của biến thể.
            catalog: context.require::<dyn autoxide_catalog::api::Catalog>()?,
            // `organizations` không bắt buộc: thiếu thì không kiểm loại nút kho.
            orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            reasons: context.kernel()?,
            // `ledger` không bắt buộc: thiếu thì phiếu nhập không ghi sổ cái (`not_applicable`).
            ledger: context.require::<dyn autoxide_ledger::api::Ledger>().ok(),
            // `notifications` không bắt buộc: thiếu thì không có báo khi có hàng lại.
            notifier: context.require::<dyn autoxide_notifications::api::Notifier>().ok(),
            guard: context.require::<autoxide_kernel::antispam::SpamGuard>()?,
            links: context
                .require::<autoxide_kernel::tenancy::SiteLinks>()
                .map(|links| (*links).clone())
                .unwrap_or_default(),
        };
        if let Some(notifier) = &parts.notifier {
            alerts::declare(notifier.as_ref())?;
        }
        let service = Arc::new(InventoryService::new(parts, config));
        // Đăng ký báo có hàng gắn tài khoản: vào bản xuất dữ liệu cá nhân (rà soát bảo mật 2026-11).
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(
            alerts::AlertPrivacy,
        ))?;
        let mut subscriptions = contract::subscriptions(&service);
        subscriptions.extend(orders_events::subscriptions(&service));
        subscriptions.extend(alerts::subscriptions(&service));
        // Tài khoản bị xoá: xoá đăng ký báo có hàng gắn tài khoản đó.
        subscriptions.push(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            Arc::new(alerts::AlertPrivacy),
        ));
        for subscription in subscriptions {
            context.subscribe(subscription)?;
        }
        for job in contract::registrations(&service) {
            context.job(job)?;
        }
        context.task(verify::task(service.clone(), databases.clone()))?;
        context.check(verify::check(service.clone(), databases))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        // `Arc<InventoryService>` tự đổi thành `Arc<dyn Inventory>`: module khác chỉ thấy trait.
        context.provide::<dyn api::Inventory>(service)
    }

    // Chế độ "nghỉ" (bước 70 P9): module tắt vẫn xuất / xoá đăng ký báo có hàng gắn tài khoản.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(alerts::AlertPrivacy))?;
        context.on_user_deleted(Arc::new(alerts::AlertPrivacy))
    }
}
