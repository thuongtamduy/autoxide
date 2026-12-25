//! Sổ loại thông báo: module khác khai qua `Notifier::declare` trong `Module::start` của chúng — SAU
//! khi `notifications` đã khởi động — nên sổ dùng chung (`Arc`) và khoá đọc / ghi bên trong.

use std::collections::BTreeMap;
use std::sync::RwLock;

use autoxide_kernel::error::{Error, FieldError};

use crate::api::{Category, Channel, NotificationKind, NotificationTemplate};

/// Loại thông báo của nền tảng gửi tới quản trị viên mọi khách (giao dịch: tắt được). Chỉ job của
/// `POST /platform-notices` gửi; câu chữ là `{title}` / `{body}` tuỳ ý, nên chỉ máy chủ gửi (không gửi tay) và
/// khách không thay mẫu (`crate::custom::locked`).
pub(crate) const PLATFORM_NOTICE: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new("notifications.platform_notice", "{title}", "{body}", "{title}"),
)
.server_only();

/// Job người dùng yêu cầu (bản xuất, thao tác hàng loạt…) đã xong hay hỏng.
pub(crate) const JOB_FINISHED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "notifications.job_finished",
        "{label}: {status}",
        "The background job you asked for ({label}) is {status}. Open the jobs list to see the result or download the file.",
        "{label}: {status}",
    ),
).server_only();

/// Thông báo bảo mật của nền tảng (không tắt được).
pub(crate) const PLATFORM_SECURITY_NOTICE: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.platform_security_notice",
        "{title}",
        "{body}",
        "{title}",
    ),
)
.server_only();

/// Tài khoản khẩn cấp (break-glass, module `auth`) vừa đăng nhập: báo mọi quản trị viên của khách (bảo mật, không tắt
/// được) để kiểm vì sao nó được dùng.
pub(crate) const EMERGENCY_SIGN_IN: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.emergency_sign_in",
        "An emergency account signed in",
        "The emergency (break-glass) account {account} signed in ({method}). Check why it was used; if nobody \
         expected it, lock the account and change its credentials.",
        "Emergency account signed in",
    ),
).server_only();

/// Mật khẩu của tài khoản vừa đổi (module `auth`): mail bảo mật tới chính chủ tài khoản, để người bị chiếm tài khoản
/// biết mà lấy lại. Không mang token hay mật khẩu; chỉ email vì người bị chiếm có thể không còn vào được ứng dụng.
pub(crate) const PASSWORD_CHANGED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.password_changed",
        "Your password was changed",
        "The password of your account {account} was changed on {changed_at} (UTC). If you did this, there is \
         nothing to do. If you did not, reset your password now with \"Forgot password\" on the sign-in page and \
         tell your administrator.",
        "Password changed",
    ),
).server_only();

// Nhắc hạn của module `privacy` (Luật 91/2025/QH15, NĐ 356/2025/NĐ-CP). Nhóm bảo mật: lời nhắc hạn luật định không
// tắt được, không bị giới hạn số tin mỗi giờ (job nhắc có thể ghi nhiều lời nhắc cùng lúc) và không bị giờ yên lặng
// giữ lại; mỗi hạn chỉ nhắc hai lần (trước hạn và khi quá hạn) nên không thành phiền.

/// Một yêu cầu của chủ thể dữ liệu sắp tới hạn luật định.
pub(crate) const PRIVACY_REQUEST_DUE_SOON: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_request_due_soon",
        "A data subject request is due soon",
        "A data subject request must be handled by {due_at} (UTC), the deadline set by the personal data \
         protection law. Answer it, or extend it if the law allows, in the data subject requests (request \
         {request}).",
        "Data subject request due {due_at}",
    ),
).server_only();

/// Một yêu cầu của chủ thể dữ liệu đã quá hạn luật định.
pub(crate) const PRIVACY_REQUEST_OVERDUE: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_request_overdue",
        "A data subject request is overdue",
        "A data subject request passed its legal deadline at {due_at} (UTC) without being handled. Handle it now \
         in the data subject requests (request {request}).",
        "Data subject request overdue",
    ),
).server_only();

