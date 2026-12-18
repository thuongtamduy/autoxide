//! Người nhận riêng tư (`Mail::private_recipient`): thư mà người có quyền đọc nhật ký hay sổ dội không được biết gửi
//! tới ai — vd thư kết quả yêu cầu về dữ liệu cá nhân gửi tới địa chỉ thô của người không tài khoản hay người giám hộ
//! (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 Điều 3 khoản 2, 3: chỉ xử lý đúng phạm vi mục đích, lưu vừa đủ thời gian).
//! Bên gửi đánh dấu thư lúc gửi; module `mail` không biết thư là gì.
//!
//! - **Nhật ký** (`messages`): dòng không có người nhận (cột `recipient` rỗng, API trả `null`), mã băm tính theo khoá
//!   riêng gồm cả mã thư ([`MessageLog::private_hash`](crate::messages::MessageLog::private_hash)) — `?email=` không
//!   bao giờ khớp, phản hồi dội nêu `Message-ID` vẫn tìm đúng dòng.
//! - **Nội dung thư** (người nhận, tiêu đề, thân, header): không nằm trong payload job (bảng job giữ 7 ngày sau khi
//!   xong; payload chỉ còn cờ `private`), mà ở bảng `mail_private_recipients` theo ID job; xoá khi job xong (gửi, dội,
//!   bỏ qua, lỗi vĩnh viễn) hay bỏ cuộc. Lịch dọn nhật ký hằng ngày xoá dòng mà thư không còn chờ gửi (dòng nhật ký đã
//!   qua `queued` / `waiting`: job xong mà lần xoá lỗi), và dòng mà nhật ký đã dọn mất (theo
//!   `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS`, dòng chờ cũng vậy) quá [`ORPHAN_DAYS`] ngày từ lúc xếp hàng: thư chờ hạn
//!   mức được giữ tới hạn nhật ký + 7 ngày. Job chạy khi dòng đã bị xoá thì thất bại với mã [`FORGOTTEN`], không gửi.
//! - **Dấu chặn** (`mail_private_blocks`): dội cứng / khiếu nại của thư riêng tư (lúc gửi, hay phản hồi nêu
//!   `Message-ID`) KHÔNG vào sổ dội (giờ ghi trên sổ trùng giờ dòng nhật ký đổi trạng thái là lộ địa chỉ của dòng đó),
//!   mà thành dấu chặn chỉ có ID là HMAC của địa chỉ
//!   ([`MessageLog::private_block`](crate::messages::MessageLog::private_block)) — không API nào liệt kê, không đảo
//!   ra địa chỉ. Thư riêng tư sau tới địa chỉ đó bị bỏ; thư thường không bị ảnh hưởng (bỏ thư thường là lộ "địa chỉ này
//!   từng nhận thư riêng tư"). Do dội cứng: hết sau `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS`; do khiếu nại: giữ tới khi
//!   gỡ. Gỡ chặn / xoá dòng sổ dội của địa chỉ (quản trị chặn tay rồi gỡ được, khi chủ địa chỉ yêu cầu) gỡ cả dấu chặn.
//!   Phản hồi KHÔNG nêu `Message-ID` thì không biết nói về thư nào: vào sổ dội như thường (bộ nối nên gửi kèm
//!   `Message-ID`; dòng nhật ký riêng tư không đổi trạng thái theo nó).
//! - **Bị bỏ:** lúc xếp hàng, thư riêng tư tới địa chỉ đang chặn (sổ dội hay dấu chặn) bị bỏ mà không có dòng nhật ký
//!   và không ghi gì lên sổ dội — dòng `skipped` không người nhận nói "người nhận nằm trong sổ chặn", mà sổ chặn đọc
//!   được. Lúc gửi, thư riêng tư chỉ xét dấu chặn riêng: xét sổ dội công khai thì người giữ `mail.bounces.manage` chặn
//!   tay một địa chỉ rồi xem thư đang chờ có thành `skipped` không là dò ra người nhận.
//! - Thư riêng tư không có cc / bcc (lỗi kiểm `cc`, `bcc`): header `Cc` sẽ lộ người nhận cho nhau.
//! - Tách khách: job không đi theo (kernel chỉ chờ job tới hạn chạy xong), bảng này cũng ở lại khách nguồn — job chạy
//!   tiếp ở đó, đủ địa chỉ. Gộp khách: kernel đưa mọi job chưa xong của khách bị gộp vào dead-letter, như mọi thư.

