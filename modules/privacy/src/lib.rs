//! Module `privacy`: tuân thủ dữ liệu cá nhân theo luật Việt Nam (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15, Nghị
//! định 356/2025/NĐ-CP). Trung lập nghiệp vụ — mọi sản phẩm dùng được:
//!
//! - **Đồng ý:** khách khai mục đích xử lý (`privacy_purpose`) với nội dung thông báo theo phiên bản
//!   (`privacy_notice`, không sửa); sổ đồng ý / rút đồng ý chỉ thêm dòng (`privacy_consent`); chính chủ tự xem / rút;
//!   module khác hỏi qua `dyn api::Consents`.
//! - **Yêu cầu của chủ thể dữ liệu:** xem, cung cấp, sửa, xoá, hạn chế, phản đối, rút đồng ý, biện pháp bảo vệ — hạn
//!   theo luật (dữ liệu có ngày hiệu lực, `rules/vn.json`), một lần gia hạn, người xử lý, nhắc khi sắp quá hạn.
//! - **Sổ sự cố lộ lọt:** mức độ, hạn báo cơ quan chuyên trách / chủ thể, đã báo lúc nào.
//!
//! Không phụ thuộc module nào: xoá tài khoản nghe qua event `auth.user_deleted` của kernel.

pub mod api;
mod breaches;
mod consent;
mod entity;
mod events;
mod http;
mod migration;
mod permissions;
mod reminders;
mod requests;
mod rules;
mod service;
mod tools;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, PersonalData, RetentionPolicy};

use crate::service::PrivacyService;

/// Module `privacy`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    PrivacyModule
}

struct PrivacyModule;

impl Module for PrivacyModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "privacy",
            "Personal data compliance: processing purposes and consent records, data subject requests with legal \
             deadlines, and a register of personal data breaches.",
        )
        .migrations(migration::all)
        .records([
            autoxide_kernel::db::RecordInfo::of::<entity::Purpose>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Notice>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Consent>(),
            autoxide_kernel::db::RecordInfo::of::<entity::ConsentState>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Request>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Breach>(),
        ])
        .permissions(permissions::all())
        .events(events::all())
        .translation("vi", include_str!("../locales/vi.json"))
        .schedules([reminders::schedule()])
        .cross_tenant([reminders::REMIND_REASON])
        // Sổ sự cố có dữ liệu vị trí / sinh trắc học phải giữ tối thiểu 5 năm sau khi khắc phục xong (Nghị định
        // 356/2025 Điều 29 khoản 1 điểm c): giữ cả khi khách bị xoá hẳn.
        .retained_tables(["privacy_breach"])
        .retention([
            RetentionPolicy::new(
                "privacy.consents",
                "Every consent and withdrawal, with the notice version and channel: the proof the tenant must \
                 keep (Decree 356/2025/ND-CP, Article 6). Kept until the tenant is deleted; holds only the \
                 person's id.",
                DataCategory::Accounting,
                Keep::UntilDeleted,
            ),
            RetentionPolicy::new(
                "privacy.requests",
                "Data subject requests and how they were handled. The free text of a person's requests is \
                 erased when their account is deleted; the dates stay as proof of handling on time.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            ),
        ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let rules = rules::Rules::vietnam()?;
        let service = Arc::new(PrivacyService::new(context.kernel()?, rules, context.kernel()?));
        context.job(autoxide_kernel::job::JobRegistration::new(
            reminders::REMIND,
            Arc::new(reminders::Reminders { service: service.clone(), tenants: context.kernel()? }),
        ))?;
        context.contribute::<dyn PersonalData>(service.clone())?;
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        context.provide::<dyn api::Consents>(service)
    }

    // Chế độ "nghỉ": module có trong chương trình nhưng đang tắt vẫn xuất và xử lý dữ liệu cá nhân của người dùng như
    // khi bật (bản xuất `GET /auth/me/export`, xoá tài khoản).
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        let part = Arc::new(service::DormantPrivacy);
        context.personal_data(part.clone())?;
        context.on_user_deleted(part)
    }
}
