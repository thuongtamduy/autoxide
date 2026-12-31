//! Số điện thoại đã xác minh của tài khoản (bảng `auth_user_phone`).
//!
//! - Chủ tài khoản thêm / đổi số: `start` chuẩn hoá về E.164, gửi mã 6 chữ số qua SMS (trait `SmsSender` của kernel —
//!   bộ nối nhà cung cấp là module riêng), lưu số đang chờ cùng bản băm HMAC của
//!   mã. Số cũ (nếu có) vẫn dùng tới khi số mới được xác nhận.
//! - `confirm(code)`: mã đúng, chưa hết hạn thì số chờ thành số đã xác minh. Mã sai đếm vào hạn mức thử mã.
//! - Quản trị viên (`auth.users.manage`, có mọi permission của người kia) đặt thẳng số đã xác minh (vd đã kiểm trực
//!   tiếp) hay xoá số.
//! - Module khác đọc số qua [`crate::api::VerifiedPhones`] (`notifications` gửi SMS tới người dùng); hỏi "đã xác thực
//!   chưa, ai xác thực" mà không thấy số qua `AccountVerification` của kernel (hợp đồng ổn định).
//!
//! Hạn mức (đếm trong database, đúng khi chạy nhiều máy chủ — `Throttle` của kernel, khoá lưu dạng HMAC): mỗi tài
//! khoản [`SENDS_PER_HOUR`] mã mỗi giờ, mỗi số [`SENDS_PER_NUMBER_PER_HOUR`] mã mỗi giờ trong khách và
//! `AUTOXIDE_AUTH_PHONE_CODES_PER_NUMBER` mã mỗi giờ trên toàn máy chủ (không biến API thành công cụ nhắn tin hàng loạt
//! tới số của người khác, kể cả bằng nhiều khách), mỗi khách `AUTOXIDE_AUTH_PHONE_CODES_PER_TENANT` mã mỗi giờ tới mọi
//! số (nhiều tài khoản, nhiều số không đẩy được hoá đơn SMS), mỗi tài khoản [`CONFIRMS_PER_HOUR`] lần thử mã mỗi giờ (dò 6 chữ số
//! không được). Số điện thoại là dữ liệu cá nhân: không ghi log (chỉ dạng che), event chỉ lưu bản băm ở audit.

use std::sync::Arc;

use autoxide_kernel::access::{AccountVerification, IdentityVerification, PhoneVerification};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::mail::MailTemplate;
use autoxide_kernel::module::Later;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::{Outcome, Throttle};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::phone::PhoneNumber;
use autoxide_kernel::unstable::sms::{SmsMessage, SmsPurpose, SmsSender};
use autoxide_kernel::unstable::version::Precondition;
use uuid::Uuid;

use crate::events;
use crate::role::By;
use crate::user::UserService;
use crate::user::entity::UserRow;

/// Mã sống chừng này phút.
pub(crate) const CODE_MINUTES: i64 = 10;
/// Số mã một tài khoản xin được mỗi giờ.
pub(crate) const SENDS_PER_HOUR: u32 = 5;
/// Số mã gửi tới một số điện thoại mỗi giờ (mọi tài khoản của khách cộng lại); trần chung toàn máy chủ là cấu hình.
pub(crate) const SENDS_PER_NUMBER_PER_HOUR: u32 = 5;
/// Số lần thử mã của một tài khoản mỗi giờ.
pub(crate) const CONFIRMS_PER_HOUR: u32 = 10;
const HOUR: std::time::Duration = std::time::Duration::from_secs(3600);

/// `verified_by`: chủ tài khoản nhập mã gửi qua SMS.
pub(crate) const BY_SMS: &str = "sms";
/// `verified_by`: quản trị viên đặt thẳng (đã kiểm theo cách khác).
pub(crate) const BY_ADMINISTRATOR: &str = "administrator";

/// Mục đích của khoá băm mã (dẫn từ khoá gốc, theo khách).
const CODE_KEY_PURPOSE: &str = "auth/phone-code/v1";

