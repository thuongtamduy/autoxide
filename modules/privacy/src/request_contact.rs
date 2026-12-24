//! Địa chỉ nhận tin về một yêu cầu (`contact_email`, `contact_locale` trên dòng yêu cầu): kiểu dữ liệu, hạn giữ sau khi
//! đóng, xác nhận địa chỉ (double opt-in), job xoá và trait `OutcomeRecipients` / `ContactConfirmations` cho bên gửi thư.
//!
//! Xác nhận: địa chỉ không phải của chính chủ thể trong sổ (người giám hộ gửi thay, nhân sự ghi thay, người dùng gửi thay
//! trẻ) chưa chứng minh được là của người để lại nó — gửi kết quả yêu cầu tới đó có thể lộ việc một người gửi yêu cầu cho
//! người lạ. Nên:
//!
//! - lúc ghi yêu cầu, địa chỉ đó mang hạn xác nhận `contact_confirm_by` ([`CONFIRM_DAYS`] ngày) và event
//!   [`crate::api::REQUEST_CONTACT_ADDED`] (chỉ ID) ghi cùng transaction;
//! - bên gửi thư nhận event, gọi [`crate::api::ContactConfirmations`]: token ký HMAC sinh lúc đó (không bao giờ nằm trong
//!   event, job hay log), thư chỉ nói "có ai để lại địa chỉ này cho yêu cầu <ID>"; tối đa [`PER_EMAIL_PER_DAY`] thư
//!   xác nhận mỗi địa chỉ mỗi ngày (quá thì không gửi);
//! - người nhận gửi token tới `POST /privacy/request-contacts/confirm`: xoá hạn xác nhận; yêu cầu đã có kết quả (gia
//!   hạn, đóng) thì ghi lại event kết quả để thư tới địa chỉ vừa xác nhận;
//! - hay nhân sự xác nhận thay (`POST /privacy/requests/{id}/contact/confirm`, lý do bắt buộc: người giám hộ đến tận
//!   nơi, đã đối chiếu giấy tờ…): cùng đường ghi như trên, thêm ai / vì sao;
//! - chưa xác nhận: [`crate::api::OutcomeRecipients`] trả `None` (không thư kết quả); quá hạn thì job dọn xoá địa chỉ.
//!
//! Token = `c1.<ID yêu cầu>.<hạn, giây Unix>.<HMAC>`, khoá dẫn xuất riêng; HMAC gồm cả địa chỉ và hạn, và hạn phải bằng
//! `contact_confirm_by` của dòng: token của địa chỉ đã bị xoá / thay không dùng được.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting};
use autoxide_kernel::throttle::Throttle;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::provider::{constant_time_eq, hex, hmac_sha256};
use uuid::Uuid;

use crate::entity::Request;
use crate::events::{self, ContactAdded, RequestContactAdded, RequestSnapshot};
use crate::permissions::REQUESTS_MANAGE;
use crate::requests::{COMPLETED, REJECTED, request_not_found};
use crate::service::{PrivacyService, invalid, staff, text};

/// Địa chỉ nhận tin về yêu cầu: giữ trên dòng yêu cầu tới [`CONTACT_KEEP_HOURS`] giờ sau khi đóng (xem
/// [`PrivacyService::purge_contacts`]).
#[derive(Debug, Clone)]
pub(crate) struct Contact {
    pub email: String,
    /// `vi` / `en` từ `Accept-Language`; `None`: mặc định của bên gửi (tool MCP không có ngôn ngữ).
    pub locale: Option<String>,
}

/// Số giờ giữ địa chỉ nhận tin sau khi yêu cầu đóng: đủ cho bên gửi thư nhận event, kể cả giao lại sau sự cố.
pub(crate) const CONTACT_KEEP_HOURS: i64 = 24;

/// Số ngày người nhận có để xác nhận địa chỉ; quá hạn thì địa chỉ bị xoá.
pub(crate) const CONFIRM_DAYS: i64 = 7;

