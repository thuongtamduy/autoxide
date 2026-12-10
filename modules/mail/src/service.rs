//! `Mailer` của module: đưa mail vào job queue; job gửi qua [`Transport`].
//!
//! Theo khách: mail xếp hàng trên database của khách gửi nó; job gửi qua máy chủ SMTP và
//! địa chỉ người gửi của khách đó khi khách đã đặt (`mail.connection.smtp.url`,
//! `mail.connection.smtp.from`; tên theo quy ước kết nối đối tác), không thì qua cấu hình chung của máy chủ.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Event, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings};
use autoxide_kernel::unstable::mail::{DELIVERY_FAILED, Mail, Mailer};
use autoxide_kernel::unstable::tenancy::CONNECTION_GROUP;
use lettre::Message;
use lettre::message::header::{HeaderName, HeaderValue};
use lettre::message::{Mailbox, MultiPart, SinglePart};
use serde::{Deserialize, Serialize};

use crate::bounces::Bounces;
use crate::messages::{MessageLog, Status};
use crate::rate::SendRate;
use crate::transport::{Delivery, Transport};
use autoxide_kernel::unstable::job::Deferred;

/// Loại job gửi một mail.
pub(crate) const SEND: &str = "mail.send";

/// Payload của job: chính nội dung mail. Nằm trong `mail_jobs` tới khi job xong và
/// được dọn (7 ngày) — đừng gửi mật khẩu qua mail.
#[derive(Debug, Serialize, Deserialize)]
struct SendMail {
    to: String,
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
}

impl Job for SendMail {
    const KIND: &'static str = SEND;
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
}

impl MailService {
    pub(crate) fn new(queue: JobQueue, bounces: Arc<Bounces>, messages: Arc<MessageLog>) -> Self {
        MailService { queue, bounces, messages }
    }
}

#[autoxide_kernel::async_trait]
impl Mailer for MailService {
    async fn send(&self, tenant: &TenantContext, mail: Mail) -> Result<(), Error> {
        let mut problems = Vec::new();
        if mail.to.parse::<Mailbox>().is_err() {
            problems.push(FieldError::new(
                "to",
                "email",
                "must be a mail address, like `ada@example.com`",
            ));
        }
        if mail.reply_to.as_deref().is_some_and(|reply_to| reply_to.parse::<Mailbox>().is_err()) {
            problems.push(FieldError::new(
                "reply_to",
                "email",
                "must be a mail address, like `ada@example.com`",
            ));
        }
        problems.extend(mail.header_problems());
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Địa chỉ đang chặn ở khách này: không xếp hàng, để dấu vết trên sổ dội; trả `Ok` như thường để API
        // (quên mật khẩu…) không để lộ địa chỉ nào bị chặn.
        if let Some(address) = crate::bounces::address_of(&mail.to)
            && self.bounces.skip_if_suppressed(tenant, &address, mail.dedupe_key.as_deref()).await?
        {
            // Nhật ký: một dòng `skipped` (thư không vào hàng). Lỗi chỉ ghi log: bên gọi (quên mật khẩu) không được nhận
            // lỗi riêng cho địa chỉ bị chặn.
            if let Err(error) =
                self.messages.skipped(tenant, &mail.to, mail.dedupe_key.as_deref()).await
            {
                tracing::warn!(error = %error, "mail log not updated for a skipped mail");
            }
            return Ok(());
        }
        // Khoá chống trùng của bên gửi thành `unique_key` của job: chạy lại không gửi hai lần.
        let mut options = EnqueueOptions::default();
        if let Some(key) = &mail.dedupe_key {
            options = options.unique_key(format!("mail:{key}"));
        }
        // Dòng nhật ký tính trước khi mở transaction (mã băm người nhận đọc khoá của khách).
        let entry = self
            .messages
            .entry(tenant, &mail.to, mail.dedupe_key.as_deref(), Status::Queued)
            .await?;
        let job = SendMail {
            to: mail.to,
            subject: mail.subject,
            text: mail.text,
            html: mail.html,
            reply_to: mail.reply_to,
            headers: mail.headers,
            dedupe_key: mail.dedupe_key,
        };
        let transaction = tenant.db().begin_write().await?;
        let id = self.queue.enqueue(&transaction, tenant, &job, options).await?;
        // Nhật ký: dòng của thư mang ID của job, cùng transaction (không có thư mà thiếu dòng, hay ngược lại). Khoá
        // chống trùng đã có thư: không job mới, không dòng mới.
        if let Some(id) = id {
            self.messages.record(&transaction, tenant, id, entry).await?;
        }
        transaction.commit().await?;
        // Không ghi địa chỉ hay nội dung vào log: chỉ ID của job.
        tracing::info!(job_id = ?id, "mail queued");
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
    /// Kết nối SMTP riêng của khách, theo URL: dựng một lần (đã phân giải IP), dùng lại (pool của
    /// lettre) tới hết [`TENANT_TRANSPORT_TTL`].
    tenant_transports: Mutex<HashMap<String, (Instant, Arc<Transport>)>>,
}

impl Sender {
    /// `server`: đường gửi và người gửi của máy chủ (khi khách không đặt SMTP riêng).
    pub(crate) fn new(
        server: (Arc<Transport>, Mailbox),
        outbox: Outbox,
        settings: Arc<dyn TenantSettings>,
        bounces: Arc<Bounces>,
        allow_private_networks: bool,
        rate: SendRate,
        messages: Arc<MessageLog>,
    ) -> Self {
        let (transport, from) = server;
        Sender {
            transport,
            from,
            outbox,
            settings,
            bounces,
            allow_private_networks,
            rate,
            messages,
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
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a mail job must belong to a tenant"))?;
        // Kiểm chặn lại lúc gửi: địa chỉ có thể bị chặn sau khi thư vào hàng đợi (đợt gửi hàng loạt mà các thư đầu
        // dội cứng; thư chờ thử lại). Một câu đọc theo index của sổ dội.
        if let Some(address) = crate::bounces::address_of(&mail.to)
            && self.bounces.skip_if_suppressed(tenant, &address, mail.dedupe_key.as_deref()).await?
        {
            self.note(tenant, job.id, Status::Skipped, None).await;
            return Ok(());
        }
        // Hạn mức của khách (sau bước chặn: thư bị bỏ không tốn lượt). Hết lượt: lỗi `Deferred`, worker đưa thư về
        // hàng đợi tới lúc cửa sổ đếm mở lại mà không tính lần thử. Lượt đã lấy vẫn tính khi gửi lỗi (máy chủ SMTP đã
        // nhận một lần thử) — đếm dư chỉ làm chậm hơn, không bao giờ vượt mức.
        if let Err(error) = self.rate.take(tenant).await {
            if Deferred::of(&error).is_some() {
                self.note(tenant, job.id, Status::Waiting, None).await;
            }
            return Err(error);
        }
        let (transport, from) = self.delivery_for(tenant).await?;
        let mut builder = Message::builder().from(from).to(to).subject(mail.subject);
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
        let message = match mail.html {
            Some(html) => builder.multipart(MultiPart::alternative_plain_html(mail.text, html)),
            None => builder.singlepart(SinglePart::plain(mail.text)),
        }
        .map_err(|error| Error::internal(format!("cannot build the mail: {error}")))?;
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
                let address = crate::bounces::address_of(&mail.to);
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
                    to: mail.to,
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
