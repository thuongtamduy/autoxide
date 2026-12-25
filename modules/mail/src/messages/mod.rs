//! Nhật ký từng thư: mỗi người nhận của một thư gửi đi một dòng (`copy`: `to`, `cc` hay `bcc`) — người nhận (đã che bớt, kèm mã băm để tra), mẫu, trạng thái, thời
//! điểm, mã nhà cung cấp. KHÔNG lưu tiêu đề hay thân thư.
//!
//! - **Trạng thái:** `queued` (vào hàng đợi) → `waiting` (chờ hạn mức gửi của khách) → `sent`; `failed` (hết lần thử),
//!   `bounced` (máy chủ nhận từ chối hẳn, hay nhà cung cấp báo dội sau đó), `complained` (người nhận báo spam),
//!   `skipped` (địa chỉ đang bị chặn: thư không đi), `withdrawn` (module gửi trả lời "không còn cần gửi", `crate::recheck`).
//! - **Dữ liệu cá nhân (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 Điều 3 khoản 2, 3: đúng phạm vi mục đích, lưu vừa
//!   đủ thời gian):** người nhận lưu dạng che bớt
//!   (`a***@example.com`, đủ để người quản trị nhận ra) và mã HMAC-SHA256 của địa chỉ đã chuẩn hoá, khoá dẫn xuất
//!   riêng cho từng khách từ khoá gốc của máy chủ (`AUTOXIDE_SECRET_KEY`): tra được "thư gửi tới ada@example.com"
//!   (`?email=`) mà bảng không chứa địa chỉ, và bản chép bảng không có khoá thì không thử ngược được. Mẫu thư là phần
//!   đầu khoá chống trùng của bên gửi (`auth.password_reset`), không phải tiêu đề.
//! - **Hạn giữ:** `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS` (mặc định 90 ngày) tính từ lúc thư vào hàng; lịch dọn hằng
//!   ngày xoá theo lô (index `created_at`), mỗi lô một transaction ngắn.
//! - **ID của dòng là ID của job gửi thư** (UUIDv7, sinh lúc xếp hàng): job cập nhật đúng dòng của nó, và lọc theo thời
//!   gian là lọc theo khoảng ID (index khớp với thứ tự trang).

pub(crate) mod http;

use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal, Risk};
use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use uuid::Uuid;

pub(crate) mod entity {
    //! Bảng `mail_messages` (lớp `db` của kernel).
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "mail_messages", scope = tenant)]
    pub(crate) struct MailMessage {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// Người nhận đã che bớt, vd `a***@example.com`. Thư riêng tư không có dòng ở bảng này (`crate::private`).
        pub recipient: String,
        /// HMAC-SHA256 (hex) của địa chỉ đã chuẩn hoá, khoá riêng của khách.
        pub recipient_hash: String,
        pub template: Option<String>,
        pub status: String,
        pub provider_code: Option<String>,
        /// Người nhận là `to`, `cc` hay `bcc` của thư.
        pub copy: String,
        /// Mã lỗi khi thư thất bại vì phía mình (vd `mail.attachment_unavailable`).
        pub failure: Option<String>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
        pub sent_at: Option<Timestamp>,
        /// Tài khoản sở hữu địa chỉ người nhận, khi bên gửi cho biết (`Mail::to_user`): xuất và xoá theo tài khoản.
        pub user_id: Option<Uuid>,
        /// Phần UUID của `Message-ID` chung của mọi bản của thư (`None`: dòng có trước khi lưu nó): phản hồi của nhà
        /// cung cấp nêu `Message-ID` thì gán đúng thư này.
        pub message_id: Option<Uuid>,
    }
}

use entity::MailMessage as Row;

/// Xem nhật ký thư của khách.
pub(crate) const MESSAGES_READ: Permission = Permission::new(
    "mail.messages.read",
    "See the log of this tenant's outgoing mail: masked recipient, template, status and provider code of each mail \
     (never its subject or body).",
)
.with_risk(Risk::SensitiveData);

/// Trạng thái của một thư.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Queued,
    Waiting,
    Sent,
    Failed,
    Bounced,
    Complained,
    Skipped,
    Withdrawn,
}

