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
use autoxide_kernel::unstable::job::Deferred;
use autoxide_kernel::unstable::module::LaterContributions;

/// Module trả lời có chừng này cho một thư (một lần đọc theo khoá).
const ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// Module không chạy: thư chờ chừng này rồi hỏi lại.
const ABSENT_RECHECK: Duration = Duration::from_secs(3600);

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

    /// Lúc gửi: thư có khoá `dedupe_key` còn được muốn gửi không. Không biết thì không gửi (người nhận có thể đã từ chối) và
    /// không bỏ thư: module không chạy (đã tắt) thì hoãn, không tốn lần thử; module lỗi hay không trả lời kịp thì thử lại.
    pub(crate) async fn still_wanted(
        &self,
        tenant: &TenantContext,
        dedupe_key: Option<&str>,
    ) -> Result<bool, Error> {
        let key = dedupe_key.unwrap_or_default();
        let module = key.split_once('.').map_or("", |(module, _)| module);
        let Some(sender) = self.0.of(module)? else {
            tracing::warn!(
                module,
                "a mail is held: the module that says whether it is still wanted is not running"
            );
            return Err(Deferred::by(ABSENT_RECHECK).into());
        };
        // Có hạn riêng: một module treo không được giữ chỗ của worker tới hết hạn job (thư của mọi khách chờ theo).
        tokio::time::timeout(ANSWER_LIMIT, sender.still_wanted(tenant, key)).await.map_err(
            |_| {
                Error::internal(format!(
                    "module `{module}` did not say in time whether a mail is still wanted"
                ))
            },
        )?
    }
}