/// Số thư xác nhận tối đa mỗi địa chỉ mỗi ngày: chặn dùng việc gửi yêu cầu thay để dội thư vào hộp thư người khác.
pub(crate) const PER_EMAIL_PER_DAY: u32 = 3;

/// Mục đích của khoá ký token xác nhận (dẫn xuất riêng cho từng khách).
const CONFIRM_KEY: &str = "autoxide/privacy/contact/v1";
const VERSION: &str = "c1";

/// Trang của giao diện nhận token xác nhận địa chỉ.
pub(crate) const CONTACT_CONFIRM_PAGE: TenantSetting = TenantSetting::link(
    "privacy.link.contact_confirmation",
    "Page of this tenant's app where a person confirms the email address left with a data subject request, such as \
     `https://app.example/xac-nhan-email?token={token}`. Must be on this tenant's own host. When unset, the mail \
     carries the token itself.",
    &["{token}"],
);

fn message(request_id: Uuid, expires: i64, email: &str) -> Vec<u8> {
    let mut message = b"privacy-contact\n".to_vec();
    message.extend_from_slice(request_id.as_bytes());
    message.extend_from_slice(&expires.to_be_bytes());
    message.extend_from_slice(email.as_bytes());
    message
}

fn invalid_token() -> Error {
    Error::bad_request(
        "privacy.invalid_contact_token",
        "This confirmation link is not valid, or the address it confirms was removed. Use the link you were sent as it \
         is.",
    )
}

fn expired_token() -> Error {
    Error::bad_request(
        "privacy.contact_token_expired",
        "This confirmation link has expired; the address is being removed from the request. Contact the sender to be \
         told how the request stands.",
    )
}

fn per_email() -> Result<Throttle, Error> {
    Throttle::new("privacy", PER_EMAIL_PER_DAY, std::time::Duration::from_secs(24 * 3600))
}

fn contact_missing(id: Uuid) -> Error {
    Error::conflict(
        "privacy.request_contact_missing",
        "Request `{id}` has no email address waiting for confirmation: none was left with it, it was removed, or its \
         time to confirm ran out. Record the request again with the address to send the news there.",
    )
    .with_param("id", id)
}

/// Trạng thái địa chỉ nhận tin của `request` cho API (không bao giờ lộ địa chỉ): `pending`, `confirmed`, `on_record`
/// (địa chỉ của chính chủ thể trong sổ, không cần xác nhận); `None`: không giữ địa chỉ.
pub(crate) fn contact_status(request: &Request) -> Option<&'static str> {
    request.contact_email.as_ref()?;
    Some(if request.contact_confirm_by.is_some() {
        "pending"
    } else if request.contact_confirmed_at.is_some() {
        "confirmed"
    } else {
        "on_record"
    })
}

/// Hạn xác nhận cho địa chỉ ghi lúc `at`, làm tròn giây (nằm trong token và trong chữ ký).
pub(crate) fn confirm_by(at: Timestamp) -> Result<Timestamp, Error> {
    let expires = (at + Duration::from_days(CONFIRM_DAYS)).as_unix_seconds();
    Timestamp::from_unix_seconds(expires)
        .ok_or_else(|| Error::internal("privacy: contact confirmation deadline out of range"))
}

/// Ghi event [`RequestContactAdded`] cho yêu cầu vừa ghi có địa chỉ chưa xác nhận, trong `transaction`.
pub(crate) async fn record_contact_added(
    service: &PrivacyService,
    transaction: &TenantTx,
    tenant: &TenantContext,
    actor: Actor,
    request: &Request,
) -> Result<(), Error> {
    let event = RequestContactAdded(ContactAdded { request_id: request.id });
    let subject = events::request_subject(request.id);
    service.outbox.record(transaction, tenant, actor, subject, &event).await
}

