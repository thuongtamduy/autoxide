//! Module `support`: phiếu hỗ trợ khách hàng (bước 53).
//!
//! Người mua (có tài khoản hay vãng lai) gửi yêu cầu; nhân viên của nút (cửa hàng, gian hàng) nhận,
//! trả lời, theo dõi tới khi xong. Khiếu nại có hạn luật định ở `compliance`, tranh chấp ở
//! `marketplace`: `support` chỉ chuyển phiếu sang đó, không làm lại. Hướng dẫn: `docs/SUPPORT.md`.

mod ai;
pub mod api;
mod autoreply;
mod autoreply_admin;
mod config;
mod cross_tenant;
mod entity;
mod events;
mod extras;
mod facts;
mod guest;
mod hours;
mod http;
mod inbound;
mod intake;
mod messages;
mod migration;
mod notify;
mod permissions;
mod policy;
mod privacy;
mod report;
mod service;
mod sla;
mod status;
mod teams;
mod tickets;
mod tools;

mod relocation;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Event, Subscription};
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, Stability, StartContext};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::antispam::SpamGuard;
use autoxide_kernel::unstable::work::WorkSource;

use crate::config::SupportConfig;
use crate::service::{Parts, SupportService};

/// Module `support`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    SupportModule::default()
}

#[derive(Default)]
struct SupportModule {
    config: Option<SupportConfig>,
}

impl Module for SupportModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "support",
            "Customer support tickets: messages, internal notes, guest access by ticket token, staff \
             scope by organization unit, and hand-over to consumer complaints.",
        )
        // Thử nghiệm (bước 70 P3): API và bảng còn có thể đổi; chỉ chạy khi `AUTOXIDE_MODULES` nêu tên.
        .stability(Stability::Experimental)
        .migrations(migration::all)
        .records(entity::records())
        .permissions(permissions::all())
        .events(events::all())
        .tenant_settings([config::GUEST_LINK])
        .schedules([
            // Mỗi phút: đánh dấu phiếu quá hạn.
            Schedule::new(sla::SLA_CHECK, sla::SLA_CHECK, std::time::Duration::from_secs(60)),
            // Mỗi giờ: đóng phiếu đã xử lý quá số ngày tự đóng (hạn tính theo ngày, một giờ là đủ).
            Schedule::new(sla::AUTO_CLOSE, sla::AUTO_CLOSE, std::time::Duration::from_secs(3600)),
        ])
        .cross_tenant(cross_tenant::ALL)
        .relocation(relocation::relocation())
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(config::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `support` started before it was configured"))?;
        // `notifications`, `media`, `compliance` đăng ký trước nhưng không bắt buộc: thiếu thì
        // không gửi mã / thông báo, không nhận tệp đính kèm, không gộp phiếu theo số đã xác thực.
        let notifier = context.require::<dyn autoxide_notifications::api::Notifier>().ok();
        if let Some(notifier) = &notifier {
            notify::declare(notifier.as_ref())?;
        }
        let parts = Parts {
            outbox: context.kernel()?,
            guard: context.require::<SpamGuard>()?,
            secret: (*context.require::<SecretKey>()?).clone(),
            notifier,
            media: context.require::<dyn autoxide_media::api::Media>().ok(),
            accounts: context.require::<dyn autoxide_compliance::api::AccountVerification>().ok(),
            // Hỏi quyền của người được giao (`principal_of`); không có thì không tự giao cho ai.
            authenticator: context
                .require::<dyn autoxide_kernel::unstable::access::Authenticator>()
                .ok(),
            resources: Some(context.kernel()?),
            complaints: context.require::<dyn autoxide_compliance::api::ComplaintIntake>().ok(),
            ai: context.require::<dyn autoxide_kernel::unstable::ai::TextModel>().ok(),
            facts: facts::FactRegistry::default(),
            jobs: context.kernel()?,
            links: context
                .require::<autoxide_kernel::unstable::tenancy::SiteLinks>()
                .map(|links| (*links).clone())
                .unwrap_or_default(),
            orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
        };
        let service = Arc::new(SupportService::new(parts, config));
        context.contribute::<dyn PersonalData>(service.clone())?;
        context.provide::<dyn api::SupportIntake>(service.clone())?;
        // Email trả lời vào lại phiếu (module nhận thư gọi vào; tắt theo chính sách).
        context.provide::<dyn api::InboundMail>(service.clone())?;
        // Điểm cắm cho module đăng ký sau (`shipping`, `orders`): nguồn câu trả lời từ dữ liệu.
        context.provide::<dyn api::SupportFacts>(Arc::new(service.parts.facts.clone()))?;
        // Bộ trả lời tự động cho chat (bước 61).
        context.provide::<dyn api::AutoResponder>(service.clone())?;
        // Phiếu là một loại đối tượng: vụ việc khiếu nại của `compliance` trỏ tới nó.
        context.resource_type("support.ticket", Arc::new(intake::TicketResolver))?;
        // Hộp việc (bước 51): phiếu đang chờ nhân viên.
        context.contribute::<dyn WorkSource>(Arc::new(sla::Waiting))?;
        // Tài khoản bị xoá: ẩn danh hoá người hỏi, giữ phiếu cho thống kê (`privacy.rs`).
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        // Tin mới: báo người mua / người được giao / người được nhắc tên (`notify.rs`).
        context.subscribe(Subscription::new(
            events::MessageAdded::NAME,
            Arc::new(notify::MessageNotices(service.clone())),
        ))?;
        let tenants: autoxide_kernel::unstable::tenancy::TenantDirectory = context.kernel()?;
        for kind in [sla::SLA_CHECK, sla::AUTO_CLOSE] {
            let sweep = sla::Sweep { service: service.clone(), tenants: tenants.clone(), kind };
            context.job(JobRegistration::new(kind, Arc::new(sweep)))?;
        }
        context.job(JobRegistration::new(
            autoreply::AUTO_REPLY,
            Arc::new(autoreply::Runner(service.clone())),
        ))?;
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service))
    }

    // Chế độ nghỉ (bước 70 P9): module tắt vẫn xuất phiếu của người dùng và ẩn danh hoá khi tài khoản bị
    // xoá — cùng hàm với lúc bật, không cần service (xem `privacy.rs`).
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::DormantPrivacy))?;
        context.on_user_deleted(Arc::new(privacy::DormantPrivacy))
    }
}
