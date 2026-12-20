//! Người nhận riêng tư (`Mail::private_recipient`): thư mà người có quyền đọc nhật ký hay sổ dội không được biết gửi
//! tới ai — vd thư kết quả yêu cầu về dữ liệu cá nhân gửi tới địa chỉ thô của người không tài khoản hay người giám hộ
//! (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 Điều 3 khoản 2, 3: chỉ xử lý đúng phạm vi mục đích, lưu vừa đủ thời gian).
//! Bên gửi đánh dấu thư lúc gửi; module `mail` không biết thư là gì.
//!
//! - **Nhật ký riêng** (`mail_private_recipients`, một dòng mỗi thư, khoá là ID job): trạng thái, mã thư
//!   (`Message-ID`), mã băm theo khoá riêng gồm cả mã thư
//!   ([`MessageLog::private_hash`](crate::messages::MessageLog::private_hash)), tài khoản nhận nếu có, và cả thư
//!   (người nhận, tiêu đề, thân, header) khi còn chờ gửi. Thư riêng tư KHÔNG có dòng ở `mail_messages`: một dòng mới ở
//!   nhật ký chung (API, bản xuất dữ liệu khách, xuất dữ liệu cá nhân) ngay sau khi ai đó gửi yêu cầu cho địa chỉ X qua
//!   API công khai là lộ X có trong hệ thống. Bảng này và `mail_private_blocks` không vào bản xuất dữ liệu khách
//!   (`Manifest::unexported_tables`), không API nào đọc; dòng chỉ để bộ gửi theo dõi thư và phản hồi dội nêu
//!   `Message-ID` tìm đúng thư (mọi trạng thái). Thư riêng tư cũng không ghi trạng thái kết nối SMTP và không phát
//!   `mail.delivery_failed`.
//! - **Đường gửi:** máy chủ SMTP chung của người vận hành khi máy chủ có (`AUTOXIDE_MAIL_SMTP_URL`), kể cả khi khách
//!   đặt SMTP riêng — người đặt `mail.connection.smtp.url` đọc được người nhận ở log máy chủ của họ. Máy chủ chỉ ghi
//!   file (không có SMTP): thư đi SMTP riêng của khách như mọi thư (giới hạn ghi ở `docs/DECISIONS.md`).
//! - **Job ẩn khỏi nhân sự của khách** (`EnqueueOptions::hidden`): job của thư riêng tư không có trong danh sách
//!   dead-letter, không chạy lại được qua API của khách (404), không có trong hàng đợi khách thấy khi tách / gộp; người
//!   vận hành vẫn thấy và chạy lại (`autoxide jobs failed` / `retry`, không ghi event vào khách).
//! - **Nội dung thư** không nằm trong payload job (bảng job giữ 7 ngày sau khi xong; payload chỉ còn cờ `private`).
//!   Cột `mail` bị xoá trắng khi job xong (gửi, dội, bỏ qua, lỗi vĩnh viễn) hay bỏ cuộc. Lịch dọn hằng ngày xoá trắng
//!   thư mà trạng thái đã qua `queued` / `waiting` (job xong mà lần xoá lỗi) hay còn chờ mà không đổi quá
//!   [`STALE_DAYS`] ngày (mỗi lần thử, mỗi lần chờ hạn mức đều ghi lại giờ), và xoá hẳn dòng đã xong quá hạn nhật ký
//!   (`AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS`). Job chạy khi thư đã bị xoá thì thất bại với mã [`FORGOTTEN`], không gửi.
//!   Xoá tài khoản nhận (`Mail::to_user`) xoá dòng theo cột `user_id` (`erasure.rs`).
//! - **Dấu chặn** (`mail_private_blocks`): dội cứng của thư riêng tư (lúc gửi, hay phản hồi nêu `Message-ID`) KHÔNG
//!   vào sổ dội (giờ ghi trên sổ khớp giờ một yêu cầu qua API công khai là lộ địa chỉ), mà thành dấu chặn chỉ có ID là
//!   HMAC của địa chỉ ([`MessageLog::private_blocks`](crate::messages::MessageLog::private_blocks)) — không API nào liệt
//!   kê, không đảo ra địa chỉ. Đếm lần dội cùng luật với sổ dội (`AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`, mỗi lần tính cách
//!   nhau ít nhất 24 giờ): một lần dội do hộp thư cấu hình sai tạm thời không chặn im lặng thư trả lời chủ thể. Đủ
//!   ngưỡng thì thư riêng tư sau tới địa chỉ đó bị bỏ; thư thường không bị ảnh hưởng. Hết sau
//!   `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS` tính từ lần dội cuối. Gỡ chặn / xoá dòng sổ dội của địa chỉ gỡ cả dấu chặn.
//!   Xoay khoá gốc: lần dội kế ghi dấu theo khoá hiện tại mang số lần lớn nhất của dấu theo khoá cũ; dấu cũ ở lại tới
//!   hết hạn của nó. Dấu cũ đã đủ ngưỡng thì thư riêng tư bị bỏ trước khi gửi nên không có lần dội kế — giữ khoá cũ trọn
//!   hạn sổ dội (`docs/OPERATIONS.md`).
//! - **Khiếu nại** về thư riêng tư (phản hồi nêu `Message-ID`) vào sổ dội như mọi khiếu nại: chặn mọi thư tới địa chỉ
//!   đó, kể cả quảng cáo (NĐ 91/2020/NĐ-CP Điều 13 khoản 4). Giờ khiếu nại do chính chủ địa chỉ quyết, không theo giờ
//!   một yêu cầu, và khiếu nại như vậy cũng đến với thư thường — sổ dội không nói được nó về thư nào.
//!   Phản hồi KHÔNG nêu `Message-ID` thì không biết nói về thư nào: vào sổ dội như thường.
//! - **Bị bỏ:** thư riêng tư tới địa chỉ đang chặn (sổ dội hay dấu chặn) bị bỏ lúc xếp hàng (không dòng nào) và lúc
//!   gửi (dòng riêng `skipped`); sổ dội chỉ được đọc, không ghi lần bỏ.
//! - **Hạn mức:** qua máy chủ SMTP chung, thư riêng tư không lấy lượt của khách (khách tự hạ được hạn mức rồi xem thư
//!   của mình có phải chờ là dò ra người nhận).
//! - Thư riêng tư không có cc / bcc (lỗi kiểm `cc`, `bcc`): header `Cc` sẽ lộ người nhận cho nhau.
//! - Tách khách: job không đi theo (kernel chỉ chờ job tới hạn chạy xong), bảng này cũng ở lại khách nguồn — job chạy
//!   tiếp ở đó, đủ địa chỉ. Gộp khách: kernel đưa mọi job chưa xong của khách bị gộp vào dead-letter, như mọi thư.

