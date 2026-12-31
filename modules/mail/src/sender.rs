//! Bộ chạy job `mail.send`: gửi một thư cho một người nhận qua [`Transport`] của khách hay của máy chủ.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autoxide_auth::api::Users;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::mail::DELIVERY_FAILED;
use autoxide_kernel::module::Later;
use autoxide_kernel::tenancy::{TenantContext, TenantId, TenantSettings};
use autoxide_kernel::unstable::job::Deferred;
use lettre::Address;
use lettre::message::Mailbox;
use serde::Serialize;

use crate::attachments::{Attachments, LoadError, Loaded};
use crate::bounces::Bounces;
use crate::compose::compose;
use crate::messages::{MessageLog, Status};
use crate::outage::{Outages, UNREACHABLE};
use crate::rate::SendRate;
use crate::recheck::{Answer, Rechecks, SENDER_ABSENT};
use crate::service::SendMail;
use crate::tenant_smtp::{TENANT_FROM, TENANT_SMTP_URL, TENANT_TRANSPORT_TTL};
use crate::transport::{Delivery, Transport};

// Event [`DELIVERY_FAILED`]: máy chủ nhận từ chối hẳn một mail.
/// Payload of `mail.delivery_failed`: a mail refused for good because of its recipient.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DeliveryFailed {
    /// The mail in the mail log (`GET /api/v1/mail/messages/{id}`: masked recipient, status). The event never carries
    /// the address itself.
    message_id: uuid::Uuid,
    /// The account the mail was sent to, when the sender said so (`to` recipient only); `null` otherwise.
    user_id: Option<uuid::Uuid>,
    /// The sender's deduplication key, if it gave one.
    dedupe_key: Option<String>,
    /// The SMTP reply code.
    code: String,
    /// The enhanced status code (RFC 3463), e.g. `5.1.1`; `null` when the server sent none.
    enhanced: Option<String>,
    /// Whether the address itself does not work (5.1.1, 5.1.2, 5.1.3, 5.1.6, 5.1.10): stop mailing it only when
    /// `true`.
    hard: bool,
    /// Which recipient of the mail this was: `to`, `cc` or `bcc`.
    copy: String,
}

impl Event for DeliveryFailed {
    const NAME: &'static str = DELIVERY_FAILED;
}

/// Kết nối SMTP (của khách, hay của máy chủ) trong sổ kết nối ra ngoài của kernel.
pub(crate) const CONNECTION: &str = "mail.connection.smtp";

/// Mã lỗi (nhật ký thư, trạng thái kết nối) khi khách đặt máy chủ SMTP riêng mà chưa đặt người gửi riêng.
pub(crate) const SENDER_MISSING: &str = "mail.sender_missing";

/// Đường gửi của một thư: kết nối, người gửi (`From`), người gửi trong envelope SMTP (`MAIL FROM`, nơi thư báo dội về).
pub(crate) struct Route {
    pub(crate) transport: Arc<Transport>,
    pub(crate) from: Mailbox,
    pub(crate) envelope_from: Address,
}

/// Một kết nối SMTP riêng của khách trong bộ đệm.
struct Cached {
    built: Instant,
    /// SHA-256 của URL: URL (có mật khẩu) không nằm làm khoá trong bộ nhớ; khách đổi URL thì không khớp, dựng lại.
    url_hash: String,
    transport: Arc<Transport>,
}

