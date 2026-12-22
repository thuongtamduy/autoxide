//! Chủ thể không có tài khoản tự xin lại link yêu cầu bằng email (Luật 91/2025/QH15 Điều 4: chủ thể có quyền được
//! biết, xem, yêu cầu; Nghị định 356/2025/NĐ-CP Điều 5 khoản 1: bên kiểm soát phải có cách để chủ thể thực hiện quyền).
//! Căn cứ đầy đủ ở `docs/DECISIONS.md`, mục `privacy`.
//!
//! Không dò được ai có trong sổ, kể cả qua thời gian phản hồi:
//!
//! - `ask_request_link` (trong request): kiểm dạng email, đếm theo địa chỉ mạng (429 nếu quá — như nhau với mọi
//!   email), đếm cả khách (60 mỗi giờ, quá thì 429 — như nhau với mọi email), đếm theo email (quá thì im lặng bỏ qua),
//!   rồi ghi lần xin vào `privacy_request_link` (email thô, chưa biết
//!   chủ thể) và xếp job mang ID của nó, cùng transaction. KHÔNG tra chủ thể: trả 202 như nhau, cùng thời gian.
//! - Job [`SEND_REQUEST_LINK`] (payload chỉ có ID): tra mã băm email; khớp chủ thể email còn sống thì gắn `subject_id`
//!   vào dòng. Khớp hay không đều cùng MỘT câu cập nhật có điều kiện (`resolved_at IS NULL` → giờ tra) và event
//!   [`crate::api::REQUEST_LINK_REQUESTED`] (chỉ `link_id`) trong CÙNG transaction, cùng dòng log: audit log / webhook
//!   (nhận mọi event, có giờ) không thấy "địa chỉ vừa gõ có trong sổ". Job chạy lại thấy dòng đã tra, không ghi event
//!   thứ hai.
//! - Module gửi thư (`notifications`) nhận event, gọi [`crate::api::RequestLinks`]: khớp thì link với token sinh lúc đó
//!   (không bao giờ nằm trong event, job hay log), không khớp thì thư "không có hồ sơ" tới cùng địa chỉ — hai trường hợp
//!   đều đúng một thư riêng tư (nhật ký thư, hàng đợi, dấu "đã gửi" như nhau). Giao lại event không gửi trùng: bên gửi
//!   chống trùng theo `link_id`.
//! - Email thô chỉ ở dòng `privacy_request_link` — job nhắc hạn xoá mọi dòng sau [`KEEP_HOURS`] giờ, kể cả khi job gửi
//!   lỗi hẳn (payload job không mang email, nên hàng job chết không giữ nó) — và ở tin của bên gửi thư (hạn lưu của bên
//!   đó). Khoá đếm lưu dạng HMAC (kernel dọn sau một ngày).

use autoxide_kernel::time::Timestamp;
use std::net::IpAddr;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::throttle::{Outcome, Throttle, address_key};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::RequestLink;
use crate::events::{RequestLinkAsk, RequestLinkRequested};
use crate::service::PrivacyService;
use crate::subjects::{EMAIL, Identifier};

/// Loại job gửi link yêu cầu.
pub(crate) const SEND_REQUEST_LINK: &str = "privacy.send_request_link";
/// Số lần xin tối đa mỗi giờ từ một địa chỉ mạng (một IPv4, hay một khối IPv6 /64).
pub(crate) const PER_ADDRESS_PER_HOUR: u32 = 10;
/// Số lần xin tối đa mỗi ngày cho một email; quá thì không gửi (vẫn trả 202): chặn dùng endpoint để dội thư vào
/// hộp thư người khác.
pub(crate) const PER_EMAIL_PER_DAY: u32 = 3;
/// Số lần xin tối đa mỗi giờ cho cả khách, đếm trước khi tra địa chỉ; quá thì 429 (`privacy.request_link_busy`,
/// khoá trọn một giờ kể từ lần vượt — như mọi `Throttle`): mỗi lần xin gửi
/// một thư (link hay "không có hồ sơ") qua SMTP chung không tính hạn mức thư của khách, nên nhiều địa chỉ mạng (mạng
/// máy bị chiếm, khối IPv6) không biến endpoint thành đường gửi thư hàng loạt tới người lạ. Như nhau với mọi email:
/// không lộ gì.
pub(crate) const PER_TENANT_PER_HOUR: u32 = 60;
/// Số giờ giữ dòng `privacy_request_link` (email thô): đủ cho bên gửi thư nhận event, kể cả giao lại sau sự cố.
pub(crate) const KEEP_HOURS: i64 = 24;

