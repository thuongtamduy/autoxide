//! Service MFA: bật, xác nhận, kiểm và tắt TOTP.
//!
//! Tham số TOTP theo mặc định mà mọi ứng dụng authenticator hiểu: SHA-1, 6 chữ số,
//! bước 30 giây. Nhận mã của bước trước và bước sau (lệch đồng hồ tới 30 giây). Mỗi
//! mã chỉ nhận một lần: lưu bước của mã vừa dùng, chỉ nhận bước lớn hơn — kẻ nhìn
//! trộm một mã không dùng lại được nó (RFC 6238 mục 5.2).

use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::time::Timestamp;
use totp_rs::{Algorithm, Builder, Secret, Totp};
use uuid::Uuid;

use super::entity::TotpRow;
use super::recovery;
use crate::events;
use crate::role::{AdminsBefore, By};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;

/// Độ dài secret: 160 bit, như RFC 4226 khuyến nghị cho HMAC-SHA1.
const SECRET_BYTES: usize = 20;
const DIGITS: u8 = 6;
const STEP_SECONDS: u64 = 30;
/// Số bước lệch cho phép mỗi phía.
const SKEW: u16 = 1;
/// Mục đích khi mã hoá secret TOTP (`Sealer`): secret lưu đã mã hoá, gắn với khách và dòng
/// `auth_totp`; chỉ mở lúc kiểm mã.
pub(crate) const SECRET_PURPOSE: &str = "auth.totp_secret";

/// Trạng thái MFA của một người dùng.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MfaStatus {
    /// TOTP đã bật và xác nhận.
    pub totp_enabled: bool,
    /// Số recovery code chưa dùng.
    pub recovery_codes_remaining: u64,
}

/// Thứ người dùng nhập vào ứng dụng authenticator khi bắt đầu bật TOTP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TotpSetup {
    /// Secret base32, để gõ tay.
    pub secret: String,
    /// Đường dẫn `otpauth://` (định dạng Key URI), để tạo mã QR.
    pub otpauth_url: String,
}

pub(crate) struct MfaService {
    /// Khoá gốc: mã hoá secret TOTP khi lưu.
    secrets: SecretKey,
    issuer: String,
    outbox: Outbox,
    /// Tên trong app xác thực theo khách (`auth.totp_issuer`).
    policy: crate::policy::TenantPolicy,
    /// Chia sẻ bản ghi của kernel: tắt TOTP làm mất yếu tố thứ hai cuối cùng thì rút chia sẻ làm lúc giữ quyền tạm.
    shares: Option<std::sync::Arc<autoxide_kernel::unstable::access::Shares>>,
    /// `auth.require_mfa` của khách: role `admin` đòi MFA cả khi cột `requires_mfa` của nó tắt.
    mfa_policy: super::MfaPolicy,
}

impl MfaService {
    pub(crate) fn new(secrets: SecretKey, issuer: String, outbox: Outbox) -> Self {
        MfaService {
            secrets,
            issuer,
            outbox,
            policy: Default::default(),
            shares: None,
            mfa_policy: Default::default(),
        }
    }

    /// Đọc `auth.require_mfa` của khách qua `policy` (mặc định: luôn tắt).
    pub(crate) fn with_mfa_policy(mut self, policy: super::MfaPolicy) -> Self {
        self.mfa_policy = policy;
        self
    }