/// Nội dung SMS. Dùng khuôn mail của kernel cho phần dịch (`locales/vi.json`: `<key>.subject` / `<key>.text`); SMS
/// chỉ gửi phần `text`.
const CODE_SMS: MailTemplate = MailTemplate::new(
    "auth.sms.phone_code",
    "Phone verification code",
    "{code} is your verification code. It expires in {minutes} minutes. Do not share it with anyone.",
);

/// Một dòng của `auth_user_phone`.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_user_phone", scope = tenant)]
pub(crate) struct PhoneRow {
    #[record(primary_key)]
    pub user_id: Uuid,
    pub tenant_id: TenantKey,
    /// Số đã xác minh, E.164.
    pub number: Option<String>,
    pub verified_at: Option<Timestamp>,
    /// Cách số được xác minh: [`BY_SMS`] hay [`BY_ADMINISTRATOR`].
    pub verified_by: Option<String>,
    /// Số đang chờ mã, E.164.
    pub pending_number: Option<String>,
    /// HMAC-SHA256 (hex) của `user:số:mã` dưới khoá của khách; không bao giờ mã thô.
    pub code_hash: Option<String>,
    pub code_expires_at: Option<Timestamp>,
    pub updated_at: Timestamp,
}

/// Số điện thoại của một tài khoản, như chủ tài khoản (hay quản trị viên được phép) thấy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PhoneStatus {
    pub number: Option<String>,
    pub verified_at: Option<Timestamp>,
    pub verified_by: Option<String>,
    /// Số đang chờ mã; `None` khi không có hay mã đã hết hạn.
    pub pending_number: Option<String>,
    pub code_expires_at: Option<Timestamp>,
    /// Phiên bản của dòng (`updated_at`); `None`: chưa có dòng nào.
    pub version: Option<Timestamp>,
}

impl PhoneStatus {
    fn of(row: Option<PhoneRow>, now: Timestamp) -> Self {
        let Some(row) = row else {
            return PhoneStatus::default();
        };
        let live = row.code_expires_at.filter(|expires| *expires > now);
        PhoneStatus {
            number: row.number,
            verified_at: row.verified_at,
            verified_by: row.verified_by,
            pending_number: live.and(row.pending_number),
            code_expires_at: live,
            version: Some(row.updated_at),
        }
    }
}

pub(crate) struct PhoneService {
    pub users: Arc<UserService>,
    /// Bên gửi SMS. `Later`: bộ nối nhà cung cấp (module ở repo khác) có thể đăng ký sau `auth` mà không khai
    /// `Manifest::provides`; đọc lúc phục vụ. Không có thì không gửi được mã (`auth.sms_unavailable`).
    pub sms: Later<dyn SmsSender>,
    pub secrets: SecretKey,
    pub outbox: Outbox,
    pub translations: Translations,
    /// Mã nước gọi cho số viết dạng trong nước (`AUTOXIDE_AUTH_PHONE_COUNTRY_CODE`); `None`: chỉ số quốc tế.
    pub country: Option<String>,
    /// Mở khách nền tảng, nơi đếm hạn mức chung toàn máy chủ.
    pub tenants: autoxide_kernel::tenancy::TenantDirectory,
    /// Số mã gửi tới một số mỗi giờ trên toàn máy chủ (`AUTOXIDE_AUTH_PHONE_CODES_PER_NUMBER`).
    pub server_per_number: u32,
    /// Số mã một khách gửi mỗi giờ tới mọi số (`AUTOXIDE_AUTH_PHONE_CODES_PER_TENANT`).
    pub tenant_per_hour: u32,
}