/// Chủ thể dữ liệu không có tài khoản xin lại link yêu cầu bằng email (module `privacy`): thư tới đúng địa chỉ người đó
/// gõ, mang link (trang của khách, đã điền token). Nhóm bảo mật: thư mang quyền gửi yêu cầu thay người đó, không tắt được;
/// `privacy` đã giới hạn số thư mỗi địa chỉ mỗi ngày. `{page}` chứa token: chỉ nằm trong tin gửi đi (cột `params`, không
/// trả ra ngoài, xoá theo hạn lưu).
pub(crate) const PRIVACY_REQUEST_LINK: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_request_link",
        "Your link to your personal data requests",
        "You asked for a link to make requests about your personal data (to see, correct or delete it, among \
         others) or to see where your requests stand. Open it before {expires_at} (UTC):\n\n{page}\n\nIf you did \
         not ask for it, ignore this mail: nothing happens without the link. Do not forward it: whoever holds it can \
         make requests in your name.",
        "Personal data request link",
    ),
).server_only();

/// Như [`PRIVACY_REQUEST_LINK`] khi khách chưa đặt trang nhận link (`privacy.link.subject_request`): thư mang token.
pub(crate) const PRIVACY_REQUEST_TOKEN: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_request_token",
        "Your token for your personal data requests",
        "You asked for a way to make requests about your personal data (to see, correct or delete it, among \
         others) or to see where your requests stand. Use this token before {expires_at} (UTC) where the sender \
         asks for it:\n\n{token}\n\nIf you did not ask for it, ignore this mail: nothing happens without the token. \
         Do not forward it: whoever holds it can make requests in your name.",
        "Personal data request token",
    ),
).server_only();

/// Lần xin link yêu cầu bằng email (module `privacy`) mà địa chỉ không khớp chủ thể nào (hay chủ thể vừa bị xoá): thư
/// "địa chỉ này không dùng được để xin link" tới đúng địa chỉ người đó gõ — câu trung tính, không khẳng định bên gửi không
/// giữ dữ liệu gì (khách có thể giữ dữ liệu ở module khác mà sổ chủ thể không có). Gửi để lần xin khớp và không khớp để lại cùng dấu vết (một thư riêng
/// tư, một dấu "đã gửi"): không ai dò được địa chỉ nào có trong sổ. Nhóm bảo mật như thư mang link.
pub(crate) const PRIVACY_REQUEST_NONE: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_request_none",
        "About your personal data request link",
        "This email address was used to ask for a link to make requests about personal data. It cannot be used \
         to get one. If you have an account, sign in to make your requests there; if not, contact the organization \
         that sent this mail. If you did not ask, ignore this mail.",
        "Personal data request link",
    ),
).server_only();

/// Ai đó để lại địa chỉ này cùng một yêu cầu về dữ liệu cá nhân (người giám hộ gửi thay, nhân sự ghi thay — module
/// `privacy`): thư xin người nhận xác nhận địa chỉ, mang link (trang của khách, đã điền token). Chưa xác nhận thì không
/// thư kết quả nào tới đây. Nhóm bảo mật, không tắt được; `privacy` giới hạn số thư mỗi địa chỉ mỗi ngày. Thư chỉ nêu ID
/// yêu cầu, không nội dung, không tên chủ thể.
pub(crate) const PRIVACY_CONTACT_CONFIRM: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_contact_confirm",
        "Confirm your address for a personal data request",
        "This address was left to be told how a request about personal data stands (request {request}). If it is \
         yours and you made or followed that request, confirm it before {expires_at} (UTC):\n\n{page}\n\nUntil \
         then nothing more is sent here. If you know nothing about it, ignore this mail: the address is removed from \
         the request after that date.",
        "Confirm address for a data request",
    ),
).server_only();