use autoxide_kernel::db::{AllTenants, Bounds, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::messages::Status;
use crate::service::SendMail;

pub(crate) mod entity {
    //! Bảng `mail_private_recipients`, `mail_private_blocks` (lớp `db` của kernel).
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
        /// Tài khoản nhận (`Mail::to_user`), nếu bên gửi nêu: xoá tài khoản thì xoá dòng.
        pub user_id: Option<Uuid>,
        /// Phần UUID của `Message-ID`: phản hồi dội nêu nó tìm đúng dòng.
        pub message_id: Uuid,
        /// `MessageLog::private_hash` của (mã thư, địa chỉ): không đảo ra địa chỉ, không khớp mã băm của nhật ký chung.
        pub recipient_hash: String,
        /// Trạng thái như nhật ký chung (`messages::Status`).
        pub status: String,
        /// Mã lỗi khi thất bại phía mình (vd [`super::FORGOTTEN`]).
        pub failure: Option<String>,
        /// Cả thư (JSON của `SendMail`, có người nhận) khi còn chờ gửi; rỗng khi xong.
        pub mail: String,
        pub created_at: Timestamp,
        /// Lần đổi trạng thái cuối (mỗi lần thử, mỗi lần chờ hạn mức).
        pub updated_at: Timestamp,
    }

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "mail_private_blocks", scope = tenant)]
    pub(crate) struct PrivateBlock {
        /// HMAC của địa chỉ (`MessageLog::private_blocks`), không phải UUIDv7: ID không mang giờ.
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// Số lần dội đã tính, như cột `strikes` của sổ dội: chặn khi đạt `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`.
        pub strikes: i32,
        /// Lần dội cuối được tính (cách lần trước ít nhất `STRIKE_GAP_HOURS` giờ).
        pub last_strike_at: Timestamp,
        /// Lần dội cuối: hạn giữ tính từ đây. Không API nào đọc.
        pub created_at: Timestamp,
    }
}