    /// Đọc tên trong app xác thực theo khách.
    pub(crate) fn with_policy(mut self, policy: crate::policy::TenantPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Chia sẻ bản ghi của kernel (thiếu ở chương trình rút gọn).
    pub(crate) fn with_shares(
        mut self,
        shares: Option<std::sync::Arc<autoxide_kernel::unstable::access::Shares>>,
    ) -> Self {
        self.shares = shares;
        self
    }

    /// Kiểm mã lớp thứ hai của chính người dùng `user_id` — mọi đường (đăng nhập, xác nhận lại, tắt TOTP, sinh lại
    /// recovery code) qua đây: đếm vào trần lần sai theo tài khoản (`guard`) TRƯỚC khi kiểm, đúng thì về 0; đang khoá
    /// thì 429 `auth.mfa_locked` — trừ recovery code đúng khi `allow_recovery`. `allow_recovery`: nhận cả recovery
    /// code. `false` khi sai hay chưa bật TOTP.
    pub(crate) async fn check_second_factor(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        code: &str,
        allow_recovery: bool,
    ) -> Result<bool, Error> {
        let claim = match super::guard::claim(tenant, user_id).await {
            Ok(claim) => claim,
            // Đang khoá: recovery code vẫn được kiểm (không đếm — 80 bit ngẫu nhiên, đoán không nổi), để người chỉ
            // biết mật khẩu không khoá được chủ tài khoản tới 24 giờ. TOTP vẫn bị khoá; mã sai vẫn trả lỗi khoá, không
            // lộ đúng / sai.
            Err(locked)
                if allow_recovery
                    && locked.code() == "auth.mfa_locked"
                    && recovery::looks_like_code(code) =>
            {
                if self.verify_second_factor(tenant, user_id, code).await? {
                    // Code đã dùng (đã commit): gỡ khoá hỏng thì chỉ ghi log, không trả lỗi — trả lỗi là mất code mà
                    // vẫn không vào được. Khoá còn lại tự hết hạn.
                    if let Err(error) = super::guard::clear(tenant, user_id).await {
                        tracing::warn!(user_id = %user_id, error = %error, "could not clear the MFA lock after a recovery code");
                    }
                    return Ok(true);
                }
                return Err(locked);
            }
            Err(error) => return Err(error),
        };
        let Some(claim) = claim else {
            return Ok(false);
        };
        // Lỗi giữa chừng (database): lượt đã đếm như một lần sai, không hoàn lại.
        let valid = if allow_recovery {
            self.verify_second_factor(tenant, user_id, code).await?
        } else {
            self.verify_totp(tenant, user_id, code).await?
        };
        super::guard::settle(tenant, &self.outbox, user_id, &claim, valid).await?;
        Ok(valid)
    }

    /// Như [`check_second_factor`](Self::check_second_factor), sai thì lỗi của ô `code`.
    async fn check_code_limited(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        code: &str,
        allow_recovery: bool,
    ) -> Result<(), Error> {
        if self.check_second_factor(tenant, user_id, code, allow_recovery).await? {
            Ok(())
        } else {
            Err(invalid_code())
        }
    }

    /// Xác nhận lại người đang đăng nhập bằng mã TOTP, thay cho mật khẩu ở thao tác nhạy
    /// cảm. Như mọi lần nhập mã: tính vào giới hạn sai, mã đã dùng không dùng lại được. Chưa bật
    /// TOTP thì báo `auth.mfa_not_enabled`.
    pub(crate) async fn reauthenticate(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        code: &str,
    ) -> Result<(), Error> {
        if !self.status(tenant, user_id).await?.totp_enabled {
            return Err(not_enabled());
        }
        // Lỗi "mã sai" của MFA chỉ ô `code`; mọi chỗ xác nhận lại (`/me/reauth`, tạo API key)
        // nhận mã ở ô `totp_code`, nên lỗi phải chỉ đúng ô client đã gửi.
        self.check_code_limited(tenant, user_id, code, false).await.map_err(|error| {
            if error.kind() == ErrorKind::Validation {
                let fields = error
                    .fields()
                    .iter()
                    .map(|field| {
                        let mut field = field.clone();
                        field.field = "totp_code".to_owned();
                        field
                    })
                    .collect();
                Error::validation(fields)
            } else {
                error
            }
        })
    }

    pub(crate) async fn status(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<MfaStatus, Error> {
        // Transaction ghi ngắn (chỉ đọc): vừa bật xong mà đọc từ read replica chậm thì như chưa bật.
        let transaction = tenant.db().begin_write().await?;
        let row = totp_of(&transaction, user_id).await?;
        let remaining = recovery::remaining(&transaction, user_id).await?;
        transaction.rollback().await?;
        Ok(MfaStatus {
            totp_enabled: row.is_some_and(|row| row.confirmed_at.is_some()),
            recovery_codes_remaining: remaining,
        })
    }

    /// Bắt đầu bật TOTP cho người dùng `user_id` (email `email`, hiện trong ứng dụng):
    /// sinh secret mới. Chưa có hiệu lực tới khi [`confirm_totp`](Self::confirm_totp).
    /// Gọi lại khi đang bật dở thì thay secret cũ.
    pub(crate) async fn start_totp(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        email: &str,
    ) -> Result<TotpSetup, Error> {
        let mut bytes = vec![0u8; SECRET_BYTES];
        getrandom::fill(&mut bytes)
            .map_err(|error| Error::internal(format!("random number generator: {error}")))?;
        let issuer = self.policy.totp_issuer(tenant, &self.issuer).await?;
        let totp = self.totp(bytes, email, issuer)?;
        let secret = totp.secret().to_base32();
        let otpauth_url = totp
            .to_url()
            .map_err(|error| Error::internal(format!("totp: cannot build the URL: {error:?}")))?;

        // Mã hoá TRƯỚC khi mở transaction ghi (đọc khoá gốc có thể chạm database).
        let id = Uuid::now_v7();
        let sealer = self.secrets.sealer().await?;
        let sealed =
            sealer.seal(tenant.id(), SECRET_PURPOSE, &id.to_string(), secret.as_bytes())?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng TRƯỚC dòng TOTP, cùng thứ tự với `confirm_totp` và link đăng nhập: thêm dòng TOTP
        // (foreign key tới `auth_user`) giữa chừng phải chờ dòng người dùng, khoá ngược thứ tự thì deadlock trên Postgres.
        crate::user::lock_row_in(&transaction, user_id).await?;
        // Tài khoản tự đăng ký chưa xác minh email: chưa thêm yếu tố thứ hai — người đặt nó có thể không phải chủ hộp thư.
        if crate::pending_registration::is_pending_in(&transaction, user_id).await? {
            transaction.rollback().await?;
            return Err(crate::pending_registration::verify_email_first());
        }
        let existing = totp_of(&transaction, user_id).await?;
        if existing.as_ref().is_some_and(|row| row.confirmed_at.is_some()) {
            return Err(mfa_already_enabled());
        }
        // Chỉ xoá bản chưa xác nhận: một lần `confirm_totp` đồng thời vừa xác nhận (sau lúc đọc ở trên, Postgres) thì
        // dòng đã xác nhận còn nguyên, và lần thêm dưới đây chạm index unique — trả cùng lỗi "đã bật".
        transaction
            .delete::<TotpRow>()
            .filter(TotpRow::USER_ID.eq(user_id))
            .filter(TotpRow::CONFIRMED_AT.is_null())
            .exec()
            .await?;
        let inserted = transaction
            .insert(TotpRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                user_id,
                secret: sealed,
                confirmed_at: None,
                last_used_step: None,
                created_at: Timestamp::now(),
                failed_attempts: 0,
                locked_until: None,
            })
            .exec()
            .await;
        match inserted {
            Ok(_) => {}
            Err(error) if is_unique_violation(&error) => {
                transaction.rollback().await?;
                return Err(mfa_already_enabled());
            }
            Err(error) => return Err(error),
        }
        transaction.commit().await?;
        Ok(TotpSetup { secret, otpauth_url })
    }

    /// Xác nhận việc bật TOTP bằng một mã từ ứng dụng: chứng tỏ người dùng đã lưu
    /// secret đúng. Từ đây đăng nhập cần mã. Trả về bộ recovery code (chỉ lần này).
    ///
    /// Mọi phiên khác của người dùng kết thúc (refresh token và client MCP đã duyệt thu hồi, cùng transaction, như
    /// "đăng xuất mọi thiết bị khác"): phiên mở bằng mật khẩu
    /// trước đó — có thể là của kẻ đã biết mật khẩu — không làm mới mãi được sau khi chủ tài khoản bật lớp thứ hai.
    /// `keep`: phiên đang bật (họ refresh token), giữ lại.
    pub(crate) async fn confirm_totp(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        code: &str,
        keep: Option<Uuid>,
    ) -> Result<Vec<String>, Error> {
        let row = self.row(tenant, user_id).await?.ok_or_else(setup_not_started)?;
        if row.confirmed_at.is_some() {
            return Err(Error::conflict(
                "auth.mfa_already_enabled",
                "Two-step sign-in is already on.",
            ));
        }
        let step =
            self.matching_step(tenant, &row, code, unix_now()).await?.ok_or_else(invalid_code)?;
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng: link đăng nhập nhận tài khoản chưa xác minh (khoá cùng dòng) xét "đã bật TOTP chưa"
        // rồi mới gỡ — không khoá thì TOTP vừa bật giữa hai bước đó bị gỡ mất mà phiên mở không hỏi mã.
        crate::user::lock_row_in(&transaction, user_id).await?;
        // Tài khoản tự đăng ký chưa xác minh email: chưa thêm yếu tố thứ hai — người đặt nó có thể không phải chủ hộp thư.
        if crate::pending_registration::is_pending_in(&transaction, user_id).await? {
            transaction.rollback().await?;
            return Err(crate::pending_registration::verify_email_first());
        }
        let confirmed = transaction
            .update::<TotpRow>()
            .set(TotpRow::CONFIRMED_AT, Some(now))
            .set(TotpRow::LAST_USED_STEP, Some(step))
            .filter(TotpRow::ID.eq(row.id))
            .filter(TotpRow::CONFIRMED_AT.is_null())
            .exec()
            .await?;
        if confirmed == 0 {
            // Một request khác vừa xác nhận (hay bắt đầu lại) cùng lúc.
            transaction.rollback().await?;
            return Err(setup_not_started());
        }
        let codes =
            recovery::replace(&transaction, TenantKey::new(tenant.id()), user_id, now).await?;
        // Dòng người dùng đã khoá ở trên (cùng thứ tự với refresh): kết thúc các phiên khác.
        let actor = Actor::user(user_id);
        let revoked = crate::session::SessionService::revoke_sessions_in(
            &transaction,
            tenant,
            &self.outbox,
            actor,
            user_id,
            keep,
        )
        .await?;
        let event = events::MfaEnabled { after: events::MfaMethod { method: "totp".to_owned() } };
        let subject = events::user_subject(user_id);
        self.outbox.record(&transaction, tenant, Actor::user(user_id), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, revoked, "two-step sign-in turned on");
        Ok(codes)
    }

    /// Kiểm lớp thứ hai: mã TOTP hoặc một recovery code chưa dùng. `true` nếu đúng;
    /// mã đúng thì không dùng lại được. KHÔNG đếm lần sai: bên ngoài dùng
    /// [`check_second_factor`](Self::check_second_factor).
    async fn verify_second_factor(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        code: &str,
    ) -> Result<bool, Error> {
        if !self.status(tenant, user_id).await?.totp_enabled {
            return Ok(false);
        }
        if recovery::looks_like_code(code) {
            if !recovery::is_unused(tenant, user_id, code).await? {
                return Ok(false);
            }
            let transaction = tenant.db().begin_write().await?;
            let used = recovery::redeem(&transaction, user_id, code, Timestamp::now()).await?;
            if used {
                // Cùng transaction với lần dùng mã: thư cảnh báo tới chủ tài khoản (mã dự phòng dùng được khi mất app
                // xác thực — kẻ có mật khẩu và một mã cũng vào được). Không mang mã.
                let remaining = recovery::remaining(&transaction, user_id).await?;
                let event =
                    events::RecoveryCodeUsed { after: events::RecoveryCodesLeft { remaining } };
                let subject = events::user_subject(user_id);
                self.outbox
                    .record(&transaction, tenant, Actor::user(user_id), subject, &event)
                    .await?;
            }
            transaction.commit().await?;
            if used {
                tracing::warn!(user_id = %user_id, "recovery code used");
            }
            return Ok(used);
        }
        self.verify_totp(tenant, user_id, code).await
    }

    /// Thay bộ recovery code bằng bộ mới (mã cũ hết dùng được). Cần một mã TOTP: ai
    /// chỉ cầm recovery code không tự đẻ thêm được.
    pub(crate) async fn regenerate_recovery_codes(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        code: &str,
    ) -> Result<Vec<String>, Error> {
        if !self.status(tenant, user_id).await?.totp_enabled {
            return Err(not_enabled());
        }
        self.check_code_limited(tenant, user_id, code, false).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng trước khi thay recovery code (cùng thứ tự với khoá tài khoản).
        crate::user::lock_row_in(&transaction, user_id).await?;
        let codes =
            recovery::replace(&transaction, TenantKey::new(tenant.id()), user_id, Timestamp::now())
                .await?;
        let event = events::RecoveryCodesReplaced::default();
        let subject = events::user_subject(user_id);
        self.outbox.record(&transaction, tenant, Actor::user(user_id), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, "recovery codes replaced");
        Ok(codes)
    }

    /// Kiểm một mã TOTP của người dùng đã bật MFA. `true` nếu đúng và chưa dùng; mã
    /// đúng thì không dùng lại được nữa. KHÔNG đếm lần sai (như `verify_second_factor`).
    async fn verify_totp(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        code: &str,
    ) -> Result<bool, Error> {
        self.verify_totp_at(tenant, user_id, code, unix_now()).await
    }

    async fn verify_totp_at(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        code: &str,
        now: u64,
    ) -> Result<bool, Error> {
        let row = self.row(tenant, user_id).await?;
        let Some(row) = row.filter(|row| row.confirmed_at.is_some()) else {
            return Ok(false);
        };
        let Some(step) = self.matching_step(tenant, &row, code, now).await? else {
            return Ok(false);
        };
        // Có điều kiện: hai request cùng gửi một mã thì chỉ một bên được nhận.
        let transaction = tenant.db().begin_write().await?;
        let used = transaction
            .update::<TotpRow>()
            .set(TotpRow::LAST_USED_STEP, Some(step))
            .filter(TotpRow::ID.eq(row.id))
            .filter(
                Cond::any()
                    .with(TotpRow::LAST_USED_STEP.is_null())
                    .with(TotpRow::LAST_USED_STEP.lt(Some(step))),
            )
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(used == 1)
    }

    /// Tắt TOTP, sau khi kiểm một mã TOTP hoặc recovery code. Dùng cho chính người dùng.
    pub(crate) async fn disable_totp(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        code: &str,
    ) -> Result<(), Error> {
        if !self.status(tenant, user_id).await?.totp_enabled {
            return Err(not_enabled());
        }
        // Thử gỡ rồi huỷ, TRƯỚC khi kiểm mã: kiểm là tiêu mã (recovery code mất hẳn), nên lệnh sẽ bị từ chối vì người này là
        // quản trị viên cuối cùng có MFA thì báo ngay, không mất gì. Lần gỡ thật dưới đây vẫn xét lại.
        let by = Actor::user(user_id).into();
        let all_staff = self.mfa_policy.all_staff(tenant).await?;
        let trial = tenant.db().begin_write().await?;
        self.remove_in(&trial, tenant, by, user_id, Remover::Owner, all_staff).await?;
        trial.rollback().await?;
        self.check_code_limited(tenant, user_id, code, true).await?;
        self.remove(tenant, by, user_id, Remover::Owner).await
    }

    /// Xoá MFA của người dùng mà không cần mã — cho quản trị viên khi người dùng mất
    /// thiết bị. Chưa bật thì không có gì để xoá, vẫn coi là xong.
    pub(crate) async fn reset<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        user_id: Uuid,
    ) -> Result<(), Error> {
        self.remove(tenant, by.into(), user_id, Remover::Administrator).await
    }