/// Như [`PRIVACY_CONTACT_CONFIRM`] khi khách chưa đặt trang xác nhận (`privacy.link.contact_confirmation`): thư mang
/// token.
pub(crate) const PRIVACY_CONTACT_CONFIRM_TOKEN: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_contact_confirm_token",
        "Confirm your address for a personal data request",
        "This address was left to be told how a request about personal data stands (request {request}). If it is \
         yours and you made or followed that request, confirm it before {expires_at} (UTC) with this code, where the \
         sender asks for it:\n\n{token}\n\nUntil then nothing more is sent here. If you know nothing about it, \
         ignore this mail: the address is removed from the request after that date.",
        "Confirm address for a data request",
    ),
).server_only();

/// Một lần báo bắt buộc về vi phạm dữ liệu cá nhân (báo cơ quan trong 72 giờ, báo chủ thể) sắp tới hạn.
pub(crate) const PRIVACY_BREACH_DUE_SOON: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_breach_due_soon",
        "A personal data breach must be reported soon",
        "A notification the law requires for a personal data breach is due by {due_at} (UTC). Send it and record \
         it in the breach register (breach {breach}).",
        "Breach notification due {due_at}",
    ),
).server_only();

/// Một lần báo bắt buộc về vi phạm dữ liệu cá nhân đã quá hạn.
pub(crate) const PRIVACY_BREACH_OVERDUE: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_breach_overdue",
        "A personal data breach notification is overdue",
        "A notification the law requires for a personal data breach passed its deadline at {due_at} (UTC). Send \
         it now and record it in the breach register (breach {breach}).",
        "Breach notification overdue",
    ),
).server_only();

/// Một hồ sơ đánh giá tác động đã nộp phải cập nhật và hạn sắp tới.
pub(crate) const PRIVACY_DOSSIER_DUE_SOON: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_dossier_due_soon",
        "A data protection dossier must be updated soon",
        "A filed personal data impact assessment dossier must be updated and the update filed by {due_at} (UTC), \
         the deadline set by the personal data protection law. Revise it in the dossiers (dossier {dossier}).",
        "Dossier update due {due_at}",
    ),
).server_only();

/// Một hồ sơ đánh giá tác động đã quá hạn cập nhật.
pub(crate) const PRIVACY_DOSSIER_OVERDUE: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_dossier_overdue",
        "A data protection dossier update is overdue",
        "A filed personal data impact assessment dossier passed its update deadline at {due_at} (UTC). Revise it \
         and file the update now in the dossiers (dossier {dossier}).",
        "Dossier update overdue",
    ),
).server_only();

/// Yêu cầu của chủ thể dữ liệu được gia hạn (một lần): luật bắt báo lý do cho người đó. `{request}` là ID để họ đọc lý
/// do ở chính yêu cầu (event không mang chữ tự do).
pub(crate) const PRIVACY_OUTCOME_EXTENDED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_outcome_extended",
        "More time is needed for a data request",
        "A request about personal data (request {request}) needs more time and will be handled by {due_at} \
         (UTC). The reason for the extension is shown with the request: the person it concerns reads it in their \
         personal data requests, or with the link they were sent.",
        "A data request was extended to {due_at}",
    ),
).server_only();

/// Yêu cầu của chủ thể dữ liệu đã làm xong.
pub(crate) const PRIVACY_OUTCOME_COMPLETED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_outcome_completed",
        "A data request was carried out",
        "A request about personal data (request {request}) was carried out on {closed_at} (UTC). The outcome is \
         shown with the request: the person it concerns reads it in their personal data requests, or with the \
         link they were sent.",
        "A data request was carried out",
    ),
).server_only();

/// Yêu cầu của chủ thể dữ liệu bị từ chối: căn cứ từ chối nằm ở chính yêu cầu.
pub(crate) const PRIVACY_OUTCOME_REJECTED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_outcome_rejected",
        "A data request was refused",
        "A request about personal data (request {request}) was refused on {closed_at} (UTC). The grounds for the \
         refusal are shown with the request: the person it concerns reads them in their personal data requests, \
         or with the link they were sent.",
        "A data request was refused",
    ),
).server_only();

