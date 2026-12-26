//! Yêu cầu của chủ thể không có tài khoản (Luật 91/2025/QH15 Điều 4 khoản 1, 4, 5 — mọi chủ thể, không chỉ người
//! dùng; Nghị định 356/2025/NĐ-CP Điều 5 khoản 1: bên kiểm soát phải có cách để chủ thể thực hiện quyền). Cùng cách xác
//! minh với link rút đồng ý (`withdrawals.rs`): bên kiểm soát gửi cho người đó (qua email / số điện thoại đã biết) một
//! link mang token ký HMAC theo khách; trang sau link gửi token kèm yêu cầu tới `POST /privacy/subject-requests`.
//!
//! Token = `r1.<ID chủ thể>.<hết hạn, giây Unix>.<HMAC>`, khoá dẫn xuất riêng (không dùng chung khoá token rút: token
//! rút không mở được đường này). Khác token rút: CÓ hạn ([`TOKEN_DAYS`] ngày) — token này mở được yêu cầu xem / xoá,
//! nên một thư cũ bị chuyển tiếp không dùng mãi được. Không lưu gì; đổi khoá gốc thì token còn hạn vẫn dùng được khi
//! khoá cũ còn giữ.
//!
//! Không dò được chủ thể: endpoint không nhận email / số điện thoại, chỉ nhận token; token sai chữ ký, của khách khác
//! hay của chủ thể đã xoá đều trả cùng một lỗi. Chống lạm dụng: cần token do bên kiểm soát phát; mỗi chủ thể tối đa
//! [`MAX_OPEN_BY_LINK`] yêu cầu còn mở gửi qua link (429), cộng giới hạn theo IP chung của server.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::provider::{constant_time_eq, hex, hmac_sha256};
use uuid::Uuid;

use crate::consent::LINK_CHANNEL;
use crate::entity::Request;
use crate::intake::Submitter;
use crate::permissions::REQUESTS_MANAGE;
use crate::requests::NewRequest;
use crate::service::{PrivacyService, staff};
use crate::subjects::USER;

/// Mục đích của khoá ký token (dẫn xuất riêng cho từng khách).
const REQUEST_KEY: &str = "autoxide/privacy/request/v1";
const VERSION: &str = "r1";
/// Số ngày một token dùng được từ lúc phát.
pub(crate) const TOKEN_DAYS: i64 = 30;
/// Số yêu cầu còn mở tối đa mỗi chủ thể gửi qua link: chặn một token bị lộ dùng để làm ngập hàng việc của nhân sự.
pub(crate) const MAX_OPEN_BY_LINK: i64 = 5;

fn message(subject_id: Uuid, expires: i64) -> Vec<u8> {
    let mut message = b"privacy-request\n".to_vec();
    message.extend_from_slice(subject_id.as_bytes());
    message.extend_from_slice(&expires.to_be_bytes());
    message
}

fn invalid_token() -> Error {
    Error::bad_request(
        "privacy.invalid_request_token",
        "This request link is not valid. Use the link you were sent as it is, or contact the sender to make your \
         request.",
    )
}

fn expired_token() -> Error {
    Error::bad_request(
        "privacy.request_token_expired",
        "This request link has expired. Ask the sender for a new link, or contact them to make your request.",
    )
}

/// Token gửi yêu cầu và lúc nó hết hạn.
#[derive(Debug, Clone)]
pub(crate) struct RequestToken {
    pub token: String,
    pub expires_at: Timestamp,
}

impl PrivacyService {
    /// Token gửi yêu cầu cho chủ thể `subject_id`, dùng được [`TOKEN_DAYS`] ngày từ bây giờ.
    pub(crate) async fn request_token(
        &self,
        tenant: &TenantContext,
        subject_id: Uuid,
    ) -> Result<RequestToken, Error> {
        // Hạn tính bằng giây nguyên (nằm trong token và trong chữ ký).
        let expires = (Timestamp::now() + Duration::from_days(TOKEN_DAYS)).as_unix_seconds();
        let expires_at = Timestamp::from_unix_seconds(expires)
            .ok_or_else(|| Error::internal("privacy: request token expiry out of range"))?;
        let token = self.sign_request_token(tenant, subject_id, expires).await?;
        Ok(RequestToken { token, expires_at })
    }

    /// Token của chủ thể `subject_id` hết hạn lúc `expires` (giây Unix). Tách riêng để test ký được token đã hết hạn.
    pub(crate) async fn sign_request_token(
        &self,
        tenant: &TenantContext,
        subject_id: Uuid,
        expires: i64,
    ) -> Result<String, Error> {
        let key = self.secrets.derive_for(tenant.id(), REQUEST_KEY).await?;
        let tag = hex(&hmac_sha256(&key, &message(subject_id, expires)));
        Ok(format!("{VERSION}.{}.{expires}.{tag}", subject_id.simple()))
    }

