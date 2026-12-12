//! `Mailer` của module: đưa mail vào job queue; job gửi qua [`Transport`].
//!
//! Theo khách: mail xếp hàng trên database của khách gửi nó; job gửi qua máy chủ SMTP và
//! địa chỉ người gửi của khách đó khi khách đã đặt (`mail.connection.smtp.url`,
//! `mail.connection.smtp.from`; tên theo quy ước kết nối đối tác), không thì qua cấu hình chung của máy chủ.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autoxide_kernel::access::PrincipalSnapshot;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Event, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings};
use autoxide_kernel::unstable::mail::{DELIVERY_FAILED, Mail, MailPriority, Mailer};
use autoxide_kernel::unstable::tenancy::CONNECTION_GROUP;
use lettre::Message;
use lettre::address::Envelope;
use lettre::message::header::ContentType;
use lettre::message::header::{HeaderName, HeaderValue};
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use serde::{Deserialize, Serialize};

use crate::attachments::{Attachments, LoadError, Loaded};
use crate::bounces::Bounces;
use crate::config::Limits;
use crate::messages::{MessageLog, Status};
use crate::rate::SendRate;
use crate::transport::{Delivery, Transport};
use autoxide_kernel::unstable::job::Deferred;

/// Loại job gửi một mail.
pub(crate) const SEND: &str = "mail.send";

/// Payload của job: chính nội dung mail, cho MỘT người nhận. Nằm trong `mail_jobs` tới khi job xong và
/// được dọn (7 ngày) — đừng gửi mật khẩu qua mail.
///
/// Thư có cc / bcc thành một job cho mỗi người nhận (cùng nội dung, cùng header `To` / `Cc`, khác người nhận trong
/// envelope SMTP `rcpt`): mỗi người nhận được gửi, thử lại, tính hạn mức, ghi nhật ký và ghi sổ dội riêng — một địa chỉ
/// cc hỏng không làm thư tới `to` thất bại, và lỗi dội gán đúng địa chỉ. Địa chỉ bcc chỉ có trong `rcpt` của job của
/// chính nó, không bao giờ trong header nào.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SendMail {
    to: String,
    /// Header `Cc` (mọi người nhận đều thấy).
    #[serde(default)]
    cc: Vec<String>,
    /// Người nhận của job này (envelope SMTP); `None`: `to` (job xếp hàng trước khi có cc / bcc).
    #[serde(default)]
    rcpt: Option<String>,
    /// `to`, `cc` hay `bcc`: `rcpt` là người nhận nào của thư.
    #[serde(default)]
    copy: Option<String>,
    /// ID file của module `files`.
    #[serde(default)]
    attachments: Vec<uuid::Uuid>,
    /// Người gửi: đính kèm đọc bằng quyền của họ (kiểm lại lúc gửi). Chỉ có khi có đính kèm.
    #[serde(default)]
    on_behalf_of: Option<PrincipalSnapshot>,
    /// Message-ID chung của mọi bản của thư; `None`: job cũ, `lettre` tự sinh.
    #[serde(default)]
    message_id: Option<uuid::Uuid>,
    subject: String,
    text: String,
    html: Option<String>,
    // `serde(default)`: job xếp hàng trước khi có các trường này vẫn đọc được.
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default)]
    dedupe_key: Option<String>,
    /// Thư tài khoản (`MailPriority::Account`): ngân sách gửi riêng.
    #[serde(default)]
    account: bool,
}

impl Job for SendMail {
    const KIND: &'static str = SEND;
}

impl SendMail {
    /// Người nhận của job này.
    fn recipient(&self) -> &str {
        self.rcpt.as_deref().unwrap_or(&self.to)
    }

    fn copy(&self) -> Role {
        Role::parse(self.copy.as_deref())
    }
}

/// Người nhận là `to`, `cc` hay `bcc` của thư.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    To,
    Cc,
    Bcc,
}

impl Role {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Role::To => "to",
            Role::Cc => "cc",
            Role::Bcc => "bcc",
        }
    }

    fn parse(raw: Option<&str>) -> Role {
        match raw {
            Some("cc") => Role::Cc,
            Some("bcc") => Role::Bcc,
            _ => Role::To,
        }
    }
}

// Event [`DELIVERY_FAILED`]: máy chủ nhận từ chối hẳn một mail.
/// Payload of `mail.delivery_failed`: a mail refused for good because of its recipient.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DeliveryFailed {
    /// The recipient address.
    to: String,
    /// The sender's deduplication key, if it gave one.
    dedupe_key: Option<String>,
    /// The SMTP reply code.
    code: String,
    /// The enhanced status code (RFC 3463), e.g. `5.1.1`; `null` when the server sent none.
    enhanced: Option<String>,
    /// Whether the address itself does not work (5.1.1, 5.1.2, 5.1.3, 5.1.6, 5.1.10): stop mailing it only when
    /// `true`.
    hard: bool,
    /// Which recipient of the mail `to` was: `to`, `cc` or `bcc`.
    copy: String,
}