/// Nhân sự nền tảng xin vào dữ liệu của khách (module `auth`): báo người duyệt được (bảo mật, không tắt được) để yêu
/// cầu không hết hạn mà không ai thấy.
pub(crate) const SUPPORT_ACCESS_REQUESTED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.support_access_requested",
        "Platform support asks to enter your workspace",
        "{staff} of platform support asks to enter this workspace's data (scope `{scope}`, for {hours} hours). \
         Reason given: \"{reason}\". Ticket: {ticket}. Approve or reject it in the approval requests before \
         {expires_at} (UTC); if nobody decides, the request lapses.",
        "Support asks for access",
    ),
).server_only();

/// Mail tổng hợp các email giao dịch đang gom của một người (cài đặt `digest` của người đó).
pub(crate) const DIGEST: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.digest",
        "{count} new notifications",
        "Here are the notifications you received since the last summary:\n\n{items}",
        "{count} new notifications",
    ),
)
.sample(r#"{"count": "2", "items": "- Order DH001 shipped\n- Invoice INV-7 is ready"}"#)
.server_only();

// Sự cố cần quản trị biết (`crate::incidents`): chỉ mang mã / ID, không địa chỉ email, nội dung hay tên file.

/// Máy chủ tắt một webhook endpoint (module `webhooks`): gửi liên tục hỏng, hay người chịu trách nhiệm mất quyền.
pub(crate) const WEBHOOK_PAUSED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.webhook_paused",
        "A webhook endpoint was turned off",
        "The server turned off the webhook endpoint {endpoint} ({origin}), reason: {reason}. Events are no longer sent to it. Fix the receiving side or its owner, then turn it on again and recover the failed deliveries in the webhook settings.",
        "Webhook endpoint turned off",
    ),
).server_only();

/// Máy quét virus thấy mã độc trong một file (module `files`); file bị cách ly. Bảo mật: không tắt được.
pub(crate) const FILE_INFECTED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.file_infected",
        "Malware found in an uploaded file",
        "The virus scanner found {threat} in an uploaded file (file {file}) and quarantined it: nobody can download it. Check who uploaded it, then delete it in the files list. Other infected files in the same hour are not announced again; look for quarantined files.",
        "Malware found in a file",
    ),
).server_only();

/// Một địa chỉ mail bị đưa vào danh sách chặn (module `mail`) vì dội nhiều lần hay bị báo spam.
pub(crate) const MAIL_SUPPRESSED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.mail_suppressed",
        "A mail address was suppressed",
        "Mail to one of this workspace's addresses is no longer sent, reason: {reason} (record {bounce}). See the mail suppression list; take the address off only once the cause is fixed. Other addresses suppressed in the same hour are not announced again.",
        "Mail address suppressed",
    ),
).server_only();

/// Lượt nhập file người này bấm đã xong (`crate::kernel_events`).
pub(crate) const IMPORT_FINISHED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "notifications.import_finished",
        "Import finished: {importer}",
        "The import you started ({importer}) has finished: {read} rows read, {valid} valid, {failed} with errors, {written} written (a trial run writes nothing). Open it in the imports list to see the errors.",
        "Import finished: {importer}",
    ),
).server_only();

/// Lượt nhập file người này bấm bị hỏng giữa chừng.
pub(crate) const IMPORT_FAILED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "notifications.import_failed",
        "Import failed: {importer}",
        "The import you started ({importer}) failed ({error}) after {written} rows were written. Open it in the imports list, fix the cause, then import again.",
        "Import failed: {importer}",
    ),
).server_only();

/// Bản xuất file người này bấm đã xong, tải được.
pub(crate) const EXPORT_FINISHED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "notifications.export_finished",
        "Export ready: {exporter}",
        "The export you started ({exporter}) is ready with {rows} rows. Download the file from the exports list before it is deleted.",
        "Export ready: {exporter}",
    ),
).server_only();