/// Trang của giao diện nhận token link yêu cầu.
pub(crate) const REQUEST_LINK_PAGE: TenantSetting = TenantSetting::link(
    "privacy.link.subject_request",
    "Page of this tenant's app where a person without an account makes a data subject request or sees where their \
     requests stand, such as `https://app.example/quyen-du-lieu?token={token}`. Must be on this tenant's own host. \
     When unset, the mail carries the token itself.",
    &["{token}"],
);

/// Job [`SEND_REQUEST_LINK`]: chỉ ID lần xin (email nằm ở dòng `privacy_request_link`, bị dọn theo hạn).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RequestLinkJob {
    pub link_id: Uuid,
}

impl Job for RequestLinkJob {
    const KIND: &'static str = SEND_REQUEST_LINK;
}

/// Bên chạy job [`SEND_REQUEST_LINK`].
pub(crate) struct RequestLinkSender(pub Arc<PrivacyService>);

#[autoxide_kernel::async_trait]
impl JobHandler for RequestLinkSender {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a request-link job must belong to a tenant"))?;
        let job: RequestLinkJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.send_request_link(tenant, &job).await
    }
}

fn rate_limited(seconds: u64) -> Error {
    Error::too_many_requests(
        "privacy.request_link_rate_limited",
        "Too many requests for a link from this network. Wait {seconds} seconds, then try again.",
    )
    .with_param("seconds", seconds)
    .with_retry_after(seconds)
}

fn busy(seconds: u64) -> Error {
    Error::too_many_requests(
        "privacy.request_link_busy",
        "Too many requests for a link for this organization in the last hour. Wait {seconds} seconds, then try again.",
    )
    .with_param("seconds", seconds)
    .with_retry_after(seconds)
}

fn per_address() -> Result<Throttle, Error> {
    Throttle::new("privacy", PER_ADDRESS_PER_HOUR, std::time::Duration::from_secs(3600))
}

fn per_tenant() -> Result<Throttle, Error> {
    Throttle::new("privacy", PER_TENANT_PER_HOUR, std::time::Duration::from_secs(3600))
}

fn per_email() -> Result<Throttle, Error> {
    Throttle::new("privacy", PER_EMAIL_PER_DAY, std::time::Duration::from_secs(24 * 3600))
}

impl PrivacyService {
    /// Xếp việc gửi link yêu cầu cho `email` (không đăng nhập). Như nhau dù email có khớp chủ thể nào hay không: không
    /// tra gì ở đây.
    pub(crate) async fn ask_request_link(
        &self,
        tenant: &TenantContext,
        email: &str,
        client: Option<IpAddr>,
        language: Language,
    ) -> Result<(), Error> {
        // Luật email chung của kernel, chỉ theo chuỗi gõ vào (không tra gì): như nhau dù địa chỉ có trong sổ hay không.
        let mut problems = Vec::new();
        let Some(email) = autoxide_kernel::unstable::email::checked(email, "email", &mut problems)
        else {
            return Err(Error::validation(problems));
        };
        // Theo địa chỉ mạng: báo 429 (người thật cần biết phải chờ); không phụ thuộc email nên không lộ gì.
        if let Some(ip) = client
            && let Outcome::Limited { retry_after } =
                per_address()?.hit(tenant, &address_key("request-link", ip)).await?
        {
            return Err(rate_limited(retry_after));
        }
        // Cả khách: báo 429 (người thật biết phải chờ, không đợi một thư không đến); không phụ thuộc email nên không lộ gì.
        if let Outcome::Limited { retry_after } =
            per_tenant()?.hit(tenant, "request-link-tenant").await?
        {
            tracing::warn!(
                retry_after,
                "privacy request links: the tenant's hourly limit is reached"
            );
            return Err(busy(retry_after));
        }
        // Theo email: quá thì im lặng (vẫn 202) — báo 429 sẽ cho người lạ biết có ai vừa xin cho email này.
        if !per_email()?.hit(tenant, &format!("request-link-email:{email}")).await?.is_allowed() {
            return Ok(());
        }
        let ask = RequestLink {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            subject_id: None,
            email,
            locale: language.tag().to_owned(),
            created_at: Timestamp::now(),
            resolved_at: None,
        };
        let job = RequestLinkJob { link_id: ask.id };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(ask).exec().await?;
        self.jobs.enqueue(&transaction, tenant, &job, EnqueueOptions::default()).await?;
        transaction.commit().await
    }