impl Status {
    pub(crate) const ALL: [Status; 8] = [
        Status::Queued,
        Status::Waiting,
        Status::Sent,
        Status::Failed,
        Status::Bounced,
        Status::Complained,
        Status::Skipped,
        Status::Withdrawn,
    ];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Waiting => "waiting",
            Status::Sent => "sent",
            Status::Failed => "failed",
            Status::Bounced => "bounced",
            Status::Complained => "complained",
            Status::Skipped => "skipped",
            Status::Withdrawn => "withdrawn",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Status> {
        Status::ALL.into_iter().find(|status| status.as_str() == raw)
    }

    /// Trạng thái job còn đổi được: thư chưa xong, và thư `failed` (người vận hành chạy lại job từ dead-letter queue).
    pub(crate) const OPEN: [Status; 3] = [Status::Queued, Status::Waiting, Status::Failed];
}

/// Lọc danh sách.
#[derive(Debug, Clone, Default)]
pub(crate) struct MessageFilter {
    pub status: Option<String>,
    /// Thư vào hàng từ lúc này (gồm cả lúc này).
    pub since: Option<Timestamp>,
    /// Thư vào hàng trước lúc này.
    pub until: Option<Timestamp>,
    pub email: Option<String>,
}

/// Một dòng nhật ký đã tính xong, chờ ghi ([`MessageLog::entry`]).
pub(crate) struct Entry {
    copy: crate::service::Role,
    recipient: String,
    recipient_hash: String,
    template: Option<String>,
    status: Status,
    user_id: Option<Uuid>,
    message_id: Option<Uuid>,
}

/// Mục đích của khoá băm người nhận (dẫn xuất từ khoá gốc, riêng từng khách).
const RECIPIENT_KEY: &str = "autoxide/mail/recipient/v1";

/// Mục đích của khoá băm người nhận riêng tư: khoá khác hẳn [`RECIPIENT_KEY`], nên không địa chỉ nào lọc ra được nó.
const PRIVATE_RECIPIENT_KEY: &str = "autoxide/mail/recipient-private/v1";

/// Mục đích của khoá dựng ID dấu chặn thư riêng tư (`crate::private::block`): khác hai khoá trên.
const PRIVATE_BLOCK_KEY: &str = "autoxide/mail/private-block/v1";

/// Mục đích của khoá băm khoá chống trùng của thư riêng tư (`unique_key` của job): khác các khoá trên.
const PRIVATE_DEDUPE_KEY: &str = "autoxide/mail/private-dedupe/v1";

/// Mục đích của khoá băm địa chỉ trong khoá chống trùng của bản cc / bcc (`unique_key` của job): khác các khoá trên.
const DEDUPE_RECIPIENT_KEY: &str = "autoxide/mail/dedupe-recipient/v1";

/// Thư chờ gửi lâu nhất cỡ này (thời gian thử lại tối đa của job gửi, ~4,5 ngày).
const SENT_LOOKBACK_DAYS: i64 = 5;

/// Mỗi lô xoá của lịch dọn.
const CLEANUP_BATCH: u64 = 500;

pub(crate) struct MessageLog {
    secrets: Arc<SecretKey>,
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("mail.message_not_found", "There is no mail `{id}` in the log.")
        .with_param("id", id.to_string())
}

/// `ada.lovelace@example.com` → `a***@example.com`: ký tự đầu của phần trước `@`, tên miền giữ nguyên (đủ để nhận ra
/// thư tới đâu, không đủ để biết là ai).
pub(crate) fn mask(address: &str) -> String {
    match address.rsplit_once('@') {
        Some((local, domain)) => {
            let first: String = local.chars().take(1).collect();
            format!("{first}***@{domain}")
        }
        None => "***".to_owned(),
    }
}

/// Mã nhà cung cấp giữ lại: chỉ ký tự của mã SMTP (`550 5.1.1`), tối đa 20 ký tự. Lời chẩn đoán tự do của nhà cung cấp
/// hay có địa chỉ người nhận (`550 5.1.1 <ada@example.com>…`): giá trị có `@` hay `<` bị bỏ hẳn, để nhật ký không chứa
/// địa chỉ (Luật 91/2025/QH15 Điều 3 khoản 2: chỉ xử lý dữ liệu đúng phạm vi mục đích).
pub(crate) fn clean_code(raw: &str) -> Option<String> {
    if raw.contains('@') || raw.contains('<') {
        return None;
    }
    let kept: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '-'))
        .take(20)
        .collect();
    let kept = kept.trim();
    (!kept.is_empty()).then(|| kept.to_owned())
}