/// Bản xuất file người này bấm bị hỏng.
pub(crate) const EXPORT_FAILED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "notifications.export_failed",
        "Export failed: {exporter}",
        "The export you started ({exporter}) failed ({error}). Open it in the exports list, then start it again.",
        "Export failed: {exporter}",
    ),
).server_only();

/// Ai đó xin bật tạm một role cần duyệt (`crate::approval_notices`). Bảo mật: yêu cầu hết hạn nếu không ai thấy.
pub(crate) const ROLE_ACTIVATION_REQUESTED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.role_activation_requested",
        "A role waits for your approval",
        "Someone asks to turn on the role \"{role}\" for {minutes} minutes. Approve or reject it in the approval requests (request {request}); if nobody decides, the request lapses. The same person asking for the same role again within the hour is not announced again.",
        "Role approval needed",
    ),
).server_only();

/// Một API key mới chờ duyệt (khách bật `auth.api_keys.require_approval`).
pub(crate) const API_KEY_PENDING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.api_key_pending",
        "An API key waits for your approval",
        "A new API key ({prefix}) does not work until someone approves it. Approve or revoke it in the API keys list. Other keys the same person creates in the same hour are not announced again; look for keys that wait for approval.",
        "API key approval needed",
    ),
).server_only();

/// Một đơn vị mới chờ duyệt.
pub(crate) const UNIT_PENDING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.unit_pending",
        "An organization unit waits for your approval",
        "The new unit \"{unit}\" cannot be used until someone approves it. Approve it in the organization units. Other units created in the same hour are not announced again; look for units that wait for approval.",
        "Unit approval needed",
    ),
).server_only();

/// Một yêu cầu của chủ thể dữ liệu vừa giao cho người này.
pub(crate) const PRIVACY_REQUEST_ASSIGNED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_request_assigned",
        "A data subject request was assigned to you",
        "You are now in charge of a data subject request (request {request}). It must be handled by {due_at} (UTC), the deadline set by the personal data protection law. Open it in the data subject requests.",
        "Data request assigned to you",
    ),
).server_only();

/// Vừa ghi một sự cố dữ liệu cá nhân (`crate::incidents`).
pub(crate) const PRIVACY_BREACH_RECORDED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_breach_recorded",
        "A personal data breach was recorded",
        "A personal data breach was recorded in the breach register (breach {breach}). The notification to the authority that the law requires is due by {due_at} (UTC). Open the breach, check what must be reported and record each notification sent.",
        "Personal data breach recorded",
    ),
).server_only();

/// Các lần gửi tới một webhook endpoint bắt đầu hỏng (module `webhooks`): báo trước khi máy chủ phải tắt nó.
pub(crate) const WEBHOOK_FAILING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.webhook_failing",
        "Deliveries to a webhook endpoint are failing",
        "The webhook endpoint {endpoint} ({origin}) does not accept deliveries. The server keeps trying, and turns the endpoint off if nothing succeeds for days. Check the receiving side and the delivery log in the webhook settings.",
        "Webhook deliveries are failing",
    ),
).server_only();

/// Máy quét virus không kiểm được một file (module `files`).
pub(crate) const FILE_SCAN_FAILED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.file_scan_failed",
        "An uploaded file could not be checked for malware",
        "The virus scanner could not check an uploaded file (file {file}). It cannot be downloaded until a scan clears it. Make sure the scanner works, then scan the file again from the files list. Other files in the same hour are not announced again; look for files whose scan failed.",
        "A file could not be scanned",
    ),
).server_only();

/// Máy chủ SMTP riêng của khách hỏng liên tục (module `mail`). KHÔNG có kênh email: thư đi đúng máy chủ đang hỏng.
pub(crate) const MAIL_SERVER_FAILING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::WebPush, Channel::MobilePush],
    NotificationTemplate::new(
        "notifications.mail_server_failing",
        "Your mail server does not send mail",
        "Mail of this workspace cannot go out through its own SMTP server: {error}. Waiting mail is tried again for a few days, then lost; without a sender address it is lost at once. Check the mail connection in the settings and test it.",
        "Your mail server is failing",
    ),
).server_only();

