//! Bộ chạy job `mail.send`: gửi một thư cho một người nhận qua [`Transport`] của khách hay của máy chủ.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantSettings};
use autoxide_kernel::unstable::job::Deferred;
use autoxide_kernel::unstable::mail::DELIVERY_FAILED;
use lettre::message::Mailbox;
use serde::Serialize;

use crate::attachments::{Attachments, LoadError, Loaded};
use crate::bounces::Bounces;
use crate::compose::compose;
use crate::messages::{MessageLog, Status};
use crate::rate::SendRate;
use crate::service::SendMail;
use crate::tenant_smtp::{TENANT_FROM, TENANT_SMTP_URL, TENANT_TRANSPORT_TTL};
use crate::transport::{Delivery, Transport};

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
                // Người gửi không còn được gửi thay (tài khoản, key): ghi đúng mã đó, không lẫn với file hỏng.
                let failure = if crate::attachments::revoked(&error) {
                    error.code()
                } else {
                    crate::attachments::UNAVAILABLE
                };
                self.fail(tenant, job.id, failure).await;
                metrics::counter!("mail_attachment_failures_total").increment(1);
                return Ok(());
            }
        };
        let (transport, from) = self.delivery_for(tenant).await?;
        // `Message-ID` mang khách gửi (như token trong link): phản hồi của nhà cung cấp về thư này, qua máy chủ SMTP chung
        // của mọi khách, gán được về đúng khách và đúng thư (`bounces/feedback.rs`).
        let token = mail
            .message_id
            .map(|id| autoxide_kernel::unstable::tenancy::link_token(tenant, &id.to_string()));
        let message = compose(&mail, token, from, to, rcpt, loaded)?;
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
                    // Sổ dội gắn với tài khoản nhận của thư này (nếu bên gửi cho biết): xoá khi tài khoản bị xoá.
                    let user = self.messages.user_of(&transaction, job.id).await?;
                    self.bounces.link_user(&transaction, address, user).await?;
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
