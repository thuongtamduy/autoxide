//! Module `privacy`: tuân thủ dữ liệu cá nhân theo luật Việt Nam (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15, Nghị
//! định 356/2025/NĐ-CP). Trung lập nghiệp vụ — mọi sản phẩm dùng được:
//!
//! - **Đồng ý:** khách khai mục đích xử lý (`privacy_purpose`) với nội dung thông báo theo phiên bản
//!   (`privacy_notice`, không sửa); sổ đồng ý / rút đồng ý chỉ thêm dòng (`privacy_consent`); chính chủ tự xem / rút;
//!   module khác hỏi qua `dyn api::Consents`. Người không có tài khoản (`privacy_subject`: email / số điện thoại chỉ
//!   lưu mã băm có khoá) qua `dyn SubjectConsents` của kernel, rút bằng link có token; trẻ em cần đồng ý của cha mẹ / người
//!   giám hộ theo ngưỡng tuổi có ngày hiệu lực.
//! - **Yêu cầu của chủ thể dữ liệu:** xem, cung cấp, sửa, xoá, hạn chế, phản đối, rút đồng ý, biện pháp bảo vệ — hạn
//!   theo luật (dữ liệu có ngày hiệu lực, `rules/vn.json`), một lần gia hạn, người xử lý, nhắc khi sắp quá hạn.
//! - **Sổ sự cố lộ lọt:** mức độ, hạn báo cơ quan chuyên trách / chủ thể, đã báo lúc nào.
//! - **Hồ sơ theo luật:** sổ hoạt động xử lý, hồ sơ đánh giá tác động xử lý, hồ sơ đánh giá tác động chuyển dữ liệu ra
//!   nước ngoài — nội dung bắt buộc là dữ liệu có ngày hiệu lực (`rules/vn.json`), có phiên bản, trạng thái nháp / đã
//!   lập / đã nộp, xuất JSON; điền sẵn từ dữ liệu core (mục đích, sổ bên xử lý, hạn lưu) và từ hồ sơ pháp nhân của
//!   khách (`privacy_controller`: tên, địa chỉ, mã số, người đại diện, người phụ trách bảo vệ dữ liệu cá nhân).
//!
//! Không phụ thuộc module nào: xoá tài khoản nghe qua event `auth.user_deleted` của kernel.

mod accounts;
pub mod api;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod breaches;
mod children;
mod consent;
mod consent_batch;
mod consent_proof;
mod controller;
mod dossier_prefill;
mod dossier_updates;
mod dossiers;
mod entity;
mod events;
mod export;
mod figures;
mod finishing;
mod forget;
mod gone;
mod held;
mod http;
mod intake;
mod migration;
mod one_side;
mod permissions;
mod purposes;
mod reminders;
mod request_closing;
mod request_contact;
mod request_deadlines;
mod request_links;
mod request_lists;
mod requests;
mod restrictions;
mod rules;
mod service;
mod settle;
mod subject_data;
mod subject_requests;
mod subjects;
mod takeover;
mod tools;
mod withdrawals;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{
    DataCategory, Keep, PersonalData, RetentionPolicy, SubjectConsents,
};
use autoxide_kernel::unstable::content::ContentField;

use crate::service::PrivacyService;