use entity::{PrivateBlock as Block, PrivateRecipient as Row};

/// Thư còn chờ mà trạng thái không đổi chừng này ngày thì job đã xong / bỏ cuộc mà lần ghi trạng thái và lần xoá cùng
/// lỗi: hơn thời gian thử lại tối đa của job gửi (~4,5 ngày).
pub(crate) const STALE_DAYS: u32 = 7;

/// Số ID mỗi câu xoá của lịch dọn dấu chặn.
const SWEEP_BATCH: usize = 500;

/// Mã lỗi khi job chạy mà thư đã bị xoá.
pub(crate) const FORGOTTEN: &str = "mail.recipient_forgotten";

/// Trạng thái đã xong (không còn chờ gửi).
fn finished() -> Vec<String> {
    Status::ALL
        .into_iter()
        .filter(|status| !matches!(status, Status::Queued | Status::Waiting))
        .map(|status| status.as_str().to_owned())
        .collect()
}

/// Thư riêng tư mới, chưa ghi: tính trước transaction (mã băm cần khoá của khách).
pub(crate) struct Kept {
    pub(crate) user_id: Option<Uuid>,
    pub(crate) message_id: Uuid,
    pub(crate) recipient_hash: String,
}

/// Ghi thư `mail` cho job `id`, trạng thái `queued`, trong `transaction` xếp hàng job (không có job mà thiếu thư).
pub(crate) async fn keep(
    transaction: &TenantTx,
    tenant: &TenantContext,
    id: Uuid,
    kept: Kept,
    mail: &SendMail,
) -> Result<(), Error> {
    let at = Timestamp::now();
    let row = Row {
        id,
        tenant_id: TenantKey::new(tenant.id()),
        user_id: kept.user_id,
        message_id: kept.message_id,
        recipient_hash: kept.recipient_hash,
        status: Status::Queued.as_str().to_owned(),
        failure: None,
        mail: serde_json::to_string(mail).map_err(Error::internal)?,
        created_at: at,
        updated_at: at,
    };
    transaction.insert(row).exec().await?;
    Ok(())
}

/// Thư của job `id`; `None` khi đã xoá. Đọc `read_latest()`: dẫn tới một lần gửi.
pub(crate) async fn mail(tenant: &TenantContext, id: Uuid) -> Result<Option<SendMail>, Error> {
    let row = tenant
        .db()
        .read_latest()
        .find::<Row>()
        .filter(Row::ID.eq(id))
        .filter(Row::MAIL.ne(String::new()))
        .one()
        .await?;
    row.map(|row| serde_json::from_str(&row.mail).map_err(Error::internal)).transpose()
}

/// Xoá thư (người nhận, tiêu đề, thân) của job `id` khi job đã xong hay bỏ cuộc; dòng trạng thái ở lại tới hạn nhật ký.
/// Gọi lại vô hại.
pub(crate) async fn forget(tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction.update::<Row>().set(Row::MAIL, String::new()).filter(Row::ID.eq(id)).exec().await?;
    transaction.commit().await
}

/// Đổi trạng thái thư `id` (khi nó còn chưa xong) trong `transaction`; `failure`: mã lỗi phía mình.
pub(crate) async fn mark_in(
    transaction: &TenantTx,
    id: Uuid,
    status: Status,
    failure: Option<&str>,
) -> Result<(), Error> {
    let mut update = transaction
        .update::<Row>()
        .set(Row::STATUS, status.as_str().to_owned())
        .set(Row::UPDATED_AT, Timestamp::now())
        .filter(Row::ID.eq(id))
        .filter(Row::STATUS.is_in(Status::OPEN.map(|open| open.as_str().to_owned())));
    if let Some(failure) = failure {
        update = update.set(Row::FAILURE, Some(failure.to_owned()));
    }
    update.exec().await?;
    Ok(())
}