impl PhoneService {
    /// Số của tài khoản `user_id` (chủ tài khoản hay quản trị viên đọc).
    pub(crate) async fn status(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<PhoneStatus, Error> {
        Ok(PhoneStatus::of(latest_row(tenant, user_id).await?, Timestamp::now()))
    }

    /// Chủ tài khoản `user_id` xin dùng số `raw`: gửi mã qua SMS, lưu số chờ. Mã cũ (nếu có) hết hiệu lực.
    pub(crate) async fn start(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        raw: &str,
        language: Language,
    ) -> Result<PhoneStatus, Error> {
        let number = self.parse(raw)?;
        let user = self.person(tenant, user_id).await?;
        crate::pending_registration::refuse_pending(tenant, user_id).await?;
        let current = self.status(tenant, user_id).await?;
        // Số do quản trị viên đặt hộ thì chủ tài khoản vẫn được tự chứng minh bằng mã: không thì họ không bao giờ đạt
        // `AccountVerification` "chủ tự xác thực" mà không phải gỡ số trước.
        if current.number.as_deref() == Some(number.as_str())
            && current.verified_by.as_deref() == Some(BY_SMS)
        {
            return Err(already_verified());
        }
        let sender = self.sms.get()?.ok_or_else(sms_unavailable)?;
        // Việc có thể lỗi mà không cần lượt (sinh mã, khoá băm, ngôn ngữ) làm TRƯỚC khi đếm: lỗi ở đây không tốn lượt.
        let code = crate::view_as::six_digits()?;
        let hash = self.code_hash(tenant, user_id, number.as_str(), &code).await?;
        let language = self.users.mail_language(tenant, user.id, language).await?;
        // Hạn mức trước khi ghi: tài khoản, số trong khách, khách, rồi số trên toàn máy chủ (mỗi bậc chỉ đếm khi bậc
        // trước còn trong hạn mức). Không có trần tổng toàn máy chủ: lý do ở `docs/DECISIONS.md`.
        let counted = self.count_send(tenant, user_id, &number).await?;
        let now = Timestamp::now();
        let expires = now + Duration::from_mins(CODE_MINUTES);
        // Lỗi giữa lúc đếm và lúc gửi (database chập chờn, tài khoản vừa bị xoá…): chưa SMS nào đi, nên trả lượt mọi
        // bậc — không thì một lần database lỗi làm hao trần của cả khách và trần chung của số.
        if let Err(error) = self.store_code(tenant, user_id, &number, &hash, now, expires).await {
            // Commit báo lỗi mà dữ liệu đã ghi: bỏ số chờ của mã không bao giờ được gửi (cố hết sức).
            if let Err(cleanup) = self.forget_code(tenant, user_id, &hash).await {
                tracing::warn!(%user_id, error = %cleanup, "pending phone code not cleared after a failed write");
            }
            refund(&counted).await;
            return Err(error);
        }

        let minutes = CODE_MINUTES.to_string();
        let text = CODE_SMS
            .render(&self.translations, language, &[("code", &code), ("minutes", &minutes)])
            .text;
        let reference = format!("auth.phone:{}", Uuid::now_v7());
        let message =
            SmsMessage::new(tenant.id(), number.clone(), text, SmsPurpose::Otp, reference);
        if let Err(error) = sender.send(message).await {
            // Mã không tới: bỏ số chờ của chính lần này (GET không báo "đang chờ mã" sai). Lỗi vĩnh viễn (`Validation`:
            // số sai, bị chặn) thì tin chắc không đi: hoàn mọi lượt. Lỗi khác có thể là tạm (hết giờ chờ sau khi nhà cung
            // cấp đã nhận tin, tin vẫn tới và vẫn tính tiền): chỉ hoàn lượt của tài khoản, giữ lượt của số — hoàn cả thì
            // cổng SMS chập chờn mở đường gửi vô hạn tới một số. Dọn dẹp cố hết sức: hỏng thì ghi log, vẫn trả lỗi gửi.
            let permanent = error.kind() == ErrorKind::Validation;
            if let Err(cleanup) = self.forget_code(tenant, user_id, &hash).await {
                tracing::warn!(%user_id, error = %cleanup, "pending phone code not cleared after a failed SMS");
            }
            let refunded = if permanent { counted.len() } else { 1 };
            refund(&counted[..refunded.min(counted.len())]).await;
            // Câu lỗi của bộ nối có thể chứa số: chỉ ghi mã lỗi.
            tracing::warn!(%user_id, phone = %number.masked(), code = error.code(), "phone verification code not sent");
            return Err(error);
        }
        tracing::info!(%user_id, phone = %number.masked(), "phone verification code sent");
        Ok(PhoneStatus {
            pending_number: Some(number.as_str().to_owned()),
            code_expires_at: Some(expires),
            version: Some(now),
            ..current
        })
    }

    /// Lưu số chờ `number` cùng mã băm `hash` của `user_id` (thay mã cũ). Kiểm quyết định trong transaction: tài khoản
    /// vẫn còn và không phải tài khoản chờ xác minh email.
    async fn store_code(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        number: &PhoneNumber,
        hash: &str,
        now: Timestamp,
        expires: Timestamp,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        lock_owner(&transaction, user_id).await?;
        if crate::pending_registration::is_pending_in(&transaction, user_id).await? {
            return Err(crate::pending_registration::verify_email_first());
        }
        let row = PhoneRow {
            user_id,
            tenant_id: TenantKey::new(tenant.id()),
            number: None,
            verified_at: None,
            verified_by: None,
            pending_number: Some(number.as_str().to_owned()),
            code_hash: Some(hash.to_owned()),
            code_expires_at: Some(expires),
            updated_at: now,
        };
        transaction
            .insert(row)
            .on_conflict_update(
                [PhoneRow::USER_ID.key()],
                [
                    PhoneRow::PENDING_NUMBER.updated(),
                    PhoneRow::CODE_HASH.updated(),
                    PhoneRow::CODE_EXPIRES_AT.updated(),
                    PhoneRow::UPDATED_AT.updated(),
                ],
            )
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Chủ tài khoản `user_id` gõ mã `code`: đúng thì số chờ thành số đã xác minh.
    pub(crate) async fn confirm(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        code: &str,
    ) -> Result<PhoneStatus, Error> {
        let limit = Throttle::new("auth", CONFIRMS_PER_HOUR, HOUR)?;
        let key = format!("phone-confirm:{user_id}");
        if let Outcome::Limited { retry_after } = limit.hit(tenant, &key).await? {
            return Err(confirm_throttled(retry_after));
        }
        let code_key = self.code_key(tenant).await?;
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<PhoneRow>()
            .filter(PhoneRow::USER_ID.eq(user_id))
            .for_update()
            .one()
            .await?;
        let Some(row) = row else {
            return Err(no_pending());
        };
        let (Some(pending), Some(stored), Some(expires)) =
            (row.pending_number.clone(), row.code_hash.clone(), row.code_expires_at)
        else {
            return Err(no_pending());
        };
        let typed = code.trim();
        let hash = hash_with(&code_key, user_id, &pending, typed);
        let matches = autoxide_kernel::secret::constant_time_eq(hash.as_bytes(), stored.as_bytes());
        if !matches || expires <= now {
            return Err(wrong_code());
        }
        // Chỉ một lần xác nhận đồng thời thắng: điều kiện trên mã đang lưu (dòng đã khoá ở Postgres; SQLite ghi tuần tự).
        let changed = transaction
            .update::<PhoneRow>()
            .set(PhoneRow::NUMBER, Some(pending.clone()))
            .set(PhoneRow::VERIFIED_AT, Some(now))
            .set(PhoneRow::VERIFIED_BY, Some(BY_SMS.to_owned()))
            .set(PhoneRow::PENDING_NUMBER, None)
            .set(PhoneRow::CODE_HASH, None)
            .set(PhoneRow::CODE_EXPIRES_AT, None)
            .set(PhoneRow::UPDATED_AT, now)
            .filter(PhoneRow::USER_ID.eq(user_id))
            .filter(PhoneRow::CODE_HASH.eq(Some(stored)))
            .exec()
            .await?;
        if changed == 0 {
            return Err(no_pending());
        }
        let event = events::PhoneVerified {
            before: row.number.clone().map(|phone| events::PhoneSnapshot { phone }),
            after: events::VerifiedPhone { phone: pending.clone(), by_administrator: false },
        };
        self.outbox
            .record(&transaction, tenant, actor, events::user_subject(user_id), &event)
            .await?;
        transaction.commit().await?;
        limit.clear(tenant, &key).await?;
        Ok(PhoneStatus {
            number: Some(pending),
            verified_at: Some(now),
            verified_by: Some(BY_SMS.to_owned()),
            pending_number: None,
            code_expires_at: None,
            version: Some(now),
        })
    }

    /// Quản trị viên đặt số `raw` làm số đã xác minh của `user_id` (người gọi đã kiểm quyền). Số chờ (nếu có) bị bỏ.
    /// `seen`: điều người gọi đã thấy; không còn đúng thì 412.
    pub(crate) async fn set_verified<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        user_id: Uuid,
        raw: &str,
        seen: Precondition,
    ) -> Result<PhoneStatus, Error> {
        let by = by.into();
        let actor = by.actor();
        let number = self.parse(raw)?;
        self.person(tenant, user_id).await?;
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        by.recheck(&transaction, tenant, user_id).await?;
        lock_owner(&transaction, user_id).await?;
        let before = transaction
            .find::<PhoneRow>()
            .filter(PhoneRow::USER_ID.eq(user_id))
            .for_update()
            .one()
            .await?;
        if let Err(error) = seen.check(before.as_ref().map(|row| row.updated_at)) {
            transaction.rollback().await?;
            return Err(error);
        }
        // Đặt lại đúng số chủ tài khoản đã tự chứng minh: giữ bằng chứng đó, không hạ thành "quản trị viên đặt".
        let proved = before.as_ref().filter(|row| {
            row.number.as_deref() == Some(number.as_str())
                && row.verified_by.as_deref() == Some(BY_SMS)
        });
        let (verified_at, verified_by) = match proved {
            Some(row) => (row.verified_at, BY_SMS),
            None => (Some(now), BY_ADMINISTRATOR),
        };
        let before = before.and_then(|row| row.number);
        let row = PhoneRow {
            user_id,
            tenant_id: TenantKey::new(tenant.id()),
            number: Some(number.as_str().to_owned()),
            verified_at,
            verified_by: Some(verified_by.to_owned()),
            pending_number: None,
            code_hash: None,
            code_expires_at: None,
            updated_at: now,
        };
        transaction
            .insert(row)
            .on_conflict_update(
                [PhoneRow::USER_ID.key()],
                [
                    PhoneRow::NUMBER.updated(),
                    PhoneRow::VERIFIED_AT.updated(),
                    PhoneRow::VERIFIED_BY.updated(),
                    PhoneRow::PENDING_NUMBER.updated(),
                    PhoneRow::CODE_HASH.updated(),
                    PhoneRow::CODE_EXPIRES_AT.updated(),
                    PhoneRow::UPDATED_AT.updated(),
                ],
            )
            .exec()
            .await?;
        if before.as_deref() != Some(number.as_str()) {
            let event = events::PhoneVerified {
                before: before.map(|phone| events::PhoneSnapshot { phone }),
                after: events::VerifiedPhone {
                    phone: number.as_str().to_owned(),
                    by_administrator: true,
                },
            };
            self.outbox
                .record(&transaction, tenant, actor, events::user_subject(user_id), &event)
                .await?;
        }
        transaction.commit().await?;
        Ok(PhoneStatus {
            number: Some(number.as_str().to_owned()),
            verified_at,
            verified_by: Some(verified_by.to_owned()),
            pending_number: None,
            code_expires_at: None,
            version: Some(now),
        })
    }

    /// Xoá số (đã xác minh và đang chờ) của `user_id`. `reason`: `user` hay `administrator`. Không có số: không đổi gì.
    pub(crate) async fn remove<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        user_id: Uuid,
        reason: &str,
        seen: Precondition,
    ) -> Result<(), Error> {
        let by = by.into();
        let actor = by.actor();
        let transaction = tenant.db().begin_write().await?;
        by.recheck(&transaction, tenant, user_id).await?;
        if seen != Precondition::Missing {
            let row = transaction
                .find::<PhoneRow>()
                .filter(PhoneRow::USER_ID.eq(user_id))
                .for_update()
                .one()
                .await?;
            if let Err(error) = seen.check(row.map(|row| row.updated_at)) {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        remove_in(&transaction, tenant, &self.outbox, actor, user_id, reason).await?;
        transaction.commit().await
    }

    /// Đếm một lần gửi mã ở mọi bậc hạn mức; vượt bậc nào thì `auth.phone_code_throttled`. Trả các lượt đã đếm (để hoàn
    /// lại khi gửi lỗi).
    async fn count_send(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        number: &PhoneNumber,
    ) -> Result<Vec<(Throttle, TenantContext, String)>, Error> {
        // Bậc chung toàn máy chủ đếm ở khách nền tảng (một bộ đếm cho mọi khách): ai tạo được
        // nhiều khách cũng không nhân được số SMS gửi tới một số (SMS pumping). Khoá là số, không mang khách.
        // Đứng cuối: một tài khoản hay một khách đã hết hạn mức của mình không chạm được tới nó, nên không gửi dồn dập để khoá
        // số của người khác với mọi khách.
        let platform = self.tenants.platform_tenant(&crate::cross_tenant::PLATFORM)?;
        let levels = [
            (SENDS_PER_HOUR, tenant.clone(), format!("phone-code:user:{user_id}")),
            (
                SENDS_PER_NUMBER_PER_HOUR,
                tenant.clone(),
                format!("phone-code:number:{}", number.as_str()),
            ),
            // Trần tổng của khách: nhiều tài khoản xin mã cho nhiều số khác nhau (mỗi số, mỗi tài khoản đều chưa chạm
            // trần) vẫn không đẩy được hoá đơn SMS của nhà vận hành lên quá mức này mỗi giờ.
            (self.tenant_per_hour, tenant.clone(), "phone-code:tenant".to_owned()),
            (
                self.server_per_number,
                platform,
                format!("phone-code:server-number:{}", number.as_str()),
            ),
        ];
        let mut counted = Vec::new();
        for (limit, counted_in, key) in levels {
            let throttle = Throttle::new("auth", limit, HOUR)?;
            // Bộ đếm lỗi (vd database của khách nền tảng hỏng): không SMS nào đi, nên trả lượt các bậc đã đếm.
            let outcome = match throttle.hit(&counted_in, &key).await {
                Ok(outcome) => outcome,
                Err(error) => {
                    refund(&counted).await;
                    return Err(error);
                }
            };
            if let Outcome::Limited { retry_after } = outcome {
                // Bậc này từ chối: không gửi gì, nên trả lại lượt các bậc trước (người dùng của khách này không mất
                // hạn mức tài khoản vì số đã hết trần chung do người khác).
                refund(&counted).await;
                return Err(send_throttled(retry_after));
            }
            counted.push((throttle, counted_in, key));
        }
        Ok(counted)
    }

    /// Bỏ số chờ của lần gửi có mã băm `hash` (gửi SMS lỗi); dòng không còn gì thì xoá. Lần gửi mới hơn đã thay mã thì
    /// không đổi gì.
    async fn forget_code(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        hash: &str,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<PhoneRow>()
            .set(PhoneRow::PENDING_NUMBER, None)
            .set(PhoneRow::CODE_HASH, None)
            .set(PhoneRow::CODE_EXPIRES_AT, None)
            .filter(PhoneRow::USER_ID.eq(user_id))
            .filter(PhoneRow::CODE_HASH.eq(Some(hash.to_owned())))
            .exec()
            .await?;
        transaction
            .delete::<PhoneRow>()
            .filter(PhoneRow::USER_ID.eq(user_id))
            .filter(PhoneRow::NUMBER.is_null())
            .filter(PhoneRow::PENDING_NUMBER.is_null())
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Số `raw` ở dạng E.164; sai dạng thì lỗi trường `phone`.
    fn parse(&self, raw: &str) -> Result<PhoneNumber, Error> {
        let parsed = match &self.country {
            Some(country) => PhoneNumber::parse(raw, country),
            None => {
                let trimmed = raw.trim();
                // Không có mã nước mặc định: chỉ nhận số quốc tế (`+…`, `00…`) — core không đoán nước.
                (trimmed.starts_with('+') || trimmed.starts_with("00"))
                    .then(|| PhoneNumber::parse(trimmed, "0"))
                    .flatten()
            }
        };
        parsed.ok_or_else(|| {
            let field = if self.country.is_some() {
                FieldError::new(
                    "phone",
                    "phone",
                    "must be a phone number of 8 to 15 digits, like `+84912345678` or `0912345678`",
                )
            } else {
                FieldError::new(
                    "phone",
                    "phone",
                    "must be an international phone number of 8 to 15 digits, like `+84912345678`",
                )
            };
            Error::validation(vec![field])
        })
    }

    /// Tài khoản `user_id` có thật và là người (tài khoản dịch vụ không có dữ liệu cá nhân).
    async fn person(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<crate::api::User, Error> {
        // Bản vừa commit: dẫn tới một lần ghi số.
        let user = self
            .users
            .get_latest(tenant, user_id)
            .await?
            .ok_or_else(|| crate::user::user_not_found(user_id))?;
        if user.service_account {
            return Err(crate::user::not_a_person(user_id));
        }
        Ok(user)
    }

    /// HMAC-SHA256 (hex) của mã, gắn với người dùng và số: mã của số này không xác nhận được số khác, và bảng bị lộ mà
    /// không có khoá của máy chủ thì không dò ngược được.
    async fn code_hash(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        number: &str,
        code: &str,
    ) -> Result<String, Error> {
        Ok(hash_with(&self.code_key(tenant).await?, user_id, number, code))
    }

    /// Khoá băm mã của khách. Lấy TRƯỚC transaction ghi: lần đầu trong tiến trình có thể phải đọc khoá gốc từ database.
    async fn code_key(&self, tenant: &TenantContext) -> Result<[u8; 32], Error> {
        self.secrets.derive_for(tenant.id(), CODE_KEY_PURPOSE).await
    }
}

fn hash_with(key: &[u8; 32], user_id: Uuid, number: &str, code: &str) -> String {
    use autoxide_kernel::secret::{hex, hmac_sha256};
    hex(&hmac_sha256(key, format!("{user_id}:{number}:{code}").as_bytes()))
}

#[autoxide_kernel::async_trait]
// Bản vừa commit (`read_latest`): bên gọi kiểm số ngay trước khi gửi SMS; bản sao trễ thì số vừa gỡ vẫn nhận tin.
impl crate::api::VerifiedPhones for PhoneService {
    async fn verified_phone(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<PhoneNumber>, Error> {
        let row = latest_row(tenant, user_id).await?;
        Ok(row.and_then(|row| row.number).as_deref().and_then(stored_number))
    }
}

// Module khác hỏi ngay trước khi cho làm (đăng bài): cũng bản vừa commit. Không bao giờ trả số.
#[autoxide_kernel::async_trait]
impl AccountVerification for PhoneService {
    async fn phone(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<PhoneVerification>, Error> {
        let Some(row) = latest_row(tenant, user_id).await? else {
            return Ok(None);
        };
        let Some(number) = row.number.as_deref().and_then(stored_number) else {
            return Ok(None);
        };
        let mobile = number.is_vietnam_mobile();
        // Chỉ `sms` là chủ tự chứng minh; giá trị khác (kể cả giá trị lạ) coi là không phải chủ.
        Ok(Some(match row.verified_by.as_deref() {
            Some(BY_SMS) => PhoneVerification::by_owner(mobile),
            _ => PhoneVerification::by_administrator(mobile),
        }))
    }

    // Hợp đồng là một trait nên một service công bố; dữ liệu và luật của phần này ở `identity_verification`.
    async fn identities(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Vec<IdentityVerification>, Error> {
        crate::identity_verification::current(tenant, user_id).await
    }
}

/// Khoá dòng tài khoản `user_id` tới hết `transaction`: hai lần ghi số của cùng người nối đuôi nhau, kể cả khi chưa có dòng
/// số nào để khoá.
async fn lock_owner(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    let owner = transaction.find::<UserRow>().filter(UserRow::ID.eq(user_id)).for_update();
    owner.one().await?.map(|_| ()).ok_or_else(|| crate::user::user_not_found(user_id))
}

/// Dòng số điện thoại của `user_id`, bản vừa commit.
async fn latest_row(tenant: &TenantContext, user_id: Uuid) -> Result<Option<PhoneRow>, Error> {
    let latest = tenant.db().read_latest();
    latest.find::<PhoneRow>().filter(PhoneRow::USER_ID.eq(user_id)).one().await
}

/// Số đã lưu (E.164, `+…`): mã nước mặc định không dùng tới.
fn stored_number(number: &str) -> Option<PhoneNumber> {
    PhoneNumber::parse(number, "0")
}

/// Xoá số (đã xác minh và đang chờ) của `user_id` trong `transaction`; có số đã xác minh thì ghi `auth.phone_removed`
/// với lý do `reason` (`user`, `administrator`, `locked_out`).
pub(crate) async fn remove_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
    reason: &str,
) -> Result<(), Error> {
    let row = transaction
        .find::<PhoneRow>()
        .filter(PhoneRow::USER_ID.eq(user_id))
        .for_update()
        .one()
        .await?;
    let Some(row) = row else {
        return Ok(());
    };
    transaction.delete::<PhoneRow>().filter(PhoneRow::USER_ID.eq(user_id)).exec().await?;
    if let Some(phone) = row.number {
        let event = events::PhoneRemoved {
            before: events::PhoneSnapshot { phone },
            after: events::RemovedPhone { reason: reason.to_owned() },
        };
        outbox.record(transaction, tenant, actor, events::user_subject(user_id), &event).await?;
    }
    Ok(())
}

/// Trả lại một lượt ở từng bậc đã đếm; cố hết sức (hỏng thì ghi log).
async fn refund(counted: &[(Throttle, TenantContext, String)]) {
    for (throttle, counted_in, key) in counted {
        if let Err(error) = throttle.refund(counted_in, key).await {
            tracing::warn!(%error, "phone code rate limit not refunded");
        }
    }
}

fn send_throttled(retry_after: u64) -> Error {
    Error::too_many_requests(
        "auth.phone_code_throttled",
        "Too many verification codes were sent for this account, to this number, or by this tenant. Wait {seconds} \
         seconds, then try again.",
    )
    .with_param("seconds", retry_after)
    .with_retry_after(retry_after)
}

fn confirm_throttled(retry_after: u64) -> Error {
    Error::too_many_requests(
        "auth.phone_confirm_throttled",
        "Too many wrong phone verification codes for this account. Wait {seconds} seconds, then try again.",
    )
    .with_param("seconds", retry_after)
    .with_retry_after(retry_after)
}

fn wrong_code() -> Error {
    Error::validation(vec![FieldError::new(
        "code",
        "invalid",
        "is wrong or expired; ask for a new code with PUT /api/v1/auth/me/phone",
    )])
}

fn no_pending() -> Error {
    Error::conflict(
        "auth.phone_not_pending",
        "No phone number is waiting for a code. Add one with `PUT /api/v1/auth/me/phone`; a code is sent to it.",
    )
}

fn already_verified() -> Error {
    Error::conflict(
        "auth.phone_already_verified",
        "You already verified this phone number for your account.",
    )
}

fn sms_unavailable() -> Error {
    Error::unavailable(
        "auth.sms_unavailable",
        "SMS cannot be sent for this tenant (no SMS provider module is installed), so a phone number cannot \
         be verified. Ask the server operator.",
    )
}
