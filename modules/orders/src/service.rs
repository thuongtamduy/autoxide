//! Service layer của `orders`: mọi logic ở đây (và ở các file tính năng `carts.rs`, …); handler
//! REST, tool MCP, job và event đều gọi vào đây.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::i18n::Translations;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::reasons::ReasonCodes;
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_ledger::api::Ledger;
use autoxide_media::api::Media;
use autoxide_organizations::api::OrgDirectory;
use autoxide_shipping::api::AddressBook;
use autoxide_support::api::SupportIntake;

use crate::config::OrdersConfig;
use crate::extensions::Extensions;
use crate::pricing::Sources;

/// Các phần service cần, lấy lúc `start`.
pub(crate) struct Parts {
    pub outbox: Outbox,
    pub sources: Sources,
    pub address_book: Option<Arc<dyn AddressBook>>,
    pub units: Option<Arc<dyn AdministrativeUnits>>,
    pub extensions: Arc<Extensions>,
    pub tenants: TenantDirectory,
    pub ledger: Option<Arc<dyn Ledger>>,
    pub secret: SecretKey,
    pub orgs: Option<Arc<dyn OrgDirectory>>,
    pub reasons: ReasonCodes,
    pub media: Option<Arc<dyn Media>>,
    pub sms: Option<Arc<dyn autoxide_kernel::unstable::sms::SmsSender>>,
    pub sms_codes: autoxide_kernel::unstable::throttle::SmsCodeBudget,
    pub support: Option<Arc<dyn SupportIntake>>,
    pub translations: Translations,
    pub settings: Arc<dyn autoxide_kernel::tenancy::TenantSettings>,
    pub invoices: Option<Arc<dyn autoxide_invoices::api::Invoices>>,
    pub notifier: Option<Arc<dyn autoxide_notifications::api::Notifier>>,
    pub posting: autoxide_kernel::unstable::access::PostingVerification,
    pub text_model: Option<Arc<dyn autoxide_kernel::unstable::ai::TextModel>>,
    pub custom_fields: autoxide_kernel::unstable::custom_fields::CustomFields,
    pub moderation: Option<Arc<dyn autoxide_kernel::unstable::moderation::ModerationPolicy>>,
}

pub(crate) struct OrdersService {
    pub outbox: Outbox,
    pub sources: Sources,
    pub address_book: Option<Arc<dyn AddressBook>>,
    pub units: Option<Arc<dyn AdministrativeUnits>>,
    pub extensions: Arc<Extensions>,
    /// Cửa sang khách khác (chỉ với lý do khai trong manifest): job định kỳ mở khách của từng dòng quét được
    /// (`jobs::CROSS_TENANT`).
    pub tenants: TenantDirectory,
    pub ledger: Option<Arc<dyn Ledger>>,
    pub secret: SecretKey,
    pub orgs: Option<Arc<dyn OrgDirectory>>,
    pub reasons: ReasonCodes,
    pub media: Option<Arc<dyn Media>>,
    /// Gửi mã một lần cho người mua vãng lai (chưa cài bộ gửi SMS: không tra đơn được).
    pub sms: Option<Arc<dyn autoxide_kernel::unstable::sms::SmsSender>>,
    /// Ngân sách mã SMS chung của kernel (theo mạng, trần cả khách), tiêu trước mỗi lần gửi mã.
    pub sms_codes: autoxide_kernel::unstable::throttle::SmsCodeBudget,
    /// Mở phiếu hỗ trợ từ trang đơn (chưa cài `support`: 404).
    pub support: Option<Arc<dyn SupportIntake>>,
    pub translations: Translations,
    /// Cấu hình theo khách (mẫu câu SMS mang mã).
    pub settings: Arc<dyn autoxide_kernel::tenancy::TenantSettings>,
    /// Lập hoá đơn điện tử của đơn (chưa cài `invoices`: không lập).
    pub invoices: Option<Arc<dyn autoxide_invoices::api::Invoices>>,
    /// Thư xác nhận, cập nhật trạng thái (chưa cài `notifications`: không gửi).
    pub notifier: Option<Arc<dyn autoxide_notifications::api::Notifier>>,
    /// Tài khoản đã xác thực để đăng nội dung chưa (NĐ 147/2024) — đánh giá.
    pub posting: autoxide_kernel::unstable::access::PostingVerification,
    /// Bản nháp tóm tắt đánh giá (chưa cài `ai`: không tóm tắt).
    pub text_model: Option<Arc<dyn autoxide_kernel::unstable::ai::TextModel>>,
    /// Ô người mua nhập lúc đặt hàng (trường tự định nghĩa).
    pub custom_fields: autoxide_kernel::unstable::custom_fields::CustomFields,
    /// Quy tắc ẩn đánh giá theo luật (`compliance`, quy tắc `moderation.hide_reasons` có ngày hiệu lực, LG-12);
    /// chưa cài `compliance`: chỉ danh sách lý do của `orders`.
    pub moderation: Option<Arc<dyn autoxide_kernel::unstable::moderation::ModerationPolicy>>,
    pub config: OrdersConfig,
}

impl OrdersService {
    pub(crate) fn new(parts: Parts, config: OrdersConfig) -> Self {
        OrdersService {
            outbox: parts.outbox,
            sources: parts.sources,
            address_book: parts.address_book,
            units: parts.units,
            extensions: parts.extensions,
            tenants: parts.tenants,
            ledger: parts.ledger,
            secret: parts.secret,
            orgs: parts.orgs,
            reasons: parts.reasons,
            media: parts.media,
            sms: parts.sms,
            sms_codes: parts.sms_codes,
            support: parts.support,
            translations: parts.translations,
            settings: parts.settings,
            invoices: parts.invoices,
            notifier: parts.notifier,
            posting: parts.posting,
            moderation: parts.moderation,
            text_model: parts.text_model,
            custom_fields: parts.custom_fields,
            config,
        }
    }
}

/// Bây giờ, cắt tới micro giây: Postgres lưu tới micro giây, SQLite lưu nguyên — cắt trước để hai
/// database trả cùng một giá trị (`ETag` / `If-Match` so `updated_at`).
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Như `autoxide_kernel::unstable::reference::submit_once`, trên handle `tenant.db()`: chạy `work` (mở transaction
/// ghi của nó, tìm bản ghi theo `reference`, tạo nếu chưa có, commit) đúng một lần cho mỗi `reference`. Hai
/// lệnh cùng `reference` chạy song song trên Postgres: bên sau vấp unique index — chạy lại `work` một lần để
/// thấy bản ghi của bên kia. Lỗi tạm (deadlock, SQLite bận) chạy lại như `write_with_retry`.
pub(crate) async fn submit_once<T, F, Work>(
    db: &autoxide_kernel::db::TenantDb<'_>,
    mut work: F,
) -> Result<autoxide_kernel::unstable::reference::Submitted<T>, autoxide_kernel::error::Error>
where
    F: FnMut() -> Work,
    Work: Future<
        Output = Result<
            autoxide_kernel::unstable::reference::Submitted<T>,
            autoxide_kernel::error::Error,
        >,
    >,
{
    let mut raced = false;
    loop {
        match db.write_with_retry(&mut work).await {
            Err(error) if !raced && autoxide_kernel::db::is_unique_violation(&error) => {
                raced = true;
            }
            outcome => return outcome,
        }
    }
}