    /// Như [`reset`](Self::reset), do người vận hành máy chủ (CLI): đường cứu hộ khi quản trị viên cuối cùng mất thiết bị, nên
    /// không giữ lại yếu tố thứ hai của họ — họ đăng nhập bằng mật khẩu rồi bật lại.
    pub(crate) async fn reset_by_operator(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<(), Error> {
        self.remove(tenant, Actor::system().into(), user_id, Remover::Operator).await
    }

    async fn remove(
        &self,
        tenant: &TenantContext,
        by: By<'_>,
        user_id: Uuid,
        remover: Remover,
    ) -> Result<(), Error> {
        let all_staff = self.mfa_policy.all_staff(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        self.remove_in(&transaction, tenant, by, user_id, remover, all_staff).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, "two-step sign-in turned off");
        Ok(())
    }

    /// Phần ghi của [`remove`](Self::remove) trong `transaction`; lỗi thì bên gọi huỷ transaction.
    async fn remove_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        by: By<'_>,
        user_id: Uuid,
        remover: Remover,
        all_staff: bool,
    ) -> Result<(), Error> {
        let actor = by.actor();
        by.recheck(transaction, tenant, user_id).await?;
        // Khoá dòng người dùng trước, như `start_totp` / `confirm_totp` / khoá tài khoản: mọi lần ghi TOTP của một người
        // chạy lần lượt, nên "có TOTP đã xác nhận bị gỡ" không lệch vì một lần cài / xác nhận chen giữa hai câu xoá.
        crate::user::lock_row_in(transaction, user_id).await?;
        let admins = AdminsBefore::before_losing_factor(transaction, user_id, all_staff).await?;
        // Chỉ TOTP đã xác nhận mới là "đã bật": gỡ bản đang bật dở không ghi event (không sinh thư cảnh báo).
        let enabled = super::cascade::delete_all(transaction, user_id).await?;
        recovery::remove(transaction, user_id).await?;
        if remover != Remover::Operator {
            admins.ensure_kept(transaction).await?;
        }
        if enabled {
            let event = super::cascade::disabled(remover != Remover::Owner, false);
            let subject = events::user_subject(user_id);
            self.outbox.record(transaction, tenant, actor, subject, &event).await?;
            // Không còn yếu tố thứ hai nào (không passkey): quyền tạm kết thúc, chia sẻ làm bằng nó bị rút.
            let shares = self.shares.as_deref();
            crate::role::activation::end_if_second_factor_lost(
                transaction,
                tenant,
                &self.outbox,
                shares,
                actor,
                user_id,
            )
            .await?;
        }
        Ok(())
    }

