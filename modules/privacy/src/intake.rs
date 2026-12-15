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
}

/// Loại yêu cầu chỉ làm DỪNG xử lý: nhận cả khi trẻ em tự gửi (hướng an toàn cho chủ thể, như rút đồng ý qua link).
const STOP_KINDS: [&str; 3] = ["withdraw_consent", "restrict", "object"];

/// Trẻ em (theo ngày sinh đã ghi) do người đại diện theo pháp luật thay mặt thực hiện quyền (Luật 91/2025/QH15 Điều 24
/// khoản 2; Bộ luật Dân sự 2015 Điều 136): yêu cầu phải nêu cha, mẹ hay người giám hộ gửi thay — trừ yêu cầu chỉ làm
/// dừng xử lý. Người thành niên (hay chưa ghi ngày sinh) thì không ai gửi thay được bằng tư cách người giám hộ.
pub(crate) fn check_representative(
    requires: Requires,
    kind: &str,
    has_guardian: bool,
    subject_id: Uuid,
) -> Result<(), Error> {
    match (requires, has_guardian) {
        (Requires::Subject, true) => Err(Error::conflict(
            "privacy.not_a_child",
            "Data subject `{id}` is not a child by the birth date recorded: a parent or guardian cannot act for \
             them. Record the birth date first (`PUT /api/v1/privacy/subjects/{id}/birth-date`).",
        )
        .with_param("id", subject_id)),
        (Requires::Guardian | Requires::GuardianAndSubject, false) if !STOP_KINDS.contains(&kind) => {
            Err(Error::conflict(
                "privacy.guardian_required",
                "Data subject `{id}` is a child by the birth date recorded: a parent or guardian makes this request \
                 on their behalf. Send `guardian` with their relation and name.",
            )
            .with_param("id", subject_id))
        }
        _ => Ok(()),
    }
}
