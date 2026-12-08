//! Ngừng bán hay xoá biến thể đặt trước: module orders nghe `catalog.variant_updated` (biến thể đặt trước đang bán bị
//! tắt) và `catalog.variant_deleted` (biến thể đặt trước bị xoá) rồi tự huỷ phần chưa có hàng và hoàn tiền cho người
//! mua đang chờ. Lệnh sửa / xoá biến thể vì thế là lệnh chuyển tiền: cần `catalog.preorders.stop` (hạng `money`) ở nút
//! của sản phẩm, và AI agent không tự làm được. Kiểm trong transaction ghi, trên dòng sản phẩm đã khoá và biến thể đọc
//! lại sau khoá, nên lệnh sửa chen giữa không lách được.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use uuid::Uuid;

use crate::entity::variant::VariantRow;
use crate::errors;
use crate::permissions::PREORDERS_STOP;
use crate::service::at;

/// Lần sửa từ `before` sang `after` có làm orders huỷ và hoàn tiền không: biến thể đặt trước đang bán bị tắt.
pub(crate) fn stops(before: &VariantRow, after: &VariantRow) -> bool {
    before.sale_mode == "preorder" && before.active && !after.active
}

/// Xoá biến thể `row` có làm orders huỷ và hoàn tiền không.
pub(crate) fn deleting_stops(row: &VariantRow) -> bool {
    row.sale_mode == "preorder"
}

/// Người gọi được ngừng bán đặt trước ở nút `org` không.
pub(crate) async fn check(
    transaction: &TenantTx,
    principal: &Principal,
    org: Uuid,
) -> Result<(), Error> {
    if principal.actor_kind() == ActorKind::Agent {
        return Err(errors::agent_cannot_stop_preorder());
    }
    // Chỉ đổi mã lỗi khi thật sự không giữ permission; còn lại (cần xác nhận lại, ngoài phạm vi) trả nguyên lỗi
    // của kernel để client biết phải làm gì.
    match principal.may_attempt(&PREORDERS_STOP) {
        Err(error) if error.code() == "permission_denied" => {
            return Err(errors::preorder_stop_denied());
        }
        other => other?,
    }
    // Luật tự động không bao giờ tự hoàn tiền thay người (`step_up_not_automatable`); phiên tương tác phải vừa xác
    // nhận lại như mọi permission `money`.
    principal.require_fresh(PREORDERS_STOP.as_ref())?;
    principal.require_write_at(transaction, &PREORDERS_STOP, at(org)).await
}
