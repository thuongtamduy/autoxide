// Chia sẻ bằng quyền tạm (role đang kích hoạt) đúng lúc quyền tạm đó kết thúc sớm.
//
// Quyền của người gọi nạp lúc xác thực request; kết thúc sớm có thể commit sau đó, trước khi dòng chia sẻ được ghi:
// `withdraw_temporary` chạy khi chưa có dòng nào để rút, rồi chia sẻ được ghi và sống tới hạn cũ của quyền tạm. Nên lượt
// chia bằng quyền tạm hỏi lại quyền SAU khi lấy cùng khoá với lượt rút: lượt rút commit trước thì lần hỏi thấy quyền đã
// mất; lượt rút tới sau thì chờ khoá và thấy dòng vừa ghi.

use super::Shares;
use crate::access::{AccessPath, Principal};
use crate::error::Error;
use crate::tenancy::TenantContext;

/// The temporary access the shares were being made with ended while they were being made.
fn access_ended() -> Error {
    Error::conflict(
        "kernel.share_access_ended",
        "Your temporary access changed or ended while the record was being shared; nothing was shared. Send the \
         request again to share it with the access you have now.",
    )
}

impl Shares {
    /// Called in the write transaction of a share, before any share row is touched: with temporary access, whether
    /// `principal` still holds what they were let in with. Standing access costs nothing here.
    pub(super) async fn keep_temporary_access(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<(), Error> {
        // Người vào từ khách khác: quyền của họ thuộc lối vào của request, ở khách này không có ai để hỏi và không lượt
        // rút nào của khách này nhắm tới họ.
        if principal.temporary_until().is_none()
            || principal.operator_from().is_some()
            || matches!(principal.access(), AccessPath::Support(_))
        {
            return Ok(());
        }
        // Không module nào công bố bộ xác thực thì cũng không module nào kết thúc quyền tạm.
        let Some(authenticator) = self.recheck.authenticator()? else { return Ok(()) };
        super::forget::lock_shares(transaction, tenant).await?;
        // Hai câu đọc dưới chạy trên pool đọc bản vừa commit, không lấy thêm kết nối ghi trong lúc giữ một cái.
        let latest = tenant.reading_latest();
        let Some(now) = authenticator.principal_of(&latest, principal.user_id()).await? else {
            return Err(access_ended());
        };
        if self.recheck.keeps_reach(&latest, principal, &now).await? {
            Ok(())
        } else {
            Err(access_ended())
        }
    }
}
