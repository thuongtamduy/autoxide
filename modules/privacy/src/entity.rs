//! Bảng của module `privacy` (lớp `db` của kernel). Chỉ dùng trong module này. Mọi bảng cấp khách: handle
//! `tenant.db()` tự lọc theo `tenant_id`, `INSERT` dòng của khách khác bị từ chối.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

/// Một mục đích xử lý dữ liệu cá nhân do khách khai (vd "gửi tin khuyến mãi qua email"). Nội dung thông báo cho chủ
/// thể nằm ở [`Notice`], theo phiên bản; `version` là phiên bản đang dùng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "privacy_purpose", scope = tenant)]
pub(crate) struct Purpose {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Khoá máy đọc, duy nhất trong khách (`marketing.email`): module khác hỏi đồng ý theo khoá này.
    pub key: String,
    pub name: String,
    pub description: String,
    /// Phiên bản thông báo hiện hành (từ 1).
    pub version: i32,
    /// Phiên bản thông báo thấp nhất mà một lần đồng ý còn tính: đồng ý cho bản thấp hơn đã bị một thông báo đổi
    /// trọng yếu thay (người đó chưa biết nội dung mới — Luật 91/2025 Điều 9 khoản 2), phải xin lại.
    pub consent_from_version: i32,
    /// Tắt: không nhận đồng ý mới (rút đồng ý vẫn được).
    pub active: bool,
    /// Khách đã đăng phiên bản thông báo hiện hành (bên kiểm soát nêu trong thông báo). Khác `tenant_id`: mục đích
    /// mà bản 0.9 đưa sang từ khách khác khi gộp khách — không nhận đồng ý mới cho tới khi khách này đăng thông báo của chính mình.
    pub controller_id: Uuid,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Căn cứ xử lý của thông báo đang dùng (`legal_bases` trong `rules/vn.json`): `consent` (cần sổ đồng ý) hay một
    /// trường hợp không cần đồng ý (Luật 91/2025/QH15 Điều 19 khoản 1).
    pub legal_basis: String,
}

/// Một phiên bản nội dung thông báo của một mục đích: KHÔNG BAO GIỜ sửa (bằng chứng chủ thể đã đồng ý với nội dung
/// nào — Nghị định 356/2025/NĐ-CP Điều 6 khoản 1, 2).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "privacy_notice", scope = tenant)]
pub(crate) struct Notice {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub purpose_id: Uuid,
    pub version: i32,
    /// Nội dung cho chủ thể đọc: loại dữ liệu, mục đích, bên kiểm soát, quyền của họ (Luật 91/2025 Điều 9 khoản 2).
    pub text: String,
    /// Loại dữ liệu cá nhân xử lý, ngăn bằng dấu phẩy (`email,phone`).
    pub data_kinds: String,
    /// Có dữ liệu cá nhân nhạy cảm: chủ thể phải được báo (Nghị định 356/2025 Điều 6 khoản 4).
    pub sensitive: bool,
    /// Phiên bản này đổi nội dung trọng yếu: từ nó, đồng ý cho các bản trước thôi tính (`Purpose::consent_from_version`).
    pub reconsent: bool,
    pub created_at: Timestamp,
    pub created_by: Option<Uuid>,
    /// Căn cứ xử lý phiên bản này nêu (`Purpose::legal_basis`).
    pub legal_basis: String,
    /// Với căn cứ khác `consent`: thoả thuận, văn bản luật hay lý do cụ thể (bên kiểm soát phải chứng minh được).
    pub basis_detail: Option<String>,
}

