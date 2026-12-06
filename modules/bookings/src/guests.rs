//! Khách vãng lai xác nhận số điện thoại bằng mã một lần, như tra
//! đơn vãng lai: mã 6 số gửi qua `dyn SmsSender`, database chỉ giữ bản băm có pepper riêng của khách,
//! hết hạn sau 10 phút, sai quá 5 lần thì phải xin mã mới, mỗi mã dùng một lần.
//!
//! Mã không bao giờ nằm trong job hay log: gửi SMS đồng bộ NGOÀI transaction.

use autoxide_kernel::db::{Expr, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{TenantContext, TenantSetting};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::phone::PhoneNumber;
use autoxide_kernel::unstable::sms::{
    SMS_TEMPLATE_GROUP, SmsMessage, SmsPurpose, check_sms_template, fill_sms_template,
    sms_disabled, tenant_sms_text,
};
use autoxide_kernel::unstable::throttle::{Outcome, SmsCodeUse, Throttle, address_key};
use std::net::IpAddr;
use uuid::Uuid;

use crate::booking::DEFAULT_COUNTRY;
use crate::entity::guest_challenge;
use crate::service::{BookingsService, now};

/// Nhãn dẫn pepper của mã một lần từ khoá gốc.
const OTP_PURPOSE: &str = "bookings.otp";
/// Mã sống chừng này.
const TTL_MINUTES: i64 = 10;
/// Sai chừng này lần thì mã hỏng.
const MAX_ATTEMPTS: i32 = 5;
/// Tối đa chừng này mã cho một số điện thoại mỗi giờ.
const PER_PHONE_PER_HOUR: u64 = 5;
/// Tối đa chừng này mã từ một địa chỉ client mỗi giờ (mọi số cộng lại): chặn một máy xin mã cho
/// hàng loạt số khác nhau, mỗi tin tốn tiền SMS của cửa hàng (pentest 2026-11; như tra đơn vãng lai).
const PER_CLIENT_PER_HOUR: u32 = 20;

/// Chỗ điền của mẫu SMS.
const SMS_PLACEHOLDERS: &[&str] = &["code", "minutes"];
/// Câu mặc định khi khách chưa đặt mẫu.
const CODE_SMS_DEFAULT: &str = "Your booking code is {code}. It expires in {minutes} minutes.";

fn check_sms(raw: &str) -> Result<(), FieldError> {
    check_sms_template(raw, SMS_PLACEHOLDERS)
}

/// Mẫu câu SMS khách tự sửa cho khớp template đã đăng ký với nhà mạng.
pub(crate) const CODE_SMS_TEMPLATE: TenantSetting = TenantSetting::new(
    "bookings.sms_template.guest_code",
    "Text of the SMS that carries the code a guest enters to confirm their phone number when booking, \
     matching the template registered with the carriers for the SMS brandname. Placeholders: `{code}` \
     (required, once) and `{minutes}` (minutes until the code expires). Unset: `Your booking code is \
     {code}. It expires in {minutes} minutes.`",
)
.group(SMS_TEMPLATE_GROUP)
.checked(check_sms);

/// Mã vừa gửi.
#[derive(Debug, Clone)]
pub(crate) struct Challenge {
    pub id: Uuid,
    pub expires_at: Timestamp,
}

pub(crate) fn code_invalid() -> Error {
    Error::new(
        ErrorKind::Validation,
        "bookings.code_invalid",
        "The code is wrong, used or expired; ask for a new code if it has expired.",
    )
}

fn too_many_codes(retry_after: u64) -> Error {
    Error::too_many_requests(
        "bookings.too_many_codes",
        "Too many codes were asked for. Wait {seconds} seconds, then try again.",
    )
    .with_param("seconds", retry_after)
    .with_retry_after(retry_after)
}

fn phone_invalid() -> Error {
    Error::validation(vec![FieldError::new("phone", "invalid", "is not a phone number")])
}

/// Băm `code` của mã `id` bằng pepper của khách: mã 6 số chỉ có một triệu khả năng.
fn code_hash(pepper: &[u8; 32], id: Uuid, code: &str) -> String {
    let pepper: String = pepper.iter().map(|byte| format!("{byte:02x}")).collect();
    sha256(&format!("{pepper}|{id}|{code}"))
}

/// So hai chuỗi trong thời gian không phụ thuộc chỗ khác nhau đầu tiên.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Mã 6 chữ số ngẫu nhiên đều (loại bỏ phần dư để không lệch về số nhỏ).
fn random_code() -> Result<String, Error> {
    const LIMIT: u32 = 4_294_000_000;
    loop {
        let mut bytes = [0u8; 4];
        getrandom::fill(&mut bytes)
            .map_err(|error| Error::internal(format!("random number generator: {error}")))?;
        let value = u32::from_le_bytes(bytes);
        if value < LIMIT {
            return Ok(format!("{:06}", value % 1_000_000));
        }
    }
}

impl BookingsService {
    async fn pepper(&self, tenant: &TenantContext) -> Result<[u8; 32], Error> {
        let secret = self
            .secret
            .as_ref()
            .ok_or_else(|| Error::internal("module `bookings` has no secret key"))?;
        secret.derive_for(tenant.id(), OTP_PURPOSE).await
    }

    /// Gửi mã một lần tới số `raw` để khách vãng lai đặt / huỷ lịch.
    pub(crate) async fn send_code(
        &self,
        tenant: &TenantContext,
        raw: &str,
        client: Option<IpAddr>,
    ) -> Result<Challenge, Error> {
        let phone = PhoneNumber::parse(raw, DEFAULT_COUNTRY).ok_or_else(phone_invalid)?;
        let Some(sender) = self.sms.clone() else {
            return Err(sms_disabled());
        };
        if let Some(ip) = client {
            let hour = std::time::Duration::from_secs(3600);
            let by_client = Throttle::new("bookings", PER_CLIENT_PER_HOUR, hour)?;
            if let Outcome::Limited { retry_after } =
                by_client.hit(tenant, &address_key("otp-ip", ip)).await?
            {
                return Err(too_many_codes(retry_after));
            }
        }
        let at = now();
        let recent = tenant
            .db()
            .read()
            .find::<guest_challenge::Model>()
            .filter(guest_challenge::Model::PHONE.eq(phone.as_str().to_owned()))
            .filter(guest_challenge::Model::CREATED_AT.gt(at - Duration::from_hours(1)))
            .count()
            .await?;
        if u64::try_from(recent).unwrap_or(0) >= PER_PHONE_PER_HOUR {
            return Err(too_many_codes(3600));
        }
        // Ngân sách mã SMS chung của kernel (mạng /48 · /24, trần cả khách), tiêu sau hạn mức riêng ở trên.
        if let Outcome::Limited { retry_after } =
            self.sms_codes.spend(tenant, client, SmsCodeUse::Guest).await?
        {
            return Err(too_many_codes(retry_after));
        }
        let code = random_code()?;
        let id = Uuid::now_v7();
        let pepper = self.pepper(tenant).await?;
        let expires_at = at + Duration::from_mins(TTL_MINUTES);
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(guest_challenge::Model {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                phone: phone.as_str().to_owned(),
                code_hash: code_hash(&pepper, id, &code),
                attempts: 0,
                expires_at,
                consumed_at: None,
                created_at: at,
            })
            .exec()
            .await?;
        transaction.commit().await?;
        let minutes = TTL_MINUTES.to_string();
        let values = [("code", code.as_str()), ("minutes", minutes.as_str())];
        let custom = tenant_sms_text(
            self.tenant_settings.as_ref(),
            tenant,
            &CODE_SMS_TEMPLATE,
            SMS_PLACEHOLDERS,
            &values,
        )
        .await;
        let text = custom.unwrap_or_else(|| {
            fill_sms_template(CODE_SMS_DEFAULT, &values)
                .unwrap_or_else(|| CODE_SMS_DEFAULT.to_owned())
        });
        sender
            .send(SmsMessage::new(
                tenant.id(),
                phone.clone(),
                text,
                SmsPurpose::Otp,
                format!("bookings.otp:{id}"),
            ))
            .await?;
        tracing::info!(phone = %phone.masked(), "booking code sent");
        Ok(Challenge { id, expires_at })
    }

    /// Kiểm mã `code` của lần gửi `id`; đúng thì dùng hết mã và trả số điện thoại (E.164).
    pub(crate) async fn verify_code(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        code: &str,
    ) -> Result<String, Error> {
        let pepper = self.pepper(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá lần gửi mã: N lần đoán cùng lúc nối đuôi nhau, mỗi lần thấy số lần thử của
        // lần trước — không thì Postgres cho cả N cùng thấy dưới giới hạn và cùng được so mã.
        let Some(row) = transaction
            .find::<guest_challenge::Model>()
            .for_update()
            .filter(guest_challenge::Model::ID.eq(id))
            .one()
            .await?
        else {
            return Err(code_invalid());
        };
        let at = now();
        if row.consumed_at.is_some() || row.expires_at <= at || row.attempts >= MAX_ATTEMPTS {
            return Err(code_invalid());
        }
        if !same(&row.code_hash, &code_hash(&pepper, id, code.trim())) {
            transaction
                .update::<guest_challenge::Model>()
                .set_expr(
                    guest_challenge::Model::ATTEMPTS,
                    guest_challenge::Model::ATTEMPTS.expr() + Expr::value(1),
                )
                .filter(guest_challenge::Model::ID.eq(id))
                .exec()
                .await?;
            transaction.commit().await?;
            return Err(code_invalid());
        }
        // Dùng một lần: hai request cùng mã thì chỉ một bên được.
        let used = transaction
            .update::<guest_challenge::Model>()
            .set(guest_challenge::Model::CONSUMED_AT, Some(at))
            .filter(guest_challenge::Model::ID.eq(id))
            .filter(guest_challenge::Model::CONSUMED_AT.is_null())
            .exec()
            .await?;
        if used == 0 {
            return Err(code_invalid());
        }
        transaction.commit().await?;
        Ok(row.phone)
    }
}