/// Như [`mark_in`], trong transaction riêng.
pub(crate) async fn mark(
    tenant: &TenantContext,
    id: Uuid,
    status: Status,
    failure: Option<&str>,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    mark_in(&transaction, id, status, failure).await?;
    transaction.commit().await
}

/// Thư riêng tư mã `message_id` có mã băm `hash` ([`MessageLog::private_hash`](crate::messages::MessageLog::private_hash)
/// của đúng địa chỉ được báo), ở MỌI trạng thái: phản hồi về nó không bao giờ rơi vào sổ dội công khai (kể cả khi lần
/// ghi `sent` lỗi và dòng còn `queued`).
pub(crate) async fn find(
    tenant: &TenantContext,
    message_id: Uuid,
    hashes: Vec<String>,
) -> Result<Option<Uuid>, Error> {
    let row = tenant
        .db()
        .read_latest()
        .find::<Row>()
        .filter(Row::MESSAGE_ID.eq(message_id))
        .filter(Row::RECIPIENT_HASH.is_in(hashes))
        .one()
        .await?;
    Ok(row.map(|row| row.id))
}

/// Nhà cung cấp báo về thư `id` (dội, khiếu nại): đổi sang `status`, trong `transaction` của phản hồi. Thư đã bị khiếu
/// nại giữ trạng thái đó.
pub(crate) async fn reported(
    transaction: &TenantTx,
    id: Uuid,
    status: Status,
) -> Result<(), Error> {
    transaction
        .update::<Row>()
        .set(Row::STATUS, status.as_str().to_owned())
        .set(Row::UPDATED_AT, Timestamp::now())
        .filter(Row::ID.eq(id))
        .filter(Row::STATUS.ne(Status::Complained.as_str().to_owned()))
        .exec()
        .await?;
    Ok(())
}

