//! Ai gửi một yêu cầu của chủ thể: người ghi trong event, trần yêu cầu mở, và người đại diện của trẻ em.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use uuid::Uuid;

use crate::children::Requires;

/// Ai gửi một yêu cầu: người ghi trong event và cột `submitted_by` (`None`: không đăng nhập — link trong thư).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Submitter {
    pub actor: Actor,
    pub user_id: Option<Uuid>,
    /// Số yêu cầu còn mở tối đa của chủ thể trên cùng kênh (đếm trong transaction); `None`: không giới hạn.
    pub open_cap: Option<i64>,
    /// Chủ thể là người dùng, do chính họ hay nhân sự ghi: hỏi lại tài khoản sau khi ghi (`settle.rs`).
    pub settle: bool,
}

/// Loại yêu cầu chỉ làm DỪNG xử lý: nhận cả khi trẻ em tự gửi (hướng an toàn cho chủ thể, như rút đồng ý qua link).
pub(crate) const STOP_KINDS: [&str; 3] = ["withdraw_consent", "restrict", "object"];

/// Trẻ em (theo ngày sinh đã ghi) và người có người đại diện theo pháp luật đã ghi do người đại diện thay mặt thực hiện
/// quyền (Luật 91/2025/QH15 Điều 24 khoản 2, 3; Bộ luật Dân sự 2015 Điều 136): yêu cầu phải nêu người đại diện gửi thay
/// — trừ yêu cầu chỉ làm dừng xử lý. Người thành niên khác (hay chưa ghi gì) thì không ai gửi thay được bằng tư cách
/// người giám hộ.
pub(crate) fn check_representative(
    requires: Requires,
    kind: &str,
    has_guardian: bool,
    subject_id: Uuid,
) -> Result<(), Error> {
    match (requires, has_guardian) {
        (Requires::Subject, true) => Err(not_a_child(subject_id)),
        (Requires::Guardian | Requires::GuardianAndSubject, false) if !STOP_KINDS.contains(&kind) => {
            Err(Error::conflict(
                "privacy.guardian_required",
                "Data subject `{id}` is a child by the birth date recorded, or has a legal representative recorded: a \
                 parent, guardian or representative makes this request on their behalf. Send `guardian` with their \
                 relation and name.",
            )
            .with_param("id", subject_id))
        }
        _ => Ok(()),
    }
}

/// Người đại diện (cha mẹ, người giám hộ) nêu cho một người không cần người đại diện: không phải trẻ em theo ngày sinh đã
/// ghi và không có người đại diện theo pháp luật đã ghi.
pub(crate) fn not_a_child(subject_id: Uuid) -> Error {
    Error::conflict(
        "privacy.not_a_child",
        "Data subject `{id}` is not a child by the birth date recorded and has no legal representative recorded: a \
         parent or guardian cannot act for them. Record the birth date (`PUT /api/v1/privacy/subjects/{id}/birth-date`) \
         or the legal representative (`PUT /api/v1/privacy/subjects/{id}/representative`) first.",
    )
    .with_param("id", subject_id)
}