/// Bộ chạy job gửi mail.
pub(crate) struct Sender {
    transport: Arc<Transport>,
    from: Mailbox,
    /// `AUTOXIDE_MAIL_RETURN_PATH`: envelope sender của thư qua máy chủ chung; `None`: địa chỉ của `from`.
    return_path: Option<Address>,
    outbox: Outbox,
    settings: Arc<dyn TenantSettings>,
    bounces: Arc<Bounces>,
    /// `AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS`.
    allow_private_networks: bool,
    /// Hạn mức gửi theo khách: hết lượt thì thư chờ trong hàng đợi.
    rate: Arc<SendRate>,
    /// Module gửi trả lời "thư này còn muốn gửi không".
    rechecks: Rechecks,
    /// Nhật ký từng thư: job đổi trạng thái dòng của nó.
    messages: Arc<MessageLog>,
    /// Đọc đính kèm lúc gửi, bằng quyền hiện tại của người gửi.
    attachments: Arc<Attachments>,
    /// Module tài khoản (`auth` đăng ký sau `mail`): thư đang chờ tới tài khoản đã xoá thì bỏ.
    users: Later<dyn Users>,
    /// Báo khi SMTP riêng của khách hỏng liên tục.
    outages: Outages,
    /// Kết nối SMTP riêng của khách, theo khách: dựng một lần (đã phân giải IP), dùng lại (pool của lettre) tới hết
    /// [`TENANT_TRANSPORT_TTL`]. Mục quá hạn được gỡ mỗi lần thêm mục mới, để kết nối (kèm thông tin đăng nhập) của
    /// URL cũ hay khách đã xoá không nằm lại trong bộ nhớ.
    tenant_transports: Mutex<HashMap<TenantId, Cached>>,
}

impl Sender {
    /// `server`: đường gửi, người gửi và envelope sender (`AUTOXIDE_MAIL_RETURN_PATH`) của máy chủ (khi khách không
    /// đặt SMTP riêng). `records`: nhật ký thư, bộ đọc đính kèm, chỗ hỏi lại module gửi và danh bạ tài khoản.
    pub(crate) fn new(
        server: (Arc<Transport>, Mailbox, Option<Address>),
        outbox: Outbox,
        settings: Arc<dyn TenantSettings>,
        bounces: Arc<Bounces>,
        allow_private_networks: bool,
        rate: Arc<SendRate>,
        records: (Arc<MessageLog>, Arc<Attachments>, Rechecks, Later<dyn Users>),
    ) -> Result<Self, Error> {
        let (transport, from, return_path) = server;
        let (messages, attachments, rechecks, users) = records;
        let outages = Outages::new(outbox.clone(), messages.clone())?;
        Ok(Sender {
            transport,
            from,
            return_path,
            outbox,
            settings,
            bounces,
            allow_private_networks,
            rate,
            rechecks,
            messages,
            attachments,
            users,
            outages,
            tenant_transports: Mutex::new(HashMap::new()),
        })
    }

    /// Đường gửi của `tenant`: của riêng khách khi đã đặt, không thì của máy chủ. Khách đặt máy chủ SMTP riêng mà
    /// chưa đặt người gửi riêng: lỗi [`SENDER_MISSING`] (thử lại vô ích tới khi khách đặt). `private`: thư riêng tư
    /// (`crate::private`) đi máy chủ SMTP chung khi máy chủ có — người đặt `mail.connection.smtp.url` của khách là
    /// người của khách, đọc được người nhận ở log máy chủ SMTP của họ.
    async fn route_for(&self, tenant: &TenantContext, private: bool) -> Result<Route, Error> {
        if self.shared_route(private) {
            return Ok(self.server_route());
        }
        // Người gửi riêng chỉ đi cùng máy chủ SMTP riêng của khách: qua máy chủ của người vận hành, một khách tự đặt
        // `From` thì gửi được thư mang địa chỉ bất kỳ — kể cả tên miền của người vận hành, mà máy chủ đó ký hợp lệ.
        let Some(url) = self.settings.get(tenant, &TENANT_SMTP_URL).await? else {
            return Ok(self.server_route());
        };
        // Không mượn `From` của máy chủ: tên miền của người vận hành qua máy chủ SMTP của khách thì hỏng SPF / DMARC (thư
        // bị từ chối, thử lại tới hết lượt), và là thư mạo tên miền người vận hành.
        let Some(from) = self.settings.get(tenant, &TENANT_FROM).await? else {
            return Err(sender_missing());
        };
        let from = from.as_str().trim().parse::<Mailbox>().map_err(|error| {
            Error::internal(format!(
                "tenant setting `{}` is not a mailbox: {error}",
                TENANT_FROM.name()
            ))
        })?;
        let url_hash = autoxide_kernel::secret::sha256(url.as_str());
        // Khoá chỉ giữ trong lúc tra / thêm vào bảng (không qua `await`); lỗi khoá (một thread
        // khác đã panic) thì dựng kết nối mới, không dùng bảng.
        if let Ok(cache) = self.tenant_transports.lock()
            && let Some(found) = cache.get(&tenant.id())
            && found.url_hash == url_hash
            && found.built.elapsed() < TENANT_TRANSPORT_TTL
        {
            let envelope_from = from.email.clone();
            return Ok(Route { transport: found.transport.clone(), from, envelope_from });
        }
        let transport = Transport::tenant_smtp(url.as_str(), self.allow_private_networks)
            .await
            .map_err(smtp_unreachable)?;
        let transport = Arc::new(transport);
        if let Ok(mut cache) = self.tenant_transports.lock() {
            remember(
                &mut cache,
                tenant.id(),
                Cached { built: Instant::now(), url_hash, transport: transport.clone() },
            );
        }
        let envelope_from = from.email.clone();
        Ok(Route { transport, from, envelope_from })
    }

