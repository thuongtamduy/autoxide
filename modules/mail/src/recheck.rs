//! Hỏi lại module gửi ngay trước khi gửi (`Mail::recheck`): thư chờ lâu (hạn mức, máy chủ thư hỏng) có thể không còn đúng
//! — người nhận đã từ chối, đơn đã huỷ.
//!
//! Vì sao hỏi lại mà không cho module "rút thư khỏi hàng": câu trả lời đọc thẳng dữ liệu của module, nên có hiệu lực đúng
//! lúc transaction của module commit, không cần module nhớ và rút từng khoá đang chờ, không thêm bảng, và thư đang chờ ở
//! bước nào (`mail.accept`, chờ hạn mức, chờ thử lại, dead-letter được chạy lại) cũng bị hỏi.
//!
//! Hỏi ai: module nêu ở đầu khoá chống trùng (`<module>.<loại>:<mã>`), theo tên kernel ghi lúc nó đóng góp
//! `dyn MailRecheck` — module khác không trả lời thay được.

use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::mail::{Mail, MailRecheck};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::module::LaterContributions;
use uuid::Uuid;

/// Module trả lời có chừng này cho một thư (một lần đọc theo khoá).
const ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// Module không chạy: thư chờ tối đa chừng này rồi hỏi lại (lúc đầu ngắn hơn, xem [`hold`]).
const HOLD: Duration = Duration::from_secs(3600);

/// Thư được giữ chờ một module không chạy quá chừng này thì thất bại ([`SENDER_ABSENT`]): module bị gỡ hẳn thì địa chỉ và
/// nội dung thư không được nằm lại mãi trong hàng đợi (Luật 91/2025/QH15 Điều 3 khoản 3: lưu vừa đủ thời gian).
const HELD_MAX: Duration = Duration::from_secs(30 * 24 * 3600);

/// Mã lỗi (`failure` của nhật ký thư) khi thư đã chờ [`HELD_MAX`] mà module trả lời vẫn không chạy.
pub(crate) const SENDER_ABSENT: &str = "mail.sender_module_absent";

/// Câu trả lời cho một thư sắp gửi.
pub(crate) enum Answer {
    Wanted,
    Unwanted,
    /// Module không chạy: giữ thư chừng này rồi hỏi lại.
    Hold(Duration),
    /// Module không chạy đã quá [`HELD_MAX`].
    Absent,
}

/// Thư xếp hàng đã `age` mà module trả lời không chạy. Chờ bằng tuổi thư, từ một phút tới [`HOLD`]: lúc triển khai cuốn
/// chiếu, worker bản cũ chưa có module nhận nhầm thì thư chỉ chậm một phút.
fn hold(age: Duration) -> Answer {
    if age > HELD_MAX {
        return Answer::Absent;
    }
    Answer::Hold(age.clamp(Duration::from_secs(60), HOLD))
}

/// Tuổi của job `id` (UUIDv7: 48 bit đầu là mili giây Unix lúc xếp hàng).
fn age_of(id: Uuid) -> Duration {
    let queued = u64::try_from(id.as_u128() >> 80).unwrap_or_default();
    let now = u64::try_from(Timestamp::now().as_unix_millis()).unwrap_or_default();
    Duration::from_millis(now.saturating_sub(queued))
}

#[derive(Clone)]
pub(crate) struct Rechecks(pub(crate) LaterContributions<dyn MailRecheck>);

impl Rechecks {
    /// Lúc bên gửi trao thư: thư cần hỏi lại phải có module trả lời. Thiếu là lỗi lập trình của bên gửi — báo ngay, không để thư
    /// nằm chờ một câu trả lời không bao giờ có.
    pub(crate) fn answerable(&self, mail: &Mail) -> Result<(), Error> {
        match mail.recheck_module()? {
            Some(module) if self.0.of(module)?.is_none() => Err(Error::internal(format!(
                "a mail asks for a recheck (`Mail::recheck`) but module `{module}`, named by its dedupe key, does not \
                 contribute `dyn MailRecheck`"
            ))),
            _ => Ok(()),
        }
    }

    /// Lúc gửi: thư của job `id`, khoá `dedupe_key`, còn được muốn gửi không. Không biết thì không gửi (người nhận có thể đã
    /// từ chối) và không bỏ thư: module không chạy thì giữ, không tốn lần thử; module lỗi hay không trả lời kịp thì thử lại.
    pub(crate) async fn answer(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        dedupe_key: Option<&str>,
    ) -> Result<Answer, Error> {
        let key = dedupe_key.unwrap_or_default();
        let module = key.split_once('.').map_or("", |(module, _)| module);
        let Some(sender) = self.0.of(module)? else {
            tracing::warn!(module, job_id = %id, "mail not sent: the module that says whether it is still wanted is not running");
            return Ok(hold(age_of(id)));
        };
        // Có hạn riêng: một module treo không được giữ chỗ của worker tới hết hạn job (thư của mọi khách chờ theo).
        match tokio::time::timeout(ANSWER_LIMIT, sender.still_wanted(tenant, key)).await {
            Ok(wanted) => Ok(if wanted? { Answer::Wanted } else { Answer::Unwanted }),
            Err(_) => Err(Error::internal(format!(
                "module `{module}` did not say in time whether a mail is still wanted"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn giu_thu_ngan_luc_dau_roi_thoi() {
        let held = |seconds| match hold(Duration::from_secs(seconds)) {
            Answer::Hold(wait) => Some(wait.as_secs()),
            _ => None,
        };
        assert_eq!([held(0), held(600), held(86_400)], [Some(60), Some(600), Some(3600)]);
        assert_eq!(held(30 * 86_400), Some(3600));
        assert_eq!(held(30 * 86_400 + 1), None);
        assert!(age_of(Uuid::now_v7()) < Duration::from_secs(60));
    }
}