    async fn row(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Option<TotpRow>, Error> {
        // Transaction ghi ngắn (chỉ đọc): vừa bật xong mà đọc từ read replica chậm thì như chưa bật.
        let transaction = tenant.db().begin_write().await?;
        let row = totp_of(&transaction, user_id).await?;
        transaction.rollback().await?;
        Ok(row)
    }

    /// Bước thời gian khớp với `code`, nếu có. Secret chỉ được mở (giải mã) ở đây.
    async fn matching_step(
        &self,
        tenant: &TenantContext,
        row: &TotpRow,
        code: &str,
        now: u64,
    ) -> Result<Option<i64>, Error> {
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        if code.len() != usize::from(DIGITS) || !code.chars().all(|c| c.is_ascii_digit()) {
            return Ok(None);
        }
        // Secret luôn lưu đã mã hoá; chữ trơn (sửa tay trong database) thì `open` báo lỗi.
        let sealer = self.secrets.sealer().await?;
        let opened = sealer.open(tenant.id(), SECRET_PURPOSE, &row.id.to_string(), &row.secret)?;
        let base32 = std::str::from_utf8(&opened)
            .map_err(|_| Error::internal("totp: stored secret is not text"))?;
        let secret = Secret::try_from_base32(base32).map_err(|error| {
            Error::internal(format!("totp: stored secret is invalid: {error:?}"))
        })?;
        // Tên trong app không ảnh hưởng mã: dùng tên của máy chủ khi chỉ kiểm mã.
        let totp = self.totp(secret.as_bytes().to_vec(), "", self.issuer.clone())?;
        // `check` trả về số thứ tự của bước khớp.
        Ok(totp.check(&code, now).map(|step| i64::try_from(step).unwrap_or(i64::MAX)))
    }

    fn totp(&self, secret: Vec<u8>, email: &str, issuer: String) -> Result<Totp, Error> {
        // Dấu `:` ngăn cách tên hệ thống và tài khoản trong URL: không được có trong email.
        let account = email.replace(':', "_");
        Builder::new()
            .with_algorithm(Algorithm::SHA1)
            .with_digits(DIGITS)
            .with_step_duration(STEP_SECONDS)
            .with_skew(SKEW)
            .with_secret(secret)
            .with_account_name(account)
            .with_issuer(Some(issuer))
            .build()
            .map_err(|error| Error::internal(format!("totp: {error:?}")))
    }
}

/// Ai gỡ yếu tố thứ hai: chính chủ, quản trị viên, hay người vận hành máy chủ (được gỡ cả của quản trị viên hợp lệ cuối cùng).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Remover {
    Owner,
    Administrator,
    Operator,
}