    /// Thư riêng tư đi máy chủ SMTP chung (máy chủ có SMTP): không qua SMTP của khách, không tính hạn mức của khách.
    fn shared_route(&self, private: bool) -> bool {
        private && matches!(*self.transport, Transport::Smtp(_))
    }

    /// Đường gửi của máy chủ: kết nối, người gửi và envelope sender của người vận hành.
    fn server_route(&self) -> Route {
        let envelope_from = self.return_path.clone().unwrap_or_else(|| self.from.email.clone());
        Route { transport: self.transport.clone(), from: self.from.clone(), envelope_from }
    }
}

/// Thêm (hay thay) kết nối của `tenant` vào bộ đệm, gỡ mọi mục đã quá [`TENANT_TRANSPORT_TTL`]: bộ đệm chỉ giữ khách
/// vừa gửi thư trong khoảng đó.
fn remember(cache: &mut HashMap<TenantId, Cached>, tenant: TenantId, cached: Cached) {
    cache.retain(|_, old| old.built.elapsed() < TENANT_TRANSPORT_TTL);
    cache.insert(tenant, cached);
}

fn sender_missing() -> Error {
    // Mã viết thẳng (không qua hằng): `xtask check` đọc mã lỗi ở chỗ tạo lỗi để kiểm bản dịch.
    Error::unavailable(
        "mail.sender_missing",
        "This tenant sends mail through its own SMTP server (`mail.connection.smtp.url`) but has no sender: set \
         `mail.connection.smtp.from` to an address that server may send from.",
    )
}

#[autoxide_kernel::async_trait]
impl JobHandler for Sender {
    /// Hết lần thử (hay worker dừng giữa lần cuối): thư `failed` trong nhật ký; thư riêng tư (nếu có) bị xoá.
    async fn gave_up(&self, job: &JobContext, _error: &str) {
        if let Some(tenant) = &job.tenant {
            let private =
                job.payload.get("private").and_then(serde_json::Value::as_bool) == Some(true);
            self.note(tenant, job.id, private, Status::Failed, None).await;
            if private {
                self.forget_private(tenant, job.id).await;
            }
        }
    }

    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let mail: SendMail =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a mail job must belong to a tenant"))?;
        if !mail.private {
            return self.deliver(job, tenant, mail).await;
        }
        // Người nhận riêng tư: cả thư ở bảng riêng. Đã bị xoá: thất bại có mã, không gửi.
        let Some(mail) = crate::private::mail(tenant, job.id).await? else {
            tracing::warn!(job_id = %job.id, "mail not sent: its private recipient was already deleted");
            self.fail(job, tenant, true, crate::private::FORGOTTEN).await;
            return Ok(());
        };
        let done = self.deliver(job, tenant, mail).await;
        // Job xong (gửi, dội, bỏ qua, lỗi vĩnh viễn): thư không còn cần. Lỗi (job thử lại) thì giữ.
        if done.is_ok() {
            self.forget_private(tenant, job.id).await;
        }
        done
    }
}