    /// Job: tra email của lần xin; khớp một chủ thể email còn sống thì gắn chủ thể. Khớp hay không đều đánh dấu đã tra
    /// (`resolved_at`, có điều kiện: job chạy lại không làm lần hai) và ghi event cùng transaction — mọi dấu vết như nhau.
    pub(crate) async fn send_request_link(
        &self,
        tenant: &TenantContext,
        job: &RequestLinkJob,
    ) -> Result<(), Error> {
        let ask = tenant
            .db()
            .read_latest()
            .find::<RequestLink>()
            .filter(RequestLink::ID.eq(job.link_id))
            .one()
            .await?;
        // Đã dọn, hay đã tra ở lần chạy trước: không làm gì.
        let Some(ask) = ask.filter(|ask| ask.resolved_at.is_none()) else {
            return Ok(());
        };
        // Mã băm đã gồm loại: chỉ chủ thể loại `email` khớp (người dùng đăng nhập để gửi yêu cầu).
        let identifier = Identifier::parse(EMAIL, &ask.email).ok();
        let found = match &identifier {
            Some(identifier) => self.find_subject(tenant, identifier).await?,
            None => None,
        };
        // Bản đọc trước transaction (mã băm có thể theo khoá cũ): sau khi gắn thì băm lại.
        let looked_up = found.clone();
        let transaction = tenant.db().begin_write().await?;
        // Khoá chia sẻ dòng chủ thể: lệnh xoá chủ thể (khoá ghi) đang chạy xong trước; chủ thể vừa bị xoá thì như không
        // khớp — không gắn email thô vào một chủ thể đã xoá (lệnh xoá dọn các lần xin đã gắn).
        let found = match found {
            Some(subject) => crate::subjects::subject_for_share(&transaction, subject.subject_id)
                .await?
                .filter(|subject| subject.erased_at.is_none()),
            None => None,
        };
        // Cùng một câu cho hai trường hợp, chỉ khác `subject_id` (không khớp: để trống). Có điều kiện: job chạy lại (giao
        // ít nhất một lần) không ghi event thứ hai.
        let claimed = transaction
            .update::<RequestLink>()
            .set(RequestLink::SUBJECT_ID, found.as_ref().map(|subject| subject.subject_id))
            .set(RequestLink::RESOLVED_AT, Some(Timestamp::now()))
            .filter(RequestLink::ID.eq(ask.id))
            .filter(RequestLink::RESOLVED_AT.is_null())
            .exec()
            .await?;
        if claimed == 0 {
            return transaction.rollback().await;
        }
        // Không nêu chủ thể (cũng không ở tên chủ đề event): event như nhau dù khớp hay không.
        let event = RequestLinkRequested(RequestLinkAsk { link_id: ask.id });
        self.outbox.record(&transaction, tenant, Actor::public(), None, &event).await?;
        transaction.commit().await?;
        // Chủ thể không tài khoản quay lại chỉ bằng đường này thì cũng phải được băm lại theo khoá hiện tại, không thì gỡ
        // khoá gốc cũ là mất chủ thể. Job chạy nền: thời gian không lộ ra lần gọi công khai.
        // Đã commit: lỗi ở đây không làm job chạy lại (lần chạy lại thấy dòng đã tra, không băm lại) — chỉ ghi log, lần
        // tra / đăng ký sau thử lại.
        if found.is_some()
            && let (Some(identifier), Some(subject)) = (&identifier, looked_up)
            && let Err(error) = self.renew_if_stale(tenant, identifier, subject).await
        {
            tracing::warn!(link_id = %ask.id, error = %error, "data subject hash not renewed");
        }
        // Cùng một dòng log như khi không khớp: log không nói địa chỉ có trong sổ.
        tracing::info!(link_id = %ask.id, "privacy request link asked for");
        Ok(())
    }

