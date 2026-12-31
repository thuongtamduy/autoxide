//! Service passkey: đăng ký, liệt kê, xoá passkey của người dùng; đăng nhập bằng passkey.
//!
//! Mỗi nghi thức (đăng ký hay đăng nhập) gồm hai request: bắt đầu (máy chủ tạo challenge,
//! lưu trạng thái vào `auth_passkey_ceremony`, trả tuỳ chọn cho trình duyệt) và hoàn tất
//! (trình duyệt gửi câu trả lời của authenticator). Trạng thái nằm trong database nên máy
//! chủ nào hoàn tất cũng được; mỗi nghi thức dùng đúng một lần (câu `DELETE` có điều kiện
//! quyết khi hai request cùng dùng).

use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::Value;
use uuid::Uuid;

use super::entity::{CeremonyRow, PasskeyRow};
use super::webauthn::{Engine, Rejected};
use crate::config::PasskeyConfig;
use crate::events;
use crate::mfa::Remover;
use crate::role::{AdminsBefore, By};
use crate::session::{SessionService, Tokens};
use crate::user::UserService;

/// Nghi thức sống chừng này — bằng thời gian chờ thư viện đặt cho trình duyệt (5 phút).
const CEREMONY_MINUTES: i64 = 5;
/// Độ dài tối đa của tên passkey.
const NAME_MAX_LENGTH: usize = 100;
/// Mỗi người tối đa chừng này passkey.
const MAX_PASSKEYS: usize = 20;

/// Nghi thức vừa bắt đầu: gửi `options` cho `navigator.credentials.create()` /
/// `.get()` của trình duyệt, giữ `id` để hoàn tất.
pub(crate) struct Ceremony {
    pub id: Uuid,
    pub options: Value,
}

pub(crate) struct PasskeyService {
    users: Arc<UserService>,
    sessions: Arc<SessionService>,
    outbox: Outbox,
    /// Cấu hình của máy chủ; `None`: passkey tắt ở khách chưa đặt `auth.passkey_rp_id`.
    server: Option<PasskeyConfig>,
    /// Đọc `auth.passkey_rp_id` của khách, kiểm còn là tên miền đã xác minh của khách đó.
    links: autoxide_kernel::tenancy::SiteLinks,
}

impl PasskeyService {
    pub(crate) fn new(
        users: Arc<UserService>,
        sessions: Arc<SessionService>,
        outbox: Outbox,
        config: Option<&PasskeyConfig>,
    ) -> Result<Self, Error> {
        // Kiểm cấu hình của máy chủ ngay lúc khởi động: sai thì báo sớm, không đợi lần dùng đầu.
        config.map(Engine::new).transpose().map_err(|Rejected(reason)| {
            Error::internal(format!("passkey configuration: {reason}"))
        })?;
        Ok(PasskeyService {
            users,
            sessions,
            outbox,
            server: config.cloned(),
            links: autoxide_kernel::tenancy::SiteLinks::default(),
        })
    }

    /// Đọc RP ID theo khách (`auth.passkey_rp_id`) qua `links` của kernel.
    pub(crate) fn with_links(mut self, links: autoxide_kernel::tenancy::SiteLinks) -> Self {
        self.links = links;
        self
    }

    /// Cấu hình passkey của khách `tenant`: tên miền đã xác minh của khách (`auth.passkey_rp_id`, origin
    /// `https://<tên miền>`), không thì của máy chủ; `None` khi cả hai đều không có.
    pub(crate) async fn config_for(
        &self,
        tenant: &TenantContext,
    ) -> Result<Option<PasskeyConfig>, Error> {
        Ok(match self.links.own_domain(tenant, &super::TENANT_RP_ID).await? {
            Some(domain) => {
                Some(PasskeyConfig { origins: vec![format!("https://{domain}")], rp_id: domain })
            }
            None => self.server.clone(),
        })
    }

    // Dựng mỗi lần (chỉ đọc tên miền, rẻ): RP ID theo khách và có thể đổi giữa hai lần gọi.
    async fn engine(&self, tenant: &TenantContext) -> Result<Engine, Error> {
        let config = self.config_for(tenant).await?.ok_or_else(|| {
            Error::forbidden(
                "auth.passkeys_disabled",
                "Passkey sign-in is not enabled here. The server's operator turns it on with \
                 AUTOXIDE_AUTH_PASSKEY_RP_ID, or the tenant with the setting `auth.passkey_rp_id`.",
            )
        })?;
        Engine::new(&config)
            .map_err(|Rejected(reason)| Error::internal(format!("passkey configuration: {reason}")))
    }