/// Lệnh người vận hành gieo dữ liệu đo vào khách nêu theo tên (chỉ có khi bật feature `bench-seed`; khai luôn để
/// danh sách lý do xuyên khách của module không đổi theo feature).
pub(crate) const BENCH_SEED: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "privacy.bench_seed",
        "The operator's benchmark seed command fills the tenant it names by short name with made-up purposes, notices, consents, subject requests and breaches.",
    );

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
             deadlines, a register of personal data breaches, and the processing register and impact assessment \
             dossiers the law asks for.",
        )
        .migrations(migration::all)
        // Module dùng khi có (`Manifest::optional`) start sau module này, dù đăng ký trước.
        .provides::<dyn SubjectConsents>()
        .records([
            autoxide_kernel::db::RecordInfo::of::<entity::Purpose>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Notice>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Consent>(),
            autoxide_kernel::db::RecordInfo::of::<entity::ConsentState>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Request>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Breach>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Dossier>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Controller>(),
            autoxide_kernel::db::RecordInfo::of::<entity::Subject>(),
            autoxide_kernel::db::RecordInfo::of::<entity::RequestLink>(),
        ])
        .permissions(permissions::all())
        .events(events::all())
        .exporters([export::REQUESTS_EXPORT, export::BREACHES_EXPORT])
        .translation("vi", include_str!("../locales/vi.json"))
        // Không trường nào cho bộ quét nội dung đọc (docs/DECISIONS.md, "MCP bắt buộc, năm thứ làm khi cần").
        .unstable(|unstable| {
            unstable.content(
                [],
                [ContentField::never_the_rest(
                    "Consents, requests of data subjects, incidents and legal files: personal \
                     data kept as evidence.",
                )],
            )
        })
        .schedules([reminders::schedule(), gone::schedule()])
        .tenant_settings([request_links::REQUEST_LINK_PAGE, request_contact::CONTACT_CONFIRM_PAGE])
        .cross_tenant([reminders::REMIND_REASON, BENCH_SEED])
        // Sổ sự cố có dữ liệu vị trí / sinh trắc học phải giữ tối thiểu 5 năm sau khi khắc phục xong (Nghị định
        // 356/2025 Điều 29 khoản 1 điểm c): giữ cả khi khách bị xoá hẳn; job nhắc xoá hồ sơ đã đóng quá hạn đó
        // (`breaches::purge_expired`, hạn lưu `privacy.breaches`).
        // `privacy_controller` cũng không giữ: thông tin pháp nhân của chính khách, không phải hồ sơ luật bắt phải lưu.
        // `privacy_dossier` cố ý KHÔNG giữ: văn bản không nêu thời hạn giữ hồ sơ sau khi thôi xử lý (docs/DECISIONS.md).
        .retained_tables(["privacy_breach"])
        // Tách / gộp khách (bảng của module không theo nút tổ chức — dữ liệu này của cả khách, tức bên kiểm soát):
        // - `privacy_purpose`, `privacy_notice`, `privacy_consent`, `privacy_request`, `privacy_breach`, `privacy_dossier`:
        //   tách thì Ở LẠI
        //   khách nguồn, gộp thì CHUYỂN sang khách nhận, không bao giờ bị bỏ. Mục đích và thông báo KHÔNG chép sang khách
        //   mới: nội dung thông báo nêu tên bên kiểm soát cũ, và đồng ý chỉ có hiệu lực với bên kiểm soát người đó biết
        //   rõ (Luật 91/2025 Điều 9 khoản 2 điểm b) — khách mới tự khai mục đích, tự xin đồng ý. Nhờ vậy hai bên không
        //   bao giờ dùng chung một ID mục đích: gộp lại không lệch phiên bản, không lẫn đồng ý / rút đồng ý của hai bên.
        //   Hai bên cùng khai một `key` thì kế hoạch gộp báo trùng; đổi `key` một bên (`PATCH /privacy/purposes/{id}`)
        //   rồi gộp. Sổ đồng ý, yêu cầu, sự cố là hồ sơ của bên kiểm soát đã nhận: khách nhận kế tục, hạn còn mở vẫn nhắc.
        // - `privacy_controller` (hồ sơ pháp nhân, mỗi khách đúng một dòng): không đi đâu. Gộp thì khách nhận giữ hồ sơ
        //   của chính mình (chuyển sang sẽ đụng chỉ mục duy nhất); tách thì khách mới tự khai pháp nhân của nó.
        // - `privacy_consent_state` (trạng thái đồng ý hiện tại): không đi đâu. Đồng ý cho khách đã gộp không thành đồng
        //   ý cho khách nhận: mặc định "chưa đồng ý" là chặt (im lặng không là đồng ý); lịch sử vẫn đi theo sổ đồng ý.
        // - `privacy_subject` (chủ thể, ngày sinh): như sổ đồng ý — tách thì ở lại, gộp thì chuyển. Người dùng là trẻ em
        //   giữ ngày sinh khi sang khách nhận (tra theo ID người dùng). Email / số điện thoại băm bằng khoá của khách
        //   nguồn nên khách nhận không tra ra: lần tra sau đăng ký chủ thể mới, chưa có đồng ý (đồng ý không theo khi gộp).
        .relocation(
            autoxide_kernel::tenancy::Relocation::new()
                .stay(&[
                    "privacy_purpose",
                    "privacy_notice",
                    "privacy_consent",
                    "privacy_request",
                    "privacy_breach",
                    "privacy_dossier",
                    "privacy_subject",
                ])
                .ephemeral(&[
                    "privacy_consent_state",
                    "privacy_controller",
                    // Email thô của lần xin link (giữ một ngày) và bộ đếm: không theo khi tách / gộp.
                    "privacy_request_link",
                    "privacy_throttle",
                ])
                .ephemeral_jobs(&[request_links::SEND_REQUEST_LINK])
                // Sổ đồng ý, yêu cầu, chủ thể sang khách nhận: việc hỏi lại tài khoản của họ cũng vậy.
                .stay_jobs(&[settle::SETTLE, gone::FORGET_GONE, finishing::FINISH]),
        )
        // Lần xin link: dòng khớp chủ thể có `subject_id`, dòng không khớp thì không — bản xuất dữ liệu khách chụp lúc đó
        // là lộ địa chỉ có trong sổ. Không xuất.
        .unexported_tables(["privacy_request_link"])
        .retention([
            RetentionPolicy::new(
                "privacy.request_links",
                "The email address a person without an account typed to get a new request link, matched or not: \
                 deleted after one day (the mail is sent by then), or when the data subject it matched is erased.",
                DataCategory::Basic,
                Keep::Days(1),
            ),
            RetentionPolicy::new(
                "privacy.consents",
                "Every consent and withdrawal, with the notice version and channel: the proof the tenant must \
                 keep (Decree 356/2025/ND-CP, Article 6). Kept until the tenant is deleted, under the \
                 person's id; what names a parent or guardian or was written by staff goes earlier \
                 (`privacy.consent_proof`).",
                DataCategory::Accounting,
                Keep::UntilDeleted,
            ),
            RetentionPolicy::new(
                "privacy.consent_proof",
                "The name of the parent or guardian who consented and the evidence staff recorded, once the person's \
                 account or subject record is erased: kept this many days to prove the consent in a dispute (Decree \
                 356/2025/ND-CP, Article 6, clause 2), then removed. For a withdrawal they go at the erasure.",
                DataCategory::Basic,
                Keep::Days(rules::consent_proof_days()),
            ),
            RetentionPolicy::new(
                "privacy.breaches",
                "The register of personal data breaches: what happened, the notifications and the report confirming \
                 it. Kept after the tenant is deleted, then deleted this many days after the breach was closed \
                 (Decree 356/2025/ND-CP, Article 29: at least five years after it was remedied for location or \
                 biometric data; every breach is kept the same way).",
                DataCategory::Basic,
                Keep::Days(rules::breach_keep_days()),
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
        let parts = service::KernelParts {
            export: context.kernel()?,
            processors: context.kernel()?,
            retention: context.kernel()?,
            secrets: context.require::<autoxide_kernel::secret::SecretKey>()?,
            jobs: context.kernel()?,
            // Link trong thư theo khách (`privacy.link.subject_request`; kernel kiểm host).
            links: context
                .require::<autoxide_kernel::tenancy::SiteLinks>()
                .map(|links| (*links).clone())
                .unwrap_or_default(),
            accounts: Some(context.later()),
        };
        let service = Arc::new(PrivacyService::new(context.kernel()?, rules, parts));
        context.job(autoxide_kernel::job::JobRegistration::new(
            reminders::REMIND,
            Arc::new(reminders::Reminders { service: service.clone(), tenants: context.kernel()? }),
        ))?;
        // Quyền của chủ thể (rút đồng ý, gửi yêu cầu) dùng được bất cứ lúc nào, kể cả khi khách chỉ đọc: route đánh dấu ở
        // `http::routes`, job và event làm nốt việc đó đánh dấu ở đây.
        let send_link = autoxide_kernel::job::JobRegistration::new(
            request_links::SEND_REQUEST_LINK,
            Arc::new(request_links::RequestLinkSender(service.clone())),
        );
        context.job(send_link.allowed_while_read_only())?;
        let settle = autoxide_kernel::job::JobRegistration::new(
            settle::SETTLE,
            Arc::new(settle::Settler(service.clone())),
        );
        // Dọn dữ liệu của người đã xoá tài khoản: như event xoá, không gói nào của khách giữ lại được.
        context.job(settle.allowed_outside_plan())?;
        let finish = autoxide_kernel::job::JobRegistration::new(
            finishing::FINISH,
            Arc::new(finishing::Finisher(service.clone())),
        );
        context.job(finish.allowed_outside_plan())?;
        let forget_gone = autoxide_kernel::job::JobRegistration::new(
            gone::FORGET_GONE,
            Arc::new(gone::ForgetGone(service.clone())),
        )
        .timeout(gone::TIME_LIMIT);
        context.job(forget_gone.allowed_outside_plan())?;
        context.contribute::<dyn autoxide_kernel::unstable::tenancy::RelocationCheck>(Arc::new(
            gone::BeforeRelocation(service.clone()),
        ))?;
        context.contribute::<dyn PersonalData>(service.clone())?;
        context.contribute::<dyn autoxide_kernel::figures::FigureSource>(Arc::new(
            figures::OpenRequests,
        ))?;
        context.contribute::<dyn autoxide_kernel::figures::FigureSource>(Arc::new(
            figures::OpenBreaches,
        ))?;
        context.export_handler(
            &export::REQUESTS_EXPORT,
            Arc::new(export::RequestsExport(service.clone())),
        )?;
        context.export_handler(
            &export::BREACHES_EXPORT,
            Arc::new(export::BreachesExport(service.clone())),
        )?;
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        // Tài khoản bị khoá vì người lạ có thể đã giữ nó: đồng ý ghi trước đó không phải ý chí của chủ thể
        // (`takeover.rs`).
        context
            .provide::<dyn autoxide_kernel::unstable::accounts::AccountLockOut>(service.clone())?;
        context.routes(http::routes(service.clone(), context.kernel()?))?;
        // Lệnh sinh dữ liệu đo: chỉ có khi bật cargo feature `bench-seed`.
        #[cfg(feature = "bench-seed")]
        context.task(bench_seed::task(
            context.kernel::<autoxide_kernel::tenancy::TenantDirectory>()?,
        ))?;
        context.tools(tools::all(&service))?;
        context.provide::<dyn SubjectConsents>(service.clone())?;
        context.provide::<dyn api::Subjects>(service.clone())?;
        context.provide::<dyn api::RequestLinks>(service.clone())?;
        context.provide::<dyn api::OutcomeRecipients>(service.clone())?;
        context.provide::<dyn api::ContactConfirmations>(service.clone())?;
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
        context.on_user_deleted(part)?;
        // Địa chỉ giữ tạm (thư link, nhận tin về yêu cầu) vẫn bị dọn đúng hạn khi module tắt.
        context.retention_job(autoxide_kernel::job::JobRegistration::new(
            reminders::REMIND,
            Arc::new(reminders::DormantSweep),
        ))
    }
}