/// Mẫu của thư: phần đầu khoá chống trùng của bên gửi (`auth.password_reset:…` → `auth.password_reset`).
pub(crate) fn template_of(dedupe_key: Option<&str>) -> Option<String> {
    crate::bounces::source_of(dedupe_key)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// ID dấu chặn của `address` theo khoá `key`: 16 byte đầu của HMAC.
fn block_with(key: &[u8; 32], address: &str) -> Result<Uuid, Error> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .map_err(|error| Error::internal(format!("hmac key: {error}")))?;
    mac.update(address.as_bytes());
    let digest = mac.finalize().into_bytes();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    Ok(Uuid::from_bytes(bytes))
}

/// HMAC-SHA256 (hex) của `address` (đã chuẩn hoá) bằng khoá `key` ([`MessageLog::recipient_key`]).
pub(crate) fn hash_with(key: &[u8; 32], address: &str) -> Result<String, Error> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .map_err(|error| Error::internal(format!("hmac key: {error}")))?;
    mac.update(address.as_bytes());
    Ok(hex(&mac.finalize().into_bytes()))
}

/// Cận dưới / trên của UUIDv7 sinh lúc `at`: 48 bit đầu là mili giây Unix, phần còn lại nhỏ nhất (`0`) hay lớn nhất
/// (`f`). Lọc "thư vào hàng từ / trước lúc này" bằng khoảng ID — index khoá chính khớp luôn thứ tự trang.
fn v7_bound(at: Timestamp, upper: bool) -> Uuid {
    let millis = u64::try_from(at.as_unix_millis().max(0)).unwrap_or(0);
    let head = u128::from(millis & 0xFFFF_FFFF_FFFF) << 80;
    let tail = if upper { (1u128 << 80) - 1 } else { 0 };
    Uuid::from_u128(head | tail)
}

impl MessageLog {
    pub(crate) fn new(secrets: Arc<SecretKey>) -> Self {
        MessageLog { secrets }
    }

    /// Mã băm của `address` (đã chuẩn hoá) ở khách `tenant`.
    pub(crate) async fn recipient_hash(
        &self,
        tenant: &TenantContext,
        address: &str,
    ) -> Result<String, Error> {
        hash_with(&self.recipient_key(tenant).await?, address)
    }

    /// Mã băm của người nhận riêng tư `address` (đã chuẩn hoá) của thư `message_id` ở khách `tenant`: chỉ ai biết cả mã
    /// thư (phản hồi của nhà cung cấp nêu `Message-ID`) mới tìm được dòng; bộ lọc `?email=` không bao giờ khớp.
    pub(crate) async fn private_hash(
        &self,
        tenant: &TenantContext,
        message_id: Uuid,
        address: &str,
    ) -> Result<String, Error> {
        let key = self.secrets.derive_for(tenant.id(), PRIVATE_RECIPIENT_KEY).await?;
        hash_with(&key, &format!("{message_id}\n{address}"))
    }

    /// ID dấu chặn thư riêng tư của `address` theo khoá hiện tại (như phần tử đầu của
    /// [`private_blocks`](Self::private_blocks)); chỉ test dùng.
    #[cfg(test)]
    pub(crate) async fn private_block(
        &self,
        tenant: &TenantContext,
        address: &str,
    ) -> Result<Uuid, Error> {
        block_with(&self.secrets.derive_for(tenant.id(), PRIVATE_BLOCK_KEY).await?, address)
    }

    // Tra theo mã băm (đọc, không ghi) dùng MỌI khoá còn kiểm được (`verification_keys_for`: khoá hiện tại trước, rồi
    // khoá dẫn xuất từ các khoá gốc cũ): sau khi xoay khoá gốc, dòng ghi bằng khoá cũ vẫn tìm ra tới khi khoá cũ bị gỡ.
    // Ghi luôn bằng khoá hiện tại. Người vận hành giữ khoá cũ ít nhất bằng hạn lưu nhật ký / sổ dội (docs/OPERATIONS.md).