impl PrivacyService {
    /// Xoá địa chỉ nhận tin của yêu cầu đã đóng quá [`CONTACT_KEEP_HOURS`] giờ, và địa chỉ chưa xác nhận đã quá hạn xác
    /// nhận, của mọi khách (job nhắc hạn gọi mỗi giờ). Trả số yêu cầu đã xoá địa chỉ.
    pub(crate) async fn purge_contacts(
        sweep: &autoxide_kernel::db::AllTenants<'_>,
    ) -> Result<u64, Error> {
        let at = Timestamp::now();
        let cutoff = at - Duration::from_hours(CONTACT_KEEP_HOURS);
        let transaction = sweep.begin_write().await?;
        // Đã đóng quá hạn giữ: địa chỉ đã xác nhận trước (hay không cần xác nhận), hay xác nhận sau khi đóng nhưng cũng đã
        // quá hạn giữ tính từ lúc xác nhận (thư kết quả gửi lại lúc đó cần thời gian tới tay bên gửi thư). Địa chỉ còn chờ
        // xác nhận thì để nhánh hết hạn xác nhận lo: người nhận có đủ hạn đã hứa trong thư.
        let mut closed = 0;
        for confirmed in [None, Some(cutoff)] {
            let update = transaction
                .update::<Request>()
                .set(Request::CONTACT_EMAIL, None::<String>)
                .set(Request::CONTACT_LOCALE, None::<String>)
                .set(Request::CONTACT_CONFIRMED_AT, None::<Timestamp>)
                .set(Request::CONTACT_CONFIRMED_BY, None::<Uuid>)
                .set(Request::CONTACT_CONFIRM_REASON, None::<String>)
                .set(Request::CONTACT_COUNTED_AT, None::<Timestamp>)
                // `contact_status` đổi: phiên bản (`ETag`) đổi theo.
                .set(Request::UPDATED_AT, at)
                .filter(Request::CLOSED_AT.lte(Some(cutoff)))
                .filter(Request::CONTACT_EMAIL.is_not_null())
                .filter(Request::CONTACT_CONFIRM_BY.is_null());
            let update = match confirmed {
                None => update.filter(Request::CONTACT_CONFIRMED_AT.is_null()),
                Some(cutoff) => update.filter(Request::CONTACT_CONFIRMED_AT.lte(Some(cutoff))),
            };
            closed += update.exec().await?;
        }
        // Index `(contact_confirm_by, id)`.
        let unconfirmed = transaction
            .update::<Request>()
            .set(Request::CONTACT_EMAIL, None::<String>)
            .set(Request::CONTACT_LOCALE, None::<String>)
            .set(Request::CONTACT_CONFIRM_BY, None::<Timestamp>)
            // Dòng chờ xác nhận chưa có ba cột dưới; xoá luôn để mọi nhánh xoá cùng một bộ cột.
            .set(Request::CONTACT_CONFIRMED_AT, None::<Timestamp>)
            .set(Request::CONTACT_CONFIRMED_BY, None::<Uuid>)
            .set(Request::CONTACT_CONFIRM_REASON, None::<String>)
            .set(Request::CONTACT_COUNTED_AT, None::<Timestamp>)
            .set(Request::UPDATED_AT, at)
            .filter(Request::CONTACT_CONFIRM_BY.lte(Some(at)))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(closed + unconfirmed)
    }

    /// Địa chỉ báo kết quả của yêu cầu `request_id` (xem [`crate::api::OutcomeRecipients`]); `None` khi không có, đã
    /// xoá, chưa được xác nhận, hay chủ thể đã bị xoá.
    pub(crate) async fn outcome_recipient(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<Option<crate::api::OutcomeRecipient>, Error> {
        let request = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::ID.eq(request_id))
            .one()
            .await?;
        let usable = |request: &Request| {
            request.subject_deleted_at.is_none() && request.contact_confirm_by.is_none()
        };
        Ok(request.filter(usable).and_then(|request| {
            request
                .contact_email
                .map(|email| crate::api::OutcomeRecipient::new(email, request.contact_locale))
        }))
    }

