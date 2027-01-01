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
use crate::time::Timestamp;

/// The temporary access the shares were being made with ended while they were being made.
fn access_ended() -> Error {
    Error::conflict(
        "kernel.share_access_ended",
        "Your temporary access changed or ended while the record was being shared; nothing was shared. Send the \
         request again to share it with the access you have now.",
    )
}

impl Shares {
    /// Called in the write transaction of a share, before any share row is touched: when the share must end at the latest,
    /// because `principal` shares with temporary access (`None`: standing access, which costs nothing here). Refused when
    /// they no longer hold what they were let in with.
    pub(super) async fn temporary_access_end(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Option<Timestamp>, Error> {
        // Người vào từ khách khác: quyền của họ thuộc lối vào của request, ở khách này không có ai để hỏi và không lượt
        // rút nào của khách này nhắm tới họ.
        let Some(until) = principal.temporary_until() else { return Ok(None) };
        if principal.operator_from().is_some()
            || matches!(principal.access(), AccessPath::Support(_))
        {
            return Ok(Some(until));
        }
        // Không module nào công bố bộ xác thực thì cũng không module nào kết thúc quyền tạm.
        let Some(authenticator) = self.recheck.authenticator()? else { return Ok(Some(until)) };
        super::forget::lock_shares(transaction, tenant).await?;
        // Hai câu đọc dưới chạy trên pool đọc bản vừa commit, không lấy thêm kết nối ghi trong lúc giữ một cái.
        let latest = tenant.reading_latest();
        let Some(now) = authenticator.principal_of(&latest, principal.user_id()).await? else {
            return Err(access_ended());
        };
        // Chỉ hỏi quyền, không đòi cùng đơn vị: quyền đọc lại có thể mang nút khác (role quản trị kèm một quyền bị cấm chỉ còn
        // grant ở gốc) dù người đó không mất gì.
        if !self.recheck.keeps_permissions(&latest, principal, &now).await? {
            return Err(access_ended());
        }
        // Kết thúc rồi kích hoạt lại cùng role với hạn gần hơn: vẫn đủ quyền, nhưng chia sẻ không được sống quá hạn mới (hết
        // hạn tự nhiên thì không lượt rút nào chạy). Hạn mới xa hơn thì giữ hạn lúc xác thực.
        Ok(Some(now.temporary_until().map_or(until, |renewed| Ord::min(renewed, until))))
    }
}