impl Event for DeliveryFailed {
    const NAME: &'static str = DELIVERY_FAILED;
}

/// Máy chủ SMTP riêng của khách (URL có mật khẩu: lưu mã hoá, không bao giờ trả ra).
pub(crate) const TENANT_SMTP_URL: TenantSetting = TenantSetting::new(
    "mail.connection.smtp.url",
    "SMTP server this tenant's mail goes through, like `smtps://user:password@smtp.example.com`; \
     unset: the server's own (`AUTOXIDE_MAIL_SMTP_URL`).",
)
.secret()
.group(CONNECTION_GROUP)
.checked(check_smtp_url);

/// Nước của máy chủ SMTP riêng của khách (sổ bên xử lý dữ liệu).
pub(crate) const TENANT_SMTP_COUNTRY: TenantSetting = TenantSetting::new(
    "mail.connection.smtp.country",
    "Country (ISO 3166-1 alpha-2, like `VN`) of the company that runs this tenant's own SMTP server \
     (`mail.connection.smtp.url`), or of its servers when they are in another country; shown in the register of \
     data processors and transfers abroad.",
)
.group(CONNECTION_GROUP)
.checked(check_country);

fn check_country(raw: &str) -> Result<(), FieldError> {
    autoxide_kernel::unstable::tenancy::parse_country(raw, "value").map(|_| ()).map_err(|_| {
        FieldError::new(
            "value",
            "invalid",
            "must be a two-letter ISO 3166-1 country code, like `VN`",
        )
    })
}

/// `AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS` cho bộ kiểm LÚC LƯU: bộ kiểm cấu hình của khách là con trỏ
/// hàm (không mang trạng thái) nên đọc cờ ở đây, đặt lúc module khởi động. Chỉ bật, không tắt lại
/// (một process chạy một module `mail`; test chạy song song không giẫm nhau). Lúc KẾT NỐI dùng cờ
/// của chính [`Sender`].
static ALLOW_PRIVATE_NETWORKS: AtomicBool = AtomicBool::new(false);

pub(crate) fn allow_private_networks(allow: bool) {
    ALLOW_PRIVATE_NETWORKS.fetch_or(allow, Ordering::Relaxed);
}

fn private_allowed() -> bool {
    ALLOW_PRIVATE_NETWORKS.load(Ordering::Relaxed)
}

/// Kiểm lúc khách lưu: `smtp://` / `smtps://`, host không bị biết trước là
/// nội bộ. Tên miền được kiểm lại lúc kết nối ([`Transport::tenant_smtp`]).
fn check_smtp_url(raw: &str) -> Result<(), FieldError> {
    autoxide_kernel::unstable::net::check_target_url(
        raw,
        &crate::transport::SCHEMES,
        private_allowed(),
    )
    .map(|_| ())
}

/// Kết nối SMTP riêng của khách được dùng lại chừng này rồi phân giải lại (IP của máy chủ có thể đổi).
const TENANT_TRANSPORT_TTL: Duration = Duration::from_secs(600);

/// Người gửi riêng của khách. Cùng nhóm kết nối: địa chỉ gửi đi kèm tài khoản SMTP (tên miền của
/// nó phải được máy chủ SMTP cho gửi).
pub(crate) const TENANT_FROM: TenantSetting = TenantSetting::new(
    "mail.connection.smtp.from",
    "Sender of this tenant's mail through its own SMTP server (`mail.connection.smtp.url`), like \
     `Shop <no-reply@shop.example>`; its domain must be allowed to send through that server. Unset, or \
     without the tenant's own SMTP server: the server's own (`AUTOXIDE_MAIL_FROM`).",
)
.group(CONNECTION_GROUP)
.checked(check_mailbox);

/// Kiểm lúc khách lưu: một hộp thư đọc được. Giá trị khác từng được lưu rồi làm mọi thư của khách lỗi lúc gửi.
fn check_mailbox(raw: &str) -> Result<(), FieldError> {
    raw.trim().parse::<Mailbox>().map(|_| ()).map_err(|_| {
        FieldError::new(
            "value",
            "email",
            "must be a mailbox, like `Shop <no-reply@shop.example>` or `no-reply@shop.example`",
        )
    })
}

pub(crate) struct MailService {
    queue: JobQueue,
    /// Sổ dội: thư tới địa chỉ đang chặn không xếp hàng.
    bounces: Arc<Bounces>,
    /// Nhật ký từng thư.
    messages: Arc<MessageLog>,
    attachments: Arc<Attachments>,
    limits: Limits,
}