    /// Thư cho lần xin `link_id`: link với token sinh ngay lúc này khi khớp một chủ thể còn sống, thư "địa chỉ không dùng
    /// được" khi không; `None` khi lần xin đã dọn (kể cả khi chủ thể khớp bị xoá: lệnh xoá dọn lần xin), quá hạn hay chưa
    /// tra.
    pub(crate) async fn request_link_mail(
        &self,
        tenant: &TenantContext,
        link_id: Uuid,
    ) -> Result<Option<crate::api::RequestLinkReply>, Error> {
        let ask = tenant
            .db()
            .read_latest()
            .find::<RequestLink>()
            .filter(RequestLink::ID.eq(link_id))
            .one()
            .await?;
        let fresh = |ask: &RequestLink| {
            ask.created_at > Timestamp::now() - Duration::from_hours(KEEP_HOURS)
        };
        let Some(ask) = ask.filter(|ask| fresh(ask) && ask.resolved_at.is_some()) else {
            return Ok(None);
        };
        // Trang nhận link của khách: đọc ở cả hai nhánh, để lỗi / log của bước này (cấu hình trang hỏng) không chỉ có khi
        // địa chỉ khớp.
        let page = self.links.link(tenant, &REQUEST_LINK_PAGE, None).await?;
        let no_records = |ask: RequestLink| {
            Ok(Some(crate::api::RequestLinkReply::NoRecords(
                crate::api::RequestLinkNoRecords::new(ask.email, ask.locale),
            )))
        };
        let Some(subject_id) = ask.subject_id else { return no_records(ask) };
        // Chủ thể bị xoá sau lúc xin: như không khớp. Lỗi khác (database tạm hỏng) trả lên — bên gửi thư bỏ lần này (chỉ
        // ghi log), không báo "không dùng được" cho một chủ thể có thật; người xin bấm xin lại.
        let live = match self.live_subject(tenant, subject_id).await {
            Ok(subject) => Some(subject),
            Err(error) if error.kind() == autoxide_kernel::error::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if live.is_none_or(|subject| subject.kind != EMAIL) {
            return no_records(ask);
        }
        let issued = self.request_token(tenant, subject_id).await?;
        let link = page.map(|page| page.replace("{token}", &issued.token));
        Ok(Some(crate::api::RequestLinkReply::Link(crate::api::RequestLinkMail {
            email: ask.email,
            locale: ask.locale,
            token: issued.token,
            expires_at: issued.expires_at,
            link,
        })))
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::RequestLinks for PrivacyService {
    async fn request_link_mail(
        &self,
        tenant: &TenantContext,
        link_id: Uuid,
    ) -> Result<Option<crate::api::RequestLinkReply>, Error> {
        PrivacyService::request_link_mail(self, tenant, link_id).await
    }
}

/// Xoá các lần xin cũ hơn [`KEEP_HOURS`] giờ của mọi khách trên database của job nhắc hạn (gọi mỗi giờ). Trả số dòng đã
/// xoá.
pub(crate) async fn purge(sweep: &autoxide_kernel::db::AllTenants<'_>) -> Result<u64, Error> {
    let cutoff = Timestamp::now() - Duration::from_hours(KEEP_HOURS);
    let transaction = sweep.begin_write().await?;
    let deleted = transaction
        .delete::<RequestLink>()
        .filter(RequestLink::CREATED_AT.lte(cutoff))
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(deleted)
}
