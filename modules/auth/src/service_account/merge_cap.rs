//! Gộp khách không đưa khách nhận vượt [`MAX_PER_TENANT`] tài khoản dịch vụ.
//!
//! Gộp chuyển mọi tài khoản của khách bị gộp sang khách nhận (tài khoản dịch vụ đi như mọi tài khoản). Để khách nhận
//! vượt trần thì trần chỉ còn chặn tạo thêm — khách giữ hơn mức máy chủ hứa; bỏ bớt tài khoản lặng lẽ thì mất key và
//! quyền của nó mà không ai biết. Nên kernel hỏi trước (kế hoạch, lúc bắt đầu, cuối bước đóng băng — khách vẫn tạo được
//! tài khoản giữa các lần đó) và `auth` từ chối cả lượt, nói số tài khoản phải xoá bớt.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::tenancy::{RelocationCheck, RelocationContext, RelocationKind};

use super::MAX_PER_TENANT;
use crate::user::entity::{SERVICE, UserRow};

pub(crate) struct MergeCap;

#[autoxide_kernel::async_trait]
impl RelocationCheck for MergeCap {
    fn applies(&self, kind: RelocationKind) -> bool {
        // Tách: khách mới chỉ nhận bản chép của tài khoản khách nguồn, không nhiều hơn khách nguồn đang có.
        kind == RelocationKind::Merge
    }

    async fn refusals(&self, context: &RelocationContext) -> Result<Vec<Error>, Error> {
        if !self.applies(context.kind()) {
            return Ok(Vec::new());
        }
        let source = TenantKey::new(context.source_tenant());
        let snapshot = context.source_snapshot().await?;
        let incoming = snapshot
            .find::<UserRow>()
            .filter(UserRow::TENANT_ID.eq(source))
            .filter(UserRow::KIND.eq(SERVICE.to_owned()))
            .count()
            .await;
        snapshot.finish().await?;
        let incoming = incoming?;
        // Khách bị gộp không mang tài khoản dịch vụ: lượt gộp không làm khách nhận nhiều hơn, kể cả khi nó đã vượt
        // (bản cài cũ) — không chặn. Cùng ID ở cả hai khách thì kernel đã báo xung đột riêng.
        if incoming == 0 {
            return Ok(Vec::new());
        }
        let target = TenantKey::new(context.target_tenant());
        let snapshot = context.target_snapshot().await?;
        let kept = snapshot
            .find::<UserRow>()
            .filter(UserRow::TENANT_ID.eq(target))
            .filter(UserRow::KIND.eq(SERVICE.to_owned()))
            .count()
            .await;
        snapshot.finish().await?;
        let total = u64::try_from(incoming + kept?).unwrap_or(0);
        if total <= MAX_PER_TENANT {
            return Ok(Vec::new());
        }
        Ok(vec![
            Error::conflict(
                "auth.merge_service_account_cap",
                "After the merge the receiving tenant would have {total} service accounts, more than the {max} a \
                 tenant may have. Delete {excess} service accounts of either tenant first (disabled ones count \
                 too), then plan the merge again.",
            )
            .with_param("total", total)
            .with_param("max", MAX_PER_TENANT)
            .with_param("excess", total - MAX_PER_TENANT),
        ])
    }
}