    /// Mọi mã băm của `address` (đã chuẩn hoá) ở khách `tenant`, theo mọi khoá còn kiểm được: tra nhật ký.
    pub(crate) async fn recipient_hashes(
        &self,
        tenant: &TenantContext,
        address: &str,
    ) -> Result<Vec<String>, Error> {
        let keys = self.secrets.verification_keys_for(tenant.id(), RECIPIENT_KEY).await?;
        keys.iter().map(|key| hash_with(key, address)).collect()
    }

    /// Như [`private_hash`](Self::private_hash), theo mọi khoá còn kiểm được.
    pub(crate) async fn private_hashes(
        &self,
        tenant: &TenantContext,
        message_id: Uuid,
        address: &str,
    ) -> Result<Vec<String>, Error> {
        let keys = self.secrets.verification_keys_for(tenant.id(), PRIVATE_RECIPIENT_KEY).await?;
        let value = format!("{message_id}\n{address}");
        keys.iter().map(|key| hash_with(key, &value)).collect()
    }

    /// ID dấu chặn thư riêng tư của `address` (đã chuẩn hoá) ở khách `tenant` (`crate::private::block`) theo mọi khoá
    /// còn kiểm được, khoá hiện tại trước: 16 byte đầu của HMAC theo khoá riêng — không đảo ngược được ra địa chỉ, cùng
    /// địa chỉ luôn cùng ID với một khoá (ghi lại không thêm dòng). Dấu chặn ghi trước khi xoay khoá vẫn chặn, và gỡ
    /// chặn gỡ hết.
    pub(crate) async fn private_blocks(
        &self,
        tenant: &TenantContext,
        address: &str,
    ) -> Result<Vec<Uuid>, Error> {
        let keys = self.secrets.verification_keys_for(tenant.id(), PRIVATE_BLOCK_KEY).await?;
        keys.iter().map(|key| block_with(key, address)).collect()
    }

    /// Khoá chống trùng `key` của bên gửi cho thư riêng tư, dạng HMAC theo khoá riêng của khách: bảng job giữ nó 7 ngày
    /// sau khi xong; băm trần thì ai đoán được khoá (vd `privacy:<mã yêu cầu>`) thử là ra.
    ///
    /// Theo mọi khoá còn kiểm được, khoá hiện tại trước: job ghi bằng phần tử đầu, các phần tử sau là khoá của cùng thư
    /// làm trước khi xoay khoá gốc (`EnqueueOptions::unique_aliases`) — job còn trong hàng / còn giữ khoá vẫn chặn trùng.
    pub(crate) async fn private_dedupes(
        &self,
        tenant: &TenantContext,
        key: &str,
    ) -> Result<Vec<String>, Error> {
        let keys = self.secrets.verification_keys_for(tenant.id(), PRIVATE_DEDUPE_KEY).await?;
        keys.iter().map(|secret| Ok(format!("#p{}", hash_with(secret, key)?))).collect()
    }

    /// Mã của địa chỉ `address` (đã chuẩn hoá) trong khoá chống trùng của bản cc / bcc: 12 byte đầu (hex) của HMAC theo
    /// khoá riêng của khách — `unique_key` của job (giữ 7 ngày sau khi xong, khi payload đã xoá) không chứa địa chỉ đọc
    /// được hay băm trần (ai đoán được địa chỉ thử là ra). Theo mọi
    /// khoá còn kiểm được, khoá hiện tại trước, như [`private_dedupes`](Self::private_dedupes).
    pub(crate) async fn dedupe_recipients(
        &self,
        tenant: &TenantContext,
        address: &str,
    ) -> Result<Vec<String>, Error> {
        let keys = self.secrets.verification_keys_for(tenant.id(), DEDUPE_RECIPIENT_KEY).await?;
        keys.iter()
            .map(|secret| Ok(hash_with(secret, address)?.chars().take(24).collect()))
            .collect()
    }

    /// Khoá băm người nhận của khách `tenant` (dẫn xuất từ khoá gốc): lệnh sinh dữ liệu đo băm hàng triệu dòng bằng
    /// một khoá dẫn xuất một lần.
    pub(crate) async fn recipient_key(&self, tenant: &TenantContext) -> Result<[u8; 32], Error> {
        self.secrets.derive_for(tenant.id(), RECIPIENT_KEY).await
    }