/// Một lần đồng ý hay rút đồng ý: sổ chỉ THÊM, không sửa, không xoá (lịch sử là bằng chứng). Ngoại lệ duy nhất: sau khi
/// người đó bị xoá, phần kèm có tên người hay chữ tự do bị bỏ khi hết hạn chứng minh (`consent_proof.rs`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "privacy_consent", scope = tenant)]
pub(crate) struct Consent {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Chủ thể dữ liệu: ID người dùng, hay ID của [`Subject`] với người không có tài khoản (hai loại ID là UUIDv7 sinh
    /// riêng, không trùng nhau). Chỉ giữ ID, không foreign key sang `auth`.
    pub user_id: Uuid,
    pub purpose_id: Uuid,
    /// Phiên bản thông báo chủ thể đã đọc.
    pub notice_version: i32,
    /// `true`: đồng ý; `false`: rút đồng ý.
    pub granted: bool,
    /// Ai trả lời: `subject` (chính chủ thể), `guardian` (cha, mẹ, người giám hộ thay trẻ em), `link` (rút qua link
    /// trong thư — không biết ai bấm, nên rút cả hai).
    pub party: String,
    /// Với `party = guardian`: `parent` hay `guardian`.
    pub guardian_relation: Option<String>,
    /// Với `party = guardian`: tên người đồng ý thay (bằng chứng ai đã đồng ý).
    pub guardian_name: Option<String>,
    /// Kênh: `web`, `app`, `email`, `sms`, `call`, `paper`, `api`, `request`; `voided`: hệ thống vô hiệu đồng ý không do
    /// chủ thể đưa ra (tài khoản bị người khác giữ, `takeover.rs`).
    pub channel: String,
    /// Người ghi: chính chủ thể, hay nhân sự ghi thay (giấy, cuộc gọi).
    pub recorded_by: Option<Uuid>,
    /// Bằng chứng kèm theo (số văn bản, mã cuộc gọi ghi âm…).
    pub evidence: Option<String>,
    pub recorded_at: Timestamp,
    /// Người đó đã bị xoá: `guardian_name` và `evidence` giữ tới lúc này rồi bị bỏ (`consent_proof.rs`). `None`: chưa xoá,
    /// hay không còn gì để bỏ.
    pub proof_until: Option<Timestamp>,
    /// AI agent ghi dòng này: credential loại agent, client OAuth, hay lời gọi qua MCP.
    pub by_agent: bool,
    /// API key hay grant OAuth của agent (`recorded_by` là chủ của nó); `None`: gọi qua MCP bằng phiên đăng nhập.
    pub agent_credential_id: Option<Uuid>,
    /// Yêu cầu duyệt mà lần đồng ý do agent ghi chạy theo (`kernel_approval_requests`); lần rút không cần duyệt.
    pub approval_id: Option<Uuid>,
    /// Người đã duyệt yêu cầu đó.
    pub approved_by: Option<Uuid>,
}

/// Trạng thái đồng ý HIỆN TẠI của một người với một mục đích: bản tóm của sổ [`Consent`], cập nhật cùng transaction,
/// để hỏi "còn đồng ý không" bằng một lần đọc theo index.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "privacy_consent_state", scope = tenant)]
pub(crate) struct ConsentState {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub purpose_id: Uuid,
    /// Câu trả lời gần nhất của CHÍNH chủ thể (rút đồng ý của bất kỳ ai cũng đặt `false`).
    pub granted: bool,
    pub notice_version: i32,
    pub channel: String,
    pub updated_at: Timestamp,
    /// Cha, mẹ hay người giám hộ đang đồng ý thay (trẻ em). Rút đồng ý của bất kỳ ai cũng đặt `false`.
    pub guardian_granted: bool,
    pub guardian_notice_version: Option<i32>,
    pub guardian_updated_at: Option<Timestamp>,
    /// Lần nói "không" gần nhất (từ chối, rút, bấm link rút), của bất kỳ bên nào; lần đồng ý không đổi cột này. Lần đồng ý
    /// agent xin trước mốc này thì không được ghi. `None`: chưa từng, hay trước khi có cột.
    pub refused_at: Option<Timestamp>,
}

/// Một yêu cầu của chủ thể dữ liệu (Luật 91/2025 Điều 4 khoản 1, Nghị định 356/2025 Điều 5).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "privacy_request", scope = tenant)]
pub(crate) struct Request {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Chủ thể dữ liệu.
    pub user_id: Uuid,
    /// Một trong `rules::KINDS`.
    pub kind: String,
    /// `received`, `in_progress`, `completed`, `rejected`, `cancelled`, `lifted` (hạn chế / phản đối đã hoàn tất rồi
    /// được gỡ).
    pub status: String,
    pub details: String,
    /// Mục đích liên quan (rút đồng ý, phản đối, hạn chế).
    pub purpose_id: Option<Uuid>,
    /// Kênh nhận: `self` (chủ thể tự gửi qua API) hay kênh nhân sự ghi (`email`, `paper`…).
    pub channel: String,
    pub submitted_by: Option<Uuid>,
    pub received_at: Timestamp,
    /// Hạn phản hồi đầu tiên.
    pub respond_by: Timestamp,
    /// Hạn thực hiện (đã cộng gia hạn, nếu có).
    pub due_at: Timestamp,
    /// Cần bên xử lý / bên thứ ba cùng làm: hạn dài hơn.
    pub third_parties: bool,
    /// Số ngày đã gia hạn (0: chưa); luật cho gia hạn một lần.
    pub extension_days: i32,
    pub extension_reason: Option<String>,
    pub responded_at: Option<Timestamp>,
    pub assignee_id: Option<Uuid>,
    pub resolution: Option<String>,
    pub closed_at: Option<Timestamp>,
    pub closed_by: Option<Uuid>,
    /// Lúc job nhắc tiếp theo chạy cho yêu cầu này; `None`: không còn gì để nhắc.
    pub remind_at: Option<Timestamp>,
    /// Ngày hiệu lực của bảng thời hạn đã dùng (`rules/vn.json`).
    pub rule_version: String,
    pub updated_at: Timestamp,
    /// Bằng chứng đã thực hiện yêu cầu xoá (JSON): `account_deleted` (event xoá tài khoản, phần các module còn giữ; chỉ có event thì yêu cầu đang chờ module dọn, cả loại hạn chế và phản đối) hay
    /// `confirmed` (nhân sự xác nhận, kèm module còn giữ dữ liệu lúc đóng). `None` với loại khác.
    pub evidence: Option<String>,
    /// Hạn chế / phản đối đã hoàn tất được gỡ (trạng thái `lifted`): lúc nào, ai, vì sao.
    pub lifted_at: Option<Timestamp>,
    pub lifted_by: Option<Uuid>,
    pub lift_reason: Option<String>,
    /// Lúc tài khoản của chủ thể bị xoá (`auth.user_deleted`); có giá trị thì không còn gì để xử lý tiếp (không gỡ hạn
    /// chế, không ghi thêm nội dung tự do).
    pub subject_deleted_at: Option<Timestamp>,
    /// Cha, mẹ hay người giám hộ gửi thay trẻ em (`consent::GUARDIAN_RELATIONS`); `None`: chính chủ thể.
    pub guardian_relation: Option<String>,
    /// Tên người gửi thay; xoá cùng nội dung tự do khi chủ thể bị xoá.
    pub guardian_name: Option<String>,
    /// Đóng `rejected`: căn cứ từ chối (khoá `legal_bases` có loại này trong `refuses`), bắt buộc với xoá, rút đồng ý, hạn chế, phản
    /// đối (Luật 91/2025/QH15 Điều 10 khoản 1, Điều 14 khoản 2).
    pub refusal_basis: Option<String>,
    /// Địa chỉ email báo kết quả yêu cầu cho người không tài khoản hay người gửi thay (đã chuẩn hoá); xoá khi yêu cầu
    /// đóng quá [`crate::request_contact::CONTACT_KEEP_HOURS`] giờ hay khi chủ thể bị xoá. Không bao giờ ra API, event hay log.
    pub contact_email: Option<String>,
    /// Ngôn ngữ thư báo (`vi` / `en`); `None`: mặc định của bên gửi.
    pub contact_locale: Option<String>,
    /// Có giá trị: `contact_email` chưa được người nhận xác nhận — chỉ được gửi thư xác nhận, tới lúc này; quá hạn thì
    /// job dọn xoá địa chỉ. `None` (có `contact_email`): đã xác nhận, hay là địa chỉ của chính chủ thể trong sổ.
    pub contact_confirm_by: Option<Timestamp>,
    /// Lúc `contact_email` được xác nhận (chủ nhân qua thư, hay nhân sự xác nhận thay); `None`: không cần hay chưa xác
    /// nhận.
    pub contact_confirmed_at: Option<Timestamp>,
    /// Nhân sự xác nhận thay chủ nhân; `None`: chủ nhân tự xác nhận (hay chưa xác nhận). Xoá cùng địa chỉ.
    pub contact_confirmed_by: Option<Uuid>,
    /// Vì sao nhân sự xác nhận thay (vd. người giám hộ đến tận nơi, đã đối chiếu giấy tờ). Xoá cùng địa chỉ.
    pub contact_confirm_reason: Option<String>,
    /// Lúc thư xác nhận của yêu cầu này được tính vào hạn mức thư của địa chỉ: giao lại event không đếm lần nữa.
    pub contact_counted_at: Option<Timestamp>,
}

/// Một sự cố vi phạm / lộ lọt dữ liệu cá nhân (Luật 91/2025 Điều 23, Nghị định 356/2025 Điều 28, 29).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "privacy_breach", scope = tenant)]
pub(crate) struct Breach {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub title: String,
    /// Tính chất: thời gian, địa điểm, hành vi, tổ chức / cá nhân liên quan.
    pub description: String,
    /// `low`, `medium`, `high`, `critical`.
    pub severity: String,
    pub data_kinds: String,
    pub sensitive: bool,
    /// Có dữ liệu vị trí hay sinh trắc học: phải báo chủ thể trong hạn (Nghị định 356/2025 Điều 29).
    pub special_data: bool,
    pub subjects_affected: Option<i64>,
    pub records_affected: Option<i64>,
    pub occurred_at: Option<Timestamp>,
    pub detected_at: Timestamp,
    pub consequences: String,
    pub measures: String,
    /// Liên lạc của bộ phận / nhân sự bảo vệ dữ liệu cá nhân.
    pub contact: String,
    /// `open`, `contained`, `closed`.
    pub status: String,
    pub authority_due_at: Timestamp,
    pub authority_notified_at: Option<Timestamp>,
    pub authority_reference: Option<String>,
    /// Hạn báo chủ thể (chỉ khi luật đòi).
    pub subjects_due_at: Option<Timestamp>,
    pub subjects_notified_at: Option<Timestamp>,
    /// `individual` (gửi từng người) hay `public` (thông báo công khai khi không gửi kịp).
    pub subjects_notice_method: Option<String>,
    /// Lúc đã báo từng người: cùng `subjects_notified_at` khi báo từng người ngay; sau đó khi lần đầu là công khai
    /// (Nghị định 356/2025 Điều 29 khoản 3 — còn trống thì chưa đóng được sự cố).
    pub subjects_individually_notified_at: Option<Timestamp>,
    pub remind_at: Option<Timestamp>,
    pub rule_version: String,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub closed_at: Option<Timestamp>,
    /// Số / ký hiệu biên bản xác nhận vi phạm bên kiểm soát lập (Luật 91/2025/QH15 Điều 23 khoản 2).
    pub confirmation_reference: Option<String>,
    /// Lúc lập biên bản đó; thiếu thì chưa đóng được sự cố.
    pub confirmed_at: Option<Timestamp>,
}

/// Một PHIÊN BẢN của một hồ sơ theo luật (sổ hoạt động xử lý, đánh giá tác động xử lý, đánh giá tác động chuyển dữ
/// liệu ra nước ngoài). Các phiên bản của một hồ sơ chung `series_id`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "privacy_dossier", scope = tenant)]
pub(crate) struct Dossier {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// ID của bản 1.
    pub series_id: Uuid,
    pub version: i32,
    /// `processing_activities`, `processing_impact`, `transfer_impact`.
    pub kind: String,
    pub title: String,
    /// `draft`, `final` (đã lập), `submitted` (đã nộp).
    pub status: String,
    /// JSON: khoá trường → chuỗi hay danh sách chuỗi.
    pub content: String,
    /// Ngày hiệu lực của bộ nội dung bắt buộc đã dùng (`rules/vn.json`).
    pub rule_version: String,
    /// Bản mới hơn thay bản này.
    pub superseded_by: Option<Uuid>,
    pub finalized_at: Option<Timestamp>,
    pub submitted_at: Option<Timestamp>,
    pub submission_reference: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Bản đã nộp, chưa có bản mới thay: hạn cập nhật hồ sơ sau một thay đổi core biết (Nghị định 356/2025/NĐ-CP Điều
    /// 20); `None`: chưa có thay đổi nào phải cập nhật.
    pub update_due_at: Option<Timestamp>,
    /// Thay đổi gần nhất đặt hạn đó: `new_purpose` hay `protection_contact`.
    pub update_reason: Option<String>,
    /// Lần nhắc kế tiếp của hạn cập nhật; `None`: không còn gì để nhắc.
    pub remind_at: Option<Timestamp>,
}

/// Hồ sơ pháp nhân của khách cho mục đích bảo vệ dữ liệu cá nhân: MỘT dòng cho mỗi khách (chỉ mục duy nhất theo
/// `tenant_id`). Chỉ các trường Mẫu số 09 / 10 của Nghị định 356/2025/NĐ-CP đòi cho "bên kiểm soát"; chuỗi rỗng là chưa
/// khai.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "privacy_controller", scope = tenant)]
pub(crate) struct Controller {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Tên tổ chức.
    pub name: String,
    /// Mã số doanh nghiệp / mã số thuế.
    pub tax_code: String,
    /// Địa chỉ trụ sở.
    pub address: String,
    /// Người đại diện theo pháp luật.
    pub representative: String,
    /// Chi tiết liên lạc của bên kiểm soát (điện thoại, email).
    pub contact: String,
    /// Bộ phận / nhân sự phụ trách bảo vệ dữ liệu cá nhân (tên, chức danh).
    pub protection_unit: String,
    /// Chi tiết liên lạc của bộ phận / nhân sự đó.
    pub protection_contact: String,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    /// Cũng là phiên bản của dòng (`ETag`).
    pub updated_at: Timestamp,
}

/// Một chủ thể dữ liệu module biết tới ngoài người dùng: người không có tài khoản (email, số điện thoại, bản ghi người
/// của module khác), hay người dùng đã được ghi ngày sinh (`kind = user`). Email / số điện thoại KHÔNG lưu thô: chỉ mã
/// băm có khoá của khách (`lookup_hash`) để tra.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "privacy_subject", scope = tenant)]
pub(crate) struct Subject {
    /// ID của dòng (không đi ra ngoài).
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// ID chủ thể dùng trong sổ đồng ý (`Consent::user_id`) và API: ID người dùng với `kind = user`, UUIDv7 mới với loại
    /// khác. Duy nhất trong khách.
    pub subject_id: Uuid,
    /// `user`, `email`, `phone`, `contact`.
    pub kind: String,
    /// HMAC-SHA256 (hex) của `kind` + giá trị đã chuẩn hoá, khoá dẫn xuất riêng cho khách.
    pub lookup_hash: String,
    /// `kind = contact`: ID bản ghi người của module khác (không phải dữ liệu cá nhân tự thân).
    pub contact_id: Option<Uuid>,
    /// Ngày sinh, khi khách cần biết người đó có là trẻ em không (Luật 91/2025 Điều 24). `None`: chưa ghi — tính như
    /// người thành niên.
    pub birth_date: Option<Date>,
    /// Căn cứ người thành niên này có người đại diện theo pháp luật (vd. số quyết định của Toà án). `Some`: đồng ý và
    /// yêu cầu như trẻ em dưới tuổi tự đồng ý — chỉ người đại diện (Luật 91/2025 Điều 24 khoản 2, 3).
    pub representative_basis: Option<String>,
    /// Đã xoá (`POST /privacy/subjects/{id}/erase`): mã băm và ngày sinh đã bỏ, dòng giữ lại để không ai ghi đồng ý cho ID
    /// này nữa và để biết loại của nó.
    pub erased_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một lần xin lại link yêu cầu bằng email (`POST /privacy/subject-requests/links`). Giữ email thô — thứ duy nhất module
/// này giữ thô — để job tra và module gửi thư đọc qua `api::RequestLinks`; khớp chủ thể hay không, job nhắc hạn xoá sau
/// [`crate::request_links::KEEP_HOURS`] giờ (dòng không khớp ở lại như dòng khớp: thư "không có hồ sơ" cần địa chỉ).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "privacy_request_link", scope = tenant)]
pub(crate) struct RequestLink {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Chủ thể (`Subject::subject_id`) có email này; `None`: chưa tra, hay đã tra mà không khớp (xem `resolved_at`).
    pub subject_id: Option<Uuid>,
    /// Địa chỉ đã chuẩn hoá, người xin gõ.
    pub email: String,
    /// Ngôn ngữ của thư (`vi`, `en`), theo `Accept-Language` lúc xin.
    pub locale: String,
    pub created_at: Timestamp,
    /// Lúc job đã tra địa chỉ (khớp hay không); `None`: chưa tra.
    pub resolved_at: Option<Timestamp>,
}