/// Một tên miền của khách thôi dùng được.
pub(crate) const DOMAIN_FAILED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.domain_failed",
        "A domain of this workspace stopped working",
        "The domain {domain} is not verified: its DNS record is missing or was never found, so requests to it no longer reach this workspace. Restore the DNS record shown in the domain settings, then check the domain again.",
        "Domain {domain} stopped working",
    ),
).server_only();

/// Nhật ký kiểm toán của khách không còn khớp chữ ký (module `audit`). Bảo mật: không tắt được.
pub(crate) const AUDIT_CHAIN_BROKEN: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.audit_chain_broken",
        "The audit log does not verify",
        "The audit log of this workspace no longer matches its signatures: an entry may have been changed or removed outside the application. Run the audit verification to find the first broken entry, keep the log as evidence and investigate before anything else.",
        "The audit log does not verify",
    ),
).server_only();

/// Key của một tài khoản dịch vụ sắp hết hạn (module `auth`): không ai đăng nhập bằng nó nên không ai thấy.
pub(crate) const API_KEY_EXPIRING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.api_key_expiring",
        "An API key of a service account expires soon",
        "The API key \"{name}\" ({prefix}) of a service account stops working at {expires_at} (UTC). The program that uses it stops with it. Create a new key for the service account, switch the program to it, then revoke this one.",
        "An API key expires soon",
    ),
).server_only();

/// Một token SCIM sắp hết hạn (module `auth`).
pub(crate) const SCIM_TOKEN_EXPIRING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.scim_token_expiring",
        "A SCIM token expires soon",
        "The SCIM token \"{name}\" ({prefix}) stops working at {expires_at} (UTC). After that your identity provider can no longer create, change or disable accounts here. Create a new token, enter it at the identity provider, then revoke this one.",
        "A SCIM token expires soon",
    ),
).server_only();

/// Loại tin `privacy` gửi tới địa chỉ thô của người không tài khoản / người giám hộ (kết quả yêu cầu, link yêu cầu, xác
/// nhận địa chỉ): không ghi dòng nhật ký gửi, đi thẳng sang `mail` dạng người nhận riêng tư (`crate::private_mail`).
pub(crate) const PRIVATE_ADDRESS_KINDS: [NotificationKind; 8] = [
    PRIVACY_OUTCOME_EXTENDED,
    PRIVACY_OUTCOME_COMPLETED,
    PRIVACY_OUTCOME_REJECTED,
    PRIVACY_REQUEST_LINK,
    PRIVACY_REQUEST_TOKEN,
    PRIVACY_REQUEST_NONE,
    PRIVACY_CONTACT_CONFIRM,
    PRIVACY_CONTACT_CONFIRM_TOKEN,
];

/// `kind` là một loại trong [`PRIVATE_ADDRESS_KINDS`].
pub(crate) fn is_private_address_kind(kind: &str) -> bool {
    PRIVATE_ADDRESS_KINDS.iter().any(|private| private.key() == kind)
}