impl MailService {
    pub(crate) fn new(
        queue: JobQueue,
        bounces: Arc<Bounces>,
        messages: Arc<MessageLog>,
        attachments: Arc<Attachments>,
        limits: Limits,
    ) -> Self {
        MailService { queue, bounces, messages, attachments, limits }
    }
}

/// Một địa chỉ đọc được và không mang ký tự xuống dòng (chống chèn header: `lettre` cũng từ chối, đây là lớp thứ hai).
fn mailbox_ok(raw: &str) -> bool {
    if raw.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return false;
    }
    // Địa chỉ `lettre` đọc ra phải là địa chỉ thường theo luật email của kernel (không local part trong nháy, không ký
    // tự đặc biệt): lớp cách ly sandbox và sổ dội tách địa chỉ theo cùng luật đó, nên mọi lớp hiểu MỘT địa chỉ như nhau.
    raw.parse::<Mailbox>().is_ok_and(|mailbox| {
        let email = autoxide_kernel::unstable::email::normalize(mailbox.email.as_ref());
        autoxide_kernel::unstable::email::is_valid(&email)
    })
}

/// Khoá chống trùng của job cho người nhận `address` (đã chuẩn hoá) của thư có khoá `key`: `to` giữ khoá cũ
/// `mail:{key}`; người nhận khác thêm mã băm địa chỉ (không theo tên hiển thị, không đổi khi người đó chuyển giữa cc
/// và bcc: gửi lại cùng thư không gửi lần hai; chuyển giữa `to` và cc / bcc thì là khoá khác). Khoá dài thì băm cả khoá, để không vượt 200 ký tự của job queue.
fn unique_key(key: &str, role: Role, address: &str) -> String {
    use sha2::Digest as _;
    let short = |text: &str| -> String {
        sha2::Sha256::digest(text.as_bytes())
            .iter()
            .take(12)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    // `to` giữ đúng khoá cũ khi vừa (`mail:` + key ≤ 200): job cũ đang trong hàng vẫn chặn trùng được.
    let head =
        |limit: usize| if key.len() > limit { format!("#{}", short(key)) } else { key.to_owned() };
    match role {
        Role::To => format!("mail:{}", head(195)),
        _ => format!("mail:{}:{}", head(150), short(address)),
    }
}

fn not_an_address(field: String) -> FieldError {
    FieldError::new(field, "email", "must be a mail address, like `ada@example.com`")
}

/// Thư đã kiểm: người nhận đã bỏ trùng (theo thứ tự `to`, `cc`, `bcc`) và ID file đã bỏ trùng.
struct Checked {
    recipients: Vec<(Role, String)>,
    attachments: Vec<uuid::Uuid>,
}

impl MailService {
    /// Mọi kiểm tra của [`Mailer::send`] trước khi xếp hàng: địa chỉ, header, giới hạn số người nhận / số file, người
    /// gửi khi có đính kèm, rồi quyền xem và tổng dung lượng file (đọc qua module `files`, ngoài transaction). Dùng
    /// chung cho `send` và [`api::MailCheck`](crate::api::MailCheck): một chỗ giữ luật.
    async fn checked(&self, tenant: &TenantContext, mail: &Mail) -> Result<Checked, Error> {
        let mut problems = Vec::new();
        if !mailbox_ok(&mail.to) {
            problems.push(not_an_address("to".to_owned()));
        }
        for (field, list) in [("cc", &mail.cc), ("bcc", &mail.bcc)] {
            for (index, address) in list.iter().enumerate() {
                if !mailbox_ok(address) {
                    problems.push(not_an_address(format!("{field}[{index}]")));
                }
            }
        }
        if mail.reply_to.as_deref().is_some_and(|reply_to| !mailbox_ok(reply_to)) {
            problems.push(not_an_address("reply_to".to_owned()));
        }
        problems.extend(mail.header_problems());
        // Mỗi địa chỉ một lần, ưu tiên `to` rồi `cc` rồi `bcc`: trùng thì bỏ bản sau (một địa chỉ vừa cc vừa bcc nhận một
        // thư, và vẫn hiện trong `Cc` như người gọi đã cho mọi người thấy).
        let mut seen = std::collections::HashSet::new();
        let mut recipients: Vec<(Role, String)> = Vec::new();
        for (copy, list) in [
            (Role::To, std::slice::from_ref(&mail.to)),
            (Role::Cc, mail.cc.as_slice()),
            (Role::Bcc, mail.bcc.as_slice()),
        ] {
            for raw in list {
                let key =
                    crate::bounces::address_of(raw).unwrap_or_else(|| raw.trim().to_lowercase());
                if seen.insert(key) {
                    recipients.push((copy, raw.trim().to_owned()));
                }
            }
        }
        if recipients.len() > self.limits.recipients {
            let field = if !mail.bcc.is_empty() {
                "bcc"
            } else if !mail.cc.is_empty() {
                "cc"
            } else {
                "to"
            };
            problems.push(
                FieldError::new(
                    field,
                    "too_many",
                    "`to`, `cc` and `bcc` together must name at most {max} addresses",
                )
                .with_param("max", self.limits.recipients),
            );
        }
        let mut attachments: Vec<uuid::Uuid> = Vec::new();
        for id in &mail.attachments {
            if !attachments.contains(id) {
                attachments.push(*id);
            }
        }
        if attachments.len() > self.limits.attachments {
            problems.push(
                FieldError::new("attachments", "too_many", "must name at most {max} files")
                    .with_param("max", self.limits.attachments),
            );
        }
        if !attachments.is_empty() && mail.on_behalf_of.is_none() {
            problems.push(FieldError::new(
                "attachments",
                "caller_required",
                "need the person sending the mail (`on_behalf_of`), whose rights the files are read with",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Đính kèm: kiểm quyền xem và dung lượng TRƯỚC khi mở transaction ghi (đọc qua module `files`).
        if let Some(snapshot) = &mail.on_behalf_of
            && !attachments.is_empty()
        {
            self.attachments.check(tenant, snapshot, &attachments).await?;
        }
        Ok(Checked { recipients, attachments })
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::MailCheck for MailService {
    async fn check(&self, tenant: &TenantContext, mail: &Mail) -> Result<(), Error> {
        self.checked(tenant, mail).await.map(|_| ())
    }
}

#[autoxide_kernel::async_trait]
impl Mailer for MailService {
    async fn send(&self, tenant: &TenantContext, mail: Mail) -> Result<(), Error> {
        let Checked { recipients, attachments } = self.checked(tenant, &mail).await?;
        // Header `Cc`: danh sách ĐÃ bỏ trùng (đúng các địa chỉ được đếm vào giới hạn), không phải danh sách gốc.
        let cc_header: Vec<String> = recipients
            .iter()
            .filter(|(role, _)| *role == Role::Cc)
            .map(|(_, address)| address.clone())
            .collect();
        let dedupe = mail.dedupe_key.as_deref();
        // Một Message-ID cho mọi bản của thư: trả lời từ người nhận nào cũng nối vào cùng một luồng.
        let message_id = uuid::Uuid::now_v7();
        let on_behalf_of = if attachments.is_empty() { None } else { mail.on_behalf_of.clone() };
        let mut jobs = Vec::new();
        for (copy, recipient) in recipients {
            // Địa chỉ đang chặn ở khách này: người nhận đó không nhận (để dấu vết trên sổ dội và nhật ký); người nhận khác
            // vẫn nhận. Trả `Ok` như thường để API (quên mật khẩu…) không để lộ địa chỉ nào bị chặn.
            if let Some(address) = crate::bounces::address_of(&recipient)
                && self.bounces.skip_if_suppressed(tenant, &address, dedupe).await?
            {
                // Lỗi chỉ ghi log: bên gọi không được nhận lỗi riêng cho địa chỉ bị chặn.
                if let Err(error) = self.messages.skipped(tenant, &recipient, dedupe, copy).await {
                    tracing::warn!(error = %error, "mail log not updated for a skipped mail");
                }
                continue;
            }
            // Khoá chống trùng của bên gửi thành `unique_key` của job: chạy lại không gửi hai lần — cho từng người nhận.
            let mut options = EnqueueOptions::default();
            if let Some(key) = dedupe {
                let address = crate::bounces::address_of(&recipient).unwrap_or_default();
                options = options.unique_key(unique_key(key, copy, &address));
            }
            // Dòng nhật ký tính trước khi mở transaction (mã băm người nhận đọc khoá của khách).
            let entry =
                self.messages.entry(tenant, &recipient, dedupe, Status::Queued, copy).await?;
            let job = SendMail {
                to: mail.to.trim().to_owned(),
                cc: cc_header.clone(),
                rcpt: Some(recipient),
                copy: Some(copy.as_str().to_owned()),
                subject: mail.subject.clone(),
                text: mail.text.clone(),
                html: mail.html.clone(),
                reply_to: mail.reply_to.clone(),
                // `List-Unsubscribe*` dựng cho `to`: bản cc / bcc không mang, để hộp thư của họ (một chạm huỷ đăng ký)
                // không huỷ thay người `to`.
                headers: mail
                    .headers
                    .iter()
                    .filter(|(name, _)| {
                        copy == Role::To
                            || !name.to_ascii_lowercase().starts_with("list-unsubscribe")
                    })
                    .cloned()
                    .collect(),
                dedupe_key: mail.dedupe_key.clone(),
                attachments: attachments.clone(),
                on_behalf_of: on_behalf_of.clone(),
                message_id: Some(message_id),
                account: mail.priority == MailPriority::Account,
            };
            jobs.push((job, options, entry));
        }
        if jobs.is_empty() {
            return Ok(());
        }
        let transaction = tenant.db().begin_write().await?;
        let mut ids = Vec::new();
        for (job, options, entry) in jobs {
            let id = self.queue.enqueue(&transaction, tenant, &job, options).await?;
            // Nhật ký: dòng của thư mang ID của job, cùng transaction (không có thư mà thiếu dòng, hay ngược lại). Khoá
            // chống trùng đã có thư: không job mới, không dòng mới.
            if let Some(id) = id {
                self.messages.record(&transaction, tenant, id, entry).await?;
                ids.push(id);
            }
        }
        transaction.commit().await?;
        // Không ghi địa chỉ hay nội dung vào log: chỉ ID của job.
        tracing::info!(job_ids = ?ids, "mail queued");
        Ok(())
    }
}

/// Kết nối SMTP (của khách, hay của máy chủ) trong sổ kết nối ra ngoài của kernel.
pub(crate) const CONNECTION: &str = "mail.connection.smtp";

/// Bộ chạy job gửi mail.
pub(crate) struct Sender {
    transport: Arc<Transport>,
    from: Mailbox,
    outbox: Outbox,
    settings: Arc<dyn TenantSettings>,
    bounces: Arc<Bounces>,
    /// `AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS`.
    allow_private_networks: bool,
    /// Hạn mức gửi theo khách: hết lượt thì thư chờ trong hàng đợi.
    rate: SendRate,
    /// Nhật ký từng thư: job đổi trạng thái dòng của nó.
    messages: Arc<MessageLog>,
    /// Đọc đính kèm lúc gửi, bằng quyền hiện tại của người gửi.
    attachments: Arc<Attachments>,
    /// Kết nối SMTP riêng của khách, theo URL: dựng một lần (đã phân giải IP), dùng lại (pool của
    /// lettre) tới hết [`TENANT_TRANSPORT_TTL`].
    tenant_transports: Mutex<HashMap<String, (Instant, Arc<Transport>)>>,
}

impl Sender {
    /// `server`: đường gửi và người gửi của máy chủ (khi khách không đặt SMTP riêng). `records`: nhật ký thư và bộ
    /// đọc đính kèm.
    pub(crate) fn new(
        server: (Arc<Transport>, Mailbox),
        outbox: Outbox,
        settings: Arc<dyn TenantSettings>,
        bounces: Arc<Bounces>,
        allow_private_networks: bool,
        rate: SendRate,
        records: (Arc<MessageLog>, Arc<Attachments>),
    ) -> Self {
        let (transport, from) = server;
        let (messages, attachments) = records;
        Sender {
            transport,
            from,
            outbox,
            settings,
            bounces,
            allow_private_networks,
            rate,
            messages,
            attachments,
            tenant_transports: Mutex::new(HashMap::new()),
        }
    }

    /// Đường gửi và người gửi của `tenant`: của riêng khách khi đã đặt, không thì của máy chủ.
    async fn delivery_for(
        &self,
        tenant: &TenantContext,
    ) -> Result<(Arc<Transport>, Mailbox), Error> {
        // Người gửi riêng chỉ đi cùng máy chủ SMTP riêng của khách: qua máy chủ của người vận hành, một khách tự đặt
        // `From` thì gửi được thư mang địa chỉ bất kỳ — kể cả tên miền của người vận hành, mà máy chủ đó ký hợp lệ.
        let Some(url) = self.settings.get(tenant, &TENANT_SMTP_URL).await? else {
            return Ok((self.transport.clone(), self.from.clone()));
        };
        let from = match self.settings.get(tenant, &TENANT_FROM).await? {
            Some(value) => value.as_str().trim().parse::<Mailbox>().map_err(|error| {
                Error::internal(format!(
                    "tenant setting `{}` is not a mailbox: {error}",
                    TENANT_FROM.name()
                ))
            })?,
            None => self.from.clone(),
        };
        // Khoá chỉ giữ trong lúc tra / thêm vào bảng (không qua `await`); lỗi khoá (một thread
        // khác đã panic) thì dựng kết nối mới, không dùng bảng.
        if let Ok(cache) = self.tenant_transports.lock()
            && let Some((built, found)) = cache.get(url.as_str())
            && built.elapsed() < TENANT_TRANSPORT_TTL
        {
            return Ok((found.clone(), from));
        }
        let transport = Transport::tenant_smtp(url.as_str(), self.allow_private_networks)
            .await
            .map_err(smtp_unreachable)?;
        let transport = Arc::new(transport);
        if let Ok(mut cache) = self.tenant_transports.lock() {
            cache.insert(url.as_str().to_owned(), (Instant::now(), transport.clone()));
        }
        Ok((transport, from))
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for Sender {
    /// Hết lần thử (hay worker dừng giữa lần cuối): thư `failed` trong nhật ký.
    async fn gave_up(&self, job: &JobContext, _error: &str) {
        if let Some(tenant) = &job.tenant {
            self.note(tenant, job.id, Status::Failed, None).await;
        }
    }

    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let mail: SendMail =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let to: Mailbox = mail.to.parse().map_err(|error| {
            Error::internal(format!("the recipient address is invalid: {error}"))
        })?;
        let recipient = mail.recipient().to_owned();
        let copy = mail.copy();
        let rcpt: Mailbox = recipient.parse().map_err(|error| {
            Error::internal(format!("the recipient address is invalid: {error}"))
        })?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a mail job must belong to a tenant"))?;
        // Kiểm chặn lại lúc gửi: địa chỉ có thể bị chặn sau khi thư vào hàng đợi (đợt gửi hàng loạt mà các thư đầu
        // dội cứng; thư chờ thử lại). Một câu đọc theo index của sổ dội.
        if let Some(address) = crate::bounces::address_of(&recipient)
            && self.bounces.skip_if_suppressed(tenant, &address, mail.dedupe_key.as_deref()).await?
        {
            self.note(tenant, job.id, Status::Skipped, None).await;
            return Ok(());
        }
        // Hạn mức của khách (sau bước chặn: thư bị bỏ không tốn lượt). Hết lượt: lỗi `Deferred`, worker đưa thư về
        // hàng đợi tới lúc cửa sổ đếm mở lại mà không tính lần thử. Lượt đã lấy vẫn tính khi gửi lỗi (máy chủ SMTP đã
        // nhận một lần thử) — đếm dư chỉ làm chậm hơn, không bao giờ vượt mức.
        if let Err(error) = self.rate.take(tenant, mail.account).await {
            if Deferred::of(&error).is_some() {
                self.note(tenant, job.id, Status::Waiting, None).await;
            }
            return Err(error);
        }
        // Đính kèm đọc NGOÀI transaction, bằng quyền hiện tại của người gửi. Lỗi vĩnh viễn (file đã xoá, không còn xem
        // được, người gửi không còn): thư thất bại có mã, không thử lại. Lỗi tạm (chưa quét xong, kho lưu lỗi): thử lại.
        let loaded = match self.load_attachments(tenant, &mail).await {
            Ok(loaded) => loaded,
            Err(LoadError::Temporary(error)) => {
                self.note(tenant, job.id, Status::Queued, None).await;
                return Err(error);
            }
            Err(LoadError::Permanent(error)) => {
                tracing::warn!(job_id = %job.id, code = error.code(), "mail not sent: an attachment cannot be read");
                self.fail(tenant, job.id, crate::attachments::UNAVAILABLE).await;
                metrics::counter!("mail_attachment_failures_total").increment(1);
                return Ok(());
            }
        };
        let (transport, from) = self.delivery_for(tenant).await?;
        let message = compose(&mail, from, to, rcpt, loaded)?;
        // Ghi lần dùng của kết nối SMTP: người quản trị thấy lỗi cuối mà không đọc log.
        let delivered = transport.deliver(message).await;
        let error = delivered.as_ref().err().map(|failed| failed.public.clone());
        autoxide_kernel::unstable::connections::ConnectionStatus
            .record(tenant, CONNECTION, error.as_deref())
            .await;
        let delivery = match delivered {
            Ok(delivery) => delivery,
            Err(failed) => {
                // Lỗi tạm thời (job thử lại): thư từng chờ hạn mức thì không còn "đang chờ hạn mức" nữa.
                self.note(tenant, job.id, Status::Queued, None).await;
                return Err(*failed.error);
            }
        };
        match delivery {
            Delivery::Sent => {
                tracing::info!(job_id = %job.id, "mail sent");
                self.note(tenant, job.id, Status::Sent, None).await;
            }
            // Lỗi vĩnh viễn: thử lại vô ích. Báo cho module khác qua event, rồi xong job.
            Delivery::Rejected { code, enhanced } => {
                tracing::warn!(job_id = %job.id, code = %code, "mail rejected for good by the receiving server");
                let address = crate::bounces::address_of(&recipient);
                let transaction = tenant.db().begin_write().await?;
                // Sổ dội cùng transaction với event: không bao giờ có cái này mà thiếu cái kia.
                // Chỉ mã chắc chắn về NGƯỜI NHẬN mới vào sổ dội (lỗi của bên gửi không làm chặn oan người nhận).
                let hard = crate::bounces::counts_as_hard(enhanced.as_deref());
                if let Some(address) = &address
                    && hard
                {
                    let label = enhanced.as_deref().map_or(code.clone(), |e| format!("{code} {e}"));
                    self.bounces.record_hard(&transaction, tenant, address, &label).await?;
                }
                let event = DeliveryFailed {
                    copy: copy.as_str().to_owned(),
                    to: recipient,
                    dedupe_key: mail.dedupe_key,
                    code,
                    enhanced,
                    hard,
                };
                self.outbox.record(&transaction, tenant, Actor::system(), None, &event).await?;
                // Nhật ký cùng transaction với sổ dội và event.
                self.messages
                    .mark_in(&transaction, job.id, Status::Bounced, Some(&label_of(&event)))
                    .await?;
                transaction.commit().await?;
                metrics::counter!("mail_rejected_total").increment(1);
            }
        }
        Ok(())
    }
}

/// Dựng thư của một job: header `To` / `Cc` như thư gốc, envelope CHỈ có người nhận `rcpt` của job — không bao giờ có
/// header `Bcc` (người nhận bcc chỉ nằm trong envelope của job của chính họ).
fn compose(
    mail: &SendMail,
    from: Mailbox,
    to: Mailbox,
    rcpt: Mailbox,
    loaded: Vec<Loaded>,
) -> Result<Message, Error> {
    let envelope = Envelope::new(Some(from.email.clone()), vec![rcpt.email])
        .map_err(|error| Error::internal(format!("cannot build the envelope: {error}")))?;
    let message_id = mail.message_id.map(|id| format!("<{id}@{}>", from.email.domain()));
    let mut builder = Message::builder()
        .from(from)
        .to(to)
        .subject(mail.subject.clone())
        .envelope(envelope)
        .message_id(message_id);
    for cc in &mail.cc {
        let cc = cc
            .parse()
            .map_err(|error| Error::internal(format!("the cc address is invalid: {error}")))?;
        builder = builder.cc(cc);
    }
    if let Some(reply_to) = &mail.reply_to {
        let reply_to = reply_to.parse().map_err(|error| {
            Error::internal(format!("the reply-to address is invalid: {error}"))
        })?;
        builder = builder.reply_to(reply_to);
    }
    for (name, value) in &mail.headers {
        let name = HeaderName::new_from_ascii(name.clone())
            .map_err(|error| Error::internal(format!("invalid header name: {error}")))?;
        builder = builder.raw_header(HeaderValue::new(name, value.clone()));
    }
    let text = mail.text.clone();
    let body = match &mail.html {
        Some(html) => Ok(MultiPart::alternative_plain_html(text, html.clone())),
        None => Err(SinglePart::plain(text)),
    };
    let built = if loaded.is_empty() {
        match body {
            Ok(alternative) => builder.multipart(alternative),
            Err(plain) => builder.singlepart(plain),
        }
    } else {
        let mut mixed = match body {
            Ok(alternative) => MultiPart::mixed().multipart(alternative),
            Err(plain) => MultiPart::mixed().singlepart(plain),
        };
        for file in loaded {
            mixed = mixed.singlepart(attachment_part(file)?);
        }
        builder.multipart(mixed)
    };
    built.map_err(|error| Error::internal(format!("cannot build the mail: {error}")))
}

/// Phần đính kèm: tên đã làm sạch; Content-Type không đọc được thì `application/octet-stream`.
fn attachment_part(file: Loaded) -> Result<SinglePart, Error> {
    let content_type = ContentType::parse(&file.content_type)
        .or_else(|_| ContentType::parse("application/octet-stream"))
        .map_err(|error| Error::internal(format!("content type: {error}")))?;
    Ok(Attachment::new(file.name).body(file.bytes, content_type))
}

/// Một lần ghi trạng thái vào nhật ký có chừng này.
const NOTE_LIMIT: Duration = Duration::from_secs(5);

/// Mã của máy chủ nhận, vd `550 5.1.1`.
fn label_of(event: &DeliveryFailed) -> String {
    match &event.enhanced {
        Some(enhanced) => format!("{} {enhanced}", event.code),
        None => event.code.clone(),
    }
}

impl Sender {
    async fn load_attachments(
        &self,
        tenant: &TenantContext,
        mail: &SendMail,
    ) -> Result<Vec<Loaded>, LoadError> {
        if mail.attachments.is_empty() {
            return Ok(Vec::new());
        }
        let Some(snapshot) = &mail.on_behalf_of else {
            return Err(LoadError::Permanent(Error::internal("attachments without a sender")));
        };
        self.attachments.load(tenant, snapshot, &mail.attachments).await
    }

    /// Thư `id` thất bại vì phía mình (`failure`: mã lỗi), không thử lại. Lỗi ghi chỉ ghi log, như [`note`](Self::note).
    async fn fail(&self, tenant: &TenantContext, id: uuid::Uuid, failure: &str) {
        let marked = tokio::time::timeout(NOTE_LIMIT, self.messages.fail(tenant, id, failure));
        if let Ok(Err(error)) | Err(error) = marked.await.map_err(|_| Error::internal("timed out"))
        {
            tracing::warn!(job_id = %id, error = %error, "mail log not updated");
        }
    }

    /// Ghi trạng thái mới của thư `id` vào nhật ký. Lỗi chỉ ghi log: thư đã gửi (hay đã hoãn) thì một lần ghi nhật ký
    /// hỏng không được làm job chạy lại — chạy lại là gửi thư lần hai.
    async fn note(
        &self,
        tenant: &TenantContext,
        id: uuid::Uuid,
        status: Status,
        code: Option<&str>,
    ) {
        // Có hạn: ghi chậm (SQLite chờ bên ghi khác) không được đẩy job quá thời hạn — job chạy lại là gửi lại thư.
        let marked = tokio::time::timeout(NOTE_LIMIT, self.messages.mark(tenant, id, status, code));
        if let Ok(Err(error)) | Err(error) = marked.await.map_err(|_| Error::internal("timed out"))
        {
            tracing::warn!(job_id = %id, status = status.as_str(), error = %error, "mail log not updated");
        }
    }
}

fn smtp_unreachable(reason: String) -> Error {
    Error::unavailable("mail.smtp_unreachable", "Cannot use the SMTP server: {reason}.")
        .with_param("reason", reason)
}

/// Thử kết nối SMTP của khách: mở kết nối và gửi NOOP, không gửi thư nào.
#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::connections::ConnectionProbe for Sender {
    fn connection(&self) -> &'static str {
        CONNECTION
    }

    async fn test(&self, tenant: &TenantContext) -> Result<(), Error> {
        let (transport, _) = self.delivery_for(tenant).await?;
        match transport.as_ref() {
            crate::transport::Transport::File(_) => {
                Err(smtp_unreachable("no SMTP server is set; mail is written to files".to_owned()))
            }
            crate::transport::Transport::Smtp(smtp) => match smtp.test_connection().await {
                Ok(true) => Ok(()),
                Ok(false) => Err(smtp_unreachable("it did not answer a NOOP command".to_owned())),
                // Câu chung: không trả lỗi mạng chi tiết.
                Err(error) => Err(smtp_unreachable(crate::transport::describe(&error))),
            },
        }
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn dia_chi_la_bi_tu_choi_va_khoa_chong_trung() {
        assert!(mailbox_ok("Ada <ada@example.com>"));
        assert!(!mailbox_ok("\"<owner@shop.example>\"@evil.com"));
        assert!(!mailbox_ok("ada@example.com\r\nBcc: x@example.com"));
        let long = "k".repeat(400);
        let key = unique_key(&long, Role::Bcc, "ada@example.com");
        assert!(key.len() <= 200, "{key}");
        assert_eq!(unique_key("x:1", Role::To, "ada@example.com"), "mail:x:1");
        assert_eq!(
            unique_key("x:1", Role::Cc, "ada@example.com"),
            unique_key("x:1", Role::Bcc, "ada@example.com")
        );
    }

    #[test]
    fn bcc_chi_o_envelope_khong_o_header() {
        let mail = SendMail {
            to: "Ada <ada@example.com>".to_owned(),
            cc: vec!["bob@example.com".to_owned()],
            rcpt: Some("spy@example.com".to_owned()),
            copy: Some("bcc".to_owned()),
            subject: "Invoice".to_owned(),
            text: "Hello".to_owned(),
            html: None,
            reply_to: None,
            headers: Vec::new(),
            dedupe_key: None,
            attachments: Vec::new(),
            on_behalf_of: None,
            account: false,
            message_id: Some(uuid::Uuid::nil()),
        };
        let loaded = vec![Loaded {
            name: crate::attachments::safe_name("in\r\nBcc: eve@example.com.pdf"),
            content_type: "not a type".to_owned(),
            bytes: b"%PDF".to_vec(),
        }];
        let message = compose(
            &mail,
            "Shop <no-reply@shop.example>".parse().unwrap(),
            mail.to.parse().unwrap(),
            "spy@example.com".parse().unwrap(),
            loaded,
        )
        .unwrap();
        let to: Vec<String> = message.envelope().to().iter().map(ToString::to_string).collect();
        assert_eq!(to, ["spy@example.com"]);
        let text = String::from_utf8(message.formatted()).unwrap();
        assert!(!text.contains("spy@example.com"), "{text}");
        assert!(!text.to_lowercase().contains("\nbcc:"), "{text}");
        assert!(text.contains("Cc: bob@example.com"), "{text}");
        assert!(text.contains("application/octet-stream"), "{text}");
        assert!(
            text.contains("Message-ID: <00000000-0000-0000-0000-000000000000@shop.example>"),
            "{text}"
        );
        assert_eq!((mail.recipient(), mail.copy()), ("spy@example.com", Role::Bcc));
    }
}