impl Sender {
    /// Gửi thư `mail` (người nhận đã có) của job `job`.
    async fn deliver(
        &self,
        job: &JobContext,
        tenant: &TenantContext,
        mail: SendMail,
    ) -> Result<(), Error> {
        // Tài khoản nhận bị xoá trong lúc thư chờ (hạn mức, máy chủ SMTP hỏng): không gửi, không ghi gì — dòng nhật ký của
        // thư đã bị xoá cùng tài khoản (`erasure.rs`). `Users::find` đọc bản vừa commit, nên đúng cả khi event xoá chưa tới.
        if let Some(user) = mail.to_user
            && let Some(users) = self.users.get()?
            && users.find(tenant, user).await?.is_none()
        {
            tracing::info!(job_id = %job.id, "mail not sent: the account it goes to no longer exists");
            metrics::counter!("mail_account_gone_total").increment(1);
            return Ok(());
        }
        let to: Mailbox = mail.to.parse().map_err(|error| {
            Error::internal(format!("the recipient address is invalid: {error}"))
        })?;
        let recipient = mail.recipient().to_owned();
        let copy = mail.copy();
        let rcpt: Mailbox = recipient.parse().map_err(|error| {
            Error::internal(format!("the recipient address is invalid: {error}"))
        })?;
        // Kiểm chặn lại lúc gửi: địa chỉ có thể bị chặn sau khi thư vào hàng đợi (đợt gửi hàng loạt mà các thư đầu
        // dội cứng; thư chờ thử lại; khiếu nại / chặn tay sau khi xếp hàng — NĐ 91/2020/NĐ-CP Điều 13 khoản 4). Một câu
        // đọc theo index của sổ dội. Thư riêng tư xét cả dấu chặn riêng, chỉ ĐỌC sổ dội (không ghi lần bỏ lên sổ); dòng
        // của nó ở nhật ký riêng (`crate::private`, không API nào đọc) thành `skipped`: chặn tay rồi chờ không dò ra
        // được người nhận.
        let skip = match crate::bounces::address_of(&recipient) {
            Some(address) => {
                self.bounces
                    .skip_if_suppressed(tenant, &address, mail.dedupe_key.as_deref(), mail.private)
                    .await?
            }
            None => false,
        };
        if skip {
            self.note(tenant, job.id, mail.private, Status::Skipped, None).await;
            // Như thư bị bỏ lúc xếp hàng, không giữ khoá: gỡ chặn rồi thì gửi lại được.
            Self::release(job);
            return Ok(());
        }
        let route = match self.route_for(tenant, mail.private).await {
            Ok(route) => route,
            // Trước hạn mức: thư không gửi được thì không tốn lượt. Khách chưa đặt người gửi cho máy chủ SMTP riêng: thử lại vô ích; thư `failed` có mã, người quản trị thấy lỗi
            // ở trạng thái kết nối.
            Err(error) if error.code() == SENDER_MISSING => {
                tracing::warn!(job_id = %job.id, "mail not sent: the tenant's own SMTP server has no sender set");
                if !mail.private {
                    autoxide_kernel::unstable::connections::ConnectionStatus
                        .record(tenant, CONNECTION, Some("`mail.connection.smtp.from` is not set"))
                        .await;
                    // Thư mất ngay, không thử lại: báo từ thư đầu tiên.
                    self.outages
                        .tell(tenant, SENDER_MISSING, "`mail.connection.smtp.from` is not set")
                        .await;
                }
                self.fail(job, tenant, mail.private, SENDER_MISSING).await;
                return Ok(());
            }
            // Máy chủ SMTP riêng của khách không phân giải được, hay địa chỉ không còn được phép: thử lại theo job queue.
            Err(error) => {
                if !mail.private && error.code() == UNREACHABLE {
                    self.outages.failed(tenant, job.attempt, &error.message()).await;
                }
                return Err(error);
            }
        };
        // Module gửi nói thư không còn được muốn gửi nữa (người nhận đã từ chối: phải ngừng ngay, NĐ 91/2020/NĐ-CP Điều 13
        // khoản 4, Điều 20 khoản 3). Hỏi trước hạn mức: thư đã rút không tốn lượt của thư còn cần gửi.
        if self.withdrawn(job, tenant, &mail).await? {
            return Ok(());
        }
        // Hạn mức của khách (sau bước chặn: thư bị bỏ không tốn lượt). Hết lượt: lỗi `Deferred`, worker đưa thư về
        // hàng đợi tới lúc cửa sổ đếm mở lại mà không tính lần thử. Lượt đã lấy vẫn tính khi gửi lỗi (máy chủ SMTP đã
        // nhận một lần thử) — đếm dư chỉ làm chậm hơn, không bao giờ vượt mức.
        // Thư riêng tư qua máy chủ SMTP chung không lấy lượt của khách: khách tự hạ được hạn mức của mình
        // (`mail.rate.per_minute`), rồi xem thư thường của mình có phải chờ ngay sau một yêu cầu qua API công khai không
        // là dò ra người nhận. Bên gửi phải tự giới hạn số thư riêng tư mà API công khai của nó gây ra (vd `privacy`:
        // theo địa chỉ mạng, theo email và trần mỗi giờ cho cả khách).
        let rated = if self.shared_route(mail.private) {
            Ok(())
        } else {
            self.rate.take(tenant, mail.account).await
        };
        if let Err(error) = rated {
            if Deferred::of(&error).is_some() {
                self.note(tenant, job.id, mail.private, Status::Waiting, None).await;
            }
            return Err(error);
        }
        // Đính kèm đọc NGOÀI transaction, bằng quyền hiện tại của người gửi. Lỗi vĩnh viễn (file đã xoá, không còn xem
        // được, người gửi không còn): thư thất bại có mã, không thử lại. Lỗi tạm (chưa quét xong, kho lưu lỗi): thử lại.
        let loaded = match self.load_attachments(tenant, &mail).await {
            Ok(loaded) => loaded,
            Err(LoadError::Temporary(error)) => {
                self.note(tenant, job.id, mail.private, Status::Queued, None).await;
                return Err(error);
            }
            Err(LoadError::Permanent(error)) => {
                tracing::warn!(job_id = %job.id, code = error.code(), "mail not sent: an attachment cannot be read");
                // Người gửi không còn được gửi thay (tài khoản, key), ảnh không bỏ được metadata: ghi đúng mã đó, không lẫn với
                // file không còn.
                let failure = if crate::attachments::revoked(&error)
                    || error.code() == crate::attachments::LOCATION_NOT_REMOVABLE
                {
                    error.code()
                } else {
                    crate::attachments::UNAVAILABLE
                };
                self.fail(job, tenant, mail.private, failure).await;
                metrics::counter!("mail_attachment_failures_total").increment(1);
                return Ok(());
            }
        };
        // `Message-ID` mang khách gửi (như token trong link): phản hồi của nhà cung cấp về thư này, qua máy chủ SMTP chung
        // của mọi khách, gán được về đúng khách và đúng thư (`bounces/feedback.rs`).
        let token =
            mail.message_id.map(|id| autoxide_kernel::tenancy::link_token(tenant, &id.to_string()));
        // Thư thường đi qua máy chủ SMTP riêng của khách (không phải đường chung của máy chủ).
        let own_server = !mail.private && !Arc::ptr_eq(&route.transport, &self.transport);
        let message = compose(&mail, token, (route.from, route.envelope_from), to, rcpt, loaded)?;
        // Hỏi lại lần nữa, sát lúc trao thư: lấy lượt ghi vào database (trên SQLite có thể chờ đúng transaction đang ghi lời từ
        // chối), đọc đính kèm có thể mất nhiều giây — lời từ chối commit trong lúc đó vẫn phải kịp.
        if self.withdrawn(job, tenant, &mail).await? {
            return Ok(());
        }
        // Ghi lần dùng của kết nối SMTP: người quản trị thấy lỗi cuối mà không đọc log. Thư riêng tư không ghi: giờ dùng
        // cuối của kết nối đổi ngay sau một yêu cầu qua API công khai thì lộ người nhận như một dòng nhật ký.
        let delivered = route.transport.deliver(message).await;
        if !mail.private {
            let error = delivered.as_ref().err().map(|failed| failed.public.clone());
            autoxide_kernel::unstable::connections::ConnectionStatus
                .record(tenant, CONNECTION, error.as_deref())
                .await;
        }
        let delivery = match delivered {
            Ok(delivery) => delivery,
            Err(failed) => {
                if own_server && failed.server {
                    self.outages.failed(tenant, job.attempt, &failed.public).await;
                }
                // Lỗi tạm thời (job thử lại): thư từng chờ hạn mức thì không còn "đang chờ hạn mức" nữa.
                self.note(tenant, job.id, mail.private, Status::Queued, None).await;
                return Err(*failed.error);
            }
        };
        match delivery {
            Delivery::Sent => {
                tracing::info!(job_id = %job.id, "mail sent");
                self.note(tenant, job.id, mail.private, Status::Sent, None).await;
            }
            // Lỗi vĩnh viễn: thử lại vô ích. Báo cho module khác qua event, rồi xong job.
            Delivery::Rejected { code, enhanced } => {
                tracing::warn!(job_id = %job.id, code = %code, "mail rejected for good by the receiving server");
                let address = crate::bounces::address_of(&recipient);
                // ID dấu chặn của thư riêng tư: đọc khoá của khách TRƯỚC khi mở transaction ghi (SQLite một bên ghi).
                let block = match (&address, mail.private) {
                    (Some(address), true) => {
                        Some(self.messages.private_blocks(tenant, address).await?)
                    }
                    _ => None,
                };
                let transaction = tenant.db().begin_write().await?;
                // Sổ dội cùng transaction với event: không bao giờ có cái này mà thiếu cái kia.
                // Chỉ mã chắc chắn về NGƯỜI NHẬN mới vào sổ dội (lỗi của bên gửi không làm chặn oan người nhận).
                let hard = crate::bounces::counts_as_hard(enhanced.as_deref());
                // Tài khoản nhận của thư này (nếu bên gửi cho biết; chỉ bản `to`).
                // Thư riêng tư: không event, không sổ dội, nên không cần tài khoản nhận.
                let user = if mail.private {
                    None
                } else {
                    self.messages.user_of(&transaction, job.id).await?
                };
                if let Some(address) = &address
                    && hard
                {
                    if mail.private {
                        // Thư riêng tư: dấu chặn theo HMAC, không vào sổ dội (giờ trên sổ trùng giờ dòng nhật ký đổi
                        // sang `bounced` là lộ địa chỉ của dòng đó). Khoá tính sẵn ở trên, trước transaction.
                        if let Some(blocks) = &block {
                            crate::private::block(
                                &transaction,
                                tenant,
                                blocks,
                                autoxide_kernel::time::Timestamp::now(),
                            )
                            .await?;
                        }
                    } else {
                        let label =
                            enhanced.as_deref().map_or(code.clone(), |e| format!("{code} {e}"));
                        self.bounces.record_hard(&transaction, tenant, address, &label).await?;
                        // Sổ dội gắn với tài khoản đó: xoá khi tài khoản bị xoá.
                        self.bounces.link_user(&transaction, address, user).await?;
                    }
                }
                // Event không mang địa chỉ: bảng event và webhook không giữ email sau khi tài khoản bị xoá. Ai cần
                // địa chỉ (đã che) đọc nhật ký thư theo `message_id`.
                let event = DeliveryFailed {
                    copy: copy.as_str().to_owned(),
                    message_id: job.id,
                    user_id: user,
                    dedupe_key: mail.dedupe_key,
                    code,
                    enhanced,
                    hard,
                };
                // Thư riêng tư không phát event: webhook của khách nhận nó ngay sau một yêu cầu qua API công khai là
                // lộ người nhận như một dòng nhật ký. Không module nào chờ event này cho thư riêng tư.
                if !mail.private {
                    self.outbox.record(&transaction, tenant, Actor::system(), None, &event).await?;
                }
                // Nhật ký cùng transaction với sổ dội và event.
                if mail.private {
                    crate::private::mark_in(&transaction, job.id, Status::Bounced, None).await?;
                } else {
                    self.messages
                        .mark_in(&transaction, job.id, Status::Bounced, Some(&label_of(&event)))
                        .await?;
                }
                transaction.commit().await?;
                Self::release(job);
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
    /// `true`: thư cần hỏi lại (`Mail::recheck`) không được gửi nữa, job xong — module gửi trả lời "không" (`withdrawn`),
    /// hay module đó không chạy đã quá lâu (`failed`). Chưa biết được: lỗi, thư ở lại hàng và hỏi lại sau.
    async fn withdrawn(
        &self,
        job: &JobContext,
        tenant: &TenantContext,
        mail: &SendMail,
    ) -> Result<bool, Error> {
        if !mail.recheck {
            return Ok(false);
        }
        let answer = self.rechecks.answer(tenant, job.id, mail.dedupe_key.as_deref()).await;
        let unknown = match answer {
            Ok(Answer::Wanted) => return Ok(false),
            Ok(Answer::Unwanted) => {
                tracing::info!(job_id = %job.id, "mail not sent: the module that queued it no longer wants it sent");
                self.note(tenant, job.id, mail.private, Status::Withdrawn, None).await;
                metrics::counter!("mail_withdrawn_total").increment(1);
                return Ok(true);
            }
            Ok(Answer::Absent) => {
                self.fail(job, tenant, mail.private, SENDER_ABSENT).await;
                return Ok(true);
            }
            Ok(Answer::Hold(wait)) => Deferred::by(wait).into(),
            Err(error) => error,
        };
        self.note(tenant, job.id, mail.private, Status::Queued, None).await;
        Err(unknown)
    }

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

    /// Xoá thư riêng tư của job `id` (không có thì thôi). Lỗi chỉ ghi log: job đã gửi thư, chạy lại là gửi lần hai;
    /// lịch dọn xoá dòng sót.
    async fn forget_private(&self, tenant: &TenantContext, id: uuid::Uuid) {
        let forgot = tokio::time::timeout(NOTE_LIMIT, crate::private::forget(tenant, id));
        if let Ok(Err(error)) | Err(error) = forgot.await.map_err(|_| Error::internal("timed out"))
        {
            tracing::warn!(job_id = %id, error = %error, "private mail recipient not deleted");
        }
    }

    /// Thư của `job` xong mà không đi: nhả khoá chống trùng (`Mail::dedupe_key`), để bên gửi sửa nguyên nhân rồi gửi lại đúng thư
    /// đó. Giữ khoá thì lần gửi lại bị bỏ mà vẫn được trả lời như đã nhận.
    //
    // Chỉ ở lần chạy đầu: một lần chạy trước có thể đã trao thư cho máy chủ mà không nhận được câu trả lời (đứt kết nối, worker
    // dừng); nhả lúc đó là để người nhận có thể nhận thư hai lần.
    fn release(job: &JobContext) {
        if job.is_first_run() {
            job.release_unique_key();
        }
    }

    /// Thư của `job` thất bại vì phía mình (`failure`: mã lỗi), không thử lại. Lỗi ghi chỉ ghi log, như [`note`](Self::note).
    async fn fail(&self, job: &JobContext, tenant: &TenantContext, private: bool, failure: &str) {
        let id = job.id;
        let marked = if private {
            tokio::time::timeout(
                NOTE_LIMIT,
                crate::private::mark(tenant, id, Status::Failed, Some(failure)),
            )
            .await
        } else {
            tokio::time::timeout(NOTE_LIMIT, self.messages.fail(tenant, id, failure)).await
        };
        if let Ok(Err(error)) | Err(error) = marked.map_err(|_| Error::internal("timed out")) {
            tracing::warn!(job_id = %id, error = %error, "mail log not updated");
        }
        Self::release(job);
    }

    /// Ghi trạng thái mới của thư `id` vào nhật ký (thư riêng tư: nhật ký riêng, `crate::private`). Lỗi chỉ ghi log: thư đã gửi (hay đã hoãn) thì một lần ghi nhật ký
    /// hỏng không được làm job chạy lại — chạy lại là gửi thư lần hai.
    async fn note(
        &self,
        tenant: &TenantContext,
        id: uuid::Uuid,
        private: bool,
        status: Status,
        code: Option<&str>,
    ) {
        // Có hạn: ghi chậm (SQLite chờ bên ghi khác) không được đẩy job quá thời hạn — job chạy lại là gửi lại thư.
        let marked = if private {
            tokio::time::timeout(NOTE_LIMIT, crate::private::mark(tenant, id, status, None)).await
        } else {
            tokio::time::timeout(NOTE_LIMIT, self.messages.mark(tenant, id, status, code)).await
        };
        if let Ok(Err(error)) | Err(error) = marked.map_err(|_| Error::internal("timed out")) {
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
        let route = self.route_for(tenant, false).await?;
        match route.transport.as_ref() {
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
mod tests {
    use super::*;

    fn cached(age: Duration, url: &str) -> Cached {
        let transport = Arc::new(Transport::new(None, "unused".into()).unwrap());
        let built = Instant::now().checked_sub(age).unwrap();
        Cached { built, url_hash: autoxide_kernel::secret::sha256(url), transport }
    }

    /// Bộ đệm kết nối SMTP của khách: mục quá hạn bị gỡ khi thêm mục mới; khách đổi URL thì thay mục cũ (khoá theo
    /// khách, không theo URL có mật khẩu).
    #[test]
    fn bo_dem_ket_noi_go_muc_qua_han() {
        let (a, b, c) = (
            TenantId::from_uuid(uuid::Uuid::from_u128(1)),
            TenantId::from_uuid(uuid::Uuid::from_u128(2)),
            TenantId::from_uuid(uuid::Uuid::from_u128(3)),
        );
        let mut cache = HashMap::new();
        remember(&mut cache, a, cached(TENANT_TRANSPORT_TTL * 2, "smtps://u:old@a.example"));
        remember(&mut cache, b, cached(Duration::from_secs(1), "smtps://u:p@b.example"));
        remember(&mut cache, c, cached(Duration::ZERO, "smtps://u:p@c.example"));
        let mut kept: Vec<TenantId> = cache.keys().copied().collect();
        kept.sort();
        assert_eq!(kept, [b, c], "the stale entry of `a` is gone");
        remember(&mut cache, b, cached(Duration::ZERO, "smtps://u:new@b.example"));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache[&b].url_hash, autoxide_kernel::secret::sha256("smtps://u:new@b.example"));
    }
}
