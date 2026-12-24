//! Hỏi lại module gửi ngay trước khi gửi (`Mail::recheck`): thư chờ lâu (hạn mức, máy chủ thư hỏng) có thể không còn đúng
//! — người nhận đã từ chối, đơn đã huỷ.
//!
//! Vì sao hỏi lại mà không cho module "rút thư khỏi hàng": câu trả lời đọc thẳng dữ liệu của module, nên có hiệu lực đúng
//! lúc transaction của module commit, không cần module nhớ và rút từng khoá đang chờ, không thêm bảng, và thư đang chờ ở
//! bước nào (`mail.accept`, chờ hạn mức, chờ thử lại, dead-letter được chạy lại) cũng bị hỏi.
//!
//! Hỏi ai: module nêu ở đầu khoá chống trùng (`<module>.<loại>:<mã>`), theo tên kernel ghi lúc nó đóng góp
//! `dyn MailRecheck` — module khác không trả lời thay được.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::mail::{Mail, MailRecheck};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::module::LaterContributions;

#[derive(Clone)]
pub(crate) struct Rechecks(pub(crate) LaterContributions<dyn MailRecheck>);

impl Rechecks {
    /// Lúc xếp hàng: thư cần hỏi lại phải có module trả lời. Thiếu là lỗi lập trình của bên gửi — báo ngay, không để thư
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

    /// Lúc gửi: thư có khoá `dedupe_key` còn được muốn gửi không. Không hỏi được (module đã tắt, lỗi) thì trả lỗi: thư ở
    /// lại hàng và hỏi lại sau — người nhận có thể đã từ chối, nên không bao giờ gửi khi không biết.
    pub(crate) async fn still_wanted(
        &self,
        tenant: &TenantContext,
        dedupe_key: Option<&str>,
    ) -> Result<bool, Error> {
        let key = dedupe_key.unwrap_or_default();
        let module = key.split_once('.').map_or("", |(module, _)| module);
        let sender: Arc<dyn MailRecheck> = self.0.of(module)?.ok_or_else(|| {
            Error::unavailable(
                "mail.recheck_unavailable",
                "This mail is only sent once module `{module}` says it is still wanted, and that module is not running.",
            )
            .with_param("module", module)
        })?;
        sender.still_wanted(tenant, key).await
    }
}