    /// Bắt đầu đăng ký một passkey cho người dùng `user_id` (đã đăng nhập).
    /// Đòi mật khẩu hiện tại: access token bị lộ không đủ để gắn passkey của kẻ gian vào
    /// tài khoản.
    pub(crate) async fn start_registration<'a>(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        confirm: impl Into<crate::reauth::Confirm<'a>>,
    ) -> Result<Ceremony, Error> {
        let engine = self.engine(tenant).await?;
        // Tài khoản chờ xác minh email: không mở nghi thức, không tiêu bước xác nhận lại (lần quyết định ở
        // `finish_registration`, dưới khoá dòng).
        crate::pending_registration::refuse_pending(tenant, user_id).await?;
        confirm.into().check_mailbox_when_pending(&self.sessions, tenant, user_id).await?;
        let user = self
            .users
            .get(tenant, user_id)
            .await?
            .ok_or_else(|| crate::user::user_not_found(user_id))?;
        let existing = tenant
            .db()
            .read()
            .find::<PasskeyRow>()
            .filter(PasskeyRow::USER_ID.eq(user_id))
            .all()
            .await?;
        if existing.len() >= MAX_PASSKEYS {
            return Err(Error::conflict(
                "auth.passkey_limit",
                "You already have {limit} passkeys. Remove one you no longer use first.",
            )
            .with_param("limit", MAX_PASSKEYS));
        }
        // Mọi passkey của một người dùng chung một user handle.
        let handle = existing
            .first()
            .map(|row| row.user_handle.clone())
            .unwrap_or_else(Engine::new_user_handle);
        let ids: Vec<Vec<u8>> = existing.into_iter().map(|row| row.credential_id).collect();
        let started = engine.start_registration(&handle, &user.email, &user.name, &ids).map_err(
            |Rejected(reason)| Error::internal(format!("passkey registration: {reason}")),
        )?;
        self.save_ceremony(tenant, Some(user_id), started.state, started.options).await
    }

    /// Hoàn tất đăng ký: kiểm câu trả lời `credential` rồi lưu passkey tên `name`.
    pub(crate) async fn finish_registration(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        ceremony_id: Uuid,
        name: &str,
        credential: &Value,
    ) -> Result<super::Passkey, Error> {
        let engine = self.engine(tenant).await?;
        let name = check_name(name)?;
        // Đọc nghi thức, kiểm câu trả lời, rồi dùng nghi thức và lưu passkey trong CÙNG một
        // transaction: đổi / đặt lại mật khẩu xoá nghi thức đang dở trong transaction của nó,
        // nên passkey mở bằng mật khẩu cũ không lọt vào sau khi mật khẩu đã đổi.
        let state = self.read_ceremony(tenant, ceremony_id, Some(user_id)).await?;
        let registered =
            engine.finish_registration(&state, credential).map_err(|Rejected(reason)| {
                Error::bad_request(
                    "auth.passkey_rejected",
                    "The passkey was not accepted: {reason}. Try adding it again.",
                )
                .with_param("reason", reason)
            })?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng như khi bật TOTP: link đăng nhập nhận tài khoản chưa xác minh xét "có passkey chưa"
        // rồi mới gỡ.
        crate::user::lock_row_in(&transaction, user_id).await?;
        // Tài khoản tự đăng ký chưa xác minh email: chưa thêm yếu tố thứ hai — người đặt nó có thể không phải chủ hộp thư.
        if crate::pending_registration::is_pending_in(&transaction, user_id).await? {
            transaction.rollback().await?;
            return Err(crate::pending_registration::verify_email_first());
        }
        if !take_ceremony_in(&transaction, ceremony_id).await? {
            transaction.rollback().await?;
            return Err(invalid_ceremony());
        }
        let row = PasskeyRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id,
            credential_id: registered.credential_id,
            user_handle: registered.user_handle,
            static_state: registered.static_state,
            dynamic_state: registered.dynamic_state,
            name,
            created_at: Timestamp::now(),
            last_used_at: None,
            aaguid: registered.aaguid,
        };
        transaction.insert(row.clone()).exec().await.map_err(|error| {
            if is_unique_violation(&error) {
                Error::conflict(
                    "auth.passkey_already_registered",
                    "This passkey is already registered.",
                )
            } else {
                error
            }
        })?;
        let event = events::PasskeyAdded(Change::created(events::PasskeySnapshot {
            name: row.name.clone(),
        }));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::user(user_id),
                events::user_subject(user_id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, passkey_id = %row.id, "passkey added");
        Ok(row)
    }

    /// Passkey của người dùng `user_id`, mới thêm trước (mặc định).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<super::Passkey>, Error> {
        tenant
            .db()
            .read()
            .find::<PasskeyRow>()
            .filter(PasskeyRow::USER_ID.eq(user_id))
            .page(PasskeyRow::ID, page)
            .await
    }

    /// Xoá passkey `id` của người dùng `user_id` (chính người đó gỡ).
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        self.remove(tenant, Actor::user(user_id).into(), user_id, id, Remover::Owner).await
    }

    /// Quản trị viên (`by`) gỡ passkey `id` của người dùng `user_id`; event ghi
    /// `by_administrator`. Bên gọi đã kiểm permission và `require_covers`.
    pub(crate) async fn remove_for<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        user_id: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        self.remove(tenant, by.into(), user_id, id, Remover::Administrator).await
    }

    /// Quản trị viên (`by`) gỡ mọi passkey của `user_id`. Trả số passkey đã gỡ.
    pub(crate) async fn remove_all_for<'a>(
        &self,
        tenant: &TenantContext,
        by: impl Into<By<'a>>,
        user_id: Uuid,
    ) -> Result<u64, Error> {
        self.remove_all(tenant, by.into(), user_id, Remover::Administrator).await
    }

    /// Như [`remove_all_for`](Self::remove_all_for), do người vận hành máy chủ (CLI): đường cứu hộ, như
    /// `MfaService::reset_by_operator`.
    pub(crate) async fn remove_all_by_operator(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<u64, Error> {
        self.remove_all(tenant, Actor::system().into(), user_id, Remover::Operator).await
    }

    async fn remove_all(
        &self,
        tenant: &TenantContext,
        by: By<'_>,
        user_id: Uuid,
        remover: Remover,
    ) -> Result<u64, Error> {
        let actor = by.actor();
        let all_staff = self.users.mfa_policy().all_staff(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        by.recheck(&transaction, tenant, user_id).await?;
        // Khoá dòng người dùng trước (như kích hoạt quyền tạm): mất yếu tố thứ hai cuối cùng và kích hoạt role cần MFA
        // xét lần lượt.
        crate::user::lock_row_in(&transaction, user_id).await?;
        let admins = AdminsBefore::before_losing_factor(&transaction, user_id, all_staff).await?;
        let rows =
            transaction.find::<PasskeyRow>().filter(PasskeyRow::USER_ID.eq(user_id)).all().await?;
        for row in &rows {
            transaction.delete::<PasskeyRow>().filter(PasskeyRow::ID.eq(row.id)).exec().await?;
            let event = removed_event(&row.name, true);
            let subject = events::user_subject(user_id);
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        }
        if remover != Remover::Operator {
            admins.ensure_kept(&transaction).await?;
        }
        if !rows.is_empty() {
            self.users
                .end_temporary_access_if_no_second_factor(&transaction, tenant, actor, user_id)
                .await?;
        }
        transaction.commit().await?;
        let removed = rows.len() as u64;
        tracing::info!(user_id = %user_id, removed, "passkeys removed by an administrator");
        Ok(removed)
    }

    async fn remove(
        &self,
        tenant: &TenantContext,
        by: By<'_>,
        user_id: Uuid,
        id: Uuid,
        remover: Remover,
    ) -> Result<(), Error> {
        let actor = by.actor();
        let all_staff = self.users.mfa_policy().all_staff(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        by.recheck(&transaction, tenant, user_id).await?;
        // Khoá dòng người dùng trước, như `remove_all`.
        crate::user::lock_row_in(&transaction, user_id).await?;
        let admins = AdminsBefore::before_losing_factor(&transaction, user_id, all_staff).await?;
        let row = transaction
            .find::<PasskeyRow>()
            .filter(PasskeyRow::ID.eq(id))
            .one()
            .await?
            .filter(|row| row.user_id == user_id)
            .ok_or_else(|| passkey_not_found(id))?;
        let deleted =
            transaction.delete::<PasskeyRow>().filter(PasskeyRow::ID.eq(id)).exec().await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Err(passkey_not_found(id));
        }
        admins.ensure_kept(&transaction).await?;
        let event = removed_event(&row.name, remover != Remover::Owner);
        self.outbox
            .record(&transaction, tenant, actor, events::user_subject(user_id), &event)
            .await?;
        // Passkey cuối và không TOTP: quyền tạm kết thúc, chia sẻ làm bằng nó bị rút.
        self.users
            .end_temporary_access_if_no_second_factor(&transaction, tenant, actor, user_id)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Bắt đầu đăng nhập bằng passkey (chưa biết là ai).
    pub(crate) async fn start_login(&self, tenant: &TenantContext) -> Result<Ceremony, Error> {
        let started =
            self.engine(tenant).await?.start_login().map_err(|Rejected(reason)| {
                Error::internal(format!("passkey sign-in: {reason}"))
            })?;
        self.save_ceremony(tenant, None, started.state, started.options).await
    }

    /// Hoàn tất đăng nhập: kiểm câu trả lời `credential`, cấp cặp token như đăng nhập
    /// bằng mật khẩu. Passkey đã xác minh người dùng (vân tay, PIN…) nên không hỏi thêm
    /// mã TOTP.
    pub(crate) async fn finish_login(
        &self,
        tenant: &TenantContext,
        ceremony_id: Uuid,
        credential: &Value,
        user_agent: Option<&str>,
    ) -> Result<Tokens, Error> {
        let stored = self.verify_assertion(tenant, ceremony_id, credential).await?;
        self.sessions.login_with_passkey(tenant, stored.user_id, stored.id, user_agent).await
    }

    /// Xác nhận lại người đang đăng nhập `user_id` bằng passkey, thay cho mật khẩu ở thao
    /// tác nhạy cảm (tạo API key). Nghi thức lấy từ `POST /login/passkey/options` như khi đăng
    /// nhập; passkey phải là của chính `user_id`. Trả ID của passkey đã dùng.
    pub(crate) async fn reauthenticate(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        ceremony_id: Uuid,
        credential: &Value,
    ) -> Result<Uuid, Error> {
        let stored = self.verify_assertion(tenant, ceremony_id, credential).await?;
        if stored.user_id != user_id {
            tracing::info!(passkey_id = %stored.id, "passkey of another account used to confirm");
            return Err(sign_in_failed());
        }
        Ok(stored.id)
    }

    /// Kiểm câu trả lời của nghi thức đăng nhập `ceremony_id` (dùng hết nghi thức), cập nhật bộ
    /// đếm và lần dùng cuối; trả passkey đã ký.
    async fn verify_assertion(
        &self,
        tenant: &TenantContext,
        ceremony_id: Uuid,
        credential: &Value,
    ) -> Result<PasskeyRow, Error> {
        let engine = self.engine(tenant).await?;
        // Đọc câu trả lời trước khi dùng nghi thức: JSON hỏng thì nghi thức còn dùng được.
        let assertion = engine.read_assertion(credential).map_err(|Rejected(reason)| {
            Error::validation(vec![
                FieldError::new("credential", "invalid", "is not valid: {reason}")
                    .with_param("reason", reason),
            ])
        })?;
        let state = self.take_ceremony(tenant, ceremony_id, None).await?;
        // Bản vừa commit: passkey vừa gỡ không được nhận (xác nhận lại không kiểm lại nó trong transaction ghi).
        let stored = tenant
            .db()
            .read_latest()
            .find::<PasskeyRow>()
            .filter(PasskeyRow::CREDENTIAL_ID.eq(assertion.credential_id().to_vec()))
            .one()
            .await?;
        let Some(stored) = stored else {
            tracing::info!("passkey sign-in with an unknown credential");
            return Err(sign_in_failed());
        };
        let verified = engine.finish_login(
            &state,
            &assertion,
            &stored.user_handle,
            &stored.static_state,
            &stored.dynamic_state,
        );
        let dynamic = match verified {
            Ok(dynamic) => dynamic,
            Err(Rejected(reason)) => {
                tracing::info!(passkey_id = %stored.id, reason, "passkey sign-in rejected");
                return Err(sign_in_failed());
            }
        };
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<PasskeyRow>()
            .set(PasskeyRow::LAST_USED_AT, Some(Timestamp::now()))
            .filter(PasskeyRow::ID.eq(stored.id));
        let counted = dynamic.is_some();
        if let Some(dynamic) = dynamic {
            // Ghi có điều kiện (so-và-đổi): chỉ khi bộ đếm vẫn là bản vừa kiểm. Hai lần đăng nhập
            // cùng lúc bằng cùng một chữ ký (hay một bản sao của authenticator) không cùng thắng.
            update = update
                .set(PasskeyRow::DYNAMIC_STATE, dynamic)
                .filter(PasskeyRow::DYNAMIC_STATE.eq(stored.dynamic_state.clone()));
        }
        let written = update.exec().await?;
        transaction.commit().await?;
        if counted && written == 0 {
            tracing::info!(passkey_id = %stored.id, "passkey sign-in lost a race on its counter");
            return Err(sign_in_failed());
        }
        Ok(stored)
    }

    async fn save_ceremony(
        &self,
        tenant: &TenantContext,
        user_id: Option<Uuid>,
        state: Vec<u8>,
        options: Value,
    ) -> Result<Ceremony, Error> {
        let id = Uuid::now_v7();
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(CeremonyRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                user_id,
                state,
                expires_at: Timestamp::now() + Duration::from_mins(CEREMONY_MINUTES),
            })
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(Ceremony { id, options })
    }

    /// Trạng thái của nghi thức `id` (của `user_id`, nếu là đăng ký), còn hạn; chưa dùng nó.
    async fn read_ceremony(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        user_id: Option<Uuid>,
    ) -> Result<Vec<u8>, Error> {
        // Transaction ghi ngắn (chỉ đọc): nghi thức vừa lưu ở máy chủ khác phải thấy ngay, không chờ read replica.
        let transaction = tenant.db().begin_write().await?;
        let row = transaction.find::<CeremonyRow>().filter(CeremonyRow::ID.eq(id)).one().await?;
        transaction.rollback().await?;
        let row = row
            .filter(|row| row.user_id == user_id && row.expires_at > Timestamp::now())
            .ok_or_else(invalid_ceremony)?;
        Ok(row.state)
    }

    /// Lấy và xoá nghi thức `id` (của `user_id`, nếu là đăng ký). Xoá có điều kiện: nhiều
    /// request cùng dùng một nghi thức thì đúng một bên được.
    async fn take_ceremony(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        user_id: Option<Uuid>,
    ) -> Result<Vec<u8>, Error> {
        let state = self.read_ceremony(tenant, id, user_id).await?;
        let transaction = tenant.db().begin_write().await?;
        let taken = take_ceremony_in(&transaction, id).await?;
        transaction.commit().await?;
        if !taken {
            return Err(invalid_ceremony());
        }
        Ok(state)
    }
}

/// Xoá nghi thức `id` trong `connection`; `false` nếu request khác đã dùng (hay đã bị xoá).
async fn take_ceremony_in(transaction: &TenantTx, id: Uuid) -> Result<bool, Error> {
    let deleted = transaction.delete::<CeremonyRow>().filter(CeremonyRow::ID.eq(id)).exec().await?;
    Ok(deleted == 1)
}

fn check_name(name: &str) -> Result<String, Error> {
    let name = name.trim();
    let length = name.chars().count();
    if (1..=NAME_MAX_LENGTH).contains(&length) && !name.chars().any(char::is_control) {
        return Ok(name.to_owned());
    }
    Err(Error::validation(vec![
        FieldError::new("name", "length", "must be 1 to {name_max_length} characters")
            .with_param("name_max_length", NAME_MAX_LENGTH),
    ]))
}

fn invalid_ceremony() -> Error {
    Error::bad_request(
        "auth.invalid_passkey_ceremony",
        "This passkey ceremony is unknown, expired (after 5 minutes) or already used. Start a new \
         one.",
    )
}

fn sign_in_failed() -> Error {
    Error::unauthenticated(
        "auth.passkey_sign_in_failed",
        "Signing in with this passkey failed: it is not registered here, belongs to another \
         account, or the response is not valid. Sign in with your password, or add the passkey \
         again.",
    )
}

fn passkey_not_found(id: Uuid) -> Error {
    Error::not_found("auth.passkey_not_found", "You have no passkey `{id}`.").with_param("id", id)
}

/// Event `auth.passkey_removed`; quản trị viên gỡ thì `after.by_administrator` (như
/// `auth.mfa_disabled`).
pub(super) fn removed_event(name: &str, by_admin: bool) -> events::PasskeyRemoved {
    events::PasskeyRemoved {
        before: events::PasskeySnapshot { name: name.to_owned() },
        after: by_admin.then_some(events::ByAdministrator { by_administrator: true }),
    }
}
