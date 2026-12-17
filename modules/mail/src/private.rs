//! Người nhận riêng tư (`Mail::private_recipient`): thư mà người có quyền đọc nhật ký không được biết gửi tới ai — vd
//! thư kết quả yêu cầu về dữ liệu cá nhân gửi tới địa chỉ thô của người không tài khoản hay người giám hộ (Luật Bảo vệ
//! dữ liệu cá nhân 91/2025/QH15 Điều 3 khoản 2, 3: chỉ xử lý đúng phạm vi mục đích, lưu vừa đủ thời gian). Bên gửi đánh
//! dấu thư lúc gửi; module `mail` không biết thư là gì.
//!
//! - **Nhật ký** (`messages`): dòng không có người nhận (cột `recipient` rỗng, API trả `null`), mã băm tính theo khoá
//!   riêng gồm cả mã thư ([`MessageLog::private_hash`](crate::messages::MessageLog::private_hash)) — `?email=` không
//!   bao giờ khớp, phản hồi dội nêu `Message-ID` vẫn tìm đúng dòng.
//! - **Địa chỉ thô**: không nằm trong payload job (bảng job giữ 7 ngày sau khi xong), mà ở bảng
//!   `mail_private_recipients` theo ID job; xoá khi job xong (gửi, dội, bỏ qua, lỗi vĩnh viễn) hay bỏ cuộc. Lịch dọn
//!   nhật ký hằng ngày xoá dòng sót quá [`KEEP_DAYS`] ngày (lâu hơn thời gian thử lại tối đa của job gửi, ~4,5 ngày);
//!   job chạy sau đó không còn địa chỉ thì thất bại với mã [`FORGOTTEN`], không gửi.
//! - Địa chỉ đang bị chặn: thư bị bỏ mà KHÔNG ghi lúc bỏ / nguồn lên dòng sổ dội (khớp giờ với dòng nhật ký là lộ địa
//!   chỉ). Dội cứng / khiếu nại vẫn vào sổ dội (cần để không gửi lại): giờ của nó trùng giờ đổi trạng thái dòng nhật ký —
//!   rủi ro còn lại, người đọc cần cả `mail.bounces.read`.
//! - Thư riêng tư không có cc / bcc (lỗi kiểm `cc`, `bcc`): header `Cc` sẽ lộ người nhận cho nhau và cho payload job.

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

pub(crate) mod entity {
    //! Bảng `mail_private_recipients` (lớp `db` của kernel).
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "mail_private_recipients", scope = tenant)]
    pub(crate) struct PrivateRecipient {
        /// ID của job gửi thư.
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// Người nhận như bên gửi đưa (`Tên <địa chỉ>` được): header `To` và người nhận SMTP của thư.
        pub address: String,
        pub created_at: Timestamp,
    }
}

use entity::PrivateRecipient as Row;

/// Dòng sót (job kẹt) bị xoá sau chừng này ngày.
pub(crate) const KEEP_DAYS: u32 = 7;

/// Mã lỗi trong nhật ký khi job chạy mà địa chỉ đã bị xoá.
pub(crate) const FORGOTTEN: &str = "mail.recipient_forgotten";

/// Mỗi lô xoá của lịch dọn.
const SWEEP_BATCH: u64 = 500;

/// Giữ địa chỉ `address` cho job `id`, trong `transaction` xếp hàng job (không có job mà thiếu địa chỉ).
pub(crate) async fn keep(
    transaction: &TenantTx,
    tenant: &TenantContext,
    id: Uuid,
    address: &str,
) -> Result<(), Error> {
    let row = Row {
        id,
        tenant_id: TenantKey::new(tenant.id()),
        address: address.to_owned(),
        created_at: Timestamp::now(),
    };
    transaction.insert(row).exec().await?;
    Ok(())
}

/// Địa chỉ của job `id`; `None` khi đã xoá. Đọc `read_latest()`: dẫn tới một lần gửi.
pub(crate) async fn address(tenant: &TenantContext, id: Uuid) -> Result<Option<String>, Error> {
    let row = tenant.db().read_latest().find::<Row>().filter(Row::ID.eq(id)).one().await?;
    Ok(row.map(|row| row.address))
}

/// Xoá địa chỉ của job `id` (job đã xong hay bỏ cuộc). Gọi lại vô hại.
pub(crate) async fn forget(tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction.delete::<Row>().filter(Row::ID.eq(id)).exec().await?;
    transaction.commit().await
}

/// Xoá dòng quá [`KEEP_DAYS`] ngày của mọi khách trên database của `sweep`, theo lô (chạy trong lịch dọn nhật ký).
pub(crate) async fn sweep(sweep: AllTenants<'_>, at: Timestamp) -> Result<u64, Error> {
    let cutoff = at - Duration::from_hours(24 * i64::from(KEEP_DAYS));
    let mut deleted = 0;
    loop {
        // `read_latest`: bản sao đọc trễ thì lô sau trả lại đúng các dòng vừa xoá, vòng lặp không dừng.
        let ids: Vec<(Uuid,)> = sweep
            .read_latest()
            .find::<Row>()
            .filter(Row::CREATED_AT.lt(cutoff))
            .select((Row::ID,))
            .limit(SWEEP_BATCH)
            .all()
            .await?;
        if ids.is_empty() {
            return Ok(deleted);
        }
        let transaction = sweep.begin_write().await?;
        deleted += transaction
            .delete::<Row>()
            .filter(Row::ID.is_in(ids.into_iter().map(|(id,)| id)))
            .exec()
            .await?;
        transaction.commit().await?;
    }
}