/// Ghi một lần dội cứng vào dấu chặn của một địa chỉ, trong `transaction` của lần dội. `blocks`: ID dấu chặn của địa chỉ
/// theo mọi khoá ([`MessageLog::private_blocks`](crate::messages::MessageLog::private_blocks)), khoá hiện tại trước.
/// Cùng luật với sổ dội (`Bounces::record_hard_at`): một lần tính khi lần tính trước đã cách ít nhất
/// [`STRIKE_GAP_HOURS`](crate::bounces::STRIKE_GAP_HOURS) giờ; mọi lần dội làm mới giờ hết hạn. Chỉ ghi dấu theo khoá
/// hiện tại; dấu theo khoá gốc cũ (trước khi xoay khoá) không bị sửa hay xoá — dấu hiện tại nhận số lần lớn nhất của
/// chúng trước khi cộng: xoay khoá không đếm lại từ đầu, gỡ khoá cũ sau đó không mất số lần, và hai máy cấu hình khoá
/// khác nhau (lúc khởi động lại cuốn chiếu) không xoá dấu của nhau. Dấu cũ hết theo hạn của chính nó.
pub(crate) async fn block(
    transaction: &TenantTx,
    tenant: &TenantContext,
    blocks: &[Uuid],
    at: Timestamp,
) -> Result<(), Error> {
    let Some((&current, older)) = blocks.split_first() else {
        return Err(Error::internal("mail: no key for a private block"));
    };
    // `AUTOXIDE_SECRET_KEY_PREVIOUS` có thể chứa đúng khoá hiện tại (xoay khoá hai bước khi triển khai cuốn chiếu): ID
    // trùng `current` không phải dấu cũ.
    let mut every: Vec<Uuid> = older.iter().copied().filter(|id| *id != current).collect();
    every.push(current);
    every.sort_unstable();
    every.dedup();
    let gap = at - Duration::from_hours(crate::bounces::STRIKE_GAP_HOURS);
    // Bước 1 — chèn dấu theo khoá hiện tại (chưa tính lần nào; lần tính "trước" lùi hơn khoảng cách để lần này được tính)
    // nếu chưa có, TRƯỚC khi khoá gì khác. Hai lần dội cùng lúc: một bên chèn, bên kia chờ bên chèn commit rồi không làm
    // gì. Chèn sau khi đã khoá dấu cũ thì một giao dịch bắt đầu sau lúc dòng mới commit khoá cả hai theo thứ tự ID, còn
    // giao dịch đang giữ dấu cũ lại khoá dòng mới sau cùng: hai bên chờ vòng nhau (deadlock trên Postgres).
    let fresh = || Block {
        id: current,
        tenant_id: TenantKey::new(tenant.id()),
        strikes: 0,
        last_strike_at: gap - Duration::from_hours(1),
        created_at: at,
    };
    transaction.insert(fresh()).on_conflict_do_nothing([Block::ID.key()]).exec().await?;
    // Bước 2 — khoá mọi dấu của địa chỉ, theo thứ tự ID (như `unblock` và lịch dọn): gỡ chặn commit trước thì dấu cũ đã
    // mất — lần này không hồi lại số lần của dấu vừa gỡ.
    let locked = lock(transaction, every).await?;
    let mut mine = locked.iter().find(|row| row.id == current).cloned();
    if mine.is_none() {
        // Dấu hiện tại biến mất giữa bước 1 và bước 2: lịch dọn xoá nó vì hết hạn, hay gỡ chặn vừa commit. Đúng nghĩa
        // của cả hai là đếm lại từ đầu: chèn lại dòng mới. Hiếm; nếu đúng lúc đó một lần dội khác vừa chèn dòng này và đang
        // chờ dấu cũ ta giữ, Postgres huỷ một bên (deadlock) và job / phản hồi thử lại.
        transaction.insert(fresh()).on_conflict_do_nothing([Block::ID.key()]).exec().await?;
        mine = lock(transaction, vec![current]).await?.into_iter().next();
    }
    let carried = locked
        .into_iter()
        .filter(|row| row.id != current)
        .max_by_key(|row| (row.strikes, row.last_strike_at));
    // Dấu theo khoá cũ nhiều lần hơn (xoay khoá; máy còn khoá cũ vừa cộng vào dấu cũ; khoá cũ được đặt lại): dấu hiện tại
    // nhận số lần lớn hơn, giữ lần tính mới hơn của hai dấu (không tính dư trong 24 giờ). Dấu cũ không bị sửa hay xoá.
    if let (Some(carried), Some(mine)) = (&carried, &mine)
        && mine.strikes < carried.strikes
    {
        transaction
            .update::<Block>()
            .set(Block::STRIKES, carried.strikes)
            .set(Block::LAST_STRIKE_AT, mine.last_strike_at.max(carried.last_strike_at))
            .filter(Block::ID.eq(current))
            .exec()
            .await?;
    }
    // Bước 3 — tính lần này nếu lần tính trước đã đủ xa; bên sau của hai lần cùng lúc thấy lần tính bên trước vừa ghi
    // nên không cộng — một đợt dội chỉ tính một lần.
    transaction
        .update::<Block>()
        .adjust(Block::STRIKES, 1, Bounds::ANY)
        .set(Block::LAST_STRIKE_AT, at)
        .filter(Block::ID.eq(current))
        .filter(Block::LAST_STRIKE_AT.lte(gap))
        .exec()
        .await?;
    transaction
        .update::<Block>()
        .set(Block::CREATED_AT, at)
        .filter(Block::ID.eq(current))
        .exec()
        .await?;
    metrics::counter!("mail_private_blocks_total").increment(1);
    Ok(())
}

/// Một trong các dấu chặn `blocks` (mọi khoá của một địa chỉ) ở khách `tenant` đã đủ `limit` lần dội. Đọc
/// `read_latest()`: quyết định gửi hay bỏ thư.
pub(crate) async fn blocked(
    tenant: &TenantContext,
    blocks: Vec<Uuid>,
    limit: u32,
) -> Result<bool, Error> {
    let limit = i32::try_from(limit).unwrap_or(i32::MAX);
    tenant
        .db()
        .read_latest()
        .find::<Block>()
        .filter(Block::ID.is_in(blocks))
        .filter(Block::STRIKES.gte(limit))
        .exists()
        .await
}