use std::collections::HashSet;

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::messages::Status;
use crate::messages::entity::MailMessage;
use crate::service::SendMail;

pub(crate) mod entity {
    //! Bảng `mail_private_recipients`, `mail_private_blocks` (lớp `db` của kernel).
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "mail_private_recipients", scope = tenant)]
    pub(crate) struct PrivateRecipient {
        /// ID của job gửi thư (cũng là ID dòng nhật ký).
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// Cả thư (JSON của `SendMail`, có người nhận): payload job chỉ còn cờ `private`.
        pub mail: String,
        pub created_at: Timestamp,
    }

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "mail_private_blocks", scope = tenant)]
    pub(crate) struct PrivateBlock {
        /// HMAC của địa chỉ (`MessageLog::private_block`), không phải UUIDv7: ID không mang giờ.
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// Có lần khiếu nại (lời từ chối nhận thư của chủ địa chỉ): giữ tới khi gỡ, không hết hạn.
        pub complaint: bool,
        /// Lần dội / khiếu nại cuối: hạn giữ (dấu chặn do dội cứng) tính từ đây. Không API nào đọc.
        pub created_at: Timestamp,
    }
}

use entity::{PrivateBlock as Block, PrivateRecipient as Row};

/// Dòng mà nhật ký đã dọn mất (không còn biết thư chờ hay xong) bị xoá sau chừng này ngày kể từ lúc xếp hàng: hơn thời
/// gian thử lại tối đa của job gửi (~4,5 ngày).
pub(crate) const ORPHAN_DAYS: u32 = 7;

/// Mã lỗi trong nhật ký khi job chạy mà thư đã bị xoá.
pub(crate) const FORGOTTEN: &str = "mail.recipient_forgotten";

/// Mỗi lô của lịch dọn.
const SWEEP_BATCH: u64 = 500;

/// Giữ cả thư `mail` (có người nhận) cho job `id`, trong `transaction` xếp hàng job (không có job mà thiếu thư).
pub(crate) async fn keep(
    transaction: &TenantTx,
    tenant: &TenantContext,
    id: Uuid,
    mail: &SendMail,
) -> Result<(), Error> {
    let row = Row {
        id,
        tenant_id: TenantKey::new(tenant.id()),
        mail: serde_json::to_string(mail).map_err(Error::internal)?,
        created_at: Timestamp::now(),
    };
    transaction.insert(row).exec().await?;
    Ok(())
}

/// Thư của job `id`; `None` khi đã xoá. Đọc `read_latest()`: dẫn tới một lần gửi.
pub(crate) async fn mail(tenant: &TenantContext, id: Uuid) -> Result<Option<SendMail>, Error> {
    let row = tenant.db().read_latest().find::<Row>().filter(Row::ID.eq(id)).one().await?;
    row.map(|row| serde_json::from_str(&row.mail).map_err(Error::internal)).transpose()
}

/// Xoá thư của job `id` (job đã xong hay bỏ cuộc). Gọi lại vô hại.
pub(crate) async fn forget(tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction.delete::<Row>().filter(Row::ID.eq(id)).exec().await?;
    transaction.commit().await
}

/// Đặt (hay làm mới) dấu chặn `block` ([`MessageLog::private_block`](crate::messages::MessageLog::private_block)),
/// trong `transaction` của lần dội / khiếu nại (`complaint`: dấu chặn không hết hạn).
pub(crate) async fn block(
    transaction: &TenantTx,
    tenant: &TenantContext,
    block: Uuid,
    complaint: bool,
) -> Result<(), Error> {
    let at = Timestamp::now();
    let row =
        Block { id: block, tenant_id: TenantKey::new(tenant.id()), complaint, created_at: at };
    // Hai lần dội cùng lúc: chỗ chèn không đụng nhau, bên sau chỉ làm mới giờ (và đánh dấu khiếu nại, không bỏ dấu).
    let inserted =
        transaction.insert(row).on_conflict_do_nothing([Block::ID.key()]).exec().await? > 0;
    if !inserted {
        let mut update =
            transaction.update::<Block>().set(Block::CREATED_AT, at).filter(Block::ID.eq(block));
        if complaint {
            update = update.set(Block::COMPLAINT, true);
        }
        update.exec().await?;
    }
    metrics::counter!("mail_private_blocks_total").increment(1);
    Ok(())
}