    /// Thư xác nhận địa chỉ của yêu cầu `request_id`, token sinh ngay lúc này; `None` khi không còn gì để gửi (đã xác
    /// nhận, đã xoá, quá hạn, chủ thể đã xoá) hay địa chỉ đã nhận đủ thư xác nhận hôm nay.
    pub(crate) async fn contact_confirmation(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<Option<crate::api::ContactConfirmationMail>, Error> {
        let request = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::ID.eq(request_id))
            .one()
            .await?;
        let Some(request) = request.filter(|request| request.subject_deleted_at.is_none()) else {
            return Ok(None);
        };
        let (Some(email), Some(deadline)) = (request.contact_email, request.contact_confirm_by)
        else {
            return Ok(None);
        };
        if deadline <= Timestamp::now() {
            return Ok(None);
        }
        // Hạn mức cho yêu cầu người ngoài tự gửi (qua link, hay tài khoản tự gửi thay trẻ: ai cũng làm được, kể cả người
        // muốn dội thư vào hộp thư người khác); yêu cầu nhân sự ghi (người được tin) không bị đếm, để người ngoài không
        // đốt được hạn mức của địa chỉ thật. Mỗi yêu cầu chỉ đếm một lần: event giao lại (bên gửi chống trùng theo ID
        // yêu cầu) không tốn thêm lượt.
        if !crate::consent::STAFF_CHANNELS.contains(&request.channel.as_str())
            && request.contact_counted_at.is_none()
            && !self.count_confirmation(tenant, request_id, &email).await?
        {
            tracing::warn!(%request_id, "privacy contact confirmation not sent: daily limit for the address");
            return Ok(None);
        }
        let token =
            self.sign_contact_token(tenant, request_id, deadline.as_unix_seconds(), &email).await?;
        let page = self.links.link(tenant, &CONTACT_CONFIRM_PAGE, None).await?;
        let link = page.map(|page| page.replace("{token}", &token));
        Ok(Some(crate::api::ContactConfirmationMail::new(
            email,
            request.contact_locale,
            request_id,
            token,
            deadline,
            link,
        )))
    }