/// Mọi loại `notifications` tự khai (`Module::start` khai đúng danh sách này). Mọi loại đều chỉ máy chủ gửi
/// (`server_only`): câu chữ của chúng nói như hệ thống ("mật khẩu của bạn vừa đổi…", lời nền tảng), nên người giữ
/// `notifications.send` gửi tay được thì giả được tin hệ thống kèm link lừa đảo tới bất kỳ ai.
pub(crate) const BUILT_IN: [NotificationKind; 40] = [
    PLATFORM_NOTICE,
    PLATFORM_SECURITY_NOTICE,
    JOB_FINISHED,
    EMERGENCY_SIGN_IN,
    DIGEST,
    PASSWORD_CHANGED,
    PRIVACY_REQUEST_DUE_SOON,
    PRIVACY_REQUEST_OVERDUE,
    PRIVACY_BREACH_DUE_SOON,
    PRIVACY_BREACH_OVERDUE,
    PRIVACY_DOSSIER_DUE_SOON,
    PRIVACY_DOSSIER_OVERDUE,
    PRIVACY_OUTCOME_EXTENDED,
    PRIVACY_OUTCOME_COMPLETED,
    PRIVACY_OUTCOME_REJECTED,
    PRIVACY_REQUEST_LINK,
    PRIVACY_REQUEST_TOKEN,
    PRIVACY_REQUEST_NONE,
    PRIVACY_CONTACT_CONFIRM,
    PRIVACY_CONTACT_CONFIRM_TOKEN,
    SUPPORT_ACCESS_REQUESTED,
    WEBHOOK_PAUSED,
    FILE_INFECTED,
    MAIL_SUPPRESSED,
    IMPORT_FINISHED,
    IMPORT_FAILED,
    EXPORT_FINISHED,
    EXPORT_FAILED,
    ROLE_ACTIVATION_REQUESTED,
    API_KEY_PENDING,
    UNIT_PENDING,
    PRIVACY_REQUEST_ASSIGNED,
    PRIVACY_BREACH_RECORDED,
    WEBHOOK_FAILING,
    FILE_SCAN_FAILED,
    MAIL_SERVER_FAILING,
    DOMAIN_FAILED,
    AUDIT_CHAIN_BROKEN,
    API_KEY_EXPIRING,
    SCIM_TOKEN_EXPIRING,
];

/// Lỗi trường `kind` khi gửi tay một loại chỉ máy chủ gửi.
pub(crate) fn server_only_field() -> FieldError {
    FieldError::new(
        "kind",
        "automatic",
        "is sent by the server itself when the event happens; it cannot be sent by hand",
    )
}

/// Lỗi khi gửi tay (hay gửi lại tin gửi tay) một loại chỉ máy chủ gửi.
pub(crate) fn server_only_refused() -> Error {
    Error::validation(vec![server_only_field()])
}

#[derive(Default)]
pub(crate) struct Kinds(RwLock<BTreeMap<&'static str, NotificationKind>>);

/// `true` khi `key` có dạng `<module>.<loại>` (chữ thường, số, `_`, ngăn bằng `.`).
fn valid_key(key: &str) -> bool {
    key.len() <= 100
        && key.contains('.')
        && key.split('.').all(|part| {
            part.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
}

impl Kinds {
    pub(crate) fn declare(&self, kind: NotificationKind) -> Result<(), Error> {
        let key = kind.key();
        if !valid_key(key) {
            return Err(Error::internal(format!(
                "notification kind `{key}` must be `<module>.<name>` in snake_case"
            )));
        }
        if kind.consent.is_some() && kind.category == Category::Security {
            return Err(Error::internal(format!(
                "notification kind `{key}` is a security kind: it cannot require consent"
            )));
        }
        if kind.channels.is_empty() {
            return Err(Error::internal(format!("notification kind `{key}` has no channel")));
        }
        // Khoá hỏng (luồng khác panic khi đang giữ) vẫn dùng được dữ liệu bên trong.
        let mut kinds = self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        if kinds.contains_key(key) {
            return Err(Error::internal(format!("notification kind `{key}` is declared twice")));
        }
        kinds.insert(key, kind);
        Ok(())
    }

    pub(crate) fn get(&self, key: &str) -> Option<NotificationKind> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(key).copied()
    }

    /// Mọi loại, theo thứ tự khoá.
    pub(crate) fn all(&self) -> Vec<NotificationKind> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).values().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn khai_trung_hay_sai_dang_la_loi() {
        let kinds = Kinds::default();
        kinds.declare(PLATFORM_NOTICE).unwrap();
        assert!(kinds.declare(PLATFORM_NOTICE).is_err());
        let bad = NotificationKind::new(
            Category::Transactional,
            &[Channel::Email],
            NotificationTemplate::new("NoModule", "t", "b", "s"),
        );
        assert!(kinds.declare(bad).is_err());
        assert_eq!(kinds.all().len(), 1);
        assert!(kinds.get("notifications.platform_notice").is_some());
    }
}