/// Gỡ các dấu chặn `blocks` (quản trị gỡ / xoá dòng sổ dội của cùng địa chỉ), trong `transaction`. Khoá theo thứ tự
/// ID trước khi xoá, như [`block`].
pub(crate) async fn unblock(transaction: &TenantTx, mut blocks: Vec<Uuid>) -> Result<(), Error> {
    blocks.sort_unstable();
    blocks.dedup();
    lock(transaction, blocks.clone()).await?;
    transaction.delete::<Block>().filter(Block::ID.is_in(blocks)).exec().await?;
    Ok(())
}

/// Khoá (`FOR UPDATE`) các dấu `ids` đang có, theo thứ tự ID: mọi đường ghi dấu của một địa chỉ khoá cùng thứ tự.
async fn lock(transaction: &TenantTx, ids: Vec<Uuid>) -> Result<Vec<Block>, Error> {
    transaction
        .find::<Block>()
        .filter(Block::ID.is_in(ids))
        .for_update()
        .order_asc(Block::ID)
        .all()
        .await
}

/// Lịch dọn của mọi khách trên database của `sweep`: xoá trắng thư không còn chờ gửi (đã xong, hay còn chờ mà không
/// đổi quá [`STALE_DAYS`] ngày), xoá dòng đã xong quá `message_days` ngày, dấu chặn quá `block_days` ngày. Trả số dòng
/// đã đổi / xoá. Hai transaction (nhật ký riêng, rồi dấu chặn): lỗi ở transaction sau thì phần trước đã commit, lần chạy
/// sau xoá nốt — gọi lại vô hại.
pub(crate) async fn sweep(
    sweep: AllTenants<'_>,
    at: Timestamp,
    message_days: u32,
    block_days: u32,
) -> Result<u64, Error> {
    let stale = at - Duration::from_hours(24 * i64::from(STALE_DAYS));
    let old = at - Duration::from_hours(24 * i64::from(message_days));
    let block_cutoff = at - Duration::from_hours(24 * i64::from(block_days));
    let transaction = sweep.begin_write().await?;
    // Bảng nhỏ (chỉ thư riêng tư): mỗi bước một câu.
    let mut changed = transaction
        .update::<Row>()
        .set(Row::MAIL, String::new())
        .filter(Row::MAIL.ne(String::new()))
        .filter(
            autoxide_kernel::db::Cond::any()
                .with(Row::STATUS.is_in(finished()))
                .with(Row::UPDATED_AT.lt(stale)),
        )
        .exec()
        .await?;
    changed += transaction
        .delete::<Row>()
        .filter(Row::MAIL.eq(String::new()))
        .filter(Row::CREATED_AT.lt(old))
        .exec()
        .await?;
    transaction.commit().await?;
    // Dấu chặn ở transaction riêng: lần dội khoá dấu chặn rồi mới ghi dòng nhật ký riêng; cùng một transaction với các câu
    // trên (khoá dòng nhật ký trước) là hai thứ tự khoá ngược nhau.
    // Khoá theo thứ tự ID như `block` / `unblock` (câu `DELETE` theo `created_at` khoá theo thứ tự quét index), rồi xoá
    // đúng các dòng đã khoá.
    let transaction = sweep.begin_write().await?;
    let expired: Vec<Uuid> = transaction
        .find::<Block>()
        .filter(Block::CREATED_AT.lt(block_cutoff))
        .for_update()
        .order_asc(Block::ID)
        .all()
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    // Xoá theo lô: danh sách ID của cả database có thể dài hơn trần tham số của driver.
    for batch in expired.chunks(SWEEP_BATCH) {
        changed += transaction
            .delete::<Block>()
            .filter(Block::ID.is_in(batch.to_vec()))
            .filter(Block::CREATED_AT.lt(block_cutoff))
            .exec()
            .await?;
    }
    transaction.commit().await?;
    Ok(changed)
}