    /// Tính thư xác nhận của yêu cầu `request_id` vào hạn mức của `email`: đếm trước, chỉ được phép mới ghi dấu
    /// `contact_counted_at` (lần giao lại sau đó không đếm nữa). Lỗi ở bất kỳ bước nào thì dấu không có và lần giao lại
    /// đếm lại — nghiêng về phía chặn thư; hai lần giao chạy song song có thể cùng đếm (tốn hai lượt), không bao giờ
    /// vượt hạn mức. Quá hạn mức: `false` (im lặng: không thư, địa chỉ hết hạn rồi bị xoá). `pub(crate)` để test dựng
    /// được thứ tự "đọc địa chỉ → xoá chủ thể → ghi dấu" một cách tất định.
    pub(crate) async fn count_confirmation(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
        email: &str,
    ) -> Result<bool, Error> {
        // Đếm NGOÀI transaction ghi (ô đếm của kernel có lưu trữ riêng).
        if !per_email()?.hit(tenant, &format!("contact-confirm-email:{email}")).await?.is_allowed()
        {
            return Ok(false);
        }
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Request>()
            .set(Request::CONTACT_COUNTED_AT, Some(Timestamp::now()))
            .filter(Request::ID.eq(request_id))
            .filter(Request::CONTACT_COUNTED_AT.is_null())
            // Địa chỉ có thể vừa bị xoá (xoá chủ thể, job dọn): không để lại dấu trên dòng không còn địa chỉ.
            .filter(Request::CONTACT_EMAIL.is_not_null())
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Token xác nhận `email` cho yêu cầu `request_id`, hết hạn lúc `expires` (giây Unix). Tách riêng để test ký được
    /// token tuỳ ý.
    pub(crate) async fn sign_contact_token(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
        expires: i64,
        email: &str,
    ) -> Result<String, Error> {
        let key = self.secrets.derive_for(tenant.id(), CONFIRM_KEY).await?;
        let tag = hex(&hmac_sha256(&key, &message(request_id, expires, email)));
        Ok(format!("{VERSION}.{}.{expires}.{tag}", request_id.simple()))
    }

    /// Người nhận xác nhận địa chỉ bằng token của thư (không đăng nhập). Gọi lại sau khi đã xác nhận: như lần đầu.
    /// Yêu cầu đã có kết quả thì ghi lại event kết quả (bên gửi chống trùng: chỉ người chưa nhận được thư).
    pub(crate) async fn confirm_contact(
        &self,
        tenant: &TenantContext,
        token: &str,
    ) -> Result<Uuid, Error> {
        let mut parts = token.trim().split('.');
        let (Some(VERSION), Some(request), Some(expires), Some(tag), None) =
            (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid_token());
        };
        let (Ok(request_id), Ok(expires)) = (request.parse::<Uuid>(), expires.parse::<i64>())
        else {
            return Err(invalid_token());
        };
        // Đọc và kiểm chữ ký TRƯỚC khi mở transaction ghi: không giữ khoá dòng trong lúc lấy khoá ký, và mọi token
        // hỏng đều qua cùng một đường (lấy khoá, tính HMAC) dù yêu cầu có tồn tại hay có địa chỉ hay không.
        let found = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::ID.eq(request_id))
            .one()
            .await?;
        let email = found
            .as_ref()
            .filter(|request| request.subject_deleted_at.is_none())
            .and_then(|request| request.contact_email.clone())
            .unwrap_or_default();
        let keys = self.secrets.verification_keys_for(tenant.id(), CONFIRM_KEY).await?;
        let message = message(request_id, expires, &email);
        let known = keys.iter().any(|key| {
            constant_time_eq(hex(&hmac_sha256(key, &message)).as_bytes(), tag.as_bytes())
        });
        // Chữ ký trước, hạn sau: token giả không bao giờ được báo "hết hạn". Yêu cầu không có / của khách khác / đã xoá
        // địa chỉ: cùng lỗi với chữ ký sai.
        if email.is_empty() || !known {
            return Err(invalid_token());
        }
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng rồi kiểm lại: địa chỉ có thể vừa bị xoá (xoá chủ thể, job dọn) hay vừa được xác nhận ở lần gọi khác.
        let request = transaction
            .find::<Request>()
            .filter(Request::ID.eq(request_id))
            .for_update()
            .one()
            .await?
            .filter(|request| {
                request.subject_deleted_at.is_none()
                    && request.contact_email.as_deref() == Some(email.as_str())
            })
            .ok_or_else(invalid_token)?;
        match request.contact_confirm_by {
            // Đã xác nhận: gọi lại vô hại.
            None => {
                transaction.commit().await?;
                return Ok(request_id);
            }
            Some(deadline) if deadline.as_unix_seconds() != expires => return Err(invalid_token()),
            Some(_) if expires <= Timestamp::now().as_unix_seconds() => return Err(expired_token()),
            Some(_) => {}
        }
        self.mark_confirmed(&transaction, tenant, Actor::public(), &request, None).await?;
        transaction.commit().await?;
        tracing::info!(%request_id, "privacy request contact confirmed");
        Ok(request_id)
    }

    /// Nhân sự xác nhận thay chủ nhân địa chỉ của yêu cầu `id` (đã tự kiểm địa chỉ là của người để lại nó, vd. người
    /// giám hộ đến tận nơi), lý do bắt buộc: từ đó như chủ nhân tự xác nhận (thư kết quả, kể cả kết quả đã lỡ). Gọi lại
    /// khi đã xác nhận (hay địa chỉ của chính chủ thể trong sổ): trả yêu cầu như cũ, bất kể `expected` (`If-Match`) — việc
    /// đã xong, không ghi gì.
    pub(crate) async fn confirm_contact_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reason: String,
        expected: Option<Timestamp>,
    ) -> Result<Request, Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let mut problems: Vec<FieldError> = Vec::new();
        let reason = text(&mut problems, "reason", &reason, 1, 1000);
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng: xác nhận bằng token, xoá chủ thể, job dọn địa chỉ chạy cùng lúc thì lần lượt.
        let before = transaction
            .find::<Request>()
            .filter(Request::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| request_not_found(id))?;
        let kept = before.subject_deleted_at.is_none() && before.contact_email.is_some();
        match before.contact_confirm_by {
            None if kept => {
                transaction.commit().await?;
                return Ok(before);
            }
            // Quá hạn mà job dọn chưa chạy: như đã xoá — thư đã hứa địa chỉ bị xoá khi không xác nhận kịp.
            Some(deadline) if kept && deadline > Timestamp::now() => {}
            _ => return Err(contact_missing(id)),
        }
        autoxide_kernel::unstable::version::require(before.updated_at, expected)?;
        let after = self
            .mark_confirmed(
                &transaction,
                tenant,
                Actor::from(principal),
                &before,
                Some((principal.user_id(), reason)),
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(request_id = %id, "privacy request contact confirmed by staff");
        Ok(after)
    }

    /// Ghi `request` (đã khoá dòng, địa chỉ đang chờ xác nhận) là đã xác nhận, bởi chủ nhân (`by` = `None`) hay nhân sự
    /// (`by` = ai, vì sao), trong `transaction`; event `privacy.request_updated`, và báo lại kết quả mới nhất nếu yêu cầu
    /// đã có kết quả (bên gửi chống trùng: chỉ người chưa nhận được thư). Trả dòng sau khi ghi.
    async fn mark_confirmed(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        request: &Request,
        by: Option<(Uuid, String)>,
    ) -> Result<Request, Error> {
        let at = Timestamp::now();
        let mut after = request.clone();
        after.contact_confirm_by = None;
        after.contact_confirmed_at = Some(at);
        (after.contact_confirmed_by, after.contact_confirm_reason) = by.unzip();
        after.updated_at = at;
        transaction
            .update::<Request>()
            .set(Request::CONTACT_CONFIRM_BY, None::<Timestamp>)
            .set(Request::CONTACT_CONFIRMED_AT, after.contact_confirmed_at)
            .set(Request::CONTACT_CONFIRMED_BY, after.contact_confirmed_by)
            .set(Request::CONTACT_CONFIRM_REASON, after.contact_confirm_reason.clone())
            .set(Request::UPDATED_AT, at)
            .filter(Request::ID.eq(request.id))
            .exec()
            .await?;
        let change = Change::updated(RequestSnapshot::from(request), RequestSnapshot::from(&after));
        let subject = events::request_subject(request.id);
        self.outbox
            .record(transaction, tenant, actor, subject, &events::RequestUpdated(change))
            .await?;
        // Kết quả đã báo trước lúc xác nhận chưa tới địa chỉ này: báo lại kết quả mới nhất.
        let outcome = if after.status == COMPLETED || after.status == REJECTED {
            Some(after.status.as_str())
        } else if after.closed_at.is_none() && after.extension_days > 0 {
            Some("extended")
        } else {
            None
        };
        if let Some(outcome) = outcome {
            self.record_outcome(transaction, tenant, actor, &after, outcome).await?;
        }
        Ok(after)
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::OutcomeRecipients for PrivacyService {
    async fn outcome_recipient(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<Option<crate::api::OutcomeRecipient>, Error> {
        PrivacyService::outcome_recipient(self, tenant, request_id).await
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::ContactConfirmations for PrivacyService {
    async fn contact_confirmation(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<Option<crate::api::ContactConfirmationMail>, Error> {
        PrivacyService::contact_confirmation(self, tenant, request_id).await
    }
}