    /// Dòng mới cho thư `message_id` (phần UUID của `Message-ID`) tới `to` (chưa chuẩn hoá), trạng thái `status`, chưa ghi. Tính TRƯỚC khi mở transaction ghi:
    /// mã băm cần khoá của khách, đọc từ database (SQLite chỉ một bên ghi — đọc trong transaction ghi thì tự khoá).
    // Chín tham số: mỗi cái là một trường của dòng, gom vào struct chỉ để né lint thì khó đọc hơn.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn entry(
        &self,
        tenant: &TenantContext,
        to: &str,
        dedupe_key: Option<&str>,
        status: Status,
        copy: crate::service::Role,
        user_id: Option<Uuid>,
        message_id: Uuid,
    ) -> Result<Entry, Error> {
        let address = crate::bounces::address_of(to).unwrap_or_else(|| to.trim().to_lowercase());
        let (recipient, recipient_hash) =
            (mask(&address), self.recipient_hash(tenant, &address).await?);
        Ok(Entry {
            copy,
            recipient,
            recipient_hash,
            template: template_of(dedupe_key),
            status,
            // Chỉ `to` là địa chỉ của tài khoản bên gửi nêu; bản cc / bcc tới người khác.
            user_id: user_id.filter(|_| copy == crate::service::Role::To),
            message_id: Some(message_id),
        })
    }

    /// Ghi dòng `entry` cho thư `id` trong `transaction`.
    pub(crate) async fn record(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        id: Uuid,
        entry: Entry,
    ) -> Result<(), Error> {
        let at = Timestamp::now();
        let row = Row {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            recipient: entry.recipient,
            recipient_hash: entry.recipient_hash,
            template: entry.template,
            status: entry.status.as_str().to_owned(),
            provider_code: None,
            copy: entry.copy.as_str().to_owned(),
            failure: None,
            created_at: at,
            updated_at: at,
            sent_at: None,
            user_id: entry.user_id,
            message_id: entry.message_id,
        };
        transaction.insert(row).on_conflict_do_nothing([Row::ID.key()]).exec().await?;
        Ok(())
    }

    /// Thư bị bỏ vì địa chỉ đang chặn: một dòng `skipped` (transaction riêng — thư không vào hàng).
    pub(crate) async fn skipped(
        &self,
        tenant: &TenantContext,
        to: &str,
        dedupe_key: Option<&str>,
        copy: crate::service::Role,
        user_id: Option<Uuid>,
        message_id: Uuid,
    ) -> Result<(), Error> {
        // Thư riêng tư bị bỏ không có dòng (`MailService`).
        let entry =
            self.entry(tenant, to, dedupe_key, Status::Skipped, copy, user_id, message_id).await?;
        let transaction = tenant.db().begin_write().await?;
        self.record(&transaction, tenant, Uuid::now_v7(), entry).await?;
        transaction.commit().await
    }

    /// Đổi trạng thái thư `id` (khi nó còn chưa xong) trong `transaction`.
    pub(crate) async fn mark_in(
        &self,
        transaction: &TenantTx,
        id: Uuid,
        status: Status,
        code: Option<&str>,
    ) -> Result<(), Error> {
        let at = Timestamp::now();
        let mut update = transaction
            .update::<Row>()
            .set(Row::STATUS, status.as_str().to_owned())
            .set(Row::UPDATED_AT, at)
            .filter(Row::ID.eq(id))
            .filter(Row::STATUS.is_in(Status::OPEN.map(|open| open.as_str().to_owned())));
        if let Some(code) = code.and_then(clean_code) {
            update = update.set(Row::PROVIDER_CODE, Some(code));
        }
        if status == Status::Sent {
            update = update.set(Row::SENT_AT, Some(at));
        }
        update.exec().await?;
        Ok(())
    }

    /// Thư `id` (còn mở) thất bại vì phía mình, mã lỗi `failure`, trong transaction riêng.
    pub(crate) async fn fail(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        failure: &str,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Row>()
            .set(Row::STATUS, Status::Failed.as_str().to_owned())
            .set(Row::FAILURE, Some(failure.to_owned()))
            .set(Row::UPDATED_AT, Timestamp::now())
            .filter(Row::ID.eq(id))
            .filter(Row::STATUS.is_in(Status::OPEN.map(|open| open.as_str().to_owned())))
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Như [`mark_in`](Self::mark_in), trong transaction riêng.
    pub(crate) async fn mark(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        status: Status,
        code: Option<&str>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        self.mark_in(&transaction, id, status, code).await?;
        transaction.commit().await
    }

    /// Nhà cung cấp báo về sau (dội, khiếu nại) cho địa chỉ có một trong các mã băm `hashes`
    /// ([`recipient_hashes`](Self::recipient_hashes), tính trước khi mở transaction): thư đã gửi gần nhất tới địa chỉ đó đổi sang `status`, trong `transaction` của
    /// sổ dội. Trả tài khoản nhận của thư đó (nếu có), để sổ dội gắn với tài khoản.
    pub(crate) async fn reported(
        &self,
        transaction: &TenantTx,
        hashes: Vec<String>,
        status: Status,
        code: Option<&str>,
    ) -> Result<Option<Uuid>, Error> {
        // Thư ĐÃ RỜI máy chủ gần nhất tới địa chỉ này (kể cả thư đã bị dội / khiếu nại): nhà cung cấp gửi lại cùng một
        // phản hồi thì nó trúng lại đúng thư đó (đã đổi, không đổi nữa) — không lan sang thư cũ hơn.
        let delivered = [Status::Sent, Status::Bounced, Status::Complained];
        let latest = transaction
            .find::<Row>()
            .filter(Row::RECIPIENT_HASH.is_in(hashes))
            .filter(Row::STATUS.is_in(delivered.map(|status| status.as_str().to_owned())))
            .order_desc(Row::ID)
            .limit(1)
            .all()
            .await?;
        let Some(message) = latest.into_iter().next() else { return Ok(None) };
        let mut update = transaction
            .update::<Row>()
            .set(Row::STATUS, status.as_str().to_owned())
            .set(Row::UPDATED_AT, Timestamp::now())
            .filter(Row::ID.eq(message.id))
            .filter(Row::STATUS.eq(Status::Sent.as_str().to_owned()));
        if let Some(code) = code.and_then(clean_code) {
            update = update.set(Row::PROVIDER_CODE, Some(code));
        }
        update.exec().await?;
        Ok(message.user_id)
    }

    /// Bản của thư `message_id` (phần UUID của `Message-ID`) tới `address` (đã chuẩn hoá), ở khách `tenant`. Nhật ký
    /// chung: chỉ bản ĐÃ RỜI máy chủ (`sent`, `bounced`, `complained`) — bản chưa gửi không nhận phản hồi. Không có thì
    /// nhật ký riêng của thư riêng tư (`crate::private::find`, mọi trạng thái: phản hồi về thư riêng tư không bao giờ rơi
    /// vào sổ dội công khai). Đọc `read_latest()` (dẫn tới một lần ghi vào sổ dội). Thư của khách khác không có dòng ở
    /// đây: không thấy. Trả ID dòng, và `true` khi đó là thư riêng tư.
    pub(crate) async fn find_copy(
        &self,
        tenant: &TenantContext,
        message_id: Uuid,
        address: &str,
    ) -> Result<Option<(Uuid, bool)>, Error> {
        let hashes = self.recipient_hashes(tenant, address).await?;
        let row = tenant
            .db()
            .read_latest()
            .find::<Row>()
            .filter(Row::MESSAGE_ID.eq(Some(message_id)))
            .filter(Row::RECIPIENT_HASH.is_in(hashes))
            .filter(Row::STATUS.is_in(
                [Status::Sent, Status::Bounced, Status::Complained].map(|s| s.as_str().to_owned()),
            ))
            .order_desc(Row::ID)
            .limit(1)
            .all()
            .await?;
        if let Some(row) = row.into_iter().next() {
            return Ok(Some((row.id, false)));
        }
        let hashes = self.private_hashes(tenant, message_id, address).await?;
        Ok(crate::private::find(tenant, message_id, hashes).await?.map(|id| (id, true)))
    }

    /// Như [`reported`](Self::reported), cho đúng dòng `id` đã tìm bằng [`find_copy`](Self::find_copy): đổi sang `status`
    /// khi nó đang `sent`, trong `transaction` của sổ dội. Trả tài khoản nhận của dòng.
    pub(crate) async fn reported_copy(
        &self,
        transaction: &TenantTx,
        id: Uuid,
        status: Status,
        code: Option<&str>,
    ) -> Result<Option<Uuid>, Error> {
        let mut update = transaction
            .update::<Row>()
            .set(Row::STATUS, status.as_str().to_owned())
            .set(Row::UPDATED_AT, Timestamp::now())
            .filter(Row::ID.eq(id))
            .filter(Row::STATUS.eq(Status::Sent.as_str().to_owned()));
        if let Some(code) = code.and_then(clean_code) {
            update = update.set(Row::PROVIDER_CODE, Some(code));
        }
        update.exec().await?;
        self.user_of(transaction, id).await
    }

    /// Có thư thường nào của khách gửi được từ `since` không (chỉ hỏi khi máy chủ SMTP của khách đang lỗi, `crate::outage`).
    /// Thư vào hàng quá [`SENT_LOOKBACK_DAYS`] ngày trước không xét: câu đọc dừng ở khoảng ID đó của index trạng thái.
    pub(crate) async fn any_sent_since(
        &self,
        tenant: &TenantContext,
        since: Timestamp,
    ) -> Result<bool, Error> {
        let oldest = since - Duration::from_hours(24 * SENT_LOOKBACK_DAYS);
        tenant
            .db()
            .read_latest()
            .find::<Row>()
            .filter(Row::STATUS.eq(Status::Sent.as_str().to_owned()))
            .filter(Row::ID.gte(v7_bound(oldest, false)))
            .filter(Row::SENT_AT.gte(Some(since)))
            .exists()
            .await
    }

    /// Tài khoản nhận của thư `id` (dòng nhật ký của job gửi), đọc trong `transaction`.
    pub(crate) async fn user_of(
        &self,
        transaction: &TenantTx,
        id: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        let row = transaction.find::<Row>().filter(Row::ID.eq(id)).one().await?;
        Ok(row.and_then(|row| row.user_id))
    }

    /// Một trang nhật ký của khách, mới nhất trước trừ khi `order=asc`.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &MessageFilter,
        page: &PageRequest,
    ) -> Result<Page<Row>, Error> {
        principal.require(&MESSAGES_READ)?;
        let mut problems = Vec::new();
        let status = match filter.status.as_deref().map(str::trim) {
            None => None,
            Some(raw) => match Status::parse(raw) {
                Some(status) => Some(status),
                None => {
                    problems.push(FieldError::new(
                        "status",
                        "invalid",
                        "must be one of `queued`, `waiting`, `sent`, `failed`, `bounced`, `complained`, `skipped`, `withdrawn`",
                    ));
                    None
                }
            },
        };
        let address = match filter.email.as_deref() {
            None => None,
            Some(raw) => {
                let address = crate::bounces::address_of(raw);
                if address.is_none() {
                    problems.push(FieldError::new(
                        "email",
                        "email",
                        "must be a mail address, like `ada@example.com`",
                    ));
                }
                address
            }
        };
        if let (Some(since), Some(until)) = (filter.since, filter.until)
            && since >= until
        {
            problems.push(FieldError::new("until", "order", "must be later than `since`"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let read = tenant.db().read();
        // Thư có người nhận riêng tư không có dòng ở đây (`crate::private`).
        let mut query = read.find::<Row>();
        if let Some(status) = status {
            query = query.filter(Row::STATUS.eq(status.as_str().to_owned()));
        }
        if let Some(address) = address {
            let hashes = self.recipient_hashes(tenant, &address).await?;
            query = query.filter(Row::RECIPIENT_HASH.is_in(hashes));
        }
        if let Some(since) = filter.since {
            query = query.filter(Row::ID.gte(v7_bound(since, false)));
        }
        if let Some(until) = filter.until {
            // Mili giây của `until` không tính (thư vào hàng TRƯỚC lúc này).
            query = query.filter(Row::ID.lt(v7_bound(until, false)));
        }
        query.page(Row::ID, page).await
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Row, Error> {
        principal.require(&MESSAGES_READ)?;
        tenant
            .db()
            .read()
            .find::<Row>()
            .filter(Row::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))
    }
}

/// Xoá dòng vào hàng quá `retention_days` ngày của mọi khách trên database của `sweep`, theo lô.
async fn cleanup(retention_days: u32, sweep: AllTenants<'_>, at: Timestamp) -> Result<u64, Error> {
    let cutoff = at - Duration::from_hours(24 * i64::from(retention_days));
    let mut deleted = 0;
    loop {
        // `read_latest`: bản sao đọc trễ thì lô sau trả lại đúng các dòng vừa xoá, vòng lặp không dừng.
        let ids: Vec<(Uuid,)> = sweep
            .read_latest()
            .find::<Row>()
            .filter(Row::CREATED_AT.lt(cutoff))
            .select((Row::ID,))
            .limit(CLEANUP_BATCH)
            .all()
            .await?;
        if ids.is_empty() {
            break;
        }
        let transaction = sweep.begin_write().await?;
        deleted += transaction
            .delete::<Row>()
            .filter(Row::ID.is_in(ids.into_iter().map(|(id,)| id)))
            .exec()
            .await?;
        transaction.commit().await?;
    }
    Ok(deleted)
}

/// Loại job dọn hằng ngày.
pub(crate) const CLEANUP: &str = "mail.messages_cleanup";

/// Lịch dọn chạy theo database (không có khách): xoá dòng quá hạn của mọi khách trên database đó.
pub(crate) const SWEEP_RETENTION: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "mail.messages_retention",
        "Delete the mail log rows (masked recipients), the left-over mail with a private recipient and its expired \
         address blocks, of every tenant past their keep time.",
    );

/// Job dọn nhật ký thư theo hạn giữ — lúc module bật, và lúc tắt (chỉ cần số ngày giữ): ngày giữ nhật ký, ngày giữ
/// sổ dội (cho dấu chặn thư riêng tư).
pub(crate) struct Cleanup(pub u32, pub u32);

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&SWEEP_RETENTION)?;
        // Thư riêng tư mà job không kịp xoá, dấu chặn quá hạn: cùng lịch dọn, chạy cả khi phần nhật ký lỗi.
        let forgotten = crate::private::sweep(
            job.sweep_all_tenants(&SWEEP_RETENTION)?,
            Timestamp::now(),
            self.0,
            self.1,
        )
        .await;
        let deleted = cleanup(self.0, sweep, Timestamp::now()).await;
        let (forgotten, deleted) = (forgotten?, deleted?);
        tracing::info!(
            deleted,
            forgotten,
            "mail log rows and private recipients past their keep time deleted"
        );
        Ok(())
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn che_nguoi_nhan_va_mau() {
        assert_eq!(mask("ada.lovelace@example.com"), "a***@example.com");
        assert_eq!(mask("x@example.com"), "x***@example.com");
        assert_eq!(mask("nope"), "***");
        assert_eq!(
            template_of(Some("auth.password_reset:123")).as_deref(),
            Some("auth.password_reset")
        );
        assert_eq!(template_of(None), None);
        assert_eq!(clean_code("550 5.1.1").as_deref(), Some("550 5.1.1"));
        assert_eq!(clean_code("550 5.1.1 <ada@example.com>: no such user"), None);
        assert_eq!(clean_code("abuse;\n DROP").as_deref(), Some("abuse DROP"));
        assert_eq!(clean_code("x".repeat(50).as_str()).map(|code| code.len()), Some(20));
        assert_eq!(clean_code("  "), None);
    }

    #[test]
    fn can_uuid_v7_theo_thoi_gian() {
        let at = Timestamp::now();
        let id = Uuid::now_v7();
        assert!(v7_bound(at - Duration::from_secs(1), false) <= id);
        assert!(id <= v7_bound(Timestamp::now() + Duration::from_secs(1), true));
        assert!(v7_bound(at, false) < v7_bound(at, true));
        assert_eq!(Status::parse("waiting"), Some(Status::Waiting));
        assert_eq!(Status::parse("nope"), None);
    }
}