/// Dòng TOTP của `user_id` (đang bật hay bật dở), trong `transaction`.
async fn totp_of(transaction: &TenantTx, user_id: Uuid) -> Result<Option<TotpRow>, Error> {
    transaction.find::<TotpRow>().filter(TotpRow::USER_ID.eq(user_id)).one().await
}

fn unix_now() -> u64 {
    u64::try_from(Timestamp::now().as_unix_seconds()).unwrap_or(0)
}

/// Mã sai, hết hạn hay đã dùng: một lỗi chung (không cho biết mã gần đúng tới đâu).
pub(crate) fn invalid_code() -> Error {
    Error::validation(vec![FieldError::new(
        "code",
        "invalid",
        "is not a current code from your authenticator app or an unused recovery code, or was \
         already used; wait for the next code and try again",
    )])
}

fn setup_not_started() -> Error {
    Error::conflict(
        "auth.mfa_setup_not_started",
        "There is no two-step sign-in setup to confirm. Start the setup again.",
    )
}

fn not_enabled() -> Error {
    Error::conflict("auth.mfa_not_enabled", "Two-step sign-in is not on.")
}

mod operator;
#[cfg(test)]
mod recovery_tests;
#[cfg(test)]
pub(crate) mod tests;

fn mfa_already_enabled() -> Error {
    Error::conflict(
        "auth.mfa_already_enabled",
        "Two-step sign-in is already on. Turn it off first to set up a new device.",
    )
}
