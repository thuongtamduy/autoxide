//! Hỏi lại tài khoản sau khi chính người dùng, nhân sự hay link rút ghi gì đó về một người dùng.
//!
//! Tài khoản được hỏi "còn không" (hay được xác thực) TRƯỚC transaction ghi. Nó bị xoá, và phần của module này đã dọn xong
//! (`forget.rs`), đúng giữa lúc hỏi và lúc ghi thì không event nào tới dọn thứ vừa ghi nữa. Vì thế transaction ghi xếp kèm job
//! [`SETTLE`]: job hỏi lại, không còn tài khoản thì dọn như khi event tới. Tài khoản bị xoá sau lần hỏi của job thì event của nó
//! tới sau và dọn như thường.
//!
//! Không hỏi khi người tự ghi có tài khoản ở khách khác ([`account_is_here`]). Module khác ghi thay thì cũng không: nó có thể ghi trước khi transaction tạo tài khoản commit, job chạy lúc đó sẽ dọn nhầm.
//!
//! Là job, không phải một bước sau commit: tiến trình chết hay module tài khoản lỗi thì job chạy lại, còn người gọi đã nhận câu trả
//! lời đúng (đã ghi). Không hỏi trong transaction ghi: module tài khoản đọc bằng kết nối khác, giữ một kết nối ghi mà chờ kết
//! nối nữa thì lúc tải nặng cả hai cùng kẹt.

use std::sync::Arc;

use autoxide_kernel::access::{AccessPath, Principal};
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::service::PrivacyService;

/// Loại job.
pub(crate) const SETTLE: &str = "privacy.settle_account";

/// Chỉ ID: job xong thì kernel bỏ cả nó.
#[derive(Debug, Serialize, Deserialize)]
struct SettleAccount {
    user_id: Uuid,
}

impl Job for SettleAccount {
    const KIND: &'static str = SETTLE;
}

/// Người `principal` tự ghi: tài khoản của họ có nằm ở chính khách này không. Vào từ khách cha (uỷ quyền), hay nhân sự nền tảng vào khách khác,
/// thì tài khoản ở khách kia: hỏi ở đây sẽ thấy "không có" dù người đó còn, nên không hỏi.
pub(crate) fn account_is_here(principal: &Principal) -> bool {
    principal.access() == AccessPath::Direct && principal.operator_from().is_none()
}

impl PrivacyService {
    /// Xếp job hỏi lại tài khoản `user_id` trong `transaction` của lần ghi. App không có module tài khoản thì không có gì để hỏi.
    pub(crate) async fn settle_later(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<(), Error> {
        if self.resources.knows(crate::consent::ACCOUNT) {
            let job = SettleAccount { user_id };
            self.jobs.enqueue(transaction, tenant, &job, EnqueueOptions::default()).await?;
        }
        Ok(())
    }
}

/// Chạy job [`SETTLE`].
pub(crate) struct Settler(pub(crate) Arc<PrivacyService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Settler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let SettleAccount { user_id } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("privacy: a settle job without a tenant"))?;
        if self.0.account_exists(tenant, user_id).await? {
            return Ok(());
        }
        self.0.forget_user(tenant, user_id, None).await?;
        crate::subjects::forget_user(tenant, user_id).await
    }
}