    /// Nhân sự lấy token gửi yêu cầu cho chủ thể không tài khoản `id` (đã đăng ký, chưa xoá). Người dùng thì đăng nhập
    /// rồi gửi (`POST /privacy/me/requests`). Cần `privacy.requests.manage` ở nút gốc.
    pub(crate) async fn request_token_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<RequestToken, Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let subject = self.live_subject(tenant, id).await?;
        if subject.kind == USER {
            return Err(crate::subjects::subject_is_user(id));
        }
        self.request_token(tenant, id).await
    }

    /// Token gửi yêu cầu cho chủ thể theo hợp đồng `api::Subjects` (đăng ký lần đầu nếu chưa có).
    pub(crate) async fn request_token_by_module(
        &self,
        tenant: &TenantContext,
        subject: &autoxide_kernel::privacy::Subject,
    ) -> Result<RequestToken, Error> {
        // Người dùng: từ chối trước khi đăng ký gì (không để lại dòng chủ thể hay event thừa).
        if let autoxide_kernel::privacy::Subject::User(id) = subject {
            return Err(crate::subjects::subject_is_user(*id));
        }
        let identifier = crate::subjects::Identifier::of(subject)?;
        let found = self
            .resolve(tenant, Actor::system(), &identifier, crate::subjects::Settle::Never)
            .await?;
        if found.kind == USER {
            return Err(crate::subjects::subject_is_user(found.subject_id));
        }
        self.request_token(tenant, found.subject_id).await
    }

    /// Chủ thể không tài khoản gửi yêu cầu bằng token của link (không đăng nhập). Hạn luật định và nhắc hạn như mọi
    /// yêu cầu khác; trẻ em: như [`PrivacyService::insert_request`].
    pub(crate) async fn submit_by_token(
        &self,
        tenant: &TenantContext,
        token: &str,
        input: NewRequest,
    ) -> Result<Request, Error> {
        let subject_id = self.verify_request_token(tenant, token).await?;
        // Chủ thể chưa từng đăng ký, đã xoá, hay là người dùng: cùng lỗi với token sai — không lộ gì về chủ thể.
        let live = self.live_subject(tenant, subject_id).await.ok();
        if live.is_none_or(|subject| subject.kind == USER) {
            return Err(invalid_token());
        }
        // Người cầm link chưa chứng minh được một địa chỉ lạ là của mình: không có người giám hộ thì chỉ nhận địa chỉ email
        // của chính chủ thể (khớp mã băm trong sổ), để không ai gắn địa chỉ của người khác vào yêu cầu rồi gửi thư tới đó.
        if let (None, Some(contact)) = (&input.guardian, &input.contact)
            && let Ok(identifier) =
                crate::subjects::Identifier::parse(crate::subjects::EMAIL, &contact.email)
        {
            let own = self
                .find_subject(tenant, &identifier)
                .await?
                .is_some_and(|found| found.subject_id == subject_id);
            if !own {
                return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
                    "contact_email",
                    "own_address",
                    "must be the email address of the person the link was sent to",
                )]));
            }
        }
        // Trần đếm trong transaction ghi, sau khi khoá dòng chủ thể (index `(tenant_id, user_id, id)`).
        let by = Submitter {
            actor: Actor::public(),
            user_id: None,
            open_cap: Some(MAX_OPEN_BY_LINK),
            settle: false,
        };
        let request = self
            .insert_request(
                tenant,
                by,
                subject_id,
                input,
                LINK_CHANNEL,
                Timestamp::now(),
                Vec::new(),
            )
            .await;
        // ID chủ thể không có trong lỗi trả cho người cầm token (chủ thể vừa bị xoá giữa chừng: như token sai).
        request.map_err(|error| {
            if error.code() == "privacy.subject_not_found" { invalid_token() } else { error }
        })
    }

    /// Trạng thái các yêu cầu của chủ thể cầm token (không đăng nhập): một trang, mới trước theo mặc định. Token như
    /// [`PrivacyService::submit_by_token`]: chủ thể chưa từng đăng ký, đã xoá hay là người dùng báo cùng lỗi với token
    /// sai. Handler chỉ trả loại, trạng thái và các mốc ngày — không nội dung tự do, không tên người giám hộ.
    pub(crate) async fn requests_by_token(
        &self,
        tenant: &TenantContext,
        token: &str,
        page: &PageRequest,
    ) -> Result<Page<Request>, Error> {
        let subject_id = self.verify_request_token(tenant, token).await?;
        let live = self.live_subject(tenant, subject_id).await.ok();
        if live.is_none_or(|subject| subject.kind == USER) {
            return Err(invalid_token());
        }
        // Index `(tenant_id, user_id, id)` của `privacy_request` (như danh sách của chính người dùng).
        tenant
            .db()
            .read()
            .find::<Request>()
            .filter(Request::USER_ID.eq(subject_id))
            .page(Request::ID, page)
            .await
    }

    /// ID chủ thể của một token đúng chữ ký của khách này (khoá hiện tại hay khoá cũ còn giữ), còn hạn.
    async fn verify_request_token(
        &self,
        tenant: &TenantContext,
        token: &str,
    ) -> Result<Uuid, Error> {
        let mut parts = token.trim().split('.');
        let (Some(VERSION), Some(subject), Some(expires), Some(tag), None) =
            (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid_token());
        };
        let (Ok(subject_id), Ok(expires)) = (subject.parse::<Uuid>(), expires.parse::<i64>())
        else {
            return Err(invalid_token());
        };
        let keys = self.secrets.verification_keys_for(tenant.id(), REQUEST_KEY).await?;
        let message = message(subject_id, expires);
        let known = keys.iter().any(|key| {
            constant_time_eq(hex(&hmac_sha256(key, &message)).as_bytes(), tag.as_bytes())
        });
        // Chữ ký trước, hạn sau: token giả không bao giờ được báo "hết hạn".
        if !known {
            return Err(invalid_token());
        }
        if expires <= Timestamp::now().as_unix_seconds() {
            return Err(expired_token());
        }
        Ok(subject_id)
    }
}