/// Có dấu chặn `block` ở khách `tenant`. Đọc `read_latest()`: quyết định gửi hay bỏ thư.
pub(crate) async fn blocked(tenant: &TenantContext, block: Uuid) -> Result<bool, Error> {
    tenant.db().read_latest().find::<Block>().filter(Block::ID.eq(block)).exists().await
}

/// Gỡ dấu chặn `block` (quản trị gỡ / xoá dòng sổ dội của cùng địa chỉ), trong `transaction`.
pub(crate) async fn unblock(transaction: &TenantTx, block: Uuid) -> Result<(), Error> {
    transaction.delete::<Block>().filter(Block::ID.eq(block)).exec().await?;
    Ok(())
}

/// Lịch dọn của mọi khách trên database của `sweep`: thư không còn chờ gửi (hay nhật ký đã dọn mất quá
/// [`ORPHAN_DAYS`] ngày), dấu chặn do dội cứng quá `block_days` ngày. Trả số dòng đã xoá.
pub(crate) async fn sweep(
    sweep: AllTenants<'_>,
    at: Timestamp,
    block_days: u32,
) -> Result<u64, Error> {
    let orphan_cutoff = at - Duration::from_hours(24 * i64::from(ORPHAN_DAYS));
    let pending: Vec<String> =
        [Status::Queued, Status::Waiting].map(|s| s.as_str().to_owned()).into();
    let mut deleted = 0;
    let mut after: Option<Uuid> = None;
    loop {
        // Duyệt theo khoá chính (lô sau bắt đầu sau ID cuối lô trước): dòng còn giữ không làm vòng lặp quay mãi.
        // `read_latest`: quyết định xoá dựa trên trạng thái vừa ghi của thư.
        let read = sweep.read_latest();
        let mut page = read.find::<Row>();
        if let Some(after) = after {
            page = page.filter(Row::ID.gt(after));
        }
        let rows: Vec<(Uuid, Timestamp)> = page
            .order_asc(Row::ID)
            .select((Row::ID, Row::CREATED_AT))
            .limit(SWEEP_BATCH)
            .all()
            .await?;
        let Some((last, _)) = rows.last() else { break };
        after = Some(*last);
        let ids: Vec<Uuid> = rows.iter().map(|(id, _)| *id).collect();
        let logged: Vec<(Uuid, String)> = sweep
            .read_latest()
            .find::<MailMessage>()
            .filter(MailMessage::ID.is_in(ids))
            .select((MailMessage::ID, MailMessage::STATUS))
            .all()
            .await?;
        let waiting: HashSet<Uuid> = logged
            .iter()
            .filter(|(_, status)| pending.contains(status))
            .map(|(id, _)| *id)
            .collect();
        let known: HashSet<Uuid> = logged.iter().map(|(id, _)| *id).collect();
        let gone: Vec<Uuid> = rows
            .iter()
            .filter(|(id, created_at)| {
                !waiting.contains(id) && (known.contains(id) || *created_at < orphan_cutoff)
            })
            .map(|(id, _)| *id)
            .collect();
        if !gone.is_empty() {
            let transaction = sweep.begin_write().await?;
            // Dòng nhật ký đã qua `queued` / `waiting` không quay lại (job xong rồi): không cần đọc lại trong transaction.
            deleted += transaction.delete::<Row>().filter(Row::ID.is_in(gone)).exec().await?;
            transaction.commit().await?;
        }
    }
    let block_cutoff = at - Duration::from_hours(24 * i64::from(block_days));
    let transaction = sweep.begin_write().await?;
    deleted += transaction
        .delete::<Block>()
        .filter(Block::COMPLAINT.eq(false))
        .filter(Block::CREATED_AT.lt(block_cutoff))
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(deleted)
}
